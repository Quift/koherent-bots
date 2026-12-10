#!/usr/bin/env bash
# Idempotent deployment installer for the Living Room Lenovo Omarchy Server (work.koherent.se)
# Usage:
#   ./deploy/install-livingroom-server.sh --dry-run
#   sudo ./deploy/install-livingroom-server.sh --apply

set -euo pipefail

MODE="${1:---dry-run}"
REPO_DIR="$(cd "$(dirname "$0")/.." && pwd)"
BIN_SRC="$REPO_DIR/target/release/koherent"

echo "=== Koherent Living Room Server Installer ($MODE) ==="

if [[ ! -x "$BIN_SRC" ]]; then
  echo "error: release binary not found at $BIN_SRC (run 'cargo build --release' first)" >&2
  exit 1
fi

run_step() {
  if [[ "$MODE" == "--apply" ]]; then
    echo "+ $*"
    "$@"
  else
    echo "[dry-run] $*"
  fi
}

run_step install -Dm755 "$BIN_SRC" /usr/local/bin/koherent
run_step install -d -m750 -o pierre-emil -g pierre-emil /var/lib/koherent
run_step install -d -m755 /etc/koherent

if [[ ! -f /etc/koherent/koherent.env ]]; then
  run_step install -Dm640 "$REPO_DIR/deploy/koherent.env.example" /etc/koherent/koherent.env
fi

for unit in koherentd.service koherent-ooda.service koherent-ooda.timer koherent-nas-backup.service koherent-nas-backup.timer; do
  run_step install -Dm644 "$REPO_DIR/deploy/$unit" "/etc/systemd/system/$unit"
done

run_step systemctl daemon-reload
run_step systemctl enable --now koherentd.service koherent-ooda.timer

if [[ -d /mnt/zyxel-nas ]]; then
  run_step systemctl enable --now koherent-nas-backup.timer
else
  echo "note: /mnt/zyxel-nas not mounted yet; enable koherent-nas-backup.timer once NAS share is mounted."
fi

echo "Done. Configure Caddy with $REPO_DIR/deploy/Caddyfile for https://work.koherent.se"

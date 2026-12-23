#!/usr/bin/env bash
# Idempotent installer for koherentd on the living room server (E10a, contracts/e10-server-backend.md).
#
#   ./deploy/install-livingroom-server.sh --dry-run        # default: show what would change, change nothing
#   ./deploy/install-livingroom-server.sh --check          # like --dry-run, exit 3 when changes are pending
#   sudo ./deploy/install-livingroom-server.sh --apply     # do it
#
# Both modes only act on what differs: running --apply a second time prints "0 change(s)".
# Options: --bin PATH (default target/release/koherent next to this repo), --lan CIDR (default
# 192.168.1.0/24), --with-ooda (also enable the OODA timer; needs the vault on the server, so off).
# Environment: KOHERENT_USER (default: $SUDO_USER, else the invoking user; "pierre" on the server).
#
# Not touched, ever: tv/tv-keyboard-watch, hermes-gateway, ~/.hermes, halsologg, sudoers/polkit,
# the NAS contents beyond creating the backup directory. No Caddy. No reboot.

set -euo pipefail

MODE=dry-run
LAN_CIDR=192.168.1.0/24
WITH_OODA=0
REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN_SRC="$REPO_DIR/target/release/koherent"
UNIT_DIR="$REPO_DIR/deploy"
PORT=8787

while [[ $# -gt 0 ]]; do
  case "$1" in
    --dry-run) MODE=dry-run ;;
    --check) MODE=check ;;
    --apply) MODE=apply ;;
    --with-ooda) WITH_OODA=1 ;;
    --bin) BIN_SRC="$2"; shift ;;
    --lan) LAN_CIDR="$2"; shift ;;
    --unit-dir) UNIT_DIR="$2"; shift ;;
    -h|--help) sed -n '2,13p' "$0"; exit 0 ;;
    *) echo "error: unknown option $1" >&2; exit 2 ;;
  esac
  shift
done

SVC_USER="${KOHERENT_USER:-${SUDO_USER:-$(id -un)}}"
if [[ "$SVC_USER" == "root" ]]; then
  echo "error: refusing to run koherentd as root; use sudo from the service user or set KOHERENT_USER" >&2
  exit 2
fi
SVC_GROUP="$(id -gn "$SVC_USER")"
APPLY=0
if [[ "$MODE" == "apply" ]]; then APPLY=1; fi
if (( APPLY )) && [[ $EUID -ne 0 ]]; then
  echo "error: --apply needs root (run: sudo $0 --apply)" >&2
  exit 2
fi
# Read-only probing (ufw status) needs root; use sudo -n when we are not root.
if [[ $EUID -eq 0 ]]; then SUDO=(); else SUDO=(sudo -n); fi

CHANGES=0
RESTART_NEEDED=0
RELOAD_NEEDED=0

echo "=== Koherent living room server installer ($MODE): user=$SVC_USER lan=$LAN_CIDR ==="

if [[ ! -x "$BIN_SRC" ]]; then
  echo "error: release binary not found at $BIN_SRC (run 'cargo build --release' first, or pass --bin)" >&2
  exit 1
fi

# change DESCRIPTION CMD...: counts a pending change and runs CMD only with --apply.
change() {
  local desc="$1"; shift
  CHANGES=$((CHANGES + 1))
  if (( APPLY )); then
    echo "+ $desc"
    "$@"
  else
    echo "[$MODE] would: $desc"
  fi
}

# ensure_file SRC DST MODE OWNER GROUP: installs (with @KOHERENT_USER@ filled in) when content,
# mode or owner differ. Returns 0 when it changed something, 1 when nothing was needed.
ensure_file() {
  local src="$1" dst="$2" mode="$3" owner="$4" group="$5" tmp
  tmp="$(mktemp)"
  sed -e "s|@KOHERENT_USER@|$SVC_USER|g" "$src" > "$tmp"
  if [[ -f "$dst" ]] && cmp -s "$tmp" "$dst" \
     && [[ "$(stat -c '%a %U %G' "$dst")" == "$mode $owner $group" ]]; then
    rm -f "$tmp"
    return 1
  fi
  change "install $dst ($mode $owner:$group)" install -Dm"$mode" -o "$owner" -g "$group" "$tmp" "$dst"
  rm -f "$tmp"
  return 0
}

ensure_dir() { # ensure_dir DIR MODE OWNER GROUP
  local dir="$1" mode="$2" owner="$3" group="$4"
  if [[ -d "$dir" ]] && [[ "$(stat -c '%a %U %G' "$dir")" == "$mode $owner $group" ]]; then
    return 0
  fi
  change "directory $dir ($mode $owner:$group)" install -d -m"$mode" -o "$owner" -g "$group" "$dir"
}

unit_enabled() { systemctl is-enabled --quiet "$1" 2>/dev/null; }
unit_active() { systemctl is-active --quiet "$1" 2>/dev/null; }

ensure_enabled() { # ensure_enabled UNIT: enable + start
  local u="$1"
  if ! unit_enabled "$u"; then change "enable $u" systemctl enable "$u"; fi
  if ! unit_active "$u"; then change "start $u" systemctl start "$u"; fi
}

# --- binary ------------------------------------------------------------------------------------
if [[ ! -f /usr/local/bin/koherent ]] || ! cmp -s "$BIN_SRC" /usr/local/bin/koherent; then
  change "install /usr/local/bin/koherent" install -Dm755 "$BIN_SRC" /usr/local/bin/koherent
  RESTART_NEEDED=1
fi

# --- directories and configuration -----------------------------------------------------------------
# Document verification: `koherent doc verify` on a laptop hashes the file there and POSTs the
# BLAKE3, so koherentd never needs that laptop's Documents tree (the service runs with
# ProtectHome=tmpfs, so /home is not visible anyway). Older clients that POST without a body are
# served from the nightly NAS mirror if KOHERENT_VAULT_DIR (the laptop prefix of
# documents.file_path, e.g. /home/pierre-emil) and KOHERENT_VAULT_MIRROR (the mirror root, e.g.
# /mnt/nas/Documents) are set in /etc/koherent/koherent.env; see deploy/koherent.env.example.
ensure_dir /var/lib/koherent 750 "$SVC_USER" "$SVC_GROUP"
ensure_dir /etc/koherent 755 root root
if [[ ! -f /etc/koherent/koherent.env ]]; then
  # Written once; later edits by the human are never overwritten.
  change "create /etc/koherent/koherent.env from deploy/koherent.env.example" \
    install -Dm640 -o root -g "$SVC_GROUP" "$UNIT_DIR/koherent.env.example" /etc/koherent/koherent.env
  RESTART_NEEDED=1
else
  echo "  keep /etc/koherent/koherent.env (exists, not overwritten)"
fi

# --- systemd units ---------------------------------------------------------------------------------
UNITS=(koherentd.service koherent-nas-backup.service koherent-nas-backup.timer)
if (( WITH_OODA )); then UNITS+=(koherent-ooda.service koherent-ooda.timer); fi
for unit in "${UNITS[@]}"; do
  if ensure_file "$UNIT_DIR/$unit" "/etc/systemd/system/$unit" 644 root root; then
    RELOAD_NEEDED=1
    if [[ "$unit" == "koherentd.service" ]]; then RESTART_NEEDED=1; fi
  fi
done
if (( RELOAD_NEEDED )); then
  change "systemctl daemon-reload" systemctl daemon-reload
fi

if (( RESTART_NEEDED )) && unit_active koherentd.service; then
  change "restart koherentd.service (binary, unit or env changed)" systemctl restart koherentd.service
fi
ensure_enabled koherentd.service
ensure_enabled koherent-nas-backup.timer
if (( WITH_OODA )); then ensure_enabled koherent-ooda.timer; fi

# --- firewall: 8787/tcp from the LAN only ------------------------------------------------------------
if command -v ufw >/dev/null 2>&1; then
  cidr_re="${LAN_CIDR//./\\.}"
  if "${SUDO[@]}" ufw status 2>/dev/null \
     | grep -Eq "^${PORT}/tcp[[:space:]]+ALLOW( IN)?[[:space:]]+${cidr_re}([[:space:]]|$)"; then
    :
  else
    change "ufw allow ${PORT}/tcp from ${LAN_CIDR}" \
      ufw allow from "$LAN_CIDR" to any port "$PORT" proto tcp comment 'koherentd LAN'
  fi
else
  echo "  warning: ufw not installed; nothing restricts ${PORT}/tcp" >&2
fi

# --- NAS backup directory (never creates the mount, only a folder inside it) ---------------------------
NAS_BACKUP_DIR=/mnt/nas/admin/koherent/backups
if timeout 30 test -d /mnt/nas/admin 2>/dev/null; then
  if ! timeout 30 test -d "$NAS_BACKUP_DIR"; then
    change "mkdir -p $NAS_BACKUP_DIR (on the NAS)" runuser -u "$SVC_USER" -- mkdir -p "$NAS_BACKUP_DIR"
  fi
else
  echo "  note: /mnt/nas/admin is not mounted now; the backup timer is enabled and fails until the NAS is reachable" >&2
fi

# --- verification (read-only) --------------------------------------------------------------------------
if (( APPLY )); then
  ok=0
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    if curl -fsS --max-time 2 "http://127.0.0.1:${PORT}/api/v1/health" >/dev/null 2>&1; then ok=1; break; fi
    sleep 1
  done
  if (( ok )); then
    echo "  health: http://127.0.0.1:${PORT}/api/v1/health ok"
  else
    echo "  warning: health check did not answer (journalctl -u koherentd)" >&2
  fi
fi

echo "=== ${CHANGES} change(s) ($MODE) ==="
if [[ "$MODE" == "check" && $CHANGES -gt 0 ]]; then exit 3; fi
exit 0

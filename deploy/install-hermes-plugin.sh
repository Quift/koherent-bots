#!/usr/bin/env bash
# E10c: install the Koherent Hermes plugin (hermes-plugin/) into Hermes' plugin directories.
#
#   deploy/install-hermes-plugin.sh            # dry-run (default): says what would change, changes nothing
#   deploy/install-hermes-plugin.sh --apply    # copies __init__.py + plugin.yaml, removes __pycache__
#
# Targets (per laptop): $HERMES_HOME/plugins/koherent/ and every
# $HERMES_HOME/profiles/*/plugins/koherent/ (all profiles enable the plugin). HERMES_HOME defaults
# to ~/.hermes. A target that resolves to the same directory as another (symlink) is installed once.
# Idempotent: a second run prints "0 changes". The skills need no sync (every profile's skills/ is a
# symlink to the vault's sync/hermes/skills).
#
# This script is delivered, not run, by E10c: Pierre-Emil runs it on each laptop at the cutover
# (deploy/CUTOVER.md step 8b). It never touches kanban.db, HERMES_KANBAN_DB or any config file.
set -euo pipefail

MODE=dry-run
case "${1:-}" in
  "" | --dry-run) ;;
  --apply) MODE=apply ;;
  *) echo "usage: $0 [--dry-run|--apply]" >&2; exit 2 ;;
esac

SRC=$(cd "$(dirname "${BASH_SOURCE[0]}")/../hermes-plugin" && pwd)
HERMES_HOME=${HERMES_HOME:-$HOME/.hermes}
FILES=(__init__.py plugin.yaml)

for f in "${FILES[@]}"; do
  [ -f "$SRC/$f" ] || { echo "error: $SRC/$f is missing" >&2; exit 1; }
done
if [ ! -d "$HERMES_HOME" ]; then
  echo "error: $HERMES_HOME does not exist (set HERMES_HOME)" >&2
  exit 1
fi

targets=("$HERMES_HOME/plugins/koherent")
for p in "$HERMES_HOME"/profiles/*/; do
  [ -d "$p" ] && targets+=("${p%/}/plugins/koherent")
done

changes=0
declare -A seen=()
for t in "${targets[@]}"; do
  # Resolve symlinks so a shared directory is installed once.
  real=$(realpath -m "$t")
  if [ -n "${seen[$real]:-}" ]; then
    echo "skip   $t (same directory as ${seen[$real]})"
    continue
  fi
  seen[$real]=$t
  for f in "${FILES[@]}"; do
    if [ ! -e "$real/$f" ]; then
      state="create"
    elif cmp -s "$SRC/$f" "$real/$f"; then
      continue
    else
      state="update"
    fi
    changes=$((changes + 1))
    if [ "$MODE" = apply ]; then
      mkdir -p "$real"
      install -m 0644 "$SRC/$f" "$real/$f"
      cmp -s "$SRC/$f" "$real/$f" || { echo "error: $real/$f differs after copy" >&2; exit 1; }
      echo "$state  $real/$f"
    else
      echo "would $state  $real/$f"
    fi
  done
  if [ -d "$real/__pycache__" ]; then
    changes=$((changes + 1))
    if [ "$MODE" = apply ]; then
      rm -rf "$real/__pycache__"
      echo "remove  $real/__pycache__"
    else
      echo "would remove  $real/__pycache__"
    fi
  fi
done

if [ "$MODE" = apply ]; then
  echo "$changes changes applied"
else
  echo "$changes changes (dry-run; re-run with --apply to install)"
fi

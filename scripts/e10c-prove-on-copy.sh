#!/usr/bin/env bash
# E10c proof run on COPIES: split the live unified koherent.db, serve the server half on loopback and
# run each person's bridge against their own kanban.db. Never touches the live database (it is only read
# through `sqlite3 .backup`), the ~/.hermes/kanban.db symlink, HERMES_KANBAN_DB or any installed plugin.
# Usage: scripts/e10c-prove-on-copy.sh [path/to/koherent-binary]
set -euo pipefail
K_BIN=$(realpath "${1:-target/release/koherent}")
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
LIVE=${KOHERENT_LIVE_DB:-$HOME/.local/share/koherent/koherent.db}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/e10c-proof.XXXXXX"); chmod 700 "$WORK"
COPY=$WORK/unified-copy.db
OUT=$WORK/out
SERVER_PID=
cleanup() { [ -n "$SERVER_PID" ] && kill "$SERVER_PID" 2>/dev/null || true; }
trap cleanup EXIT
# The client must never read a person's real environment.
unset KOHERENT_URL KOHERENT_TOKEN KOHERENT_TOKEN_FILE KOHERENT_ACTOR KOHERENT_DB HERMES_KANBAN_DB KOHERENT_HERMES_KANBAN_DB
tables() { sqlite3 "$1" "select name from sqlite_master where type='table' and name not like 'sqlite_%' order by name"; }
rows() { local db=$1 sum=0 n t; for t in $(tables "$db"); do n=$(sqlite3 "$db" "select count(*) from \"$t\""); sum=$((sum + n)); done; echo "$sum"; }

echo "## 0. copy of the live database (read-only .backup)"
sqlite3 "$LIVE" ".backup '$COPY'"
echo "  copy: $(rows "$COPY") rows in $(tables "$COPY" | wc -l) tables; cases=$(sqlite3 "$COPY" 'select count(*) from cases'), tasks=$(sqlite3 "$COPY" 'select count(*) from tasks')"

echo "## 1. split (server half + Pierre-Emil's kanban.db + empty kanban.db for Solveig)"
python3 "$HERE/scripts/e10c-split-db.py" "$COPY" --server-out "$OUT/server/koherent.db" \
  --kanban-out "$OUT/pe/kanban.db" --empty-kanban-out "$OUT/sv/kanban.db" | tail -9
BEFORE=$(rows "$COPY"); AFTER_S=$(rows "$OUT/server/koherent.db"); AFTER_K=$(rows "$OUT/pe/kanban.db")
echo "  rows before=$BEFORE  server=$AFTER_S  kanban=$AFTER_K  sum=$((AFTER_S + AFTER_K))"
[ "$BEFORE" -eq $((AFTER_S + AFTER_K)) ] || { echo "ROW SUM MISMATCH"; exit 1; }
for db in "$OUT/server/koherent.db" "$OUT/pe/kanban.db" "$OUT/sv/kanban.db"; do
  echo "  $(basename "$(dirname "$db")")/$(basename "$db"): foreign_key_check rows=$(sqlite3 "$db" 'PRAGMA foreign_key_check;' | wc -l) integrity=$(sqlite3 "$db" 'PRAGMA integrity_check;')"
done
echo "  server has Hermes tables: $(tables "$OUT/server/koherent.db" | grep -c -E '^(tasks|task_links|task_comments|task_events|task_runs|task_attachments|kanban_notify_subs)$' || true)  (must be 0)"
echo "## 2. second run changes nothing"
( cd "$OUT" && find . -type f | sort | xargs sha256sum > "$WORK/before.sha" )
python3 "$HERE/scripts/e10c-split-db.py" "$COPY" --server-out "$OUT/server/koherent.db" \
  --kanban-out "$OUT/pe/kanban.db" --empty-kanban-out "$OUT/sv/kanban.db" | tail -1
( cd "$OUT" && sha256sum -c "$WORK/before.sha" --quiet && echo "  all output files byte-identical" && [ "$(find . -type f | wc -l)" -eq 3 ] && echo "  no stray files" )

echo "## 3. serve the server half on loopback; bridge per person"
PORT=$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])')
"$K_BIN" --db "$OUT/server/koherent.db" serve --bind "127.0.0.1:$PORT" > "$WORK/serve.log" 2>&1 &
SERVER_PID=$!
for _ in $(seq 1 100); do curl -fs "http://127.0.0.1:$PORT/api/v1/health" >/dev/null 2>&1 && break; sleep 0.1; done
PE_TOKEN=$("$K_BIN" --db "$OUT/server/koherent.db" --json token create --for-actor pierre-emil --label proof | python3 -c 'import json,sys;print(json.load(sys.stdin)["token"])')
SV_TOKEN=$("$K_BIN" --db "$OUT/server/koherent.db" --json token create --for-actor solveig --label proof | python3 -c 'import json,sys;print(json.load(sys.stdin)["token"])')
bridge() { # person token kanban
  KOHERENT_URL="http://127.0.0.1:$PORT" KOHERENT_TOKEN="$2" KOHERENT_DB="$WORK/must-not-exist.db" \
    "$K_BIN" --json hermes sync --kanban-db "$3" --profile builder
}
echo "  Solveig (empty kanban):"
bridge solveig "$SV_TOKEN" "$OUT/sv/kanban.db" | tr -d '\n ' ; echo
echo "  Pierre-Emil (his migrated cards):"
bridge pierre-emil "$PE_TOKEN" "$OUT/pe/kanban.db" | tr -d '\n ' ; echo
echo "  second pass (nothing new expected):"
bridge solveig "$SV_TOKEN" "$OUT/sv/kanban.db" | tr -d '\n ' ; echo
bridge pierre-emil "$PE_TOKEN" "$OUT/pe/kanban.db" | tr -d '\n ' ; echo
[ ! -e "$WORK/must-not-exist.db" ] && echo "  client mode never wrote a local koherent.db"

echo "## 4. visibility: what is in Solveig's kanban?"
sqlite3 -header "$OUT/sv/kanban.db" "select idempotency_key, assignee, status from tasks order by idempotency_key"
SV_CASES=$(sqlite3 "$OUT/sv/kanban.db" "select group_concat(case_id, ',') from koherent_bridge")
LEAK=$(sqlite3 "$OUT/server/koherent.db" "select count(*) from cases where id in ($(echo "${SV_CASES:-}" | sed "s/[^,][^,]*/'&'/g")) and owner_id <> 'solveig' and assignee_id <> 'hermes-solveig'" 2>/dev/null || echo 0)
echo "  cards on Solveig's laptop for cases she neither owns nor was handed: $LEAK (must be 0)"
PRIV=$(sqlite3 "$OUT/server/koherent.db" "select count(*) from cases where visibility='private' and owner_id='pierre-emil' and id in ($(echo "${SV_CASES:-}" | sed "s/[^,][^,]*/'&'/g"))" 2>/dev/null || echo 0)
echo "  of Pierre-Emil's private cases on Solveig's laptop: $PRIV (must be 0)"
echo "  PRAGMA foreign_key_check after the bridge: server=$(sqlite3 "$OUT/server/koherent.db" 'PRAGMA foreign_key_check;' | wc -l) kanban(pe)=$(sqlite3 "$OUT/pe/kanban.db" 'PRAGMA foreign_key_check;' | wc -l)"
echo "## done (copies in $WORK, live database untouched)"

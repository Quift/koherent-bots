#!/usr/bin/env bash
# E9b proof run: the puls sensor against COPIES of the live koherent.db.  Never touches the live
# database (it is only read through `sqlite3 .backup`) and never writes the real puls state.
#
#   1. the copy as it is today (not yet migrated to E9a): a waking tick, then a silent tick
#   2. the copy migrated by the E9a binary and given a dependency / a schedule / a person wait:
#      quiet hours, an edge-triggered nyss_redo, then silence again, then both briefs
#
# Usage: scripts/e9b-prove-on-copy.sh [path/to/e9a-koherent-binary]
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
PULS="python3 $HERE/koherent_puls.py"
K_BIN=${1:-$HERE/../target/release/koherent}
LIVE=${KOHERENT_LIVE_DB:-$HOME/.local/share/koherent/koherent.db}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/e9b-proof.XXXXXX"); chmod 700 "$WORK"
trap 'rm -rf "$WORK"' EXIT
COPY=$WORK/koherent.db
ST=$WORK/puls-state.json
K() { "$K_BIN" --db "$COPY" "$@"; }
P() { $PULS --db "$COPY" --state "$ST" "$@"; }
show() { # pretty one-line summary of a puls line, then the raw line
  python3 - "$1" <<'PY'
import json, sys
raw = sys.argv[1]
d = json.loads(raw)
if not d.get("wakeAgent"):
    print("  => silent tick")
else:
    i = d["interrupt"]
    print(f"  => WAKE  interrupt: {i['kind']} [{i['lane']}] {i['ref']}  (niva {i['niva']})")
    for b in d["batch"]:
        print(f"           batch:     {b['kind']} [{b['lane']}] {b['ref']}  (niva {b['niva']})")
PY
}
round() { local label=$1 now=$2; shift 2
  echo "-- $label  (--now $now)"; local out; out=$(P --now "$now" "$@"); echo "  $out"; show "$out"; }

echo "## 0. copy of the live database (read-only .backup; live has $(sqlite3 "$LIVE" 'select count(*) from cases') cases)"
sqlite3 "$LIVE" ".backup '$COPY'"
echo "  columns cases.rank=$(sqlite3 "$COPY" "select count(*) from pragma_table_info('cases') where name='rank'") (0 = not migrated), case_deps tables=$(sqlite3 "$COPY" "select count(*) from sqlite_master where name='case_deps'")"
BEFORE=$(sha256sum "$COPY" | cut -d' ' -f1)

echo "## 1. the unmigrated copy (the database as it is today)"
round "1a. Thursday 11:00, first round, no puls-state.json yet" 2026-12-10T11:00:00+01:00
round "1b. Thursday 11:30, nothing new" 2026-12-10T11:30:00+01:00
round "1c. Saturday 11:00, quiet hours" 2026-12-12T11:00:00+01:00
echo "  copy unchanged by the sensor: $([ "$(sha256sum "$COPY" | cut -d' ' -f1)" = "$BEFORE" ] && echo yes || echo NO)"
echo "  state file keys: $(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(sorted(d), "| signals:", len(d["signals"]), "| states:", len(d["states"]), "| batched:", len(d["batched"]))' "$ST")"

echo "## 2. the copy migrated by the E9a binary (K=$K_BIN)"
K --json queue --state alla > "$WORK/q.json"
mapfile -t IDS < <(python3 -c '
import json,sys
d=json.load(open(sys.argv[1]))["items"]
a=[i["id"] for i in d if i["lane"]=="arbete" and i["state"]=="redo"]
print(*a[:6],sep="\n")' "$WORK/q.json")
TOP=${IDS[0]}; B=${IDS[1]}; C=${IDS[2]}; D=${IDS[3]}; E=${IDS[4]}
K rank case "$TOP" 1 >/dev/null
K depend "$B" --on "$C" >/dev/null           # B waits for C
K schedule "$E" --not-before 2026-12-11 >/dev/null   # E wakes tomorrow
K depend "$D" --on-person anna-berg >/dev/null
sqlite3 "$COPY" "UPDATE cases SET waiting_since='2026-11-20T10:00:00+00:00' WHERE id='$D'"   # copy only: she has been silent for weeks
echo "  top case: $TOP | B=$B waits on C=$C | E=$E not-before 2026-12-11 | D=$D waits on anna-berg since 2026-11-20"
rm -f "$ST"
round "2a. Thursday 15:30, first round on the migrated copy" 2026-12-10T15:30:00+01:00
round "2b. Thursday 16:00, nothing new" 2026-12-10T16:00:00+01:00
sqlite3 "$COPY" "UPDATE cases SET status='closed' WHERE id='$C'"   # C is done -> B becomes redo (copy only)
round "2c. Thursday 16:30, after C was closed" 2026-12-10T16:30:00+01:00
round "2d. Thursday 17:00, edge-triggered: silent again" 2026-12-10T17:00:00+01:00
round "2e. Friday 09:00, E woke at midnight (not_before 2026-12-11)" 2026-12-11T09:00:00+01:00
echo "## 3. briefs on the migrated copy"
echo "-- morgon, Friday 07:30"; P --now 2026-12-11T07:30:00+01:00 --brief morgon | python3 -c '
import json,sys
d=json.load(sys.stdin)
print("  toppen   :", {l:(v and v["id"]) for l,v in d["toppen"].items()})
print("  kon      :", json.dumps(d["kon"]))
print("  vaknat   :", [(i["id"], i["orsak"]) for i in d["vaknat"]])
print("  vantar PE:", {"gates":[g["id"] for g in d["vantar_pa_pierre_emil"]["gates"]], "kort":[t["id"] for t in d["vantar_pa_pierre_emil"]["kort"]]})
print("  batchat  :", [(b["kind"], b["ref"]) for b in d["batchat"]])'
echo "-- kvall, Thursday 18:30"; P --now 2026-12-10T18:30:00+01:00 --brief kvall | python3 -c '
import json,sys
d=json.load(sys.stdin)
print("  klart idag arenden:", len(d["klart_idag"]["arenden"]), "| kort:", len(d["klart_idag"]["kort"]))
print("  flyttat idag      :", [(m["handelse"], m["id"]) for m in d["flyttat_idag"]])'
echo "## live database untouched: cases.rank columns in live=$(sqlite3 "$LIVE" "select count(*) from pragma_table_info('cases') where name='rank'"), real puls-state.json exists=$([ -e "$HOME/.local/share/koherent/puls-state.json" ] && echo yes || echo no)"

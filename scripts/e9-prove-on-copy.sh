#!/usr/bin/env bash
# E9a proof run: migrates a COPY of the live koherent.db and exercises the queue on the copy.
# Never touches the live database (it is only read through `sqlite3 .backup`).
# Usage: scripts/e9-prove-on-copy.sh [path/to/koherent-binary]
set -euo pipefail
K_BIN=${1:-target/release/koherent}
LIVE=${KOHERENT_LIVE_DB:-$HOME/.local/share/koherent/koherent.db}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/e9-proof.XXXXXX"); chmod 700 "$WORK"
COPY=$WORK/koherent.db
K() { "$K_BIN" --db "$COPY" "$@"; }
summ() { python3 -c '
import json,sys,collections
d=json.load(sys.stdin)
print("  counts:", json.dumps(d["counts"], ensure_ascii=False))
c=collections.Counter((i["lane"],i["state"]) for i in d["items"])
print("  items:", len(d["items"]), "|", ", ".join(f"{l}/{s}={n}" for (l,s),n in sorted(c.items())))
f=collections.Counter(x for i in d["items"] for x in i["flags"])
print("  flags:", dict(f))'; }

echo "## 0. copy of the live database (read-only .backup; live has $(sqlite3 "$LIVE" 'select count(*) from cases') cases)"
sqlite3 "$LIVE" ".backup '$COPY'"
echo "  before migration: cases.rank columns=$(sqlite3 "$COPY" "select count(*) from pragma_table_info('cases') where name='rank'"), case_deps tables=$(sqlite3 "$COPY" "select count(*) from sqlite_master where name='case_deps'")"
echo "  before migration: PRAGMA foreign_key_check rows=$(sqlite3 "$COPY" 'PRAGMA foreign_key_check;' | wc -l)"
echo "  open cases by status: $(sqlite3 "$COPY" "select group_concat(status||'='||n, ' ') from (select status, count(*) n from cases where status in ('active','waiting','blocked') group by status)")"

echo "## 1. migration (first open) + koherent queue --state alla --json"
K --json queue --state alla > "$WORK/q1.json"; summ < "$WORK/q1.json"
echo "## 2. second run (idempotent)"
K --json queue --state alla > "$WORK/q2.json"; cmp "$WORK/q1.json" "$WORK/q2.json" && echo "  identical output"
echo "  after migration: new cases columns=$(sqlite3 "$COPY" "select count(*) from pragma_table_info('cases') where name in ('rank','not_before','waiting_on','waiting_since')")/4, projects.rank=$(sqlite3 "$COPY" "select count(*) from pragma_table_info('projects') where name='rank'")/1, case_deps rows=$(sqlite3 "$COPY" 'select count(*) from case_deps')"
echo "  case status counts: $(sqlite3 "$COPY" "select group_concat(status||'='||n, ' ') from (select status, count(*) n from cases group by status order by status)")"
echo "  PRAGMA foreign_key_check rows=$(sqlite3 "$COPY" 'PRAGMA foreign_key_check;' | wc -l)  integrity_check=$(sqlite3 "$COPY" 'PRAGMA integrity_check;')"

echo "## 3. rank/depend/schedule exercised on the copy"
mapfile -t IDS < <(python3 -c '
import json,sys
d=json.load(open(sys.argv[1]))["items"]
a=[i["id"] for i in d if i["lane"]=="arbete"]; l=[i["id"] for i in d if i["lane"]=="liv"]
print(*a[:5],sep="\n"); print(*l[:2],sep="\n")' "$WORK/q1.json")
A=${IDS[0]}; B=${IDS[1]}; C=${IDS[2]}; D=${IDS[3]}; E=${IDS[4]}; L2=${IDS[6]}
PROJ=$(sqlite3 "$COPY" "select id from projects where status in ('active','waiting','blocked') order by id limit 1")
K rank project "$PROJ" 1
K rank case "$C" 1
K rank case "$B" 1
K depend "$A" --on "$B"
K depend "$D" --on-person anna-berg
K schedule "$E" --not-before 2027-01-15
K schedule "$L2" --not-before 2027-03-01
echo "  (expected errors)"
K depend "$A" --on "$A" 2>&1 | sed 's/^/  /' || true
K depend "$B" --on "$A" 2>&1 | sed 's/^/  /' || true
K --actor hermes rank project "$PROJ" 1 2>&1 | sed 's/^/  /' || true
K --json queue --state alla > "$WORK/q3.json"; summ < "$WORK/q3.json"
echo "  koherent queue --lane arbete --limit 3:"; K queue --lane arbete --limit 3 | sed -n '2,5p' | sed 's/^/  /'
echo "  events: $(sqlite3 "$COPY" "select group_concat(event_kind||'='||n, ' ') from (select event_kind, count(*) n from events where event_kind in ('case.ranked','project.ranked','case.dependency_added','case.dependency_removed','case.scheduled') group by 1)")"

echo "## 4. import-vault on the copy keeps the CLI values"
K --json import-vault > "$WORK/imp.json"
python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print("  cases_imported=%d warnings=%d" % (d["cases_imported"], len(d["warnings"])))' "$WORK/imp.json"
echo "  after import: ranked cases=$(sqlite3 "$COPY" 'select count(*) from cases where rank is not null') not_before=$(sqlite3 "$COPY" 'select count(*) from cases where not_before is not null') waiting_on=$(sqlite3 "$COPY" 'select count(*) from cases where waiting_on is not null') case_deps=$(sqlite3 "$COPY" 'select count(*) from case_deps') ranked projects=$(sqlite3 "$COPY" 'select count(*) from projects where rank is not null')"
echo "  PRAGMA foreign_key_check rows=$(sqlite3 "$COPY" 'PRAGMA foreign_key_check;' | wc -l)  integrity_check=$(sqlite3 "$COPY" 'PRAGMA integrity_check;')"
echo "## live database untouched: cases.rank columns in live=$(sqlite3 "$LIVE" "select count(*) from pragma_table_info('cases') where name='rank'"), case_deps tables in live=$(sqlite3 "$LIVE" "select count(*) from sqlite_master where name='case_deps'")"
rm -rf "$WORK"

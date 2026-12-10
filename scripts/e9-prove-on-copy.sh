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

echo "## 3b. project rank counts per lane and only for open projects (contract 2.2/2.3)"
# lane of a bucket: personal -> liv, anything else (professional, no org) -> arbete
LANE_SQL="CASE WHEN COALESCE(co.bucket, po.bucket) = 'personal' THEN 'liv' ELSE 'arbete' END"
PLANE_SQL="CASE WHEN po.bucket = 'personal' THEN 'liv' ELSE 'arbete' END"
JOINS="FROM cases c JOIN projects p ON p.id = c.project_id LEFT JOIN orgs co ON co.id = c.org_id LEFT JOIN orgs po ON po.id = p.org_id WHERE c.status IN ('active','waiting','blocked')"
sqlite3 "$COPY" "SELECT c.id FROM cases c JOIN projects p ON p.id = c.project_id LEFT JOIN orgs co ON co.id = c.org_id LEFT JOIN orgs po ON po.id = p.org_id WHERE c.status IN ('active','waiting','blocked') AND $LANE_SQL <> $PLANE_SQL" | sort > "$WORK/cross.txt"
sqlite3 "$COPY" "SELECT c.id FROM cases c JOIN projects p ON p.id = c.project_id WHERE c.status IN ('active','waiting','blocked') AND p.status NOT IN ('active','waiting','blocked')" | sort > "$WORK/closedproj.txt"
echo "  open cases whose project sits in the other lane: $(wc -l < "$WORK/cross.txt") in $(sqlite3 "$COPY" "SELECT count(DISTINCT p.id) $JOINS AND $LANE_SQL <> $PLANE_SQL") projects"
echo "  open cases in closed/parked projects: $(wc -l < "$WORK/closedproj.txt")"
# the review repro: rank a project in one lane that has open cases in the other lane
XP=$(sqlite3 "$COPY" "SELECT p.id $JOINS AND p.status IN ('active','waiting','blocked') AND $LANE_SQL <> $PLANE_SQL ORDER BY p.id LIMIT 1")
XL=$(sqlite3 "$COPY" "SELECT $PLANE_SQL FROM projects p LEFT JOIN orgs po ON po.id = p.org_id WHERE p.id = '$XP'")
# a closed project gets a stale rank value directly in SQL (the CLI refuses to rank closed projects)
CP=$(sqlite3 "$COPY" "SELECT p.id FROM projects p WHERE p.status NOT IN ('active','waiting','blocked') AND EXISTS (SELECT 1 FROM cases c WHERE c.project_id = p.id AND c.status IN ('active','waiting','blocked')) ORDER BY p.id LIMIT 1")
sqlite3 "$COPY" "UPDATE projects SET rank = 1 WHERE id = '$CP'"
K rank project "$XP" 1 | sed 's/^/  /'
echo "  ranked project $XP (lane $XL, rank 1); stale rank 1 put on closed/parked project $CP"
K --json queue --state alla > "$WORK/q3b.json"
python3 - "$WORK/q3b.json" "$WORK/cross.txt" "$WORK/closedproj.txt" "$XP" "$CP" "$XL" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))["items"]
cross = set(open(sys.argv[2]).read().split()); closed = set(open(sys.argv[3]).read().split())
xp, cp, xl = sys.argv[4:7]
by = {i["id"]: i for i in d}
leak_cross = [i for i in cross if i in by and by[i]["project_rank"] is not None]
leak_closed = [i for i in closed if i in by and by[i]["project_rank"] is not None]
own = [i for i in d if i["project_id"] == xp and i["lane"] == xl]
other = [i for i in d if i["project_id"] == xp and i["lane"] != xl]
print(f"  cross-lane cases with a project rank: {len(leak_cross)} (must be 0)")
print(f"  closed/parked-project cases with a project rank: {len(leak_closed)} (must be 0)")
print(f"  project {xp}: {len(own)} case(s) in its own lane get project_rank={sorted({i['project_rank'] for i in own})}, {len(other)} case(s) in the other lane get {sorted({str(i['project_rank']) for i in other})}")
firsts = {l: next((i for i in d if i["lane"] == l and i["state"] == "redo"), None) for l in ("arbete", "liv")}
bad = [l for l, i in firsts.items() if i and i["project_id"] == xp and i["lane"] != xl]
print("  #1 of each lane is not a foreign-lane case of the ranked project:", "ok" if not bad else f"FAIL {bad}")
sys.exit(1 if leak_cross or leak_closed or bad else 0)
PY
echo "  restoring: dropping the 3b rank/stale value so section 4 matches the earlier counts"
sqlite3 "$COPY" "UPDATE projects SET rank = NULL WHERE id = '$CP'"
K --json queue --state alla > /dev/null

echo "## 4. import-vault on the copy keeps the CLI values"
K --json import-vault > "$WORK/imp.json"
python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print("  cases_imported=%d warnings=%d" % (d["cases_imported"], len(d["warnings"])))' "$WORK/imp.json"
echo "  after import: ranked cases=$(sqlite3 "$COPY" 'select count(*) from cases where rank is not null') not_before=$(sqlite3 "$COPY" 'select count(*) from cases where not_before is not null') waiting_on=$(sqlite3 "$COPY" 'select count(*) from cases where waiting_on is not null') case_deps=$(sqlite3 "$COPY" 'select count(*) from case_deps') ranked projects=$(sqlite3 "$COPY" 'select count(*) from projects where rank is not null')"
echo "  PRAGMA foreign_key_check rows=$(sqlite3 "$COPY" 'PRAGMA foreign_key_check;' | wc -l)  integrity_check=$(sqlite3 "$COPY" 'PRAGMA integrity_check;')"
echo "## live database untouched: cases.rank columns in live=$(sqlite3 "$LIVE" "select count(*) from pragma_table_info('cases') where name='rank'"), case_deps tables in live=$(sqlite3 "$LIVE" "select count(*) from sqlite_master where name='case_deps'")"
rm -rf "$WORK"

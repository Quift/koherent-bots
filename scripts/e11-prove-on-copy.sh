#!/usr/bin/env bash
# E11 — prove the vault-to-db import on a COPY of the live koherent.db
# (contracts/e11-vault-to-db.md Bilaga A). The live database is only ever read
# via `sqlite3 .backup`; the vault is only ever read. Usage:
#   scripts/e11-prove-on-copy.sh <path-to-koherent-binary> [workdir]
set -euo pipefail

KO="${1:?usage: $0 <koherent-binary> [workdir]}"
WORK="${2:-$(mktemp -d /tmp/e11-prove.XXXXXX)}"
LIVE="$HOME/.local/share/koherent/koherent.db"
VAULT="$HOME/Documents/Pierre-Emil"
COPY="$WORK/koherent-copy.db"

mkdir -p "$WORK"
echo "## 0. copy of the live database (read-only .backup)"
sqlite3 "$LIVE" ".backup '$COPY'"
echo "  copy: $COPY ($(du -h "$COPY" | cut -f1))"
echo "  live untouched afterwards: $(sqlite3 "$LIVE" "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('books','chapters','briefings','journal_entries','text_heads','text_versions')") E11 tables in live"

echo "## 1. import-records (first run)"
"$KO" --db "$COPY" --json import-records "$VAULT" > "$WORK/import1.json"
python3 - <<'PY' "$WORK/import1.json"
import json, sys
s = json.load(open(sys.argv[1]))
print(f"  books: {s['books']}")
for k in ("chapters","briefings","journal"):
    c = s[k]
    print(f"  {k}: files={c['files']} created={c['created']} updated={c['updated']} unchanged={c['unchanged']} diverged={c['diverged']} skipped={c['skipped']}")
for k, c in sorted(s["planning"].items()):
    created = s["planning_entities_created"].get(k, 0)
    print(f"  planning/{k}: files={c['files']} created={c['created']} updated={c['updated']} unchanged={c['unchanged']} diverged={c['diverged']} skipped={c['skipped']} entities_created={created}")
print(f"  warnings: {len(s['warnings'])}")
for w in s['warnings'][:10]:
    print(f"    {w}")
PY

echo "## 2. import-records (second run, idempotency)"
"$KO" --db "$COPY" --json import-records "$VAULT" > "$WORK/import2.json"
python3 - <<'PY' "$WORK/import2.json"
import json, sys
s = json.load(open(sys.argv[1]))
def nz(c): return c["created"] + c["updated"] + c["diverged"]
total = nz(s["chapters"]) + nz(s["briefings"]) + nz(s["journal"]) + sum(nz(c) for c in s["planning"].values())
print(f"  writes on rerun (created+updated+diverged): {total}  (expect 0)")
print(f"  unchanged: chapters={s['chapters']['unchanged']} briefings={s['briefings']['unchanged']} journal={s['journal']['unchanged']} planning={sum(c['unchanged'] for c in s['planning'].values())}")
assert total == 0, "second import is not a noop"
PY

echo "## 3. row counts vs the control numbers"
sqlite3 "$COPY" "SELECT 'books', COUNT(*) FROM books UNION ALL SELECT 'chapters', COUNT(*) FROM chapters UNION ALL SELECT 'briefings', COUNT(*) FROM briefings UNION ALL SELECT 'journal_entries', COUNT(*) FROM journal_entries UNION ALL SELECT 'text_heads', COUNT(*) FROM text_heads UNION ALL SELECT 'text_versions', COUNT(*) FROM text_versions;"
sqlite3 "$COPY" "SELECT 'heads per kind', kind, COUNT(*) FROM text_heads GROUP BY kind ORDER BY kind;"
echo "  fts index size vs rows:"
sqlite3 "$COPY" "SELECT (SELECT COUNT(*) FROM fts_chapters), (SELECT COUNT(*) FROM fts_briefings), (SELECT COUNT(*) FROM fts_journal), (SELECT COUNT(*) FROM fts_planning);"
echo "  PRAGMA foreign_key_check: $(sqlite3 "$COPY" "PRAGMA foreign_key_check" | wc -l)  integrity: $(sqlite3 "$COPY" "PRAGMA integrity_check")"

echo "## 4. koherent search finds the right chapter on the copy"
"$KO" --db "$COPY" --json search "salutogenes" --kind book --limit 3 || true
"$KO" --db "$COPY" --json search "cocktailpartyeffekten" --kind book --limit 3 || true

echo "## 5. import-vault refuses once planning is db-sourced"
"$KO" --db "$COPY" import-vault "$VAULT" 2>&1 | head -3 || true

echo "## 6. purge-records (proposal only; the vault is never touched)"
"$KO" --db "$COPY" --json purge-records "$VAULT" > "$WORK/purge.json"
python3 - <<'PY' "$WORK/purge.json"
import json, sys
p = json.load(open(sys.argv[1]))
print(f"  total_md={p['total_md']} record={p['record']} skill_duplicate={p['skill_duplicate']} review={p['review']} keep={p['keep']} move_out={p['move_out']}")
print(f"  remaining_after (keep+review) = {p['remaining_after']}")
print(f"  warnings: {len(p['warnings'])}")
for w in p['warnings'][:10]:
    print(f"    {w}")
PY
"$KO" --db "$COPY" purge-records "$VAULT" --out "$WORK/utrensning.md"

echo "## done. workdir: $WORK (contains import1.json, import2.json, purge.json, utrensning.md)"

#!/usr/bin/env bash
# E12a — prove `koherent map` and `koherent tidy scan` on a COPY of the live koherent.db
# (contracts/e12-kontextkarta.md Bilaga A). The live database is only ever read via `sqlite3
# .backup`; the kanban cards are only read (from a copy). Nothing here touches the live files.
# Usage:
#   scripts/e12a-prove-on-copy.sh <path-to-koherent-binary> [workdir]
set -euo pipefail

KO="${1:?usage: $0 <koherent-binary> [workdir]}"
WORK="${2:-$(mktemp -d /tmp/e12a-prove.XXXXXX)}"
LIVE="$HOME/.local/share/koherent/koherent-ro-mirror.db"   # mirror of the server koherent.db
KANBAN_LIVE="$HOME/.hermes/kanban.db"
VAULT="$HOME/Documents/Pierre-Emil"
COPY="$WORK/koherent-copy.db"
KANBAN="$WORK/kanban-copy.db"

mkdir -p "$WORK"
echo "## 0. copies of the live databases (read-only .backup)"
# The ro-mirror is read-only (0400); `.backup` copies it without touching it. The live kanban.db
# is a laptop file that a worker also writes; copy it once so the proof is stable.
sqlite3 "$LIVE" ".backup '$COPY'"
sqlite3 "$KANBAN_LIVE" ".backup '$KANBAN'"
echo "  copy: $COPY ($(du -h "$COPY" | cut -f1))"
echo "  kanban: $KANBAN"
before_ko=$(sha256sum "$LIVE" | cut -d' ' -f1)
echo "  live mirror untouched (sha256 before): $before_ko"

echo "## 1. map for t_c07218e1 (the E11 builder card)"
"$KO" --db "$COPY" --actor pierre-emil map t_c07218e1 --kanban-db "$KANBAN" > "$WORK/map-t_c07218e1.md" || true
echo "  lines: $(wc -l < "$WORK/map-t_c07218e1.md")"
cat "$WORK/map-t_c07218e1.md"

echo "## 2. three other real cards (Case: / idempotency_key / without case)"
for card in t_9e2c1e2d t_44636c1b t_b980e6e0; do
  "$KO" --db "$COPY" --actor pierre-emil map "$card" --kanban-db "$KANBAN" > "$WORK/map-$card.md" || true
  echo "  --- map $card ($(wc -l < "$WORK/map-$card.md") lines) ---"
  cat "$WORK/map-$card.md"
done

echo "## 3. tidy scan on the copy (org-backfill + case-link)"
"$KO" --db "$COPY" tidy scan --jobs org-backfill,case-link --kanban-db "$KANBAN" --out "$WORK/tidy" || true
echo "  files:"
ls -la "$WORK/tidy"
echo "  org-backfill counts:"
python3 - "$WORK/tidy/org-backfill.json" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
print("  findings_hash:", d["findings_hash"])
print("  antal:", d["antal"]["förslag"], "förslag,", d["antal"]["utan"], "utan_förslag")
for t, c in d["antal"]["per_nivå"].items():
    print(f"    {t}: säker={c['säker']} ärvd={c['ärvd']} osäker={c['osäker']} utan={c['utan']}")
PY
echo "  case-link counts:"
python3 - "$WORK/tidy/case-link.json" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
print("  findings_hash:", d["findings_hash"])
print("  förslag:", len(d["förslag"]), "saknar_ärende:", len(d["saknar_ärende"]), "redan_länkat:", d["redan_länkat"])
PY

echo "## 4. two runs byte-identical (idempotence)"
"$KO" --db "$COPY" tidy scan --jobs org-backfill,case-link --kanban-db "$KANBAN" --out "$WORK/tidy2" >/dev/null 2>&1 || true
for f in org-backfill.json org-backfill.md case-link.json case-link.md; do
  if cmp -s "$WORK/tidy/$f" "$WORK/tidy2/$f"; then echo "  $f: identical"; else echo "  $f: DIFFERS"; fi
done

echo "## 5. live files untouched"
after_ko=$(sha256sum "$LIVE" | cut -d' ' -f1)
before_ka=$(sha256sum "$KANBAN_LIVE" | cut -d' ' -f1)
echo "  live mirror before=$before_ko after=$after_ko $([ "$before_ko" = "$after_ko" ] && echo OK || echo CHANGED)"
echo "  live kanban checksum=$before_ka (never written in this run)"

echo "## done. workdir: $WORK"

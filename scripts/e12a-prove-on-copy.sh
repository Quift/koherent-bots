#!/usr/bin/env bash
# E12a — prove `koherent map` and `koherent tidy scan` on COPIES of the live databases
# (contracts/e12-kontextkarta.md Bilaga A). The live files are only ever read by `sqlite3 .backup`;
# `koherent` is never pointed at a live file. Everything verbatim goes to $WORK/bilaga-a.md, which
# is the body of Bilaga A (pasted under the heading; nothing is edited by hand).
#
# Usage:
#   scripts/e12a-prove-on-copy.sh <path-to-koherent-binary> [workdir]
#
# Steps (the `## N.` markers are printed on stdout):
#   ## 0.  copies: copy.db (the ro-mirror of the server db) + kanban-copy.db, live checksums before
#   ## 1.  map for the 4 cards on copy.db            (the data as it is today, no backfill)
#   ## 2.  full-copy.db = copy.db + the §5 SQL; the same 4 maps (chain complete)
#   ## 3.  row -> source queries per card, run against copy.db / kanban-copy.db
#   ## 4.  tidy scan on copy.db (+ second run: byte-identical)
#   ## 5.  read-only proof: 0400 copy, unknown --actor, nonexistent --db, no new files
#   ## 6.  checksums: copies before/after the koherent runs, live files before/after
set -euo pipefail

KO="${1:?usage: $0 <koherent-binary> [workdir]}"
KO="$(readlink -f "$KO")"
WORK="${2:-$(mktemp -d "${TMPDIR:-/tmp}/e12a-prove.XXXXXX")}"
LIVE="$HOME/.local/share/koherent/koherent-ro-mirror.db"   # mirror of the server's koherent.db (0400)
KANBAN_LIVE="$HOME/.hermes/kanban.db"
COPY="$WORK/copy.db"
FULL="$WORK/full-copy.db"
KANBAN="$WORK/kanban-copy.db"
CARDS="t_c07218e1 t_9e2c1e2d t_44636c1b t_b980e6e0"
B="$WORK/bilaga-a.md"

mkdir -p "$WORK"
: > "$B"
sha() { sha256sum "$1" | cut -d' ' -f1; }
fence() { { echo '```'; cat "$1"; echo '```'; } >> "$B"; }
say() { printf '%s\n' "$*" >> "$B"; }

echo "## 0. copies of the live databases (sqlite3 .backup; the live files are never opened for write)"
# The ro-mirror is 0400 and its -shm is 0400: a plain `.backup` can hang on it, so it is opened
# read-only + immutable. The live kanban.db is written by workers; `.backup` gives a stable copy.
rm -f "$COPY" "$FULL" "$KANBAN"
live_ko_before=$(sha "$LIVE")
live_ka_before=$(sha "$KANBAN_LIVE")
sqlite3 -readonly "file:$LIVE?immutable=1" ".backup '$COPY'"
sqlite3 "$KANBAN_LIVE" ".backup '$KANBAN'"
cp "$COPY" "$FULL"
BACKFILL_SQL="UPDATE pillars   SET org_id = 'koherent' WHERE id = 'koherent-consulting-f1-innovation-technological-excellence';
UPDATE goals     SET org_id = 'koherent' WHERE id = '2026-12-09-koherent-bots-life-os-engine';
UPDATE contracts SET org_id = 'koherent' WHERE id = '2026-12-09-koherent-bots-ramkontrakt';"
sqlite3 "$FULL" "$BACKFILL_SQL"
echo "  copy.db  $(du -h "$COPY" | cut -f1)   kanban-copy.db  $(du -h "$KANBAN" | cut -f1)   full-copy.db  $(du -h "$FULL" | cut -f1)"
# After the .backup the copies are frozen: koherent must leave them byte-identical.
copy_sha0=$(sha "$COPY"); full_sha0=$(sha "$FULL"); kanban_sha0=$(sha "$KANBAN")

say "### 0. Kopior"
say ""
say '```'
say "sqlite3 -readonly \"file:\$LIVE?immutable=1\" \".backup '\$WORK/copy.db'\"   # LIVE = ~/.local/share/koherent/koherent-ro-mirror.db (0400)"
say "sqlite3 \"\$KANBAN_LIVE\" \".backup '\$WORK/kanban-copy.db'\"                  # KANBAN_LIVE = ~/.hermes/kanban.db"
say "cp copy.db full-copy.db && sqlite3 full-copy.db < (SQL i punkt 7)           # enbart den andra kopian ändras"
say '```'
say ""
say "- \`copy.db\` = ro-mirrorn som den såg ut vid provkörningen; **ingen backfill** (data som den är idag)."
say "- \`full-copy.db\` = \`copy.db\` + SQL i punkt 7 (\`org_id\` på pelare/mål/kontrakt)."
say "- \`kanban-copy.db\` = \`.backup\` av kortdatabasen (kort och \`task_links\`)."

# ---------------------------------------------------------------------------------------------
echo "## 1. maps on copy.db (no backfill)"
say ""
say "### 1. Kartorna på \`copy.db\` (före backfill — data som den är idag)"
for card in $CARDS; do
  "$KO" --db "$COPY" --actor pierre-emil map "$card" --kanban-db "$KANBAN" > "$WORK/map-$card.before.md"
  n=$(wc -l < "$WORK/map-$card.before.md")
  echo "  $card: $n lines"
  say ""
  say "#### \`koherent --db copy.db --actor pierre-emil map $card --kanban-db kanban-copy.db\` ($n rader)"
  say ""
  fence "$WORK/map-$card.before.md"
done

# ---------------------------------------------------------------------------------------------
echo "## 2. maps on full-copy.db (§5 SQL applied)"
say ""
say "### 2. Kartorna på \`full-copy.db\` (efter backfill-SQL:en i punkt 7, enbart på kopian)"
for card in $CARDS; do
  "$KO" --db "$FULL" --actor pierre-emil map "$card" --kanban-db "$KANBAN" > "$WORK/map-$card.after.md"
  n=$(wc -l < "$WORK/map-$card.after.md")
  echo "  $card: $n lines"
  say ""
  if cmp -s "$WORK/map-$card.before.md" "$WORK/map-$card.after.md"; then
    say "#### \`map $card\` på \`full-copy.db\`: byte-identisk med kartan på \`copy.db\` ($n rader)"
  else
    say "#### \`koherent --db full-copy.db --actor pierre-emil map $card --kanban-db kanban-copy.db\` ($n rader)"
    say ""
    fence "$WORK/map-$card.after.md"
  fi
done

# ---------------------------------------------------------------------------------------------
echo "## 3. row -> source queries per card"
say ""
say "### 3. Rad → källa, per kort"
say ""
say "Frågorna kördes mot \`copy.db\` / \`kanban-copy.db\` (samma kopior som punkt 1). Kedjan följer"
say "\`ärende → projekt → kontrakt → mål → pelare\` (\`cases.project_id\`, \`projects.contract_id\`,"
say "\`contracts.goal_id\` eller \`projects.goal_id\`, \`goals.pillar_id\` eller \`projects.pillar_id\`/\`cases.pillar_id\`);"
say "\`org_id IS NULL\` eller annan org än tenanten stänger ett hopp (D3) — på \`copy.db\` är det kontraktet/målet/pelaren"
say "som har \`org_id\` tomt, därför visar kartorna i punkt 1 kedjan stängd och kartorna i punkt 2 den fulla."
for card in $CARDS; do
  # The case id: the card's own `Case:` line, else the MER line of the completed map (the closed
  # map deliberately omits it).
  case_id=$(sqlite3 "$KANBAN" "SELECT body FROM tasks WHERE id = '$card'" | sed -n 's/^[[:space:]]*[Cc]ase:[[:space:]]*\([^[:space:]]*\).*/\1/p' | head -1)
  [ -n "$case_id" ] || case_id=$(sed -n 's/^MER  *koherent show \([^ ]*\) .*/\1/p' "$WORK/map-$card.after.md" | head -1)
  q="$WORK/src-$card.txt"
  {
    echo "-- kanban-copy.db: kortet och dess länkar"
    echo "\$ sqlite3 -header -column kanban-copy.db \"SELECT id, assignee, status, tenant, workspace_kind, branch_name, idempotency_key FROM tasks WHERE id = '$card'\""
    sqlite3 -header -column "$KANBAN" "SELECT id, assignee, status, tenant, workspace_kind, branch_name, idempotency_key FROM tasks WHERE id = '$card'"
    echo
    echo "\$ sqlite3 -header -column kanban-copy.db \"SELECT parent_id, child_id FROM task_links WHERE parent_id = '$card' OR child_id = '$card'\""
    sqlite3 -header -column "$KANBAN" "SELECT parent_id, child_id FROM task_links WHERE parent_id = '$card' OR child_id = '$card'"
    echo
    echo "-- kortets egna rader i bodyn (Case:/Gate:/Reviews:/Repo:/Projekt:)"
    echo "\$ sqlite3 kanban-copy.db \"SELECT body FROM tasks WHERE id = '$card'\" | grep -iE '^\\s*(case|gate|reviews|repo|projekt)\\s*:'"
    sqlite3 "$KANBAN" "SELECT body FROM tasks WHERE id = '$card'" | grep -iE '^\s*(case|gate|reviews|repo|projekt)\s*:' || echo "(inga)"
    echo
    if [ -n "$case_id" ]; then
      echo "-- copy.db: ärendet $case_id och kedjan ovanför (org_id avgör staketet)"
      CHAIN="SELECT 'ärende' AS nivå, c.id, c.org_id, c.status FROM cases c WHERE c.id = '$case_id'
UNION ALL SELECT 'projekt', p.id, p.org_id, p.status FROM projects p JOIN cases c ON c.project_id = p.id WHERE c.id = '$case_id'
UNION ALL SELECT 'kontrakt', k.id, k.org_id, k.status FROM contracts k JOIN projects p ON p.contract_id = k.id JOIN cases c ON c.project_id = p.id WHERE c.id = '$case_id'
UNION ALL SELECT 'mål', g.id, g.org_id, g.status FROM goals g WHERE g.id IN (SELECT COALESCE(k.goal_id, p.goal_id) FROM cases c JOIN projects p ON p.id = c.project_id LEFT JOIN contracts k ON k.id = p.contract_id WHERE c.id = '$case_id')
UNION ALL SELECT 'pelare', pl.id, pl.org_id, '' FROM pillars pl WHERE pl.id IN (SELECT COALESCE(g.pillar_id, p.pillar_id, c.pillar_id) FROM cases c JOIN projects p ON p.id = c.project_id LEFT JOIN contracts k ON k.id = p.contract_id LEFT JOIN goals g ON g.id = COALESCE(k.goal_id, p.goal_id) WHERE c.id = '$case_id')
UNION ALL SELECT 'org', o.id, o.id, o.bucket || '/' || o.kind FROM orgs o WHERE o.id = (SELECT org_id FROM cases WHERE id = '$case_id')"
      echo "\$ sqlite3 -header -column copy.db \"$CHAIN\""
      sqlite3 -header -column "$COPY" "$CHAIN"
      echo
      echo "-- copy.db: färskhet (text_heads.content_hash[..12])"
      HEADS="SELECT kind, entity_id, version, substr(content_hash, 1, 12) AS hash12 FROM text_heads WHERE (kind = 'case' AND entity_id = '$case_id') OR (kind = 'project' AND entity_id = (SELECT project_id FROM cases WHERE id = '$case_id')) ORDER BY kind"
      echo "\$ sqlite3 -header -column copy.db \"$HEADS\""
      sqlite3 -header -column "$COPY" "$HEADS"
      echo
      echo "-- copy.db: KLART NÄR / MATERIAL (spec, läs) / GRANNAR (Beror på) ur ärendets brief"
      echo "\$ sqlite3 copy.db \"SELECT body_md FROM cases WHERE id = '$case_id'\" | grep -iE 'klart när|specifikation|läs|beror på' | cut -c1-200"
      sqlite3 "$COPY" "SELECT body_md FROM cases WHERE id = '$case_id'" | grep -iE 'klart när|specifikation|läs|beror på' | cut -c1-200 || echo "(inga rader)"
      echo
      echo "-- copy.db: syskonärenden (GRANNAR, efter kortlänkarna)"
      SIB="SELECT id, status FROM cases WHERE project_id = (SELECT project_id FROM cases WHERE id = '$case_id') AND org_id = (SELECT org_id FROM cases WHERE id = '$case_id') AND id <> '$case_id' ORDER BY id LIMIT 6"
      echo "\$ sqlite3 -header -column copy.db \"$SIB\""
      sqlite3 -header -column "$COPY" "$SIB"
    else
      echo "-- kortet har ingen Case:-rad och ingen kortlänk eller idempotency_key som leder till ett ärende:"
      echo "-- kartan visar raden 'Kortet saknar ärende' (exit 0) och ingen kedja under orgraden."
    fi
  } > "$q" 2>&1
  say ""
  say "#### $card"
  say ""
  fence "$q"
done

# ---------------------------------------------------------------------------------------------
echo "## 4. tidy scan on copy.db"
say ""
say "### 4. Skannern (förslag, inget tillämpat)"
rm -rf "$WORK/tidy" "$WORK/tidy2"
"$KO" --db "$COPY" tidy scan --jobs org-backfill,case-link --kanban-db "$KANBAN" --out "$WORK/tidy" > "$WORK/tidy-stdout.txt"
cat "$WORK/tidy-stdout.txt"
say ""
say '`koherent --db copy.db tidy scan --jobs org-backfill,case-link --kanban-db kanban-copy.db --out tidy/` skrev ut:'
say ""
fence "$WORK/tidy-stdout.txt"
ls -la "$WORK/tidy" | sed 1d > "$WORK/tidy-ls.txt"
say ""
say "Filer i \`--out\`:"
say ""
fence "$WORK/tidy-ls.txt"
"$KO" --db "$COPY" tidy scan --jobs org-backfill,case-link --kanban-db "$KANBAN" --out "$WORK/tidy2" > /dev/null
: > "$WORK/tidy-idem.txt"
for f in org-backfill.json org-backfill.md case-link.json case-link.md; do
  if cmp -s "$WORK/tidy/$f" "$WORK/tidy2/$f"; then echo "$f: byte-identisk i två körningar" >> "$WORK/tidy-idem.txt"; else echo "$f: SKILLER" >> "$WORK/tidy-idem.txt"; fi
done
cat "$WORK/tidy-idem.txt"
say ""
say "Idempotens (två körningar mot oförändrad kopia):"
say ""
fence "$WORK/tidy-idem.txt"

# ---------------------------------------------------------------------------------------------
echo "## 5. read-only proof: 0400 copy, unknown --actor, nonexistent --db"
say ""
say "### 5. Skrivskydd: 0400-kopia, okänd \`--actor\`, ingen fil skapas"
RO="$WORK/ro"; rm -rf "$RO"; mkdir -p "$RO/dir"
cp "$COPY" "$RO/dir/k.db"; cp "$KANBAN" "$RO/dir/kb.db"
chmod 0400 "$RO/dir/k.db" "$RO/dir/kb.db"
PROOF="$WORK/readonly-proof.txt"
{
  echo "# katalogen före (db och kanban 0400, katalogen skrivbar):"
  ls -l "$RO/dir" | sed 1d | awk '{print $1, $5, $9}'
  echo "sha256 k.db före: $(sha "$RO/dir/k.db")"
  echo
  echo "\$ koherent --db dir/k.db --actor pierre-emil map t_b980e6e0 --kanban-db dir/kb.db | head -3"
  set +e
  "$KO" --db "$RO/dir/k.db" --actor pierre-emil map t_b980e6e0 --kanban-db "$RO/dir/kb.db" > "$RO/map.out" 2> "$RO/map.err"
  echo "exit: $?"
  set -e
  head -3 "$RO/map.out"; cat "$RO/map.err"
  echo
  echo "\$ koherent --db dir/k.db --actor probe-agent map t_b980e6e0 --kanban-db dir/kb.db     # okänd actor: fail closed, ingen actor-rad"
  set +e
  "$KO" --db "$RO/dir/k.db" --actor probe-agent map t_b980e6e0 --kanban-db "$RO/dir/kb.db" > "$RO/map2.out" 2> "$RO/map2.err"
  echo "exit: $?"
  set -e
  head -3 "$RO/map2.out"; cat "$RO/map2.err"
  echo
  echo "\$ koherent --db dir/k.db --actor probe-agent tidy scan --jobs org-backfill,case-link --kanban-db dir/kb.db --out out/"
  set +e
  "$KO" --db "$RO/dir/k.db" --actor probe-agent tidy scan --jobs org-backfill,case-link --kanban-db "$RO/dir/kb.db" --out "$RO/out" > "$RO/tidy.out" 2> "$RO/tidy.err"
  echo "exit: $?"
  set -e
  head -2 "$RO/tidy.out"; cat "$RO/tidy.err"
  echo
  echo "# katalogen efter (samma två filer: inga -wal/-shm, inga bar-*.json/calendar-*.ics):"
  ls -l "$RO/dir" | sed 1d | awk '{print $1, $5, $9}'
  echo "sha256 k.db efter: $(sha "$RO/dir/k.db")"
  echo "actor-rad för probe-agent i k.db: $(sqlite3 -readonly "file:$RO/dir/k.db?immutable=1" "SELECT count(*) FROM actors WHERE id = 'probe-agent'")"
  echo
  echo "\$ koherent --db finns-inte/none.db map t_b980e6e0 --kanban-db dir/kb.db"
  set +e
  "$KO" --db "$RO/finns-inte/none.db" map t_b980e6e0 --kanban-db "$RO/dir/kb.db" > "$RO/none.out" 2> "$RO/none.err"
  echo "exit: $?"
  set -e
  cat "$RO/none.err"
  echo "finns-inte/ skapad: $([ -e "$RO/finns-inte" ] && echo JA || echo nej)"
} > "$PROOF" 2>&1
cat "$PROOF"
say ""
say "Mot en \`chmod 0400\`-kopia med okänd actor och en obefintlig \`--db\` (katalogen skrivbar, så att varje skapad fil skulle synas):"
say ""
fence "$PROOF"
chmod 0600 "$RO/dir/k.db" "$RO/dir/kb.db"

# ---------------------------------------------------------------------------------------------
echo "## 6. checksums"
live_ko_after=$(sha "$LIVE")
live_ka_after=$(sha "$KANBAN_LIVE")
SUMS="$WORK/checksums.txt"
{
  echo "kopior (frysta efter .backup; koherent körd mot dem i steg 1-4):"
  echo "  copy.db         före=$copy_sha0"
  echo "                  efter=$(sha "$COPY")  $([ "$copy_sha0" = "$(sha "$COPY")" ] && echo OFÖRÄNDRAD || echo ÄNDRAD)"
  echo "  full-copy.db    före=$full_sha0"
  echo "                  efter=$(sha "$FULL")  $([ "$full_sha0" = "$(sha "$FULL")" ] && echo OFÖRÄNDRAD || echo ÄNDRAD)"
  echo "  kanban-copy.db  före=$kanban_sha0"
  echo "                  efter=$(sha "$KANBAN")  $([ "$kanban_sha0" = "$(sha "$KANBAN")" ] && echo OFÖRÄNDRAD || echo ÄNDRAD)"
  echo "levande filer (aldrig öppnade av koherent; bara lästa av sqlite3 .backup):"
  echo "  koherent-ro-mirror.db  före=$live_ko_before"
  echo "                         efter=$live_ko_after  $([ "$live_ko_before" = "$live_ko_after" ] && echo OFÖRÄNDRAD || echo 'ÄNDRAD (speglingen uppdateras av sin egen synk)')"
  echo "  ~/.hermes/kanban.db    före=$live_ka_before"
  echo "                         efter=$live_ka_after  $([ "$live_ka_before" = "$live_ka_after" ] && echo OFÖRÄNDRAD || echo 'ÄNDRAD (dispatchern/arbetarna skriver den löpande; koherent rör den aldrig)')"
} > "$SUMS"
cat "$SUMS"
say ""
say "### 6. Kontrollsummor (SHA-256, före och efter)"
say ""
fence "$SUMS"

say ""
say "### 7. SQL som tillämpar förslagen **enbart på kopian** (\`full-copy.db\`)"
say ""
say '```sql'
say "$BACKFILL_SQL"
say '```'
say "(projekt och ärende bar redan \`org_id='koherent'\`.) Skriptet kör SQL:en mot \`full-copy.db\`, en andra kopia av \`copy.db\`; \`koherent\` öppnar aldrig de levande filerna. Förslaget flyttar staketet och är därför alltid en gate i E12b, aldrig en automatisk skrivning."
echo "## done. workdir: $WORK   (Bilaga A body: $B)"

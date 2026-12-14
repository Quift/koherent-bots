# Etapp E11 — Valvet till databasen: böcker, briefar, journal och planning-texter som poster

**Case:** `2026-12-11-koherent-bots-e11-valv-till-databas`
**Repository:** `/home/pierre-emil/src/koherent` (gren `wt/e11-vault-to-db`), arbete i worktree. Ingen push.
**Princip (Pierre-Emil 2026-12-11):** *"Gör Obsidian-valvet tunnare: tillstånd och loggar blir poster i databasen, dokument skrivna för att läsas blir kvar som filer. Mål: ~5 900 md-filer blir ~2 600."*

---

## 0. Beslut som gäller hela E11 (fråga inte om dem igen)

| # | Beslut | Källa |
|---|--------|-------|
| D1 | Vardagsrumsdatorn är enda skrivbara primär för Koherent-tabellerna (ADR `contracts/e6-desktop-deploy.md` §2c). E11s poster är rader i den databasen. | kortet |
| D2 | Alternativ B: Hermes kanban stannar per laptop i egen `kanban.db`; inget i E11 ändrar det. | kortet |
| D3 | Syncthing behålls för Obsidian-valvet; **E11 rör aldrig någon fil i valvet** (Syncthing sprider ändringen till alla enheter). Importen läser, aldrig skriver. | kortet |
| D4 | `sync/hermes` (Hermes-skills) måste förbli filer. Att flytta ut dem ur valvet till en egen Syncthing-mapp är ett **förslag** (§9), inte något E11 gör — alla profilers `skills/` symlänkar dit. | kortet |
| D5 | P52:ans `~/.local/share/koherent/koherent.db` förblir primär. Allt prov i E11 sker mot en **kopia** (`sqlite3 .backup`), aldrig mot den levande databasen. | kortet |
| D6 | Självva borttagningen av vault-filer ingår **inte**. E11 levererar utrensningslistan (§8); människan godkänner, en senare etapp raderar. | kortet |

---

## 1. Mål

Fyra kategorier vault-filer blir poster i koherent.db med versionshistorik och fulltextsökning:

| Kategori | Valvkälla | Kontrollsiffra (2026-12-11) | Blir |
|---|---|---|---|
| Bibliotek | `knowledge/books/<Författare> - <Titel>/chapter-NN.md` | 137 böcker, 1 416 kapitel | `books` + `chapters` med FTS5 |
| Briefar | `vault/briefings/YYYY-MM-DD.md` (#Lucas) | 254 | `briefings` (privata) |
| Journal | `journaling/**` (daily/weekly/m.fl.) | 70 | `journal_entries` (privata) |
| Planning-texter | `planning/{pillars,goals,contracts,projects,cases}(/**).md` + `ai/f0-coherent-work.md` | 490+40+39+37+32 + 1 (f0) | `body_md` i de befintliga tabellerna + `text_heads` |

Läsning sker sedan utan filer: `koherent search` (FTS5 över böcker, briefar, journal och planning-texter), `koherent book show`, motsvarande REST och MCP-verktyg — agenter ersätter `grep`.

---

## 2. Datamodell (additiv och idempotent, `Database::init_records` vid `open`)

### 2.1 Nya tabeller

| Tabell | Nyckel | Not |
|---|---|---|
| `books` | `id` (slug av mappnamnet; `dir_name` är `UNIQUE` och stabilnyckeln) | `author`, `title`, `year`, `owner_id` (default `pierre-emil`), `visibility` (default `shared`) |
| `chapters` | `seq INTEGER PRIMARY KEY` (explicit rowid — `VACUUM` kan inte koppla loss FTS5 content-länken), `id` = `<book_id>:<stem-slug>` `UNIQUE` | `ord` (naturlig sortering av stammen), `number`, `title`, `pages`, `topics`, `book_title`, `author`, `body_md`, `source_rel` |
| `briefings` | id = `<owner>:<YYYY-MM-DD>`, `UNIQUE(owner_id, entry_date)` | alltid `private` |
| `journal_entries` | id = `<owner>:<kind>:<stem-slug>`; befintligt id återanvänds via `source_rel` | `kind` (daily/weekly/review/…), `entry_date`, `tags`, alltid `private` |

### 2.2 Versionshistorik (ersätter Syncthings `.stversions`)

| Tabell | Innehåll |
|---|---|
| `text_heads` | en rad per text (`kind`, `entity_id`): aktuell `version`, `front_md` (den råa frontmatter-prefixen från filen texten importerades från), `content_hash` (BLAKE3 av `front_md+body_md`), `actor_id`, `source` (`db`/`vault`), `source_path` |
| `text_versions` | ersatta texter. `version = 0` är en valv-ögonblicksbild som aldrig var aktuell (se §3.3). Den aktuella texten ligger i entitetstabellen, inte här |
| `text_ctx` | en rad (`id = 1`): vem som skriver just nu, läst av triggarna; sätts av `with_text_ctx` runt varje skrivning |

Två databastriggers per tabell (alla åtta textbärande tabeller — `chapters`, `briefings`, `journal_entries`, `cases`, `pillars`, `goals`, `projects`, `contracts`):

1. **`tv_<t>_upd`** (AFTER UPDATE OF body_md, WHEN old ≠ new): arkiverar den gamla texten i `text_versions` med headens version, höjer headens version och stämplar `actor_id`/`source` från `text_ctx`. Eftersom det är en trigger täcks **varje** skrivväg — CLI, REST, MCP och den gamla `import-vault`.
2. **`tv_<t>_del`**: raderar head och historik när entiteten raderas.

`front_md + body_md` är alltid byte-identiskt med filen texten kom ifrån (`split_front` bevarar prefixet exakt, inklusive BOM och avslutande `---`-rad).

### 2.3 Fulltextsökning (FTS5)

Fyra virtuella tabeller, alla `tokenize='unicode61 remove_diacritics 2'`:

- `fts_chapters` — external content mot `chapters` (`content_rowid = seq`): `title, topics, book_title, author, body_md`. Hålls i synk av insert/delete/update-triggers.
- `fts_briefings` — external content mot `briefings`: `title, body_md`.
- `fts_journal` — external content mot `journal_entries`: `title, tags, body_md`.
- `fts_planning` — fristående innehållstablell med `kind`/`entity_id` UNINDEXED + `title`, `body_md`; kolumnmappningen per planeringstabell skiljer åt för mycket för external content, så triggers (`fts_<t>_ai/au/ad`) speglar raderna.

Vid första öppnandet av en befintlig databas byggs indexen upp från befintliga rader (`'rebuild'`-kommandot för de tre external content-tabellerna, INSERT … SELECT för `fts_planning`). Kräver SQLite med FTS5 (`has_fts5()`); utan FTS5 skapas tabellerna men `koherent search` ger ett tydligt fel.

### 2.4 Synlighet

All läsning går genom `Database::record_access` → `record_visible_to` → `can_view_in_org` (samma funktion som övriga API:et, e10 §1.3):

- `briefings` och `journal_entries` är alltid `private`: syns bara för ägaren och `system`. (Ansvaret i §1: briefar som riktar sig till Solveig ägs av Solveig — se `briefing_owner` §4.2.)
- `books`-visibility ärver nedåt: ett kapitel syns om boken syns.
- Planning-texterna ärver entitetens egen synlighet. Personliga pelare förblir privata.
- En dold post **dyker inte upp i sökträffar, listor eller räkningar**; direkt åtkomst ger `403 Forbidden` (e10 §1.3 punkt 4 — id:n är läsbara slugs, förekomsten är ingen hemlighet).

---

## 3. Skrivregler

### 3.1 `put_record(actor, kind, id, new_body, source)`

Ersätter `body_md` (frontmatter-prefixet bevaras); den gamla texten arkiveras via triggern med actor och källa. Identisk text är en no-op. En briefing (`<owner>:<datum>`) eller journalpost (`<owner>:<kind>:<period>`) som inte finns skapas av sin ägare (eller `system`); alla andra slags nya id ger `NotFound`. Skrivhändelsen loggas i `events` (`record.created`/`record.updated`).

### 3.2 Registertexten (`register_text`), idempotensregler för importen

För varje fil jämförs filens `front_md+body_md` mot databasens:

| Head | Filtext = aktuell text? | Utfall |
|---|---|---|
| saknas | ja (import-vault hade redan fyllt `body_md` exakt) | head registreras, `source=vault` → **created** |
| saknas | nej (databasen hade egen text innan E11) | databasens text vinner; filtexten sparas i `text_versions` med `version=0`, `source='vault-diverged'` → **diverged** |
| finns, `front+body` == filen | — | högst `source_path` uppdateras → **unchanged** |
| finns, `source != 'vault'` (redigerad i databasen) | nej | databasen vinner; filtexten sparas som divergent ögonblicksbild om exakt den inte redan finns → **diverged**, annars **unchanged** |
| finns, `source = 'vault'` | nej | `body_md` ersätts via triggern (historik + versionbump) → **updated** |

Ingenting räknas dubbelt: en andra import av samma valv ger `unchanged` för allt och noll nya rader i `text_versions`.

### 3.3 Spärren i `import-vault`

När `import-records planning` har registrerat planning-texter (`planning_is_db_sourced()`: minst en `text_heads`-rad för en planning-entitet med `source_path`) vägrar den gamla `import-vault` — annars skulle den skriva över nyare databastexter med filernas. `import_vault_with(db, dir, allow_legacy_overwrite = true)` kör ändå (bakåtkompatibel: `import_vault` beter sig exakt som förr tills planning registrerats).

---

## 4. Importen: `koherent import-records [<vault_dir>] [--only <csv>] [--dry-run]`

- Standardvalv: `/home/pierre-emil/Documents/Pierre-Emil`. `--only`: kommaseparerad delmängd av `books,briefings,journal,planning`. `--dry-run`: allt i en transaktion som rullas tillbaka (rapporten blir exakt som en riktig körnings).
- Hela importen kör i en `BEGIN IMMEDIATE`-transaktion; misslyckas någon kategori rullas allt tillbaka. En lyckad körning loggar `records.imported` med statistiken i `events`.
- **Läser bara** valvet. Hoppade kataloger (samma lista som kontrollsiffrorna): `.git`, `node_modules`, `.claude`, `.obsidian`, `.stfolder`. Symlänkade kataloger följs inte. Icke-UTF-8-filer hoppas över med varning.
- Endast `*.md` importeras. Övriga filer (bilder, PDF) räknas inte med och rör inte utrensningen.

### 4.1 Böcker

Mappnamn `<Författare> - <Titel>` (utan ` - ` blir författaren tom och mappnamnet titeln). `book_id` = slug av mappnamnet; återanvänds alltid via `dir_name` (stabilt över körningar). Kapitelens `ord` följer naturlig sortering av stammen (`chapter-2` före `chapter-10`), `number` ur frontmatter `chapter:` eller stam-prefix (`chapter|part|kapitel|chapitre[-_ ]N` eller `N[-_ ]…`). `year` ur första kapitel-frontmatter som har det. Titel ur frontmatter `title:` eller första rubriken (`title_of`).

### 4.2 Briefar

Filnamnet måste vara exakt `YYYY-MM-DD`, annars hoppas filen över med varning. Ägare (`briefing_owner`): frontmatter `owner:`/`author:` om värdet är `solveig`/`pierre-emil`; annars texten som riktar sig till Solveig (nämner ”Solveig” men inte ”Pierre-Emil”; briefarna är skrivna till henne); annars valvets ägare. Id `<owner>:<datum>` — max en brief per person och dag. Alltid `private`.

### 4.3 Journal

Ägare ur sökvägssegmentet `solveig`/`pierre-emil`, annars frontmatter `owner:`/`author:`, annars filnamn, annars valvets ägare. `kind` ur första katalogen (`daily/weekly/monthly/quarterly/reviews→review/chapters→chapter`, övrigt slugifierat, rotfiler = `note`). `entry_date` ur frontmatter `date:` eller stamdatum. Id `<owner>:<kind>:<stem-slug>`; befintligt id återanvänds via `source_rel` (stabilt över körningar). Alltid `private`.

### 4.4 Planning

Kör ordningen pelare → mål → kontrakt → projekt → ärenden (rekursivt under `planning/cases`), plus `ai/f0-coherent-work.md` som pelare. `inbox.md` och `*sync-conflict*` hoppas över. Saknas entiteten (`id = ` filstammen) skapas den med E1:s oförändrade importfunktioner (`import_pillar_file` m.fl., nu `pub(crate)`) — inklusive frontmatter, wikilänkskopplingar, `- [ ]`-uppgifter och `after:`-kanter (Löses i steg två, precis som `import-vault`). Finns entiteten rörs dess strukturfält **inte** — det är bara texten som registreras (§3.2). Databasen har redan sett 367 av 368 ärenden i `body_md`; för dem blir utfallet `created` om filtexten matchar exakt, annars `diverged` (databasens text vinner).

### 4.5 Statistikrapporten

Per kategori räknas `files`, `created`, `updated`, `unchanged`, `diverged`, `skipped`, plus varningar och `planning_entities_created` per slag. JSON via `--json`.

---

## 5. Läsning utan filer

### 5.1 CLI

| Kommando | Ger |
|---|---|
| `koherent search <fråga> [--kind <k>]… [--limit N=10] [--raw]` | FTS5-träffar över allt (`--kind`: `book`/`chapter`, `briefing`, `journal`, `planning`, `case`, `pillar`, `goal`, `project`, `contract`; utan = alla). Fritext citeras per ord (operatorer i frågan kan inte bryta syntaxen), `ord*` prefixar. `--raw` = egen FTS5-syntax |
| `koherent book list` / `koherent book show <bok> [<kapitel>] [--version N]` | boklista (författare, titel, kapitel, bytes); bok + kapitelindex; ett kapitel fullständig text. Boken: exakt id eller del av id/titel som matchar exakt en bok. Kapitlet: stam (`chapter-03`), kapitelnummer eller fullt id |
| `koherent record list <briefing\|journal> [--owner <p>] [--limit N]` | senaste först, visibility-filtrerat |
| `koherent record show <kind> <id> [--version N]` | texten (aktuell eller historisk version; `version=0` = valvögonblicksbild) med head-metadata |
| `koherent record history <kind> <id>` | aktuell först, sedan ersatta (nyast först), sedan divergenta valvögonblicksbilder |
| `koherent purge-records [<vault_dir>] [--out <fil>]` | utrensningslistan (§8). Skriver endast rapporten, aldrig valvet. Klientläge: stöds inte (som `import-vault`) — den körs av människan mot kopian |

`briefing <datum>` som id betyder den egna briefen den dagen (`resolve_record_id`). Framgångsrik sök/listning kräver FTS5; bristen ger ett tydligt fel.

### 5.2 REST (alla GET, e10 §1-reglerna: Bearer-token, samma JSON-form, visibility per person)

| Ändpunkt | Svar |
|---|---|
| `GET /api/v1/search?q=&kinds=&limit=&raw=` | `{ ok, hits }` (= CLI `search --json`) |
| `GET /api/v1/books` | `{ ok, books }` |
| `GET /api/v1/books/{q}` | `{ ok, book, chapters }` |
| `GET /api/v1/books/{q}/chapter/{chapter}?version=` | `{ ok, record }` |
| `GET /api/v1/records?kind=&owner=&limit=` | `{ ok, records }` |
| `GET /api/v1/records/{kind}/{id}?version=` | `{ ok, record }` |
| `GET /api/v1/records/{kind}/{id}/history` | `{ ok, history }` |

Fel: `400` (tom fråga/okänt slag), `403` (dold post), `404`. Inga skrivningar över REST i E11.

### 5.3 MCP (`koherent mcp` lokal; klientläge vägrar mcp)

| Verktyg | Argument |
|---|---|
| `koherent_search` | `query`, valfria `kinds` (lista), `limit`, `raw` |
| `koherent_book_show` | `book`, valfria `chapter`, `version` |
| `koherent_record_get` | `kind`, `id`, valfri `version` |
| `koherent_record_list` | `kind` (`briefing`/`journal`), valfria `owner`, `limit` |
| `koherent_record_history` | `kind`, `id` |

Med det kan en agent ersätta `grep -r` i valvet: sök → hämta post → hämta äldre version.

---

## 6. Obsidian-länkar till konverterade poster

E11 ändrar inga filer, så inga befintliga länkar bryts i den här etappen. Mappningen som gäller när posterna blivit primära (och som utrensningslistan producerar) är entydig:

| Vault-länk | Post |
|---|---|
| `[[planning/cases/<stam>]]` | `case` `<stam>` |
| `[[knowledge/books/<Författare> - <Titel>/<stam>]]` | `chapter` `<slug(mapp)>:<slug(stam)>` |
| `[[vault/briefings/<YYYY-MM-DD>]]` | `briefing` `<ägare>:<datum>` |
| `[[journaling/<…>/<fil>]]` | `journal` enligt `source_rel` (unik) |

Varje post bär sin `source_rel`, så mappningen är mekanisk åt båda hållen. Omskrivningen av länkar i filerna som blir kvar (`products/`, `knowledge/research`, …) hör till utrensningssetappen: där ges `record://<kind>/<id>`-stöd i `koherent show` och en omskrivningskörning samma natt som filerna tas bort. Fram till dess fungerar länkarna som idag.

---

## 7. Klart när

- [ ] `contracts/e11-vault-to-db.md` (denna fil) finns och är uppfyllt
- [ ] `cargo build`, `cargo test` och `cargo clippy -- -D warnings` gröna, med tester för: import, idempotens (andra körningen ändrar inget), FTS-sök (rätt kapitel träffas; diakritik-insensitivt), versionshistorik (superseded + divergent ögonblicksbild), att en privat journalpost inte syns för den andra människan (varken sök, lista, get eller history), samt `import-vault`-spärren
- [ ] Provkörning mot en **kopia** av den levande databasen stämmer mot kontrollsiffrorna (bilaga A): 137 böcker / 1 416 kapitel, 254 briefar, 70 journalposter, planning-räkningen. Avvikelser förklarade i bilagan
- [ ] `koherent search "<ord ur en bok>"` hittar rätt kapitel på kopian
- [ ] Utrensningslistan levererad som fil, med summering: antal filer kvar i valvet efter godkännande
- [ ] Commit i `wt/e11-vault-to-db` och `kanban_request_review` med `artifacts=["/home/pierre-emil/src/koherent/contracts/e11-vault-to-db.md"]`

## 8. Utrensningslistan (förslag — inget raderas i E11)

`koherent purge-records` går igenom valvet kategori för kategori och klassar varje md-fil:

| Klass | Regel | Åtgärd efter godkännande |
|---|---|---|
| `record` | `holds_exact_text` är sann: filens exakta text finns som aktuell text, ersatt version eller divergent ögonblicksbild (`version 0`) | tas bort ur valvet; post-id i listan |
| `skill-duplicate` | fil under `ai/` eller `ai-fr/` vars titel motsvarar en skill i `sync/hermes/skills` (märkt ”Flyttad från vault ai/workflows” eller vägfilens stam) | tas bort; skillen är sanningen |
| `keep` | allt annat (alla filer utanför kategorierna, bl.a. `products/`, `knowledge/research`, `knowledge/domain`, `people/`, `sync/hermes/**`) | ligger kvar |
| `review` | fil i en importerad kategori som **inte** matchar en post exakt (t.ex. brief med felaktigt filnamn eller en divergent text där filen, inte databasen, är rätt) | människan granskar en och en |
| `move-out` (förslag, utförs inte) | `sync/hermes/**` — inga poster, men hör inte hemma i Obsidian (D4) | egen Syncthing-mapp; alla profilers symlänkar pekas om |

Listan är deterministisk (sorterade sökvägar), skrivs som markdown med per-kategori-summering + totalsumman **”md-filer kvar i valvet efter godkännande”**. Målet enligt kortet: ~2 600.

## 9. Utanför omfattningen

- Ingen radering, omskrivning eller flytt av vault-filer; ingen omlänkning; ingen Symlink- eller Syncthing-ändring.
- Ingen migrering av den levande databasen (D5); inga nya REST-skrivningar; inget `koherent-app`-UI.
- `koherent book import` för nya böcker (ingången är fortsatt valvet tills utrensningen), OAI-PMH/Calibre-export m.m.

---

## Bilaga A — Provkörning mot en kopia av den levande databasen

Körd 2026-12-12 med `scripts/e11-prove-on-copy.sh` (release-bygget från grenen `wt/e11-vault-to-db`). Skriptet läser den levande `koherent.db` bara via `sqlite3 .backup`, kör all import, sökning och utrensning mot **kopian** och rör aldrig valvet. Efteråt har den levande databasen fortfarande 0 E11-tabeller.

**Steg 1–2 (import + idempotens):** Alla fyra kategorier importerades i en transaktion; en andra körning gav exakt 0 skrivningar (alla oförändrade) — idempotensen är bevisad på riktig data.

**Steg 3 (kontrollsiffror):** Stämmer mot kortets siffror från 2026-12-11, med fyra förklaringar:

| Siffra | Kortet (2026-12-11) | Provet (2026-12-12) | Förklaring |
|---|---|---|---|
| md-filer totalt | 5 909 | 5 920 | valvet har vuxit 11 filer på ett dygn (Syncthing) |
| böcker / kapitel | 137 / 1 416 | **137 / 1 416** ✓ | exakt |
| briefar | 254 | **254** ✓ (249 solveig, 5 pierre-emil) | ägarsplit enligt §4.2 verifierad |
| journalposter | 70 (daily 48, weekly 9) | **70** ✓ (48 daily, 9 weekly, 60/10 per ägare) | exakt, inkl. rot-noter som `note` |
| planning/cases | 490 | 500 filer, alla registrerade (499 `created` + 1 `diverged`), **143 ärenden skapade** (db hade 368) | valvet har vuxit +10 ärenden på ett dygn; fler db-ärenden än valvfiler har skapats via CLI sedan dess |
| planning/pillars | 40 | 41 | `ai/f0-coherent-work.md` importeras som pelare enligt §4.4 |
| planning/goals | 39 | **39** ✓ | exakt |
| planning/projects | 37 | **37** ✓ (36 created + 1 diverged) | exakt |
| planning/contracts | 32 | 23 | de 9 andra ligger i `planning/contracts/records/` och utesluts enligt e1 §4 ("excluding `records/`") — de är utskrivna dokument, inte källor |

`PRAGMA foreign_key_check` = 0 rader, `integrity_check` = ok. `fts_planning` innehåller 659 rader eftersom sökningen täcker **alla** planning-entiteter i databasen (519 ärenden m.fl.), inte bara de 640 som har en vault-fil.

**Divergensen (2 filer, förväntad enligt §3.2):** `planning/projects/2026-12-09-koherent-bots.md` och `planning/cases/2026-12-09-koherent-bots-e6-native-omarchy-app-server-deploy.md` — deras databastext hade redigerats (E6-arbetet har körts via CLI) och vann; filtexten är bevarad som ögonblicksbild (`text_versions`, `version=0`). De klassas därför som `record` i utrensningen.

**Steg 4 (sök):** `koherent search "salutogenes" --kind book` hittade rätt kapitel i båda Antonovsky-böckerna (BM25-rankat, snippet). `cocktailpartyeffekten` ger 0 träffar i det riktiga biblioteket — ordet förekommer bara i testfixturet (som verifierar sökning deterministiskt).

**Steg 5 (spärren):** `koherent import-vault` vägrar efter importen med ett felmeddelande som pekar på `import-records` och `--legacy-overwrite`.

**Steg 6 (utrensningen):** `contracts/e11-utrensning.md` (genererad, deterministisk). Summering: 5 920 md totalt → **2 380 `record`** (tas bort efter godkännande), **125 `skill-duplicate`**, **739 `move-out`** (förslag, utförs inte), 74 `review` (granskas en och en), 2 602 `keep` → **kvar i valvet efter godkännande: 2 676 md-filer** (målet var ~2 600).

```text
## 1. import-records (first run)
  books: 137
  chapters: files=1416 created=1416
  briefings: files=254 created=254
  journal: files=70 created=70
  planning/case: files=500 created=499 diverged=1 entities_created=143
  planning/contract: files=23 created=23
  planning/goal: files=39 created=39
  planning/pillar: files=41 created=41
  planning/project: files=37 created=36 diverged=1
## 2. second run: writes (created+updated+diverged) = 0
## 3. rows: books=137 chapters=1416 briefings=254 journal=70 text_heads=2380 text_versions=2
## 4. search "salutogenes" -> aaron-antonovsky-unraveling-the-mystery-of-health (chapter) + health-stress-and-coping
## 5. import-vault -> Error: import-vault: planning texts are sourced from the database since E11 ...
## 6. purge: total=5920 record=2380 skill_duplicate=125 review=74 keep=2602 move_out=739 remaining_after=2676
```


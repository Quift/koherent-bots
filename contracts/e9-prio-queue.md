# Etapp E9a — Prioritetskö: rang, beroenden och tre lägen (redo / schemalagt / beroende)

**Case:** `2026-12-10-e9-prio-ko-rangordning-beroenden-och-puls-v2` (E9a. E9b = pulsen v2 som läser köns händelser.)
**Repository:** `/home/pierre-emil/src/koherent` (gren `wt/e9a-prio-queue`)
**Princip (Pierre-Emil 2026-12-10):** *"Vi försöker schemalägga istället för att prioritera. Ha en prioordning och gör saker i prioordning om de inte väntar på något; då blir de schemalagda eller får ett beroende."*

---

## 1. Mål

koherent går från en datumbaserad modell till en prioritetsbaserad. Det finns en rangordnad kö. Arbetet tas i rangordning så länge det inte väntar på något.

Varje **öppet** ärende (`status` ∈ `active`, `waiting`, `blocked`) är i **exakt ett** av tre härledda lägen. Läget lagras aldrig, det räknas ut vid varje fråga.

| Läge | Betyder | Regel |
|---|---|---|
| `beroende` | Väntar på något | Minst ett ostängt beroende i `case_deps`, eller `waiting_on` är satt |
| `schemalagt` | Väntar på ett datum | `not_before` ligger i framtiden (lokalt datum > i dag) |
| `redo` | Kan göras nu | Allt annat. Ligger i kön efter rang |

**Företräde när flera villkor gäller:** `beroende` före `schemalagt` före `redo`. Ett ärende som både väntar på en person och har ett framtida `not_before` är `beroende`, eftersom datumet inte hjälper när personen inte har svarat.

**`due_at` betyder hädanefter bara en verklig extern deadline.**
- Den påverkar aldrig rangen.
- Den syns som en flagga (`deadline`).
- Den gör ett `schemalagt` ärende `redo` senast 72 h innan (`due_at - 72 h <= nu`). Flaggan `vaknad_av_deadline` visar att det hände.
- **Beslut:** deadline-väckningen gäller bara `schemalagt`. Ett `beroende` ärende förblir `beroende`, eftersom det inte går att göra nu. Det får i stället flaggan `deadline_blockerad` när deadline ligger inom 72 h, så att det syns i `queue` och `summary`.
- Datum utan klockslag tolkas som lokal midnatt, samma regel som `parse_calendar_instant` (kalendersynken).

Öppna ärenden som saknar öppet beroende och har `not_before` ≤ i dag är `redo`. `parked` och `closed` ingår inte i något läge.

## 2. Datamodell (additiv och idempotent)

Allt skapas i `Database::init` med `CREATE TABLE IF NOT EXISTS` / `ensure_column`, alltså samma mönster som tidigare etapper. Att öppna databasen två gånger ändrar ingenting. Inga befintliga rader, statusvärden eller datum ändras.

```sql
ALTER TABLE projects ADD COLUMN rank INTEGER;          -- NULL = orangordnad (sist)
ALTER TABLE cases    ADD COLUMN rank INTEGER;          -- inom projektet; utan projekt: inom filen
ALTER TABLE cases    ADD COLUMN not_before TEXT;       -- YYYY-MM-DD
ALTER TABLE cases    ADD COLUMN waiting_on TEXT;       -- person-slug
ALTER TABLE cases    ADD COLUMN waiting_since TEXT;    -- RFC 3339, sätts när waiting_on sätts

CREATE TABLE IF NOT EXISTS case_deps (
    case_id            TEXT NOT NULL REFERENCES cases(id) ON DELETE CASCADE,
    depends_on_case_id TEXT NOT NULL REFERENCES cases(id) ON DELETE CASCADE,
    created_at         TEXT NOT NULL,
    PRIMARY KEY (case_id, depends_on_case_id),
    CHECK (case_id <> depends_on_case_id)
);
CREATE INDEX IF NOT EXISTS idx_case_deps_on ON case_deps(depends_on_case_id);
```

`case_id` **väntar på** `depends_on_case_id`. Ett beroende är *ostängt* så länge det andra ärendets `status <> 'closed'` (`parked` räknas alltså som ostängt).

**Cykelkontroll:** `depend A --on B` avvisas (`conflict`) om `A = B` eller om `B` redan, direkt eller indirekt, väntar på `A`. Kontrollen går över alla kanter i `case_deps`, även mot stängda ärenden, så att grafen alltid är en DAG. Beroende på ett ärende som inte finns avvisas med `not found`.

### 2.1 Filer (lanes)

Filen härleds, den lagras inte:
- `orgs.bucket = 'professional'` → `arbete`
- `orgs.bucket = 'personal'` → `liv`
- Ärendets org är `cases.org_id`, och om den saknas projektets `org_id`.
- Saknas org helt hamnar ärendet i `arbete` och får flaggan `org_saknas`.
- Ett projekts fil härleds på samma sätt från `projects.org_id` (saknas den: `arbete`).
- **Ett ärende ärver aldrig projektets fil.** Ett ärende i ett projekt kan ligga i den andra filen (ärendets `org_id` har en annan bucket än projektets org). Det stannar då i sin egen fil och ligger i den filens kö. Det som följer med projektet är bara rangen, och bara när filerna är lika (se 2.2).
  - *Motivering (beslut av critic, 2026-12-10):* projektrang numreras per fil (2.3). Siffran `1` i `liv` och siffran `1` i `arbete` säger inget om varandra, så en rang från den andra filen får inte jämföras. Att i stället flytta ärendet till projektets fil skulle ändra var ärendet syns på grund av en projektkoppling, och det är just det `cases.org_id` finns för att avgöra.

### 2.2 Köordning

Sorteringsnyckel inom en fil, i den här ordningen:
1. **Effektiv projektrang** (`NULL` sist). Den är `projects.rank` bara när **båda** villkoren gäller, annars `NULL`:
   - projektets `status` är `active`, `waiting` eller `blocked` (se 2.3), och
   - ärendets fil är samma som projektets fil. Ärendets fil är den som räknas ut enligt 2.1 (ärendets org, annars projektets org). Ett ärende i den andra filen får alltså ingen projektrang och sorteras som `NULL`.
   Ärenden utan projekt har ingen projektrang och sorteras alltså som `NULL`. `QueueItem.project_rank` visar den effektiva rangen, inte råvärdet i databasen.
2. `cases.rank` (`NULL` sist)
3. `priority` (`critical` < `high` < `medium` < `low`)
4. `created_at` (äldst först)
5. `id` (bara för att ordningen ska vara deterministisk)

`due_at`, `is_now` och `updated_at` ingår inte. Bara `redo` ingår i kön. Positionen (`position`, 1-baserad) räknas inom filens redo-kö.

För läget `schemalagt` sorterar `queue` först på `not_before` (närmast först) och sedan på samma nyckel. Det gör att nästa som vaknar syns överst.

### 2.3 Rank och omnumrering

Rangen är **dense 1..n inom sin grupp**:
- projekt: öppna projekt (`active`, `waiting`, `blocked`) med rang i samma fil
- ärenden med projekt: öppna ärenden med rang i samma projekt
- ärenden utan projekt: öppna ärenden utan projekt med rang i samma fil

`rank case|project <id> <position>` lägger objektet på `position` (1-baserad, klampas till gruppens storlek + 1), behåller övriga i deras inbördes ordning och numrerar om gruppen tätt `1..n` i en transaktion. **Beslut:** orangordnade objekt (`rank IS NULL`) ingår inte i gruppen och förblir `NULL`. Då betyder `NULL` fortsatt "inte prioriterat än", och att ranka ett ärende numrerar inte om alla andra tyst. Stängda och parkerade objekt ingår inte och rörs aldrig.

**Stängda och parkerade projekt ger ingen rang.** Ett projekt vars `status` inte är `active`, `waiting` eller `blocked` (alltså `closed`, `parked` eller något annat) räknas som utan rang (`NULL`) i köordningen (2.2), även om kolumnen `projects.rank` fortfarande har ett värde. Värdet raderas inte och rörs inte av omnumreringen: det blir verksamt igen om projektet öppnas. Ett sådant projekt kan inte rangordnas (`rank project` ger `not found`). Detsamma gäller rangen i den andra filen: den finns kvar i databasen men räknas bara för ärenden i projektets egen fil.

Bara en **människa** (`actor.kind = human`) får rangordna projekt (Pierre-Emil äger rangordningen av projekt). Vem som helst får ordna ärenden i ett projekt.

## 3. CLI

Alla kommandon stöder `--json` (globalt flagga). Utan `--json` skrivs en kort text.

```
koherent queue [--lane arbete|liv] [--state redo|schemalagt|beroende|alla] [--limit N]
koherent rank project <id> <position>
koherent rank case <id> <position>
koherent depend <case> --on <case>
koherent depend <case> --on-person <slug>
koherent undepend <case> [--on <case> | --person]
koherent schedule <case> --not-before <YYYY-MM-DD>
koherent unschedule <case>
koherent summary            # utökad: se 3.2
koherent next [--lane arbete|liv]
```

- `rank case|project` skriver i textläge `Ranked <entity> <id> -> #N in <fil>` och, för ett ärende som rangordnas inom ett projekt, `in project <id>` (gruppen är projektet). JSON-utdata har fältet `project_id` (`null` för projekt och för ärenden utan projekt).
- `queue`: standard är `--state redo`. `--state alla` visar alla öppna ärenden grupperade fil → läge. `--limit` kapar listan men inte räknarna. JSON-utdata: `{ "today", "counts": { "arbete": {redo, schemalagt, beroende}, "liv": {...}, "total": {...} }, "items": [QueueItem] }`. Respekterar att viewern bara ser det den får se (`can_view_in_org`): privata ärenden som tillhör någon annan och ärenden i en org där viewern inte är medlem syns varken i `items` eller i `counts`.
- `QueueItem`: `id, title, lane, state, status, priority, project_id, project_rank (effektiv rang, se 2.2), rank, position (bara redo), assignee_id, org_id, due_at, not_before, waiting_on, waiting_since, blocked_by[], flags[]`.
- Flaggor: `org_saknas`, `deadline` (har `due_at`), `deadline_72h` (inom 72 h), `deadline_forsenad` (passerad), `vaknad_av_deadline`, `deadline_blockerad`, `gate` (`agent_state = blocked_on_human`).
- `depend --on-person <slug>` sätter `waiting_on` (slugifierad) och `waiting_since = nu` (rörs inte om samma person redan är satt). `undepend --person` nollställer båda. `undepend` utan flagga tar bort alla beroenden (ärenden och person). Att ta bort ett beroende som inte finns är ett fel (`not found`), så att skrivfel syns.
- `schedule` kräver giltigt `YYYY-MM-DD`. `unschedule` nollställer `not_before`.
- **`next` (agentclaim):** väljer bland ärenden med `status = active`, tilldelade aktören och läget `redo`, i köordning, och går igenom filerna i ordningen `arbete`, `liv` (eller bara `--lane`). `schemalagt` och `beroende` claimas aldrig. MCP-verktyget `koherent_next_agent_job` använder samma funktion.
- **`summary`:** fokusärendet (`now_case`) är som tidigare det ärende som har `is_now` satt. Saknas det väljs det högst rankade `redo`-ärendet bland dem som är aktiva och tilldelade viewern (filerna i ordningen `arbete`, `liv`). Nytt fält `queue` i JSON: per fil `ready_count`, `top_ready` (3 översta), `scheduled_count`, `dependent_count`, `waking_today` (ärenden med `not_before` = i dag).

## 4. Händelser

Skrivs med `record_event` (tabellen `events`, `entity_type = case|project`). Pulsen (E9b) läser dem.

| `event_kind` | `entity` | Payload |
|---|---|---|
| `case.ranked` | case | `{ title, lane, group, from, to, renumbered: [{id, rank}] }` |
| `project.ranked` | project | `{ title, lane, from, to, renumbered: [{id, rank}] }` |
| `case.dependency_added` | case | `{ kind: "case"\|"person", depends_on / person }` |
| `case.dependency_removed` | case | `{ kind: "case"\|"person"\|"all", depends_on / person }` |
| `case.scheduled` | case | `{ not_before, previous }` (`not_before: null` vid `unschedule`) |

Att inget händer (samma beroende läggs till igen, samma datum sätts igen) ger ingen händelse.

## 5. `import-vault`

Läser frontmatter för ärenden **bara när nyckeln finns**:

| Nyckel | Typ | Effekt |
|---|---|---|
| `rank:` | heltal ≥ 1 | `cases.rank` |
| `after:` | lista med ärende-id (`[a, b]` eller blocklista; `[[wikilänk]]` tillåts) | rader i `case_deps` |
| `waiting-on:` | person-slug | `waiting_on` (+ `waiting_since`) |
| `not-before:` | `YYYY-MM-DD` | `not_before` |

Regler (koherent.db är sanningen, Zone 3):
1. **Importen skriver aldrig över och nollställer aldrig något som redan finns i databasen.** Ett fält fylls bara om det är `NULL` (`after:` bara lägger till kanter).
2. Om ärendet någon gång har rört köns tillstånd via CLI (det finns en händelse `case.ranked`, `case.scheduled`, `case.dependency_added` eller `case.dependency_removed` för det) ignoreras frontmatterns köfält för ärendet helt. Då ger inte ens ett CLI-nollställt värde (`unschedule`, `undepend`) något att importera om.
3. Importen skriver inga köhändelser, för att inte räknas som en CLI-ändring i punkt 2.
4. `after:` löses i ett andra steg när alla ärenden är importerade. Okänt ärende-id, självreferens och kanter som skulle ge en cykel hoppas över med en varning i `warnings`.
5. Ogiltigt värde (`rank: abc`, `not-before: imorgon`) hoppas över med en varning.
6. Ingen tillbakaskrivning till valvet.

## 6. Utanför omfattningen

- Ingen installation av `~/.local/bin/koherent` och ingen migrering av den levande `koherent.db` i den här etappen. Båda sker efter Pierre-Emils godkännande i gaten (se 8).
- Ingen rang sätts i levande data. Rangordningen gör Pierre-Emil.
- Ingen REST-endpoint och inget bar-/webapp-UI för kön. Den utökade `summary` (och därmed `bar-*.json`) bär bara de nya fälten, additivt (`#[serde(default)]`).
- Pulsen (E9b) ingår inte. Den bygger på händelserna i 4.

## 7. Klart när

- [x] `contracts/e9-prio-queue.md` finns och följs
- [x] `cargo build --release`, `cargo test` (alla befintliga plus `tests/e9_prio_queue.rs`) och `cargo clippy -- -D warnings` är gröna
- [x] Testerna täcker: härledning av de tre lägena (inkl. företräde, deadline-väckning), köordning, tät omnumrering vid rank-flytt, cykelkontroll, att import inte skriver över CLI-värden, att migreringen kan köras två gånger
- [x] Projektrang per fil (2.1/2.2), stängda/parkerade projekt utan rang (2.3) och synlighet i `queue`/`counts` har egna tester som fäller de gamla beteendena (mutanterna prövade, se bilaga A)
- [x] Prov mot en kopia av den levande databasen (bilaga A)
- [x] Commit i `wt/e9a-prio-queue`, ingen push

## 8. Installation och migrering efter godkännande (körs av människa/Builder efter gaten)

Migreringen sker automatiskt vid första `Database::open` med den nya binären, så ordningen är: backup, installera, kontrollera.

```bash
# 1. Backup (WAL-läge: använd .backup, inte cp)
B=~/.local/share/koherent/backups/pre-e9a-$(date +%Y%m%d-%H%M%S); install -d -m700 "$B"
sqlite3 ~/.local/share/koherent/koherent.db ".backup '$B/koherent.db'"
cp ~/.local/bin/koherent "$B/koherent.bin"

# 2. Bygg och installera (stoppa koherentd först om den kör)
cd ~/src/koherent && git merge wt/e9a-prio-queue    # efter godkänd review
cargo build --offline --release && install -m755 target/release/koherent ~/.local/bin/koherent

# 3. Migrera (första open) och kontrollera
koherent --json queue --state alla | head -c 600
sqlite3 ~/.local/share/koherent/koherent.db "PRAGMA foreign_key_check; PRAGMA integrity_check;"   # ska vara tomt / ok
```

Återställning: `install -m755 "$B/koherent.bin" ~/.local/bin/koherent`. De nya kolumnerna och tabellen är additiva och störs inte av den gamla binären.

---

## Bilaga A — Prov mot en kopia av den levande databasen

Körd 2026-12-10 (efter review-rättningarna) med `scripts/e9-prove-on-copy.sh` (release-bygget från grenen `wt/e9a-prio-queue`). Skriptet läser den levande `koherent.db` bara via `sqlite3 .backup`, migrerar **kopian**, kör kommandona mot kopian och raderar den efteråt. Den levande databasen har efteråt fortfarande varken kolumnen `cases.rank` eller tabellen `case_deps`.

Så här läser man utskriften:
- **Steg 1–2:** migreringen går igenom, och en andra körning ger identisk utdata. De 200 öppna ärendena (194 active + 4 waiting + 2 blocked; kravet var 172+) är alla `redo`, eftersom den levande datan ännu inte har någon rang, något beroende eller något `not_before`. Fördelningen på filer är 170 `arbete` och 30 `liv`. 44 ärenden saknar org och har flaggan `org_saknas`. Inget statusvärde ändras (194/2/125/40/4 före och efter).
- **Steg 3:** rank, beroenden och schemaläggning är exercerade på kopian, så att alla tre lägen och båda filerna syns: 167 + 29 redo, 1 + 1 schemalagt, 2 beroende. Felfallen (självberoende, cykel, agent som rangordnar projekt) avvisas som väntat. `rank case` skriver nu `in project <id>` för ärenden som ligger i ett projekt.
- **Steg 3b (nytt):** reproducerar reviewens fynd på kopian. Ett projekt i `liv` med ett öppet ärende i `arbete` rangordnas som #1. Ärendet i `arbete` får `project_rank = null` och hamnar inte först i `arbete`-kön; de tre ärendena i projektets egen fil får rang 1. Ett stängt/parkerat projekt som får ett kvarglömt `rank = 1` direkt i SQL ger sina ärenden ingen projektrang. Skriptet avslutas med fel om något ärende i den andra filen eller i ett stängt projekt får en projektrang.
  - Mätning i den levande datan (under filregeln i 2.1): **1** öppet ärende i **1** projekt ligger i en annan fil än projektets (reviewen räknade 27 ärenden i 6 projekt; den siffran går inte att återskapa med regeln "bucket för ärendets org, annars projektets org" mot projektets bucket. 9 ärenden i 4 projekt har en annan org än projektets men samma bucket, och de påverkas inte). **22** öppna ärenden hör till stängda eller parkerade projekt (stämmer med reviewen).
- **Steg 4:** `import-vault` mot kopian (hela det riktiga valvet, 357 ärenden) ger 0 varningar och rör inte de CLI-satta värdena.
- `PRAGMA foreign_key_check` är tom före migreringen, efter den och efter importen.

Mutanter som testerna fäller (prövade genom att ändra koden och köra `cargo test --test e9_prio_queue`):

| Mutant | Fälls av |
|---|---|
| `if false && !self.can_view_in_org(` i `derive_queue_items` | `queue_and_counts_hide_what_the_viewer_may_not_see` |
| `if open && project_lane == case_lane` -> `if open` (filkravet borttaget) | `project_rank_counts_only_for_cases_in_the_projects_lane`, `effective_project_rank_is_a_pure_rule` |
| `open` alltid sant (projektstatus ignoreras) | `closed_and_parked_projects_give_no_rank`, `effective_project_rank_is_a_pure_rule` |
| gammalt beteende (rå `p.rank` rakt igenom) | båda ovanstående |

```text
## 0. copy of the live database (read-only .backup; live has 365 cases)
  before migration: cases.rank columns=0, case_deps tables=0
  before migration: PRAGMA foreign_key_check rows=0
  open cases by status: active=194 blocked=2 waiting=4
## 1. migration (first open) + koherent queue --state alla --json
  counts: {"arbete": {"redo": 170, "schemalagt": 0, "beroende": 0}, "liv": {"redo": 30, "schemalagt": 0, "beroende": 0}, "total": {"redo": 200, "schemalagt": 0, "beroende": 0}}
  items: 200 | arbete/redo=170, liv/redo=30
  flags: {'org_saknas': 44, 'deadline': 1, 'deadline_forsenad': 1}
## 2. second run (idempotent)
  identical output
  after migration: new cases columns=4/4, projects.rank=1/1, case_deps rows=0
  case status counts: active=194 blocked=2 closed=125 parked=40 waiting=4
  PRAGMA foreign_key_check rows=0  integrity_check=ok
## 3. rank/depend/schedule exercised on the copy
Ranked project 2026-04-02-hackathon-specification -> #1 in arbete (0 others renumbered)
Ranked case 2026-07-01-merlinstruction-inc-bokforing -> #1 in project 2026-04-02-merlinstruction-com (0 others renumbered)
Ranked case 2026-06-11-sd-kampanjtidning -> #1 in project 2026-06-11-riks-content-marketing-pipeline (0 others renumbered)
2026-05-22-merlinstruction-delaware-deklaration now waits on case 2026-06-11-sd-kampanjtidning
2026-10-05-publierai-aterflodet-bygg now waits on person anna-berg
2026-10-06-publierai-id-n2-relationen-hem not before 2027-01-15
2026-06-11-sif-nytt-klagomal not before 2027-03-01
  (expected errors)
  Error: conflict: case '2026-05-22-merlinstruction-delaware-deklaration' cannot depend on itself
  Error: conflict: dependency cycle: 2026-06-11-sd-kampanjtidning -> 2026-05-22-merlinstruction-delaware-deklaration -> 2026-06-11-sd-kampanjtidning
  Error: forbidden: only a human may rank projects (actor 'hermes' is agent)
  counts: {"arbete": {"redo": 167, "schemalagt": 1, "beroende": 2}, "liv": {"redo": 29, "schemalagt": 1, "beroende": 0}, "total": {"redo": 196, "schemalagt": 2, "beroende": 2}}
  items: 200 | arbete/beroende=2, arbete/redo=167, arbete/schemalagt=1, liv/redo=29, liv/schemalagt=1
  flags: {'org_saknas': 44, 'deadline': 1, 'deadline_forsenad': 1}
  koherent queue --lane arbete --limit 3:
  == arbete / redo ==  (redo 167 | schemalagt 1 | beroende 2)
    1. [critical] SD Kampanjtidning — Research & Redaktion (2026-06-11-sd-kampanjtidning) [org_saknas]
    2. [critical] Bokföring Merlinstruction Inc (2026-07-01-merlinstruction-inc-bokforing)
    3. [critical] En säker första start (2026-10-06-publierai-saker-forsta-start)
  events: case.dependency_added=2 case.ranked=2 case.scheduled=2 project.ranked=1
## 3b. project rank counts per lane and only for open projects (contract 2.2/2.3)
  open cases whose project sits in the other lane: 1 in 1 projects
  open cases in closed/parked projects: 22
  Ranked project 2026-04-02-le-programme-une-famille-saine-et-sympa -> #1 in liv (0 others renumbered)
  ranked project 2026-04-02-le-programme-une-famille-saine-et-sympa (lane liv, rank 1); stale rank 1 put on closed/parked project 2026-04-02-ai-chat-media-framework
  cross-lane cases with a project rank: 0 (must be 0)
  closed/parked-project cases with a project rank: 0 (must be 0)
  project 2026-04-02-le-programme-une-famille-saine-et-sympa: 3 case(s) in its own lane get project_rank=[1], 1 case(s) in the other lane get ['None']
  #1 of each lane is not a foreign-lane case of the ranked project: ok
  restoring: dropping the 3b rank/stale value so section 4 matches the earlier counts
## 4. import-vault on the copy keeps the CLI values
  cases_imported=357 warnings=0
  after import: ranked cases=2 not_before=2 waiting_on=1 case_deps=1 ranked projects=2
  PRAGMA foreign_key_check rows=0  integrity_check=ok
## live database untouched: cases.rank columns in live=0, case_deps tables in live=0
```

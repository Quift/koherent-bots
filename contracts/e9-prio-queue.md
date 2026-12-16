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

---

# Etapp E9b — Puls v2: sensor utan tokens, initiativ utan tjat

**Case:** `2026-12-10-e9-prio-ko-rangordning-beroenden-och-puls-v2` (E9b. Bygger på prio-kön i §1–§5 ovan.)
**Repository:** `/home/pierre-emil/src/koherent` (gren `wt/e9b-puls`, byggd på `wt/e9a-prio-queue` @ `c4954e4`)
**Princip (Pierre-Emil 2026-12-10, skill `koherent-puls`):** *Systemet tittar ofta, säger sällan något, har omdöme och går att svara på.* Stagnation är att det högst rankade redo-ärendet inte rör sig. Lågt rankade ärenden som ligger orörda är avsiktligt, inte ett larm.

## 9. Puls v2

### 9.1 Mål och avgränsning

`scripts/koherent_puls.py` är en sensor utan språkmodell (0 tokens), endast Python-stdlib (testat med 3.11 och 3.14), som körs som `script` i ett Hermes-cron-jobb. Den

- läser `koherent.db` **read-only** (`mode=ro` plus `PRAGMA query_only`) och skriver bara sin egen state-fil,
- räknar ut kön själv (en läs-port av `src/queue.rs`, se 9.2), så att den fungerar både före och efter E9a-migreringen. På en databas utan E9a-kolumnerna (den levande, tills §8 är körd) är alla öppna ärenden `redo`,
- skriver en rad deterministisk JSON utan tidsstämplar, eller exakt `{"wakeAgent": false}`,
- avbryter högst en gång per runda.

Den ersätter inte `koherent_state_monitor.py`, den **utökar** den: de tre signalerna därifrån lever vidare som `ooda_drift` (9.3). Det gamla jobbet `koherent-event-dispatcher` (projektledare, pausat) ska förbli pausat när pulsen är på, annars väcks agenten dubbelt för samma sak.

Ingen cron-post skapas, ingen konfiguration ändras och inget skrivs till `koherent.db` eller valvet. Aktiveringen är en människas beslut (9.8).

### 9.2 Kön som sensorn ser

Samma regler som §1–§2 (porten är testad mot dem i `tests/puls/`):

- läge `beroende` > `schemalagt` > `redo`; `not_before` > i dag ger `schemalagt`; en deadline inom 72 h väcker bara `schemalagt` (flaggan `vaknad_av_deadline`);
- fil från `orgs.bucket` (ärendets org, annars projektets org, annars `arbete`);
- köordning: effektiv projektrang (bara öppna projekt och bara för ärenden i projektets egen fil), `cases.rank`, `priority`, `created_at`, `id`. **Det är den ordningen som gäller efter rättelsen i `c4954e4`** (projektrang per fil, stängda/parkerade projekt utan rang).
- **Synlighet:** sensorn bevakar en tittare (`--viewer`, standard `pierre-emil`) och tillämpar `can_view_in_org` som `koherent queue`: privata ärenden som tillhör någon annan och ärenden i en org där tittaren inte är medlem syns varken i signaler eller briefer.
- Saknas E9a-kolumner eller tabeller (`rank`, `not_before`, `waiting_on`, `waiting_since`, `case_deps`, `events`, `tasks`, …) behandlas de som tomma. Sensorn ändrar aldrig schemat.

### 9.3 Signaler

Sju signaltyper, i den här prioordningen (den viktigaste först). Inom en typ går `arbete` före `liv`, därefter högre nivå, därefter nyckeln. Den första signalen i den ordningen som ska rapporteras blir `interrupt`.

| # | `kind` | Fil | Villkor | Nyckel | Nivå (eskalering) |
|---|---|---|---|---|---|
| 1 | `nyss_redo` | ärendets | Ärendet är `redo` nu och var `beroende` eller `schemalagt` vid **förra rundan** (jämfört mot `states` i state-filen). Ett ärende som inte fanns förra rundan räknas inte. Kantutlöst: kommer en gång per övergång, även när samma ärende blir redo igen inom 3 dygn (anti-tjat gäller inte, se 9.4). | `nyss_redo:<fil>:<ärende>` | 1 |
| 2 | `vantar_pa_person` | ärendets | `waiting_on` satt och `waiting_since` äldre än **5 arbetsdagar** (mer än 5, mån–fre, ingen helgdagskalender) | `…:<ärende>` | 1; 2 från 10; 3 från 20 arbetsdagar |
| 3 | `extern_deadline` | ärendets | `due_at` inom **72 h** i alla öppna lägen (även `beroende`, som flaggan `deadline_blockerad`), eller passerad för högst 7 dygn sedan | `…:<ärende>` | 1; 2 inom 24 h; 3 passerad |
| 4 | `topp_stillastaende` | filens | Filens **översta `redo`-ärende** har inte rört sig på **3 arbetsdagar** (se rörelse nedan) | `…:<fil>:<ärende>` | 1; 2 från 6; 3 från 10 arbetsdagar |
| 5 | `gates` | ärendets | Öppet ärende med `agent_state = 'blocked_on_human'` | `…:<ärende>` | 1; 2 när grinden varit öppen 2 arbetsdagar (senaste `case.gate_opened`); 3 från 5. En grind vars senaste `case.gate_opened` är senare än signalens `last_reported` är en **ny** grind och rapporteras även på samma nivå inom 3 dygn (9.4) |
| 6 | `kanban_fast` | – (`lane: null`) | Kort i `tasks` med `status` `blocked` eller `running` och utan heartbeat i över **2 h** (`COALESCE(last_heartbeat_at, started_at, created_at)`) | `…:-:<kort>` | 1; 2 från 12 h; 3 från 48 h |
| 7 | `ooda_drift` | per fil | De tre signalerna från `koherent_state_monitor.py`: `kontrakt_utan_projekt` (aktiva kontrakt utan projekt), `projekt_klart_for_malrevision` (aktiva projekt där alla ärenden är stängda), `dokument_foraldrat` (OODA-dokument `stale`/`missing`). Inaktiva orgs hoppas över som förut. Samlas till **en signal per delsignal och fil** (`detalj.antal`, fem exempel), så att 40 gamla dokument inte blir 40 signaler | `ooda_drift:<fil>:<delsignal>` | 1; ökar medlemsmängden (nya id) räknas det som eskalering |

**Rörelse (för `topp_stillastaende`).** Senaste av: (a) händelser i `events` med `entity_type='case'` och ärendets id, (b) mtime på `cases.vault_path`, (c) aktivitet på ärendets Kanban-kort (`hermes_task_id`: heartbeat, start, slut). Finns inget alls används `created_at`. **`updated_at` används aldrig**, eftersom `import-vault` skriver om den för varje ärende (skill `koherent-puls`, fallgropar). (c) är ett tillägg mot uppdraget: ett ärende där en agent arbetar via ett kort rör sig, även om varken händelser eller valvfilen har ändrats.

**Arbetsdagar.** Antalet mån–fre-dagar `d` med `start < d <= i dag` (lokala datum). Ingen helgdagskalender (röda dagar räknas som arbetsdagar; det ger i värsta fall en signal för mycket, aldrig en för lite).

**Gamla förfallna deadlines** (äldre än 7 dygn, till exempel Hackathon PubliX 2026-04-24 som är förfallen sedan åtta månader) ger ingen signal. De är skuld att rensa i grooming, inte något som hände nyss. Det är en avvikelse från ordalydelsen "inom 72 h", gjord för att pulsen inte ska larma om gammal skuld (skill `koherent-puls`: "slå inte på pulsen innan groomningen är gjord").

Alla texter i utskriften kommer ur databasen. Inga tidsstämplar skrivs ut, bara tal som `arbetsdagar`, `timmar_kvar`, `timmar_utan_heartbeat`.

### 9.4 Pulsloggen (state)

Fil: `/home/pierre-emil/.local/share/koherent/puls-state.json` (`--state` eller `KOHERENT_PULS_STATE` åsidosätter). Skrivs atomiskt (temp-fil + `os.replace`). Saknas den eller är den trasig eller har en annan `version` börjar sensorn om från tomt (första rundan, se 9.9).

```json
{
  "version": 1,
  "last_round": "2026-12-10T16:30:00+01:00",
  "states": { "<ärende-id>": "redo|schemalagt|beroende" },
  "signals": {
    "vantar_pa_person:arbete:<ärende-id>": {
      "kind": "vantar_pa_person", "lane": "arbete", "level": 2, "members": [],
      "first_reported": "2026-12-10T15:30:00+01:00",
      "last_reported": "2026-12-10T15:30:00+01:00"
    }
  },
  "batched": [
    { "key": "…", "kind": "…", "lane": "…", "ref": "…", "titel": "…", "niva": 1,
      "reported_at": "2026-12-10T15:30:00+01:00" }
  ]
}
```

- `states` = lägena vid **förra rundan** (alla synliga öppna ärenden). Det är det `nyss_redo` jämför mot.
- `signals` = när varje signal senast rapporterades och på vilken nivå (och `members` för samlade signaler). Det är pulsloggen som hindrar tjat.
- `batched` = det som lades i `batch` och ännu inte hunnit in i en brief; hålls i 7 dygn. Briefarna läser det.
- Poster i `signals` som inte längre är aktiva rensas efter 14 dygn; en signal som försvinner och kommer tillbaka inom 3 dygn tas alltså inte upp igen.

**Anti-tjat-regeln.** En aktiv signal rapporteras bara om den är (a) ny, (b) **eskalerad** (högre `niva`, eller för samlade signaler nya id i `members`) eller (c) senast rapporterad för minst **3 dygn** sedan (72 h). Annars hoppas den över. Samma regel gäller `batch`.

**Kantutlösta signaler är undantag.** Anti-tjat skyddar mot att ett *tillstånd* tjatas om. En *händelse* är ingen pågående sak, så varje ny händelse rapporteras även när nyckeln och nivån är desamma och förra rapporten är yngre än 3 dygn:

- `nyss_redo` rapporteras vid **varje** övergång `beroende|schemalagt → redo` (kantutlöst mot `states`; hoppar över hela anti-tjat-regeln). Blir ett ärende redo, får ett nytt beroende och blir redo igen inom 3 dygn kommer en ny signal för den andra övergången. Utan en ny övergång kommer ingen signal, eftersom `states` redan har ärendet som `redo`.
- `gates` räknar en grind som **ny** (d) när ärendets senaste `case.gate_opened` är senare än `last_reported` (jämfört på hela sekunder). En grind som öppnas, rapporteras, löses och ersätts av en ny grind på samma ärende inom 3 dygn avbryter därför igen. En grind som bara fortsätter vara öppen tjatas inte om förrän regel (b) eller (c) slår till. Saknas `case.gate_opened` för grinden gäller bara (a)–(c).

Tidsmarkören (`edge_at`) och kantflaggan finns bara i minnet under en runda; varken `signals` i state-filen eller utskriften får något nytt fält.

Skrivs state-filen inte (fel rättigheter, full disk) skrivs inget ut utom `{"wakeAgent": false}`, felet går till stderr och exitkoden är 2. Skälet: signaler som inte kan kommas ihåg skulle upprepas varje runda, och en felande cron-körning syns på `hermes cron list`.

### 9.5 Tysta timmar

Utanför **07:00–18:59 måndag–fredag** (lokal tid) och hela helgen skriver en vanlig runda exakt `{"wakeAgent": false}`, öppnar inte databasen och rör inte state-filen. Då är `states` oförändrat, och nästa morgonrunda ser allt som hänt under natten och helgen (till exempel ett beroende som stängts är fortfarande `nyss_redo` måndag 07:00). Brief-läget och `--baseline` är inte bundna till tysta timmar (de startas uttryckligen).

### 9.6 Utskrift

En rad, `sort_keys`, utan tidsstämplar.

- Inget nytt att rapportera: exakt `{"wakeAgent": false}`.
- Annars: `{"batch": [Signal, …], "interrupt": Signal, "wakeAgent": true}`.
  - `interrupt`: **högst en** signal, den viktigaste (9.3-ordningen).
  - `batch`: övriga nya signaler, i samma ordning. Agenten tar inte upp dem nu; de går till morgonbriefen eller dagsavslutet (loggas i `batched`, se 9.7).
- `Signal` = `{ "kind", "lane" (arbete|liv|null), "ref" (ärende-/kort-id eller delsignal), "titel", "niva", "detalj": {…} }`.

`koherent_puls.py [--db P] [--state P] [--now ISO] [--viewer ID] [--brief morgon|kvall] [--baseline]`. Databassökväg: `--db`, annars `KOHERENT_DB`, `HERMES_KANBAN_DB`, `~/.local/share/koherent/koherent.db`. Går databasen inte att öppna skrivs `{"wakeAgent": false}` och ett meddelande till stderr.

### 9.7 Brief-läge

`koherent_puls.py --brief morgon|kvall` är bara läsning (ingen state skrivs) och ger alltid `wakeAgent: true` med underlag till jobbets agent. Jobben `koherent_puls_morgon.py` och `koherent_puls_kvall.py` är tre-radiga ingångar, eftersom ett cron-`script` är en fil utan argument.

**`morgon`** (fält i bokstavsordning i utskriften):

| Fält | Innehåll |
|---|---|
| `toppen` | Per fil det översta `redo`-ärendet: `id, titel, lane, position, prioritet, projekt, flaggor, arbetsdagar_utan_rorelse` (eller `null`) |
| `kon` | Antal `redo/schemalagt/beroende` per fil |
| `vaknat` | Ärenden som är `redo` nu men inte var det "i går morse" (07:00 föregående arbetsdag; över en helg fredag): `not_before` har passerats (`orsak: not_before`), ett beroende har stängts (`beroende_klart`, via `case.closed` eller `completed_at`), ett beroende har tagits bort (`beroende_borttaget`) eller en deadline har väckt det (`deadline`) |
| `vantar_pa_pierre_emil` | `gates`: öppna ärenden med `blocked_on_human` (med `fraga`); `kort`: Kanban-kort som är `blocked` med `block_kind` `needs_input`, `capability` eller saknad (inte `dependency`/`transient`) |
| `batchat` | Det som lades i `batch` sedan i går morse |

**`kvall`**:

| Fält | Innehåll |
|---|---|
| `klart_idag` | `arenden`: stängda i dag (händelsen `case.closed` i dag eller `completed_at` = i dag) med fil; `kort`: Kanban-kort som blev `done` i dag |
| `flyttat_idag` | Dagens `case.ranked`, `project.ranked`, `case.scheduled`, `case.dependency_added`, `case.dependency_removed` i händelseordning, med `fran`/`till`/`not_before`/`beror_pa`/`person` ur payload (§4). Andras privata ärenden utelämnas |
| `batchat` | Det som lades i `batch` i dag |

### 9.8 Aktivering (körs av projektledaren efter Pierre-Emils godkännande)

Ingenting av detta har körts av E9b-kortet. Förutsättning: grenarna `wt/e9a-prio-queue` och `wt/e9b-puls` är mergade till `main` efter review. Pulsen fungerar också innan E9a-migreringen (§8), men då finns inga ranker, beroenden eller datum och `nyss_redo` är tyst.

```bash
# 1. Installera skripten i projektledarens skriptmapp (cron kräver att scriptet ligger där)
cd ~/src/koherent
install -m755 scripts/koherent_puls.py scripts/koherent_puls_morgon.py scripts/koherent_puls_kvall.py \
  ~/.hermes/profiles/projektledare/scripts/

# 2. Baslinje: skriv ner dagens signaler som redan rapporterade, så att gammal skuld inte larmar
#    (kör efter att målen och projekten är groomade; skriver bara puls-state.json)
python3 ~/.hermes/profiles/projektledare/scripts/koherent_puls.py --baseline

# 3. Pulsrunda: var 30:e minut 07:00-18:30 vardagar. Agenten väcks bara när skriptet skriver wakeAgent:true
hermes --profile projektledare cron create '*/30 7-18 * * 1-5' \
  'Pulsen har hittat något nytt (skriptets JSON finns ovan). Ta bara upp `interrupt`: en signal, den viktigaste. Agera inom autonomitrappan: fritt är att läsa, analysera, uppdatera status_detail, lägga uppgifter i befintliga ärenden, skapa agentkort i befintliga projekt och skriva Gmail-utkast. Fråga via gate vid nya projekt eller mål, att stänga eller parkera ärenden och allt externt eller som rör pengar. Skicka aldrig mejl och flippa aldrig mål eller kontrakt till active. Skriv 2-4 meningar i inkorgen: vad som har ändrats, vad du gjorde, vad du föreslår. Nämn inte `batch` nu, den går till morgonbriefen och dagsavslutet. Hitta aldrig på måldatum.' \
  --name koherent-puls --script koherent_puls.py --deliver inbox --timezone Europe/Stockholm --skill koherent-puls

# 4. Morgonbrief och dagsavslut (vardagar; skripten skriver brief-underlaget, agenten formulerar)
hermes --profile projektledare cron create '30 7 * * 1-5' \
  'Skriv morgonbriefen av skriptets JSON ovan: det översta redo-ärendet per fil (arbete, liv), det som har vaknat sedan i går, det som väntar på Pierre-Emil (gates och kort) och det som batchats. Max en skärm, rekommendera en sak att börja med. Hitta aldrig på måldatum.' \
  --name koherent-puls-morgon --script koherent_puls_morgon.py --deliver inbox --timezone Europe/Stockholm --skill koherent-puls
hermes --profile projektledare cron create '30 17 * * 1-5' \
  'Skriv dagsavslutet av skriptets JSON ovan: vad som blev klart i dag, vad som har flyttats i kön och det som batchats i dag. Kort. Hitta aldrig på måldatum.' \
  --name koherent-puls-kvall --script koherent_puls_kvall.py --deliver inbox --timezone Europe/Stockholm --skill koherent-puls
```

Tider och kadens är förslag att godkänna. Cron-uttrycket `*/30 7-18 * * 1-5` kör sista rundan 18:30; skriptets egen tysta-timmar-regel (9.5) gäller ändå om uttrycket senare ändras. Det pausade jobbet `daily-morning-concierge` (concierge, 07:30) kan i stället få `--script koherent_puls_morgon.py` via `hermes --profile concierge cron edit c6a7f5c4446f --script koherent_puls_morgon.py`, om Pierre-Emil hellre vill ha en enda morgonrutin.

Avstängning: `hermes --profile projektledare cron pause <id>`. Ingen annan åtgärd behövs (state-filen kan ligga kvar eller tas bort; utan den är nästa runda en första runda, se 9.9).

### 9.9 Första rundan och brus

Utan state-fil är varje aktiv signal ny. Mot dagens levande databas ger första rundan till exempel en `interrupt` om att översta `arbete`-ärendet inte har rört sig på 110 arbetsdagar (bilaga B). Därför finns `--baseline` (steg 2 ovan): den spelar in alla aktuella signaler som redan rapporterade och skriver ut `{"wakeAgent": false}`. Kör den när mål och projekt är groomade (skill `koherent-puls`), annars ger pulsen brus om gammal skuld. `nyss_redo` har ingen första runda att jämföra mot och är därför tyst tills det finns en förra runda.

### 9.10 Klart när

- [x] Avsnittet "E9b Puls v2" finns med alla signaler, state-formatet och aktiveringskommandona
- [x] `python3 -m unittest discover -s tests/puls` är grönt (52 tester, Python 3.14 och Hermes-venvens 3.11)
- [x] Prov mot en kopia av den levande databasen: tyst tick och väckande tick (bilaga B)
- [x] Inga cron-jobb skapade, `config.yaml` orörd, inga skrivningar till `koherent.db` eller valvet, ingen push
- [x] Commit i `wt/e9b-puls`

### 9.11 Testerna (`tests/puls/test_koherent_puls.py`)

Fixturdatabas med de riktiga kolumnnamnen (och en databas utan E9a-kolumner). De täcker: de tre lägena och deras företräde, deadline-väckning, köordning (projektrang per fil, stängda projekt), synlighet; varje signal på båda sidor om sin gräns (5/6 arbetsdagar, 71/73 h, 119/120/121 min, 2/3 arbetsdagar utan rörelse, helger räknas inte, `updated_at` ignoreras, mtime och händelser räknas); anti-tjat (inte inom 3 dygn, igen efter 3 dygn, eskalering inom 3 dygn, nya medlemmar i samlad signal, batch upprepas inte; ny `nyss_redo`-övergång och ny grind på samma ärende inom 3 dygn rapporteras, en kvardröjande grind tjatas inte om; grind öppnad 300 ms efter rundans hela sekund (som i drift, där `now` och `last_reported` är hela sekunder och grindstämplar har bråkdelar) är inte ny nästa runda); högst ett avbrott i prioordning; `nyss_redo` kantutlöst; tysta timmar (gränserna 06:59/07:00/18:59/19:00, helg, ingen state skriven, databasen öppnas inte, signaler sparas till måndag 07:00); deterministisk utskrift utan tidsstämplar; att sensorn aldrig skriver till databasen (hash och mtime oförändrade, `INSERT`/`DELETE` avvisas); state-filens format; trasig/oskrivbar state; `--baseline`; båda briefarna inklusive måndagsfönstret; och att skriptet bara importerar stdlib (ingen nätverks- eller modell-modul).

Mutanter som testerna fäller (prövade genom att ändra skriptet och köra `python3 -m unittest discover -s tests/puls`; 35 mutanter, alla fällda; vid uppföljningen E9b-fix tillkom nio till, alla fällda: kvällsbriefens `klart_idag.kort` med gårdagens kort, `kanban_fast` vid exakt 2 h, kantutlösning av `nyss_redo` och `gates` borttagen eller felvänd, samt bortagen sekundavkortning och `>=` i stället för `>` i kantjämförelsen): borttagen anti-tjat-regel, borttagen eskalering (nivå och nya medlemmar), `REPEAT_DAYS` 2 och 4, mtime ignorerad, tysta timmar 06/20 och helger, `>=` i stället för `>` på 5 arbetsdagar och `> 6`, sista i stället för första som avbrott, deadlinefönster 48/96 h, helger räknade som arbetsdagar, projektrang över filgräns och för stängda projekt, kanbangräns 1/4 h, toppgräns 2/4 dagar, batch inte loggad, `nyss_redo` från alla lägen eller bara `beroende`, omvänd signalordning, deadline som väcker `beroende`, state skriven i tysta timmar, synlighet och orgmedlemskap ignorerade, grindar utan statuskrav, gamla deadlines utan gräns, avstängd nivåeskalering, `updated_at` som rörelse, brieffönstret för `vaknat` och dagens datum för `klart_idag`.

---

## Bilaga B — Prov mot kopior av den levande databasen

Körd 2026-12-10 med `scripts/e9b-prove-on-copy.sh` (E9a-bygget från `wt/e9a-prio-queue` som binär). Skriptet läser den levande `koherent.db` bara via `sqlite3 .backup`, kör sensorn mot **kopior** med en tillfällig state-fil och raderar allt efteråt. Den riktiga `puls-state.json` skapas inte och den levande databasen har fortfarande inte `cases.rank`.

Så här läser man utskriften:
- **Steg 1** är databasen som den ser ut i dag (ej migrerad, alla 197 öppna synliga ärenden `redo`). **1a** är en väckande tick (en `interrupt` och två i `batch`, eftersom ingen state fanns); **1b** en tyst tick (inget nytt); **1c** en tyst tick på lördagen (tysta timmar, state orörd). Sensorn ändrade inte kopian (hash före och efter).
- **Steg 2** är kopian migrerad av E9a-binären, med ett rangordnat toppärende, ett beroende, en schemaläggning och en väntan på en person (`waiting_since` satt tillbaka till 2026-11-20, bara i kopian). **2a** väcker med `vantar_pa_person` (14 arbetsdagar, nivå 2) före `topp_stillastaende` och `ooda_drift`. **2b** är tyst. I **2c** stängs ärendet som `B` väntade på, och `B` blir `nyss_redo` (en `interrupt`, tom `batch`). **2d** är tyst igen (kantutlöst). **2e** (fredag 09:00): ärendet som schemalades till 2026-12-11 har vaknat (`nyss_redo` från `schemalagt`); i `batch` ligger `kanban_fast` för det här kortet, eftersom den simulerade klockan har gått 17 timmar sedan dess heartbeat.
- **Steg 3** är de två briefarna på den migrerade kopian.

```text
## 0. copy of the live database (read-only .backup; live has 365 cases)
  columns cases.rank=0 (0 = not migrated), case_deps tables=0
## 1. the unmigrated copy (the database as it is today)
-- 1a. Thursday 11:00, first round, no puls-state.json yet  (--now 2026-12-10T11:00:00+01:00)
  {"batch": [{"detalj": {"arbetsdagar_utan_rorelse": 113, "position": 1}, "kind": "topp_stillastaende", "lane": "liv", "niva": 3, "ref": "2026-04-04-the-great-dump", "titel": "The Great Dump"}, {"detalj": {"antal": 2, "exempel": [{"id": "faktureringsavtal-qip", "titel": "Avtal: Faktureringsupplägg QIP Systems AB"}, {"id": "konsultavtal-adbo-sd", "titel": "Avtal: Konsultuppdrag ADBO AB (Sverigedemokraterna)"}]}, "kind": "ooda_drift", "lane": "arbete", "niva": 1, "ref": "kontrakt_utan_projekt", "titel": "2 x kontrakt_utan_projekt"}], "interrupt": {"detalj": {"arbetsdagar_utan_rorelse": 110, "position": 1}, "kind": "topp_stillastaende", "lane": "arbete", "niva": 3, "ref": "2026-05-22-merlinstruction-delaware-deklaration", "titel": "Deklaration Merlinstruction Inc (Delaware)"}, "wakeAgent": true}
  => WAKE  interrupt: topp_stillastaende [arbete] 2026-05-22-merlinstruction-delaware-deklaration  (niva 3)
           batch:     topp_stillastaende [liv] 2026-04-04-the-great-dump  (niva 3)
           batch:     ooda_drift [arbete] kontrakt_utan_projekt  (niva 1)
-- 1b. Thursday 11:30, nothing new  (--now 2026-12-10T11:30:00+01:00)
  {"wakeAgent": false}
  => silent tick
-- 1c. Saturday 11:00, quiet hours  (--now 2026-12-12T11:00:00+01:00)
  {"wakeAgent": false}
  => silent tick
  copy unchanged by the sensor: yes
  state file keys: ['batched', 'last_round', 'signals', 'states', 'version'] | signals: 3 | states: 197 | batched: 2
## 2. the copy migrated by the E9a binary (K=/home/pierre-emil/src/koherent/.worktrees/t_16190bf9/target/release/koherent)
  top case: 2026-05-22-merlinstruction-delaware-deklaration | B=2026-06-11-sd-kampanjtidning waits on C=2026-07-01-merlinstruction-inc-bokforing | E=2026-10-06-publierai-id-n2-relationen-hem not-before 2026-12-11 | D=2026-10-05-publierai-aterflodet-bygg waits on anna-berg since 2026-11-20
-- 2a. Thursday 15:30, first round on the migrated copy  (--now 2026-12-10T15:30:00+01:00)
  {"batch": [{"detalj": {"arbetsdagar_utan_rorelse": 113, "position": 1}, "kind": "topp_stillastaende", "lane": "liv", "niva": 3, "ref": "2026-04-04-the-great-dump", "titel": "The Great Dump"}, {"detalj": {"antal": 2, "exempel": [{"id": "faktureringsavtal-qip", "titel": "Avtal: Faktureringsupplägg QIP Systems AB"}, {"id": "konsultavtal-adbo-sd", "titel": "Avtal: Konsultuppdrag ADBO AB (Sverigedemokraterna)"}]}, "kind": "ooda_drift", "lane": "arbete", "niva": 1, "ref": "kontrakt_utan_projekt", "titel": "2 x kontrakt_utan_projekt"}], "interrupt": {"detalj": {"arbetsdagar": 14, "person": "anna-berg"}, "kind": "vantar_pa_person", "lane": "arbete", "niva": 2, "ref": "2026-10-05-publierai-aterflodet-bygg", "titel": "Återflödet: kommentar → prövning → uppdatering"}, "wakeAgent": true}
  => WAKE  interrupt: vantar_pa_person [arbete] 2026-10-05-publierai-aterflodet-bygg  (niva 2)
           batch:     topp_stillastaende [liv] 2026-04-04-the-great-dump  (niva 3)
           batch:     ooda_drift [arbete] kontrakt_utan_projekt  (niva 1)
-- 2b. Thursday 16:00, nothing new  (--now 2026-12-10T16:00:00+01:00)
  {"wakeAgent": false}
  => silent tick
-- 2c. Thursday 16:30, after C was closed  (--now 2026-12-10T16:30:00+01:00)
  {"batch": [], "interrupt": {"detalj": {"fran": "beroende", "position": 2}, "kind": "nyss_redo", "lane": "arbete", "niva": 1, "ref": "2026-06-11-sd-kampanjtidning", "titel": "SD Kampanjtidning — Research & Redaktion"}, "wakeAgent": true}
  => WAKE  interrupt: nyss_redo [arbete] 2026-06-11-sd-kampanjtidning  (niva 1)
-- 2d. Thursday 17:00, edge-triggered: silent again  (--now 2026-12-10T17:00:00+01:00)
  {"wakeAgent": false}
  => silent tick
-- 2e. Friday 09:00, E woke at midnight (not_before 2026-12-11)  (--now 2026-12-11T09:00:00+01:00)
  {"batch": [{"detalj": {"assignee": "builder", "status": "running", "tenant": "koherent", "timmar_utan_heartbeat": 17}, "kind": "kanban_fast", "lane": null, "niva": 2, "ref": "t_6f5ef916", "titel": "E9b Puls v2: sensor utan tokens med initiativ utan tjat"}], "interrupt": {"detalj": {"fran": "schemalagt", "position": 3}, "kind": "nyss_redo", "lane": "arbete", "niva": 1, "ref": "2026-10-06-publierai-id-n2-relationen-hem", "titel": "N2: relationen flyttar hem till kundens installation"}, "wakeAgent": true}
  => WAKE  interrupt: nyss_redo [arbete] 2026-10-06-publierai-id-n2-relationen-hem  (niva 1)
           batch:     kanban_fast [None] t_6f5ef916  (niva 2)
## 3. briefs on the migrated copy
-- morgon, Friday 07:30
  toppen   : {'arbete': '2026-05-22-merlinstruction-delaware-deklaration', 'liv': '2026-04-04-the-great-dump'}
  kon      : {"arbete": {"beroende": 1, "redo": 165, "schemalagt": 0}, "liv": {"beroende": 0, "redo": 30, "schemalagt": 0}}
  vaknat   : [('2026-10-06-publierai-id-n2-relationen-hem', ['not_before'])]
  vantar PE: {'gates': [], 'kort': []}
  batchat  : [('topp_stillastaende', '2026-04-04-the-great-dump'), ('ooda_drift', 'kontrakt_utan_projekt'), ('kanban_fast', 't_6f5ef916')]
-- kvall, Thursday 18:30
  klart idag arenden: 7 | kort: 6
  flyttat idag      : [('case.ranked', '2026-05-22-merlinstruction-delaware-deklaration'), ('case.dependency_added', '2026-06-11-sd-kampanjtidning'), ('case.scheduled', '2026-10-06-publierai-id-n2-relationen-hem'), ('case.dependency_added', '2026-10-05-publierai-aterflodet-bygg')]
## live database untouched: cases.rank columns in live=0, real puls-state.json exists=no
```

---

# Etapp E9c — Relationsradar: när det är dags att höra av sig

**Case:** `2026-12-10-e9-prio-ko-rangordning-beroenden-och-puls-v2` (E9c. Samma sensorfilosofi som pulsen i §9, men för personer i stället för ärenden. Sammanslagen med E9a och E9b i `wt/e9c-merge`; avsnittet skrevs i `wt/e9c-relationsradar`.)
**Repository:** `/home/pierre-emil/src/koherent` (gren `wt/e9c-relationsradar`, godkänd @ `ae96c3b`)
**Gate:** `scripts/kanban-gate.sh` täcker nu allt: cargo build --release, cargo test, clippy -D warnings, `tests/puls` och `tests/relationsradar`.

## 10. Relationsradar — när det är dags att höra av sig (E9c)

**Gren:** `wt/e9c-relationsradar` · **Repository:** `/home/pierre-emil/src/koherent`
**Beslut (Pierre-Emil 2026-12-10):** radarn bevakar **samtliga** relationstyper (kund, partner, lead, kollega, vän, familj, leverantör).

### 10.1 Mål

En sensor utan språkmodell som vet när det är dags att höra av sig till en person: återkoppling till dem Pierre-Emil vill göra affärer med, och att hålla kontakten varm med vänner och familj. Sensorn **läser bara**. Den skriver aldrig i personfilerna, skickar aldrig något och har ingen egen schemaläggning.

### 10.2 Filer

| Fil | Roll |
|---|---|
| `scripts/koherent_relationsradar.py` | Sensorn (endast stdlib). |
| `scripts/relationsradar-defaults.json` | Standardkadens per relation, uteslutna relationer, statusar som hoppas över, antal dagars paus, nyckelord för öppna trådar. |
| `tests/relationsradar/` | `test_relationsradar.py` + fixturfiler i `fixtures/people/`. |
| `~/.local/share/koherent/relationsradar-state.json` | Pulsloggen (enda filen sensorn skriver). |

### 10.3 Indata

- **Personfiler:** `~/Documents/Pierre-Emil/people/**/*.md` med frontmatter. Filer utan frontmatter eller utan `relation:` (ägarfilerna `pierre-emil`, `solveig`) hoppas över.
- **Waiting-ärenden:** `cases` i `koherent.db` med `status = 'waiting'` (öppnas `mode=ro`). Saknas databasen ger det en varning, inte ett fel.

### 10.4 Regler

1. **Senaste kontakt** = det senaste datumet som är `<=` idag på en rad i `## Interactions` (`- YYYY-MM-DD: …`, även `- **YYYY-MM-DD …`). Framtida datum (planerade möten) räknas inte. Finns inga sådana rader används frontmatterns `updated` (`kalla: "updated"`; filens ändringsdatum är en svagare signal än en loggad kontakt).
2. **Förfallen**, i fallande prioritet:
   1. `next-touch: YYYY-MM-DD` i frontmattern: förfallen när datumet är `<=` idag, `forfallen_dagar` = idag − next-touch. Ligger datumet framåt är personen inte förfallen, hur länge sedan sist det än är.
   2. `cadence: 14d` (`d`, `w` = 7 dagar, `m` = 30 dagar), eller `cadence: none` för att stänga av personen.
   3. Standard per relation ur `relationsradar-defaults.json`: client 21d, family 21d, friend 30d, Samarbetspartner 30d, professional 30d, colleague 45d, contact 60d, vendor 90d. En sammansatt relation (`Samarbetspartner, vän`) får den kortaste kadensen av de kända delarna.
   Förfallen när `dagar_sedan > kadens` (exakt på kadensen är inte förfallet). `forfallen_dagar` = `dagar_sedan − kadens`.
3. **Uteslutna:** relationerna `adversary` och `pet`, `status: inactive|archived|deceased`, relationer utan standardkadens (varning), ogiltiga `cadence`/`next-touch` (varning, faller tillbaka på standard).
4. **Öppna trådar** (en person kan vara både förfallen och ha en öppen tråd). Signaltyper i `signaler`:
   - `waiting_arende`: personens `name` (versaler och diakritiska tecken ignoreras, hela ord) finns i `status_detail` på ett waiting-ärende.
   - `waiting_arende_lank`: personfilen länkar `[[planning/cases/<id>]]` till ett waiting-ärende.
   - `text`: en rad om `faktur…` eller `offert…` under `## Context`, `## Interactions`, `## Notes` m.fl. Rubrikblocket under H1 (Role/Relation) och `## Active Cases & Projects` räknas inte.
   Signalen är medvetet enkel: den vet inte att en faktura sedan betalats. Agenten kontrollerar det innan den skriver (se §10.6).

### 10.5 Utskrift

Deterministisk JSON utan tidsstämplar. Samma indata ger samma bytes.

```json
{
  "wakeAgent": true,
  "forfallna": [
    {"slug": "…", "namn": "…", "relation": "client", "organisation": "…",
     "senaste_kontakt": "2026-05-25", "kalla": "interactions", "dagar_sedan": 199,
     "kadens_dagar": 21, "kadens_kalla": "standard", "next_touch": null,
     "forfallen_dagar": 178, "fil": "/…/people/alexander-hubel.md"}
  ],
  "oppna_tradar": [
    {"slug": "…", "…": "samma basfält", "signaler": [{"typ": "waiting_arende", "arende": "<case-id>", "status_detail": "…"}]}
  ],
  "kvar_till_nasta_korning": {"forfallna": 25, "oppna_tradar": 0},
  "varningar": ["…"]
}
```

- `forfallna` sorteras på `forfallen_dagar` (störst först), därefter `slug`. `oppna_tradar` sorteras på `dagar_sedan` (störst först), därefter `slug`.
- `kadens_kalla` är `frontmatter`, `standard` eller `next-touch`. `kvar_till_nasta_korning` och `varningar` finns bara när de behövs.
- Finns inget nytt skrivs exakt `{"wakeAgent": false}`.

**Pulslogg.** Sensorn skriver varje person den tar upp (datum) i `relationsradar-state.json` (`{"version":1,"surfaced":{"<slug>":"YYYY-MM-DD"}}`). En person i loggen tas inte upp igen förrän 7 dagar gått (`suppress_days`), varken som förfallen eller som öppen tråd. Loggen skrivs atomiskt. En trasig logg behandlas som tom (varning).

**Tak per körning.** Högst 5 förfallna och 5 öppna trådar tas upp (`--max-forfallna`, `--max-tradar`). Bara de som tas upp loggas, så resten kommer nästa körning. Det är avsiktligt: första körningen mot de riktiga filerna ger en lång kö av gammal skuld (se Bilaga C), och agenten ska inte översvämma Hermes inkorg.

**Flaggor.** `--people-dir`, `--db`, `--state`, `--defaults`, `--today YYYY-MM-DD`, `--dry-run` (skriv inte pulsloggen), `--max-forfallna N`, `--max-tradar N`.

### 10.6 Så använder agenten som väcks utskriften

Agenten (profil `projektledare`) väcks bara när `wakeAgent` är `true`. Den får JSON-utskriften som indata och gör, per person i `forfallna` och `oppna_tradar` (högst 1 avbrott per pulsrunda, resten batchas i samma inkorgsmeddelande):

1. **Läs sammanhanget** i personfilen (`fil`) och länkade ärenden, och sök i Gmail efter senaste tråden med personen. För `oppna_tradar` ska den kontrollera att tråden verkligen fortfarande är öppen (är fakturan betald, har offerten fått svar?). Är den löst: hoppa över personen och nämn det i inkorgsmeddelandet.
2. **Skapa ett Gmail-utkast** (`draft_gmail_message`), ett per person, på personens språk och i Pierre-Emils ton. Ämne och text bygger på sammanhanget (återkoppling på offert, påminnelse om faktura, "hur har du det?" för vän och familj). Agenten **skickar aldrig** (`send_gmail_message` används inte).
3. **Skriv ingenting i personfilen.** En rad i personens `## Interactions` läggs till först när Pierre-Emil själv har skickat (agenten ser det i Gmail Skickat eller får beskedet av Pierre-Emil). Raden har formen `- YYYY-MM-DD: <kort beskrivning>` så att nästa körning ser kontakten och kadensen räknas om. Agenten lägger heller aldrig till `cadence:` eller `next-touch:` i personfiler: förslag om det går som en rad i inkorgsmeddelandet till Pierre-Emil.
4. **Leverera till Hermes inkorg:** ett kort svenskt meddelande per körning. Förfallna först (störst försening överst), sedan öppna trådar. Per person: namn, relation, dagar sedan sist, och länk till utkastet. Max ~10 rader. Ingen Telegram.
5. Gör inget externt, inget som rör pengar och inga nya ärenden (autonomitrappan i `koherent-puls`). Behövs ett beslut öppnas en gate.

Föreslagen agentprompt (`--skill koherent-puls`):

> Relationsradarn har hittat personer att höra av sig till (JSON ovan). Följ kontraktet "E9c Relationsradar" §10.6 i `contracts/e9-prio-queue.md`: verifiera varje öppen tråd mot Gmail, skapa ett utkast per person (skicka aldrig), skriv inte i personfiler, leverera en kort sammanfattning till inkorgen.

### 10.7 Aktivering (körs av människa; Builder har inte gjort något av detta)

```bash
# Installera sensorn i pulsprofilens skriptmapp (båda filerna; skriptet läser defaults bredvid sig)
install -m 755 scripts/koherent_relationsradar.py ~/.hermes/profiles/projektledare/scripts/
install -m 644 scripts/relationsradar-defaults.json ~/.hermes/profiles/projektledare/scripts/

# Torrkörning mot de riktiga filerna (skriver inte pulsloggen, ändrar inga filer)
python3 ~/.hermes/profiles/projektledare/scripts/koherent_relationsradar.py --dry-run

# Cron: vardagar 08:00 (tysta timmar: inga helger, inget efter 19). Agenten väcks bara när wakeAgent = true.
hermes -p projektledare cron create --name relationsradar \
  --script koherent_relationsradar.py --skill koherent-puls --deliver inbox \
  '0 8 * * 1-5' '<agentprompten ovan>'

# Avaktivera
hermes -p projektledare cron pause <job-id>   # eller: cron remove <job-id>
```

`--deliver inbox` följer pulsbeslutet "Hermes inkorg" i `koherent-puls`. Avvisar `hermes cron create` målet `inbox` (det står inte i hjälptexten): använd `bot-chat:projektledare`.

**Innan aktivering:** första körningen vräker ut en lång kö av gammal skuld (30 förfallna 2026-12-10). Gå igenom listan med Pierre-Emil först: sätt `cadence:`/`next-touch:` där standarden inte stämmer (t.ex. `cadence: none` för barn i hushållet vars kontakt aldrig loggas), och lägg hellre till loggrader för kontakter som faktiskt skett. Det är Pierre-Emils förslag att besluta om, och sensorn ändrar inga personfiler.

### 10.8 Tester

```bash
python3 -m unittest discover -s tests/relationsradar -v
```

28 tester mot fixturerna i `tests/relationsradar/fixtures/people/` med fast "idag" (2026-12-10): standardkadens, frontmatterkadens, `next-touch` före kadens, `updated`-fallback, sammansatta relationer, fetstilade datum, framtida datum (ignoreras, senaste faktiska kontakt gäller), kortaste kadensen vid flera relationer, ordgräns i namnmatchningen (varken före eller efter namnet), uteslutna personer och statusar, ogiltiga värden, namnmatchning utan diakritiska tecken mot waiting-ärenden, länkar till waiting-ärenden, rubrikblock som inte räknas, `{"wakeAgent": false}`, 7-dagarsloggen (dag 6 tyst, dag 7 tillbaka), taket, trasig logg, determinism, och att personfiler, fixturer och databasen är orörda (sha256 + mtime).

## Bilaga C — Prov mot de riktiga personfilerna (E9c, 2026-12-10)

Utskriften ligger i vaulten: `products/koherent/koherent-bots/deliverables/e9c-relationsradar-prov-2026-12-10.{txt,json}` (`--dry-run`, 45 filer i `people/` med oförändrad sha256 och mtime före och efter). Utan tak: 30 förfallna, 3 öppna trådar (Alexander Hübel, Alexander Törnqvist, Christoffer Öveby), 1 varning (Johan Finot Kvarnström saknar kontaktdatum).

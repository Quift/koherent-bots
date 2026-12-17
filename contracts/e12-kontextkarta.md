# Etapp E12a — Kartan som verktyg: `koherent map <kort>` och den skrivskyddade städskannern

**Case:** `2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna`
**Repository:** `/home/pierre-emil/src/koherent` (gren `wt/e12a-kontextkarta`), arbete i worktree. Ingen push.
**Status:** aktiverat (förhandsgodkänt av pierre-emil 2026-12-16, granskas i efterhand)
**Källa:** arkitekturskissen `products/koherent/koherent-bots/e12-kontextkarta-arkitekturskiss.md` (punkt 1–9, etapptabellen i punkt 6, beslutstabellen i punkt 7, bilaga A/B). E12a-raden i punkt 6 är omfattningen. E12b–f ingår inte (§9).
**Princip (skissen, punkt 1):** *när ett kort delas ut bygger koherent en karta på en skärm — pelare → mål → kontrakt → projekt → ärende → kort, plus var materialet ligger och vad tenanten får se. Det är vad `master.md` gjorde med sin startsekvens, nu med databasen som källa.*

---

## 0. Beslut som gäller hela E12a (fråga inte om dem igen)

### 0.1 Beslut D1–D8 (Pierre-Emil 2026-12-16, skissens punkt 7)

| # | Beslut | Gäller i E12a |
|---|--------|---------------|
| D1 | **Delat.** Laptopens CLI löser kortet (läser `kanban.db`), servern ger den filtrerade kedjan via en ny REST-rutt, pluginet anropar bara CLI:t. Skäl: servern ser inte korten (alternativ B, `contracts/e6-desktop-deploy.md` §2c). | `koherent map` + `GET /api/v1/cases/{id}/context` (§4). Ingen affärslogik i Python-pluginet; E12a rör inte pluginet. |
| D2 | **Verktyg + startskill i E12a**, kommentar via `kanban_task_claimed` först i E12c. Ingen bodyinjektion, ingen fil i worktree. | `koherent map`, MCP `koherent_map` och skillen `koherent-karta` (§7). Ingen hook, ingen kommentar, inget skrivs till kortet. |
| D3 | **`org_id IS NULL` är fail closed**, plus backfill-**förslag** som Pierre-Emil godkänner (pelarprefix → org, resten ärvs). Gäller även de delade ärendena utan org som E10 lyfte (`contracts/e10-server-backend.md` rad 153). | Fail closed i kartan (§5), förslagslistor från skannern (§6). **Ingenting tillämpas.** |
| D4 | **Muren är E12d** (`pre_tool_call` på filverktyg + skanning av `terminal`/`execute_code`). OS-sandlåda (E12f) bara om ett verkligt kundkrav dyker upp. | Ingår inte. Kartans staketrad är information, inte tvång (§5.3). |
| D5 | **Nej åt båda hållen.** Klientkort ser bara sin klient-org, `koherent`-kort ser inte klienterna. Gemensamt: bara `library/`, `_system/` och skills. | Tenant-staketet (§5): ingen föräldra-/syskonorg, ingen ärvd synlighet uppåt eller nedåt. |
| D6 | **`Case:`-raden är fast kortkonvention**; koherent stämplar `tasks.case_id`. Skuggärenden `hermes-t_*` ignoreras av kartan. | Kartan **läser** `Case:` (§3.1). Stämplingen av `tasks.case_id` är E12c; skannern föreslår den bara (§6). Skuggärenden används aldrig. |
| D7 | **E9–E12-specarna registreras som `documents`** när E12-kontraktet aktiveras (kort 4 i kedjan, `archivist`). | Kartan visar `⚠ saknar documents-rad` tills dess. Ingen registrering i E12a:s kod. |
| D8 | **(a) Egen karta i koherent.** koherent.db är enda källan; gbrain är inspiration, inget beroende och ingen andra sanningskälla. | Inget gbrain-beroende. Typade kanter och `⚠ saknas`-mönstret används där de är gratis (§3.3). |

### 0.2 Kontraktsval (satta av `projektledare` så att `tester` och `builder` inte gissar; Pierre-Emil kan ändra dem vid aktiveringen)

| # | Val | Skäl |
|---|-----|------|
| C1 | E12a **ändrar inga tabeller** och skriver ingenting i `koherent.db`, `kanban.db` eller valvet. Ingen ny tabell (`tidy_proposals` är E12b). | Etappen är verktyg + läsning; provet mot kopia visar att inget ändrats. |
| C2 | Kortets fakta läses ur `kanban.db` **skrivskyddat** (SQLite `SQLITE_OPEN_READ_ONLY`, ingen init, inga migreringar). Sökvägsordning som `bridge::default_laptop_kanban_db`: `--kanban-db`, `KOHERENT_HERMES_KANBAN_DB`, `HERMES_KANBAN_DB`, `~/.hermes/kanban.db`. Hittas kortet inte i första kandidaten provas de övriga (deduplicerade) innan fel. | I en worker pekar `HERMES_KANBAN_DB` ibland på den enhetliga `koherent.db`, där `tasks` har 0 rader; utan reservvägen skulle kartan svara "kortet finns inte" för alla kort. |
| C3 | **Kartan är tom på ärende, inte på fel.** Kort utan ärende ger exit 0 och en karta med raden "Kortet saknar ärende" (§3.1 steg 6). | Agenten får starta; människan får veta vad som saknas. |
| C4 | Utdatats **budget är hård**: högst 45 rader; varje värde kapas vid 100 tecken med `…`; överskott blir `+N till: koherent map <kort> --full`. Budgeten gäller `koherent map` utan `--full`. | Skissen punkt 1. |
| C5 | E12a:s karta har **ingen `map_hash`, inget `--check` och inga avvikelseflaggor** (statusavvikelse, org `inactive`, saknade filer är E12e). Huvudet visar därför inte hash eller "färsk". Färskhetsraden visar bara indata-versionerna och dokumentens `freshness_state`. | E12a-raden i punkt 6 nämner varken hash eller flaggor; de ligger i E12e. |
| C6 | Skillen `koherent-karta` ligger som källa i repot (`skills/koherent-karta/SKILL.md`). E12a installerar den **inte** i någon profils `skills/`-mapp och rör inget under `~/.hermes/`. | "Inga ändringar utanför repot"; installationen sker vid utrullningen (Pierre-Emil eller `archivist`). |
| C7 | Vault-sökvägar skrivs i kartan vault-relativa (`products/koherent/…`) eller med `~/` för hemmappen. Valvroten kommer ur `--vault-dir`, `KOHERENT_VAULT_DIR`, annars `~/Documents/Pierre-Emil`. | Läsbarhet och stabil testdata. |

---

## 1. Mål

Ett kommando som ger en agent (och en människa) hela sammanhanget för ett kort på en skärm, utan att ett enda tenant-gränsbrott och utan att något skrivs. E12a-raden i skissens punkt 6, ordagrant:

> `koherent map <task>` (+ MCP `koherent_map`), kortlänkskaskaden, kedja + material + staketrad, person- och org-filter (fail closed), skill `koherent-karta`. Skrivskyddad `koherent tidy scan --jobs org-backfill,case-link` som skriver förslagslistor som fil (inget tillämpas).

Levereras:

1. `koherent map <kort-id> [--full] [--json] [--tenant <org>] [--kanban-db <fil>] [--vault-dir <dir>]` (§4.1) med kortlänkskaskaden (§3.1).
2. Server-rutten `GET /api/v1/cases/{id}/context?tenant=<org>` med person- och org-filter, fail closed (§4.2, §5).
3. MCP-verktyget `koherent_map` (§4.3).
4. Skillen `koherent-karta` som första åtgärd för en worker (§7).
5. `koherent tidy scan --jobs org-backfill,case-link` som skriver förslagslistor till fil och ändrar ingenting (§6).

Vad som ändras för en agent: i stället för att läsa `master.md`, `planning/**` och `grep -r` i valvet kör den `koherent map $HERMES_KANBAN_TASK` och får kedjan, klart-när, materialet och staketet ur databasen.

---

## 2. Datamodell: ingen ändring, läsmodell

### 2.1 Tabeller och fält som läses (alla skrivskyddat)

| Kartrad | Källa | Fält |
|---|---|---|
| Kort | `kanban.db` `tasks` | `id, assignee, status, tenant, workspace_kind, workspace_path, branch_name, body, idempotency_key, case_id, project_id`; `task_links(parent_id, child_id)` |
| Org | `orgs` | `id, bucket, kind, status, members_json, parent_org_id, root_dir` |
| Pelare | `pillars` | `id, title, org_id, visibility, owner_id, vault_path` |
| Mål | `goals` | `id, pillar_id, title, status, target_date, org_id` |
| Kontrakt | `contracts` | `id, goal_id, title, contract_type, status, deadline, org_id` |
| Projekt | `projects` | `id, contract_id, goal_id, title, status, priority, products_dir, vault_dir, repo_dir, org_id` |
| Ärende | `cases` | `id, project_id, pillar_id, title, status, agent_state, priority, body_md, org_id, visibility, owner_id, assignee_id, hermes_task_id, created_at` |
| Material | `documents` | `file_path, doc_kind, freshness_state, project_id, org_id` |
| Färskhet | `text_heads` | `kind, entity_id, version, content_hash` |

Kedjan följer främmande nycklar: `cases.project_id → projects.contract_id → contracts.goal_id → goals.pillar_id → pillars`. Där en nivå saknar nyckel används den genväg som finns: `projects.goal_id` när `contract_id` saknas, `cases.pillar_id` när `project_id` saknas. Ingen graf behövs (D8). Orgraden är `tasks.tenant` = `orgs.id`.

### 2.2 JSON-formen (`koherent map --json` och REST-svaret `context`)

```json
{
  "ok": true,
  "tenant": "koherent",
  "viewer": "pierre-emil",
  "card": { "id": "t_…", "assignee": "builder", "status": "…", "workspace_kind": "worktree",
            "branch": "wt/…", "gate": "required", "reviews": "critic", "repo": "~/src/koherent" },
  "link": { "via": "case_line", "case_id": "…" },
  "chain": [ { "level": "org|pillar|goal|contract|project|case",
               "id": "…", "title": "…", "status": "…", "date": "…", "open": true } ],
  "done_when": [ "…" ],
  "material": [ { "kind": "spec|read|repo|product|docs", "paths": [ "…" ], "warn": [ "…" ] } ],
  "neighbours": [ { "relation": "parent|child|depends_on|sibling", "id": "…", "title": "…", "status": "…" } ],
  "fence": { "allow": [ "…" ], "closed_rule": [ "…" ] },
  "freshness": { "heads": [ { "level": "…", "version": 1, "hash12": "…" } ],
                 "documents": { "fresh": 0, "stale": 0, "missing": 0 } },
  "truncated": { "material": 0, "neighbours": 0 }
}
```

- `chain[].open = false` betyder att hoppet är stängt för tenanten (§5.2); då saknas `id` och `title` (inget läcker).
- `link.via` är ett av `case_id`, `case_line`, `idempotency_key`, `parent_card`, `project_line`, `none` (§3.1).
- Servern fyller `chain`, `done_when`, `material.docs`, `neighbours` (ärende-grannar) och `freshness`. CLI:t lägger till `card`, `link`, korts-grannar, `material`-raderna ur kortets body samt `Repo:`/arbetsyta i `fence`. REST-svaret saknar alltså `card` och `link`.
- Utdata är deterministisk: listor sorterade enligt §3.3, inga tidsstämplar i JSON.

---

## 3. Länkning och innehåll

### 3.1 Kortlänkskaskaden (första träffen gäller)

CLI:t bygger kandidater lokalt och provar dem i ordning mot servern (eller den lokala databasen). En kandidat räknas bara som träff om ärendet finns och tillhör tenanten (§5); annars provas nästa steg. `403` stoppar kaskaden (åtkomst nekad, §4.1 exit 4).

| Steg | Källa | Regel |
|---|---|---|
| 1 | `tasks.case_id` | icke-tomt värde |
| 2 | `Case: <id>` i kortets body | första raden som börjar med `Case:` (versaler/gemener, inledande blanksteg tillåtet), värdet = första ordet efter kolonet |
| 3 | `idempotency_key` | prefixet `koherent:` följt av ärende-id (resten av nyckeln); nycklar utan prefixet (t.ex. `e11-vault-to-db-2026-12-11`) ger ingen träff |
| 4 | förälderkort via `task_links` | steg 1–3 på direkta föräldrar, äldst först, en nivå djupt |
| 5 | `Projekt: <id>` i body | ger bara projekt: kedjan visas till och med projektet, ärenderaden blir `⚠ saknas` |
| 6 | inget | kartan skriver **"Kortet saknar ärende"** med tenant och `Repo:`, och raden `förslag: lägg "Case: <ärende-id>" överst i kortets body` |

Skuggärenden (`cases.hermes_task_id` med `hermes-t_*`) ger aldrig träff, även om ett `Case:` råkar peka på ett (D6). Kort utan `tasks.tenant` ger exit 6 (§4.1).

### 3.2 Kartans form (exakt layout; rubrikerna är fasta)

```
KONTEXTKARTA  kort <id> · <assignee> · tenant <org>
för <actor> (token) · <ÅÅÅÅ-MM-DD> · staket: org_id = <org>

KEDJAN
 Org       <id> (<bucket>/<kind> · medlemmar: <lista>)
 Pelare    <titel>                                   [<id>]
 Mål       <titel> · <status> · mål <target_date>
 Kontrakt  <titel> (<contract_type>) · <status> · deadline <deadline>
 Projekt   <titel> · <status> · <priority>  [<id>]
 Ärende    <titel> · <status>/<agent_state> · <priority>
           [<id>]
 Kort      <id> · <assignee> · <workspace_kind> <branch> · Gate: <…> · Reviews: <…>
           efter: <id> (<status>) · granskas av: <id> (<assignee>, <status>)

KLART NÄR (ärendets brief)
 <max 3 rader>

MATERIAL
 spec    …        ⚠ saknar documents-rad
 läs     …
 repo    …
 produkt …
 docs    <n> fresh · ⚠ stale: … · ⚠ missing: …

GRANNAR  <max 4, en rad vardera>

STAKET   tillåtet: <rötter>
         stängt: <regel>

FÄRSKHET indata: pelare v<n> <hash12> · mål v<n> <hash12> · …
MER      koherent show <ärende> · koherent record get case <id> · koherent map <kort> --full
```

Regler:

1. **Budget (C4):** högst 45 rader totalt. Värstafallet är räknat så att taket håller utan särregler: huvud 2, kedjan 1+9 (sju nivåer + två radbrytningar för ärende-id och kortets länkar), klart-när 1+3, material 1+8, grannar 1+4 (+1 överskottsrad), staket 1+3, färskhet 1+2, mer 1, blankrader högst 6.
2. **Klart när** är raden/raderna under `Klart när` i `cases.body_md` (rubrik eller etikett `Klart när`, versaler/gemener oviktigt), max 3 rader. Kontraktets acceptans tas inte med i E12a (kontraktets brödtext lämnas bort enligt skissens punkt 1; läs vidare med `koherent record get contract <id>`).
3. **Brödtext i pelare, mål och kontrakt** visas aldrig, bara titel och id. Kommentarer, historik, kalender, notiser och journal visas aldrig. Stängda ärenden äldre än föregående ärende visas aldrig.
4. **Material** (max 8 rader, en rad per slag, flera vägar åtskilda av ` · `):
   - `spec`: vägar i ärendets rad/rubrik `Specifikation` (bakåtciterade vägar, backticks). `⚠ saknar documents-rad` när vägen saknar rad i `documents` (D7 gör det till en ren avvikelse tills archivist registrerat dem).
   - `läs`: bakåtciterade vägar (innehåller `/` eller slutar på `.md`/`.rs`/`.toml`) i kortets sektion `## Läs först`.
   - `repo`: kortets `Repo:`-rad (eller `projects.repo_dir`), `produkt`: `projects.products_dir` (eller vald orgs `orgs.root_dir`, annars `products/<tenant>`).
   - `docs`: `documents` för projektet: antal `fresh`; `stale`/`missing` listas med väg och `⚠`.
   - **Org-agnostiskt filter:** en väg som innehåller `products/<x>/`, `professional/<x>/` eller `personal/<x>/` med `<x>` ≠ tenant tas bort ur materialet (utan notis, och utan att ett annat orgnamn syns).
5. **Grannar** (max 4, prioritetsordning, äldst först inom varje): `parent` (förälderkort), `child` (barnkort), `depends_on` (ärenden på raden `Beror på:` i ärendets brief som finns och tillhör tenanten), `sibling` (andra ärenden i samma projekt och org, aktiva före stängda, senast skapade först; skuggärenden räknas inte). Överskott: `+N till: koherent map <kort> --full`.
6. **Staket** enligt §5.3.
7. **Färskhet** (C5): `text_heads` version + `content_hash[..12]` för varje nivå i kedjan som har en head, samt `documents`-antal per `freshness_state`. Saknas head för en nivå skrivs `v–`.
8. **Etiketter vid luckor** (D8, `⚠ saknas`): nivå utan nyckel i kedjan skrivs `⚠ saknas` med föregående nivå som skäl (t.ex. `Mål  ⚠ saknas (pelare utan mål)`); stängt hopp skrivs enligt §5.2. Raden saknas aldrig; kedjan har alltid samma sju rubriker.
9. **`--full`** lyfter radtaket och 100-teckenskapet och visar alla grannar och alla materialrader. `--full` lyfter aldrig staketet.
10. Rad → källa är dokumenterad i koden (en kommentar per rad) så att provet i bilaga A kan visa den.

### 3.3 Ordning och determinism

Kedjenivåer i fast ordning. Grannar och material sorteras enligt reglerna ovan, därefter på id/väg som tiebreak. Samma databas + samma kort + samma dag ger byte-identisk utdata. Typade kanter ur `text_heads.front_md` och wikilänkar ingår **inte** i E12a (valfritt tillägg senare enligt D8).

---

## 4. CLI, REST och MCP

### 4.1 CLI

| Kommando | Ger |
|---|---|
| `koherent map <kort-id> [--full] [--tenant <org>] [--kanban-db <fil>] [--vault-dir <dir>]` | kartan i §3.2 som markdown på stdout; med global `--json` JSON enligt §2.2 |
| `koherent tidy scan --jobs org-backfill,case-link [--out <dir>] [--kanban-db <fil>]` | §6 |

Beteende:

- **Klientläge** (token mot server, laptop): läser kortet ur `kanban.db` (C2), tar `tenant` ur `tasks.tenant` (`--tenant` åsidosätter, för felsökning), kör kaskaden (§3.1) med `GET /api/v1/cases/{id}/context?tenant=…` och renderar. Med Solveigs token på Solveigs laptop hämtas allt med hennes token; Pierre-Emils kedja kan aldrig nå henne.
- **Lokalt läge** (P52 före cutover): kedjan läses direkt ur `koherent.db` med samma byggfunktion som REST-handlern; kortet läses ändå ur `kanban.db`. `--actor <id>` bestämmer betraktaren (standard som övriga kommandon).
- Samma byggfunktion `build_context(db, viewer, case_id, tenant, full)` används av REST och lokalt läge, så att utdata är identisk (test, §8).
- **Exitkoder:** 0 karta skriven (även "saknar ärende"); 2 felaktiga argument; 3 kortet finns inte i någon kandidat-`kanban.db` (felet nämner de sökta sökvägarna); 4 åtkomst nekad för tenanten (skriver bara `Åtkomst nekad för tenant <org>`, inga titlar eller id:n); 5 servern onåbar; 6 kortet saknar `tenant`.
- `koherent map` och `koherent tidy scan` skriver aldrig till någon databas och skapar ingen fil (utom `tidy scan --out`). I lokalt läge dispatchas de **före** `Database::open`/`ensure_actor` i `main.rs` (som annars skapar filen, migrerar schemat, skriver en actor-rad och `bar-*.json`/`calendar-*.ics` bredvid databasen) och öppnar `koherent.db` med `SQLITE_OPEN_READ_ONLY`: en `chmod 0400`-kopia, en okänd `--actor` och en obefintlig `--db` ger inga nya filer och ingen skriven rad (Bilaga A, punkt 5).

### 4.2 REST (e10 §1-reglerna: Bearer-token, samma JSON-form, visibility per person)

| Ändpunkt | Svar |
|---|---|
| `GET /api/v1/cases/{id}/context?tenant=<org>[&full=1]` | `{ ok, context }` med formen i §2.2 (utan `card`/`link`) |
| `GET /api/v1/context?tenant=<org>[&project=<id>][&full=1]` | samma svar för kort utan ärende: ankaret är `Projekt:`-raden (`project`) eller bara orgen (inget `project`); kedjan under ankaret följer samma staket och samma 400/401/403/404-regler som ovan |

Fel: `400` (saknad eller tom `tenant`, okänd org), `401` (ingen/ogiltig token), `403` (betraktaren får inte se tenanten eller ärendet; svarskroppen är generisk och innehåller ingen titel eller id), `404` (ärendet finns inte **eller** tillhör inte tenanten; samma svar i båda fallen). Ingen skrivning över REST i E12a. Rutten registreras i `src/server.rs` bredvid övriga `/cases/{id}/…`-rutter och ändrar inga befintliga.

### 4.3 MCP (`koherent mcp` lokal; klientläge vägrar mcp, som i E11 §5.3)

| Verktyg | Argument |
|---|---|
| `koherent_map` | `task` (kort-id), valfri `full` (bool), valfri `tenant` |

Svaret är samma markdown som CLI (och `--json` motsvaras av att strukturen läggs i `structuredContent`/`content` på samma sätt som övriga verktyg). Agenter i klientläge använder CLI:t; MCP-verktyget gäller P52 före cutover.

---

## 5. Tenant-staket (fail closed)

Skissens punkt 4, lager 1 och 2 (lager 3, muren, är E12d).

### 5.1 Lager 1 — person (finns)

Token → actor → `can_view_in_org`: private/owner/assignee, `orgs.members_json`. En mänsklig betraktare som inte är medlem i tenant-orgen får `403` direkt, innan någon post läses. **Notera:** `can_view_in_org` släpper igenom agent-/systemaktörer över alla orgs; därför räcker lager 1 inte ensamt (se 5.2).

### 5.2 Lager 2 — tenant (nytt)

- Kortets `tasks.tenant` = `orgs.id`. En post visas bara om `org_id = tenant` **och** betraktaren får se den (`can_view_in_org` per hopp).
- **`org_id IS NULL` är stängt** på varje nivå (D3), även när posten ser ut att höra till tenanten.
- **Fail closed per hopp:** ett stängt hopp förmedlar ingen väg vidare. Kedjan stoppar vid första stängda nivån; nivåerna ovanför och under visas som `—` utan id, titel eller orgnamn. Stängt hopp skrivs `⚠ <nivå> ej tillgänglig för tenanten` (en enda rad per nivå, utan skäl). Kartan nämner aldrig att en annan org finns.
- Pelare/mål/kontrakt/projekt/ärende filtreras var för sig mot `org_id`; syskonärenden, `documents` och `Beror på`-länkar filtreras på samma sätt.
- Ärendets `visibility = private` följer `can_view`: bara ägare/assignee ser det.
- D5: ingen ärvd synlighet. `parent_org_id` används aldrig för att vidga staketet.
- **Känd gräns (dokumenteras i koden och i skillen):** servern ser inte korten (D1) och kan därför inte verifiera att `tenant` är kortets tenant. En agent-token som skickar fel `tenant` får den tenantens karta. Bindningen kort ↔ token hör till E12c/E12d.

### 5.3 Staketraden i kartan (information, inget tvång i E12a)

- **Tillåtet** (specifikt): kortets `Repo:` med `/**`, tenantens produktrot (`products_dir`, annars `products/<tenant>/**`), kortets arbetsyta, samt gemensamt `library/`, `_system/` och skills (D5).
- **Stängt** (generisk regel, utan orgnamn): `övriga products/<org>/ · planning/ + journaling/ + people/ som filer (läs via koherent record get / koherent search)`.
- Raden bygger bara på tenanten och kortet; den listar ingen annan org.
- `orgs.root_dir` är tomt för alla orgs idag; org → rot-tabellen fylls i E12d. Tills dess används `products/<tenant>` (C7).

---

## 6. Skannern: `koherent tidy scan --jobs org-backfill,case-link` (skrivskyddad)

Första städjobben ur skissens punkt 9 (M1 och M2), bara läsning och förslagsfiler. **Tillämpning, godkännande och `tidy_proposals` är E12b.**

### 6.1 Kommandot

`koherent tidy scan --jobs <csv> [--out <dir>] [--kanban-db <fil>]`. `--jobs` accepterar `org-backfill` och `case-link`; andra värden ger exit 2. `--out` är standard `~/.local/share/koherent/tidy/` och skapas om den saknas. Det är **den enda skrivningen** kommandot gör; databaser och valv rörs inte. Klientläge: stöds inte (som `import-vault`); skannern körs mot en lokal `koherent.db` eller en kopia.

### 6.2 `org-backfill` (M1)

Hittar rader med `org_id IS NULL` i `pillars, goals, contracts, projects, cases, documents` och föreslår org:

| Nivå | Regel |
|---|---|
| `pillars` | pelar-id:ts prefix före första `-` ur denna tabell: `merlinstruction-`→`merlinstruction`, `pierre-`→`pierre-emil`, `solveig-`→`solveig`, `koherent-`→`koherent`, `publierai-`→`publierai`, `famille-`→`famille`. Okänt prefix (t.ex. `f0-`) ger **inget förslag**, raden hamnar under `utan_förslag` med skäl |
| `goals` | ärver pelarens org (befintlig eller föreslagen); utan pelare: `utan_förslag` |
| `contracts` | ärver målets; utan mål: `utan_förslag` |
| `projects` | ärver kontraktets, annars målets; annars `utan_förslag` |
| `cases` | ärver projektets, annars `cases.pillar_id`:s; skuggärenden (`hermes_task_id` med `hermes-t_*`) hoppas över (M4, inte E12a); övriga utan förälder: förslag med `confidence: "osäker"` bara om exakt en org-id förekommer som helt ord i titeln, annars `utan_förslag` |
| `documents` | ärver projektets (annars ärendets) |

Varje förslag har `confidence`: `säker` (direkt prefix eller ärvt från rad som redan har `org_id` i databasen), `ärvd` (ärvt från ett annat förslag i samma körning), `osäker` (titelmatch). Förslag på `org_id` flyttar staketet och är alltid gate-ärenden i E12b, även de `säkra`.

### 6.3 `case-link` (M2)

Läser kort ur `kanban.db` (C2) som saknar `tasks.case_id` och kör kaskaden §3.1 (steg 2–4; steg 1 är redan tomt) mot `cases`. Varje kort hamnar i en av grupperna `förslag` (`case_id`, `via`), `saknar_ärende` (steg 5/6, med `tenant` och `Repo:`) eller `redan_länkat` (har redan `case_id`; räknas, listas inte).

### 6.4 Utdata

I `--out`: `org-backfill.json`, `org-backfill.md`, `case-link.json`, `case-link.md` (bara för de jobb som valts). JSON är deterministisk (sorterad på tabell + id, **inga tidsstämplar**) och bär `findings_hash` = BLAKE3 över de sorterade fynden (för E12b:s `wakeAgent:false`). Markdown-filen är en läsbar rendering; sanningen blir tabellen i E12b (inga muterbara listor i markdown). Stdout: en sammanfattning med antal per jobb och grupp. Två körningar mot oförändrad data ger byte-identiska filer.

---

## 7. Skillen `koherent-karta`

`skills/koherent-karta/SKILL.md` i repot (C6). Frontmatter: `name: koherent-karta`, `description` högst 60 tecken och börjar med "Use when". Innehåll (kort, under 40 rader):

1. **Första åtgärd:** `koherent map $HERMES_KANBAN_TASK` (motsvarar startsekvensen i `master.md`).
2. Så läses kartan: kedjan, klart-när, material, staket; `--full` för mer; `koherent record get <slag> <id>` och `koherent search` i stället för `grep -r` i valvet.
3. Kartan saknar ärende → agenten säger det i kortets första kommentar och fortsätter med kortets egen body; inga Case:-rader skapas av agenten.
4. Stängda rötter i staketraden läses via `koherent record get`/`koherent search`, aldrig som filer.
5. Gränsen från §5.2 (servern kan inte verifiera tenanten) står med, med rådet att inte ange `--tenant` själv.

Skillen är på svenska och framställer varje steg som ett val med skäl ("Börja med X eftersom Y"), utan plikt-språk.

---

## 8. Klart när

Varje rad nedan kan bli ett eller flera test för `tester` (testfil `tests/e12a_context_map.rs`, skannern `tests/e12a_tidy_scan.rs`). Tester som behöver ett kort bygger en egen `kanban.db`-fixtur; inget test rör `~/.hermes` eller den levande databasen.

**Kontraktet och bygget**

- [ ] **E12a-01** `contracts/e12-kontextkarta.md` (denna fil) finns och är aktiverad av Pierre-Emil.
- [ ] **E12a-02** `cargo build`, `cargo test` och `cargo clippy -- -D warnings` är gröna med alla tester nedan.

**Kortlänkskaskaden (§3.1)**

- [ ] **E12a-03** Steg för steg: ett kort med bara `tasks.case_id` länkas via steg 1; ett kort med bara `Case:`-rad via steg 2 (inklusive gemener/inledande blanksteg); ett kort med bara `idempotency_key = koherent:<id>` via steg 3; ett kort med bara ett förälderkort som har `Case:` via steg 4. `link.via` anger rätt steg i varje fall.
- [ ] **E12a-04** Ordningen gäller: ett kort där steg 1 och 2 pekar på olika ärenden får steg 1. En `idempotency_key` utan `koherent:`-prefix (`e11-vault-to-db-2026-12-11`) ger ingen träff.
- [ ] **E12a-05** En `Case:`-rad som pekar på ett ärende som inte finns faller vidare till nästa steg i stället för att ge fel.
- [ ] **E12a-06** `Case:` som pekar på ett skuggärende (`hermes_task_id = hermes-t_…`) ger ingen träff och kartan använder aldrig skuggärendet.
- [ ] **E12a-07** Kort utan ärende (steg 6): exit 0, utdata innehåller exakt raden "Kortet saknar ärende", kortets tenant och `Repo:`, förslagsraden med `Case:`, och **ingen** kedja nedanför orgraden. Ett kort med bara `Projekt: <id>` (steg 5) visar kedjan till och med projektet och `Ärende ⚠ saknas`.

**Fail closed och person-/tenantfilter (§5)**

- [ ] **E12a-08** `org_id IS NULL` på varje nivå (pelare, mål, kontrakt, projekt, ärende, dokument) ger ett stängt hopp: raden skrivs `⚠ <nivå> ej tillgänglig för tenanten`, kedjan stoppar där, och varken id eller titel för den raden eller något under den finns i utdata (jämför hela utdata mot en blocklista av titlar).
- [ ] **E12a-09** Ett hopp med `org_id` ≠ tenant behandlas som NULL (samma rad, inga titlar), och utdata innehåller inget annat orgnamn eller id än tenantens (även syskonärenden, `documents` och `Beror på`-länkar filtreras).
- [ ] **E12a-10** **Solveigs token får noll koherent-titlar:** `GET …/context?tenant=koherent` med Solveigs token (människa, ej medlem i `koherent`) ger `403` med generisk kropp; `koherent map` ger exit 4 och bara raden `Åtkomst nekad för tenant koherent`. Samma med `--actor solveig` i lokalt läge. Hela utdata saknar varje titel i fixturens koherent-kedja.
- [ ] **E12a-11** En mänsklig betraktare som är medlem ser kedjan; ett privat ärende (`visibility=private`) syns bara för ägare/assignee (`403` för andra).
- [ ] **E12a-12** `404` för ett ärende som inte finns och för ett ärende som tillhör en annan org: identiskt svar. `400` utan `tenant`. `401` utan token.
- [ ] **E12a-13** `parent_org_id` vidgar aldrig staketet (D5): en tenant med föräldra-org ser inte föräldra-orgens poster, och föräldra-tenanten ser inte barnets.
- [ ] **E12a-14** Materialvägar under `products/<annan-org>/`, `professional/<annan-org>/` eller `personal/<annan-org>/` (ur kortets `## Läs först` eller ärendets `Specifikation`) är borta ur utdata; vägar under tenantens egen rot finns kvar.

**Kartans innehåll och form (§3.2)**

- [ ] **E12a-15** Rad för rad mot databasen: för en fixtur (syntetisk kedja pelare → ärende + kort med `task_links`) matchar varje rad i kartan sin källa enligt tabellen i §2.1 (titel, status, datum, id). Huvudet nämner kort, assignee, tenant, actor.
- [ ] **E12a-16** **≤ 45 rader:** en fixtur med maximalt fyllda sektioner (långa titlar, 12 materialvägar, 9 grannar, 5 stale-dokument, en klart-när-text på 8 rader) ger högst 45 rader utan `--full`, och varje värde är högst 100 tecken (efter etiketten) med `…` som avslut när det kapats. Överskott ger `+N till: koherent map <kort> --full`.
- [ ] **E12a-17** `--full` visar alla grannar och alla materialrader men samma staket (test: en fixtur med 12 grannar visar 4 utan och 12 med `--full`; en stängd rad förblir stängd).
- [ ] **E12a-18** Klart när visar högst 3 rader ur `cases.body_md`; saknas etiketten skrivs `⚠ saknas (ärendets brief har ingen "Klart när")`. Brödtext ur pelare, mål och kontrakt förekommer inte i utdata.
- [ ] **E12a-19** Grannar: `parent`, `child`, `depends_on` (`Beror på:`), `sibling` i prioritetsordningen i §3.2 punkt 5; syskon med skuggärenden räknas inte; högst 4.
- [ ] **E12a-20** Material: en `spec`-väg utan rad i `documents` får `⚠ saknar documents-rad`; `docs` visar antal `fresh` och listar `stale`/`missing` med `⚠`.
- [ ] **E12a-21** Fyra luckor skrivs som `⚠ saknas`: pelare utan mål, mål utan kontrakt, projekt utan kontrakt, ärende utan projekt (via `cases.pillar_id`-genvägen visas ändå pelaren). Alla sju rubriker finns alltid.
- [ ] **E12a-22** Färskhet: versionen och `content_hash[..12]` kommer ur `text_heads`; en nivå utan head skrivs `v–`. Huvudet innehåller **ingen** hash och inget "färsk" (C5).
- [ ] **E12a-23** Determinism: två körningar mot samma databas och kort ger byte-identisk utdata (efter att dagens datum normaliserats); JSON innehåller inga tidsstämplar.

**Kanal: CLI, REST, MCP (§4)**

- [ ] **E12a-24** Lokalt läge och REST ger samma `context`-JSON för samma ärende, tenant och betraktare (paritetstest).
- [ ] **E12a-25** Kanban-läsningen är skrivskyddad: filens hash (BLAKE3) och mtime är oförändrade efter `koherent map` och `tidy scan`; `koherent.db` likaså. Ingen fil skapas av `koherent map`.
- [ ] **E12a-26** Reservvägen (C2): när `HERMES_KANBAN_DB` pekar på en databas utan kortet men `--kanban-db`/`~/.hermes/kanban.db`-kandidaten har det, hittas kortet. Hittas det ingenstans: exit 3 och felet nämner de sökta sökvägarna. Kort utan `tenant`: exit 6.
- [ ] **E12a-27** Servern onåbar: exit 5 och ett läsbart fel (ingen panik, ingen halv karta).
- [ ] **E12a-28** MCP: `tools/list` innehåller `koherent_map`; anropet ger samma markdown som CLI; i klientläge vägras mcp som tidigare.
- [ ] **E12a-29** Rutten `GET /api/v1/cases/{id}/context` finns bredvid de övriga, de befintliga e10-testerna är oförändrat gröna.

**Skannern (§6)**

- [ ] **E12a-30** `org-backfill`: på en fixtur med pelare `merlinstruction-*`, `pierre-*`, `solveig-*`, `koherent-*`, `publierai-*`, `f0-*` föreslås rätt org per prefix (`pierre-` → `pierre-emil`), `f0-*` hamnar i `utan_förslag`; mål, kontrakt, projekt, ärenden och dokument ärver (`confidence: "ärvd"`), och en rad som redan har `org_id` föreslås inte.
- [ ] **E12a-31** `org-backfill` för ärenden utan projekt: pelare via `cases.pillar_id` ger förslag; titelmatch ger `osäker` bara när exakt en org-id förekommer; skuggärenden `hermes-t_*` hoppas över.
- [ ] **E12a-32** `case-link`: en fixtur med kort i varje grupp ger rätt `förslag` (med `via`), `saknar_ärende` (med tenant och `Repo:`) och räknar `redan_länkat`.
- [ ] **E12a-33** **Inget tillämpas:** efter `tidy scan` är `koherent.db` och `kanban.db` byte-identiska (hash före/efter); `--out` är den enda platsen som får nya filer; okänt `--jobs`-värde ger exit 2.
- [ ] **E12a-34** Idempotens: två körningar mot oförändrad data ger byte-identiska filer och samma `findings_hash`; ändrad data ger annan hash.

**Skillen (§7)**

- [ ] **E12a-35** `skills/koherent-karta/SKILL.md` finns med frontmatter (`name: koherent-karta`, `description` ≤ 60 tecken som börjar med "Use when") och innehåller raden `koherent map $HERMES_KANBAN_TASK` som första åtgärd samt nämner `--full` och gränsen i §5.2. Filen rör inget under `~/.hermes/`.

**Provkörning och leverans**

- [ ] **E12a-36** Provkörning mot en **kopia** av den levande databasen (`sqlite3 .backup`, aldrig mot den levande; skript `scripts/e12a-prove-on-copy.sh` i e11-skriptets mönster): kartan för `t_c07218e1` stämmer **rad för rad** mot databasen, kopian har inte ändrats av `map`/`scan`, och bilaga A visar den. Samma jämförelse för **tre andra riktiga kort** (tre av: ett `Case:`-kort, ett kort via `idempotency_key`, ett kort utan ärende) med radvis rad → källa-fråga i bilagan.
- [ ] **E12a-37** I provet ser bilaga A: (a) kartans radantal ≤ 45 för alla fyra kort, (b) att de tomma `org_id` på kopian gör att kartor för kort med NULL-hopp visar stängda rader, (c) skannerns förslagsantal per nivå och per `confidence` (förväntat i storleksordningen 285 ärenden utan `org_id` och 18 av 23 kort matchbara; avvikelser förklarade), och (d) att **förslagen tillämpades enbart på kopian** (en dokumenterad SQL i bilagan) för att visa en komplett karta för `t_c07218e1`, medan den levande databasen är oförändrad.
- [ ] **E12a-38** Commit i `wt/e12a-kontextkarta` (builder-kortet) och `kanban_request_review` med `artifacts=["/home/pierre-emil/src/koherent/contracts/e12-kontextkarta.md"]` samt kortet självt med `Reviews: critic` (inget separat critic-barnkort).

---

## 9. Utanför omfattningen

- **E12b** (godkännandeflödet): `tidy_proposals`, `koherent tidy approve/reject/apply`, sensorskript + cron, tillämpning av `org_id`/`case_id`. E12a skriver bara förslagsfiler.
- **E12c** (utdelning): `kanban_task_claimed`-hook, kommentar på kortet, stämpling av `tasks.case_id`, fail-open vid död server, `archivist` stänger ärendet när sista kortet är klart, bindning kort ↔ token.
- **E12d** (muren): `pre_tool_call`, `~/.hermes/kanban/context/<task>.json`, org → rot-tabell, blockering och `events`-logg. E12f (OS-sandlåda) är valfri.
- **E12e** (färskhet): `map_hash`, `--check`, avvikelseflaggor (statusavvikelse, org `inactive`, saknade filer), jobben M3–M8, typade kanter.
- Ingen ändring av pluginet (`hermes-plugin/`), ingen ändring av Hermes kärna, ingen installation av skills under `~/.hermes/`, ingen skrivning i valvet eller i någon databas, inga nya tabeller eller kolumner.
- Ingen bodyinjektion i kort, ingen fil i arbetsytan (D2), inget gbrain-beroende (D8).
- Registreringen av E9–E12-specarna som `documents` (D7) är `archivist`-kortet, inte E12a-koden.
- Backfill av `org_id`/`projects.*_dir`/`orgs.root_dir` i den levande databasen: bara förslag och bara på kopian i provet.

---

## Bilaga A — Provkörning mot kopior av de levande databaserna

Provkörning 2026-12-17 med `target/release/koherent` (commit på `wt/e12a-kontextkarta`) mot `sqlite3 .backup`-kopior — aldrig mot en levande databas. Hela texten nedan (punkt 0–6) är **ordagrann utdata** från `scripts/e12a-prove-on-copy.sh <binär> <arbetskatalog>`; skriptet skriver den till `<arbetskatalog>/bilaga-a.md` och inget har redigerats för hand. Varje karta är märkt med vilken kopia den kommer från: `copy.db` = data som den är idag (ingen backfill), `full-copy.db` = `copy.db` + SQL i punkt 7 (`org_id` på pelare/mål/kontrakt, enbart på kopian).

Att `koherent map`/`tidy scan` inte skriver något i lokalt läge bevisas i punkt 5: de dispatchas före `Database::open`/`ensure_actor`, öppnar databasen med `SQLITE_OPEN_READ_ONLY` (och `immutable=1` när ingen skrivare är aktiv, så att ingen `-wal`/`-shm` skapas) och en `chmod 0400`-kopia med okänd `--actor` ger varken nya filer, ändrade byte eller någon actor-rad.

### 0. Kopior

```
sqlite3 -readonly "file:$LIVE?immutable=1" ".backup '$WORK/copy.db'"   # LIVE = ~/.local/share/koherent/koherent-ro-mirror.db (0400)
sqlite3 "$KANBAN_LIVE" ".backup '$WORK/kanban-copy.db'"                  # KANBAN_LIVE = ~/.hermes/kanban.db
cp copy.db full-copy.db && sqlite3 full-copy.db < (SQL i punkt 7)           # enbart den andra kopian ändras
```

- `copy.db` = ro-mirrorn som den såg ut vid provkörningen; **ingen backfill** (data som den är idag).
- `full-copy.db` = `copy.db` + SQL i punkt 7 (`org_id` på pelare/mål/kontrakt).
- `kanban-copy.db` = `.backup` av kortdatabasen (kort och `task_links`).

### 1. Kartorna på `copy.db` (före backfill — data som den är idag)

#### `koherent --db copy.db --actor pierre-emil map t_c07218e1 --kanban-db kanban-copy.db` (32 rader)

```
KONTEXTKARTA  kort t_c07218e1 · builder · tenant koherent
för pierre-emil · 2026-12-17 · staket: org_id = koherent

KEDJAN
 Org      koherent (professional/internal · medlemmar: pierre-emil)
 Pelare   —
 Mål      —
 Kontrakt ⚠ kontrakt ej tillgänglig för tenanten
 Projekt  —
 Ärende   —
 Kort     t_c07218e1 · builder · worktree wt/e11-vault-to-db · Gate: required · Reviews: critic
          efter: t_c79eddf4 (archived)

KLART NÄR (ärendets brief)
 —

MATERIAL
 läs      contracts/e1-core-db-cli-ooda.md · e9-prio-queue.md · e10-server-backend.md · src/vault.rs · src/db…
 repo     ~/src/koherent
 produkt  products/koherent
 docs     —
          +1 till: koherent map t_c07218e1 --full

GRANNAR
 parent     t_c79eddf4 · E10c Hermes-bryggan över REST: kanban.db per laptop, synlighet per person · archived

STAKET   tillåtet: ~/src/koherent/** · products/koherent/**
         gemensamt: library/ · _system/ · skills
         stängt: övriga products/<org>/ · planning/ + journaling/ + people/ som filer (läs via koherent record get / koherent search)

FÄRSKHET indata: –
MER      koherent show 2026-12-11-koherent-bots-e11-valv-till-databas · koherent record get case 2026-12-11-koherent-bots-e11-valv-till-databas · koherent map t_c07218e1 --full
```

#### `koherent --db copy.db --actor pierre-emil map t_9e2c1e2d --kanban-db kanban-copy.db` (31 rader)

```
KONTEXTKARTA  kort t_9e2c1e2d · builder · tenant koherent
för pierre-emil · 2026-12-17 · staket: org_id = koherent

KEDJAN
 Org      koherent (professional/internal · medlemmar: pierre-emil)
 Pelare   —
 Mål      —
 Kontrakt ⚠ kontrakt ej tillgänglig för tenanten
 Projekt  —
 Ärende   —
 Kort     t_9e2c1e2d · builder · worktree wt/e12a-kontextkarta · Gate: required · Reviews: critic
          efter: t_3d7945c3 (done) · följs av: t_0b944e71 (archivist, todo)

KLART NÄR (ärendets brief)
 —

MATERIAL
 repo     ~/src/koherent
 produkt  products/koherent
 docs     —

GRANNAR
 parent     t_3d7945c3 · E12a 2/4 Tester: röda acceptanstester för koherent map + tidy scan · done
 child      t_0b944e71 · E12a 4/4 Arkiv: registrera specar som documents (D7), uppdatera ärendet · todo

STAKET   tillåtet: ~/src/koherent/** · products/koherent/** · ~/src/koherent/.worktrees/t_22e63657
         gemensamt: library/ · _system/ · skills
         stängt: övriga products/<org>/ · planning/ + journaling/ + people/ som filer (läs via koherent record get / koherent search)

FÄRSKHET indata: –
MER      koherent show 2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna · koherent record get case 2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna · koherent map t_9e2c1e2d --full
```

#### `koherent --db copy.db --actor pierre-emil map t_44636c1b --kanban-db kanban-copy.db` (30 rader)

```
KONTEXTKARTA  kort t_44636c1b · projektledare · tenant koherent
för pierre-emil · 2026-12-17 · staket: org_id = koherent

KEDJAN
 Org      koherent (professional/internal · medlemmar: pierre-emil)
 Pelare   —
 Mål      —
 Kontrakt ⚠ kontrakt ej tillgänglig för tenanten
 Projekt  —
 Ärende   —
 Kort     t_44636c1b · projektledare · scratch · Gate: none · Reviews: –

KLART NÄR (ärendets brief)
 —

MATERIAL
 läs      master.md · products/koherent/koherent-bots/{_index,hermes-v1-unified-architecture,hermes-agents-an…
 produkt  products/koherent
 docs     —
          +2 till: koherent map t_44636c1b --full

GRANNAR
 —

STAKET   tillåtet: products/koherent/** · ~/.hermes/kanban/workspaces/t_44636c1b
         gemensamt: library/ · _system/ · skills
         stängt: övriga products/<org>/ · planning/ + journaling/ + people/ som filer (läs via koherent record get / koherent search)

FÄRSKHET indata: –
MER      koherent show 2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna · koherent record get case 2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna · koherent map t_44636c1b --full
```

#### `koherent --db copy.db --actor pierre-emil map t_b980e6e0 --kanban-db kanban-copy.db` (28 rader)

```
KONTEXTKARTA  kort t_b980e6e0 · builder · tenant koherent
för pierre-emil · 2026-12-17 · staket: org_id = koherent

KEDJAN
 Org      koherent (professional/internal · medlemmar: pierre-emil)
 Kortet saknar ärende
   tenant koherent · Repo: ~/src/koherent
   förslag: lägg "Case: <ärende-id>" överst i kortets body
 Kort     t_b980e6e0 · builder · worktree wt/t_b980e6e0 · Gate: required · Reviews: critic
          efter: t_af3c7054 (done)

KLART NÄR (ärendets brief)
 —

MATERIAL
 repo     ~/src/koherent
 produkt  products/koherent
 docs     —

GRANNAR
 parent     t_af3c7054 · E-fix: guard-hooks – inget clarify headless, Gate bara på git-repokort · done

STAKET   tillåtet: ~/src/koherent/** · products/koherent/** · ~/src/koherent/.worktrees/t_b980e6e0
         gemensamt: library/ · _system/ · skills
         stängt: övriga products/<org>/ · planning/ + journaling/ + people/ som filer (läs via koherent record get / koherent search)

FÄRSKHET indata: –
MER      koherent map t_b980e6e0 --full
```

### 2. Kartorna på `full-copy.db` (efter backfill-SQL:en i punkt 7, enbart på kopian)

#### `koherent --db full-copy.db --actor pierre-emil map t_c07218e1 --kanban-db kanban-copy.db` (41 rader)

```
KONTEXTKARTA  kort t_c07218e1 · builder · tenant koherent
för pierre-emil · 2026-12-17 · staket: org_id = koherent

KEDJAN
 Org      koherent (professional/internal · medlemmar: pierre-emil)
 Pelare   F1: Innovation & Teknologisk Excellens   [koherent-consulting-f1-innovation-technological-excellence]
 Mål      Koherent Bots — Självhosted Life OS-motor (work.koherent.se) · active · mål 2027-01-31
 Kontrakt Ramarna för Koherent Bots (work.koherent.se) (frame) · active · deadline 2027-01-31
 Projekt  Koherent Bots (work.koherent.se) · active · high  [2026-12-09-koherent-bots]
 Ärende   E11 Valvet till databas: böcker, briefar, journal och planning som poster · active/idle · high
          [2026-12-11-koherent-bots-e11-valv-till-databas]
 Kort     t_c07218e1 · builder · worktree wt/e11-vault-to-db · Gate: required · Reviews: critic
          efter: t_c79eddf4 (archived)

KLART NÄR (ärendets brief)
 Schema + importverktyg för böcker (FTS5), briefar, journal och planning med databasen som källa
 `koherent search`/`book show`/MCP ersätter grep
 versionshistorik för texter

MATERIAL
 spec     ~/src/koherent/contracts/e11-vault-to-db.md        ⚠ saknar documents-rad
 läs      contracts/e1-core-db-cli-ooda.md · e9-prio-queue.md · e10-server-backend.md · src/vault.rs · src/db…
 repo     ~/src/koherent
 produkt  products/koherent/koherent-bots
 docs     0 fresh
          +2 till: koherent map t_c07218e1 --full

GRANNAR
 parent     t_c79eddf4 · E10c Hermes-bryggan över REST: kanban.db per laptop, synlighet per person · archived
 depends_on 2026-12-11-koherent-bots-e10c-hermes-brygga-rest · E10c Hermes-bryggan över REST (kanban.db per laptop, synlighet per person) · active
 sibling    2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna · E12 Kontextkarta per kort: pelare → mål → projekt → ärende som karta för agenterna · active
 sibling    2026-12-11-koherent-bots-e10a-server-primar · E10a Vardagsrumsservern som primär (koherentd, API-komplettering, deploy, backup) · active
          +10 till: koherent map t_c07218e1 --full

STAKET   tillåtet: ~/src/koherent/** · products/koherent/koherent-bots/**
         gemensamt: library/ · _system/ · skills
         stängt: övriga products/<org>/ · planning/ + journaling/ + people/ som filer (läs via koherent record get / koherent search)

FÄRSKHET indata: pelare v1 6a6f33df1f72 · mål v1 3f23e728b573 · kontrakt v1 fe87084483e3 · projekt v1 d39b92bdfc1d · ärende v1 6682dc91e591
         dokument: 0 fresh · 0 stale · 0 missing
MER      koherent show 2026-12-11-koherent-bots-e11-valv-till-databas · koherent record get case 2026-12-11-koherent-bots-e11-valv-till-databas · koherent map t_c07218e1 --full
```

#### `koherent --db full-copy.db --actor pierre-emil map t_9e2c1e2d --kanban-db kanban-copy.db` (36 rader)

```
KONTEXTKARTA  kort t_9e2c1e2d · builder · tenant koherent
för pierre-emil · 2026-12-17 · staket: org_id = koherent

KEDJAN
 Org      koherent (professional/internal · medlemmar: pierre-emil)
 Pelare   F1: Innovation & Teknologisk Excellens   [koherent-consulting-f1-innovation-technological-excellence]
 Mål      Koherent Bots — Självhosted Life OS-motor (work.koherent.se) · active · mål 2027-01-31
 Kontrakt Ramarna för Koherent Bots (work.koherent.se) (frame) · active · deadline 2027-01-31
 Projekt  Koherent Bots (work.koherent.se) · active · high  [2026-12-09-koherent-bots]
 Ärende   E12 Kontextkarta per kort: pelare → mål → projekt → ärende som karta för agenterna · active/idle · high
          [2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna]
 Kort     t_9e2c1e2d · builder · worktree wt/e12a-kontextkarta · Gate: required · Reviews: critic
          efter: t_3d7945c3 (done) · följs av: t_0b944e71 (archivist, todo)

KLART NÄR (ärendets brief)
 ⚠ saknas (ärendets brief har ingen "Klart när")

MATERIAL
 repo     ~/src/koherent
 produkt  products/koherent/koherent-bots
 docs     0 fresh

GRANNAR
 parent     t_3d7945c3 · E12a 2/4 Tester: röda acceptanstester för koherent map + tidy scan · done
 child      t_0b944e71 · E12a 4/4 Arkiv: registrera specar som documents (D7), uppdatera ärendet · todo
 sibling    2026-12-11-koherent-bots-e10a-server-primar · E10a Vardagsrumsservern som primär (koherentd, API-komplettering, deploy, backup) · active
 sibling    2026-12-11-koherent-bots-e10b-klientlage-laptops · E10b Klientläge på laptops (KOHERENT_URL, koherent watch, bar/ICS från servern) · active
          +11 till: koherent map t_9e2c1e2d --full

STAKET   tillåtet: ~/src/koherent/** · products/koherent/koherent-bots/** · ~/src/koherent/.worktrees/t_22e63657
         gemensamt: library/ · _system/ · skills
         stängt: övriga products/<org>/ · planning/ + journaling/ + people/ som filer (läs via koherent record get / koherent search)

FÄRSKHET indata: pelare v1 6a6f33df1f72 · mål v1 3f23e728b573 · kontrakt v1 fe87084483e3 · projekt v1 d39b92bdfc1d · ärende v–
         dokument: 0 fresh · 0 stale · 0 missing
MER      koherent show 2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna · koherent record get case 2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna · koherent map t_9e2c1e2d --full
```

#### `koherent --db full-copy.db --actor pierre-emil map t_44636c1b --kanban-db kanban-copy.db` (36 rader)

```
KONTEXTKARTA  kort t_44636c1b · projektledare · tenant koherent
för pierre-emil · 2026-12-17 · staket: org_id = koherent

KEDJAN
 Org      koherent (professional/internal · medlemmar: pierre-emil)
 Pelare   F1: Innovation & Teknologisk Excellens   [koherent-consulting-f1-innovation-technological-excellence]
 Mål      Koherent Bots — Självhosted Life OS-motor (work.koherent.se) · active · mål 2027-01-31
 Kontrakt Ramarna för Koherent Bots (work.koherent.se) (frame) · active · deadline 2027-01-31
 Projekt  Koherent Bots (work.koherent.se) · active · high  [2026-12-09-koherent-bots]
 Ärende   E12 Kontextkarta per kort: pelare → mål → projekt → ärende som karta för agenterna · active/idle · high
          [2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna]
 Kort     t_44636c1b · projektledare · scratch · Gate: none · Reviews: –

KLART NÄR (ärendets brief)
 ⚠ saknas (ärendets brief har ingen "Klart när")

MATERIAL
 läs      master.md · products/koherent/koherent-bots/{_index,hermes-v1-unified-architecture,hermes-agents-an…
 produkt  products/koherent/koherent-bots
 docs     0 fresh
          +2 till: koherent map t_44636c1b --full

GRANNAR
 sibling    2026-12-11-koherent-bots-e10a-server-primar · E10a Vardagsrumsservern som primär (koherentd, API-komplettering, deploy, backup) · active
 sibling    2026-12-11-koherent-bots-e10b-klientlage-laptops · E10b Klientläge på laptops (KOHERENT_URL, koherent watch, bar/ICS från servern) · active
 sibling    2026-12-11-koherent-bots-e10c-hermes-brygga-rest · E10c Hermes-bryggan över REST (kanban.db per laptop, synlighet per person) · active
 sibling    2026-12-11-koherent-bots-e11-valv-till-databas · E11 Valvet till databas: böcker, briefar, journal och planning som poster · active
          +9 till: koherent map t_44636c1b --full

STAKET   tillåtet: products/koherent/koherent-bots/** · ~/.hermes/kanban/workspaces/t_44636c1b
         gemensamt: library/ · _system/ · skills
         stängt: övriga products/<org>/ · planning/ + journaling/ + people/ som filer (läs via koherent record get / koherent search)

FÄRSKHET indata: pelare v1 6a6f33df1f72 · mål v1 3f23e728b573 · kontrakt v1 fe87084483e3 · projekt v1 d39b92bdfc1d · ärende v–
         dokument: 0 fresh · 0 stale · 0 missing
MER      koherent show 2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna · koherent record get case 2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna · koherent map t_44636c1b --full
```

#### `map t_b980e6e0` på `full-copy.db`: byte-identisk med kartan på `copy.db` (28 rader)

### 3. Rad → källa, per kort

Frågorna kördes mot `copy.db` / `kanban-copy.db` (samma kopior som punkt 1). Kedjan följer
`ärende → projekt → kontrakt → mål → pelare` (`cases.project_id`, `projects.contract_id`,
`contracts.goal_id` eller `projects.goal_id`, `goals.pillar_id` eller `projects.pillar_id`/`cases.pillar_id`);
`org_id IS NULL` eller annan org än tenanten stänger ett hopp (D3) — på `copy.db` är det kontraktet/målet/pelaren
som har `org_id` tomt, därför visar kartorna i punkt 1 kedjan stängd och kartorna i punkt 2 den fulla.

#### t_c07218e1

```
-- kanban-copy.db: kortet och dess länkar
$ sqlite3 -header -column kanban-copy.db "SELECT id, assignee, status, tenant, workspace_kind, branch_name, idempotency_key FROM tasks WHERE id = 't_c07218e1'"
    id      assignee   status    tenant   workspace_kind     branch_name           idempotency_key
----------  --------  --------  --------  --------------  ------------------  --------------------------
t_c07218e1  builder   archived  koherent  worktree        wt/e11-vault-to-db  e11-vault-to-db-2026-12-11

$ sqlite3 -header -column kanban-copy.db "SELECT parent_id, child_id FROM task_links WHERE parent_id = 't_c07218e1' OR child_id = 't_c07218e1'"
parent_id    child_id
----------  ----------
t_c79eddf4  t_c07218e1

-- kortets egna rader i bodyn (Case:/Gate:/Reviews:/Repo:/Projekt:)
$ sqlite3 kanban-copy.db "SELECT body FROM tasks WHERE id = 't_c07218e1'" | grep -iE '^\s*(case|gate|reviews|repo|projekt)\s*:'
Gate: required
Reviews: critic
Case: 2026-12-11-koherent-bots-e11-valv-till-databas
Repo: /home/pierre-emil/src/koherent (Quift/koherent-bots), worktree-gren wt/e11-vault-to-db, ingen push. Bygg ovanpå E10c:s gren om den inte är mergad.

-- copy.db: ärendet 2026-12-11-koherent-bots-e11-valv-till-databas och kedjan ovanför (org_id avgör staketet)
$ sqlite3 -header -column copy.db "SELECT 'ärende' AS nivå, c.id, c.org_id, c.status FROM cases c WHERE c.id = '2026-12-11-koherent-bots-e11-valv-till-databas'
UNION ALL SELECT 'projekt', p.id, p.org_id, p.status FROM projects p JOIN cases c ON c.project_id = p.id WHERE c.id = '2026-12-11-koherent-bots-e11-valv-till-databas'
UNION ALL SELECT 'kontrakt', k.id, k.org_id, k.status FROM contracts k JOIN projects p ON p.contract_id = k.id JOIN cases c ON c.project_id = p.id WHERE c.id = '2026-12-11-koherent-bots-e11-valv-till-databas'
UNION ALL SELECT 'mål', g.id, g.org_id, g.status FROM goals g WHERE g.id IN (SELECT COALESCE(k.goal_id, p.goal_id) FROM cases c JOIN projects p ON p.id = c.project_id LEFT JOIN contracts k ON k.id = p.contract_id WHERE c.id = '2026-12-11-koherent-bots-e11-valv-till-databas')
UNION ALL SELECT 'pelare', pl.id, pl.org_id, '' FROM pillars pl WHERE pl.id IN (SELECT COALESCE(g.pillar_id, p.pillar_id, c.pillar_id) FROM cases c JOIN projects p ON p.id = c.project_id LEFT JOIN contracts k ON k.id = p.contract_id LEFT JOIN goals g ON g.id = COALESCE(k.goal_id, p.goal_id) WHERE c.id = '2026-12-11-koherent-bots-e11-valv-till-databas')
UNION ALL SELECT 'org', o.id, o.id, o.bucket || '/' || o.kind FROM orgs o WHERE o.id = (SELECT org_id FROM cases WHERE id = '2026-12-11-koherent-bots-e11-valv-till-databas')"
  nivå                                id                               org_id          status
--------  ----------------------------------------------------------  --------  ---------------------
ärende    2026-12-11-koherent-bots-e11-valv-till-databas              koherent  active
projekt   2026-12-09-koherent-bots                                    koherent  active
kontrakt  2026-12-09-koherent-bots-ramkontrakt                                  active
mål       2026-12-09-koherent-bots-life-os-engine                               active
pelare    koherent-consulting-f1-innovation-technological-excellence
org       koherent                                                    koherent  professional/internal

-- copy.db: färskhet (text_heads.content_hash[..12])
$ sqlite3 -header -column copy.db "SELECT kind, entity_id, version, substr(content_hash, 1, 12) AS hash12 FROM text_heads WHERE (kind = 'case' AND entity_id = '2026-12-11-koherent-bots-e11-valv-till-databas') OR (kind = 'project' AND entity_id = (SELECT project_id FROM cases WHERE id = '2026-12-11-koherent-bots-e11-valv-till-databas')) ORDER BY kind"
 kind                      entity_id                     version     hash12
-------  ----------------------------------------------  -------  ------------
case     2026-12-11-koherent-bots-e11-valv-till-databas        1  6682dc91e591
project  2026-12-09-koherent-bots                              1  d39b92bdfc1d

-- copy.db: KLART NÄR / MATERIAL (spec, läs) / GRANNAR (Beror på) ur ärendets brief
$ sqlite3 copy.db "SELECT body_md FROM cases WHERE id = '2026-12-11-koherent-bots-e11-valv-till-databas'" | grep -iE 'klart när|specifikation|läs|beror på' | cut -c1-200
| **Specifikation** | `~/src/koherent/contracts/e11-vault-to-db.md` (skrivs först i etappen) |
| **Beror på** | [[planning/cases/2026-12-11-koherent-bots-e10c-hermes-brygga-rest]] |
| **Klart när** | Schema + importverktyg för böcker (FTS5), briefar, journal och planning med databasen som källa; `koherent search`/`book show`/MCP ersätter grep; versionshistorik för texter; provkör
| **Rör** | `~/src/koherent/**`; valvet bara läsas |
Målet är ett tunnare Obsidian-valv: ~5 900 md-filer → ~2 600. Tillstånd och loggar blir poster på servern; dokument skrivna för att läsas blir kvar som filer. Syncthing behålls för det som blir kvar.
- [ ] Sök/läs via CLI + MCP, versionshistorik

-- copy.db: syskonärenden (GRANNAR, efter kortlänkarna)
$ sqlite3 -header -column copy.db "SELECT id, status FROM cases WHERE project_id = (SELECT project_id FROM cases WHERE id = '2026-12-11-koherent-bots-e11-valv-till-databas') AND org_id = (SELECT org_id FROM cases WHERE id = '2026-12-11-koherent-bots-e11-valv-till-databas') AND id <> '2026-12-11-koherent-bots-e11-valv-till-databas' ORDER BY id LIMIT 6"
                             id                               status
------------------------------------------------------------  ------
2026-12-09-koherent-bots-e1-core-db-cli-ooda                  closed
2026-12-09-koherent-bots-e2-omarchy-bar-widget                closed
2026-12-09-koherent-bots-e3-webapp-zitadel-pwa                closed
2026-12-09-koherent-bots-e4-hermes-bridge-caldav              closed
2026-12-09-koherent-bots-e5-hot-cold-media-nas-backup         closed
2026-12-09-koherent-bots-e6-native-omarchy-app-server-deploy  active
```

#### t_9e2c1e2d

```
-- kanban-copy.db: kortet och dess länkar
$ sqlite3 -header -column kanban-copy.db "SELECT id, assignee, status, tenant, workspace_kind, branch_name, idempotency_key FROM tasks WHERE id = 't_9e2c1e2d'"
    id      assignee  status    tenant   workspace_kind      branch_name           idempotency_key
----------  --------  -------  --------  --------------  --------------------  -----------------------
t_9e2c1e2d  builder   running  koherent  worktree        wt/e12a-kontextkarta  e12a-2026-12-16:builder

$ sqlite3 -header -column kanban-copy.db "SELECT parent_id, child_id FROM task_links WHERE parent_id = 't_9e2c1e2d' OR child_id = 't_9e2c1e2d'"
parent_id    child_id
----------  ----------
t_9e2c1e2d  t_0b944e71
t_3d7945c3  t_9e2c1e2d

-- kortets egna rader i bodyn (Case:/Gate:/Reviews:/Repo:/Projekt:)
$ sqlite3 kanban-copy.db "SELECT body FROM tasks WHERE id = 't_9e2c1e2d'" | grep -iE '^\s*(case|gate|reviews|repo|projekt)\s*:'
Gate: required
Reviews: critic
Case: 2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna
Repo: /home/pierre-emil/src/koherent, samma worktree och gren som tester-föräldern (wt/e12a-kontextkarta), ingen push.

-- copy.db: ärendet 2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna och kedjan ovanför (org_id avgör staketet)
$ sqlite3 -header -column copy.db "SELECT 'ärende' AS nivå, c.id, c.org_id, c.status FROM cases c WHERE c.id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna'
UNION ALL SELECT 'projekt', p.id, p.org_id, p.status FROM projects p JOIN cases c ON c.project_id = p.id WHERE c.id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna'
UNION ALL SELECT 'kontrakt', k.id, k.org_id, k.status FROM contracts k JOIN projects p ON p.contract_id = k.id JOIN cases c ON c.project_id = p.id WHERE c.id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna'
UNION ALL SELECT 'mål', g.id, g.org_id, g.status FROM goals g WHERE g.id IN (SELECT COALESCE(k.goal_id, p.goal_id) FROM cases c JOIN projects p ON p.id = c.project_id LEFT JOIN contracts k ON k.id = p.contract_id WHERE c.id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna')
UNION ALL SELECT 'pelare', pl.id, pl.org_id, '' FROM pillars pl WHERE pl.id IN (SELECT COALESCE(g.pillar_id, p.pillar_id, c.pillar_id) FROM cases c JOIN projects p ON p.id = c.project_id LEFT JOIN contracts k ON k.id = p.contract_id LEFT JOIN goals g ON g.id = COALESCE(k.goal_id, p.goal_id) WHERE c.id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna')
UNION ALL SELECT 'org', o.id, o.id, o.bucket || '/' || o.kind FROM orgs o WHERE o.id = (SELECT org_id FROM cases WHERE id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna')"
  nivå                                              id                                             org_id          status
--------  --------------------------------------------------------------------------------------  --------  ---------------------
ärende    2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna  koherent  active
projekt   2026-12-09-koherent-bots                                                                koherent  active
kontrakt  2026-12-09-koherent-bots-ramkontrakt                                                              active
mål       2026-12-09-koherent-bots-life-os-engine                                                           active
pelare    koherent-consulting-f1-innovation-technological-excellence
org       koherent                                                                                koherent  professional/internal

-- copy.db: färskhet (text_heads.content_hash[..12])
$ sqlite3 -header -column copy.db "SELECT kind, entity_id, version, substr(content_hash, 1, 12) AS hash12 FROM text_heads WHERE (kind = 'case' AND entity_id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna') OR (kind = 'project' AND entity_id = (SELECT project_id FROM cases WHERE id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna')) ORDER BY kind"
 kind           entity_id          version     hash12
-------  ------------------------  -------  ------------
project  2026-12-09-koherent-bots        1  d39b92bdfc1d

-- copy.db: KLART NÄR / MATERIAL (spec, läs) / GRANNAR (Beror på) ur ärendets brief
$ sqlite3 copy.db "SELECT body_md FROM cases WHERE id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna'" | grep -iE 'klart när|specifikation|läs|beror på' | cut -c1-200
- kedjan pelare → mål → kontrakt → projekt → ärende som kortet hör till, med "Klart när"/Acceptans
- kort, på en skärm: en karta, inte en manual (läs vidare bara när uppgiften kräver det)

-- copy.db: syskonärenden (GRANNAR, efter kortlänkarna)
$ sqlite3 -header -column copy.db "SELECT id, status FROM cases WHERE project_id = (SELECT project_id FROM cases WHERE id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna') AND org_id = (SELECT org_id FROM cases WHERE id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna') AND id <> '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna' ORDER BY id LIMIT 6"
                             id                               status
------------------------------------------------------------  ------
2026-12-09-koherent-bots-e1-core-db-cli-ooda                  closed
2026-12-09-koherent-bots-e2-omarchy-bar-widget                closed
2026-12-09-koherent-bots-e3-webapp-zitadel-pwa                closed
2026-12-09-koherent-bots-e4-hermes-bridge-caldav              closed
2026-12-09-koherent-bots-e5-hot-cold-media-nas-backup         closed
2026-12-09-koherent-bots-e6-native-omarchy-app-server-deploy  active
```

#### t_44636c1b

```
-- kanban-copy.db: kortet och dess länkar
$ sqlite3 -header -column kanban-copy.db "SELECT id, assignee, status, tenant, workspace_kind, branch_name, idempotency_key FROM tasks WHERE id = 't_44636c1b'"
    id        assignee     status   tenant   workspace_kind  branch_name                                          idempotency_key
----------  -------------  ------  --------  --------------  -----------  -----------------------------------------------------------------------------------------------
t_44636c1b  projektledare  done    koherent  scratch                      koherent:2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna

$ sqlite3 -header -column kanban-copy.db "SELECT parent_id, child_id FROM task_links WHERE parent_id = 't_44636c1b' OR child_id = 't_44636c1b'"
parent_id  child_id
---------  --------

-- kortets egna rader i bodyn (Case:/Gate:/Reviews:/Repo:/Projekt:)
$ sqlite3 kanban-copy.db "SELECT body FROM tasks WHERE id = 't_44636c1b'" | grep -iE '^\s*(case|gate|reviews|repo|projekt)\s*:'
Gate: none
Case: 2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna
Projekt: 2026-12-09-koherent-bots (org koherent)

-- copy.db: ärendet 2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna och kedjan ovanför (org_id avgör staketet)
$ sqlite3 -header -column copy.db "SELECT 'ärende' AS nivå, c.id, c.org_id, c.status FROM cases c WHERE c.id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna'
UNION ALL SELECT 'projekt', p.id, p.org_id, p.status FROM projects p JOIN cases c ON c.project_id = p.id WHERE c.id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna'
UNION ALL SELECT 'kontrakt', k.id, k.org_id, k.status FROM contracts k JOIN projects p ON p.contract_id = k.id JOIN cases c ON c.project_id = p.id WHERE c.id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna'
UNION ALL SELECT 'mål', g.id, g.org_id, g.status FROM goals g WHERE g.id IN (SELECT COALESCE(k.goal_id, p.goal_id) FROM cases c JOIN projects p ON p.id = c.project_id LEFT JOIN contracts k ON k.id = p.contract_id WHERE c.id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna')
UNION ALL SELECT 'pelare', pl.id, pl.org_id, '' FROM pillars pl WHERE pl.id IN (SELECT COALESCE(g.pillar_id, p.pillar_id, c.pillar_id) FROM cases c JOIN projects p ON p.id = c.project_id LEFT JOIN contracts k ON k.id = p.contract_id LEFT JOIN goals g ON g.id = COALESCE(k.goal_id, p.goal_id) WHERE c.id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna')
UNION ALL SELECT 'org', o.id, o.id, o.bucket || '/' || o.kind FROM orgs o WHERE o.id = (SELECT org_id FROM cases WHERE id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna')"
  nivå                                              id                                             org_id          status
--------  --------------------------------------------------------------------------------------  --------  ---------------------
ärende    2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna  koherent  active
projekt   2026-12-09-koherent-bots                                                                koherent  active
kontrakt  2026-12-09-koherent-bots-ramkontrakt                                                              active
mål       2026-12-09-koherent-bots-life-os-engine                                                           active
pelare    koherent-consulting-f1-innovation-technological-excellence
org       koherent                                                                                koherent  professional/internal

-- copy.db: färskhet (text_heads.content_hash[..12])
$ sqlite3 -header -column copy.db "SELECT kind, entity_id, version, substr(content_hash, 1, 12) AS hash12 FROM text_heads WHERE (kind = 'case' AND entity_id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna') OR (kind = 'project' AND entity_id = (SELECT project_id FROM cases WHERE id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna')) ORDER BY kind"
 kind           entity_id          version     hash12
-------  ------------------------  -------  ------------
project  2026-12-09-koherent-bots        1  d39b92bdfc1d

-- copy.db: KLART NÄR / MATERIAL (spec, läs) / GRANNAR (Beror på) ur ärendets brief
$ sqlite3 copy.db "SELECT body_md FROM cases WHERE id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna'" | grep -iE 'klart när|specifikation|läs|beror på' | cut -c1-200
- kedjan pelare → mål → kontrakt → projekt → ärende som kortet hör till, med "Klart när"/Acceptans
- kort, på en skärm: en karta, inte en manual (läs vidare bara när uppgiften kräver det)

-- copy.db: syskonärenden (GRANNAR, efter kortlänkarna)
$ sqlite3 -header -column copy.db "SELECT id, status FROM cases WHERE project_id = (SELECT project_id FROM cases WHERE id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna') AND org_id = (SELECT org_id FROM cases WHERE id = '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna') AND id <> '2026-12-16-e12-kontextkarta-per-kort-pelare-mal-projekt-arende-som-karta-for-agenterna' ORDER BY id LIMIT 6"
                             id                               status
------------------------------------------------------------  ------
2026-12-09-koherent-bots-e1-core-db-cli-ooda                  closed
2026-12-09-koherent-bots-e2-omarchy-bar-widget                closed
2026-12-09-koherent-bots-e3-webapp-zitadel-pwa                closed
2026-12-09-koherent-bots-e4-hermes-bridge-caldav              closed
2026-12-09-koherent-bots-e5-hot-cold-media-nas-backup         closed
2026-12-09-koherent-bots-e6-native-omarchy-app-server-deploy  active
```

#### t_b980e6e0

```
-- kanban-copy.db: kortet och dess länkar
$ sqlite3 -header -column kanban-copy.db "SELECT id, assignee, status, tenant, workspace_kind, branch_name, idempotency_key FROM tasks WHERE id = 't_b980e6e0'"
    id      assignee  status   tenant   workspace_kind   branch_name   idempotency_key
----------  --------  ------  --------  --------------  -------------  ---------------
t_b980e6e0  builder   done    koherent  worktree        wt/t_b980e6e0

$ sqlite3 -header -column kanban-copy.db "SELECT parent_id, child_id FROM task_links WHERE parent_id = 't_b980e6e0' OR child_id = 't_b980e6e0'"
parent_id    child_id
----------  ----------
t_af3c7054  t_b980e6e0

-- kortets egna rader i bodyn (Case:/Gate:/Reviews:/Repo:/Projekt:)
$ sqlite3 kanban-copy.db "SELECT body FROM tasks WHERE id = 't_b980e6e0'" | grep -iE '^\s*(case|gate|reviews|repo|projekt)\s*:'
Gate: required
Reviews: critic
Repo: /home/pierre-emil/src/koherent, branch wt/guard-hooks (on top of 1124d62), no push.

-- kortet har ingen Case:-rad och ingen kortlänk eller idempotency_key som leder till ett ärende:
-- kartan visar raden 'Kortet saknar ärende' (exit 0) och ingen kedja under orgraden.
```

### 4. Skannern (förslag, inget tillämpat)

`koherent --db copy.db tidy scan --jobs org-backfill,case-link --kanban-db kanban-copy.db --out tidy/` skrev ut:

```
tidy scan (skrivskyddad; inget tillämpas)
org-backfill: 126 förslag, 252 utan_förslag; findings_hash 83da9ed059181178bcfcb543aea475609b7783fbbb9e5cbfc578660206814a75
  pillars: säker 31 · ärvd 0 · osäker 0 · utan_förslag 1
  goals: säker 0 · ärvd 11 · osäker 0 · utan_förslag 12
  contracts: säker 0 · ärvd 5 · osäker 0 · utan_förslag 2
  projects: säker 0 · ärvd 5 · osäker 0 · utan_förslag 10
  cases: säker 27 · ärvd 31 · osäker 7 · utan_förslag 227
  documents: säker 9 · ärvd 0 · osäker 0 · utan_förslag 0
case-link: 22 förslag, 6 saknar_ärende, 1 redan_länkat; findings_hash 4c8714d0df3b1537318d1b9cdec14a1b27620a2b12db6b5ad715f2d266001ef2
filer: /home/pierre-emil/.hermes/profiles/builder/cache/scratch/e12a-prove4/tidy/org-backfill.json, /home/pierre-emil/.hermes/profiles/builder/cache/scratch/e12a-prove4/tidy/org-backfill.md, /home/pierre-emil/.hermes/profiles/builder/cache/scratch/e12a-prove4/tidy/case-link.json, /home/pierre-emil/.hermes/profiles/builder/cache/scratch/e12a-prove4/tidy/case-link.md
```

Filer i `--out`:

```
drwxr-xr-x 1 pierre-emil pierre-emil   116 Dec 17 09:53 .
drwxr-xr-x 1 pierre-emil pierre-emil   668 Dec 17 09:53 ..
-rw-r--r-- 1 pierre-emil pierre-emil  4451 Dec 17 09:53 case-link.json
-rw-r--r-- 1 pierre-emil pierre-emil  2864 Dec 17 09:53 case-link.md
-rw-r--r-- 1 pierre-emil pierre-emil 65190 Dec 17 09:53 org-backfill.json
-rw-r--r-- 1 pierre-emil pierre-emil 39066 Dec 17 09:53 org-backfill.md
```

Idempotens (två körningar mot oförändrad kopia):

```
org-backfill.json: byte-identisk i två körningar
org-backfill.md: byte-identisk i två körningar
case-link.json: byte-identisk i två körningar
case-link.md: byte-identisk i två körningar
```

### 5. Skrivskydd: 0400-kopia, okänd `--actor`, ingen fil skapas

Mot en `chmod 0400`-kopia med okänd actor och en obefintlig `--db` (katalogen skrivbar, så att varje skapad fil skulle synas):

```
# katalogen före (db och kanban 0400, katalogen skrivbar):
-r-------- 2682880 kb.db
-r-------- 138653696 k.db
sha256 k.db före: ac615120275a267e0619061e68a7dc830c7823501de80b9a253f2754b201a07c

$ koherent --db dir/k.db --actor pierre-emil map t_b980e6e0 --kanban-db dir/kb.db | head -3
exit: 0
KONTEXTKARTA  kort t_b980e6e0 · builder · tenant koherent
för pierre-emil · 2026-12-17 · staket: org_id = koherent


$ koherent --db dir/k.db --actor probe-agent map t_b980e6e0 --kanban-db dir/kb.db     # okänd actor: fail closed, ingen actor-rad
exit: 4
koherent: Åtkomst nekad för tenant koherent

$ koherent --db dir/k.db --actor probe-agent tidy scan --jobs org-backfill,case-link --kanban-db dir/kb.db --out out/
exit: 0
tidy scan (skrivskyddad; inget tillämpas)
org-backfill: 126 förslag, 252 utan_förslag; findings_hash 83da9ed059181178bcfcb543aea475609b7783fbbb9e5cbfc578660206814a75

# katalogen efter (samma två filer: inga -wal/-shm, inga bar-*.json/calendar-*.ics):
-r-------- 2682880 kb.db
-r-------- 138653696 k.db
sha256 k.db efter: ac615120275a267e0619061e68a7dc830c7823501de80b9a253f2754b201a07c
actor-rad för probe-agent i k.db: 0

$ koherent --db finns-inte/none.db map t_b980e6e0 --kanban-db dir/kb.db
exit: 1
koherent: kan inte öppna databasen /home/pierre-emil/.hermes/profiles/builder/cache/scratch/e12a-prove4/ro/finns-inte/none.db skrivskyddat: unable to open database file: /home/pierre-emil/.hermes/profiles/builder/cache/scratch/e12a-prove4/ro/finns-inte/none.db: Error code 14: Unable to open the database file
finns-inte/ skapad: nej
```

### 6. Kontrollsummor (SHA-256, före och efter)

```
kopior (frysta efter .backup; koherent körd mot dem i steg 1-4):
  copy.db         före=ac615120275a267e0619061e68a7dc830c7823501de80b9a253f2754b201a07c
                  efter=ac615120275a267e0619061e68a7dc830c7823501de80b9a253f2754b201a07c  OFÖRÄNDRAD
  full-copy.db    före=f5b473a4d30d27b1c1edf5cf20160b2b301cedb5be50c050f97f6424feaa7ab3
                  efter=f5b473a4d30d27b1c1edf5cf20160b2b301cedb5be50c050f97f6424feaa7ab3  OFÖRÄNDRAD
  kanban-copy.db  före=62528c6b776f72624b0c63b2d3500337aca4f947d888e7d679ad38079f1425c4
                  efter=62528c6b776f72624b0c63b2d3500337aca4f947d888e7d679ad38079f1425c4  OFÖRÄNDRAD
levande filer (aldrig öppnade av koherent; bara lästa av sqlite3 .backup):
  koherent-ro-mirror.db  före=ac615120275a267e0619061e68a7dc830c7823501de80b9a253f2754b201a07c
                         efter=ac615120275a267e0619061e68a7dc830c7823501de80b9a253f2754b201a07c  OFÖRÄNDRAD
  ~/.hermes/kanban.db    före=8c672a08ba1b4d29c603cffc5c4719833bd1d4a0fb4cbecadc89b77bbbcab5d1
                         efter=8c672a08ba1b4d29c603cffc5c4719833bd1d4a0fb4cbecadc89b77bbbcab5d1  OFÖRÄNDRAD
```

### 7. SQL som tillämpar förslagen **enbart på kopian** (`full-copy.db`)

```sql
UPDATE pillars   SET org_id = 'koherent' WHERE id = 'koherent-consulting-f1-innovation-technological-excellence';
UPDATE goals     SET org_id = 'koherent' WHERE id = '2026-12-09-koherent-bots-life-os-engine';
UPDATE contracts SET org_id = 'koherent' WHERE id = '2026-12-09-koherent-bots-ramkontrakt';
```
(projekt och ärende bar redan `org_id='koherent'`.) Skriptet kör SQL:en mot `full-copy.db`, en andra kopia av `copy.db`; `koherent` öppnar aldrig de levande filerna. Förslaget flyttar staketet och är därför alltid en gate i E12b, aldrig en automatisk skrivning.

### 8. Kontrollsiffror mot skissens punkt 0

| Fynd | Skiss (2026-12-16) | Kopian (punkt 4) | Avvikelse |
|---|---|---|---|
| Ärenden utan `org_id` | 285 | 292 (säker 27 + ärvd 31 + osäker 7 + utan_förslag 227) | levande data har drivit (+7) |
| Kort totalt / matchbara | 23–25 / 18 | 29 / 22 (förslag 22 + saknar_ärende 6 + redan_länkat 1) | nya e12a-kort + guard-hooks |
| `documents` utan `org_id` | 9/9 | 9 (säker 9) | oförändrat |
| `findings_hash` | – | se punkt 4 (org-backfill och case-link) | – |

Skannern räknar om varje körning och är källan; talen i skissen är ett ögonblick. Ingen post raderas, inget tillämpas mot levande data; `tidy_proposals`/godkännandet är E12b.

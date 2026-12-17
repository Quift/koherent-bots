# E13 — AI-Native Sales & CRM Pipeline

**Status:** aktivt utkast (byggstart 2026-12-17)  
**Projekt:** `2026-12-09-koherent-bots`  
**Org:** `koherent` (multi-tenant över alla `orgs`: `publierai`, `merlinstruction`, `koherent`, kunder, m.fl.)

---

## 1. Varför AI-Native Sales i Koherent i stället för ett standard-CRM

Traditionella CRM (Pipedrive, HubSpot, Twenty) är byggda kring mänsklig säljkontakt (`Lead → Call → Meeting → Proposal → Won`).  
I vår verklighet (Publierai hitlist + gåvor/demotidningar, Merlinstruction podcast-tourné, konsultofferter som digiPlant/Embrace Safety) sker **merparten av stegen före första kontakten** och utförs av AI-agenter på utvalda målorganisationer:

1. **Universe (target orgs):** Stora listor av organisationer med segment, land, prioritet (`A`/`B`/`C`), storlekssignal och *varför nu* (`why_now`).
2. **Enkla pipes + mass-skapande av deals:** Skapa en pipe per kampanj/spår, filtrera ett urval ur Universe (t.ex. `segment=lokalpress`, `country=SE`, `tier=A`) och mass-skapa deals med ett kommando eller klick.
3. **Steg som produktionskedja:** Ett steg i en pipe är inte bara en kolumnrubrik — det har en typ (`intake`, `agent`, `gate`, `outreach`, `human`, `won`, `lost`, `parked`), valfri ansvarig agentprofil (`scout`, `strategist`, `builder`), promptmall/skill och förväntad artefakt (t.ex. verifierad kontakt, bolagsanalys, skräddarsydd prospekt-PDF, demotidning, e-postutkast).
4. **Tight länk till Koherents ärendemotor (`cases`) och avtal (`contracts`):**
   - När en deal flyttas in i ett `agent`- eller `gate`-steg med `auto_create_case=1` (eller explicit `--dispatch`) skapas ett länkat `case` med dealens hela kontext och artefakter — synligt i Hermes och Omarchy Bar.
   - När en deal landar i `won` kopplas den vidare mot `contracts` och `projects`.

---

## 2. Beslut (D1–D6)

| ID | Beslut | Skäl | Riktlinje nedåt |
|---|---|---|---|
| D1 | 6 tabeller direkt i `koherent.db`: `crm_accounts`, `crm_contacts`, `crm_pipelines`, `crm_stages`, `crm_deals`, `crm_interactions`. | Noll extra server-stack på `vardagsrum`, delad `orgs`-isolering, direkt åtkomst för CLI/REST/MCP/Hermes. | Alla CRM-rader bär `org_id` och respekterar `visible_org_ids`. |
| D2 | `UNIQUE(pipeline_id, account_id)` på `crm_deals`. | Gör mass-skapande av deals ur filter helt idempotent — samma bolag skapas aldrig dubbelt i samma pipe. | `batch_create_deals` returnerar `{created, skipped_existing}`. |
| D3 | Steg bär `stage_kind` (`intake`/`agent`/`gate`/`outreach`/`human`/`won`/`lost`/`parked`), `agent_profile`, `skill_ref`, `prompt_template`, `auto_create_case`, `expected_artifact`. | Skiljer AI-produktionssteg från mänskliga grindar och utskick utan hårdkodade säljtrattar. | Flytt till `won`/`lost`/`parked` uppdaterar `crm_deals.status` automatiskt. |
| D4 | Tight koppling till `cases`: `crm_deals.active_case_id` länkar pågående agent- eller gate-ärende. | Ett enda ställe för arbete, beslut och aviseringar (Omarchy Bar + Hermes). | Vid stegflytt med dispatch skapas ett `case` under pipens `project_id` + `org_id` med kontext-snapshot. |
| D5 | Kontaktkvalitet följer `KONTAKT_SPEC.md` (`Personlig, publicerad`, `Funktionsadress`, `Mönster`, `Växel`, `Ej hittad`) med käll-URL. | Ingen gissad skräpdata; agenter ser direkt om kontaktjakt behövs. | `crm_contacts.contact_quality` + `source_url` lagras explicit. |
| D6 | B2C-massutskick och fungerande `jobbsok.db` lämnas utanför kärn-CRM:et i E13a/b. | Undviker scope-glidning; E13 fokuserar på AI-native B2B/partner/media/investerar-pipes. | `jobbsok.db` kan senare speglas read-only vid behov. |

---

## 3. Etappindelning & Acceptans

### E13a — Core DB, CLI, Import & Pipe-motor
- [ ] Tabeller `crm_accounts`, `crm_contacts`, `crm_pipelines`, `crm_stages`, `crm_deals`, `crm_interactions` skapas idempotent i `Db::init()`.
- [ ] CLI `koherent crm`:
  - `account add|list|show` (filter på `org`, `segment`, `country`, `tier`, `q`)
  - `contact add|list`
  - `pipe create|list|show|stage-add` (inkl. färdiga mallar: `--preset ai-native-b2b | podcast | investor | consulting`)
  - `deal batch-create` (mass-skapa deals på filtrerat urval av `crm_accounts`, idempotent)
  - `deal list|show|move|batch-move|attach|log`
- [ ] Tight länk: `move` med `auto_create_case=1` eller `--dispatch` skapar/länkar ett `case` i `cases` (inkl. `blocked_on_human` för `gate`-steg) och loggar `stage_change` i `crm_interactions`.

### E13b — REST API, Klientläge, MCP & Web UI Kanban Pipe
- [ ] REST-endpoints under `/api/v1/crm/...` (accounts, contacts, pipelines, stages, deals, batch-create, move, batch-move, attach, interactions) med auth + `org_id`-synlighet.
- [ ] Klientläge (`KOHERENT_URL`) + MCP-verktyg (`koherent_crm_*`) så Hermes-agenter kan läsa/uppdatera deals och bifoga artefakter direkt.
- [ ] Ny vy **CRM** i `webapp.rs` (`work.koherent.se` / `:8787`):
  - Pipeline-väljare + **"+ Ny pipe"** (med AI-native mall eller egna steg)
  - **Universe-modal / vy** med filter (`org`, `segment`, `country`, `tier`, sök) + **"Mass-skapa deals"** till vald pipe
  - **Kanban-pipe** med steg-badges (`AGENT`, `GATE`, `OUTREACH`, `WON`), flytt mellan steg, batch-flytt av kolumn, snabb-dispatch till Hermes-case, artefakt-lista och tidslinje.

### E13c — Seed med verklig data
- [ ] Importskript som fyller `crm_accounts` + `crm_contacts` från:
  - Publierai hitlist (`data/*.csv`, `data/fi/*.csv`, `data/fr/*.csv` + respektive `kontakter/*.csv`)
  - Merlinstruction podcast-tourné (`episodes.db`, 132 poddar)
  - Vault `people/*.md` + `business/*.md`
- [ ] Skapa 3 färdiga startpipes (`publierai-lokalpress-sv`, `publierai-partners`, `merlinstruction-podcast`) redo att använda direkt.

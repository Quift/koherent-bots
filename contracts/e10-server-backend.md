# Etapp E10 — Vardagsrumsservern som enda skrivbara primär för Koherent

**Cases:** `2026-12-11-koherent-bots-e10a-server-primar`, `…-e10b-klientlage-laptops`, `…-e10c-hermes-bryggan-over-rest`
**Repository:** `/home/pierre-emil/src/koherent` (grenar `wt/e10a-server-primary`, `wt/e10b-client-mode`, `wt/e10c-…`)
**ADR:** `contracts/e6-desktop-deploy.md` §2c (2026-12-11, commit `3ce9f79`). Det här dokumentet är kontraktet som E10a, E10b och E10c bygger mot. E10b och E10c ändrar inte API:et i §E10a.4 utan att uppdatera det här dokumentet först.

---

## 0. Beslut som gäller hela E10 (fråga inte om dem igen)

| # | Beslut | Källa |
|---|---|---|
| D1 | Vardagsrumsdatorn (`vardagsrum`, 192.168.1.247, användare `pierre`) blir enda skrivbara primär för Koherent-tabellerna och matar båda laptoparna. | ADR §2c |
| D2 | **Alternativ B:** Hermes kanban stannar på varje laptop i en egen `kanban.db`. Bryggan pratar REST med servern. Skälet: Solveig ska inte se Pierre-Emils kundärenden i sin kanban. Separationen hör hemma i `koherent.db` (`owner_id`, `private/shared`, orgs). | ADR §2c |
| D3 | Bara LAN `192.168.1.0/24`, bearer-token. Ingen publik domän, ingen Caddy, ingen TLS i E10. `deploy/Caddyfile` ligger kvar oanvänd. | ADR §2c |
| D4 | Syncthing behålls för Obsidian-valvet. Media ligger på NAS:en (NAS326, 192.168.1.106), automonterad på servern som `/mnt/nas/Documents` och `/mnt/nas/admin`. | ADR §2c |
| D5 | P52:ans `~/.local/share/koherent/koherent.db` förblir primär tills E10b och E10c är godkända. **Cutover är en mänsklig gate** (Pierre-Emil kör `deploy/CUTOVER.md`). | ADR §2c |
| D6 | `koherent gcal sync` körs på exakt en värd per Google-konto. Under skuggläget kör den bara på P52:an. Ingen Google-credential kopieras till servern före cutover. | e6 §2b |
| D7 | Servern startas aldrig om på distans: LUKS kräver lösenfras vid konsolen. | host-anteckning |

Röda linjer på servern (rörs aldrig av E10): `/usr/local/bin/tv` (+ `tv.orig`, `tv.v2`), `tv-keyboard-watch.service`, `hermes-gateway.service`, `~/.hermes/`, `~/.local/bin/halsologg` + `halsologg.timer`, `/etc/sudoers.d/zz-pierre-nopasswd`, polkit-regeln.

---

## 1. Gemensamma regler för REST-ytan

### 1.1 Autentisering

- `Authorization: Bearer koh_<48 hex>` på alla `/api/v1/*` utom `GET /api/v1/health`. Servern slår upp BLAKE3-hashen i `api_tokens`; en token hör till exakt en actor (`actors.id`). **Actorn kommer alltid från token.** Klienter kan inte låtsas vara någon annan; `--actor` i klientläge måste vara samma som tokenens actor (E10b).
- Token per människa: `pierre-emil`, `solveig`. Agentaktörer får egen token bara när de behöver nå servern direkt (`hermes`, `claude-code`); bryggan (E10c) använder människans token, inte en agents (se §E10c.3).
- Tokens skapas med `koherent token create --for <actor> --label <etikett>` på servern (mot serverns databas). Råtoken skrivs en gång till stdout och lagras sedan bara som BLAKE3-hash i databasen. De hamnar aldrig i git, i enhetsfiler eller i loggar.
- Klientsidan förvarar token i `~/.config/koherent/token` (läge `0600`, katalog `0700`) eller i `KOHERENT_TOKEN`. SSE-strömmen tar även `?token=` (webbläsarens `EventSource` kan inte sätta headers); den vägen används inte av CLI:n eftersom URL:er hamnar i loggar.
- `koherent serve --allow-local-dev <actor>` (utvecklingsfallback utan token) **vägras** om `--bind` inte är loopback. Annars skulle hela LAN:et vara den actorn.
- Bakom ufw: `8787/tcp ALLOW IN from 192.168.1.0/24`. Inget annat öppnas.

### 1.2 JSON-form

Svaret är samma JSON som `koherent --json` skriver för motsvarande kommando, med `"ok": true` tillagt:

- CLI-utdata är ett **objekt** (`summary`, `queue`, `rank`, `next`, `depend`, `schedule` …): fälten ligger på toppnivå bredvid `ok`. `summary` är undantaget som skickas utan `ok` (som idag).
- CLI-utdata är en **lista eller en enskild entitet**: den läggs under ett fast nyckelnamn (`cases`, `case`, `tasks`, `task`, `notifications`, `notification`, `events`, `orgs`, `documents`, `document`) som de befintliga endpoints gör.
- Fel: `{"ok": false, "error": "<text>"}` med HTTP-status `401` (ogiltig/saknad token), `400` (ogiltig indata), `403` (finns men syns inte för den här personen, eller åtgärd förbjuden för den här actorn), `404`, `409`, `500`.

Klienten i E10b packar upp svaret med tabellen i §E10b.2 så att `--json` blir byte-för-byte lika med lokal körning (utom `ok`-fältet, som tas bort, och tidsstämplar).

### 1.3 Synlighet per person

All läsning och skrivning går genom `Database::can_view_in_org(viewer, owner_id, visibility, assignee_id, org_id)` (samma funktion som CLI:n). Regler:

1. `visibility = private`: syns bara för `owner_id`, `assignee_id` och `system`.
2. Människor ser bara ärenden i orgs där de är medlem (`orgs.members_json`).
3. Ett dolt ärende **räknas inte** någonstans: inte i `queue.items`, inte i `queue.counts`, inte i `summary.open_cases_count`/`queue`/`human_gates`, inte i `cases`, inte i SSE-händelser, inte i `documents`.
4. Direkt åtkomst till ett dolt ärende (`GET /cases/{id}`, `POST /cases/{id}/…`) ger `403`. (Befintligt beteende; id:n är läsbara slugs, så förekomsten är ingen hemlighet inom hushållet.)
5. Notiser syns bara för mottagaren (`recipient_id` = personen, `both` eller `all`). Att kvittera (`dismiss`, `ack-desktop`) en annans notis ger `404`.

6. **Ärenden utan org (`org_id IS NULL`) är synliga för båda människorna när de är `shared`.** Orgregeln i punkt 2 gäller bara ärenden som har en org; utan org finns inget medlemskap att kontrollera. Det är CLI:ns befintliga beteende och koden gör samma sak, men det motverkar syftet med att skydda Pierre-Emils kundärenden för Solveig. På kopian 2026-12-11: 112 av Pierre-Emils ärenden (54 öppna) har ingen org och är `shared`. Se E10a.8 och `deploy/CUTOVER.md` steg 6b (mänsklig gate före Solveigs token).
7. **Rank är global per lane/projekt.** `rank case|project` flyttar ett ärende bland *alla* öppna rankade ärenden i gruppen och numrerar om tätt `1..n`, även ärenden som den som anropar inte ser (annars skulle rankvärdena kollidera). Det som *rapporteras* filtreras däremot: `renumbered` i svaret, i den lagrade `case.ranked`/`project.ranked`-händelsen och i SSE nämner bara ärenden/projekt som mottagaren får se. Det som läcker är att positionerna (`from`/`to`) räknar med dolda ärenden; id:n och titlar läcker inte.

SSE (`/api/v1/events/stream`) filtreras per prenumerant med `Database::event_visible_to`: `case`-/`task`-/`document`-händelser följer ärendets synlighet, `notification`-händelser går bara till mottagaren, `vault`-händelser går till alla, allt annat (t.ex. `actor`, `auth`) bara till den som orsakade händelsen. En händelse som inte syns skickas inte alls.

### 1.4 Skrivningar publicerar händelser

Varje REST-skrivning som idag anropar `state.publish(ev)` gör det fortfarande. De nya skrivande endpoints (`rank`, `depend`, `undepend`, `schedule`, `unschedule`, `next`) publicerar händelsen som `db.rs`/`queue.rs` redan registrerar (`case.ranked`, `case.dependency_added`, …), så att `koherent watch` (E10b) kan uppdatera bar-filerna. Handlern läser högsta `events.id` före anropet och publicerar allt som anroparen registrerade efter det (`AppState::publish_since`), inklusive `case.claimed` för `next`. Före leverans till en prenumerant strippas sekundära id:n den inte får se (`Database::scrub_event_for`): beroendemålet i `case.dependency_added|removed` (`depends_on`, `depends_on_title`, `depends_on_status`) och dolda poster i `renumbered`.

---

# E10a — Servern som primär (skuggläge) · denna etapp

## E10a.1 Mål

Servern kan bli primär utan att något flyttas ännu. `koherentd` kör som systemtjänst på `vardagsrum` mot en **märkt kopia** av P52:ans databas, API:et har de luckor E10b behöver, installationen är idempotent, backupen till NAS:en körs med BLAKE3, och `deploy/CUTOVER.md` beskriver flyttdagen och återvägen. P52:an förblir primär.

## E10a.2 API-luckor som stängs

Redan fanns: `health`, `summary`, `projects`, `cases` (lista/skapa/visa), `cases/{id}/tasks`, `now`, `claim`, `gate`, `resolve-gate`, `close`, `tasks/{id}/toggle`, `documents`, `ooda/scan`, `notify`, `notifications` (+ `dismiss`), `events/stream`, `auth/me`, CalDAV.

Nytt i E10a:

| CLI | REST | Svar (`--json`-form) |
|---|---|---|
| `queue [--lane L] [--state S] [--limit N]` | `GET /api/v1/queue?lane=arbete\|liv&state=redo\|schemalagt\|beroende\|alla&limit=N` (state default `redo`) | `QueueReport`: `{ok, today, counts{arbete,liv,total}, items[…]}` |
| `next [--session S] [--lane L]` | `POST /api/v1/next` `{session?, lane?}` (session default `hermes-worker`) | `{ok, job}` där `job` är `null` när kön är tom. Claim sker atomiskt i servern, bara `redo`. |
| `rank case <id> <pos>` | `POST /api/v1/rank/case/{id}` `{position}` | `RankOutcome`: `{ok, entity, id, lane, project_id, from, to, changed, renumbered[]}` |
| `rank project <id> <pos>` | `POST /api/v1/rank/project/{id}` `{position}` | som ovan. Bara människor (`403` för agent-token). |
| `depend <id> --on X` / `--on-person P` | `POST /api/v1/cases/{id}/depend` `{on}` eller `{on_person}` | `{ok, case_id, kind, target, added}` |
| `undepend <id> [--on X \| --person]` | `POST /api/v1/cases/{id}/undepend` `{on?, person?}` | `{ok, case_id}` |
| `schedule <id> --not-before D` | `POST /api/v1/cases/{id}/schedule` `{not_before}` | `{ok, case_id, not_before, changed}` |
| `unschedule <id>` | `POST /api/v1/cases/{id}/unschedule` | `{ok, case_id}` |
| `gcal list --days N` | `GET /api/v1/gcal/events?days=N` | `{ok, events[…]}` (samma `CalendarEvent` som CLI) |
| `notifications ack-desktop <id>` | `POST /api/v1/notifications/{id}/ack-desktop` | `{ok}` |
| `org list` | `GET /api/v1/orgs` | `{ok, orgs[…]}` (bara orgs där personen är medlem) |

Täcker E10b:s vardagskommandon: `summary` ✓, `queue` ✓, `next` ✓, `now` ✓ (`POST /cases/{id}/now`), `case show` ✓ (`GET /cases/{id}`), `case create` ✓ (`POST /cases`), `case close` ✓, `task toggle` ✓, `gate`/`resolve-gate` ✓, `notify` ✓, `notifications` ✓ (+ `dismiss`, `ack-desktop`), `gcal list` ✓, `rank`/`depend`/`schedule` ✓. Kalenderfilen `calendar-<actor>.ics` hämtas från `GET /caldav/{actor}/calendar.ics` (samma funktion som skriver filen lokalt, `build_icalendar_feed`).

Ändringar i befintliga endpoints:

- `GET /documents` filtreras med ärendets/projektets synlighet (tidigare returnerades alla).
- `POST /notifications/{id}/dismiss` och `ack-desktop` kräver att notisen är adresserad till anroparen.
- `POST /hermes/sync|reply` och `POST /cases/{id}/hermes` svarar `501` på servern (`"hermes bridge runs on the laptop (E10c)"`) om inte `KOHERENT_SERVER_HERMES=1` är satt. Annars skulle en LAN-token skriva i serverns egen `~/.hermes/kanban.db`. E10c ersatte dem och tog bort dem helt (§E10c.3).
- `KOHERENT_NAS_COLD_DIR` och `KOHERENT_NAS_BACKUP_DIR` har standardvärden under `/mnt/nas/admin/koherent/` (tidigare `/mnt/zyxel-nas/…` som aldrig fanns).

## E10a.3 Datamodell

Ingen ändring i E10a. Servern kör samma `Database::init` (additivt, idempotent). Kopian som körs i skuggläge innehåller fortfarande Hermes-tabellerna (se §E10c.2); de används inte av servern.

## E10a.4 Installation på servern (`deploy/install-livingroom-server.sh`)

| Sak | Värde |
|---|---|
| Användare | `KOHERENT_USER` = `$SUDO_USER` (annars den som kör), alltså `pierre` på servern. Ingenting hårdkodat till `pierre-emil`. |
| Binär | `/usr/local/bin/koherent` (kopieras bara om innehållet skiljer) |
| Data | `/var/lib/koherent/` (`0750`, ägare `pierre`), databas `/var/lib/koherent/koherent.db` |
| Konfiguration | `/etc/koherent/koherent.env` (`0640 root:<användare>`), skrivs **bara om den saknas**. Innehåller `KOHERENT_BIND=0.0.0.0:8787`, `KOHERENT_DB`, `KOHERENT_NAS_*`. Inga hemligheter. |
| Enheter | `koherentd.service` (alltid på), `koherent-nas-backup.{service,timer}` (stündligen). `koherent-ooda.{service,timer}` installeras men **aktiveras inte** (se E10a.8). |
| Brandvägg | `ufw allow from 192.168.1.0/24 to any port 8787 proto tcp comment 'koherentd LAN'`; läggs bara till om regeln saknas. Inga andra regler ändras. |
| NAS | Backup och kallt media under `/mnt/nas/admin/koherent/{backups,cold}` (den verkliga CIFS-monteringen). `koherentd` rör aldrig NAS:en; bara backuptjänsten gör det. |
| Läge | `--dry-run` (standard) skriver ut vad som skulle ändras och ändrar inget. `--apply` utför det. Båda är idempotenta: en körning till skriver `0 changes`. |
| Caddy | Installeras eller konfigureras inte. |

`koherentd.service` är härdad (`NoNewPrivileges`, `ProtectSystem=strict`, `ProtectHome=true`, `PrivateTmp`, `ReadWritePaths=/var/lib/koherent`). NAS-sökvägar står inte i `koherentd`-enheten: servern ska starta efter ett strömavbrott även när NAS:en är nere. Backuptjänsten har `RequiresMountsFor=/mnt/nas/admin` och `ReadWritePaths=/var/lib/koherent -/mnt/nas/admin`.

## E10a.5 Backup

`koherent storage backup` (timer varje timme):

1. `VACUUM INTO` till en lokal mellanfil i `/var/lib/koherent/backup-staging/` (SQLite-lås över CIFS är opålitliga, så databasen skrivs aldrig direkt mot NAS:en).
2. BLAKE3 av filen, atomisk kopia till NAS:en med verifiering efter kopieringen: `…/backups/db/koherent-<stamp>.db`, plus `koherent-<stamp>.db.blake3` (nytt: en kontrollsumma per ögonblicksbild) och `koherent-latest.db` + `koherent-latest.db.blake3`.
3. Gallring: de senaste `--keep` ögonblicksbilderna sparas (standard 168 = en vecka stündligen); äldre `koherent-*.db` och deras `.blake3` tas bort. `koherent-latest.db*` rörs aldrig.
4. `--watch`-kataloger saknas på servern (valvet ligger kvar på laptoparna via Syncthing) och hoppas över.

Verifiering: `sha`-raden i `.blake3` ska stämma med `b3sum`/`koherent`-hashen, och `sqlite3 <fil> "PRAGMA integrity_check"` ger `ok`.

## E10a.6 Skuggläge

- En färsk `sqlite3 …koherent.db ".backup '<kopia>'"` av P52:ans databas läggs på servern som `/var/lib/koherent/koherent.db` och en fil `/var/lib/koherent/KOPIA-INTE-PRIMAR.txt` anger tid, källa och att databasen är en kopia (P52:an är primär). Kopian får inte ändras av någon klient som tror att den är skarp: inga laptops pekar på servern i skuggläget.
- `koherentd` körs som systemtjänst mot kopian. Tokens skapas på servern mot kopian (`pierre-emil`, `solveig`); de gäller bara kopian och försvinner när kopian byts ut. Vid cutover skapas nya tokens (CUTOVER.md steg 7).
- `gcal sync` körs **inte** på servern; inga Google-credentials kopieras dit.
- Verifiering från P52:an över LAN: `health`, `summary`, `queue?state=alla` (antal = `koherent --db <kopia> --json queue --state alla` lokalt), Solveig-token ser inte Pierre-Emils privata ärenden, NAS-backup med BLAKE3 landar, hälsologgen fortsätter, `tv status` oförändrad.

## E10a.7 Klart när (E10a)

- [ ] Detta dokument finns och täcker E10a–c.
- [ ] `cargo build --release`, `cargo test --offline`, `cargo clippy --all-targets -- -D warnings` gröna; tester för varje ny endpoint inklusive synlighet (privat ärende från en annan människa syns inte och räknas inte), SSE-filtrering och -publicering för de skrivande endpoints, rank utan läckta id:n, `doc_health` per person, `--allow-local-dev`-vägran, backupgallring och BLAKE3-filer.
- [ ] `koherentd` kör som systemtjänst på `vardagsrum` mot kopian; `GET /api/v1/queue?state=alla` från P52:an har lika många poster som lokal `queue --state alla` mot samma kopia.
- [ ] `sudo ufw status` visar `8787/tcp ALLOW IN 192.168.1.0/24` och inget annat nytt; en andra installerarkörning ger `0 changes`.
- [ ] NAS-backup med `.blake3` finns och klarar `PRAGMA integrity_check`.
- [ ] `deploy/CUTOVER.md` med cutover, rollback och dropbear-instruktion.
- [ ] Hälsologgen på servern får fortsatt rader och `tv status` är som före (D3/D3, power-saver, turbo av).
- [ ] P52:ans levande databas, `~/.local/bin/koherent` och `koherent-gcal-sync.timer` orörda.

## E10a.8 Kända begränsningar som människan ska känna till

- **Ärenden utan org syns för Solveig om de är `shared`** (112 av Pierre-Emils ärenden, 54 öppna, på kopian 2026-12-11; bland dem `hermes-t_*`-ärenden och kundärenden som `…-sense-pitch-wallerstein`). Koden följer CLI:ns regel, så detta är ingen bugg i E10a utan ett integritetsbeslut som Pierre-Emil tar före Solveigs token (`deploy/CUTOVER.md` steg 6b: backfilla `org_id`/sätt `private`, ändra regeln, eller acceptera uttryckligen). Skuggläget verifierade bara `visibility='private'`; slutkontrollen (steg 10) täcker nu också ärenden utan org.
- **Rank är global** (se §1.3 punkt 7): dolda ärenden kan omnumreras av någon annans `rank`, men namnges aldrig.
- **OODA-skanningen (`ooda scan`, `storage sweep`) lämnas avstängd på servern.** Den läser dokument och projektmappar i valvet, som inte finns på servern förrän E11. Ingen timer kör den på P52:an heller idag, så ingenting försämras, men dokumentfärskheten är blind tills E11 (eller tills skanningen får köras mot valvet via klienten).
- `POST /documents` och `/ooda/scan` finns kvar men arbetar mot serverns filsystem; användbara först efter E11.
- LUKS: efter strömavbrott väntar servern på lösenfras vid konsolen tills dropbear-upplåsning är gjord (instruktion i `CUTOVER.md`, görs med Pierre-Emil på plats).
- En enda skrivare: SQLite över NAS eller Syncthing är förbjudet. Databasen ligger lokalt på servern; bara backupkopior går till NAS:en.

---

# E10b — Klientläge på laptops (byggs i `wt/e10b-client-mode`)

## E10b.1 Mål

Laptoparna blir klienter mot servern för Koherent-tabellerna. **Utan `KOHERENT_URL` beter sig allt exakt som idag** (lokal SQLite, alla befintliga tester oförändrade).

## E10b.2 Klientläge i CLI

Aktiveras av `KOHERENT_URL` (t.ex. `http://192.168.1.247:8787`) + token (`KOHERENT_TOKEN` eller `KOHERENT_TOKEN_FILE`, standard `~/.config/koherent/token`, måste vara `0600`, annars vägrar CLI:n). I klientläge ignoreras `--db`.

| Kommando | REST | Uppackning av svaret → `--json` |
|---|---|---|
| `summary` | `GET /summary` | hela svaret |
| `queue` | `GET /queue?…` | svaret utan `ok` |
| `next` | `POST /next` | `{job}` |
| `now <id>` | `POST /cases/{id}/now` | `.case` |
| `cases` | `GET /cases?…` | `.cases` |
| `show <id>` | `GET /cases/{id}` | `{case, tasks}` |
| `add` | `POST /cases` | `.case` |
| `close <id>` | `POST /cases/{id}/close` | `.case` |
| `claim <id>` | `POST /cases/{id}/claim` | `.case` |
| `gate`, `resolve-gate` | `POST /cases/{id}/gate`, `/resolve-gate` | `.case` |
| `task add`, `task toggle` | `POST /cases/{id}/tasks`, `POST /tasks/{id}/toggle` | `.task` |
| `notify` | `POST /notify` | `.notification` |
| `notifications list` / `dismiss` / `ack-desktop` | `GET /notifications`, `POST /notifications/{id}/dismiss`, `…/ack-desktop` | `.notifications` / `{ok}` |
| `gcal list` | `GET /gcal/events` | `.events` |
| `rank`, `depend`, `undepend`, `schedule`, `unschedule` | se E10a.2 | svaret utan `ok` |
| `org list` | `GET /orgs` | `.orgs` |
| `doc list` | `GET /documents` | `.documents` |

Allt annat (`import-vault`, `migrate-vault`, `gcal sync`, `storage *`, `ooda scan`, `hermes *`, `token create`, `mcp`, `doc register|verify|depend`, `org init-client|set-status`) ger i klientläge ett tydligt fel (`koherent: '<kommando>' stöds inte i klientläge (KOHERENT_URL är satt)`, exit-kod 2) och **skriver aldrig lokalt**. `mcp` och `serve` avgörs före alla andra kommandon: med `KOHERENT_URL` satt ger de samma fel (exit 2) och öppnar aldrig en lokal databas. En uttryckligen satt `--actor`/`KOHERENT_ACTOR` (inte standardvärdet) jämförs mot `GET /auth/me`; avviker den från tokenens actor ger CLI:n exit 2 (`--actor <x> matchar inte tokenens actor <y>`) innan något skickas. Utan explicit actor används tokenens actor. Nätverksfel ger exit-kod 3 med servern i meddelandet; ingen tyst återgång till lokal databas.

Paritetskrav: för varje vardagskommando ger lokal körning mot en kopia och fjärrkörning mot `koherent serve` på samma kopia identisk JSON (utom tidsstämplar och genererade id:n).

## E10b.3 `koherent watch`

User-tjänst per laptop (`deploy/koherent-watch.service`, `ExecStart=%h/.local/bin/koherent watch`). Prenumererar på `GET /api/v1/events/stream` med token i headern, reconnect med exponentiell backoff (1 s → 30 s) och full omsynk efter varje (åter)anslutning. Vid varje händelse (debounce 200 ms) och vid start:

1. `GET /summary` → `~/.local/share/koherent/bar-<actor>.json` (samma pretty-JSON som `write_bar_snapshots` skriver),
2. `GET /caldav/<actor>/calendar.ics` → `calendar-<actor>.ics`,

båda atomiskt (tempfil + rename). Baren och Intemporel ser ingen skillnad. En ny `bar-<actor>.json` ska finnas inom 2 s efter en ändring via API:et. Tjänsten installeras **inte** på P52:an före cutover (den skulle skriva över bar-filerna som den levande databasen skriver).

## E10b.4 `koherent-app`

Oförändrad: appen anropar `koherent --json …`; i klientläge går det över REST. Inga ändringar i `desktop-app/`.

## E10b.5 Klart när

Se E10b-kortet: paritetstest per kommando, watch-test (ändring → ny bar-fil < 2 s, reconnect efter serveromstart), alla befintliga tester gröna utan `KOHERENT_URL`, build/test/clippy gröna.

**Status 2026-12-11 (`wt/e10b-client-mode`):** uppfyllt. `src/client.rs` (HTTP/1.1 + SSE-klient, http-only, token aldrig i logg/fel, tokenfil kräver 0600), `src/watch.rs` (`koherent watch`, backoff 1→30 s, debounce 200 ms, atomiska skrivningar), dispatch i `src/main.rs::run_client`/`run_watch`, unit `deploy/koherent-watch.service`. Tester i `tests/e10b_client_mode.rs`: paritet lokal vs klientläge mot en live `koherent serve` för `summary`, `queue`, `cases`, `show`, `now`, `add`, `close`, `gate`, `resolve-gate`, `task toggle`, `rank`, `depend`, `schedule`, `next`, `notify`, `notifications list`, `gcal list` (tidsstämplar/genererade id:n bortskrapade); `watch --once` reproducerar `bar-<actor>.json` byte-för-byte mot `write_bar_snapshots`; en API-ändring når baren < 2 s och watchern återansluter efter serveromstart; icke-stödda kommandon (inkl. `mcp`, `serve`) ger exit 2 och skriver aldrig lokalt; en explicit `--actor` som avviker från tokenens actor ger exit 2 utan skrivning, en matchande fungerar. Hela sviten grön (`cargo test --offline`), `cargo clippy --all-targets -- -D warnings` grön.

---

# E10c — Hermes-bryggan över REST (`wt/e10c-hermes-rest`)

## E10c.1 Mål

Varje laptop har sin egen Hermes kanban (`kanban.db`). Servern äger ärenden, kö, kalender och notiser. Bryggan (`src/bridge.rs`; `koherent hermes sync|dispatch|reply|on-exit` i klientläge) synkar ärenden ↔ kort över REST och bär personens synlighet till den laptopens kanban. Servern ser aldrig ett kort.

## E10c.2 Datamodell: delningen av Hermes-tabellerna

Före E10c låg Hermes kanban-tabeller **i samma fil** som Koherent (`HERMES_KANBAN_DB=…/koherent.db`; ADR e8):

| Tabell | Ägare efter E10 |
|---|---|
| `actors`, `api_tokens`, `orgs`, `pillars`, `goals`, `contracts`, `projects`, `cases`, `case_checklists`, `case_deps`, `documents`, `document_deps`, `events`, `notifications`, `calendar_events`, `gcal_push_map`, `auth_states`, `web_sessions` m.fl. | **Servern** (`koherent.db`, enda skrivare) |
| `tasks`, `task_links`, `task_comments`, `task_events`, `task_runs`, `task_attachments`, `kanban_notify_subs` (Hermes kernel) | **Respektive laptop** (`~/.hermes/kanban.db`; `HERMES_KANBAN_DB` pekar dit, inte på `koherent.db`) |
| `koherent_bridge` (bryggans enda egna tillstånd: kort → ärende, öppen gate, avslutat) | **Respektive laptop**, i `kanban.db` |

Regler:

1. Servern skapar och läser inga Hermes-tabeller: `Database::open_server` (används av `koherent serve`) kör `init` utan dem. Rader som redan finns i en kopia rörs inte av servern; `scripts/e10c-split-db.py` lämnar dem utanför serverhalvan.
2. Kort refererar till serverns ärende via `tasks.case_id` (text, ingen FK; de två FK:erna `tasks.case_id → cases` och `tasks.ooda_doc_id → documents` släpps vid delningen) och `idempotency_key`. Nyckeln är `koherent:<case_id>` för kort som bryggan skapar; orchestratorns kort har `koherent:<case_id>:<suffix>` och kopplas till ärendet via `cases.hermes_task_id` (`Bridge::resolve_case`).
3. Servern känner inte till kort. Allt serverns behov (gate, klar, claim) uttrycks som ärendeoperationer.
4. **Delningen** görs en gång vid cutover: `scripts/e10c-split-db.py` (`CUTOVER.md` steg 3b). Den tar en `.backup`-kopia av den gemensamma filen och skriver tre filer: serverns `koherent.db`, Pierre-Emils `kanban.db` (alla Hermes-rader, ursprunglig DDL, **id:n och idempotency-nycklar oförändrade**) och en tom `kanban.db` åt Solveig. Den verifierar per tabell antal + SHA-256 av raderna, att summan av rader före = efter (server + kanban.db), `PRAGMA foreign_key_check` tom och `integrity_check` ok i båda. Den skriver aldrig över något, lämnar ingenting efter ett misslyckande och är idempotent: en andra körning säger `unchanged` och ändrar inte en byte; avviker befintliga utdata från vad en ny delning skulle ge vägrar den (exit 1). Ersätter det tidigare `scripts/e10-split-kanban.py`.

## E10c.3 Bryggan

- Körs på laptopen med **personens token** (`KOHERENT_URL` + `~/.config/koherent/token`), inte en agents. Bryggan vägrar en agenttoken och en gemensam `koherent.db` (annars skulle den skriva Hermes-kort i serverns fil). Synligheten blir därmed personens egen: ett privat ärende från den andra personen eller ett ärende i en org personen inte är medlem i når aldrig den laptopens kanban.
- **Urvalsregel (`bridge::selects_case`):** laptopen kör ärenden som personen **äger**, plus delade ärenden som uttryckligen är tilldelade personens **egen Hermes** (`hermes-<person>`; agentaktörer som `Database::init` skapar: `hermes-pierre-emil`, `hermes-solveig`). Ett ärende som bara syns i kön (någon annans delade ärende, org-löst eller inte, tilldelat en generisk agent) stannar på ägarens laptop. Servern upprätthåller samma regel på `hermes-link` (`Database::bridge_may_run`), så en modifierad klient kan inte heller ta ett ärende: 403.
- Server → kanban: urvalet ur `GET /queue` + `GET /cases/{id}` i läge `redo` blir kort (`idempotency_key = koherent:<case_id>`). Efter att kortet skapats anropar bryggan `POST /cases/{id}/hermes-link {card_id, profile, assignee}` så att ärendet pekar på kortet (`hermes_task_id`; första laptopen vinner, ett annat kort ger 409). Ärenden i inaktiva orgs dispatchas inte. `POST /next` används **inte**: det skulle tilldela/claima åt personen utan att något kort finns.
- Kanban → server: kort i `blocked` med fråga → `POST /cases/{id}/gate` (+ en låg, förkvitterad panelnotis åt personen); `done` med resultat → `POST /cases/{id}/close`; kort i `review` → `POST /cases/{id}/hermes-state {card_id, state:"review"}` och **ingen** gate (reviewer-profilen äger det); `running` → `state:"running"`.
- Server → kanban (svar): ett gate som besvarats på servern blir en kommentar på kortet och status `ready` **bara om svaret lämnade ärendet hos en agent**: ärendet är öppet, `agent_state` `queued`/`running` och tilldelat någon annan än personen/ägaren (`bridge::handed_back_to_agent`). Två andra utfall väcker inte kortet: (a) **människan stängde ärendet** medan gaten var öppen → kortet **avbryts** (`status = cancelled`, kommentar `Ärendet stängdes på servern (<utfall>); kortet körs inte om.`, händelsen `cancelled`, räknas i `closed_on_server`) och regleras, så Hermes aldrig återupptar ett avbrutet ärende; (b) **människan tog över** (`resolve-gate` med `next_assignee` = personen, ärendet `idle`) → kortet **förblir `blocked`**, ingen ny gate öppnas och agenten tar inte tillbaka ärendet. Lämnas ärendet senare tillbaka till en agent väcks kortet. Testade av `a_case_closed_by_the_human_does_not_wake_its_blocked_card` och `a_gate_answered_by_a_human_takeover_leaves_the_card_blocked`. `koherent hermes reply` går via `POST /cases/{id}/resolve-gate` och skriver kortets kommentar lokalt.
- Kort utan ärende (skapade för hand i Hermes) blir ett **privat ärende** åt personen (`POST /cases`, `visibility: private`), aldrig delat.
- API-tillägg: `POST /cases/{id}/hermes-link` och `POST /cases/{id}/hermes-state`. De gamla `/hermes/sync`, `/hermes/reply` och `POST /cases/{id}/hermes` (501 från E10a) är **borttagna**.
- Nätverksfel mot servern **avbryter passet** (exit-kod 3, servern i meddelandet); korten ligger kvar orörda och nästa tick tar dem. `cases_unreachable` räknar bara ärenden servern svarar 403/404 för (dolda eller borttagna för personen), inte nätverksfel.

## E10c.4 Klart när

Se E10c-kortet. Minst: två laptoppar mot samma server ger varsin kanban med bara sin persons ärenden; ett gate från en laptop syns i den andras `summary` bara om ärendet är delat.

**Status 2026-12-11 (`wt/e10c-hermes-rest`, byggd ovanpå E10b `26697bb`): uppfyllt.** Bevis:

- `tests/e10c_split.rs`: delningen flyttar varje rad en gång (radsumma före = efter, id:n och nycklar bevarade, `foreign_key_check` tom i båda, en andra körning byte-identisk); vägrar skriva över och lämnar inget efter ett fel.
- `tests/e10c_bridge.rs` (live `koherent serve` på en kopia, två personer med var sin token och kanban):
  - `selection_rule_owner_or_own_hermes` och `two_laptops_get_only_their_persons_cards`: Solveigs brygga får inga av Pierre-Emils privata ärenden eller ärenden i orgs hon inte är medlem i; hon får ett delat ärende tilldelat `hermes-solveig`.
  - `server_refuses_to_link_a_case_that_is_not_the_callers`: 403 på serversidan.
  - `roundtrip_dispatch_blocked_review_reply_done`: dispatch → kort, blocked → gate på servern, review → ingen gate, svar → kortet `ready`, done → ärendet stängt.
  - kort utan ärende → privat ärende; manuell dispatch; vägran mot gemensam db och agenttoken; en serverdatabas har inga Hermes-tabeller men skannar fortfarande dokument.
- Mutanter (`scripts/e10c-mutants.sh`, återställer filerna själv; alla fem fälls): M1 klientens urvalsfilter borttaget → `selection_rule_owner_or_own_hermes`; M2 serverns ägarkontroll borttagen → `server_refuses_to_link_a_case_that_is_not_the_callers`; M3 båda borta → `two_laptops_get_only_their_persons_cards`; M4 review öppnar gate → `roundtrip_…`; M5 importerade kort delas → `a_card_without_a_case_becomes_a_private_case_of_its_person`.
- `scripts/e10c-prove-on-copy.sh` (färsk `.backup`-kopia av den skarpa databasen, som bara läses): 4369 rader = 3213 server + 1156 kanban, `foreign_key_check` tom i server, Pierre-Emils och Solveigs kanban, andra körningen byte-identisk, en brygga per person mot en loopback-server: 0 kort på Solveigs laptop för ärenden hon varken äger eller fått, 0 av Pierre-Emils privata ärenden.
- `tests/e10c_plugin.rs` + `tests/hermes_plugin/test_remote_mode.py`: pluginets fjärrläge och `deploy/install-hermes-plugin.sh` (torrkörning som standard, idempotent).

**Medvetet inte gjort (följdarbeten):**
1. En laptop fryser inte redan skapade kort för en org som sedan blivit inaktiv; bryggan hoppar bara över dispatch för inaktiva orgs.
2. `koherent watch` (E10b) slår inte ihop lokala kanban-kort i `bar-<actor>.json`; baren visar serverns ärenden.
3. Pluginet installeras inte av E10c; `deploy/install-hermes-plugin.sh` levereras och körs av Pierre-Emil i `CUTOVER.md` steg 8b.

# Technical Specification: E6 Native Omarchy Desktop App & Living Room Server Deploy

- **Frame Contract:** `~/Documents/Pierre-Emil/planning/contracts/2026-12-09-koherent-bots-ramkontrakt.md`
- **Etapp Case:** `~/Documents/Pierre-Emil/planning/cases/2026-12-09-koherent-bots-e6-native-omarchy-app-server-deploy.md`

---

## 1. Native Omarchy Qt6 Quick Desktop App (`desktop-app/`)

Built strictly from Omarchy's official C++/Qt6 Quick scaffold (`omarchy-make-app`):
- Binary & Launcher ID: `koherent-app` (`share/koherent-app.desktop`, `Name=Koherent`, opens via `Super + Space` in `<200ms`).
- **Event-Driven C++ Backend (`src/backend.{h,cpp}`):**
  - Watches `~/.local/share/koherent/bar-<actor>.json` and SQLite WAL changes via `QFileSystemWatcher` (zero idle polling timers, per Omarchy's `AGENTS.md`).
  - Loads full active cases list & selected case tasks asynchronously via `QProcess` (`koherent --json ...`, never blocking the GUI thread with `waitForFinished`, holding `QEventLoopLocker` for background mutations).
  - Exposes `Q_PROPERTY ... NOTIFY` bindings (`nowTitle`, `nowId`, `gateCount`, `openCount`, `freshDocs`, `staleDocs`, `cases`, `selectedCaseTitle`, `selectedCaseBody`, `selectedTasks`, `statusLine`) and `Q_INVOKABLE` actions (`focusSelectedNow()`, `toggleTask(id)`, `handSelectedToHermes()`, `closeSelectedCase()`, `createCase(title)`, `approveFirstGate()`, `runOodaScan()`).
- **Two-Pane Keyboard-First Window (`src/Main.qml`):**
  - Follows `patterns.md` two-pane `RowLayout` (`Layout.*` sizing only, `StackLayout` plain `Item` pages, `LayoutMirroring` for RTL languages, live `theme.colors` & `theme.radius`, Material theme light/dark switching).
  - Keyboard shortcuts (disabled while `New Case` dialog text field has focus):
    - `Up` / `Down` (or `J` / `K`): navigate active cases
    - `Space`: set selected case as active **NOW** focus (instantly updates the Omarchy Bar!)
    - `N`: quick capture dialog (`New Case`)
    - `H`: hand selected case to **Hermes**
    - `D`: mark selected case closed/done
    - `G`: approve top `blocked_on_human` gate
    - `O`: trigger OODA document freshness scan
    - `?`: keyboard shortcuts overlay
    - `Q`: quit
- **Translations:** `en.json`, `da.json`, `sv.json`, `fr.json`, `ar.json` (verified by catalog unit tests + `omarchy agent look app` in dark, light, Danish, Swedish, French, and RTL Arabic!).

---

## 2. Living Room Lenovo Server Deployment Bundle (`deploy/`)

- `Caddyfile` — TLS reverse proxy for `work.koherent.se` → `127.0.0.1:8787` with `flush_interval -1` for zero-buffering SSE & CalDAV support.
- `koherentd.service` — hardened `systemd` unit running `koherent serve`.
- `koherent-ooda.{service,timer}` — runs `koherent ooda scan` and `koherent storage sweep` (respecting 7-day grace window).
- `koherent-nas-backup.{service,timer}` — hourly `OnCalendar=hourly` online `SQLite VACUUM INTO` + `BLAKE3`/Restic incremental backup to the wired Zyxel NAS mount.
- `install-livingroom-server.sh` — idempotent installer with `--check` / `--dry-run` mode.

---

## 2b. Architecture Decision (2026-12-10): laptops stay primary

**Decision (Pierre-Emil):** `koherent.db` and the Hermes fleet stay on the primary ThinkPad P52 laptops. The living room Lenovo (~12-year-old gaming laptop, doubles as the TV) does **not** become the system host.

**Why:** the P52s are the most capable machines; every client (CLI, Omarchy bar via `bar-*.json`, `koherent-app` via `koherent --json`, Hermes via `HERMES_KANBAN_DB`) reads SQLite locally and has no remote mode, so a server-hosted DB would need a client rewrite for no gain on today's hardware.

**Consequences:**
- `deploy/` stays as a ready bundle; the server cutover is deferred, not cancelled. If the server is used later, it may only run read-mostly roles (webapp/CalDAV/backup) against a *copy*, never a second writable primary.
- `koherent gcal sync` runs only on the laptop (one host per Google account, otherwise `gcal_push_map` diverges and Google gets duplicates).
- NAS backup (`koherent storage backup`) can run from the laptop against the Zyxel share once it is mounted there.
- **Revisit trigger:** a dedicated always-on machine capable of local LLM inference. That is when hosting DB + Hermes centrally (with a REST client mode, `KOHERENT_URL`) becomes worth it.

> **Superseded 2026-12-11 by §2c.**

---

## 2c. Architecture Decision (2026-12-11): the living room Lenovo becomes the backend (option B)

**Decision (Pierre-Emil, 2026-12-11):** the living room Lenovo (IdeaPad Y510P, i7-4700MQ, 16 GB, Samsung 850 EVO, wired LAN `192.168.1.247`, `ssh vardagsrum`, user `pierre`) becomes the single writable primary for the **Koherent** tables and feeds both laptops (Pierre-Emil and Solveig) with cases, queue, calendar, notifications and later the library. **Hermes kanban stays on each laptop** in a local `kanban.db`; the bridge talks to the server over REST (option B).

**Why §2b no longer holds:**
- The "LLM-capable machine" trigger was a mistake: Hermes calls a cloud API, so the host only needs to keep SQLite and `koherentd`, which use 19 MB RSS (shadow test against a DB copy on the server, 2026-12-11).
- Two laptops with their own `koherent.db` cannot share projects: `visibility = shared` (351/367 cases) only means something if both read the same DB.
- Hardware verified in server mode (`tv off`: nouveau unloaded, both GT 755M in D3hot via `setpci`, turbo off, power-saver): 49–52 °C, 0.1–0.4 % CPU, 1.8 GB RAM, steady for 1.5 h.

**Why B (per-laptop kanban) and not one shared Hermes hub:** Hermes kanban has no per-person visibility. Pierre-Emil's client cards must not show up in Solveig's kanban. `koherent.db` already has `owner_id` + `private/shared` + orgs, so the separation belongs on the server and each laptop's Hermes only receives what its person may see.

**Consequences:**
- `koherent.db` on the P52 stays primary until E10b + E10c pass review. Cutover is a human-gated move day with `.backup` first and a written rollback (copy the DB back, re-enable the laptop timers).
- `koherent gcal sync` moves to the server at cutover (one host per Google account) and is disabled on the P52 at the same moment.
- Laptops become clients: CLI with `KOHERENT_URL` + token, `koherent watch` writes `bar-<actor>.json` / `calendar-<actor>.ics` locally from SSE, `koherent-app` works through the CLI.
- The Hermes tables (`tasks`, `task_events`, `task_comments`) leave the shared file: each laptop keeps its own `kanban.db` (`HERMES_KANBAN_DB`), and `hermes1.rs` syncs cases over REST.
- LAN-only to start: `koherentd` on `192.168.1.0/24` with bearer tokens (ufw), no public domain yet. TLS/Caddy for `work.koherent.se` comes later.
- Known weakness: the root disk is LUKS. After a power cut the server waits for the passphrase at the console until remote unlock (dropbear in initramfs) is set up. That is done with Pierre-Emil at home, never remotely.
- Do not touch on the server: `/usr/local/bin/tv`, `tv-keyboard-watch.service`, `hermes-gateway.service`, `~/.local/bin/halsologg` (health log, `~/.local/state/halsologg/halsologg.csv`).
- Follow-up E11: thin the Obsidian vault (≈5,900 md files) by moving state and logs (books, briefings, journaling, planning) into DB entries on the server. Syncthing stays for what remains of the vault.
- Etapper: E10a (server primary), E10b (client mode), E10c (Hermes bridge over REST), E11 (vault to DB). Cases in `~/Documents/Pierre-Emil/planning/cases/2026-12-11-koherent-bots-e10*.md` / `-e11-*.md`.

---

## 3. Acceptance Gate ("Klart när")

- `/usr/lib/qt6/bin/qmllint --unqualified disable desktop-app/src/*.qml` reports zero real errors.
- `desktop-app/bin/test` passes 100% of C++/Qt Quick offscreen unit, catalog, theme, translator, and real window `QTest` suites.
- `omarchy agent look app` renders cleanly on user theme, light theme (`catppuccin-latte`), Danish (`da`), and RTL Arabic (`ar`).
- Installed locally via `cmake --install build --prefix ~/.local` so **Koherent** appears in `Super + Space`.

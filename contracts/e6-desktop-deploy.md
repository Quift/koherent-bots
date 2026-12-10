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

## 3. Acceptance Gate ("Klart när")

- `/usr/lib/qt6/bin/qmllint --unqualified disable desktop-app/src/*.qml` reports zero real errors.
- `desktop-app/bin/test` passes 100% of C++/Qt Quick offscreen unit, catalog, theme, translator, and real window `QTest` suites.
- `omarchy agent look app` renders cleanly on user theme, light theme (`catppuccin-latte`), Danish (`da`), and RTL Arabic (`ar`).
- Installed locally via `cmake --install build --prefix ~/.local` so **Koherent** appears in `Super + Space`.

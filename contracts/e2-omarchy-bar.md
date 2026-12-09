# Technical Specification: E2 Omarchy Bar Widget & Notifications

- **Frame Contract:** `~/Documents/Pierre-Emil/planning/contracts/2026-12-09-koherent-bots-ramkontrakt.md`
- **Etapp Case:** `~/Documents/Pierre-Emil/planning/cases/2026-12-09-koherent-bots-e2-omarchy-bar-widget.md`
- **Plugin Source:** `~/src/koherent/omarchy-plugin/pierre-emil.koherent/`
- **Installed Location:** `~/.config/omarchy/plugins/pierre-emil.koherent/`

---

## 1. Event-Driven Zero-Polling Design

Per Omarchy's shell guidelines, idle bar widgets run **no timers and no polling processes**:
1. Whenever `koherent` mutates state (via CLI, HTTP API, OODA scan, or remote SSE sync), `Database` writes per-user state snapshots to `~/.local/share/koherent/bar-<actor>.json` (`bar-pierre-emil.json`, `bar-solveig.json`).
2. `BarWidget.qml` uses `Quickshell.Io.FileView { watchChanges: true }` on `~/.local/share/koherent/bar-<actor>.json` (auto-detecting `KOHERENT_ACTOR` or `USER`, so Pierre-Emil and Solveig share the exact same plugin).
3. On file change, `KoherentModel.js` bounds and sanitizes all fields, updates QML properties, and if a newly opened `blocked_on_human` gate ID appears, dispatches a desktop alert via `Quickshell.execDetached(["omarchy-notification-send", title, body])` (argv array — zero shell interpolation).

---

## 2. UI Safety & Localization

- Every `Text` item explicitly sets `textFormat: Text.PlainText`.
- Dynamic strings passed to `WidgetButton.tooltipText` pass through `KoherentModel.neutralizeMarkup()` to strip `<`, `>`, `&`, and control characters, and cap string lengths.
- Task/Case IDs passed to `Quickshell.execDetached` are validated against `/^[A-Za-z0-9_.:-]+$/`.
- Translations shipped in `i18n/en.json`, `i18n/sv.json`, and `i18n/fr.json` via `Commons.Translations`.

---

## 3. Acceptance Gate ("Klart när")

- `cargo test` passes including bar snapshot generation & markup-safety checks.
- `omarchy plugin validate` exits 0 with zero errors.
- `omarchy agent look plugin` renders clean bar strips (no clipping, zero QML warnings) in default state, active NOW state, and urgent human-gate state across dark and light themes.

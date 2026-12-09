# Technical Specification: E7 Tasks KeyboardPanel, Intemporel Calendar, Hermes 1.0 Two-Way Sync & Agent Notification Bus

- **Frame Contract:** `~/Documents/Pierre-Emil/planning/contracts/2026-12-09-koherent-bots-ramkontrakt.md`
- **Etapp Case:** `~/Documents/Pierre-Emil/planning/cases/2026-12-09-koherent-bots-e7-tasks-panel-hermes1-calendar-notify.md`

---

## 1. Multi-Device Agent Notification Bus (`koherent_notify` / `src/notify.rs`)

### 1.1 SQLite Table `notifications`
- `id TEXT PRIMARY KEY` (`ntf_<hex>`)
- `sender_id TEXT NOT NULL REFERENCES actors(id)` (`hermes`, `claude-code`, `system`, ...)
- `recipient_id TEXT NOT NULL` (`pierre-emil`, `solveig`, `both`)
- `urgency TEXT NOT NULL DEFAULT 'normal' CHECK(urgency IN ('low','normal','critical'))`
- `title TEXT NOT NULL`
- `body TEXT NOT NULL DEFAULT ''`
- `glyph TEXT` (optional Nerd Font icon for `omarchy-notification-send -g`)
- `sticky INTEGER NOT NULL DEFAULT 0` (`omarchy-notification-send --sticky`)
- `case_id TEXT REFERENCES cases(id) ON DELETE SET NULL`
- `action_kind TEXT` (`approve_gate`, `focus_case`, `open_panel`)
- `replace_key TEXT` (deduplicates/replaces live workflow progress notifications)
- `read_at TEXT`
- `delivered_desktop_at TEXT`
- `created_at TEXT NOT NULL`

### 1.2 Multi-Screen Delivery
1. **Omarchy Laptops (`pierre-emil` & `solveig`):**
   - Embedded in `SummaryPayload` (`unread_notifications` + `unread_notifications_count`) and written to `bar-<actor>.json` + broadcast over `/api/v1/events/stream`.
   - Each user's Omarchy **`Tasks`** bar plugin watches their own `bar-<actor>.json`, invokes local `omarchy-notification-send` (with `-u <urgency>`, `-g <glyph>`, `--sticky` if `sticky`, and clickable `--action` buttons like `Approve` / `Open Tasks`!) for newly arrived notifications, and marks them desktop-delivered / readable inside the `Tasks` panel's **Alerts** tab.
2. **GrapheneOS Pixel 11s (`KOHERENT_NTFY_URL`):**
   - When `KOHERENT_NTFY_URL` (e.g. local `ntfy` / UnifiedPush topic URL) is set and `urgency` is `normal` or `critical`, `koherent` dispatches an async non-blocking HTTP POST with `Title` and `Priority` headers.
3. **Agent Surfaces:**
   - CLI: `koherent notify --to <pierre-emil|solveig|both> --urgency <low|normal|critical> [--sticky] [--glyph 󰚩] [--case <id>] [--action approve_gate|focus_case|open_panel] <title> [body]`
   - MCP (`koherent mcp`): `koherent_notify` tool
   - Hermes 1.0 Plugin (`~/.hermes/plugins/koherent/`): `koherent_notify` registered tool
   - HTTP REST: `POST /api/v1/notify`, `GET /api/v1/notifications`, `POST /api/v1/notifications/{id}/dismiss`

---

## 2. Hermes 1.0 ("Olympus") Two-Way Sync (`src/hermes1.rs` + `~/.hermes/plugins/koherent/`)

### 2.1 Schema Bridge (`cases.hermes_task_id` & `~/.hermes/kanban.db`)
- `cases` gains `hermes_task_id TEXT` (migrated idempotently via `ALTER TABLE` check).
- **Koherent → Hermes 1.0 (`dispatch_to_hermes1` / `sync_with_hermes1`):**
  - Any case assigned to `hermes` (or explicitly handed to Hermes) upserts into Hermes 1.0's `~/.hermes/kanban.db` `tasks` table with `idempotency_key = 'koherent:' || case.id`, `assignee = 'default'` (or configured Hermes 1.0 profile), `workspace_kind = 'dir'` + `workspace_path = project.products_dir` (or `'scratch'`), `goal_mode = 1`, `skills = '["koherent"]'`, and `status = 'ready'` (or `'todo'`) so Hermes 1.0's running `hermes gateway` dispatcher + `kanban-empowered` supervisor spawns the worker!
  - Resolving a human gate in Koherent (`resolve_human_gate`) appends the human's answer to Hermes 1.0 `task_comments`, sets `kanban.db` `tasks.status = 'ready'`, clears `block_kind`, and logs a `task_events` `'unblocked'` row so Hermes 1.0 immediately resumes!
- **Hermes 1.0 → Koherent (`sync_with_hermes1`):**
  - Reads `~/.hermes/kanban.db` `tasks` + latest `task_runs` / `task_comments`:
    - New cards created directly in Hermes Desktop / Telegram (without `koherent:` idempotency key) are imported into `koherent.db` (`assignee_id = 'hermes'`) so they appear in `Tasks` and `work.koherent.se`!
    - `status = 'in_progress' | 'running'` → `koherent` `agent_state = 'running'`.
    - `status = 'blocked' | 'review'` → `koherent` `status = 'blocked'`, `agent_state = 'blocked_on_human'`, extracting the latest `kanban-empowered` structured ask / comment into `gate_prompt` AND emitting a `--sticky` `critical`/`normal` `koherent_notify` alert with an **`[Approve]`** button on the Omarchy desktop!
    - `status = 'done' | 'completed'` → closes the `koherent` case with the worker's `result` / `summary` and emits a completion notification!

### 2.2 Hermes 1.0 Manifest v2 Plugin (`~/.hermes/plugins/koherent/`)
- `plugin.yaml` (`manifest_version: 2`, `name: koherent`, `provides_hooks: [on_kanban_dispatch_tick, on_kanban_worker_exited]`).
- `__init__.py` (`register(ctx)`):
  - Registers `koherent_notify` tool (`ctx.register_tool`) so every Hermes 1.0 chat/cron/kanban session can push rich notifications to Pierre-Emil & Solveig!
  - Registers `on_kanban_dispatch_tick` and `on_kanban_worker_exited` hooks that invoke `~/.local/bin/koherent hermes-sync` automatically whenever Hermes 1.0 dispatches or finishes/blocks a card!

---

## 3. Bar Calendar Option A (`intemporel`) + Local Auto-Updated `.ics`

- Every `Database::write_bar_snapshots()` also writes `~/.local/share/koherent/calendar-pierre-emil.ics` and `calendar-solveig.ics` (emitting RFC 5545 `VEVENT`s for planned work blocks, `[DUE]` deadline days so due dates get calendar dots in `intemporel`, and `[DONE]` completed history!).
- Installs `pomartel/intemporel` in `~/.config/omarchy/plugins/intemporel/`, configures `~/.config/intemporel/calendars.jsonc` with `file:///home/pierre-emil/.local/share/koherent/calendar-pierre-emil.ics` (color `#7aa2f7`, ready for Pierre-Emil to paste his Google Calendar secret `.ics` URL right beside it!), and places `intemporel` as the center clock in `~/.config/omarchy/shell.json`.

---

## 4. Upgraded `"Tasks"` `KeyboardPanel` (`pierre-emil.koherent`)

Replaces the passive `PopupCard` with Omarchy's full `Panel` + `KeyboardPanel` + `PanelKeyCatcher`:
- **Bar Chip:** `󰄬  Tasks` (or `󰀨  Tasks  !1` in urgent coral when a Hermes 1.0 gate or unread critical alert needs you; shows active pinned focus in tooltip or optional compact badge).
- **Full Keyboard & Mouse Panel (`Panel.qml`):**
  - **Quick-Add Bar (`n` or click input):** Type a task/case title → `Enter` creates for Today, `Ctrl+Enter` dispatches directly as a `--goal` worker into **Hermes 1.0**!
  - **4 Fast Views (`1` Today · `2` Cases · `3` Hermes 1.0 · `4` Alerts):**
    - `1 Today`: Pinned Focus case + clickable `[ ]` / `[x]` subtasks + Today's scheduled blocks/deadlines.
    - `2 Cases`: Live search/filter across all open cases; `Up`/`Down` navigate, `F` / `Space` sets active Focus, `H` dispatches to Hermes 1.0, `D` completes.
    - `3 Hermes 1.0`: Live cards from Hermes 1.0 `kanban.db` (`running`, `review`, `blocked`), with an inline reply input to answer & unblock `kanban-empowered` human waits right from the bar!
    - `4 Alerts`: Notification history from `koherent_notify` with one-click action & `[Clear]`.

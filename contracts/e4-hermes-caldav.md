# Technical Specification: E4 Hermes Agent Bridge, MCP Server & CalDAV

- **Frame Contract:** `~/Documents/Pierre-Emil/planning/contracts/2026-12-09-koherent-bots-ramkontrakt.md`
- **Etapp Case:** `~/Documents/Pierre-Emil/planning/cases/2026-12-09-koherent-bots-e4-hermes-bridge-caldav.md`

---

## 1. Model Context Protocol Server (`koherent mcp`)

`koherent mcp` runs a standard JSON-RPC 2.0 MCP server over `stdin` / `stdout` (compatible with Claude Code, Gemini CLI, and Hermes Agent MCP discovery):
- Supports `initialize`, `notifications/initialized`, `tools/list`, and `tools/call`.
- Exposed MCP Tools:
  1. `koherent_summary` — active NOW focus, human gates, agent queue, and OODA doc counts.
  2. `koherent_next_agent_job` — atomically finds the highest-priority `queued` case (or open OODA task) assigned to the calling agent (`hermes` by default) and acquires a session lock (`claim_case`), returning full context + linked `products/` document paths.
  3. `koherent_open_gate` — transitions a locked case to `blocked_on_human` with a crisp human decision prompt (lighting up the Omarchy Bar & `work.koherent.se`).
  4. `koherent_complete_job` — optionally verifies updated `products/` documents (`BLAKE3`) and closes the case/task with an audit outcome.
  5. `koherent_ooda_scan` — runs the OODA document freshness inspector and returns newly generated tasks.

---

## 2. Hermes CLI Dispatcher & Skill (`koherent next` + `SKILL.md`)

- CLI subcommand `koherent next [--session <id>] [--json]` atomically claims the next queued case or OODA task for `--actor hermes` (exiting cleanly with `{"job": null}` when the queue is empty so Hermes cron ticks cost zero LLM tokens when idle!).
- Ships `hermes-skill/SKILL.md` (and installs into `~/Documents/Pierre-Emil/sync/hermes/skills/koherent/SKILL.md`) instructing Hermes how to claim jobs, verify OODA document `BLAKE3` hashes, and open human gates without touching live cron config until Pierre-Emil enables the cron schedule.

---

## 3. CalDAV & iCalendar Feed (RFC 5545 + WebDAV/CalDAV Discovery)

Exposes standard RFC 5545 iCalendar & CalDAV read endpoints on `koherentd` so Thunderbird, GNOME/KDE Calendar, and **DAVx⁵ on GrapheneOS Pixel 11** sync time-blocks, hard deadlines, and completed work logs with zero Google dependency:
- `GET /.well-known/caldav` → `301` redirect to `/caldav/`
- `PROPFIND /caldav/` & `PROPFIND /caldav/{actor}/` → WebDAV `207 Multi-Status` XML discovery response
- `GET /caldav/calendar.ics` & `GET /caldav/{actor}/calendar.ics` (authenticated via Bearer token, Basic auth `actor:<token>`, `?token=`, or web session cookie):
  - Emits `VCALENDAR` (`VERSION:2.0`, `PRODID:-//Koherent Life OS//EN`) containing:
    - `VEVENT` for every visible case/task with `planned_start` (and `planned_end` or `estimated_minutes`, defaulting to 60m), plus completed `VEVENT` history entries (`[DONE] ...`) when `completed_at` is recorded!
    - `VTODO` for every open case/task (with `DUE` when `due_at` is set, `PRIORITY` mapped to RFC 5545 `1..9`, and `STATUS:NEEDS-ACTION` / `IN-PROCESS` / `COMPLETED`).

---

## 4. Acceptance Gate ("Klart när")

- `cargo test` verifies:
  - MCP JSON-RPC `initialize` → `tools/list` → `tools/call` (`koherent_next_agent_job` → `koherent_open_gate` / `koherent_complete_job`).
  - `koherent next` atomic queue Pop/Lock behavior (returns highest priority job once, returns `None` when queue empty).
  - RFC 5545 `.ics` generation (`BEGIN:VCALENDAR`, `BEGIN:VEVENT`, `BEGIN:VTODO`, proper line escaping, Basic Auth `pierre-emil:<token>` for `DAVx⁵` on GrapheneOS, and user privacy scoping).

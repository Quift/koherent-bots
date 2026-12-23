# Koherent Bots (`work.koherent.se`)

Local-first human & agentic Life OS engine built in Rust + QML/Qt6 Quick for **Omarchy** desktops (Pierre-Emil & Solveig), **Living Room Lenovo Server + Zyxel NAS**, and **GrapheneOS Pixel 11** phones.

---

## Architecture (Etapps E1–E8)

| Component | Path | Role |
|---|---|---|
| **Unified Engine (`koherent.db` = `HERMES_KANBAN_DB`)** | `src/` (`koherent`) | Single physical SQLite WAL database shared directly by Rust `koherent` (`orgs`, `pillars`, `goals`, `contracts`, `projects`, `cases`, `case_checklists`, `documents` `BLAKE3` OODA, `notifications`) and Hermes 1.0 Python (`tasks`, `task_links`, `task_runs`, `task_comments`, `task_events`, `task_attachments`, `kanban_notify_subs`) with additive `case_id` & `ooda_doc_id` columns, 120s `busy_timeout`, multi-tenant `orgs` NDA fencing, Zitadel OIDC + PKCE `S256`, MCP, CalDAV, and 3-tier NAS storage |
| **Omarchy `"Tasks"` KeyboardPanel** | `omarchy-plugin/pierre-emil.koherent/` | Event-driven Quickshell `KeyboardPanel` (`FileView` zero-polling) with inline Quick-Add (`Enter` save, `Ctrl+Enter` dispatch to Hermes 1.0), 4 views (`Today`, `Cases`, `Hermes 1`, `Alerts`), inline reply to Hermes human waits, and `omarchy-notification-send` (`--sticky` & `--action` buttons) |
| **Omarchy Bar Calendar (`Intemporel`)** | `~/.config/omarchy/plugins/intemporel/` + `~/.config/intemporel/calendars.jsonc` | Drop-in center clock & ICS calendar displaying Koherent scheduled blocks, `[DUE]` deadlines, `[DONE]` completions and synced Google Calendar meetings — all from one feed (`calendar-<actor>.ics`) |
| **Google Calendar Two-Way Sync** | `src/gcal.rs` + `deploy/koherent-gcal-sync.{service,timer}` | Every 5 min (systemd user timer): pulls primary-calendar meetings (−14d…+90d, paginated) into `calendar_events` → ICS feed, `koherent summary` (`upcoming_meetings`) and concierge's morning brief; pushes scheduled/due cases into a dedicated `Koherent` Google sub-calendar tracked by `gcal_push_map` (BLAKE3 content hash → no duplicates, never touches meetings). Reuses google-koherent's OAuth file (`~/.google_workspace_mcp/credentials/<account>.json`, rewritten 0600) |
| **Hermes 1.0 Native Plugin (Manifest v2)** | `hermes-plugin/` (`~/.hermes/plugins/koherent/`) | Native Hermes 1.0 ("Olympus") plugin providing `koherent_notify` and `koherent_sync` tools plus `on_kanban_dispatch_tick` and `on_kanban_worker_exited` hooks |
| **Native Omarchy Desktop App** | `desktop-app/` (`koherent-app`) | Keyboard-first C++/Qt6 Quick window (`Super + Space`), live Omarchy `colors.toml` theme & Hyprland corner rounding, `en`/`da`/`sv`/`fr` translations |
| **`work.koherent.se` Webapp & PWA** | `src/webapp.rs` | Responsive desktop/TV/mobile Webapp & installable GrapheneOS Pixel 11 PWA with Zitadel OIDC (Passkeys) + SSE real-time updates |
| **Living Room Server Deploy Bundle** | `deploy/` | `systemd` services & timers (`koherentd`, 30m OODA + 7d cold media sweep, hourly Zyxel NAS backup) + `Caddyfile` for `work.koherent.se` |

---

## Omarchy `"Tasks"` Bar Panel Shortcuts

Click **`✓ Tasks`** on the bar (or run `omarchy-shell pierre-emil.koherent toggle`):

- `1` / `2` / `3` / `4` (or `h` / `l`): Switch between **Today**, **Cases**, **Hermes 1**, and **Alerts**
- `n`: Focus Quick-Add (`Enter` = create task, `Ctrl+Enter` = create & dispatch directly to Hermes 1.0)
- `/`: Jump to **Cases** filter
- `j` / `k` (or `Up` / `Down`): Move cursor
- `f` / `Enter`: Pin selected case as active **Now** Focus (or toggle checklist item in **Today**)
- `a`: Dispatch selected case to **Hermes 1.0** (`~/.hermes/kanban.db`)
- `r`: Reply inline to unblock a `blocked` / `review` Hermes 1.0 card (or trigger sync)
- `d` / `x`: Mark selected case Done (or dismiss alert)
- `o` / Middle-click bar pill: Launch full `koherent-app` desktop window
- Right-click bar pill: Trigger immediate Hermes 1.0 two-way sync + OODA scan

---

## CLI Quick Reference

```bash
# Non-destructively import Obsidian Life OS Vault into SQLite (also updates bar-*.json & calendar-*.ics)
koherent import-vault ~/Documents/Pierre-Emil
koherent import-vault --legacy-overwrite ~/Documents/Pierre-Emil   # force the pre-E11 behaviour once planning texts are db-sourced

# E11: vault documents as records (books/briefings/journal/planning texts), see contracts/e11-vault-to-db.md
koherent import-records [vault] [--only books,briefings,journal,planning] [--dry-run]
koherent search "cocktailpartyeffekten" [--kind book] [--limit N] [--raw]
koherent book list
koherent book show <bok> [<kapitel>] [--version N]                  # kapitel: stem, nummer eller fullt id
koherent record list briefing|journal [--owner p] [--limit N]
koherent record show <kind> <id> [--version N]                      # version 0 = divergent valvögonblicksbild
koherent record history <kind> <id>
koherent purge-records [vault] [--out utrensning.md]                # utrensningsförslag; rör aldrig valvet

# View active Now focus, human gates, active agent runs, alerts & OODA doc freshness
koherent summary
koherent --actor solveig summary

# Set active Now task (instantly updates Omarchy Tasks Bar & Native App)
koherent now <case_id>

# E9a priority queue: rank, dependencies, three derived states (redo / schemalagt / beroende), see contracts/e9-prio-queue.md
koherent queue [--lane arbete|liv] [--state redo|schemalagt|beroende|alla] [--limit N]
koherent rank project <id> <position>   # humans only; renumbers 1..n among ranked open projects of the lane
koherent rank case <id> <position>      # renumbers 1..n inside the project (or the lane, without project)
koherent depend <case> --on <case>      # cycle-checked
koherent depend <case> --on-person <slug>
koherent undepend <case> [--on <case> | --person]
koherent schedule <case> --not-before 2027-01-15    # not_before is the only date that hides a case; due_at is just a deadline flag
koherent unschedule <case>
koherent next [--lane arbete|liv]       # claims the top ready case in queue order

# E9b puls v2: zero-token sensor (cron `script`), see contracts/e9-prio-queue.md section 9
python3 scripts/koherent_puls.py --brief morgon|kvall      # brief material (read-only)
python3 -m unittest discover -s tests/puls                  # sensor tests (stdlib)

# Two-way Hermes 1.0 ("Olympus") unified kanban.db & archivist hook
koherent hermes sync
koherent hermes dispatch <case_id> --profile builder
koherent hermes reply <case_or_hermes_id> --message "Use the 2015 edition"
koherent hermes on-exit

# Two-way Google Calendar sync (runs every 5 min via koherent-gcal-sync.timer)
koherent gcal sync --dry-run      # preview counts, writes nothing
koherent gcal sync                # pull meetings -> koherent.db/ICS, push cases -> "Koherent" sub-calendar
koherent gcal sync --no-push      # pull only
koherent gcal list --days 7       # upcoming synced meetings
install -Dm644 deploy/koherent-gcal-sync.{service,timer} -t ~/.config/systemd/user/ \
  && systemctl --user daemon-reload && systemctl --user enable --now koherent-gcal-sync.timer

# Multi-tenant organizations (`personal/` + `professional/`) & Strategic Cadence onboarding
koherent org list
koherent org init-client <client-slug>
koherent org set-status <client-slug> inactive --offload

# One-time Vault cutover (pre-flight tar.gz + BLAKE3 backup -> personal/ & professional/ -> retire planning/)
koherent migrate-vault ~/Documents/Pierre-Emil             # safe dry-run preview
koherent migrate-vault ~/Documents/Pierre-Emil --cutover   # live cutover

# Bootstrap all 8 Hermes 1.0 persona profiles + review_chain guards
~/.hermes/hermes-agent/venv/bin/python scripts/bootstrap-hermes-fleet.py

# Multi-device agent/CLI notification tool (Omarchy desktop --sticky/--action + GrapheneOS ntfy)
koherent --actor hermes notify "Module 4 Ready" "All 14 citations verified." \
  --to pierre-emil --urgency critical --sticky --case <case_id> --action approve_gate --replace-key mod4
koherent notifications list
koherent notifications dismiss all

# Register project deliverable/spec & run BLAKE3 OODA freshness inspection
koherent doc register --project <proj_id> --title "Spec" --kind spec --path /path/to/spec.md
koherent doc depend <downstream_doc_id> --on <upstream_doc_id>
koherent doc verify <doc_id>          # local mode hashes the file; client mode does it on the laptop
koherent ooda scan

# Issue Bearer token for DAVx5 (GrapheneOS CalDAV), PWA, or Hermes
koherent token create --for-actor pierre-emil --label "pixel11-davx5"

# Hot/Cold Media Tiering (BLAKE3 verify-before-evict, .md/<10MB kept local) & NAS Backups
koherent storage offload <project_id> --dry-run
koherent storage offload <project_id>
koherent storage hydrate <project_id>
koherent storage sweep --grace-days 7
koherent storage backup --watch ~/Documents/Pierre-Emil/products

# Run HTTP/Webapp/CalDAV/SSE daemon or stdio MCP server
koherent serve --bind 127.0.0.1:8787
koherent --actor hermes mcp

# Client mode (E10b): point the laptop CLI at the server. With KOHERENT_URL set, the everyday
# commands (summary, queue, next, now, cases, show, add, close, gate/resolve-gate, task toggle,
# rank, depend, schedule, notify, notifications, gcal list, doc verify, …) go over REST instead of local
# SQLite; unsupported commands fail with exit 2 and never write locally. Without KOHERENT_URL
# nothing changes (local SQLite). Token: KOHERENT_TOKEN, KOHERENT_TOKEN_FILE, or ~/.config/koherent/token (0600).
export KOHERENT_URL=http://192.168.1.247:8787 KOHERENT_TOKEN=koh_…
koherent --json summary

# koherent watch (E10b): follow the server's event stream and keep bar-<actor>.json +
# calendar-<actor>.ics current (same format as local write_bar_snapshots). Unit: deploy/koherent-watch.service.
koherent watch            # runs until stopped, reconnects with backoff
koherent watch --once     # refresh the snapshots once and exit
```

### `koherent doc verify` — local and client mode

`doc verify <doc_id>` marks a document `fresh`: it stores BLAKE3, size and mtime, snapshots the
upstream hashes and closes the open OODA task. In client mode (`KOHERENT_URL`) the **laptop**
reads `documents.file_path` and POSTs `{"blake3_hash","size_bytes","last_modified_at"}` to
`/api/v1/documents/{id}/verify`; the daemon stores those values without touching its own
filesystem. The hash therefore comes from an authenticated actor on the LAN (Bearer token) that
can read the file. The server trusts the posted hash from that token and does **not** re-check
document visibility on this route: any authenticated token that knows a document id can mark that
document fresh. The CLI itself only offers documents your token can list, but the endpoint does
not enforce it.
A bodyless POST keeps the old behaviour (the daemon hashes `file_path` itself), so older clients
keep working. For a daemon that cannot read the laptop vault (`koherentd` runs with
`ProtectHome=tmpfs`), set `KOHERENT_VAULT_DIR` and `KOHERENT_VAULT_MIRROR` (see
`deploy/koherent.env.example`): bodyless verify then hashes the nightly NAS copy — `personal/`
and `professional/` at the mirror root, every other top-level folder under
`_archive/vault-mirror/` — and answers `409 file is not in the NAS mirror yet` for a file the
03:30 rsync has not copied yet. In that fallback the stored `last_modified_at` is the mirror
copy's mtime (the rsync time), not the original file's: the fallback proves the bytes the server
can see, not when the laptop last touched them.

---

## GrapheneOS Pixel 11 Integration

1. **Webapp PWA:** Open `https://work.koherent.se` in Vanadium → sign in with Zitadel Passkey (or personal token) → **Add to Home screen**.
2. **CalDAV Calendar & Tasks (`DAVx⁵`):**
   - Base URL: `https://work.koherent.se/.well-known/caldav`
   - Username: `pierre-emil` (or `solveig`)
   - Password: `<token from 'koherent token create'>`
3. **Push Notifications (`ntfy` / UnifiedPush):** Set `KOHERENT_NTFY_URL=https://ntfy.koherent.se/koherent` so every `normal`/`critical` `koherent_notify` alert pushes instantaneously to GrapheneOS.

---

## Technical Specifications (`contracts/`)

- `contracts/e1-core-db-cli-ooda.md`
- `contracts/e2-omarchy-bar.md`
- `contracts/e3-webapp-zitadel.md`
- `contracts/e4-hermes-caldav.md`
- `contracts/e5-storage-tiering.md`
- `contracts/e6-desktop-deploy.md`
- `contracts/e7-ux-hermes1-calendar-notify.md`
- `contracts/e8-unified-hermes1-architecture.md`

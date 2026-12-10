# Etapp E8 — Unified SQLite WAL (`koherent.db` = `HERMES_KANBAN_DB`), Multi-Tenant `orgs` & 8-Persona Fleet

**Upstream Blueprint:** `/home/pierre-emil/Documents/Pierre-Emil/products/koherent/koherent-bots/hermes-v1-unified-architecture.md`

---

## 1. Single Physical SQLite WAL Database (`koherent.db` = `HERMES_KANBAN_DB`)

1. **Checklist Table Rename (`tasks` → `case_checklists`):**
   - `Database::init_schema` inspects `PRAGMA table_info(tasks)` before running DDL:
     - If an existing `tasks` table carries `koherent`'s E1 checklist columns (`done` and `sort_order`) and lacks Hermes's `workspace_kind`, `Database::init_schema` creates `case_checklists`, copies all checklist rows over losslessly, and `DROP TABLE tasks` inside an immediate migration step.
   - All `koherent` checklist APIs (`add_task`, `toggle_task`, `list_tasks_for_case`, Vault markdown `- [ ]` checkbox import) read and write `case_checklists`.
2. **Hermes 1.0 Native Kanban Schema Inside `koherent.db`:**
   - `Database::init_schema` sets `PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 120000; PRAGMA foreign_keys = ON; PRAGMA wal_autocheckpoint = 100; PRAGMA journal_size_limit = 8388608;` matching `hermes_cli/kanban_db_connect.py`.
   - Creates Hermes 1.0's exact `tasks`, `task_links`, `task_comments`, `task_events`, `task_runs`, `task_attachments`, `kanban_notify_subs`, and all 14 canonical indexes, plus two nullable linking columns on `tasks`:
     - `case_id TEXT REFERENCES cases(id) ON DELETE SET NULL`
     - `ooda_doc_id TEXT REFERENCES documents(id) ON DELETE SET NULL`
3. **Zero-Daemon Direct Coexistence:**
   - `dispatch_case_to_hermes1`, `reply_and_unblock_hermes1`, `sync_with_hermes1`, `read_hermes1_cards_snapshot`, and `archivist_on_worker_exit` operate directly on `self.conn` when `hermes_db_path` resolves to `koherent.db` (defaulting `default_hermes_kanban_db()` to `default_koherent_db()`).

---

## 2. Multi-Tenant Organizations (`orgs` Table & `org.yaml`)

1. **`orgs` SQLite Table:**
   ```sql
   CREATE TABLE IF NOT EXISTS orgs (
       id            TEXT PRIMARY KEY,
       bucket        TEXT NOT NULL CHECK (bucket IN ('personal', 'professional')),
       kind          TEXT NOT NULL CHECK (kind IN ('individual', 'household', 'internal', 'client')),
       status        TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'inactive')),
       members_json  TEXT NOT NULL DEFAULT '["pierre-emil"]',
       parent_org_id TEXT REFERENCES orgs(id) ON DELETE SET NULL,
       root_dir      TEXT,
       updated_at    TEXT NOT NULL
   );
   ```
   - Seeded default orgs:
     - `pierre-emil` (`personal`, `individual`, `active`, `["pierre-emil"]`)
     - `solveig` (`personal`, `individual`, `active`, `["solveig"]`)
     - `famille` (`personal`, `household`, `active`, `["pierre-emil", "solveig"]`)
     - `merlinstruction` (`professional`, `internal`, `active`, `["pierre-emil", "solveig"]`)
     - `koherent` (`professional`, `internal`, `active`, `["pierre-emil"]`)
   - Additive `org_id TEXT REFERENCES orgs(id) ON DELETE SET NULL` on `pillars`, `goals`, `contracts`, `projects`, `cases`, and `documents`.
2. **Automated `status: active | inactive` & Member Fencing:**
   - **Member Fencing:** `Database::can_view_in_org` enforces that for any item belonging to `org_id`, human viewer `V` must be listed in `orgs.members_json` (in addition to `visibility = 'private'` owner isolation).
   - **OODA & Kanban Freeze on `inactive`:**
     - `koherent ooda scan` skips documents whose project or `org_id` belongs to an `inactive` org.
     - `koherent org set-status <slug> inactive` updates `orgs.status = 'inactive'` (and writes `status: inactive` back to `org.yaml` if `root_dir` exists), parks open `ready`/`triage` Hermes `tasks` with `tenant = <slug>` into `scheduled` hold, and supports `--offload` (or 7d grace E5 `storage sweep` auto-offload of inactive org projects to Zyxel NAS).
   - **Client Onboarding (`koherent org init-client <slug>`):**
     - Creates `<vault>/professional/<slug>/org.yaml` (`bucket: professional`, `kind: client`, `status: active`, `members: [pierre-emil]`, `parent_org: koherent`), `planning/{pillars,goals,contracts,projects,cases}/`, `products/`, stamps out blank `F1–F9` pillar files, upserts the org in `koherent.db`, and inserts Card #1 into `tasks` (`status = 'ready'`, `tenant = <slug>`, `assignee = 'scout'`, body containing `Reviews: critic` and the F1–F9 diagnostic brief for `strategist`).

---

## 3. The 8-Persona Hermes 1.0 Roster & `done` → `archivist` Hook

1. **8 Profiles under `~/.hermes/profiles/<persona>/`:**
   - **Above the Pipe:** `strategist` (Opus), `projektledare` (Opus/Sonnet), `concierge` (Sonnet), `critic` (Opus).
   - **Inside the Pipe:** `scout` (Haiku / local Qwen fallback), `builder` (Sonnet / Opus), `writer` (Sonnet / Opus), `archivist` (Haiku).
   - `kanban-empowered` configured with `guards.review_chain: true`, `guards.gate: true`, `waits.default_owner: pierre-emil`.
2. **`on_kanban_worker_exited` (`archivist` Deterministic Finalizer):**
   - When a Hermes worker exits in `koherent.db`, the `koherent` Hermes 1.0 plugin invokes `koherent --actor hermes hermes on-exit`:
     - Reconciles `blocked` human asks → `cases.agent_state = 'blocked_on_human'` + sticky Omarchy `Tasks` notification.
     - For `done` cards: runs `BLAKE3` verification on any linked `ooda_doc_id` or project deliverables that exist on disk, closes parent `case_id` when all linked `tasks` rows for that case are `done`, records an `archivist.finalized` audit event, and writes fresh `bar-*.json` & `calendar-*.ics` snapshots.

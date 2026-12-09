# Technical Specification: E1 Core Daemon, SQLite, CLI & OODA Manifest

- **Frame Contract:** `~/Documents/Pierre-Emil/planning/contracts/2026-12-09-koherent-bots-ramkontrakt.md`
- **Etapp Case:** `~/Documents/Pierre-Emil/planning/cases/2026-12-09-koherent-bots-e1-core-db-cli-ooda.md`
- **Repository:** `/home/pierre-emil/src/koherent`

---

## 1. Architecture Overview

`koherent` is a single compiled Rust binary serving three roles over one embedded SQLite (WAL mode) database:
1. **Transactional State & OODA Engine (`koherent::db`, `koherent::ooda`)** — stores the full Life OS hierarchy (`Pillar → Goal → Contract → Project → Case → Task`), user/namespace isolation (`pierre-emil`, `solveig`, `shared`, agent actors), time-blocks/deadlines, Document Manifests with `BLAKE3` hashes and upstream dependencies, storage tiering metadata (`hot` / `server` / `cold_nas`), and an immutable audit/event log.
2. **CLI for Humans & Agents (`koherent <subcommand> [--json]`)** — direct local or HTTP-backed commands for listing/filtering cases, setting/checking the active "Now" task, claiming agent work with atomic locks, raising `blocked_on_human` gates, running `ooda scan`, managing tokens, and non-destructively importing existing Markdown files from the Vault.
3. **HTTP REST + Server-Sent Events Daemon (`koherent serve`)** — powers the Omarchy Bar Widget (E2), `work.koherent.se` Webapp + Zitadel OIDC (E3), Hermes remote workers & CalDAV (E4), and Hot/Cold workstation sync (E5).

---

## 2. SQLite Schema (WAL + Foreign Keys)

### 2.1 Actors & Auth Tokens
- `actors`:
  - `id TEXT PRIMARY KEY` (`pierre-emil`, `solveig`, `hermes`, `claude-code`, `system`)
  - `kind TEXT NOT NULL CHECK(kind IN ('human', 'agent', 'system'))`
  - `display_name TEXT NOT NULL`
  - `oidc_sub TEXT UNIQUE` (mapped when Zitadel OIDC authenticates in E3)
  - `created_at TEXT NOT NULL`
- `api_tokens`:
  - `id TEXT PRIMARY KEY`
  - `actor_id TEXT NOT NULL REFERENCES actors(id)`
  - `label TEXT NOT NULL`
  - `token_blake3 TEXT NOT NULL UNIQUE` (raw bearer token is only shown once on creation; DB stores `BLAKE3` digest)
  - `created_at TEXT NOT NULL`
  - `revoked_at TEXT`

### 2.2 Life OS Hierarchy
Canonical `status` matches `ai/nomenclature.md`: `active`, `waiting`, `blocked`, `parked`, `closed`.
Canonical `priority`: `critical`, `high`, `medium`, `low`.
Visibility/scoping via `owner_id` + `visibility` (`private` vs `shared`): `private` personal items are only visible to `owner_id` (and authorized agents when explicitly assigned), while `shared` items (family, Merlinstruction, business projects) are visible to both `pierre-emil` and `solveig`.

- `pillars`:
  - `id TEXT PRIMARY KEY` (slug, e.g. `f0-coherent-work`, `pierre-emil-p1-health-vitality`)
  - `code TEXT` (`F0`, `P1`, `F7`, etc.)
  - `title TEXT NOT NULL`
  - `domain TEXT NOT NULL` (`personal`, `business`, `system`, `family`)
  - `owner_id TEXT NOT NULL REFERENCES actors(id)`
  - `visibility TEXT NOT NULL DEFAULT 'shared' CHECK(visibility IN ('private', 'shared'))`
  - `body_md TEXT NOT NULL DEFAULT ''`
  - `vault_path TEXT`
  - `updated_at TEXT NOT NULL`

- `goals`:
  - `id TEXT PRIMARY KEY` (slug, e.g. `2026-12-09-koherent-bots-life-os-engine`)
  - `pillar_id TEXT REFERENCES pillars(id)`
  - `title TEXT NOT NULL`
  - `status TEXT NOT NULL CHECK(status IN ('active','waiting','blocked','parked','closed'))`
  - `status_detail TEXT NOT NULL DEFAULT ''`
  - `owner_id TEXT NOT NULL REFERENCES actors(id)`
  - `visibility TEXT NOT NULL DEFAULT 'shared' CHECK(visibility IN ('private', 'shared'))`
  - `target_date TEXT`
  - `body_md TEXT NOT NULL DEFAULT ''`
  - `vault_path TEXT`
  - `created_at TEXT NOT NULL`
  - `updated_at TEXT NOT NULL`

- `contracts`:
  - `id TEXT PRIMARY KEY`
  - `goal_id TEXT REFERENCES goals(id)`
  - `contract_type TEXT NOT NULL DEFAULT 'frame' CHECK(contract_type IN ('frame','self','external','formal'))`
  - `title TEXT NOT NULL`
  - `status TEXT NOT NULL CHECK(status IN ('active','waiting','blocked','parked','closed'))`
  - `status_detail TEXT NOT NULL DEFAULT ''`
  - `owner_id TEXT NOT NULL REFERENCES actors(id)`
  - `visibility TEXT NOT NULL DEFAULT 'shared' CHECK(visibility IN ('private', 'shared'))`
  - `deadline TEXT`
  - `body_md TEXT NOT NULL DEFAULT ''`
  - `vault_path TEXT`
  - `created_at TEXT NOT NULL`
  - `updated_at TEXT NOT NULL`

- `projects`:
  - `id TEXT PRIMARY KEY`
  - `contract_id TEXT REFERENCES contracts(id)`
  - `goal_id TEXT REFERENCES goals(id)`
  - `pillar_id TEXT REFERENCES pillars(id)`
  - `title TEXT NOT NULL`
  - `status TEXT NOT NULL CHECK(status IN ('active','waiting','blocked','parked','closed'))`
  - `status_detail TEXT NOT NULL DEFAULT ''`
  - `priority TEXT NOT NULL DEFAULT 'medium' CHECK(priority IN ('critical','high','medium','low'))`
  - `owner_id TEXT NOT NULL REFERENCES actors(id)`
  - `visibility TEXT NOT NULL DEFAULT 'shared' CHECK(visibility IN ('private', 'shared'))`
  - `deadline TEXT`
  - `products_dir TEXT` (path to project deliverable folder for OODA & Hot/Cold tiering)
  - `storage_tier TEXT NOT NULL DEFAULT 'hot' CHECK(storage_tier IN ('hot','server','cold_nas'))`
  - `body_md TEXT NOT NULL DEFAULT ''`
  - `vault_path TEXT`
  - `created_at TEXT NOT NULL`
  - `updated_at TEXT NOT NULL`

- `cases`:
  - `id TEXT PRIMARY KEY`
  - `project_id TEXT REFERENCES projects(id)`
  - `pillar_id TEXT REFERENCES pillars(id)`
  - `title TEXT NOT NULL`
  - `status TEXT NOT NULL CHECK(status IN ('active','waiting','blocked','parked','closed'))`
  - `status_detail TEXT NOT NULL DEFAULT ''`
  - `priority TEXT NOT NULL DEFAULT 'medium' CHECK(priority IN ('critical','high','medium','low'))`
  - `owner_id TEXT NOT NULL REFERENCES actors(id)`
  - `assignee_id TEXT NOT NULL REFERENCES actors(id)`
  - `visibility TEXT NOT NULL DEFAULT 'shared' CHECK(visibility IN ('private', 'shared'))`
  - `agent_state TEXT NOT NULL DEFAULT 'idle' CHECK(agent_state IN ('idle','queued','running','blocked_on_human','done'))`
  - `gate_prompt TEXT` (human decision needed when `agent_state = 'blocked_on_human'`)
  - `workflow_ref TEXT` (e.g. `utvecklingsetapp`, `review-daily`, `ooda-doc-refresh`)
  - `lock_session TEXT`
  - `lock_acquired_at TEXT`
  - `is_now INTEGER NOT NULL DEFAULT 0` (marks the user's active "Now" focus item for the Omarchy Bar)
  - `planned_start TEXT`
  - `planned_end TEXT`
  - `due_at TEXT`
  - `completed_at TEXT`
  - `estimated_minutes INTEGER`
  - `body_md TEXT NOT NULL DEFAULT ''`
  - `vault_path TEXT`
  - `created_at TEXT NOT NULL`
  - `updated_at TEXT NOT NULL`

- `tasks`:
  - `id TEXT PRIMARY KEY`
  - `case_id TEXT REFERENCES cases(id) ON DELETE CASCADE`
  - `project_id TEXT REFERENCES projects(id) ON DELETE CASCADE`
  - `title TEXT NOT NULL`
  - `done INTEGER NOT NULL DEFAULT 0`
  - `assignee_id TEXT NOT NULL REFERENCES actors(id)`
  - `is_now INTEGER NOT NULL DEFAULT 0`
  - `planned_start TEXT`
  - `planned_end TEXT`
  - `due_at TEXT`
  - `completed_at TEXT`
  - `sort_order INTEGER NOT NULL DEFAULT 0`
  - `ooda_doc_id TEXT REFERENCES documents(id)` (links auto-generated OODA tasks to the document that triggered them)
  - `created_at TEXT NOT NULL`
  - `updated_at TEXT NOT NULL`

### 2.3 Document Manifest & OODA Tracking
- `documents`:
  - `id TEXT PRIMARY KEY`
  - `project_id TEXT REFERENCES projects(id) ON DELETE CASCADE`
  - `case_id TEXT REFERENCES cases(id) ON DELETE SET NULL`
  - `title TEXT NOT NULL`
  - `file_path TEXT NOT NULL UNIQUE`
  - `doc_kind TEXT NOT NULL DEFAULT 'deliverable'` (`spec`, `contract`, `deliverable`, `qa_report`, `readme`)
  - `required INTEGER NOT NULL DEFAULT 1`
  - `freshness_state TEXT NOT NULL DEFAULT 'missing' CHECK(freshness_state IN ('missing','fresh','stale'))`
  - `blake3_hash TEXT`
  - `size_bytes INTEGER`
  - `max_age_days INTEGER`
  - `default_assignee_id TEXT NOT NULL DEFAULT 'hermes' REFERENCES actors(id)`
  - `workflow_ref TEXT`
  - `last_verified_at TEXT`
  - `last_modified_at TEXT`
- `document_deps`:
  - `doc_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE`
  - `upstream_doc_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE`
  - `recorded_upstream_hash TEXT` (the upstream `blake3_hash` at the time `doc_id` was last verified/acknowledged)
  - `PRIMARY KEY (doc_id, upstream_doc_id)`

### 2.4 Event & Audit Stream
- `events`:
  - `id INTEGER PRIMARY KEY AUTOINCREMENT`
  - `actor_id TEXT NOT NULL`
  - `event_kind TEXT NOT NULL` (`case.created`, `case.now_set`, `case.claimed`, `case.gate_opened`, `case.gate_resolved`, `task.completed`, `ooda.issue_detected`, `vault.imported`)
  - `entity_type TEXT NOT NULL`
  - `entity_id TEXT NOT NULL`
  - `payload_json TEXT NOT NULL`
  - `created_at TEXT NOT NULL`

---

## 3. OODA Scanner Rules (`koherent ooda scan`)

For every registered `documents` row:
1. **Missing Check:** If `file_path` does not exist on disk and `required = 1`:
   - Set `freshness_state = 'missing'`, `blake3_hash = NULL`.
   - Ensure an open OODA Task (and/or Case) exists linked via `ooda_doc_id`, assigned to `default_assignee_id` (e.g. `hermes` or `pierre-emil`).
2. **Hash & Upstream Dependency Check:** If `file_path` exists:
   - Compute current `BLAKE3` hash and file byte size.
   - Check all `document_deps`: if any `upstream_doc` currently has a `blake3_hash` that differs from `recorded_upstream_hash` (or upstream itself is `missing`/`stale`), mark `doc_id` as `freshness_state = 'stale'` and ensure an open OODA Task exists explaining which upstream spec/contract changed.
   - Check `max_age_days` if configured: if `now - last_verified_at > max_age_days`, mark `stale`.
   - Otherwise mark `freshness_state = 'fresh'`, update `blake3_hash`, and when `koherent doc verify <id>` is called after updating a downstream doc, record current upstream hashes as `recorded_upstream_hash` and auto-close open OODA tasks for that doc.

---

## 4. Non-Destructive Vault Importer (`koherent import-vault <vault_dir>`)

- Reads `planning/pillars/*.md`, `planning/goals/*.md`, `planning/contracts/*.md` (excluding `records/`), `planning/projects/*.md`, and `planning/cases/*.md` (excluding `inbox.md` and `*sync-conflict*`).
- **Never modifies or deletes** any file in the Vault.
- Idempotent upsert (`INSERT ... ON CONFLICT DO UPDATE`): re-running updates existing imported records cleanly.
- Extracts:
  - YAML frontmatter (`status`, `status-detail`, `priority`, `owner` / `assignee`, `created`, `deadline`, `target-date`, `contract-type`).
  - Personal pillar privacy: pillars/cases under `pierre-emil-p1..p9` or `owner: solveig` personal pillars automatically get `visibility = 'private'` when personal, and `shared` for business/family.
  - Upward wiki-links (`[[planning/projects/...]]`, `[[planning/contracts/...]]`, `[[planning/goals/...]]`, `[[planning/pillars/...]]`) to wire relational foreign keys automatically.
  - Markdown task checkboxes (`- [ ] ...` and `- [x] ... (done YYYY-MM-DD)`) into `tasks` rows preserving completion dates and order.

---

## 5. HTTP + SSE API (`koherent serve`)

Default bind: `127.0.0.1:8787` (configurable via `--bind` / `KOHERENT_BIND`).
Authentication: `Authorization: Bearer <token>` (or `127.0.0.1` dev tokenless fallback only when `--allow-local-dev` is explicitly passed). Every authenticated request resolves `Actor`.

Endpoints (all JSON, UTF-8):
- `GET /api/v1/health` — public health check (`{"ok": true, "version": "0.1.0"}`).
- `GET /api/v1/summary` — active "Now" task/case for the authenticated actor, today's scheduled blocks, open `blocked_on_human` gates count + list, active agent runs, and OODA doc freshness counts (built specifically so the E2 Omarchy Bar Widget renders in one payload).
- `GET /api/v1/cases` — filterable by `status`, `assignee`, `project_id`, `agent_state`.
- `POST /api/v1/cases` — create case / inbox capture.
- `POST /api/v1/cases/{id}/now` — set as the actor's single active "Now" focus item (clears previous `is_now` for that actor) and broadcasts SSE event.
- `POST /api/v1/cases/{id}/claim` — atomic lock acquisition for an agent session (`409 Conflict` if already locked by another active session).
- `POST /api/v1/cases/{id}/gate` — transition to `blocked_on_human` with `gate_prompt` and reassign/notify human owner; broadcasts SSE `case.gate_opened`.
- `POST /api/v1/cases/{id}/resolve-gate` — human approves/answers gate, unblocking the agent (`queued`).
- `POST /api/v1/cases/{id}/close` — close case with `status_detail` and timestamp.
- `POST /api/v1/tasks/{id}/toggle` — check/uncheck task (`completed_at` stamped automatically) and broadcast SSE `task.toggled`.
- `POST /api/v1/ooda/scan` — trigger OODA document manifest scan and return findings.
- `GET /api/v1/events/stream` — Server-Sent Events (`text/event-stream`) pushing real-time mutations so Omarchy Bar & Webapp never need polling timers.

---

## 6. Acceptance Gate ("Klart när")

1. `cargo test` passes with unit & integration tests covering:
   - Schema init, personal vs shared visibility scoping (`pierre-emil` vs `solveig`).
   - Atomic agent lock (`claim` succeeds once, concurrent session gets conflict error) and `blocked_on_human` gate lifecycle.
   - OODA document manifest: missing doc creates task → creating file makes it fresh → modifying upstream spec marks downstream doc `stale` and creates refresh task → `doc verify` marks fresh and closes task.
   - Vault importer parsing real frontmatter, upward wiki-links, and `(done YYYY-MM-DD)` checkboxes idempotently.
   - HTTP API auth rejection on bad token + `200 OK` on valid Bearer token + SSE event emission.
2. Live run against `~/Documents/Pierre-Emil`: imports existing `planning/` items cleanly and registers Koherent Bots' own `contracts/e1-core-db-cli-ooda.md` + `README.md` in its Document Manifest with `ooda scan` green.

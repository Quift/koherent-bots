use crate::models::{
    Actor, AgentState, Case, CaseFilter, Contract, DocHealthCounts, EventRecord, FreshnessState,
    Goal, NewCase, Pillar, Priority, Project, Status, SummaryPayload, Task, Visibility,
};
use anyhow::{Context, Result, bail};
use chrono::Utc;
use rand::RngCore;
use rand::rngs::OsRng;
use rusqlite::{Connection, OptionalExtension, params};
use std::path::{Path, PathBuf};
use std::str::FromStr;

/// Hermes 1.0 ("Olympus") kanban kernel tables + indexes. Before E10c they lived in the same file
/// as the Koherent tables (`HERMES_KANBAN_DB = koherent.db`). Since E10c (option B) every laptop
/// keeps them in its own `kanban.db`; the server opens its database with [`Database::open_server`]
/// and never creates them (contracts/e10-server-backend.md §E10c.2).
const HERMES_SCHEMA_DDL: &str = "
            -- Hermes 1.0 ('Olympus') Native Kanban Schema inside the single unified koherent.db WAL file
            CREATE TABLE IF NOT EXISTS tasks (
                id                   TEXT PRIMARY KEY,
                title                TEXT NOT NULL,
                body                 TEXT,
                assignee             TEXT,
                status               TEXT NOT NULL,
                priority             INTEGER DEFAULT 0,
                created_by           TEXT,
                created_at           INTEGER NOT NULL,
                started_at           INTEGER,
                completed_at         INTEGER,
                workspace_kind       TEXT NOT NULL DEFAULT 'scratch',
                workspace_path       TEXT,
                branch_name          TEXT,
                project_id           TEXT,
                claim_lock           TEXT,
                claim_expires        INTEGER,
                tenant               TEXT,
                result               TEXT,
                idempotency_key      TEXT,
                consecutive_failures INTEGER NOT NULL DEFAULT 0,
                worker_pid           INTEGER,
                worker_started_at    INTEGER,
                last_failure_error   TEXT,
                max_runtime_seconds  INTEGER,
                last_heartbeat_at    INTEGER,
                current_run_id       INTEGER,
                workflow_template_id TEXT,
                current_step_key     TEXT,
                skills               TEXT,
                model_override       TEXT,
                provider_override    TEXT,
                reasoning_effort     TEXT,
                max_retries          INTEGER,
                goal_mode            INTEGER NOT NULL DEFAULT 0,
                goal_max_turns       INTEGER,
                completion_contract  TEXT,
                session_id           TEXT,
                block_kind           TEXT,
                block_recurrences    INTEGER NOT NULL DEFAULT 0,
                scheduled_until      INTEGER,
                case_id              TEXT REFERENCES cases(id) ON DELETE SET NULL,
                ooda_doc_id          TEXT REFERENCES documents(id) ON DELETE SET NULL
            );

            CREATE TABLE IF NOT EXISTS task_links (
                parent_id  TEXT NOT NULL,
                child_id   TEXT NOT NULL,
                PRIMARY KEY (parent_id, child_id)
            );

            CREATE TABLE IF NOT EXISTS task_comments (
                id         INTEGER PRIMARY KEY AUTOINCREMENT,
                task_id    TEXT NOT NULL,
                author     TEXT NOT NULL,
                body       TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS task_events (
                id         INTEGER PRIMARY KEY AUTOINCREMENT,
                task_id    TEXT NOT NULL,
                run_id     INTEGER,
                kind       TEXT NOT NULL,
                payload    TEXT,
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS task_runs (
                id                  INTEGER PRIMARY KEY AUTOINCREMENT,
                task_id             TEXT NOT NULL,
                profile             TEXT,
                step_key            TEXT,
                status              TEXT NOT NULL,
                claim_lock          TEXT,
                claim_expires       INTEGER,
                worker_pid          INTEGER,
                worker_started_at   INTEGER,
                max_runtime_seconds INTEGER,
                last_heartbeat_at   INTEGER,
                started_at          INTEGER NOT NULL,
                ended_at            INTEGER,
                outcome             TEXT,
                summary             TEXT,
                metadata            TEXT,
                error               TEXT
            );

            CREATE TABLE IF NOT EXISTS task_attachments (
                id           INTEGER PRIMARY KEY AUTOINCREMENT,
                task_id      TEXT NOT NULL,
                filename     TEXT NOT NULL,
                stored_path  TEXT NOT NULL,
                content_type TEXT,
                size         INTEGER NOT NULL DEFAULT 0,
                uploaded_by  TEXT,
                created_at   INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS kanban_notify_subs (
                task_id            TEXT NOT NULL,
                platform           TEXT NOT NULL,
                chat_id            TEXT NOT NULL,
                thread_id          TEXT NOT NULL DEFAULT '',
                user_id            TEXT,
                user_id_alt        TEXT,
                chat_type          TEXT,
                notifier_profile   TEXT,
                delivery_mode      TEXT NOT NULL DEFAULT 'notify',
                delivery_metadata  TEXT,
                created_at         INTEGER NOT NULL,
                last_event_id      INTEGER NOT NULL DEFAULT 0,
                last_ping_event_id INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (task_id, platform, chat_id, thread_id)
            );

            -- Hermes 1.0 canonical indexes + Koherent linking indexes
            CREATE INDEX IF NOT EXISTS idx_tasks_status ON tasks(status);
            CREATE INDEX IF NOT EXISTS idx_tasks_assignee_status ON tasks(assignee, status);
            CREATE INDEX IF NOT EXISTS idx_tasks_tenant ON tasks(tenant);
            CREATE INDEX IF NOT EXISTS idx_tasks_idempotency ON tasks(idempotency_key);
            CREATE INDEX IF NOT EXISTS idx_tasks_session_id ON tasks(session_id);
            CREATE INDEX IF NOT EXISTS idx_tasks_case_id ON tasks(case_id);
            CREATE INDEX IF NOT EXISTS idx_tasks_ooda_doc_id ON tasks(ooda_doc_id);
            CREATE INDEX IF NOT EXISTS idx_links_child ON task_links(child_id);
            CREATE INDEX IF NOT EXISTS idx_links_parent ON task_links(parent_id);
            CREATE INDEX IF NOT EXISTS idx_comments_task ON task_comments(task_id, created_at);
            CREATE INDEX IF NOT EXISTS idx_events_task ON task_events(task_id, created_at);
            CREATE INDEX IF NOT EXISTS idx_runs_task ON task_runs(task_id, started_at);
            CREATE INDEX IF NOT EXISTS idx_runs_status ON task_runs(status);
            CREATE INDEX IF NOT EXISTS idx_attachments_task ON task_attachments(task_id, created_at);
            CREATE INDEX IF NOT EXISTS idx_notify_task ON kanban_notify_subs(task_id);
";

/// The Hermes kernel tables (what `scripts/e10c-split-db.py` moves to a laptop's `kanban.db`).
pub const HERMES_TABLES: [&str; 7] = [
    "tasks",
    "task_links",
    "task_comments",
    "task_events",
    "task_runs",
    "task_attachments",
    "kanban_notify_subs",
];

pub struct Database {
    pub(crate) conn: Connection,
    pub(crate) snapshot_dir: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub enum DbError {
    NotFound(String),
    Forbidden(String),
    Conflict(String),
}

impl std::fmt::Display for DbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(m) => write!(f, "not found: {m}"),
            Self::Forbidden(m) => write!(f, "forbidden: {m}"),
            Self::Conflict(m) => write!(f, "conflict: {m}"),
        }
    }
}

impl std::error::Error for DbError {}

/// Skrivskyddad anslutning (`SQLITE_OPEN_READ_ONLY`) som inte skapar några filer bredvid
/// databasen. En databas i WAL-läge får annars `-shm`/`-wal` skapade av en ren läsare. När ingen
/// skrivare är aktiv (ingen `-shm` och en tom eller saknad `-wal`, t.ex. en `.backup`-kopia eller
/// en 0400-spegel) öppnas den därför `immutable=1` (ingen låsning, ingen sidofil). Finns en
/// `-wal` med innehåll eller en `-shm` (en levande skrivare) öppnas den på vanligt sätt så att
/// läsaren ser en konsistent bild.
pub fn open_ro_connection(path: &Path) -> rusqlite::Result<Connection> {
    use rusqlite::OpenFlags;
    let side = |suffix: &str| {
        let mut s = path.as_os_str().to_owned();
        s.push(suffix);
        PathBuf::from(s)
    };
    let wal_bytes = std::fs::metadata(side("-wal"))
        .map(|m| m.len())
        .unwrap_or(0);
    let quiet = wal_bytes == 0 && !side("-shm").exists();
    if quiet
        && path.is_file()
        && let Some(p) = path.to_str()
    {
        let enc = p
            .replace('%', "%25")
            .replace('?', "%3f")
            .replace('#', "%23");
        return Connection::open_with_flags(
            format!("file:{enc}?mode=ro&immutable=1"),
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_URI,
        );
    }
    Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
}

pub fn now_iso() -> String {
    Utc::now().to_rfc3339()
}

pub fn slugify(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_dash = false;
    for ch in input.chars() {
        let mapped = match ch {
            'å' | 'ä' | 'à' | 'á' | 'â' | 'Å' | 'Ä' | 'À' | 'Á' | 'Â' => 'a',
            'ö' | 'ô' | 'ó' | 'Ö' | 'Ô' | 'Ó' => 'o',
            'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => 'e',
            'ü' | 'ù' | 'û' | 'Ü' | 'Ù' | 'Û' => 'u',
            'î' | 'ï' | 'Î' | 'Ï' => 'i',
            'ç' | 'Ç' => 'c',
            c if c.is_ascii_alphanumeric() => c.to_ascii_lowercase(),
            _ => '-',
        };
        if mapped == '-' {
            if !prev_dash && !out.is_empty() {
                out.push('-');
                prev_dash = true;
            }
        } else {
            out.push(mapped);
            prev_dash = false;
        }
    }
    out.trim_matches('-').to_string()
}

impl Database {
    /// Opens (and migrates) a database that holds both the Koherent tables and the Hermes kernel
    /// tables: the local/unified layout used by the CLI before the E10 cutover.
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with(path, true)
    }

    /// E10c: opens the server's database. The Hermes kernel tables are not created (they live in
    /// each laptop's own `kanban.db`); a copy that still contains them keeps its rows untouched.
    /// Setting `KOHERENT_SERVER_HERMES=1` restores the pre-E10c layout (single-host installs).
    pub fn open_server(path: &Path) -> Result<Self> {
        let legacy = std::env::var("KOHERENT_SERVER_HERMES").is_ok_and(|v| v == "1");
        Self::open_with(path, legacy)
    }

    fn open_with(path: &Path, hermes_tables: bool) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).with_context(|| {
                format!("failed to create database directory {}", parent.display())
            })?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("failed to open SQLite database {}", path.display()))?;
        let snapshot_dir = path.parent().map(Path::to_path_buf);
        let db = Self { conn, snapshot_dir };
        db.init(hermes_tables)?;
        if let Some(ref dir) = db.snapshot_dir
            && !dir.join("bar-pierre-emil.json").exists()
        {
            let _ = db.write_bar_snapshots();
        }
        Ok(db)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().context("failed to open in-memory SQLite DB")?;
        let db = Self {
            conn,
            snapshot_dir: None,
        };
        db.init(true)?;
        Ok(db)
    }

    /// E12a: opens an existing database strictly read-only (`SQLITE_OPEN_READ_ONLY`): no schema
    /// init, no migration, no seeding, no snapshot files. `koherent map` and `koherent tidy scan`
    /// use it so that a run can never change the file (contracts/e12-kontextkarta.md C1).
    pub fn open_readonly(path: &Path) -> Result<Self> {
        let conn = open_ro_connection(path)
            .with_context(|| format!("kan inte öppna databasen {} skrivskyddat", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        Ok(Self {
            conn,
            snapshot_dir: None,
        })
    }

    /// True when `name` exists as a table in this database.
    pub fn has_table(&self, name: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![name],
            |r| r.get::<_, i64>(0),
        )? > 0)
    }

    /// True when the Hermes kernel table `tasks` is present (false on a server database).
    pub fn has_hermes_tables(&self) -> bool {
        self.has_table("tasks").unwrap_or(false)
    }

    fn ensure_column(&self, table: &str, col_name: &str, col_ddl: &str) -> Result<()> {
        let has_col: bool = self
            .conn
            .prepare(&format!("PRAGMA table_info({table})"))?
            .query_map([], |r| r.get::<_, String>(1))?
            .filter_map(|r| r.ok())
            .any(|c| c == col_name);
        if !has_col {
            self.conn
                .execute(&format!("ALTER TABLE {table} ADD COLUMN {col_ddl}"), [])?;
        }
        Ok(())
    }

    fn migrate_legacy_checklists_if_needed(&self) -> Result<()> {
        let cols: Vec<String> = self
            .conn
            .prepare("PRAGMA table_info(tasks)")?
            .query_map([], |r| r.get::<_, String>(1))?
            .filter_map(|r| r.ok())
            .collect();
        // Legacy E1–E7 Koherent checklist table had `sort_order` + `done` and lacked Hermes's `workspace_kind`.
        if cols.iter().any(|c| c == "sort_order") && !cols.iter().any(|c| c == "workspace_kind") {
            self.conn.execute_batch(
                "
                PRAGMA foreign_keys = OFF;
                CREATE TABLE IF NOT EXISTS case_checklists (
                    id TEXT PRIMARY KEY,
                    case_id TEXT REFERENCES cases(id) ON DELETE CASCADE,
                    project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
                    title TEXT NOT NULL,
                    done INTEGER NOT NULL DEFAULT 0,
                    assignee_id TEXT NOT NULL REFERENCES actors(id),
                    is_now INTEGER NOT NULL DEFAULT 0,
                    planned_start TEXT,
                    planned_end TEXT,
                    due_at TEXT,
                    completed_at TEXT,
                    sort_order INTEGER NOT NULL DEFAULT 0,
                    ooda_doc_id TEXT REFERENCES documents(id) ON DELETE SET NULL,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                INSERT OR IGNORE INTO case_checklists (
                    id, case_id, project_id, title, done, assignee_id, is_now,
                    planned_start, planned_end, due_at, completed_at, sort_order, ooda_doc_id,
                    created_at, updated_at
                )
                SELECT
                    id, case_id, project_id, title, done, assignee_id, is_now,
                    planned_start, planned_end, due_at, completed_at, sort_order, ooda_doc_id,
                    created_at, updated_at
                FROM tasks;
                DROP TABLE tasks;
                PRAGMA foreign_keys = ON;
                ",
            )?;
        }
        Ok(())
    }

    fn init(&self, hermes_tables: bool) -> Result<()> {
        self.conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;
            PRAGMA synchronous = NORMAL;
            PRAGMA busy_timeout = 120000;
            PRAGMA wal_autocheckpoint = 100;
            PRAGMA journal_size_limit = 8388608;
            ",
        )?;
        self.migrate_legacy_checklists_if_needed()?;
        self.conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS actors (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL CHECK(kind IN ('human', 'agent', 'system')),
                display_name TEXT NOT NULL,
                oidc_sub TEXT UNIQUE,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS api_tokens (
                id TEXT PRIMARY KEY,
                actor_id TEXT NOT NULL REFERENCES actors(id),
                label TEXT NOT NULL,
                token_blake3 TEXT NOT NULL UNIQUE,
                created_at TEXT NOT NULL,
                revoked_at TEXT
            );

            CREATE TABLE IF NOT EXISTS orgs (
                id TEXT PRIMARY KEY,
                bucket TEXT NOT NULL CHECK(bucket IN ('personal', 'professional')),
                kind TEXT NOT NULL CHECK(kind IN ('individual', 'household', 'internal', 'client')),
                status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active', 'inactive')),
                members_json TEXT NOT NULL DEFAULT '[\"pierre-emil\"]',
                parent_org_id TEXT REFERENCES orgs(id) ON DELETE SET NULL,
                root_dir TEXT,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS pillars (
                id TEXT PRIMARY KEY,
                code TEXT,
                title TEXT NOT NULL,
                domain TEXT NOT NULL,
                owner_id TEXT NOT NULL REFERENCES actors(id),
                visibility TEXT NOT NULL DEFAULT 'shared' CHECK(visibility IN ('private', 'shared')),
                body_md TEXT NOT NULL DEFAULT '',
                vault_path TEXT,
                org_id TEXT REFERENCES orgs(id) ON DELETE SET NULL,
                stability_score INTEGER,
                last_reviewed_at TEXT,
                next_review_at TEXT,
                wiki_path TEXT,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS goals (
                id TEXT PRIMARY KEY,
                pillar_id TEXT REFERENCES pillars(id) ON DELETE SET NULL,
                title TEXT NOT NULL,
                status TEXT NOT NULL CHECK(status IN ('active','waiting','blocked','parked','closed')),
                status_detail TEXT NOT NULL DEFAULT '',
                owner_id TEXT NOT NULL REFERENCES actors(id),
                visibility TEXT NOT NULL DEFAULT 'shared' CHECK(visibility IN ('private', 'shared')),
                target_date TEXT,
                body_md TEXT NOT NULL DEFAULT '',
                vault_path TEXT,
                org_id TEXT REFERENCES orgs(id) ON DELETE SET NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS contracts (
                id TEXT PRIMARY KEY,
                goal_id TEXT REFERENCES goals(id) ON DELETE SET NULL,
                contract_type TEXT NOT NULL DEFAULT 'frame' CHECK(contract_type IN ('frame','self','external','formal')),
                title TEXT NOT NULL,
                status TEXT NOT NULL CHECK(status IN ('active','waiting','blocked','parked','closed')),
                status_detail TEXT NOT NULL DEFAULT '',
                owner_id TEXT NOT NULL REFERENCES actors(id),
                visibility TEXT NOT NULL DEFAULT 'shared' CHECK(visibility IN ('private', 'shared')),
                deadline TEXT,
                body_md TEXT NOT NULL DEFAULT '',
                vault_path TEXT,
                org_id TEXT REFERENCES orgs(id) ON DELETE SET NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS projects (
                id TEXT PRIMARY KEY,
                contract_id TEXT REFERENCES contracts(id) ON DELETE SET NULL,
                goal_id TEXT REFERENCES goals(id) ON DELETE SET NULL,
                pillar_id TEXT REFERENCES pillars(id) ON DELETE SET NULL,
                title TEXT NOT NULL,
                status TEXT NOT NULL CHECK(status IN ('active','waiting','blocked','parked','closed')),
                status_detail TEXT NOT NULL DEFAULT '',
                priority TEXT NOT NULL DEFAULT 'medium' CHECK(priority IN ('critical','high','medium','low')),
                owner_id TEXT NOT NULL REFERENCES actors(id),
                visibility TEXT NOT NULL DEFAULT 'shared' CHECK(visibility IN ('private', 'shared')),
                deadline TEXT,
                products_dir TEXT,
                vault_dir TEXT,
                repo_dir TEXT,
                storage_tier TEXT NOT NULL DEFAULT 'hot' CHECK(storage_tier IN ('hot','server','cold_nas')),
                body_md TEXT NOT NULL DEFAULT '',
                vault_path TEXT,
                org_id TEXT REFERENCES orgs(id) ON DELETE SET NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS cases (
                id TEXT PRIMARY KEY,
                project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
                pillar_id TEXT REFERENCES pillars(id) ON DELETE SET NULL,
                title TEXT NOT NULL,
                status TEXT NOT NULL CHECK(status IN ('active','waiting','blocked','parked','closed')),
                status_detail TEXT NOT NULL DEFAULT '',
                priority TEXT NOT NULL DEFAULT 'medium' CHECK(priority IN ('critical','high','medium','low')),
                owner_id TEXT NOT NULL REFERENCES actors(id),
                assignee_id TEXT NOT NULL REFERENCES actors(id),
                visibility TEXT NOT NULL DEFAULT 'shared' CHECK(visibility IN ('private', 'shared')),
                agent_state TEXT NOT NULL DEFAULT 'idle' CHECK(agent_state IN ('idle','queued','running','blocked_on_human','done')),
                gate_prompt TEXT,
                workflow_ref TEXT,
                lock_session TEXT,
                lock_acquired_at TEXT,
                is_now INTEGER NOT NULL DEFAULT 0,
                planned_start TEXT,
                planned_end TEXT,
                due_at TEXT,
                completed_at TEXT,
                estimated_minutes INTEGER,
                body_md TEXT NOT NULL DEFAULT '',
                vault_path TEXT,
                hermes_task_id TEXT,
                org_id TEXT REFERENCES orgs(id) ON DELETE SET NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS documents (
                id TEXT PRIMARY KEY,
                project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
                case_id TEXT REFERENCES cases(id) ON DELETE SET NULL,
                title TEXT NOT NULL,
                file_path TEXT NOT NULL UNIQUE,
                doc_kind TEXT NOT NULL DEFAULT 'deliverable',
                required INTEGER NOT NULL DEFAULT 1,
                freshness_state TEXT NOT NULL DEFAULT 'missing' CHECK(freshness_state IN ('missing','fresh','stale')),
                blake3_hash TEXT,
                size_bytes INTEGER,
                max_age_days INTEGER,
                default_assignee_id TEXT NOT NULL DEFAULT 'hermes' REFERENCES actors(id),
                workflow_ref TEXT,
                org_id TEXT REFERENCES orgs(id) ON DELETE SET NULL,
                last_verified_at TEXT,
                last_modified_at TEXT
            );

            CREATE TABLE IF NOT EXISTS document_deps (
                doc_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
                upstream_doc_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
                recorded_upstream_hash TEXT,
                PRIMARY KEY (doc_id, upstream_doc_id)
            );

            CREATE TABLE IF NOT EXISTS case_checklists (
                id TEXT PRIMARY KEY,
                case_id TEXT REFERENCES cases(id) ON DELETE CASCADE,
                project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
                title TEXT NOT NULL,
                done INTEGER NOT NULL DEFAULT 0,
                assignee_id TEXT NOT NULL REFERENCES actors(id),
                is_now INTEGER NOT NULL DEFAULT 0,
                planned_start TEXT,
                planned_end TEXT,
                due_at TEXT,
                completed_at TEXT,
                sort_order INTEGER NOT NULL DEFAULT 0,
                ooda_doc_id TEXT REFERENCES documents(id) ON DELETE SET NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                actor_id TEXT NOT NULL,
                event_kind TEXT NOT NULL,
                entity_type TEXT NOT NULL,
                entity_id TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS auth_states (
                state TEXT PRIMARY KEY,
                code_verifier TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS web_sessions (
                session_blake3 TEXT PRIMARY KEY,
                actor_id TEXT NOT NULL REFERENCES actors(id) ON DELETE CASCADE,
                auth_method TEXT NOT NULL,
                created_at TEXT NOT NULL,
                expires_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS notifications (
                id TEXT PRIMARY KEY,
                sender_id TEXT NOT NULL REFERENCES actors(id),
                recipient_id TEXT NOT NULL,
                urgency TEXT NOT NULL DEFAULT 'normal' CHECK(urgency IN ('low','normal','critical')),
                title TEXT NOT NULL,
                body TEXT NOT NULL DEFAULT '',
                glyph TEXT,
                sticky INTEGER NOT NULL DEFAULT 0,
                case_id TEXT REFERENCES cases(id) ON DELETE SET NULL,
                action_kind TEXT,
                replace_key TEXT,
                read_at TEXT,
                delivered_desktop_at TEXT,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS calendar_events (
                id TEXT PRIMARY KEY,
                actor_id TEXT NOT NULL,
                source TEXT NOT NULL DEFAULT 'gcal',
                account TEXT NOT NULL,
                calendar_id TEXT NOT NULL,
                external_id TEXT NOT NULL,
                koherent_case_id TEXT,
                title TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                location TEXT NOT NULL DEFAULT '',
                start_at TEXT NOT NULL,
                end_at TEXT NOT NULL,
                all_day INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'confirmed',
                html_link TEXT,
                updated_at TEXT NOT NULL,
                UNIQUE(source, account, calendar_id, external_id)
            );

            CREATE TABLE IF NOT EXISTS gcal_push_map (
                case_id TEXT NOT NULL,
                account TEXT NOT NULL,
                calendar_id TEXT NOT NULL,
                google_event_id TEXT NOT NULL,
                content_hash TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                PRIMARY KEY (case_id, account)
            );

            CREATE INDEX IF NOT EXISTS idx_cases_status ON cases(status);
            CREATE INDEX IF NOT EXISTS idx_cases_assignee ON cases(assignee_id);
            CREATE INDEX IF NOT EXISTS idx_cases_project ON cases(project_id);
            CREATE INDEX IF NOT EXISTS idx_checklists_case ON case_checklists(case_id);
            CREATE INDEX IF NOT EXISTS idx_checklists_ooda_doc ON case_checklists(ooda_doc_id);
            CREATE INDEX IF NOT EXISTS idx_notifs_recipient ON notifications(recipient_id, read_at);
            CREATE INDEX IF NOT EXISTS idx_calendar_events_actor_start ON calendar_events(actor_id, start_at);

            ",
        )?;

        if hermes_tables {
            self.conn.execute_batch(HERMES_SCHEMA_DDL)?;
        }

        // Idempotent additive migrations for pre-E8 databases (both Koherent & Hermes initialized):
        self.ensure_column("cases", "hermes_task_id", "hermes_task_id TEXT")?;
        self.ensure_column(
            "cases",
            "org_id",
            "org_id TEXT REFERENCES orgs(id) ON DELETE SET NULL",
        )?;
        self.ensure_column(
            "projects",
            "org_id",
            "org_id TEXT REFERENCES orgs(id) ON DELETE SET NULL",
        )?;
        self.ensure_column("projects", "vault_dir", "vault_dir TEXT")?;
        self.ensure_column("projects", "repo_dir", "repo_dir TEXT")?;
        self.ensure_column(
            "pillars",
            "org_id",
            "org_id TEXT REFERENCES orgs(id) ON DELETE SET NULL",
        )?;
        self.ensure_column("pillars", "stability_score", "stability_score INTEGER")?;
        self.ensure_column("pillars", "last_reviewed_at", "last_reviewed_at TEXT")?;
        self.ensure_column("pillars", "next_review_at", "next_review_at TEXT")?;
        self.ensure_column("pillars", "wiki_path", "wiki_path TEXT")?;
        self.ensure_column(
            "goals",
            "org_id",
            "org_id TEXT REFERENCES orgs(id) ON DELETE SET NULL",
        )?;
        self.ensure_column(
            "contracts",
            "org_id",
            "org_id TEXT REFERENCES orgs(id) ON DELETE SET NULL",
        )?;
        self.ensure_column(
            "documents",
            "org_id",
            "org_id TEXT REFERENCES orgs(id) ON DELETE SET NULL",
        )?;
        if self.has_table("tasks")? {
            self.ensure_column("tasks", "completion_contract", "completion_contract TEXT")?;
            self.ensure_column(
                "tasks",
                "case_id",
                "case_id TEXT REFERENCES cases(id) ON DELETE SET NULL",
            )?;
            self.ensure_column(
                "tasks",
                "ooda_doc_id",
                "ooda_doc_id TEXT REFERENCES documents(id) ON DELETE SET NULL",
            )?;
        }

        // E9a priority queue (additive + idempotent): ranks, not_before, waiting_on, case_deps.
        self.ensure_column("projects", "rank", "rank INTEGER")?;
        self.ensure_column("cases", "rank", "rank INTEGER")?;
        self.ensure_column("cases", "not_before", "not_before TEXT")?;
        self.ensure_column("cases", "waiting_on", "waiting_on TEXT")?;
        self.ensure_column("cases", "waiting_since", "waiting_since TEXT")?;
        self.conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS case_deps (
                case_id            TEXT NOT NULL REFERENCES cases(id) ON DELETE CASCADE,
                depends_on_case_id TEXT NOT NULL REFERENCES cases(id) ON DELETE CASCADE,
                created_at         TEXT NOT NULL,
                PRIMARY KEY (case_id, depends_on_case_id),
                CHECK (case_id <> depends_on_case_id)
            );
            CREATE INDEX IF NOT EXISTS idx_case_deps_on ON case_deps(depends_on_case_id);
            CREATE INDEX IF NOT EXISTS idx_cases_rank ON cases(project_id, rank);
            ",
        )?;

        // E11: vault documents as records (books, briefings, journal, versioned planning text).
        self.init_records()?;

        // E13: AI-native sales & CRM pipelines (accounts, contacts, pipelines, stages, deals, interactions).
        self.init_crm()?;

        // E14: multi-entity ledger, BAS 2026 / SIE 4, household budget, consulting time & Cool Company invoicing.
        self.init_finance()?;

        self.seed_default_actors()?;
        self.seed_default_orgs()?;
        Ok(())
    }

    fn seed_default_actors(&self) -> Result<()> {
        let ts = now_iso();
        let defaults = [
            ("pierre-emil", "human", "Pierre-Emil"),
            ("solveig", "human", "Solveig"),
            ("hermes", "agent", "Hermes Agent"),
            // E10c: one Hermes per person. A shared case owned by someone else is only picked up
            // by this person's bridge when it is assigned to `hermes-<person>`.
            ("hermes-pierre-emil", "agent", "Hermes (Pierre-Emil)"),
            ("hermes-solveig", "agent", "Hermes (Solveig)"),
            ("strategist", "agent", "Strategist (Opus)"),
            ("projektledare", "agent", "Projektledare (Sonnet/Opus)"),
            ("concierge", "agent", "Concierge (Sonnet)"),
            ("critic", "agent", "Critic (Opus)"),
            ("scout", "agent", "Scout (Haiku/Local)"),
            ("builder", "agent", "Builder (Claude Code/Sonnet)"),
            ("writer", "agent", "Writer (Sonnet/Opus)"),
            ("archivist", "agent", "Archivist (Haiku)"),
            ("tester", "agent", "Tester (Opus)"),
            (
                "designer",
                "agent",
                "Designer (Visual Identity & Scenes, Opus)",
            ),
            ("prospector", "agent", "Prospector (CRM Research, Haiku)"),
            ("outreach", "agent", "Outreach (CRM Sales & Gifts, Sonnet)"),
            ("pipeline", "agent", "Pipeline (CRM Ops & Signals, Haiku)"),
            ("bokforare", "agent", "Bokförare (Ledger & Finance, Sonnet)"),
            ("claude-code", "agent", "Claude Code"),
            ("gemini", "agent", "Gemini CLI"),
            ("system", "system", "Koherent OODA Engine"),
        ];
        for (id, kind, name) in defaults {
            self.conn.execute(
                "INSERT OR IGNORE INTO actors (id, kind, display_name, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![id, kind, name, ts],
            )?;
        }
        Ok(())
    }

    fn seed_default_orgs(&self) -> Result<()> {
        let ts = now_iso();
        let seeds: [(&str, &str, &str, &str); 5] = [
            ("pierre-emil", "personal", "individual", "[\"pierre-emil\"]"),
            ("solveig", "personal", "individual", "[\"solveig\"]"),
            (
                "famille",
                "personal",
                "household",
                "[\"pierre-emil\",\"solveig\"]",
            ),
            (
                "merlinstruction",
                "professional",
                "internal",
                "[\"pierre-emil\",\"solveig\"]",
            ),
            ("koherent", "professional", "internal", "[\"pierre-emil\"]"),
        ];
        for (id, bucket, kind, members_json) in seeds {
            self.conn.execute(
                "INSERT OR IGNORE INTO orgs (id, bucket, kind, status, members_json, updated_at)
                 VALUES (?1, ?2, ?3, 'active', ?4, ?5)",
                params![id, bucket, kind, members_json, ts],
            )?;
        }
        Ok(())
    }

    pub fn ensure_actor(&self, id: &str, kind: &str, display_name: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO actors (id, kind, display_name, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![id, kind, display_name, now_iso()],
        )?;
        Ok(())
    }

    pub fn get_actor(&self, id: &str) -> Result<Option<Actor>> {
        self.conn
            .query_row(
                "SELECT id, kind, display_name, oidc_sub, created_at FROM actors WHERE id = ?1",
                params![id],
                |row| {
                    Ok(Actor {
                        id: row.get(0)?,
                        kind: row.get(1)?,
                        display_name: row.get(2)?,
                        oidc_sub: row.get(3)?,
                        created_at: row.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn store_oidc_state(&self, state: &str, code_verifier: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO auth_states (state, code_verifier, created_at) VALUES (?1, ?2, ?3)",
            params![state, code_verifier, now_iso()],
        )?;
        Ok(())
    }

    pub fn consume_oidc_state(&self, state: &str) -> Result<Option<String>> {
        let verifier: Option<String> = self
            .conn
            .query_row(
                "SELECT code_verifier FROM auth_states WHERE state = ?1",
                params![state],
                |r| r.get(0),
            )
            .optional()?;
        if verifier.is_some() {
            self.conn
                .execute("DELETE FROM auth_states WHERE state = ?1", params![state])?;
        }
        Ok(verifier)
    }

    pub fn bind_oidc_actor(
        &self,
        actor_id: &str,
        display_name: &str,
        oidc_sub: &str,
    ) -> Result<Actor> {
        if let Some(existing_id) = self
            .conn
            .query_row(
                "SELECT id FROM actors WHERE oidc_sub = ?1",
                params![oidc_sub],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            return self
                .get_actor(&existing_id)?
                .context("bound OIDC actor disappeared");
        }
        self.ensure_actor(actor_id, "human", display_name)?;
        self.conn.execute(
            "UPDATE actors SET oidc_sub = ?1 WHERE id = ?2 AND oidc_sub IS NULL",
            params![oidc_sub, actor_id],
        )?;
        self.get_actor(actor_id)?
            .context("failed resolving bound OIDC actor")
    }

    pub fn create_web_session(&self, actor_id: &str, auth_method: &str) -> Result<String> {
        if self.get_actor(actor_id)?.is_none() {
            bail!(DbError::NotFound(format!("actor '{actor_id}'")));
        }
        let raw_cookie = format!("kohs_{}", crate::oidc::random_url_safe_token(32));
        let digest = blake3::hash(raw_cookie.as_bytes()).to_hex().to_string();
        let now = Utc::now();
        let exp = (now + chrono::Duration::days(30)).to_rfc3339();
        self.conn.execute(
            "INSERT INTO web_sessions (session_blake3, actor_id, auth_method, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![digest, actor_id, auth_method, now.to_rfc3339(), exp],
        )?;
        Ok(raw_cookie)
    }

    pub fn authenticate_web_session(&self, raw_cookie: &str) -> Result<Option<(Actor, String)>> {
        let digest = blake3::hash(raw_cookie.trim().as_bytes())
            .to_hex()
            .to_string();
        let now_s = now_iso();
        self.conn
            .query_row(
                "SELECT a.id, a.kind, a.display_name, a.oidc_sub, a.created_at, s.auth_method
                 FROM web_sessions s
                 JOIN actors a ON a.id = s.actor_id
                 WHERE s.session_blake3 = ?1 AND s.expires_at > ?2",
                params![digest, now_s],
                |row| {
                    Ok((
                        Actor {
                            id: row.get(0)?,
                            kind: row.get(1)?,
                            display_name: row.get(2)?,
                            oidc_sub: row.get(3)?,
                            created_at: row.get(4)?,
                        },
                        row.get::<_, String>(5)?,
                    ))
                },
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn revoke_web_session(&self, raw_cookie: &str) -> Result<()> {
        let digest = blake3::hash(raw_cookie.trim().as_bytes())
            .to_hex()
            .to_string();
        self.conn.execute(
            "DELETE FROM web_sessions WHERE session_blake3 = ?1",
            params![digest],
        )?;
        Ok(())
    }

    /// Creates a new bearer API token (`koh_<hex>`) for `actor_id`, storing only its BLAKE3 hash.
    pub fn create_api_token(&self, actor_id: &str, label: &str) -> Result<(String, String)> {
        if self.get_actor(actor_id)?.is_none() {
            bail!(DbError::NotFound(format!("actor '{actor_id}'")));
        }
        let mut raw_bytes = [0u8; 24];
        OsRng.fill_bytes(&mut raw_bytes);
        let mut hex = String::with_capacity(48);
        for b in raw_bytes {
            use std::fmt::Write;
            let _ = write!(&mut hex, "{b:02x}");
        }
        let raw_token = format!("koh_{hex}");
        let token_id = format!("tok_{}", &hex[..12]);
        let digest = blake3::hash(raw_token.as_bytes()).to_hex().to_string();
        self.conn.execute(
            "INSERT INTO api_tokens (id, actor_id, label, token_blake3, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![token_id, actor_id, label, digest, now_iso()],
        )?;
        Ok((token_id, raw_token))
    }

    pub fn authenticate_token(&self, raw_token: &str) -> Result<Option<Actor>> {
        let digest = blake3::hash(raw_token.trim().as_bytes())
            .to_hex()
            .to_string();
        self.conn
            .query_row(
                "SELECT a.id, a.kind, a.display_name, a.oidc_sub, a.created_at
                 FROM api_tokens t
                 JOIN actors a ON a.id = t.actor_id
                 WHERE t.token_blake3 = ?1 AND t.revoked_at IS NULL",
                params![digest],
                |row| {
                    Ok(Actor {
                        id: row.get(0)?,
                        kind: row.get(1)?,
                        display_name: row.get(2)?,
                        oidc_sub: row.get(3)?,
                        created_at: row.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    /// Privacy enforcement: `private` items are visible only to their owner, their explicit assignee, or `system`.
    pub fn can_view(
        viewer: &Actor,
        owner_id: &str,
        visibility: Visibility,
        assignee_id: Option<&str>,
    ) -> bool {
        if visibility == Visibility::Shared || viewer.kind == "system" {
            return true;
        }
        if viewer.id == owner_id {
            return true;
        }
        if let Some(a) = assignee_id
            && viewer.id == a
        {
            return true;
        }
        false
    }

    /// Highest event id so far (0 when none). Pair with [`Self::events_after`] to find out which
    /// events a single operation recorded, so the REST layer can publish them over SSE.
    pub fn last_event_id(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT COALESCE(MAX(id), 0) FROM events", [], |r| r.get(0))?)
    }

    /// Events recorded by `actor_id` with id > `after`, oldest first.
    pub fn events_after(&self, after: i64, actor_id: &str) -> Result<Vec<EventRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, actor_id, event_kind, entity_type, entity_id, payload_json, created_at
             FROM events WHERE id > ?1 AND actor_id = ?2 ORDER BY id",
        )?;
        let rows = stmt
            .query_map(params![after, actor_id], |r| {
                let payload: String = r.get(5)?;
                Ok(EventRecord {
                    id: r.get(0)?,
                    actor_id: r.get(1)?,
                    event_kind: r.get(2)?,
                    entity_type: r.get(3)?,
                    entity_id: r.get(4)?,
                    payload: serde_json::from_str(&payload).unwrap_or(serde_json::Value::Null),
                    created_at: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn record_event(
        &self,
        actor_id: &str,
        event_kind: &str,
        entity_type: &str,
        entity_id: &str,
        payload: serde_json::Value,
    ) -> Result<EventRecord> {
        let ts = now_iso();
        let payload_str = serde_json::to_string(&payload)?;
        self.conn.execute(
            "INSERT INTO events (actor_id, event_kind, entity_type, entity_id, payload_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![actor_id, event_kind, entity_type, entity_id, payload_str, ts],
        )?;
        let id = self.conn.last_insert_rowid();
        let _ = self.write_bar_snapshots();
        Ok(EventRecord {
            id,
            actor_id: actor_id.to_string(),
            event_kind: event_kind.to_string(),
            entity_type: entity_type.to_string(),
            entity_id: entity_id.to_string(),
            payload,
            created_at: ts,
        })
    }

    /// Writes `bar-<actor>.json` AND `calendar-<actor>.ics` snapshots in place beside the SQLite file
    /// so the Omarchy `Tasks` panel and `Intemporel` bar calendar update instantaneously with zero polling.
    pub fn write_bar_snapshots(&self) -> Result<()> {
        let Some(ref dir) = self.snapshot_dir else {
            return Ok(());
        };
        for human in ["pierre-emil", "solveig"] {
            if let Some(actor) = self.get_actor(human)? {
                let summary = self.build_summary(&actor)?;
                let json = serde_json::to_string_pretty(&summary)?;
                std::fs::write(dir.join(format!("bar-{human}.json")), json)?;
                if let Ok(ics) = crate::caldav::build_icalendar_feed(self, &actor) {
                    let _ = std::fs::write(dir.join(format!("calendar-{human}.ics")), ics);
                }
            }
        }
        Ok(())
    }

    pub fn upsert_pillar(&self, p: &Pillar, body_md: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO pillars (id, code, title, domain, owner_id, visibility, body_md, vault_path, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
                code = excluded.code,
                title = excluded.title,
                domain = excluded.domain,
                owner_id = excluded.owner_id,
                visibility = excluded.visibility,
                body_md = excluded.body_md,
                vault_path = excluded.vault_path,
                updated_at = excluded.updated_at",
            params![
                p.id,
                p.code,
                p.title,
                p.domain,
                p.owner_id,
                p.visibility.as_str(),
                body_md,
                p.vault_path,
                p.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn upsert_goal(&self, g: &Goal, body_md: &str) -> Result<()> {
        let pillar_id = self.existing_id("pillars", g.pillar_id.as_deref())?;
        self.conn.execute(
            "INSERT INTO goals (id, pillar_id, title, status, status_detail, owner_id, visibility, target_date, body_md, vault_path, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(id) DO UPDATE SET
                pillar_id = COALESCE(excluded.pillar_id, goals.pillar_id),
                title = excluded.title,
                status = excluded.status,
                status_detail = excluded.status_detail,
                owner_id = excluded.owner_id,
                visibility = excluded.visibility,
                target_date = excluded.target_date,
                body_md = excluded.body_md,
                vault_path = excluded.vault_path,
                updated_at = excluded.updated_at",
            params![
                g.id,
                pillar_id,
                g.title,
                g.status.as_str(),
                g.status_detail,
                g.owner_id,
                g.visibility.as_str(),
                g.target_date,
                body_md,
                g.vault_path,
                g.created_at,
                g.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn upsert_contract(&self, c: &Contract, body_md: &str) -> Result<()> {
        let goal_id = self.existing_id("goals", c.goal_id.as_deref())?;
        self.conn.execute(
            "INSERT INTO contracts (id, goal_id, contract_type, title, status, status_detail, owner_id, visibility, deadline, body_md, vault_path, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(id) DO UPDATE SET
                goal_id = COALESCE(excluded.goal_id, contracts.goal_id),
                contract_type = excluded.contract_type,
                title = excluded.title,
                status = excluded.status,
                status_detail = excluded.status_detail,
                owner_id = excluded.owner_id,
                visibility = excluded.visibility,
                deadline = excluded.deadline,
                body_md = excluded.body_md,
                vault_path = excluded.vault_path,
                updated_at = excluded.updated_at",
            params![
                c.id,
                goal_id,
                c.contract_type,
                c.title,
                c.status.as_str(),
                c.status_detail,
                c.owner_id,
                c.visibility.as_str(),
                c.deadline,
                body_md,
                c.vault_path,
                c.created_at,
                c.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn upsert_project(&self, p: &Project, body_md: &str) -> Result<()> {
        let contract_id = self.existing_id("contracts", p.contract_id.as_deref())?;
        let goal_id = self.existing_id("goals", p.goal_id.as_deref())?;
        let pillar_id = self.existing_id("pillars", p.pillar_id.as_deref())?;
        let org_id = self.existing_id("orgs", p.org_id.as_deref())?;
        self.conn.execute(
            "INSERT INTO projects (id, contract_id, goal_id, pillar_id, title, status, status_detail, priority, owner_id, visibility, deadline, products_dir, storage_tier, body_md, vault_path, created_at, updated_at, org_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
             ON CONFLICT(id) DO UPDATE SET
                contract_id = COALESCE(excluded.contract_id, projects.contract_id),
                goal_id = COALESCE(excluded.goal_id, projects.goal_id),
                pillar_id = COALESCE(excluded.pillar_id, projects.pillar_id),
                title = excluded.title,
                status = excluded.status,
                status_detail = excluded.status_detail,
                priority = excluded.priority,
                owner_id = excluded.owner_id,
                visibility = excluded.visibility,
                deadline = excluded.deadline,
                products_dir = COALESCE(excluded.products_dir, projects.products_dir),
                body_md = excluded.body_md,
                vault_path = excluded.vault_path,
                org_id = COALESCE(excluded.org_id, projects.org_id),
                updated_at = excluded.updated_at",
            params![
                p.id,
                contract_id,
                goal_id,
                pillar_id,
                p.title,
                p.status.as_str(),
                p.status_detail,
                p.priority.as_str(),
                p.owner_id,
                p.visibility.as_str(),
                p.deadline,
                p.products_dir,
                p.storage_tier,
                body_md,
                p.vault_path,
                p.created_at,
                p.updated_at,
                org_id
            ],
        )?;
        Ok(())
    }

    pub fn list_projects(&self, viewer: &Actor) -> Result<Vec<Project>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, contract_id, goal_id, pillar_id, title, status, status_detail, priority,
                    owner_id, visibility, deadline, products_dir, storage_tier, vault_path, created_at, updated_at, org_id
             FROM projects
             ORDER BY CASE priority WHEN 'critical' THEN 0 WHEN 'high' THEN 1 WHEN 'medium' THEN 2 ELSE 3 END, title ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let status_s: String = row.get(5)?;
            let prio_s: String = row.get(7)?;
            let vis_s: String = row.get(9)?;
            Ok(Project {
                id: row.get(0)?,
                contract_id: row.get(1)?,
                goal_id: row.get(2)?,
                pillar_id: row.get(3)?,
                title: row.get(4)?,
                status: Status::from_str(&status_s).unwrap_or(Status::Active),
                status_detail: row.get(6)?,
                priority: Priority::from_str(&prio_s).unwrap_or(Priority::Medium),
                owner_id: row.get(8)?,
                visibility: Visibility::from_str(&vis_s).unwrap_or(Visibility::Shared),
                deadline: row.get(10)?,
                products_dir: row.get(11)?,
                storage_tier: row.get(12)?,
                vault_path: row.get(13)?,
                created_at: row.get(14)?,
                updated_at: row.get(15)?,
                org_id: row.get(16)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            let p = r?;
            if self.can_view_in_org(viewer, &p.owner_id, p.visibility, None, p.org_id.as_deref()) {
                out.push(p);
            }
        }
        Ok(out)
    }

    pub(crate) fn existing_id(
        &self,
        table: &str,
        candidate: Option<&str>,
    ) -> Result<Option<String>> {
        let Some(id) = candidate else {
            return Ok(None);
        };
        let sql = format!("SELECT id FROM {table} WHERE id = ?1");
        let found: Option<String> = self
            .conn
            .query_row(&sql, params![id], |r| r.get(0))
            .optional()?;
        Ok(found)
    }

    pub fn create_case(&self, actor: &Actor, input: NewCase) -> Result<(Case, EventRecord)> {
        let today = Utc::now().format("%Y-%m-%d").to_string();
        let id = match input.id {
            Some(explicit) if !explicit.trim().is_empty() => explicit,
            _ => format!("{today}-{}", slugify(&input.title)),
        };
        let ts = now_iso();
        let project_id = self.existing_id("projects", input.project_id.as_deref())?;
        let pillar_id = self.existing_id("pillars", input.pillar_id.as_deref())?;
        let inherited_org: Option<String> = if let Some(ref pid) = project_id {
            self.conn
                .query_row(
                    "SELECT org_id FROM projects WHERE id = ?1",
                    params![pid],
                    |r| r.get(0),
                )
                .optional()?
                .flatten()
        } else {
            None
        };
        let assignee_actor = self
            .get_actor(&input.assignee_id)?
            .ok_or_else(|| DbError::NotFound(format!("assignee '{}'", input.assignee_id)))?;
        let agent_state = if assignee_actor.kind == "agent" && input.status == Status::Active {
            AgentState::Queued
        } else {
            AgentState::Idle
        };

        self.conn.execute(
            "INSERT INTO cases (
                id, project_id, pillar_id, title, status, status_detail, priority,
                owner_id, assignee_id, visibility, agent_state, workflow_ref,
                planned_start, planned_end, due_at, estimated_minutes, body_md, created_at, updated_at, org_id
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
            params![
                id,
                project_id,
                pillar_id,
                input.title,
                input.status.as_str(),
                input.status_detail,
                input.priority.as_str(),
                input.owner_id,
                input.assignee_id,
                input.visibility.as_str(),
                agent_state.as_str(),
                input.workflow_ref,
                input.planned_start,
                input.planned_end,
                input.due_at,
                input.estimated_minutes,
                input.body_md,
                ts,
                ts,
                inherited_org
            ],
        )?;
        let case = self.get_case_unchecked(&id)?;
        let ev = self.record_event(
            &actor.id,
            "case.created",
            "case",
            &id,
            serde_json::json!({ "title": case.title, "assignee_id": case.assignee_id }),
        )?;
        Ok((case, ev))
    }

    pub fn upsert_imported_case(&self, c: &Case) -> Result<()> {
        let project_id = self.existing_id("projects", c.project_id.as_deref())?;
        let pillar_id = self.existing_id("pillars", c.pillar_id.as_deref())?;
        let org_id = self.existing_id("orgs", c.org_id.as_deref())?;
        self.conn.execute(
            "INSERT INTO cases (
                id, project_id, pillar_id, title, status, status_detail, priority,
                owner_id, assignee_id, visibility, agent_state, gate_prompt, workflow_ref,
                lock_session, lock_acquired_at, is_now, planned_start, planned_end, due_at,
                completed_at, estimated_minutes, body_md, vault_path, created_at, updated_at, org_id
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                ?8, ?9, ?10, ?11, ?12, ?13,
                ?14, ?15, ?16, ?17, ?18, ?19,
                ?20, ?21, ?22, ?23, ?24, ?25, ?26
             )
             ON CONFLICT(id) DO UPDATE SET
                project_id = COALESCE(excluded.project_id, cases.project_id),
                pillar_id = COALESCE(excluded.pillar_id, cases.pillar_id),
                title = excluded.title,
                status = excluded.status,
                status_detail = excluded.status_detail,
                priority = excluded.priority,
                owner_id = excluded.owner_id,
                visibility = excluded.visibility,
                due_at = COALESCE(excluded.due_at, cases.due_at),
                completed_at = CASE WHEN excluded.status = 'closed' THEN excluded.completed_at ELSE cases.completed_at END,
                body_md = excluded.body_md,
                vault_path = excluded.vault_path,
                org_id = COALESCE(excluded.org_id, cases.org_id),
                updated_at = excluded.updated_at",
            params![
                c.id,
                project_id,
                pillar_id,
                c.title,
                c.status.as_str(),
                c.status_detail,
                c.priority.as_str(),
                c.owner_id,
                c.assignee_id,
                c.visibility.as_str(),
                c.agent_state.as_str(),
                c.gate_prompt,
                c.workflow_ref,
                c.lock_session,
                c.lock_acquired_at,
                i64::from(c.is_now),
                c.planned_start,
                c.planned_end,
                c.due_at,
                c.completed_at,
                c.estimated_minutes,
                c.body_md,
                c.vault_path,
                c.created_at,
                c.updated_at,
                org_id
            ],
        )?;
        Ok(())
    }

    fn map_case_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Case> {
        let status_s: String = row.get(4)?;
        let prio_s: String = row.get(6)?;
        let vis_s: String = row.get(9)?;
        let agent_s: String = row.get(10)?;
        let is_now_i: i64 = row.get(15)?;
        Ok(Case {
            id: row.get(0)?,
            project_id: row.get(1)?,
            pillar_id: row.get(2)?,
            title: row.get(3)?,
            status: Status::from_str(&status_s).unwrap_or(Status::Active),
            status_detail: row.get(5)?,
            priority: Priority::from_str(&prio_s).unwrap_or(Priority::Medium),
            owner_id: row.get(7)?,
            assignee_id: row.get(8)?,
            visibility: Visibility::from_str(&vis_s).unwrap_or(Visibility::Shared),
            agent_state: AgentState::from_str(&agent_s).unwrap_or(AgentState::Idle),
            gate_prompt: row.get(11)?,
            workflow_ref: row.get(12)?,
            lock_session: row.get(13)?,
            lock_acquired_at: row.get(14)?,
            is_now: is_now_i != 0,
            planned_start: row.get(16)?,
            planned_end: row.get(17)?,
            due_at: row.get(18)?,
            completed_at: row.get(19)?,
            estimated_minutes: row.get(20)?,
            body_md: row.get(21)?,
            vault_path: row.get(22)?,
            created_at: row.get(23)?,
            updated_at: row.get(24)?,
            hermes_task_id: row.get(25)?,
            org_id: row.get(26)?,
            rank: row.get(27)?,
            not_before: row.get(28)?,
            waiting_on: row.get(29)?,
            waiting_since: row.get(30)?,
        })
    }

    const CASE_SELECT: &'static str = "
        SELECT id, project_id, pillar_id, title, status, status_detail, priority,
               owner_id, assignee_id, visibility, agent_state, gate_prompt, workflow_ref,
               lock_session, lock_acquired_at, is_now, planned_start, planned_end, due_at,
               completed_at, estimated_minutes, body_md, vault_path, created_at, updated_at,
               hermes_task_id, org_id, rank, not_before, waiting_on, waiting_since
        FROM cases
    ";

    pub(crate) fn get_case_unchecked(&self, id: &str) -> Result<Case> {
        let sql = format!("{} WHERE id = ?1", Self::CASE_SELECT);
        self.conn
            .query_row(&sql, params![id], Self::map_case_row)
            .optional()?
            .ok_or_else(|| anyhow::Error::new(DbError::NotFound(format!("case '{id}'"))))
    }

    pub fn get_case(&self, viewer: &Actor, id: &str) -> Result<Case> {
        let c = self.get_case_unchecked(id)?;
        if !self.can_view_in_org(
            viewer,
            &c.owner_id,
            c.visibility,
            Some(&c.assignee_id),
            c.org_id.as_deref(),
        ) {
            bail!(DbError::Forbidden(format!(
                "case '{id}' is private or outside viewer orgs"
            )));
        }
        Ok(c)
    }

    pub fn list_cases(&self, viewer: &Actor, filter: &CaseFilter) -> Result<Vec<Case>> {
        let sql = format!(
            "{} ORDER BY is_now DESC,
                CASE priority WHEN 'critical' THEN 0 WHEN 'high' THEN 1 WHEN 'medium' THEN 2 ELSE 3 END,
                updated_at DESC, title ASC",
            Self::CASE_SELECT
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], Self::map_case_row)?;
        let mut out = Vec::new();
        for r in rows {
            let c = r?;
            if !self.can_view_in_org(
                viewer,
                &c.owner_id,
                c.visibility,
                Some(&c.assignee_id),
                c.org_id.as_deref(),
            ) {
                continue;
            }
            if !filter.include_closed && filter.status.is_none() && c.status == Status::Closed {
                continue;
            }
            if let Some(st) = filter.status
                && c.status != st
            {
                continue;
            }
            if let Some(ref a) = filter.assignee_id
                && &c.assignee_id != a
            {
                continue;
            }
            if let Some(ref p) = filter.project_id
                && c.project_id.as_ref() != Some(p)
            {
                continue;
            }
            if let Some(ag) = filter.agent_state
                && c.agent_state != ag
            {
                continue;
            }
            out.push(c);
        }
        Ok(out)
    }

    /// Sets `case_id` as the single active "Now" item for `actor` (clearing previous `is_now` for that actor).
    pub fn set_now_case(&self, actor: &Actor, case_id: &str) -> Result<(Case, EventRecord)> {
        let existing = self.get_case(actor, case_id)?;
        if existing.status == Status::Closed {
            bail!(DbError::Conflict(format!(
                "cannot focus closed case '{case_id}'"
            )));
        }
        let ts = now_iso();
        self.conn.execute(
            "UPDATE cases SET is_now = 0, updated_at = ?1 WHERE assignee_id = ?2 AND is_now = 1",
            params![ts, actor.id],
        )?;
        self.conn.execute(
            "UPDATE cases SET is_now = 1, assignee_id = ?1, status = 'active', updated_at = ?2 WHERE id = ?3",
            params![actor.id, ts, case_id],
        )?;
        let updated = self.get_case_unchecked(case_id)?;
        let ev = self.record_event(
            &actor.id,
            "case.now_set",
            "case",
            case_id,
            serde_json::json!({ "title": updated.title }),
        )?;
        Ok((updated, ev))
    }

    /// Atomically locks a case for an agent/human session (`utvecklingsetapp` lock rule).
    pub fn claim_case(
        &self,
        actor: &Actor,
        case_id: &str,
        session_id: &str,
    ) -> Result<(Case, EventRecord)> {
        let current = self.get_case(actor, case_id)?;
        if current.status == Status::Closed {
            bail!(DbError::Conflict(format!(
                "case '{case_id}' is already closed"
            )));
        }
        if let Some(ref holder) = current.lock_session
            && holder != session_id
        {
            bail!(DbError::Conflict(format!(
                "case '{case_id}' is already locked by session '{holder}'"
            )));
        }
        let ts = now_iso();
        let agent_state = if actor.kind == "agent" {
            AgentState::Running
        } else {
            AgentState::Idle
        };
        let detail = format!("{session_id} ({})", actor.id);
        let changed = self.conn.execute(
            "UPDATE cases
             SET lock_session = ?1,
                 lock_acquired_at = ?2,
                 assignee_id = ?3,
                 status = 'active',
                 status_detail = ?4,
                 agent_state = ?5,
                 updated_at = ?2
             WHERE id = ?6 AND (lock_session IS NULL OR lock_session = ?1)",
            params![
                session_id,
                ts,
                actor.id,
                detail,
                agent_state.as_str(),
                case_id
            ],
        )?;
        if changed == 0 {
            bail!(DbError::Conflict(format!(
                "case '{case_id}' lock race lost"
            )));
        }
        let updated = self.get_case_unchecked(case_id)?;
        let ev = self.record_event(
            &actor.id,
            "case.claimed",
            "case",
            case_id,
            serde_json::json!({ "session_id": session_id, "title": updated.title }),
        )?;
        Ok((updated, ev))
    }

    /// Agent hits a human decision gate: moves case to `blocked` + `blocked_on_human` and hands ball to `human_owner`.
    pub fn open_human_gate(
        &self,
        actor: &Actor,
        case_id: &str,
        prompt: &str,
        target_human: Option<&str>,
    ) -> Result<(Case, EventRecord)> {
        let current = self.get_case(actor, case_id)?;
        let human_id = target_human.unwrap_or(&current.owner_id);
        let ts = now_iso();
        self.conn.execute(
            "UPDATE cases
             SET status = 'blocked',
                 status_detail = ?1,
                 agent_state = 'blocked_on_human',
                 gate_prompt = ?1,
                 assignee_id = ?2,
                 lock_session = NULL,
                 lock_acquired_at = NULL,
                 updated_at = ?3
             WHERE id = ?4",
            params![prompt, human_id, ts, case_id],
        )?;
        let updated = self.get_case_unchecked(case_id)?;
        let ev = self.record_event(
            &actor.id,
            "case.gate_opened",
            "case",
            case_id,
            serde_json::json!({
                "title": updated.title,
                "gate_prompt": prompt,
                "target_human": human_id
            }),
        )?;
        Ok((updated, ev))
    }

    /// Human resolves an open gate, handing the case back to `next_assignee` (default `hermes`).
    pub fn resolve_human_gate(
        &self,
        actor: &Actor,
        case_id: &str,
        decision: &str,
        next_assignee: &str,
    ) -> Result<(Case, EventRecord)> {
        let _ = self.get_case(actor, case_id)?;
        let target = self
            .get_actor(next_assignee)?
            .ok_or_else(|| DbError::NotFound(format!("actor '{next_assignee}'")))?;
        let next_agent_state = if target.kind == "agent" {
            AgentState::Queued
        } else {
            AgentState::Idle
        };
        let ts = now_iso();
        let detail = format!("Gate resolved by {}: {decision}", actor.id);
        self.conn.execute(
            "UPDATE cases
             SET status = 'active',
                 status_detail = ?1,
                 agent_state = ?2,
                 gate_prompt = NULL,
                 assignee_id = ?3,
                 updated_at = ?4
             WHERE id = ?5",
            params![
                detail,
                next_agent_state.as_str(),
                next_assignee,
                ts,
                case_id
            ],
        )?;
        let updated = self.get_case_unchecked(case_id)?;
        let ev = self.record_event(
            &actor.id,
            "case.gate_resolved",
            "case",
            case_id,
            serde_json::json!({
                "title": updated.title,
                "decision": decision,
                "next_assignee": next_assignee
            }),
        )?;
        Ok((updated, ev))
    }

    pub fn close_case(
        &self,
        actor: &Actor,
        case_id: &str,
        outcome_detail: &str,
    ) -> Result<(Case, EventRecord)> {
        let _ = self.get_case(actor, case_id)?;
        let ts = now_iso();
        self.conn.execute(
            "UPDATE cases
             SET status = 'closed',
                 status_detail = ?1,
                 agent_state = 'done',
                 gate_prompt = NULL,
                 lock_session = NULL,
                 lock_acquired_at = NULL,
                 is_now = 0,
                 completed_at = ?2,
                 updated_at = ?2
             WHERE id = ?3",
            params![outcome_detail, ts, case_id],
        )?;
        let updated = self.get_case_unchecked(case_id)?;
        let ev = self.record_event(
            &actor.id,
            "case.closed",
            "case",
            case_id,
            serde_json::json!({ "title": updated.title, "outcome": outcome_detail }),
        )?;
        Ok((updated, ev))
    }

    pub fn upsert_task(&self, t: &Task) -> Result<()> {
        self.conn.execute(
            "INSERT INTO case_checklists (
                id, case_id, project_id, title, done, assignee_id, is_now,
                planned_start, planned_end, due_at, completed_at, sort_order, ooda_doc_id,
                created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             ON CONFLICT(id) DO UPDATE SET
                title = excluded.title,
                done = excluded.done,
                completed_at = COALESCE(excluded.completed_at, case_checklists.completed_at),
                sort_order = excluded.sort_order,
                updated_at = excluded.updated_at",
            params![
                t.id,
                t.case_id,
                t.project_id,
                t.title,
                i64::from(t.done),
                t.assignee_id,
                i64::from(t.is_now),
                t.planned_start,
                t.planned_end,
                t.due_at,
                t.completed_at,
                t.sort_order,
                t.ooda_doc_id,
                t.created_at,
                t.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn add_task(
        &self,
        actor: &Actor,
        case_id: Option<&str>,
        project_id: Option<&str>,
        title: &str,
        assignee_id: &str,
    ) -> Result<(Task, EventRecord)> {
        if let Some(cid) = case_id {
            let _ = self.get_case(actor, cid)?;
        }
        let ts = now_iso();
        let mut rnd = [0u8; 4];
        OsRng.fill_bytes(&mut rnd);
        let id = format!(
            "tsk_{}_{:02x}{:02x}{:02x}{:02x}",
            slugify(title).chars().take(24).collect::<String>(),
            rnd[0],
            rnd[1],
            rnd[2],
            rnd[3]
        );
        let task = Task {
            id: id.clone(),
            case_id: case_id.map(str::to_string),
            project_id: project_id.map(str::to_string),
            title: title.to_string(),
            done: false,
            assignee_id: assignee_id.to_string(),
            is_now: false,
            planned_start: None,
            planned_end: None,
            due_at: None,
            completed_at: None,
            sort_order: 0,
            ooda_doc_id: None,
            created_at: ts.clone(),
            updated_at: ts,
        };
        self.upsert_task(&task)?;
        let ev = self.record_event(
            &actor.id,
            "task.created",
            "task",
            &id,
            serde_json::json!({ "title": title, "case_id": case_id }),
        )?;
        Ok((task, ev))
    }

    fn map_task_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
        let done_i: i64 = row.get(4)?;
        let now_i: i64 = row.get(6)?;
        Ok(Task {
            id: row.get(0)?,
            case_id: row.get(1)?,
            project_id: row.get(2)?,
            title: row.get(3)?,
            done: done_i != 0,
            assignee_id: row.get(5)?,
            is_now: now_i != 0,
            planned_start: row.get(7)?,
            planned_end: row.get(8)?,
            due_at: row.get(9)?,
            completed_at: row.get(10)?,
            sort_order: row.get(11)?,
            ooda_doc_id: row.get(12)?,
            created_at: row.get(13)?,
            updated_at: row.get(14)?,
        })
    }

    pub fn list_tasks_for_case(&self, viewer: &Actor, case_id: &str) -> Result<Vec<Task>> {
        let _ = self.get_case(viewer, case_id)?;
        let mut stmt = self.conn.prepare(
            "SELECT id, case_id, project_id, title, done, assignee_id, is_now,
                    planned_start, planned_end, due_at, completed_at, sort_order, ooda_doc_id,
                    created_at, updated_at
             FROM case_checklists
             WHERE case_id = ?1
             ORDER BY sort_order ASC, created_at ASC",
        )?;
        let rows = stmt.query_map(params![case_id], Self::map_task_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn list_open_ooda_tasks(&self) -> Result<Vec<Task>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, case_id, project_id, title, done, assignee_id, is_now,
                    planned_start, planned_end, due_at, completed_at, sort_order, ooda_doc_id,
                    created_at, updated_at
             FROM case_checklists
             WHERE ooda_doc_id IS NOT NULL AND done = 0
             ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], Self::map_task_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn toggle_task(&self, actor: &Actor, task_id: &str) -> Result<(Task, EventRecord)> {
        let current: Task = self
            .conn
            .query_row(
                "SELECT id, case_id, project_id, title, done, assignee_id, is_now,
                        planned_start, planned_end, due_at, completed_at, sort_order, ooda_doc_id,
                        created_at, updated_at
                 FROM case_checklists WHERE id = ?1",
                params![task_id],
                Self::map_task_row,
            )
            .optional()?
            .ok_or_else(|| DbError::NotFound(format!("task '{task_id}'")))?;

        if let Some(ref cid) = current.case_id {
            let _ = self.get_case(actor, cid)?;
        }

        let new_done = !current.done;
        let ts = now_iso();
        let completed_at = if new_done { Some(ts.clone()) } else { None };
        self.conn.execute(
            "UPDATE case_checklists SET done = ?1, completed_at = ?2, updated_at = ?3 WHERE id = ?4",
            params![i64::from(new_done), completed_at, ts, task_id],
        )?;
        let updated: Task = self.conn.query_row(
            "SELECT id, case_id, project_id, title, done, assignee_id, is_now,
                    planned_start, planned_end, due_at, completed_at, sort_order, ooda_doc_id,
                    created_at, updated_at
             FROM case_checklists WHERE id = ?1",
            params![task_id],
            Self::map_task_row,
        )?;
        let ev = self.record_event(
            &actor.id,
            "task.toggled",
            "task",
            task_id,
            serde_json::json!({ "title": updated.title, "done": updated.done }),
        )?;
        Ok((updated, ev))
    }

    /// Builds the single-request dashboard/bar payload for `viewer`.
    pub fn build_summary(&self, viewer: &Actor) -> Result<SummaryPayload> {
        let all_open = self.list_cases(viewer, &CaseFilter::default())?;
        let (queue, queue_items) = self.lane_summaries_at(viewer, chrono::Local::now())?;
        // Focus: the explicit `is_now` case, else the top ready case of the queue
        // (lanes arbete -> liv, queue order) that is active and assigned to the viewer.
        let now_case = all_open
            .iter()
            .find(|c| c.is_now && c.assignee_id == viewer.id)
            .cloned()
            .or_else(|| {
                queue_items
                    .iter()
                    .find(|i| {
                        i.state == crate::queue::QueueState::Redo
                            && i.status == "active"
                            && i.assignee_id == viewer.id
                    })
                    .and_then(|i| all_open.iter().find(|c| c.id == i.id).cloned())
            });

        let now_case_tasks = if let Some(ref nc) = now_case {
            self.list_tasks_for_case(viewer, &nc.id)?
        } else {
            Vec::new()
        };

        let today_prefix = Utc::now().format("%Y-%m-%d").to_string();
        let human_gates = all_open
            .iter()
            .filter(|c| c.agent_state == AgentState::BlockedOnHuman)
            .cloned()
            .collect();
        let active_agent_runs = all_open
            .iter()
            .filter(|c| c.agent_state == AgentState::Running || c.agent_state == AgentState::Queued)
            .cloned()
            .collect();
        let today_scheduled_cases = all_open
            .iter()
            .filter(|c| {
                c.planned_start
                    .as_deref()
                    .is_some_and(|s| s.starts_with(&today_prefix))
                    || c.due_at
                        .as_deref()
                        .is_some_and(|d| d.starts_with(&today_prefix))
            })
            .cloned()
            .collect();

        // Only documents the viewer may see are counted (E10a §1.3).
        let mut doc_health = DocHealthCounts::default();
        for d in self.list_documents_for(viewer, None)? {
            doc_health.total += 1;
            match d.freshness_state {
                FreshnessState::Fresh => doc_health.fresh += 1,
                FreshnessState::Stale => doc_health.stale += 1,
                FreshnessState::Missing => doc_health.missing += 1,
            }
        }

        let active_cases_preview: Vec<Case> = all_open
            .iter()
            .filter(|c| c.status != Status::Parked)
            .take(40)
            .cloned()
            .collect();
        let unread_notifications = self.list_unread_notifications(viewer).unwrap_or_default();
        let unread_notifications_count = unread_notifications.len();
        let hermes_cards = self.read_hermes1_cards_for_viewer(viewer);
        let (meet_from, meet_to) = local_day_window(chrono::Local::now(), 2);
        let upcoming_meetings = self
            .list_calendar_events_between(&viewer.id, meet_from, meet_to)
            .unwrap_or_default()
            .into_iter()
            // Mirrors of our own pushed cases are already represented as cases.
            .filter(|ev| ev.koherent_case_id.is_none())
            .collect();

        Ok(SummaryPayload {
            upcoming_meetings,
            actor_id: viewer.id.clone(),
            now_case,
            now_case_tasks,
            open_cases_count: all_open
                .iter()
                .filter(|c| {
                    c.status != Status::Parked
                        && (c.assignee_id == viewer.id || c.owner_id == viewer.id)
                })
                .count(),
            human_gates,
            active_agent_runs,
            today_scheduled_cases,
            doc_health,
            active_cases_preview,
            unread_notifications,
            unread_notifications_count,
            hermes_cards,
            queue,
        })
    }

    pub fn upsert_calendar_event(&self, ev: &CalendarEvent) -> Result<()> {
        self.conn.execute(
            "INSERT INTO calendar_events (
                id, actor_id, source, account, calendar_id, external_id, koherent_case_id,
                title, description, location, start_at, end_at, all_day, status, html_link, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
             ON CONFLICT(source, account, calendar_id, external_id) DO UPDATE SET
                actor_id = excluded.actor_id,
                koherent_case_id = excluded.koherent_case_id,
                title = excluded.title,
                description = excluded.description,
                location = excluded.location,
                start_at = excluded.start_at,
                end_at = excluded.end_at,
                all_day = excluded.all_day,
                status = excluded.status,
                html_link = excluded.html_link,
                updated_at = excluded.updated_at",
            params![
                ev.id,
                ev.actor_id,
                ev.source,
                ev.account,
                ev.calendar_id,
                ev.external_id,
                ev.koherent_case_id,
                ev.title,
                ev.description,
                ev.location,
                ev.start_at,
                ev.end_at,
                if ev.all_day { 1 } else { 0 },
                ev.status,
                ev.html_link,
                ev.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn prune_calendar_events_in_window(
        &self,
        actor_id: &str,
        account: &str,
        calendar_id: &str,
        window_start: &str,
        window_end: &str,
        keep_external_ids: &[String],
    ) -> Result<usize> {
        let mut stmt = self.conn.prepare(
            "SELECT id, external_id FROM calendar_events
             WHERE actor_id = ?1 AND source = 'gcal' AND account = ?2 AND calendar_id = ?3
               AND start_at >= ?4 AND start_at <= ?5",
        )?;
        let rows: Vec<(String, String)> = stmt
            .query_map(
                params![actor_id, account, calendar_id, window_start, window_end],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut deleted = 0usize;
        for (id, ext_id) in rows {
            if !keep_external_ids.iter().any(|k| k == &ext_id) {
                self.conn
                    .execute("DELETE FROM calendar_events WHERE id = ?1", params![id])?;
                deleted += 1;
            }
        }
        Ok(deleted)
    }

    pub fn list_calendar_events(&self, actor_id: &str) -> Result<Vec<CalendarEvent>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, actor_id, source, account, calendar_id, external_id, koherent_case_id,
                    title, description, location, start_at, end_at, all_day, status, html_link, updated_at
             FROM calendar_events
             WHERE actor_id = ?1 AND status != 'cancelled'
             ORDER BY start_at ASC",
        )?;
        let rows = stmt
            .query_map(params![actor_id], |r| {
                Ok(CalendarEvent {
                    id: r.get(0)?,
                    actor_id: r.get(1)?,
                    source: r.get(2)?,
                    account: r.get(3)?,
                    calendar_id: r.get(4)?,
                    external_id: r.get(5)?,
                    koherent_case_id: r.get(6)?,
                    title: r.get(7)?,
                    description: r.get(8)?,
                    location: r.get(9)?,
                    start_at: r.get(10)?,
                    end_at: r.get(11)?,
                    all_day: r.get::<_, i64>(12)? != 0,
                    status: r.get(13)?,
                    html_link: r.get(14)?,
                    updated_at: r.get(15)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_gcal_push_mappings(&self, account: &str) -> Result<Vec<GcalPushMapping>> {
        let mut stmt = self.conn.prepare(
            "SELECT case_id, account, calendar_id, google_event_id, content_hash, updated_at
             FROM gcal_push_map
             WHERE account = ?1",
        )?;
        let rows = stmt
            .query_map(params![account], |r| {
                Ok(GcalPushMapping {
                    case_id: r.get(0)?,
                    account: r.get(1)?,
                    calendar_id: r.get(2)?,
                    google_event_id: r.get(3)?,
                    content_hash: r.get(4)?,
                    updated_at: r.get(5)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn upsert_gcal_push_mapping(&self, m: &GcalPushMapping) -> Result<()> {
        self.conn.execute(
            "INSERT INTO gcal_push_map (case_id, account, calendar_id, google_event_id, content_hash, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(case_id, account) DO UPDATE SET
                calendar_id = excluded.calendar_id,
                google_event_id = excluded.google_event_id,
                content_hash = excluded.content_hash,
                updated_at = excluded.updated_at",
            params![
                m.case_id,
                m.account,
                m.calendar_id,
                m.google_event_id,
                m.content_hash,
                m.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn delete_gcal_push_mapping(&self, case_id: &str, account: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM gcal_push_map WHERE case_id = ?1 AND account = ?2",
            params![case_id, account],
        )?;
        Ok(())
    }
}

/// Parse a calendar timestamp: RFC 3339 instant, or a bare `YYYY-MM-DD` date
/// (interpreted as local midnight, as Google all-day events are).
pub fn parse_calendar_instant(raw: &str) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    use chrono::TimeZone;
    let s = raw.trim();
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(dt);
    }
    let date = chrono::NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d").ok()?;
    chrono::Local
        .from_local_datetime(&date.and_hms_opt(0, 0, 0)?)
        .earliest()
        .map(|d| d.fixed_offset())
}

/// `[local midnight of `now`'s day, + `days` days)` as absolute instants.
pub fn local_day_window(
    now: chrono::DateTime<chrono::Local>,
    days: i64,
) -> (
    chrono::DateTime<chrono::FixedOffset>,
    chrono::DateTime<chrono::FixedOffset>,
) {
    use chrono::TimeZone;
    let start_date = now.date_naive();
    let end_date = start_date + chrono::Duration::days(days.max(1));
    let to_local = |d: chrono::NaiveDate| {
        chrono::Local
            .from_local_datetime(&d.and_hms_opt(0, 0, 0).expect("midnight is valid"))
            .earliest()
            .map(|x| x.fixed_offset())
            .unwrap_or_else(|| now.fixed_offset())
    };
    (to_local(start_date), to_local(end_date))
}

impl CalendarEvent {
    /// True when the event overlaps the half-open window `[from, to)`.
    /// Compares parsed instants, never raw strings (Google mixes dates and offsets).
    pub fn overlaps(
        &self,
        from: chrono::DateTime<chrono::FixedOffset>,
        to: chrono::DateTime<chrono::FixedOffset>,
    ) -> bool {
        let Some(start) = parse_calendar_instant(&self.start_at) else {
            return false;
        };
        let end = parse_calendar_instant(&self.end_at).unwrap_or(start);
        if end <= start {
            return start >= from && start < to;
        }
        start < to && end > from
    }
}

impl Database {
    /// Synced external events overlapping `[from, to)`, sorted by start instant.
    pub fn list_calendar_events_between(
        &self,
        actor_id: &str,
        from: chrono::DateTime<chrono::FixedOffset>,
        to: chrono::DateTime<chrono::FixedOffset>,
    ) -> Result<Vec<CalendarEvent>> {
        let mut evs: Vec<CalendarEvent> = self
            .list_calendar_events(actor_id)?
            .into_iter()
            .filter(|ev| ev.overlaps(from, to))
            .collect();
        evs.sort_by_key(|ev| parse_calendar_instant(&ev.start_at));
        Ok(evs)
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CalendarEvent {
    pub id: String,
    pub actor_id: String,
    pub source: String,
    pub account: String,
    pub calendar_id: String,
    pub external_id: String,
    pub koherent_case_id: Option<String>,
    pub title: String,
    pub description: String,
    pub location: String,
    pub start_at: String,
    pub end_at: String,
    pub all_day: bool,
    pub status: String,
    pub html_link: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GcalPushMapping {
    pub case_id: String,
    pub account: String,
    pub calendar_id: String,
    pub google_event_id: String,
    pub content_hash: String,
    pub updated_at: String,
}

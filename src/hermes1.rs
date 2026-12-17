use crate::db::{Database, DbError, now_iso};
use crate::models::{
    Actor, AgentState, ArchivistExitReport, Case, CaseFilter, EventRecord, HermesCardSummary,
    HermesSyncReport, NewCase, NewNotification, Priority, Status, Visibility,
};
use anyhow::{Context, Result};
use chrono::Utc;
use rand::RngCore;
use rand::rngs::OsRng;
use rusqlite::{Connection, OptionalExtension, params};
use std::path::{Path, PathBuf};

/// Resolves the canonical Hermes 1.0 Kanban DB path.
/// In the Unified Architecture (`koherent.db` = `HERMES_KANBAN_DB`), this defaults to
/// `~/.local/share/koherent/koherent.db` unless explicitly overridden.
pub fn default_hermes_kanban_db() -> PathBuf {
    for var in ["HERMES_KANBAN_DB", "KOHERENT_HERMES_KANBAN_DB"] {
        if let Ok(explicit) = std::env::var(var)
            && !explicit.trim().is_empty()
        {
            return PathBuf::from(explicit);
        }
    }
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("/home/pierre-emil/.local/share"));
    base.join("koherent/koherent.db")
}

pub(crate) fn open_or_init_hermes1_db(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(path)
        .with_context(|| format!("failed opening Hermes 1.0 kanban.db at {}", path.display()))?;
    conn.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        PRAGMA busy_timeout = 120000;

        CREATE TABLE IF NOT EXISTS tasks (
            id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            body TEXT,
            assignee TEXT,
            status TEXT NOT NULL,
            priority INTEGER DEFAULT 0,
            created_by TEXT,
            created_at INTEGER NOT NULL,
            started_at INTEGER,
            completed_at INTEGER,
            workspace_kind TEXT NOT NULL DEFAULT 'scratch',
            workspace_path TEXT,
            branch_name TEXT,
            project_id TEXT,
            claim_lock TEXT,
            claim_expires INTEGER,
            tenant TEXT,
            result TEXT,
            idempotency_key TEXT,
            consecutive_failures INTEGER NOT NULL DEFAULT 0,
            worker_pid INTEGER,
            worker_started_at INTEGER,
            last_failure_error TEXT,
            max_runtime_seconds INTEGER,
            last_heartbeat_at INTEGER,
            current_run_id INTEGER,
            workflow_template_id TEXT,
            current_step_key TEXT,
            skills TEXT,
            model_override TEXT,
            provider_override TEXT,
            reasoning_effort TEXT,
            max_retries INTEGER,
            goal_mode INTEGER NOT NULL DEFAULT 0,
            goal_max_turns INTEGER,
            completion_contract TEXT,
            session_id TEXT,
            block_kind TEXT,
            block_recurrences INTEGER NOT NULL DEFAULT 0,
            scheduled_until INTEGER,
            case_id TEXT,
            ooda_doc_id TEXT
        );

        CREATE TABLE IF NOT EXISTS task_comments (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            task_id TEXT NOT NULL,
            author TEXT NOT NULL,
            body TEXT NOT NULL,
            created_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS task_events (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            task_id TEXT NOT NULL,
            run_id INTEGER,
            kind TEXT NOT NULL,
            payload TEXT,
            created_at INTEGER NOT NULL
        );
        ",
    )?;
    Ok(conn)
}

pub(crate) fn new_hermes_card_id() -> String {
    let mut rnd = [0u8; 4];
    OsRng.fill_bytes(&mut rnd);
    format!(
        "hk_{:02x}{:02x}{:02x}{:02x}",
        rnd[0], rnd[1], rnd[2], rnd[3]
    )
}

pub(crate) fn hermes_priority_int(p: Priority) -> i64 {
    match p {
        Priority::Critical => 30,
        Priority::High => 20,
        Priority::Medium => 10,
        Priority::Low => 0,
    }
}

/// Text a human sees for a blocked/failed Hermes 1.0 card.
///
/// A `kanban_block` reason (the structured ask: `Subject/Need/Why/How to reply`) wins over the
/// latest comment, which is usually a long run report that buries the question. Only a card that
/// is `blocked` right now uses its latest `blocked` event; a `failed` card falls back to the
/// comment, result or error as before.
pub fn gate_prompt_for_card(
    card_id: &str,
    status: &str,
    block_payload: Option<&str>,
    latest_comment: Option<&str>,
    result: Option<&str>,
    last_error: Option<&str>,
) -> String {
    let reason = if status == "blocked" {
        block_payload
            .and_then(|p| serde_json::from_str::<serde_json::Value>(p).ok())
            .and_then(|v| {
                let reason = v
                    .get("reason")
                    .and_then(|r| r.as_str())
                    .map(|r| r.trim().to_string())
                    .filter(|r| !r.is_empty())?;
                let needs_input = v.get("kind").and_then(|k| k.as_str()) == Some("needs_input");
                Some(if needs_input && !has_ask_fields(&reason) {
                    // A free-text question ("Svara 1, 2 eller 3 …") is still a question: tag it
                    // so the Tasks panel shows the answer field instead of an Approve button.
                    format!("Need: {reason}")
                } else {
                    reason
                })
            })
    } else {
        None
    };
    reason
        .or_else(|| latest_comment.map(str::to_string))
        .or_else(|| result.map(str::to_string))
        .or_else(|| last_error.map(str::to_string))
        .unwrap_or_else(|| format!("Hermes 1.0 card {card_id} is {status}"))
}

/// True when a block reason already carries the structured-ask lines the panel parses.
fn has_ask_fields(reason: &str) -> bool {
    reason.lines().any(|l| {
        let l = l.trim_start().to_ascii_lowercase();
        l.starts_with("need:") || l.starts_with("how to reply:")
    })
}

fn query_cards_from_conn(conn: &Connection) -> Vec<(HermesCardSummary, Option<String>)> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT t.id, t.title, t.status, COALESCE(t.assignee, 'default'), t.block_kind,
                (SELECT c.body FROM task_comments c WHERE c.task_id = t.id ORDER BY c.created_at DESC LIMIT 1),
                t.idempotency_key, t.tenant
         FROM tasks t
         WHERE t.status NOT IN ('archived')
         ORDER BY CASE t.status
             WHEN 'blocked' THEN 0
             WHEN 'review' THEN 1
             WHEN 'running' THEN 2
             WHEN 'ready' THEN 3
             ELSE 4
         END, t.created_at DESC
         LIMIT 25",
    ) else {
        return Vec::new();
    };

    let Ok(rows) = stmt.query_map([], |row| {
        let idem: Option<String> = row.get(6)?;
        let koh_id = idem
            .as_deref()
            .and_then(|s| s.strip_prefix("koherent:"))
            .map(str::to_string);
        let tenant: Option<String> = row.get(7)?;
        Ok((
            HermesCardSummary {
                id: row.get(0)?,
                title: row.get(1)?,
                status: row.get(2)?,
                assignee: row.get(3)?,
                block_kind: row.get(4)?,
                latest_comment: row.get(5)?,
                koherent_case_id: koh_id,
            },
            tenant,
        ))
    }) else {
        return Vec::new();
    };

    rows.filter_map(|r| r.ok()).collect()
}

/// Fast read-only snapshot of active Hermes 1.0 cards from an external `kanban.db` path.
pub fn read_hermes1_cards_snapshot(hermes_db_path: &Path) -> Vec<HermesCardSummary> {
    if !hermes_db_path.is_file() {
        return Vec::new();
    }
    let Ok(conn) = Connection::open(hermes_db_path) else {
        return Vec::new();
    };
    let _ = conn.execute_batch("PRAGMA busy_timeout = 1000;");
    query_cards_from_conn(&conn)
        .into_iter()
        .map(|(c, _)| c)
        .collect()
}

/// `(task id, status, case_id, ooda_doc_id, result)` row inspected by the archivist exit hook.
type ExitRow = (
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
);

impl Database {
    /// Checks whether `other_path` points to the exact same SQLite file as `self.conn`.
    fn is_unified_db_path(&self, other_path: &Path) -> bool {
        let Some(ref dir) = self.snapshot_dir else {
            return false;
        };
        let self_db = dir.join("koherent.db");
        match (
            std::fs::canonicalize(&self_db),
            std::fs::canonicalize(other_path),
        ) {
            (Ok(a), Ok(b)) => a == b,
            _ => self_db == other_path,
        }
    }

    /// Reads active Hermes 1.0 cards directly from the unified `koherent.db` WAL database,
    /// enforcing multi-tenant `orgs.members` NDA fencing for human viewers!
    pub fn read_hermes1_cards_for_viewer(&self, viewer: &Actor) -> Vec<HermesCardSummary> {
        query_cards_from_conn(&self.conn)
            .into_iter()
            .filter(|(_, tenant)| {
                if viewer.kind != "human" {
                    return true;
                }
                let Some(t) = tenant.as_deref() else {
                    return true;
                };
                self.get_org(t)
                    .ok()
                    .flatten()
                    .map(|org| org.members.iter().any(|m| m == &viewer.id))
                    .unwrap_or(true)
            })
            .map(|(card, _)| card)
            .collect()
    }

    /// Dispatches a Koherent case into Hermes 1.0 `tasks` (directly inside `koherent.db` when unified,
    /// or to an explicit external `kanban.db` path) as a `--goal` card with `idempotency_key = koherent:<case_id>`.
    pub fn dispatch_case_to_hermes1(
        &self,
        actor: &Actor,
        case_id: &str,
        hermes_db_path: &Path,
        hermes_profile: &str,
    ) -> Result<String> {
        let unified = self.is_unified_db_path(hermes_db_path);
        let ext_conn = if unified {
            None
        } else {
            Some(open_or_init_hermes1_db(hermes_db_path)?)
        };
        let hconn: &Connection = ext_conn.as_ref().unwrap_or(&self.conn);
        self.dispatch_case_on_conn(actor, case_id, hconn, hermes_profile, unified)
    }

    /// Direct unified-DB dispatch (zero external path needed).
    pub fn dispatch_case_unified(
        &self,
        actor: &Actor,
        case_id: &str,
        hermes_profile: &str,
    ) -> Result<String> {
        self.dispatch_case_on_conn(actor, case_id, &self.conn, hermes_profile, true)
    }

    fn dispatch_case_on_conn(
        &self,
        actor: &Actor,
        case_id: &str,
        hconn: &Connection,
        hermes_profile: &str,
        unified: bool,
    ) -> Result<String> {
        let case = self.get_case(actor, case_id)?;
        let idem_key = format!("koherent:{}", case.id);

        let existing_hid: Option<String> = hconn
            .query_row(
                "SELECT id FROM tasks WHERE idempotency_key = ?1 AND status != 'archived' ORDER BY created_at DESC LIMIT 1",
                params![idem_key],
                |r| r.get(0),
            )
            .optional()?;

        let epoch = Utc::now().timestamp();
        let hermes_id = if let Some(hid) = existing_hid {
            hconn.execute(
                "UPDATE tasks SET status = CASE WHEN status IN ('blocked','done','failed','todo','triage') THEN 'ready' ELSE status END
                 WHERE id = ?1",
                params![hid],
            )?;
            hid
        } else {
            let hid = new_hermes_card_id();
            let (ws_kind, ws_path) = if let Some(ref pid) = case.project_id
                && let Ok(proj) = self.get_project(actor, pid)
                && let Some(ref pdir) = proj.products_dir
                && Path::new(pdir).is_dir()
            {
                ("dir", Some(pdir.clone()))
            } else {
                ("scratch", None)
            };

            let checklist = self.list_tasks_for_case(actor, case_id).unwrap_or_default();
            let review_line = if matches!(case.priority, Priority::Critical | Priority::High) {
                "Reviews: critic\n"
            } else {
                ""
            };
            let is_git_ws = ws_path
                .as_deref()
                .is_some_and(|p| Path::new(p).join(".git").exists());
            let gate_line = if is_git_ws {
                "Gate: required\n"
            } else {
                "Gate: none\n"
            };
            let mut full_body = format!(
                "{review_line}{gate_line}Koherent Case ID: `{}`\nOwner: @{}\n\n{}",
                case.id, case.owner_id, case.body_md
            );
            if !checklist.is_empty() {
                full_body.push_str("\n\n## Checklist\n");
                for t in checklist {
                    full_body.push_str(&format!(
                        "- [{}] {}\n",
                        if t.done { "x" } else { " " },
                        t.title
                    ));
                }
            }

            if unified {
                hconn.execute(
                    "INSERT INTO tasks (
                        id, title, body, assignee, status, priority, created_by, created_at,
                        workspace_kind, workspace_path, project_id, tenant, idempotency_key,
                        skills, goal_mode, case_id
                     ) VALUES (?1, ?2, ?3, ?4, 'ready', ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, '[\"koherent\"]', 1, ?13)",
                    params![
                        hid,
                        case.title,
                        full_body,
                        hermes_profile,
                        hermes_priority_int(case.priority),
                        actor.id,
                        epoch,
                        ws_kind,
                        ws_path,
                        case.project_id,
                        case.org_id,
                        idem_key,
                        case.id
                    ],
                )?;
            } else {
                hconn.execute(
                    "INSERT INTO tasks (
                        id, title, body, assignee, status, priority, created_by, created_at,
                        workspace_kind, workspace_path, project_id, tenant, idempotency_key,
                        skills, goal_mode
                     ) VALUES (?1, ?2, ?3, ?4, 'ready', ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, '[\"koherent\"]', 1)",
                    params![
                        hid,
                        case.title,
                        full_body,
                        hermes_profile,
                        hermes_priority_int(case.priority),
                        actor.id,
                        epoch,
                        ws_kind,
                        ws_path,
                        case.project_id,
                        case.org_id,
                        idem_key
                    ],
                )?;
            }
            hconn.execute(
                "INSERT INTO task_events (task_id, kind, payload, created_at) VALUES (?1, 'created', ?2, ?3)",
                params![
                    hid,
                    serde_json::json!({ "source": "koherent", "case_id": case.id, "tenant": case.org_id }).to_string(),
                    epoch
                ],
            )?;
            hid
        };

        let ts = now_iso();
        self.conn.execute(
            "UPDATE cases
             SET assignee_id = 'hermes',
                 status = 'active',
                 agent_state = 'queued',
                 gate_prompt = NULL,
                 hermes_task_id = ?1,
                 status_detail = ?2,
                 updated_at = ?3
             WHERE id = ?4",
            params![
                hermes_id,
                format!("Dispatched to Hermes 1.0 ({hermes_id})"),
                ts,
                case_id
            ],
        )?;
        let _ = self.record_event(
            &actor.id,
            "hermes1.dispatched",
            "case",
            case_id,
            serde_json::json!({ "hermes_task_id": hermes_id, "profile": hermes_profile }),
        )?;
        Ok(hermes_id)
    }

    /// Replies to a blocked/review Hermes 1.0 card (including `kanban-empowered` structured waits),
    /// unblocking it in both `tasks` (`status = 'ready'`) and `cases`.
    pub fn reply_and_unblock_hermes1(
        &self,
        actor: &Actor,
        case_or_hermes_id: &str,
        reply: &str,
        hermes_db_path: &Path,
    ) -> Result<()> {
        let unified = self.is_unified_db_path(hermes_db_path);
        let ext_conn = if unified {
            None
        } else {
            Some(open_or_init_hermes1_db(hermes_db_path)?)
        };
        let hconn: &Connection = ext_conn.as_ref().unwrap_or(&self.conn);
        self.reply_on_conn(actor, case_or_hermes_id, reply, hconn)
    }

    fn reply_on_conn(
        &self,
        actor: &Actor,
        case_or_hermes_id: &str,
        reply: &str,
        hconn: &Connection,
    ) -> Result<()> {
        let epoch = Utc::now().timestamp();

        let (koherent_case_id, hermes_task_id): (Option<String>, Option<String>) =
            if let Ok(c) = self.get_case_unchecked(case_or_hermes_id) {
                (Some(c.id), c.hermes_task_id)
            } else {
                let found_koh: Option<String> = self
                    .conn
                    .query_row(
                        "SELECT id FROM cases WHERE hermes_task_id = ?1 LIMIT 1",
                        params![case_or_hermes_id],
                        |r| r.get(0),
                    )
                    .optional()?;
                (found_koh, Some(case_or_hermes_id.to_string()))
            };

        if let Some(ref hid) = hermes_task_id {
            hconn.execute(
                "INSERT INTO task_comments (task_id, author, body, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![hid, actor.id, reply, epoch],
            )?;
            hconn.execute(
                "UPDATE tasks SET status = 'ready', block_kind = NULL WHERE id = ?1 AND status IN ('blocked', 'review', 'failed')",
                params![hid],
            )?;
            hconn.execute(
                "INSERT INTO task_events (task_id, kind, payload, created_at) VALUES (?1, 'unblocked', ?2, ?3)",
                params![
                    hid,
                    serde_json::json!({ "by": actor.id, "reply": reply }).to_string(),
                    epoch
                ],
            )?;
        }

        if let Some(ref cid) = koherent_case_id {
            let _ = self.resolve_human_gate(actor, cid, reply, "hermes")?;
        } else {
            let _ = self.write_bar_snapshots();
        }
        Ok(())
    }

    /// Full two-way reconciliation between `cases` and Hermes 1.0 `tasks`
    /// (runs in-place on `self.conn` when unified, or against an explicit `kanban_db` path).
    pub fn sync_with_hermes1(
        &self,
        actor: &Actor,
        hermes_db_path: &Path,
        default_profile: &str,
    ) -> Result<HermesSyncReport> {
        let unified = self.is_unified_db_path(hermes_db_path);
        let ext_conn = if unified {
            None
        } else if hermes_db_path.is_file() {
            Some(open_or_init_hermes1_db(hermes_db_path)?)
        } else {
            None
        };
        let mut report = HermesSyncReport::default();
        let sys_actor = self.get_actor("system")?.unwrap_or_else(|| actor.clone());

        // 1. Koherent -> Hermes 1.0: push any active case assigned to `hermes` lacking `hermes_task_id`.
        let pending_push = self.list_cases(
            &sys_actor,
            &CaseFilter {
                status: Some(Status::Active),
                assignee_id: Some("hermes".to_string()),
                include_closed: false,
                ..CaseFilter::default()
            },
        )?;
        for c in pending_push {
            if c.hermes_task_id.is_none() && self.is_org_active(c.org_id.as_deref()) {
                let _ =
                    self.dispatch_case_to_hermes1(actor, &c.id, hermes_db_path, default_profile)?;
                report.pushed_to_hermes += 1;
            }
        }

        let hconn: &Connection = if unified {
            &self.conn
        } else if let Some(ref ec) = ext_conn {
            ec
        } else if hermes_db_path.is_file() {
            return self.sync_with_hermes1(actor, hermes_db_path, default_profile);
        } else {
            return Ok(report);
        };

        self.reconcile_tasks_into_cases(hconn, &sys_actor, &mut report)?;
        let _ = self.write_bar_snapshots();
        Ok(report)
    }

    fn reconcile_tasks_into_cases(
        &self,
        hconn: &Connection,
        sys_actor: &Actor,
        report: &mut HermesSyncReport,
    ) -> Result<()> {
        let mut stmt = hconn.prepare(
            "SELECT t.id, t.title, COALESCE(t.body, ''), t.status, t.result, t.last_failure_error,
                    t.idempotency_key,
                    (SELECT c.body FROM task_comments c WHERE c.task_id = t.id ORDER BY c.created_at DESC LIMIT 1),
                    (SELECT e.payload FROM task_events e WHERE e.task_id = t.id AND e.kind = 'blocked' ORDER BY e.id DESC LIMIT 1)
             FROM tasks t
             WHERE t.status != 'archived'
             ORDER BY t.created_at ASC",
        )?;
        let rows: Vec<_> = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, Option<String>>(8)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        for (hid, htitle, hbody, hstatus, hresult, herr, hidem, hcomment, hblock) in rows {
            if hstatus != "done" && hstatus != "cancelled" {
                report.active_hermes_cards += 1;
            }

            let linked_id: Option<String> = self
                .conn
                .query_row(
                    "SELECT id FROM cases WHERE hermes_task_id = ?1 LIMIT 1",
                    params![hid],
                    |r| r.get(0),
                )
                .optional()?
                .or_else(|| {
                    hidem
                        .as_deref()
                        .and_then(|s| s.strip_prefix("koherent:"))
                        .and_then(|cid| self.get_case_unchecked(cid).ok().map(|c| c.id))
                });

            let case_id = match linked_id {
                Some(cid) => {
                    self.conn.execute(
                        "UPDATE cases SET hermes_task_id = ?1 WHERE id = ?2 AND hermes_task_id IS NULL",
                        params![hid, cid],
                    )?;
                    cid
                }
                None => {
                    // Skip auto-mirroring OODA sub-cards that already link to an ooda_doc_id.
                    if hidem.as_deref().is_some_and(|k| k.starts_with("ooda:")) {
                        continue;
                    }
                    let new_cid = format!("hermes-{hid}");
                    let (created, _) = self.create_case(
                        sys_actor,
                        NewCase {
                            id: Some(new_cid.clone()),
                            project_id: None,
                            pillar_id: None,
                            title: htitle.clone(),
                            status: Status::Active,
                            status_detail: format!("Hermes 1.0 card {hid}"),
                            priority: Priority::High,
                            owner_id: "pierre-emil".to_string(),
                            assignee_id: "hermes".to_string(),
                            visibility: Visibility::Shared,
                            workflow_ref: Some("hermes-kanban".to_string()),
                            planned_start: None,
                            planned_end: None,
                            due_at: None,
                            estimated_minutes: None,
                            body_md: hbody,
                        },
                    )?;
                    self.conn.execute(
                        "UPDATE cases SET hermes_task_id = ?1 WHERE id = ?2",
                        params![hid, created.id],
                    )?;
                    report.imported_from_hermes += 1;
                    new_cid
                }
            };

            let current = self.get_case_unchecked(&case_id)?;
            let ts = now_iso();

            match hstatus.as_str() {
                "running" | "in_progress" => {
                    if current.agent_state != AgentState::Running {
                        self.conn.execute(
                            "UPDATE cases SET status = 'active', agent_state = 'running', assignee_id = 'hermes',
                                              status_detail = ?1, updated_at = ?2 WHERE id = ?3",
                            params![format!("Hermes 1.0 running ({hid})"), ts, case_id],
                        )?;
                    }
                }
                "ready" | "todo" | "triage" | "scheduled" => {
                    if current.status == Status::Blocked
                        && current.agent_state == AgentState::BlockedOnHuman
                    {
                        self.conn.execute(
                            "UPDATE cases SET status = 'active', agent_state = 'queued', gate_prompt = NULL,
                                              assignee_id = 'hermes', status_detail = ?1, updated_at = ?2 WHERE id = ?3",
                            params![format!("Unblocked in Hermes 1.0 ({hid})"), ts, case_id],
                        )?;
                    }
                }
                // A card in `review` waits for its reviewer profile (e.g. critic),
                // not for a human: no gate, no Approve button, no notification.
                "review" => {
                    let detail = format!("Granskas av reviewer i Hermes 1.0 ({hid})");
                    if current.agent_state == AgentState::BlockedOnHuman {
                        self.conn.execute(
                            "UPDATE cases SET status = 'active', agent_state = 'running', gate_prompt = NULL,
                                              status_detail = ?1, updated_at = ?2 WHERE id = ?3",
                            params![detail, ts, case_id],
                        )?;
                        self.conn.execute(
                            "UPDATE notifications SET read_at = ?1 WHERE replace_key = ?2 AND read_at IS NULL",
                            params![ts, format!("hermes-gate:{hid}")],
                        )?;
                    } else if current.status_detail != detail {
                        self.conn.execute(
                            "UPDATE cases SET agent_state = 'running', status_detail = ?1, updated_at = ?2 WHERE id = ?3",
                            params![detail, ts, case_id],
                        )?;
                    }
                }
                "blocked" | "failed" => {
                    if current.agent_state != AgentState::BlockedOnHuman {
                        let prompt = gate_prompt_for_card(
                            &hid,
                            &hstatus,
                            hblock.as_deref(),
                            hcomment.as_deref(),
                            hresult.as_deref(),
                            herr.as_deref(),
                        );
                        let hermes_actor = self
                            .get_actor("hermes")?
                            .unwrap_or_else(|| sys_actor.clone());
                        let _ = self.open_human_gate(
                            &hermes_actor,
                            &case_id,
                            &prompt,
                            Some(&current.owner_id),
                        )?;
                        // Panel-only (low urgency, pre-acked => no Omarchy popup, no ntfy):
                        // Hermes Desktop already notifies kanban blocked/failed events, so a
                        // second popup here was a duplicate. The gate stays in the Tasks panel
                        // (Hermes 1 view, `r` to reply).
                        let (gate_notif, _) = self.send_notification(
                            &hermes_actor,
                            NewNotification {
                                recipient_id: current.owner_id.clone(),
                                urgency: "low".to_string(),
                                title: format!("Hermes 1.0 ({hstatus}): {}", current.title),
                                body: prompt,
                                glyph: Some("\u{F0028}".to_string()),
                                sticky: false,
                                case_id: Some(case_id.clone()),
                                action_kind: Some("open_panel".to_string()),
                                replace_key: Some(format!("hermes-gate:{hid}")),
                            },
                        )?;
                        self.ack_notification_desktop(&gate_notif.id)?;
                        report.gates_synced += 1;
                    }
                }
                "done" | "completed" if current.status != Status::Closed => {
                    let outcome =
                        hresult.unwrap_or_else(|| format!("Completed by Hermes 1.0 ({hid})"));
                    let hermes_actor = self
                        .get_actor("hermes")?
                        .unwrap_or_else(|| sys_actor.clone());
                    let _ = self.close_case(&hermes_actor, &case_id, &outcome)?;
                    // Panel-only: Hermes Desktop already notifies `completed`.
                    let (done_notif, _) = self.send_notification(
                        &hermes_actor,
                        NewNotification {
                            recipient_id: current.owner_id.clone(),
                            urgency: "low".to_string(),
                            title: format!("Hermes 1.0 finished: {}", current.title),
                            body: outcome,
                            glyph: Some("\u{F012C}".to_string()),
                            sticky: false,
                            case_id: Some(case_id),
                            action_kind: Some("open_panel".to_string()),
                            replace_key: Some(format!("hermes-done:{hid}")),
                        },
                    )?;
                    self.ack_notification_desktop(&done_notif.id)?;
                    // A finished card has nothing left to decide: retire its gate alert.
                    self.conn.execute(
                        "UPDATE notifications SET read_at = ?1 WHERE replace_key = ?2 AND read_at IS NULL",
                        params![ts, format!("hermes-gate:{hid}")],
                    )?;
                    report.completed_synced += 1;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Deterministic `archivist` post-exit hook (`on_kanban_worker_exited` in Unified `koherent.db`):
    /// 1. Verifies `BLAKE3` hashes on any `ooda_doc_id` (and case-linked `documents`) for `done` cards.
    /// 2. Closes parent `case_id` when all linked `tasks` rows for that case have reached `done`.
    /// 3. Bridges `blocked` / `review` human waits 1:1 into `cases.agent_state = 'blocked_on_human'` + sticky Omarchy `Tasks` alerts.
    pub fn archivist_on_worker_exit(
        &self,
        actor: &Actor,
        task_id: Option<&str>,
    ) -> Result<ArchivistExitReport> {
        let mut rep = ArchivistExitReport::default();
        let archivist = self
            .get_actor("archivist")?
            .or_else(|| self.get_actor("hermes").ok().flatten())
            .unwrap_or_else(|| actor.clone());
        let sys_actor = self.get_actor("system")?.unwrap_or_else(|| actor.clone());

        // Inspect either the specific exited task or all done/blocked tasks in unified `koherent.db`.
        let rows: Vec<ExitRow> = if let Some(tid) = task_id {
            let mut stmt = self.conn.prepare(
                "SELECT id, status, case_id, ooda_doc_id, result FROM tasks WHERE id = ?1",
            )?;
            stmt.query_map(params![tid], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            let mut stmt = self.conn.prepare(
                    "SELECT id, status, case_id, ooda_doc_id, result FROM tasks WHERE status IN ('done', 'completed')",
                )?;
            stmt.query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };

        for (tid, status, case_id, ooda_doc_id, result) in rows {
            rep.tasks_inspected += 1;
            if status != "done" && status != "completed" {
                continue;
            }
            // 1. BLAKE3 verify any directly linked OODA document if present on disk.
            if let Some(ref did) = ooda_doc_id
                && self.verify_document(&archivist, did).is_ok()
            {
                rep.docs_verified += 1;
            }
            // 2. Also verify any registered documents linked to parent case_id, and check if all sibling tasks are done.
            if let Some(ref cid) = case_id {
                let doc_ids: Vec<String> = self
                    .conn
                    .prepare("SELECT id FROM documents WHERE case_id = ?1")?
                    .query_map(params![cid], |r| r.get(0))?
                    .filter_map(|r| r.ok())
                    .collect();
                for did in doc_ids {
                    if self.verify_document(&archivist, &did).is_ok() {
                        rep.docs_verified += 1;
                    }
                }
                let remaining_open: i64 = self.conn.query_row(
                    "SELECT COUNT(*) FROM tasks WHERE case_id = ?1 AND status NOT IN ('done', 'completed', 'cancelled', 'archived')",
                    params![cid],
                    |r| r.get(0),
                )?;
                if remaining_open == 0
                    && let Ok(c) = self.get_case_unchecked(cid)
                    && c.status != Status::Closed
                {
                    let outcome = result.unwrap_or_else(|| {
                        format!("Finalized by archivist after Hermes 1.0 task {tid}")
                    });
                    let _ = self.close_case(&archivist, cid, &outcome)?;
                    let _ = self.record_event(
                        &archivist.id,
                        "archivist.case_finalized",
                        "case",
                        cid,
                        serde_json::json!({ "task_id": tid, "docs_verified": rep.docs_verified }),
                    )?;
                    let _ = self.send_notification(
                        &archivist,
                        NewNotification {
                            recipient_id: c.owner_id,
                            urgency: "normal".to_string(),
                            title: format!("Archivist finalized: {}", c.title),
                            body: outcome,
                            glyph: Some("\u{F012C}".to_string()),
                            sticky: false,
                            case_id: Some(cid.clone()),
                            action_kind: Some("open_panel".to_string()),
                            replace_key: Some(format!("archivist-done:{cid}")),
                        },
                    )?;
                    rep.cases_closed += 1;
                }
            }
        }

        // Reconcile any blocked/review human gates into `cases` + Omarchy `Tasks` alerts.
        let mut sync_rep = HermesSyncReport::default();
        self.reconcile_tasks_into_cases(&self.conn, &sys_actor, &mut sync_rep)?;
        rep.gates_synced = sync_rep.gates_synced;
        rep.cases_closed += sync_rep.completed_synced;
        let _ = self.write_bar_snapshots();
        Ok(rep)
    }
}

// ---------------------------------------------------------------------------
// E10c: server-side half of the REST bridge (contracts/e10-server-backend.md §E10c.3).
//
// The server never sees a kanban card. A laptop's bridge (`src/bridge.rs`) tells it, through
// these two operations, which card carries a case and what the card is doing. Gates and
// closing go through the ordinary case operations (`open_human_gate`, `close_case`).
// ---------------------------------------------------------------------------

/// What the card of a case is doing, as reported by the laptop's bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HermesCardState {
    /// Back in the ready queue (e.g. after the human answered a gate).
    Queued,
    /// A worker runs the card.
    Running,
    /// Waiting for its reviewer profile. Never a human gate.
    Review,
}

impl HermesCardState {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "review" => Some(Self::Review),
            _ => None,
        }
    }
}

/// `hermes-<person>`: the agent actor a person's own Hermes works as.
pub fn person_hermes_id(person: &str) -> String {
    format!("hermes-{person}")
}

impl Database {
    /// True when `actor` (a person) may bridge `case` to their own kanban: they own it, or it is
    /// assigned to their own Hermes (`hermes-<actor>`). Everything else that merely *shows up*
    /// in their queue (a shared case of someone else, assigned to a generic agent) stays with
    /// its owner's laptop, so two laptops never run the same case.
    pub fn bridge_may_run(actor: &Actor, case: &Case) -> bool {
        actor.kind == "human"
            && (case.owner_id == actor.id || case.assignee_id == person_hermes_id(&actor.id))
    }

    /// Records that `actor`'s laptop created kanban card `card_id` for `case_id`.
    ///
    /// * `409` when the case is closed, is not assigned to an agent (and no `assignee` is given),
    ///   or is already linked to a *different* card (first laptop wins);
    /// * `403` when the case is invisible to `actor` or not theirs to bridge;
    /// * idempotent for the same `card_id` (returns the case, no event).
    pub fn link_hermes_card(
        &self,
        actor: &Actor,
        case_id: &str,
        card_id: &str,
        profile: &str,
        assignee: Option<&str>,
    ) -> Result<(Case, Option<EventRecord>)> {
        let case = self.get_case(actor, case_id)?;
        if !Self::bridge_may_run(actor, &case) {
            anyhow::bail!(DbError::Forbidden(format!(
                "case '{case_id}' is not yours to run (owner {}, assignee {})",
                case.owner_id, case.assignee_id
            )));
        }
        if case.status == Status::Closed {
            anyhow::bail!(DbError::Conflict(format!(
                "case '{case_id}' is already closed"
            )));
        }
        if let Some(existing) = case.hermes_task_id.as_deref()
            && !existing.is_empty()
        {
            if existing == card_id {
                return Ok((case, None));
            }
            anyhow::bail!(DbError::Conflict(format!(
                "case '{case_id}' is already linked to Hermes card '{existing}'"
            )));
        }
        let new_assignee = match assignee {
            Some(a) => {
                let target = self
                    .get_actor(a)?
                    .ok_or_else(|| DbError::NotFound(format!("actor '{a}'")))?;
                if target.kind != "agent" {
                    anyhow::bail!(DbError::Conflict(format!("'{a}' is not an agent")));
                }
                if case.owner_id != actor.id && a != person_hermes_id(&actor.id) {
                    anyhow::bail!(DbError::Forbidden(
                        "only the owner may hand a case to another agent".to_string()
                    ));
                }
                a.to_string()
            }
            None => {
                let current = self.get_actor(&case.assignee_id)?;
                if current.is_none_or(|a| a.kind != "agent") {
                    anyhow::bail!(DbError::Conflict(format!(
                        "case '{case_id}' is not assigned to an agent"
                    )));
                }
                case.assignee_id.clone()
            }
        };
        let ts = now_iso();
        let changed = self.conn.execute(
            "UPDATE cases
             SET assignee_id = ?1, status = 'active', agent_state = 'queued', gate_prompt = NULL,
                 hermes_task_id = ?2, status_detail = ?3, updated_at = ?4
             WHERE id = ?5 AND (hermes_task_id IS NULL OR hermes_task_id = '')",
            params![
                new_assignee,
                card_id,
                format!(
                    "Dispatched to Hermes 1.0 ({card_id}) on {}'s laptop",
                    actor.id
                ),
                ts,
                case_id
            ],
        )?;
        if changed == 0 {
            anyhow::bail!(DbError::Conflict(format!(
                "case '{case_id}' was linked to another card first"
            )));
        }
        let updated = self.get_case_unchecked(case_id)?;
        let ev = self.record_event(
            &actor.id,
            "hermes1.dispatched",
            "case",
            case_id,
            serde_json::json!({
                "hermes_task_id": card_id,
                "profile": profile,
                "bridge_actor": actor.id,
            }),
        )?;
        Ok((updated, Some(ev)))
    }

    /// Mirrors what the linked card does onto the case. Never opens or closes a human gate by
    /// itself: `review` and `running` quietly retire a gate whose card moved on without the human.
    /// `409` when `card_id` is not the card linked to the case.
    pub fn set_hermes_card_state(
        &self,
        actor: &Actor,
        case_id: &str,
        card_id: &str,
        state: HermesCardState,
    ) -> Result<(Case, Option<EventRecord>)> {
        let case = self.get_case(actor, case_id)?;
        if case.hermes_task_id.as_deref() != Some(card_id) {
            anyhow::bail!(DbError::Conflict(format!(
                "case '{case_id}' is not linked to card '{card_id}'"
            )));
        }
        if case.status == Status::Closed {
            return Ok((case, None));
        }
        let gated = case.agent_state == AgentState::BlockedOnHuman;
        let own_hermes = if case.owner_id == actor.id {
            "hermes".to_string()
        } else {
            person_hermes_id(&actor.id)
        };
        let ts = now_iso();
        let (agent_state, detail) = match state {
            HermesCardState::Running => (
                AgentState::Running,
                format!("Hermes 1.0 running ({card_id})"),
            ),
            HermesCardState::Review => (
                AgentState::Running,
                format!("Granskas av reviewer i Hermes 1.0 ({card_id})"),
            ),
            HermesCardState::Queued => {
                // Only meaningful after a gate; a card that is merely ready changes nothing.
                if !gated {
                    return Ok((case, None));
                }
                (
                    AgentState::Queued,
                    format!("Unblocked in Hermes 1.0 ({card_id})"),
                )
            }
        };
        if case.agent_state == agent_state && case.status_detail == detail && !gated {
            return Ok((case, None));
        }
        // The assignee is only touched when a gate (which hands the case to the human) is retired.
        let assignee = if gated || actor_is_assignee(&case, actor) {
            own_hermes
        } else {
            case.assignee_id.clone()
        };
        self.conn.execute(
            "UPDATE cases
             SET status = 'active', agent_state = ?1, gate_prompt = NULL, assignee_id = ?2,
                 status_detail = ?3, updated_at = ?4
             WHERE id = ?5",
            params![agent_state.as_str(), assignee, detail, ts, case_id],
        )?;
        let updated = self.get_case_unchecked(case_id)?;
        let ev = self.record_event(
            &actor.id,
            "hermes1.state",
            "case",
            case_id,
            serde_json::json!({
                "hermes_task_id": card_id,
                "state": match state {
                    HermesCardState::Queued => "queued",
                    HermesCardState::Running => "running",
                    HermesCardState::Review => "review",
                },
                "gate_retired": gated,
            }),
        )?;
        Ok((updated, Some(ev)))
    }
}

/// A human assignee (the case sits with a person, e.g. after a gate) never stays on a running card.
fn actor_is_assignee(case: &Case, actor: &Actor) -> bool {
    case.assignee_id == actor.id
}

#[cfg(test)]
mod gate_prompt_tests {
    use super::gate_prompt_for_card;

    #[test]
    fn block_reason_wins_for_a_blocked_card() {
        let payload = r#"{"reason": "Subject: X\nNeed: A eller B?", "kind": "needs_input"}"#;
        assert_eq!(
            gate_prompt_for_card(
                "hk_1",
                "blocked",
                Some(payload),
                Some("Run 1: lång rapport"),
                None,
                None
            ),
            "Subject: X\nNeed: A eller B?"
        );
    }

    #[test]
    fn falls_back_to_comment_result_error() {
        assert_eq!(
            gate_prompt_for_card("hk_1", "blocked", None, Some("c"), Some("r"), None),
            "c"
        );
        assert_eq!(
            gate_prompt_for_card("hk_1", "blocked", Some("not json"), None, Some("r"), None),
            "r"
        );
        assert_eq!(
            gate_prompt_for_card(
                "hk_1",
                "blocked",
                Some(r#"{"reason": "  "}"#),
                None,
                None,
                Some("e")
            ),
            "e"
        );
        assert_eq!(
            gate_prompt_for_card("hk_1", "blocked", None, None, None, None),
            "Hermes 1.0 card hk_1 is blocked"
        );
    }

    #[test]
    fn a_free_text_needs_input_reason_is_tagged_as_a_question() {
        // The panel only hides Approve and shows the answer field when it finds Need:/How to reply:.
        let free = r#"{"reason": "Svara 1, 2 eller 3: 1 = radera kopiorna; 3 = radera inget.", "kind": "needs_input"}"#;
        assert_eq!(
            gate_prompt_for_card("hk_1", "blocked", Some(free), None, None, None),
            "Need: Svara 1, 2 eller 3: 1 = radera kopiorna; 3 = radera inget."
        );
        // Other block kinds (e.g. a plain approval) keep their text, so Approve stays.
        let approval = r#"{"reason": "Godkänn deploy", "kind": "needs_approval"}"#;
        assert_eq!(
            gate_prompt_for_card("hk_1", "blocked", Some(approval), None, None, None),
            "Godkänn deploy"
        );
        // An ask that already has the lines is not double-tagged.
        let structured =
            r#"{"reason": "Subject: X\nHow to reply: \"A\" eller \"B\"", "kind": "needs_input"}"#;
        assert_eq!(
            gate_prompt_for_card("hk_1", "blocked", Some(structured), None, None, None),
            "Subject: X\nHow to reply: \"A\" eller \"B\""
        );
    }

    #[test]
    fn a_failed_card_ignores_an_old_block_reason() {
        let payload = r#"{"reason": "gammal fråga"}"#;
        assert_eq!(
            gate_prompt_for_card(
                "hk_1",
                "failed",
                Some(payload),
                Some("kraschade"),
                None,
                None
            ),
            "kraschade"
        );
    }
}

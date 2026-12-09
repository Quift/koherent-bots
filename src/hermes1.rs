use crate::db::{Database, now_iso};
use crate::models::{
    Actor, AgentState, CaseFilter, HermesCardSummary, HermesSyncReport, NewCase, NewNotification,
    Priority, Status, Visibility,
};
use anyhow::{Context, Result};
use chrono::Utc;
use rand::RngCore;
use rand::rngs::OsRng;
use rusqlite::{Connection, OptionalExtension, params};
use std::path::{Path, PathBuf};

pub fn default_hermes_kanban_db() -> PathBuf {
    if let Ok(explicit) = std::env::var("KOHERENT_HERMES_KANBAN_DB")
        && !explicit.trim().is_empty()
    {
        return PathBuf::from(explicit);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/home/pierre-emil"));
    home.join(".hermes/kanban.db")
}

fn open_or_init_hermes1_db(path: &Path) -> Result<Connection> {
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
        PRAGMA busy_timeout = 5000;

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
            claim_lock TEXT,
            claim_expires INTEGER,
            tenant TEXT,
            result TEXT,
            idempotency_key TEXT,
            consecutive_failures INTEGER NOT NULL DEFAULT 0,
            worker_pid INTEGER,
            last_failure_error TEXT,
            max_runtime_seconds INTEGER,
            last_heartbeat_at INTEGER,
            current_run_id INTEGER,
            workflow_template_id TEXT,
            current_step_key TEXT,
            skills TEXT,
            model_override TEXT,
            max_retries INTEGER,
            goal_mode INTEGER NOT NULL DEFAULT 0,
            goal_max_turns INTEGER,
            session_id TEXT,
            project_id TEXT,
            block_kind TEXT,
            block_recurrences INTEGER NOT NULL DEFAULT 0,
            provider_override TEXT,
            reasoning_effort TEXT,
            completion_contract TEXT,
            worker_started_at INTEGER,
            scheduled_until INTEGER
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

fn new_hermes_card_id() -> String {
    let mut rnd = [0u8; 4];
    OsRng.fill_bytes(&mut rnd);
    format!(
        "hk_{:02x}{:02x}{:02x}{:02x}",
        rnd[0], rnd[1], rnd[2], rnd[3]
    )
}

fn hermes_priority_int(p: Priority) -> i64 {
    match p {
        Priority::Critical => 30,
        Priority::High => 20,
        Priority::Medium => 10,
        Priority::Low => 0,
    }
}

/// Fast read-only snapshot of active Hermes 1.0 cards for the Omarchy `Tasks` KeyboardPanel.
pub fn read_hermes1_cards_snapshot(hermes_db_path: &Path) -> Vec<HermesCardSummary> {
    if !hermes_db_path.is_file() {
        return Vec::new();
    }
    let Ok(conn) = Connection::open(hermes_db_path) else {
        return Vec::new();
    };
    let _ = conn.execute_batch("PRAGMA busy_timeout = 1000;");
    let Ok(mut stmt) = conn.prepare(
        "SELECT t.id, t.title, t.status, COALESCE(t.assignee, 'default'), t.block_kind,
                (SELECT c.body FROM task_comments c WHERE c.task_id = t.id ORDER BY c.created_at DESC LIMIT 1),
                t.idempotency_key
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
        Ok(HermesCardSummary {
            id: row.get(0)?,
            title: row.get(1)?,
            status: row.get(2)?,
            assignee: row.get(3)?,
            block_kind: row.get(4)?,
            latest_comment: row.get(5)?,
            koherent_case_id: koh_id,
        })
    }) else {
        return Vec::new();
    };

    rows.filter_map(|r| r.ok()).collect()
}

impl Database {
    /// Dispatches a Koherent case directly into Hermes 1.0 ("Olympus") `kanban.db` as a `--goal` card
    /// with idempotency key `koherent:<case_id>` and `skills = ["koherent"]`.
    pub fn dispatch_case_to_hermes1(
        &self,
        actor: &Actor,
        case_id: &str,
        hermes_db_path: &Path,
        hermes_profile: &str,
    ) -> Result<String> {
        let case = self.get_case(actor, case_id)?;
        let hconn = open_or_init_hermes1_db(hermes_db_path)?;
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
            // If it was parked/blocked/done and user explicitly re-dispatched, promote to 'ready'.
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

            let tasks = self.list_tasks_for_case(actor, case_id).unwrap_or_default();
            let mut full_body = format!(
                "Koherent Case ID: `{}`\nOwner: @{}\n\n{}",
                case.id, case.owner_id, case.body_md
            );
            if !tasks.is_empty() {
                full_body.push_str("\n\n## Checklist\n");
                for t in tasks {
                    full_body.push_str(&format!(
                        "- [{}] {}\n",
                        if t.done { "x" } else { " " },
                        t.title
                    ));
                }
            }

            hconn.execute(
                "INSERT INTO tasks (
                    id, title, body, assignee, status, priority, created_by, created_at,
                    workspace_kind, workspace_path, idempotency_key, skills, goal_mode
                 ) VALUES (?1, ?2, ?3, ?4, 'ready', ?5, ?6, ?7, ?8, ?9, ?10, '[\"koherent\"]', 1)",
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
                    idem_key
                ],
            )?;
            hconn.execute(
                "INSERT INTO task_events (task_id, kind, payload, created_at) VALUES (?1, 'created', ?2, ?3)",
                params![
                    hid,
                    serde_json::json!({ "source": "koherent", "case_id": case.id }).to_string(),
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
    /// unblocking it in both `kanban.db` (`status = 'ready'`) and `koherent.db`.
    pub fn reply_and_unblock_hermes1(
        &self,
        actor: &Actor,
        case_or_hermes_id: &str,
        reply: &str,
        hermes_db_path: &Path,
    ) -> Result<()> {
        let hconn = open_or_init_hermes1_db(hermes_db_path)?;
        let epoch = Utc::now().timestamp();

        // Resolve both IDs whether caller passed a Koherent case_id or Hermes card_id (`hk_...`).
        let (koherent_case_id, hermes_task_id): (Option<String>, Option<String>) = if let Ok(c) =
            self.get_case_unchecked(case_or_hermes_id)
        {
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

    /// Full two-way reconciliation between `koherent.db` and Hermes 1.0 `~/.hermes/kanban.db`.
    pub fn sync_with_hermes1(
        &self,
        actor: &Actor,
        hermes_db_path: &Path,
        default_profile: &str,
    ) -> Result<HermesSyncReport> {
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
            if c.hermes_task_id.is_none() {
                let _ = self.dispatch_case_to_hermes1(
                    actor,
                    &c.id,
                    hermes_db_path,
                    default_profile,
                )?;
                report.pushed_to_hermes += 1;
            }
        }

        if !hermes_db_path.is_file() {
            return Ok(report);
        }
        let hconn = open_or_init_hermes1_db(hermes_db_path)?;

        // 2. Hermes 1.0 -> Koherent: read all non-archived cards from Hermes 1.0 `kanban.db`.
        let mut stmt = hconn.prepare(
            "SELECT t.id, t.title, COALESCE(t.body, ''), t.status, t.result, t.last_failure_error,
                    t.idempotency_key,
                    (SELECT c.body FROM task_comments c WHERE c.task_id = t.id ORDER BY c.created_at DESC LIMIT 1)
             FROM tasks t
             WHERE t.status != 'archived'
             ORDER BY t.created_at ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
            ))
        })?;

        for row in rows {
            let (hid, htitle, hbody, hstatus, hresult, herr, hidem, hcomment) = row?;
            if hstatus != "done" && hstatus != "cancelled" {
                report.active_hermes_cards += 1;
            }

            // Locate linked Koherent case by `hermes_task_id` or `koherent:<id>` idempotency_key.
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
                    // Card was created natively in Hermes 1.0 (Desktop, CLI, or Telegram) -> mirror into Koherent!
                    let new_cid = format!("hermes-{hid}");
                    let (created, _) = self.create_case(
                        &sys_actor,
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
                        // Unblocked via Telegram (`kanban-empowered`) or Hermes Desktop -> mirror unblock!
                        self.conn.execute(
                            "UPDATE cases SET status = 'active', agent_state = 'queued', gate_prompt = NULL,
                                              assignee_id = 'hermes', status_detail = ?1, updated_at = ?2 WHERE id = ?3",
                            params![format!("Unblocked in Hermes 1.0 ({hid})"), ts, case_id],
                        )?;
                    }
                }
                "blocked" | "review" | "failed" => {
                    if current.agent_state != AgentState::BlockedOnHuman {
                        let prompt = hcomment
                            .or(hresult.clone())
                            .or(herr)
                            .unwrap_or_else(|| format!("Hermes 1.0 card {hid} is {hstatus}"));
                        let hermes_actor =
                            self.get_actor("hermes")?.unwrap_or_else(|| sys_actor.clone());
                        let _ = self.open_human_gate(
                            &hermes_actor,
                            &case_id,
                            &prompt,
                            Some(&current.owner_id),
                        )?;
                        let _ = self.send_notification(
                            &hermes_actor,
                            NewNotification {
                                recipient_id: current.owner_id.clone(),
                                urgency: if hstatus == "review" {
                                    "normal".to_string()
                                } else {
                                    "critical".to_string()
                                },
                                title: format!("Hermes 1.0 ({hstatus}): {}", current.title),
                                body: prompt,
                                glyph: Some("\u{F0028}".to_string()),
                                sticky: true,
                                case_id: Some(case_id.clone()),
                                action_kind: Some("approve_gate".to_string()),
                                replace_key: Some(format!("hermes-gate:{hid}")),
                            },
                        )?;
                        report.gates_synced += 1;
                    }
                }
                "done" | "completed" => {
                    if current.status != Status::Closed {
                        let outcome = hresult
                            .unwrap_or_else(|| format!("Completed by Hermes 1.0 ({hid})"));
                        let hermes_actor =
                            self.get_actor("hermes")?.unwrap_or_else(|| sys_actor.clone());
                        let _ = self.close_case(&hermes_actor, &case_id, &outcome)?;
                        let _ = self.send_notification(
                            &hermes_actor,
                            NewNotification {
                                recipient_id: current.owner_id.clone(),
                                urgency: "normal".to_string(),
                                title: format!("Hermes 1.0 finished: {}", current.title),
                                body: outcome,
                                glyph: Some("\u{F012C}".to_string()),
                                sticky: false,
                                case_id: Some(case_id),
                                action_kind: Some("open_panel".to_string()),
                                replace_key: Some(format!("hermes-done:{hid}")),
                            },
                        )?;
                        report.completed_synced += 1;
                    }
                }
                _ => {}
            }
        }

        let _ = self.write_bar_snapshots();
        Ok(report)
    }
}

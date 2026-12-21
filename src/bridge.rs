//! E10c: the Hermes bridge over REST (contracts/e10-server-backend.md §E10c).
//!
//! Runs on a laptop (`koherent hermes sync|dispatch|reply|on-exit` with `KOHERENT_URL` set) as the
//! laptop's *person*: it only ever uses that person's bearer token, so the server's visibility
//! rules (owner, `private`/`shared`, org membership) decide what reaches this laptop's kanban.
//! Hermes keeps its cards in the laptop's own `kanban.db`; the server never sees a card.
//!
//! ```text
//! server case ──(GET /queue, GET /cases/{id}, POST /cases/{id}/hermes-link)──▶ card in kanban.db
//! card blocked ──▶ POST /cases/{id}/gate          (+ low, pre-acked panel notification)
//! card review  ──▶ POST /cases/{id}/hermes-state  (never a human gate)
//! card done    ──▶ POST /cases/{id}/close
//! gate answered on the server ──▶ comment + status `ready` on the blocked card
//! ```
//!
//! The bridge's only own state is the table `koherent_bridge` inside `kanban.db` (one row per
//! card: which case, whether it opened a gate, whether the card is settled).

use crate::client::{ClientError, RemoteConfig, field, seg};
use crate::db::Database;
use crate::hermes1::{
    hermes_priority_int, new_hermes_card_id, open_or_init_hermes1_db, person_hermes_id,
};
use crate::models::{
    Actor, AgentState, Case, HermesSyncReport, Priority, Project, Status, Task, Visibility,
};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Agent actors that are Hermes profiles (a case assigned to one of them is Hermes work).
pub const DEFAULT_PROFILES: [&str; 10] = [
    "hermes",
    "builder",
    "critic",
    "concierge",
    "strategist",
    "projektledare",
    "scout",
    "writer",
    "archivist",
    // Designer owns visual identity and layered scenes; without it here `profile_for` would hand
    // a case assigned to `designer` to the default profile (builder) instead of the designer.
    "designer",
];

/// `~/.hermes/kanban.db` unless `KOHERENT_HERMES_KANBAN_DB` / `HERMES_KANBAN_DB` says otherwise.
/// (Unlike local mode this never falls back to `koherent.db`.)
pub fn default_laptop_kanban_db() -> PathBuf {
    for var in ["KOHERENT_HERMES_KANBAN_DB", "HERMES_KANBAN_DB"] {
        if let Ok(v) = std::env::var(var)
            && !v.trim().is_empty()
        {
            return PathBuf::from(v);
        }
    }
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".hermes/kanban.db"))
        .unwrap_or_else(|| PathBuf::from(".hermes/kanban.db"))
}

#[derive(Debug, Clone)]
pub struct BridgeOptions {
    pub kanban_db: PathBuf,
    /// Hermes profile for cases assigned to the generic `hermes` agent.
    pub default_profile: String,
}

impl BridgeOptions {
    pub fn new(kanban_db: Option<PathBuf>, default_profile: &str) -> Self {
        Self {
            kanban_db: kanban_db.unwrap_or_else(default_laptop_kanban_db),
            default_profile: default_profile.to_string(),
        }
    }
}

/// The agent assignees this person's bridge treats as Hermes work: the profiles plus their own
/// `hermes-<person>`. `KOHERENT_HERMES_PROFILES` (comma separated) replaces the profile list.
pub fn hermes_assignees(me: &str) -> Vec<String> {
    let mut out: Vec<String> = match std::env::var("KOHERENT_HERMES_PROFILES") {
        Ok(v) if !v.trim().is_empty() => v
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        _ => DEFAULT_PROFILES.iter().map(|s| s.to_string()).collect(),
    };
    out.push(person_hermes_id(me));
    out
}

/// The visibility rule of the bridge (E10c.3): a person's laptop runs the cases that person
/// **owns**, plus shared cases explicitly assigned to **their own Hermes** (`hermes-<person>`).
/// A case that merely shows up in the queue (someone else's shared case, org-less or not,
/// assigned to a generic agent) stays with its owner's laptop.
///
/// The server enforces the same rule on `hermes-link` (`Database::bridge_may_run`), so a
/// modified client cannot take a case either; this copy keeps the laptop from even asking.
pub fn selects_case(me: &Actor, case: &Case) -> bool {
    Database::bridge_may_run(me, case)
        && (case.owner_id == me.id || case.visibility == Visibility::Shared)
}

/// True when a resolved gate left the case with an agent: still open, queued/running for an
/// automated assignee. `idle` (a human took over), `closed` or a human assignee all fail.
fn handed_back_to_agent(me: &Actor, case: &Case) -> bool {
    case.status != Status::Closed
        && matches!(case.agent_state, AgentState::Queued | AgentState::Running)
        && case.assignee_id != me.id
        && case.assignee_id != case.owner_id
}

/// An HTTP answer other than 2xx. Network failures stay [`ClientError::Network`].
#[derive(Debug)]
pub struct HttpError {
    pub status: u16,
    pub message: String,
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (HTTP {})", self.message, self.status)
    }
}

impl std::error::Error for HttpError {}

fn http_status(e: &anyhow::Error) -> Option<u16> {
    e.downcast_ref::<HttpError>().map(|h| h.status)
}

fn is_network(e: &anyhow::Error) -> bool {
    matches!(
        e.downcast_ref::<ClientError>(),
        Some(ClientError::Network(_) | ClientError::Config(_))
    )
}

struct Api<'a> {
    cfg: &'a RemoteConfig,
}

impl Api<'_> {
    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value> {
        let resp = self.cfg.request(method, path, body)?;
        let parsed: Value = serde_json::from_slice(&resp.body).unwrap_or(Value::Null);
        if !(200..300).contains(&resp.status) {
            let message = parsed
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| "servern avvisade anropet".to_string());
            return Err(anyhow::Error::new(HttpError {
                status: resp.status,
                message,
            }));
        }
        Ok(parsed)
    }

    fn get(&self, path: &str) -> Result<Value> {
        self.call("GET", path, None)
    }

    fn post(&self, path: &str, body: &Value) -> Result<Value> {
        self.call("POST", path, Some(body))
    }

    /// `Ok(None)` when the server hides the case (`403`) or it is gone (`404`).
    fn fetch_case(&self, id: &str) -> Result<Option<(Case, Vec<Task>)>> {
        match self.get(&format!("/api/v1/cases/{}", seg(id))) {
            Ok(v) => Ok(Some((field(&v, "case")?, field(&v, "tasks")?))),
            Err(e) if matches!(http_status(&e), Some(403 | 404)) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

#[derive(Debug, Clone)]
struct Card {
    id: String,
    title: String,
    body: String,
    assignee: Option<String>,
    status: String,
    result: Option<String>,
    last_failure_error: Option<String>,
    idempotency_key: Option<String>,
    last_comment: Option<String>,
    /// Payload JSON of the card's latest `blocked` event (holds the structured ask).
    last_block_payload: Option<String>,
}

impl Card {
    fn is_terminal(&self) -> bool {
        matches!(self.status.as_str(), "done" | "completed" | "cancelled")
    }

    fn koherent_case_id(&self) -> Option<String> {
        self.idempotency_key
            .as_deref()
            .and_then(|k| k.strip_prefix("koherent:"))
            .map(str::to_string)
    }
}

pub struct Bridge<'a> {
    api: Api<'a>,
    me: Actor,
    kanban: Connection,
    opts: BridgeOptions,
    projects: Option<Vec<Project>>,
    /// `cases.hermes_task_id -> case id`, fetched once per pass and only for cards without a row.
    case_index: Option<std::collections::HashMap<String, String>>,
}

impl<'a> Bridge<'a> {
    /// Authenticates (`GET /auth/me`) and opens/initialises the laptop's `kanban.db`.
    /// Refuses an agent token (the bridge must run as a person) and a `kanban.db` that is really
    /// a unified `koherent.db` (it has the `cases` table: run the split first).
    pub fn open(cfg: &'a RemoteConfig, opts: BridgeOptions) -> Result<Self> {
        let api = Api { cfg };
        let me: Actor = field(&api.get("/api/v1/auth/me")?, "actor")?;
        if me.kind != "human" {
            bail!(
                "bryggan måste köras med en människas token (token tillhör '{}' som är {})",
                me.id,
                me.kind
            );
        }
        refuse_unified_db(&opts.kanban_db)?;
        let kanban = open_or_init_hermes1_db(&opts.kanban_db)?;
        ensure_kanban_schema(&kanban)?;
        Ok(Self {
            api,
            me,
            kanban,
            opts,
            projects: None,
            case_index: None,
        })
    }

    pub fn me(&self) -> &Actor {
        &self.me
    }

    // -- sync ---------------------------------------------------------------------------------

    /// Full pass: cards → server first, then new cases → cards.
    pub fn sync(&mut self) -> Result<HermesSyncReport> {
        let mut rep = HermesSyncReport::default();
        self.cards_to_server(&mut rep)?;
        self.server_to_cards(&mut rep)?;
        rep.active_hermes_cards = self
            .list_cards()?
            .iter()
            .filter(|c| !c.is_terminal())
            .count();
        Ok(rep)
    }

    fn warn(&self, card: &str, e: &anyhow::Error) {
        eprintln!("koherent: hermes bridge: kort {card}: {e:#}");
    }

    /// Which case a card belongs to: the bridge's own row, else the case that already names the
    /// card (`cases.hermes_task_id`, how every pre-E10c dispatch recorded it), else the case named
    /// by `idempotency_key = koherent:<case_id>`. Orchestrator cards carry keys such as
    /// `koherent:<case>:<suffix>`; those only match through `hermes_task_id`.
    fn resolve_case(&mut self, card: &Card) -> Result<Option<String>> {
        if let Some(c) = self.bridge_case_id(&card.id)?
            && !c.is_empty()
        {
            return Ok(Some(c));
        }
        if self.case_index.is_none() {
            let v = self.api.get("/api/v1/cases?include_closed=true")?;
            let cases: Vec<Case> = field(&v, "cases")?;
            self.case_index = Some(
                cases
                    .into_iter()
                    .filter_map(|c| {
                        c.hermes_task_id
                            .clone()
                            .filter(|h| !h.is_empty())
                            .map(|h| (h, c.id))
                    })
                    .collect(),
            );
        }
        if let Some(c) = self.case_index.as_ref().and_then(|ix| ix.get(&card.id)) {
            return Ok(Some(c.clone()));
        }
        if let Some(cid) = card.koherent_case_id()
            && let Some((case, _)) = self.api.fetch_case(&cid)?
            && case
                .hermes_task_id
                .as_deref()
                .is_none_or(|h| h.is_empty() || h == card.id)
        {
            return Ok(Some(cid));
        }
        Ok(None)
    }

    /// Card → server: gate, running/review, done.
    fn cards_to_server(&mut self, rep: &mut HermesSyncReport) -> Result<()> {
        for card in self.list_cards()? {
            if card.status == "cancelled" || (card.is_terminal() && self.is_settled(&card.id)) {
                continue;
            }
            if card
                .idempotency_key
                .as_deref()
                .is_some_and(|k| k.starts_with("ooda:"))
            {
                continue;
            }
            match self.sync_card(&card, rep) {
                Ok(()) => {}
                Err(e) if is_network(&e) => return Err(e),
                Err(e) => self.warn(&card.id, &e),
            }
        }
        Ok(())
    }

    fn sync_card(&mut self, card: &Card, rep: &mut HermesSyncReport) -> Result<()> {
        let case_id = match self.resolve_case(card)? {
            Some(c) => c,
            None => {
                if card.is_terminal() {
                    // A finished card without a case: nothing to close, never look at it again.
                    self.mark_settled_without_case(&card.id)?;
                    return Ok(());
                }
                match self.import_card(card, rep)? {
                    Some(c) => c,
                    None => return Ok(()),
                }
            }
        };
        let Some((case, _)) = self.api.fetch_case(&case_id)? else {
            rep.cases_unreachable += 1;
            return Ok(());
        };
        match case.hermes_task_id.as_deref() {
            Some(h) if h == card.id => {}
            None | Some("") => {
                // A card whose case never recorded it (e.g. made by an older dispatch).
                if card.is_terminal() || !selects_case(&self.me, &case) {
                    return Ok(());
                }
                self.api.post(
                    &format!("/api/v1/cases/{}/hermes-link", seg(&case_id)),
                    &json!({ "card_id": card.id, "profile": card.assignee }),
                )?;
            }
            // The case moved on to another card: this one is superseded.
            Some(_) => return Ok(()),
        }
        self.ensure_row(&card.id, &case_id)?;
        let gate_open = self.gate_open(&card.id)?;
        let key_gate = format!("hermes-gate:{}", card.id);

        match card.status.as_str() {
            "running" | "in_progress" => {
                if gate_open {
                    self.set_gate(&card.id, false)?;
                }
                self.post_state(&case_id, &card.id, "running", &case)?;
                if case.agent_state == AgentState::BlockedOnHuman {
                    self.retire_alert(&key_gate);
                }
            }
            // A card in `review` waits for its reviewer profile, never for a human: no gate, no
            // Approve button, no notification. A gate left over from before is retired quietly.
            "review" => {
                self.set_gate(&card.id, false)?;
                self.post_state(&case_id, &card.id, "review", &case)?;
                self.retire_alert(&key_gate);
            }
            "ready" | "todo" | "triage" | "scheduled" => {
                if gate_open {
                    // The card was unblocked on this laptop: hand the case back to Hermes.
                    if case.agent_state == AgentState::BlockedOnHuman {
                        self.api.post(
                            &format!("/api/v1/cases/{}/resolve-gate", seg(&case_id)),
                            &json!({
                                "decision": format!("Unblocked in Hermes 1.0 ({})", card.id),
                                "next_assignee": self.own_hermes_for(&case),
                            }),
                        )?;
                    }
                    self.set_gate(&card.id, false)?;
                    self.retire_alert(&key_gate);
                }
            }
            "blocked" | "failed" => {
                if case.agent_state == AgentState::BlockedOnHuman {
                    // The gate exists (opened earlier, or by someone else): nothing to do.
                    if !gate_open {
                        self.set_gate(&card.id, true)?;
                    }
                } else if gate_open {
                    // The gate is no longer open on the server. Only an answer that handed the
                    // case back to an agent (open, queued/running, assignee not a human of this
                    // pair) may wake the card. A cancelled case must not run again, and a case
                    // the human took over must not be taken back by the agent.
                    if case.status == Status::Closed {
                        self.cancel_card(&card.id, &case.status_detail)?;
                        self.set_gate(&card.id, false)?;
                        self.mark_settled(&card.id)?;
                        self.retire_alert(&key_gate);
                        rep.closed_on_server += 1;
                    } else if handed_back_to_agent(&self.me, &case) {
                        self.unblock_card(&card.id, &case.status_detail, "koherent")?;
                        self.set_gate(&card.id, false)?;
                        self.retire_alert(&key_gate);
                        rep.unblocked_from_server += 1;
                    }
                    // Otherwise a human has the case: the card stays blocked, and the gate
                    // record stays so that no new gate is opened for it. If the case is later
                    // handed back to an agent (or closed), this branch picks that up.
                } else if case.status != Status::Closed {
                    let prompt = crate::hermes1::gate_prompt_for_card(
                        &card.id,
                        &card.status,
                        card.last_block_payload.as_deref(),
                        card.last_comment.as_deref(),
                        card.result.as_deref(),
                        card.last_failure_error.as_deref(),
                    );
                    self.api.post(
                        &format!("/api/v1/cases/{}/gate", seg(&case_id)),
                        &json!({ "prompt": prompt, "target_human": self.me.id }),
                    )?;
                    self.set_gate(&card.id, true)?;
                    // Panel only (low urgency, pre-acked => no popup): Hermes Desktop already
                    // notifies blocked/failed card events.
                    self.notify_low(
                        &case,
                        &format!("Hermes 1.0 ({}): {}", card.status, case.title),
                        &prompt,
                        &key_gate,
                        "\u{F0028}",
                    );
                    rep.gates_synced += 1;
                }
            }
            "done" | "completed" => {
                if case.status != Status::Closed {
                    let outcome = card
                        .result
                        .clone()
                        .unwrap_or_else(|| format!("Completed by Hermes 1.0 ({})", card.id));
                    self.api.post(
                        &format!("/api/v1/cases/{}/close", seg(&case_id)),
                        &json!({ "outcome": outcome }),
                    )?;
                    self.notify_low(
                        &case,
                        &format!("Hermes 1.0 finished: {}", case.title),
                        &outcome,
                        &format!("hermes-done:{}", card.id),
                        "\u{F012C}",
                    );
                    rep.completed_synced += 1;
                }
                // A finished card has nothing left to decide: retire its gate alert.
                self.retire_alert(&key_gate);
                self.set_gate(&card.id, false)?;
                self.mark_settled(&card.id)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn post_state(&self, case_id: &str, card_id: &str, state: &str, case: &Case) -> Result<()> {
        let already = match state {
            "running" => {
                case.agent_state == AgentState::Running
                    && case.status == Status::Active
                    && !case.status_detail.starts_with("Granskas")
            }
            _ => {
                case.agent_state == AgentState::Running
                    && case.status_detail.starts_with("Granskas")
            }
        };
        if already {
            return Ok(());
        }
        self.api.post(
            &format!("/api/v1/cases/{}/hermes-state", seg(case_id)),
            &json!({ "card_id": card_id, "state": state }),
        )?;
        Ok(())
    }

    /// Server → card: cases this person's Hermes should run become cards.
    fn server_to_cards(&mut self, rep: &mut HermesSyncReport) -> Result<()> {
        let queue = self.api.get("/api/v1/queue?state=redo")?;
        let items = queue
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let assignees = hermes_assignees(&self.me.id);
        let inactive_orgs: Vec<String> = match self.api.get("/api/v1/orgs") {
            Ok(v) => v
                .get("orgs")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter(|o| o.get("status").and_then(Value::as_str) != Some("active"))
                        .filter_map(|o| o.get("id").and_then(Value::as_str).map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            Err(e) if is_network(&e) => return Err(e),
            Err(_) => Vec::new(),
        };
        for item in items {
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            let assignee = item
                .get("assignee_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if item.get("status").and_then(Value::as_str) != Some("active")
                || !assignees.iter().any(|a| a == assignee)
            {
                continue;
            }
            let Some((case, tasks)) = self.api.fetch_case(id)? else {
                continue;
            };
            if !selects_case(&self.me, &case) {
                continue;
            }
            if case
                .hermes_task_id
                .as_deref()
                .is_some_and(|h| !h.is_empty())
                || matches!(
                    case.agent_state,
                    AgentState::Running | AgentState::BlockedOnHuman
                )
                || case
                    .org_id
                    .as_deref()
                    .is_some_and(|o| inactive_orgs.iter().any(|i| i == o))
            {
                continue;
            }
            match self.dispatch(&case, &tasks, None) {
                Ok(_) => rep.pushed_to_hermes += 1,
                Err(e) if is_network(&e) => return Err(e),
                // Another laptop linked it first (409) or it stopped being ours (403): fine.
                Err(e) if matches!(http_status(&e), Some(403 | 409)) => {}
                Err(e) => self.warn(id, &e),
            }
        }
        Ok(())
    }

    /// Creates (or reuses) the card for `case` and records it on the server. The card only
    /// survives if the server accepts the link (one transaction on the laptop side).
    fn dispatch(&mut self, case: &Case, tasks: &[Task], assignee: Option<&str>) -> Result<String> {
        let idem = format!("koherent:{}", case.id);
        let existing: Option<String> = self
            .kanban
            .query_row(
                "SELECT id FROM tasks WHERE idempotency_key = ?1 AND status != 'archived'
                 ORDER BY created_at DESC LIMIT 1",
                params![idem],
                |r| r.get(0),
            )
            .optional()?;
        let profile = self.profile_for(case);
        let epoch = chrono::Utc::now().timestamp();
        let workspace = if existing.is_none() {
            Some(self.workspace_for(case))
        } else {
            None
        };
        let tx = self.kanban.unchecked_transaction()?;
        let card_id = if let Some(hid) = existing {
            tx.execute(
                "UPDATE tasks SET status = CASE WHEN status IN ('blocked','done','failed','todo','triage')
                                                THEN 'ready' ELSE status END
                 WHERE id = ?1",
                params![hid],
            )?;
            hid
        } else {
            let hid = new_hermes_card_id();
            let (ws_kind, ws_path) = workspace.unwrap_or(("scratch", None));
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
            let mut body = format!(
                "{review_line}{gate_line}Koherent Case ID: `{}`\nOwner: @{}\n\n{}",
                case.id, case.owner_id, case.body_md
            );
            if !tasks.is_empty() {
                body.push_str("\n\n## Checklist\n");
                for t in tasks {
                    body.push_str(&format!(
                        "- [{}] {}\n",
                        if t.done { "x" } else { " " },
                        t.title
                    ));
                }
            }
            tx.execute(
                "INSERT INTO tasks (
                    id, title, body, assignee, status, priority, created_by, created_at,
                    workspace_kind, workspace_path, project_id, tenant, idempotency_key,
                    skills, goal_mode, case_id
                 ) VALUES (?1, ?2, ?3, ?4, 'ready', ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, '[\"koherent\"]', 1, ?13)",
                params![
                    hid,
                    case.title,
                    body,
                    profile,
                    hermes_priority_int(case.priority),
                    self.me.id,
                    epoch,
                    ws_kind,
                    ws_path,
                    case.project_id,
                    case.org_id,
                    idem,
                    case.id
                ],
            )?;
            tx.execute(
                "INSERT INTO task_events (task_id, kind, payload, created_at) VALUES (?1, 'created', ?2, ?3)",
                params![
                    hid,
                    json!({ "source": "koherent", "case_id": case.id, "tenant": case.org_id })
                        .to_string(),
                    epoch
                ],
            )?;
            hid
        };
        self.api.post(
            &format!("/api/v1/cases/{}/hermes-link", seg(&case.id)),
            &json!({ "card_id": card_id, "profile": profile, "assignee": assignee }),
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO koherent_bridge (card_id, case_id, gate_open, settled)
             VALUES (?1, ?2, 0, 0)",
            params![card_id, case.id],
        )?;
        tx.commit()?;
        Ok(card_id)
    }

    /// A card that has no case yet (made by a human or an orchestrator in the laptop's own kanban)
    /// gets a **private** case owned by this person, so that a blocked ask can reach the Tasks
    /// panel. Returns the case id, or `None` when it is not ours to link.
    fn import_card(&mut self, card: &Card, rep: &mut HermesSyncReport) -> Result<Option<String>> {
        let case_id = format!("hermes-{}", card.id);
        if self.api.fetch_case(&case_id)?.is_none() {
            let created = self.api.call(
                "POST",
                "/api/v1/cases",
                Some(&json!({
                    "id": case_id,
                    "title": card.title,
                    "assignee_id": "hermes",
                    "visibility": Visibility::Private,
                    "priority": Priority::High,
                    "body_md": card.body,
                })),
            );
            match created {
                Ok(_) => {}
                // Exists but hidden from us: somebody else's case id, leave it alone.
                Err(e) if matches!(http_status(&e), Some(403 | 409)) => return Ok(None),
                Err(e) => return Err(e),
            }
            rep.imported_from_hermes += 1;
        }
        let Some((case, _)) = self.api.fetch_case(&case_id)? else {
            return Ok(None);
        };
        match case.hermes_task_id.as_deref() {
            Some(h) if h == card.id => {}
            None | Some("") => {
                self.api.post(
                    &format!("/api/v1/cases/{}/hermes-link", seg(&case_id)),
                    &json!({ "card_id": card.id, "profile": card.assignee, "assignee": "hermes" }),
                )?;
            }
            Some(_) => return Ok(None),
        }
        self.ensure_row(&card.id, &case_id)?;
        Ok(Some(case_id))
    }

    // -- public single-shot operations -----------------------------------------------------------

    /// `koherent hermes dispatch <case>`: create the card for one case now.
    pub fn dispatch_case(&mut self, case_id: &str) -> Result<String> {
        let Some((case, tasks)) = self.api.fetch_case(case_id)? else {
            bail!(
                "ärendet '{case_id}' finns inte eller syns inte för {}",
                self.me.id
            );
        };
        if !selects_case(&self.me, &case) {
            bail!(
                "ärendet '{case_id}' ägs av {} och är inte tilldelat {}s Hermes",
                case.owner_id,
                self.me.id
            );
        }
        if case
            .hermes_task_id
            .as_deref()
            .is_some_and(|h| !h.is_empty())
        {
            bail!(
                "ärendet '{case_id}' bärs redan av kortet {}",
                case.hermes_task_id.unwrap_or_default()
            );
        }
        // A case not yet assigned to an agent is handed to this person's Hermes.
        let assignee = if hermes_assignees(&self.me.id).contains(&case.assignee_id) {
            None
        } else {
            Some(self.own_hermes_for(&case))
        };
        self.dispatch(&case, &tasks, assignee.as_deref())
    }

    /// `koherent hermes reply <case|card> --message M`: answers the human wait of a card.
    pub fn reply(&mut self, case_or_card: &str, message: &str) -> Result<()> {
        let local_card = match self.card_by_id(case_or_card)? {
            Some(c) => Some(c),
            None => self
                .card_by_key(&format!("koherent:{case_or_card}"))?
                .or(self.card_by_bridge_case(case_or_card)?),
        };
        let Some(card) = local_card else {
            // Cross-laptop shared gate: no local kanban card on this machine, so resolve the
            // open human gate on the server directly. The owner laptop's next `hermes sync`
            // picks up the server resolution (`unblocked_from_server`) and wakes its local card.
            if let Some((case, _)) = self.api.fetch_case(case_or_card)?
                && case.agent_state == AgentState::BlockedOnHuman
            {
                let next_assignee = if case.assignee_id.starts_with("hermes") {
                    case.assignee_id.clone()
                } else {
                    "hermes".to_string()
                };
                self.api.post(
                    &format!("/api/v1/cases/{}/resolve-gate", seg(&case.id)),
                    &json!({ "decision": message, "next_assignee": next_assignee }),
                )?;
                if let Some(hid) = case.hermes_task_id.as_deref()
                    && !hid.is_empty()
                {
                    self.retire_alert(&format!("hermes-gate:{hid}"));
                }
                return Ok(());
            }
            bail!("inget kort på den här datorn för '{case_or_card}'");
        };
        let case_id = self
            .bridge_case_id(&card.id)?
            .or_else(|| card.koherent_case_id());
        if let Some(case_id) = &case_id
            && let Some((case, _)) = self.api.fetch_case(case_id)?
            && case.agent_state == AgentState::BlockedOnHuman
        {
            self.api.post(
                &format!("/api/v1/cases/{}/resolve-gate", seg(case_id)),
                &json!({ "decision": message, "next_assignee": self.own_hermes_for(&case) }),
            )?;
        }
        let tx = self.kanban.unchecked_transaction()?;
        let epoch = chrono::Utc::now().timestamp();
        tx.execute(
            "INSERT INTO task_comments (task_id, author, body, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![card.id, self.me.id, message, epoch],
        )?;
        let moved = tx.execute(
            "UPDATE tasks SET status = 'ready', block_kind = NULL
             WHERE id = ?1 AND status IN ('blocked', 'failed')",
            params![card.id],
        )?;
        if moved > 0 {
            tx.execute(
                "INSERT INTO task_events (task_id, kind, payload, created_at) VALUES (?1, 'unblocked', ?2, ?3)",
                params![
                    card.id,
                    json!({ "by": self.me.id, "reply": message }).to_string(),
                    epoch
                ],
            )?;
        }
        tx.execute(
            "UPDATE koherent_bridge SET gate_open = 0 WHERE card_id = ?1",
            params![card.id],
        )?;
        tx.commit()?;
        self.retire_alert(&format!("hermes-gate:{}", card.id));
        Ok(())
    }

    // -- helpers -----------------------------------------------------------------------------

    fn own_hermes_for(&self, case: &Case) -> String {
        if case.owner_id == self.me.id {
            "hermes".to_string()
        } else {
            person_hermes_id(&self.me.id)
        }
    }

    /// The Hermes profile for a card: the case's own agent when it names a profile, else the default.
    fn profile_for(&self, case: &Case) -> String {
        let own = person_hermes_id(&self.me.id);
        if case.assignee_id != "hermes"
            && case.assignee_id != own
            && hermes_assignees(&self.me.id).contains(&case.assignee_id)
        {
            case.assignee_id.clone()
        } else {
            self.opts.default_profile.clone()
        }
    }

    fn workspace_for(&mut self, case: &Case) -> (&'static str, Option<String>) {
        let Some(pid) = case.project_id.as_deref() else {
            return ("scratch", None);
        };
        if self.projects.is_none() {
            self.projects = self
                .api
                .get("/api/v1/projects")
                .ok()
                .and_then(|v| field::<Vec<Project>>(&v, "projects").ok());
        }
        let dir = self
            .projects
            .as_ref()
            .and_then(|ps| ps.iter().find(|p| p.id == pid))
            .and_then(|p| p.products_dir.clone())
            .filter(|d| Path::new(d).is_dir());
        match dir {
            Some(d) => ("dir", Some(d)),
            None => ("scratch", None),
        }
    }

    /// Low-urgency, pre-acknowledged panel notification (best effort).
    fn notify_low(&self, case: &Case, title: &str, body: &str, key: &str, glyph: &str) {
        let sent = self.api.post(
            "/api/v1/notify",
            &json!({
                "recipient_id": self.me.id,
                "urgency": "low",
                "title": title,
                "body": body,
                "glyph": glyph,
                "sticky": false,
                "case_id": case.id,
                "action_kind": "open_panel",
                "replace_key": key,
            }),
        );
        if let Ok(v) = sent
            && let Some(id) = v
                .get("notification")
                .and_then(|n| n.get("id"))
                .and_then(Value::as_str)
        {
            let _ = self.api.post(
                &format!("/api/v1/notifications/{}/ack-desktop", seg(id)),
                &json!({}),
            );
        }
    }

    /// Marks unread notifications with `replace_key` as read (best effort).
    fn retire_alert(&self, key: &str) {
        let Ok(v) = self.api.get("/api/v1/notifications") else {
            return;
        };
        let Some(list) = v.get("notifications").and_then(Value::as_array) else {
            return;
        };
        for n in list {
            if n.get("replace_key").and_then(Value::as_str) == Some(key)
                && let Some(id) = n.get("id").and_then(Value::as_str)
            {
                let _ = self.api.post(
                    &format!("/api/v1/notifications/{}/dismiss", seg(id)),
                    &json!({}),
                );
            }
        }
    }

    // -- kanban.db ---------------------------------------------------------------------------

    fn card_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Card> {
        Ok(Card {
            id: r.get(0)?,
            title: r.get(1)?,
            body: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            assignee: r.get(3)?,
            status: r.get(4)?,
            result: r.get(5)?,
            last_failure_error: r.get(6)?,
            idempotency_key: r.get(7)?,
            last_comment: r.get(8)?,
            last_block_payload: r.get(9)?,
        })
    }

    const CARD_SELECT: &'static str =
        "SELECT t.id, t.title, t.body, t.assignee, t.status, t.result,
            t.last_failure_error, t.idempotency_key,
            (SELECT c.body FROM task_comments c WHERE c.task_id = t.id
              ORDER BY c.created_at DESC, c.id DESC LIMIT 1),
            (SELECT e.payload FROM task_events e WHERE e.task_id = t.id AND e.kind = 'blocked'
              ORDER BY e.id DESC LIMIT 1)
         FROM tasks t";

    fn list_cards(&self) -> Result<Vec<Card>> {
        let sql = format!(
            "{} WHERE t.status != 'archived' ORDER BY t.created_at ASC, t.id ASC",
            Self::CARD_SELECT
        );
        let mut stmt = self.kanban.prepare(&sql)?;
        let rows = stmt
            .query_map([], Self::card_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    fn card_by_id(&self, id: &str) -> Result<Option<Card>> {
        let sql = format!("{} WHERE t.id = ?1", Self::CARD_SELECT);
        Ok(self
            .kanban
            .query_row(&sql, params![id], Self::card_from_row)
            .optional()?)
    }

    fn card_by_key(&self, key: &str) -> Result<Option<Card>> {
        let sql = format!(
            "{} WHERE t.idempotency_key = ?1 AND t.status != 'archived'
              ORDER BY t.created_at DESC LIMIT 1",
            Self::CARD_SELECT
        );
        Ok(self
            .kanban
            .query_row(&sql, params![key], Self::card_from_row)
            .optional()?)
    }

    fn card_by_bridge_case(&self, case_id: &str) -> Result<Option<Card>> {
        let id: Option<String> = self
            .kanban
            .query_row(
                "SELECT card_id FROM koherent_bridge WHERE case_id = ?1 LIMIT 1",
                params![case_id],
                |r| r.get(0),
            )
            .optional()?;
        match id {
            Some(id) => self.card_by_id(&id),
            None => Ok(None),
        }
    }

    fn bridge_case_id(&self, card_id: &str) -> Result<Option<String>> {
        Ok(self
            .kanban
            .query_row(
                "SELECT case_id FROM koherent_bridge WHERE card_id = ?1",
                params![card_id],
                |r| r.get(0),
            )
            .optional()?)
    }

    fn ensure_row(&self, card_id: &str, case_id: &str) -> Result<()> {
        self.kanban.execute(
            "INSERT INTO koherent_bridge (card_id, case_id, gate_open, settled) VALUES (?1, ?2, 0, 0)
             ON CONFLICT(card_id) DO UPDATE SET case_id = excluded.case_id
             WHERE koherent_bridge.case_id = ''",
            params![card_id, case_id],
        )?;
        Ok(())
    }

    fn mark_settled_without_case(&self, card_id: &str) -> Result<()> {
        self.kanban.execute(
            "INSERT OR IGNORE INTO koherent_bridge (card_id, case_id, gate_open, settled) VALUES (?1, '', 0, 1)",
            params![card_id],
        )?;
        Ok(())
    }

    fn gate_open(&self, card_id: &str) -> Result<bool> {
        Ok(self
            .kanban
            .query_row(
                "SELECT gate_open FROM koherent_bridge WHERE card_id = ?1",
                params![card_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .unwrap_or(0)
            != 0)
    }

    fn set_gate(&self, card_id: &str, open: bool) -> Result<()> {
        self.kanban.execute(
            "UPDATE koherent_bridge SET gate_open = ?2 WHERE card_id = ?1",
            params![card_id, open as i64],
        )?;
        Ok(())
    }

    fn is_settled(&self, card_id: &str) -> bool {
        self.kanban
            .query_row(
                "SELECT settled FROM koherent_bridge WHERE card_id = ?1",
                params![card_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or(0)
            != 0
    }

    fn mark_settled(&self, card_id: &str) -> Result<()> {
        self.kanban.execute(
            "UPDATE koherent_bridge SET settled = 1 WHERE card_id = ?1",
            params![card_id],
        )?;
        Ok(())
    }

    /// A blocked card whose case the human closed on the server: cancel it (with the outcome as a
    /// comment) so Hermes does not resume work on a case that is over.
    fn cancel_card(&self, card_id: &str, outcome: &str) -> Result<()> {
        let tx = self.kanban.unchecked_transaction()?;
        let epoch = chrono::Utc::now().timestamp();
        tx.execute(
            "INSERT INTO task_comments (task_id, author, body, created_at) VALUES (?1, 'koherent', ?2, ?3)",
            params![
                card_id,
                format!("Ärendet stängdes på servern ({outcome}); kortet körs inte om."),
                epoch
            ],
        )?;
        tx.execute(
            "UPDATE tasks SET status = 'cancelled', block_kind = NULL
             WHERE id = ?1 AND status IN ('blocked', 'failed')",
            params![card_id],
        )?;
        tx.execute(
            "INSERT INTO task_events (task_id, kind, payload, created_at) VALUES (?1, 'cancelled', ?2, ?3)",
            params![
                card_id,
                json!({ "by": "koherent", "reason": "case closed on the server" }).to_string(),
                epoch
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Comment + `ready` for a blocked card whose gate the human answered on the server.
    fn unblock_card(&self, card_id: &str, comment: &str, author: &str) -> Result<()> {
        let tx = self.kanban.unchecked_transaction()?;
        let epoch = chrono::Utc::now().timestamp();
        tx.execute(
            "INSERT INTO task_comments (task_id, author, body, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![card_id, author, comment, epoch],
        )?;
        tx.execute(
            "UPDATE tasks SET status = 'ready', block_kind = NULL
             WHERE id = ?1 AND status IN ('blocked', 'failed')",
            params![card_id],
        )?;
        tx.execute(
            "INSERT INTO task_events (task_id, kind, payload, created_at) VALUES (?1, 'unblocked', ?2, ?3)",
            params![
                card_id,
                json!({ "by": "koherent", "reply": comment }).to_string(),
                epoch
            ],
        )?;
        tx.commit()?;
        Ok(())
    }
}

/// A `kanban.db` that contains the Koherent `cases` table is the old unified `koherent.db`:
/// writing cards there from a laptop would bring back the shared file E10c removes.
pub fn refuse_unified_db(path: &Path) -> Result<()> {
    if !path.is_file() {
        return Ok(());
    }
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("kan inte öppna {}", path.display()))?;
    let has_cases: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'cases'",
            [],
            |r| r.get(0),
        )
        .with_context(|| format!("{} är ingen SQLite-databas", path.display()))?;
    if has_cases > 0 {
        bail!(
            "{} är den gemensamma koherent.db (tabellen 'cases' finns) och inte en kanban.db: \
             kör split-steget först (deploy/CUTOVER.md steg 3b) eller peka --kanban-db på laptopens egen kanban.db",
            path.display()
        );
    }
    Ok(())
}

/// Columns the bridge needs on a `tasks` table created by Hermes itself, plus its own table.
fn ensure_kanban_schema(conn: &Connection) -> Result<()> {
    let cols: Vec<String> = conn
        .prepare("PRAGMA table_info(tasks)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<rusqlite::Result<_>>()?;
    for (name, ddl) in [
        ("case_id", "case_id TEXT"),
        ("ooda_doc_id", "ooda_doc_id TEXT"),
    ] {
        if !cols.iter().any(|c| c == name) {
            conn.execute(&format!("ALTER TABLE tasks ADD COLUMN {ddl}"), [])?;
        }
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS koherent_bridge (
            card_id   TEXT PRIMARY KEY,
            case_id   TEXT NOT NULL,
            gate_open INTEGER NOT NULL DEFAULT 0,
            settled   INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX IF NOT EXISTS idx_koherent_bridge_case ON koherent_bridge(case_id);",
    )?;
    Ok(())
}

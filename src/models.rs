use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Active,
    Waiting,
    Blocked,
    Parked,
    Closed,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Waiting => "waiting",
            Self::Blocked => "blocked",
            Self::Parked => "parked",
            Self::Closed => "closed",
        }
    }

    pub fn from_vault_token(raw: &str) -> Self {
        let trimmed = raw
            .trim()
            .trim_matches(|c| c == '[' || c == ']' || c == '"' || c == '\'')
            .to_lowercase();
        match trimmed.as_str() {
            "active" | "aktiv" | "aktivt" | "actif" | "in-progress" | "pågår" | "open"
            | "öppet" | "ouvert" | "draft" | "utkast" | "planning" | "planering"
            | "genomförande" => Self::Active,
            "waiting" | "en attente" => Self::Waiting,
            "blocked" | "blockerat" => Self::Blocked,
            "parked" | "parkerat" | "planerad" => Self::Parked,
            "closed" | "complete" | "completed" | "resolved" | "löst" | "stängt" | "archived" => {
                Self::Closed
            }
            _ => Self::Active,
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Status {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_lowercase().as_str() {
            "active" => Ok(Self::Active),
            "waiting" => Ok(Self::Waiting),
            "blocked" => Ok(Self::Blocked),
            "parked" => Ok(Self::Parked),
            "closed" => Ok(Self::Closed),
            other => anyhow::bail!(
                "invalid canonical status '{other}' (expected active|waiting|blocked|parked|closed)"
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Critical,
    High,
    Medium,
    Low,
}

impl Priority {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }

    pub fn from_vault_token(raw: &str) -> Self {
        match raw.trim().to_lowercase().as_str() {
            "critical" | "kritisk" => Self::Critical,
            "high" | "hög" => Self::High,
            "low" | "låg" => Self::Low,
            _ => Self::Medium,
        }
    }
}

impl fmt::Display for Priority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Priority {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_lowercase().as_str() {
            "critical" => Ok(Self::Critical),
            "high" => Ok(Self::High),
            "medium" => Ok(Self::Medium),
            "low" => Ok(Self::Low),
            other => {
                anyhow::bail!("invalid priority '{other}' (expected critical|high|medium|low)")
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    Private,
    Shared,
}

impl Visibility {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Shared => "shared",
        }
    }
}

impl FromStr for Visibility {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_lowercase().as_str() {
            "private" => Ok(Self::Private),
            "shared" => Ok(Self::Shared),
            other => anyhow::bail!("invalid visibility '{other}' (expected private|shared)"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Idle,
    Queued,
    Running,
    BlockedOnHuman,
    Done,
}

impl AgentState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Queued => "queued",
            Self::Running => "running",
            Self::BlockedOnHuman => "blocked_on_human",
            Self::Done => "done",
        }
    }
}

impl FromStr for AgentState {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_lowercase().as_str() {
            "idle" => Ok(Self::Idle),
            "queued" => Ok(Self::Queued),
            "running" => Ok(Self::Running),
            "blocked_on_human" => Ok(Self::BlockedOnHuman),
            "done" => Ok(Self::Done),
            other => anyhow::bail!("invalid agent_state '{other}'"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FreshnessState {
    Missing,
    Fresh,
    Stale,
}

impl FreshnessState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Fresh => "fresh",
            Self::Stale => "stale",
        }
    }
}

impl FromStr for FreshnessState {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_lowercase().as_str() {
            "missing" => Ok(Self::Missing),
            "fresh" => Ok(Self::Fresh),
            "stale" => Ok(Self::Stale),
            other => anyhow::bail!("invalid freshness_state '{other}'"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrgRecord {
    pub id: String,
    pub bucket: String,
    pub kind: String,
    pub status: String,
    pub members: Vec<String>,
    pub parent_org_id: Option<String>,
    pub root_dir: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Actor {
    pub id: String,
    pub kind: String,
    pub display_name: String,
    pub oidc_sub: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pillar {
    pub id: String,
    pub code: Option<String>,
    pub title: String,
    pub domain: String,
    pub owner_id: String,
    pub visibility: Visibility,
    pub vault_path: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Goal {
    pub id: String,
    pub pillar_id: Option<String>,
    pub title: String,
    pub status: Status,
    pub status_detail: String,
    pub owner_id: String,
    pub visibility: Visibility,
    pub target_date: Option<String>,
    pub vault_path: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Contract {
    pub id: String,
    pub goal_id: Option<String>,
    pub contract_type: String,
    pub title: String,
    pub status: Status,
    pub status_detail: String,
    pub owner_id: String,
    pub visibility: Visibility,
    pub deadline: Option<String>,
    pub vault_path: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub contract_id: Option<String>,
    pub goal_id: Option<String>,
    pub pillar_id: Option<String>,
    pub title: String,
    pub status: Status,
    pub status_detail: String,
    pub priority: Priority,
    pub owner_id: String,
    pub visibility: Visibility,
    pub deadline: Option<String>,
    pub products_dir: Option<String>,
    pub storage_tier: String,
    pub vault_path: Option<String>,
    #[serde(default)]
    pub org_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Case {
    pub id: String,
    pub project_id: Option<String>,
    pub pillar_id: Option<String>,
    pub title: String,
    pub status: Status,
    pub status_detail: String,
    pub priority: Priority,
    pub owner_id: String,
    pub assignee_id: String,
    pub visibility: Visibility,
    pub agent_state: AgentState,
    pub gate_prompt: Option<String>,
    pub workflow_ref: Option<String>,
    pub lock_session: Option<String>,
    pub lock_acquired_at: Option<String>,
    pub is_now: bool,
    pub planned_start: Option<String>,
    pub planned_end: Option<String>,
    pub due_at: Option<String>,
    pub completed_at: Option<String>,
    pub estimated_minutes: Option<i64>,
    pub body_md: String,
    pub vault_path: Option<String>,
    #[serde(default)]
    pub hermes_task_id: Option<String>,
    #[serde(default)]
    pub org_id: Option<String>,
    /// E9a: rank inside the project (or, without project, inside the lane). `None` = unranked (sorts last).
    #[serde(default)]
    pub rank: Option<i64>,
    /// E9a: `YYYY-MM-DD`; the case is `schemalagt` until this date.
    #[serde(default)]
    pub not_before: Option<String>,
    /// E9a: person slug the case is waiting on (`beroende`).
    #[serde(default)]
    pub waiting_on: Option<String>,
    #[serde(default)]
    pub waiting_since: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewCase {
    pub id: Option<String>,
    pub project_id: Option<String>,
    pub pillar_id: Option<String>,
    pub title: String,
    pub status: Status,
    pub status_detail: String,
    pub priority: Priority,
    pub owner_id: String,
    pub assignee_id: String,
    pub visibility: Visibility,
    pub workflow_ref: Option<String>,
    pub planned_start: Option<String>,
    pub planned_end: Option<String>,
    pub due_at: Option<String>,
    pub estimated_minutes: Option<i64>,
    pub body_md: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CaseFilter {
    pub status: Option<Status>,
    pub assignee_id: Option<String>,
    pub project_id: Option<String>,
    pub agent_state: Option<AgentState>,
    pub include_closed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub case_id: Option<String>,
    pub project_id: Option<String>,
    pub title: String,
    pub done: bool,
    pub assignee_id: String,
    pub is_now: bool,
    pub planned_start: Option<String>,
    pub planned_end: Option<String>,
    pub due_at: Option<String>,
    pub completed_at: Option<String>,
    pub sort_order: i64,
    pub ooda_doc_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Document {
    pub id: String,
    pub project_id: Option<String>,
    pub case_id: Option<String>,
    pub title: String,
    pub file_path: String,
    pub doc_kind: String,
    pub required: bool,
    pub freshness_state: FreshnessState,
    pub blake3_hash: Option<String>,
    pub size_bytes: Option<i64>,
    pub max_age_days: Option<i64>,
    pub default_assignee_id: String,
    pub workflow_ref: Option<String>,
    pub last_verified_at: Option<String>,
    pub last_modified_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventRecord {
    pub id: i64,
    pub actor_id: String,
    pub event_kind: String,
    pub entity_type: String,
    pub entity_id: String,
    pub payload: serde_json::Value,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OodaFinding {
    pub doc_id: String,
    pub title: String,
    pub file_path: String,
    pub state: FreshnessState,
    pub reason: String,
    pub generated_task_id: Option<String>,
    pub assignee_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OodaScanReport {
    pub scanned_total: usize,
    pub fresh_count: usize,
    pub stale_count: usize,
    pub missing_count: usize,
    pub tasks_created_or_open: usize,
    pub findings: Vec<OodaFinding>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DocHealthCounts {
    pub total: usize,
    pub fresh: usize,
    pub stale: usize,
    pub missing: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationRecord {
    pub id: String,
    pub sender_id: String,
    pub recipient_id: String,
    pub urgency: String,
    pub title: String,
    pub body: String,
    pub glyph: Option<String>,
    pub sticky: bool,
    pub case_id: Option<String>,
    pub action_kind: Option<String>,
    pub replace_key: Option<String>,
    pub read_at: Option<String>,
    pub delivered_desktop_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewNotification {
    pub recipient_id: String,
    pub urgency: String,
    pub title: String,
    pub body: String,
    pub glyph: Option<String>,
    pub sticky: bool,
    pub case_id: Option<String>,
    pub action_kind: Option<String>,
    pub replace_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HermesCardSummary {
    pub id: String,
    pub title: String,
    pub status: String,
    pub assignee: String,
    pub block_kind: Option<String>,
    pub latest_comment: Option<String>,
    pub koherent_case_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HermesSyncReport {
    pub pushed_to_hermes: usize,
    pub imported_from_hermes: usize,
    pub gates_synced: usize,
    pub completed_synced: usize,
    pub active_hermes_cards: usize,
    /// E10c (remote bridge): cards whose case the server no longer shows this person.
    #[serde(default)]
    pub cases_unreachable: usize,
    /// E10c (remote bridge): cards moved on because the human answered a gate on the server.
    #[serde(default)]
    pub unblocked_from_server: usize,
    /// E10c (remote bridge): blocked cards cancelled because the human closed the case on the
    /// server (the card is not re-run).
    #[serde(default)]
    pub closed_on_server: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SummaryPayload {
    pub actor_id: String,
    pub now_case: Option<Case>,
    pub now_case_tasks: Vec<Task>,
    pub open_cases_count: usize,
    pub human_gates: Vec<Case>,
    pub active_agent_runs: Vec<Case>,
    pub today_scheduled_cases: Vec<Case>,
    pub doc_health: DocHealthCounts,
    #[serde(default)]
    pub active_cases_preview: Vec<Case>,
    #[serde(default)]
    pub unread_notifications: Vec<NotificationRecord>,
    #[serde(default)]
    pub unread_notifications_count: usize,
    #[serde(default)]
    pub hermes_cards: Vec<HermesCardSummary>,
    /// Synced external meetings (e.g. Google Calendar) overlapping today + tomorrow (local time).
    #[serde(default)]
    pub upcoming_meetings: Vec<crate::db::CalendarEvent>,
    /// E9a: per-lane priority queue overview (top 3 ready, scheduled/dependent counts, waking today).
    #[serde(default)]
    pub queue: Vec<crate::queue::LaneSummary>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ArchivistExitReport {
    pub docs_verified: usize,
    pub cases_closed: usize,
    pub gates_synced: usize,
    pub tasks_inspected: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VaultImportStats {
    pub orgs_imported: usize,
    pub orgs_skipped_inactive: usize,
    pub pillars_imported: usize,
    pub goals_imported: usize,
    pub contracts_imported: usize,
    pub projects_imported: usize,
    pub cases_imported: usize,
    pub tasks_imported: usize,
    pub warnings: Vec<String>,
}

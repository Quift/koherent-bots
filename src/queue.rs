//! E9a — priority queue: rank, dependencies and the three derived states
//! (`redo` / `schemalagt` / `beroende`). See `contracts/e9-prio-queue.md`.
//!
//! The state of a case is never stored. It is derived on every query from
//! `not_before`, `due_at`, `waiting_on` and the open rows in `case_deps`.

use crate::db::{Database, DbError, now_iso, parse_calendar_instant, slugify};
use crate::models::{Actor, Status, Visibility};
use anyhow::{Result, bail};
use chrono::{DateTime, Duration, Local, NaiveDate};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::str::FromStr;

/// A deadline inside this window wakes a `schemalagt` case.
pub const DEADLINE_WAKE_HOURS: i64 = 72;

/// Events that mean "this case's queue state has been touched through the CLI".
/// `import-vault` leaves the queue fields of such cases alone.
pub const CLI_QUEUE_EVENT_KINDS: [&str; 4] = [
    "case.ranked",
    "case.scheduled",
    "case.dependency_added",
    "case.dependency_removed",
];

// ---------------------------------------------------------------------------
// Lanes and states
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lane {
    Arbete,
    Liv,
}

impl Lane {
    pub const ALL: [Lane; 2] = [Lane::Arbete, Lane::Liv];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Arbete => "arbete",
            Self::Liv => "liv",
        }
    }

    /// `personal` -> `liv`, everything else (`professional` or no org at all) -> `arbete`.
    pub fn from_bucket(bucket: Option<&str>) -> Self {
        match bucket {
            Some("personal") => Self::Liv,
            _ => Self::Arbete,
        }
    }
}

impl fmt::Display for Lane {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Lane {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_lowercase().as_str() {
            "arbete" => Ok(Self::Arbete),
            "liv" => Ok(Self::Liv),
            other => bail!("invalid lane '{other}' (expected arbete|liv)"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QueueState {
    Redo,
    Schemalagt,
    Beroende,
}

impl QueueState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Redo => "redo",
            Self::Schemalagt => "schemalagt",
            Self::Beroende => "beroende",
        }
    }
}

impl fmt::Display for QueueState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `--state redo|schemalagt|beroende|alla`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateFilter {
    All,
    Only(QueueState),
}

impl StateFilter {
    /// The `--state` / `?state=` spelling (inverse of `FromStr`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "alla",
            Self::Only(s) => s.as_str(),
        }
    }
}

impl FromStr for StateFilter {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_lowercase().as_str() {
            "redo" => Ok(Self::Only(QueueState::Redo)),
            "schemalagt" => Ok(Self::Only(QueueState::Schemalagt)),
            "beroende" => Ok(Self::Only(QueueState::Beroende)),
            "alla" => Ok(Self::All),
            other => bail!("invalid state '{other}' (expected redo|schemalagt|beroende|alla)"),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct QueueFilter {
    pub lane: Option<Lane>,
    pub state: StateFilter,
    pub limit: Option<usize>,
}

impl Default for QueueFilter {
    fn default() -> Self {
        Self {
            lane: None,
            state: StateFilter::Only(QueueState::Redo),
            limit: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Output types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueItem {
    pub id: String,
    pub title: String,
    pub lane: Lane,
    pub state: QueueState,
    pub status: String,
    pub priority: String,
    pub project_id: Option<String>,
    pub project_rank: Option<i64>,
    pub rank: Option<i64>,
    /// 1-based position in the lane's ready queue (only for `redo`).
    pub position: Option<usize>,
    pub assignee_id: String,
    pub org_id: Option<String>,
    pub due_at: Option<String>,
    pub not_before: Option<String>,
    pub waiting_on: Option<String>,
    pub waiting_since: Option<String>,
    /// Open (not closed) cases this one waits on.
    pub blocked_by: Vec<String>,
    pub flags: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueCounts {
    pub redo: usize,
    pub schemalagt: usize,
    pub beroende: usize,
}

impl QueueCounts {
    fn bump(&mut self, state: QueueState) {
        match state {
            QueueState::Redo => self.redo += 1,
            QueueState::Schemalagt => self.schemalagt += 1,
            QueueState::Beroende => self.beroende += 1,
        }
    }

    pub fn total(&self) -> usize {
        self.redo + self.schemalagt + self.beroende
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueReport {
    pub today: String,
    /// Keys: `arbete`, `liv`, `total`. Not affected by `--state` or `--limit`.
    pub counts: BTreeMap<String, QueueCounts>,
    pub items: Vec<QueueItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaneSummary {
    pub lane: Lane,
    pub ready_count: usize,
    pub top_ready: Vec<QueueItem>,
    pub scheduled_count: usize,
    pub dependent_count: usize,
    /// Cases whose `not_before` is today.
    pub waking_today: Vec<QueueItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RankOutcome {
    pub entity: String,
    pub id: String,
    pub lane: Lane,
    /// For `case`: the project the case is ranked inside (`None` = ranked among the lane's
    /// cases without a project). Always `None` for `project`.
    #[serde(default)]
    pub project_id: Option<String>,
    pub from: Option<i64>,
    pub to: i64,
    pub changed: bool,
    pub renumbered: Vec<RankAssignment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RankAssignment {
    pub id: String,
    pub rank: i64,
}

/// What `undepend` should remove.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UndependTarget {
    Case(String),
    Person,
    All,
}

/// Queue fields found in a case's vault frontmatter (`None` = key absent or unusable).
#[derive(Debug, Clone, Default)]
pub struct ImportedQueueFields {
    pub rank: Option<i64>,
    pub not_before: Option<String>,
    pub waiting_on: Option<String>,
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

/// Strict `YYYY-MM-DD`.
pub fn parse_ymd(raw: &str) -> Option<NaiveDate> {
    let s = raw.trim();
    if s.len() != 10 {
        return None;
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

/// Derives the state of an open case. Precedence: `beroende` > `schemalagt` > `redo`.
/// A deadline within [`DEADLINE_WAKE_HOURS`] wakes a `schemalagt` case but never a `beroende` one.
pub fn derive_state(
    now: DateTime<Local>,
    not_before: Option<&str>,
    due_at: Option<&str>,
    has_open_deps: bool,
    waiting_on: Option<&str>,
) -> (QueueState, Vec<&'static str>) {
    let today = now.date_naive();
    let not_before_future = not_before
        .and_then(|d| parse_ymd(d.get(..10).unwrap_or(d)))
        .is_some_and(|d| d > today);
    let due = due_at.map(str::trim).filter(|d| !d.is_empty());
    let due_instant = due.and_then(parse_calendar_instant);
    let due_soon =
        due_instant.is_some_and(|d| d - Duration::hours(DEADLINE_WAKE_HOURS) <= now.fixed_offset());
    // A bare date is "due that day": only overdue once the day has passed.
    let overdue = match (due, due_instant) {
        (Some(raw), Some(_)) if raw.len() == 10 => parse_ymd(raw).is_some_and(|d| d < today),
        (_, Some(d)) => d < now.fixed_offset(),
        _ => false,
    };
    let waiting = has_open_deps || waiting_on.is_some_and(|w| !w.trim().is_empty());

    let mut flags: Vec<&'static str> = Vec::new();
    let state = if waiting {
        if due_soon {
            flags.push("deadline_blockerad");
        }
        QueueState::Beroende
    } else if not_before_future {
        if due_soon {
            flags.push("vaknad_av_deadline");
            QueueState::Redo
        } else {
            QueueState::Schemalagt
        }
    } else {
        QueueState::Redo
    };
    if due_instant.is_some() {
        flags.push("deadline");
        if overdue {
            flags.push("deadline_forsenad");
        } else if due_soon {
            flags.push("deadline_72h");
        }
    }
    (state, flags)
}

/// Statuses of a project that give its rank any effect (contract §2.3).
pub const RANKING_PROJECT_STATUSES: [&str; 3] = ["active", "waiting", "blocked"];

/// The project rank that counts for one case (contract §2.1–§2.3): only a project that is
/// still open (`active`/`waiting`/`blocked`) ranks, and only for cases in the project's own
/// lane. A case that sits in the other lane keeps its own lane and sorts as if the project
/// had no rank (`None` = last). Project ranks are numbered per lane, so a rank from the
/// other lane would compare unrelated numbers.
pub fn effective_project_rank(
    project_rank: Option<i64>,
    project_status: Option<&str>,
    project_lane: Lane,
    case_lane: Lane,
) -> Option<i64> {
    let open = project_status.is_some_and(|s| RANKING_PROJECT_STATUSES.contains(&s));
    if open && project_lane == case_lane {
        project_rank
    } else {
        None
    }
}

fn priority_ord(p: &str) -> u8 {
    match p {
        "critical" => 0,
        "high" => 1,
        "medium" => 2,
        _ => 3,
    }
}

type SortKey = (i64, i64, u8, String, String);

fn sort_key(it: &QueueItem, created_at: &str) -> SortKey {
    (
        it.project_rank.unwrap_or(i64::MAX),
        it.rank.unwrap_or(i64::MAX),
        priority_ord(&it.priority),
        created_at.to_string(),
        it.id.clone(),
    )
}

/// Moves `target` to `position` (1-based, clamped) inside `group` (ordered, without `target`)
/// and returns the dense `1..n` numbering of the whole group including `target`.
pub fn plan_rank_move(group: &[String], target: &str, position: usize) -> Vec<RankAssignment> {
    let mut order: Vec<String> = group.iter().filter(|id| *id != target).cloned().collect();
    let idx = position.saturating_sub(1).min(order.len());
    order.insert(idx, target.to_string());
    order
        .into_iter()
        .enumerate()
        .map(|(i, id)| RankAssignment {
            id,
            rank: i as i64 + 1,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Database access
// ---------------------------------------------------------------------------

struct OpenCaseRow {
    id: String,
    title: String,
    status: String,
    priority: String,
    project_id: Option<String>,
    project_rank: Option<i64>,
    rank: Option<i64>,
    assignee_id: String,
    owner_id: String,
    visibility: String,
    case_org_id: Option<String>,
    bucket: Option<String>,
    due_at: Option<String>,
    not_before: Option<String>,
    waiting_on: Option<String>,
    waiting_since: Option<String>,
    agent_state: String,
    created_at: String,
}

struct OpenProjectRow {
    id: String,
    title: String,
    rank: Option<i64>,
    owner_id: String,
    visibility: String,
    org_id: Option<String>,
    bucket: Option<String>,
    created_at: String,
}

const OPEN_STATUSES: &str = "('active','waiting','blocked')";

impl Database {
    fn load_open_case_rows(&self) -> Result<Vec<OpenCaseRow>> {
        let sql = format!(
            "SELECT c.id, c.title, c.status, c.priority, c.project_id, p.rank, c.rank,
                    c.assignee_id, c.owner_id, c.visibility, c.org_id, COALESCE(co.bucket, po.bucket),
                    c.due_at, c.not_before, c.waiting_on, c.waiting_since, c.agent_state, c.created_at,
                    p.status, po.bucket
             FROM cases c
             LEFT JOIN projects p ON p.id = c.project_id
             LEFT JOIN orgs co ON co.id = c.org_id
             LEFT JOIN orgs po ON po.id = p.org_id
             WHERE c.status IN {OPEN_STATUSES}"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map([], |r| {
                let bucket: Option<String> = r.get(11)?;
                let project_rank: Option<i64> = r.get(5)?;
                let project_status: Option<String> = r.get(18)?;
                let project_bucket: Option<String> = r.get(19)?;
                let project_rank = effective_project_rank(
                    project_rank,
                    project_status.as_deref(),
                    Lane::from_bucket(project_bucket.as_deref()),
                    Lane::from_bucket(bucket.as_deref()),
                );
                Ok(OpenCaseRow {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    status: r.get(2)?,
                    priority: r.get(3)?,
                    project_id: r.get(4)?,
                    project_rank,
                    rank: r.get(6)?,
                    assignee_id: r.get(7)?,
                    owner_id: r.get(8)?,
                    visibility: r.get(9)?,
                    case_org_id: r.get(10)?,
                    bucket,
                    due_at: r.get(12)?,
                    not_before: r.get(13)?,
                    waiting_on: r.get(14)?,
                    waiting_since: r.get(15)?,
                    agent_state: r.get(16)?,
                    created_at: r.get(17)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// case id -> ids of the cases it waits on that are not closed.
    fn load_open_dependencies(&self) -> Result<HashMap<String, Vec<String>>> {
        let mut stmt = self.conn.prepare(
            "SELECT d.case_id, d.depends_on_case_id
             FROM case_deps d
             JOIN cases dc ON dc.id = d.depends_on_case_id
             WHERE dc.status <> 'closed'
             ORDER BY d.created_at, d.depends_on_case_id",
        )?;
        let mut map: HashMap<String, Vec<String>> = HashMap::new();
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (case_id, dep) = row?;
            map.entry(case_id).or_default().push(dep);
        }
        Ok(map)
    }

    fn load_open_project_rows(&self) -> Result<Vec<OpenProjectRow>> {
        let sql = format!(
            "SELECT p.id, p.title, p.rank, p.owner_id, p.visibility, p.org_id, o.bucket, p.created_at
             FROM projects p
             LEFT JOIN orgs o ON o.id = p.org_id
             WHERE p.status IN {OPEN_STATUSES}"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(OpenProjectRow {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    rank: r.get(2)?,
                    owner_id: r.get(3)?,
                    visibility: r.get(4)?,
                    org_id: r.get(5)?,
                    bucket: r.get(6)?,
                    created_at: r.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Every open case visible to `viewer`, with derived state and queue position, in queue order
    /// (lane, then state, then the queue key).
    fn derive_queue_items(
        &self,
        viewer: &Actor,
        now: DateTime<Local>,
    ) -> Result<Vec<(QueueItem, String)>> {
        let rows = self.load_open_case_rows()?;
        let deps = self.load_open_dependencies()?;
        let mut out: Vec<(QueueItem, String)> = Vec::with_capacity(rows.len());
        for r in rows {
            let vis = Visibility::from_str(&r.visibility).unwrap_or(Visibility::Shared);
            if !self.can_view_in_org(
                viewer,
                &r.owner_id,
                vis,
                Some(&r.assignee_id),
                r.case_org_id.as_deref(),
            ) {
                continue;
            }
            // `blocked_by` only names cases the viewer may see (the state stays `beroende`).
            let all_blockers = deps.get(&r.id).cloned().unwrap_or_default();
            let blocked_by: Vec<String> = all_blockers
                .iter()
                .filter(|b| self.case_visible_to(viewer, b))
                .cloned()
                .collect();
            let (state, flag_list) = derive_state(
                now,
                r.not_before.as_deref(),
                r.due_at.as_deref(),
                !all_blockers.is_empty(),
                r.waiting_on.as_deref(),
            );
            let mut flags: Vec<String> = flag_list.into_iter().map(str::to_string).collect();
            if r.bucket.is_none() {
                flags.push("org_saknas".to_string());
            }
            if r.agent_state == "blocked_on_human" {
                flags.push("gate".to_string());
            }
            let item = QueueItem {
                lane: Lane::from_bucket(r.bucket.as_deref()),
                id: r.id,
                title: r.title,
                state,
                status: r.status,
                priority: r.priority,
                project_id: r.project_id,
                project_rank: r.project_rank,
                rank: r.rank,
                position: None,
                assignee_id: r.assignee_id,
                org_id: r.case_org_id,
                due_at: r.due_at,
                not_before: r.not_before,
                waiting_on: r.waiting_on.filter(|w| !w.trim().is_empty()),
                waiting_since: r.waiting_since,
                blocked_by,
                flags,
            };
            out.push((item, r.created_at));
        }
        out.sort_by(|(a, a_created), (b, b_created)| {
            (a.lane, a.state)
                .cmp(&(b.lane, b.state))
                .then_with(|| {
                    if a.state == QueueState::Schemalagt {
                        a.not_before.cmp(&b.not_before)
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .then_with(|| sort_key(a, a_created).cmp(&sort_key(b, b_created)))
        });
        let mut next_pos: HashMap<Lane, usize> = HashMap::new();
        for (item, _) in out.iter_mut() {
            if item.state == QueueState::Redo {
                let p = next_pos.entry(item.lane).or_insert(0);
                *p += 1;
                item.position = Some(*p);
            }
        }
        Ok(out)
    }

    /// The priority queue as seen by `viewer`, evaluated at `now`.
    pub fn queue_at(
        &self,
        viewer: &Actor,
        filter: &QueueFilter,
        now: DateTime<Local>,
    ) -> Result<QueueReport> {
        let all = self.derive_queue_items(viewer, now)?;
        let mut counts: BTreeMap<String, QueueCounts> = BTreeMap::new();
        for lane in Lane::ALL {
            counts.insert(lane.as_str().to_string(), QueueCounts::default());
        }
        counts.insert("total".to_string(), QueueCounts::default());
        let mut items: Vec<QueueItem> = Vec::new();
        for (item, _) in all {
            if filter.lane.is_some_and(|l| l != item.lane) {
                continue;
            }
            counts
                .get_mut(item.lane.as_str())
                .expect("lane key")
                .bump(item.state);
            counts.get_mut("total").expect("total key").bump(item.state);
            let keep = match filter.state {
                StateFilter::All => true,
                StateFilter::Only(s) => s == item.state,
            };
            if keep {
                items.push(item);
            }
        }
        if let Some(n) = filter.limit {
            items.truncate(n);
        }
        Ok(QueueReport {
            today: now.date_naive().format("%Y-%m-%d").to_string(),
            counts,
            items,
        })
    }

    pub fn queue(&self, viewer: &Actor, filter: &QueueFilter) -> Result<QueueReport> {
        self.queue_at(viewer, filter, Local::now())
    }

    /// Per-lane overview used by `summary` and `bar-*.json`, plus the full ordered item list.
    pub fn lane_summaries_at(
        &self,
        viewer: &Actor,
        now: DateTime<Local>,
    ) -> Result<(Vec<LaneSummary>, Vec<QueueItem>)> {
        let items: Vec<QueueItem> = self
            .derive_queue_items(viewer, now)?
            .into_iter()
            .map(|(i, _)| i)
            .collect();
        let today = now.date_naive().format("%Y-%m-%d").to_string();
        let mut lanes = Vec::new();
        for lane in Lane::ALL {
            let in_lane: Vec<&QueueItem> = items.iter().filter(|i| i.lane == lane).collect();
            let ready: Vec<&QueueItem> = in_lane
                .iter()
                .copied()
                .filter(|i| i.state == QueueState::Redo)
                .collect();
            lanes.push(LaneSummary {
                lane,
                ready_count: ready.len(),
                top_ready: ready.iter().take(3).map(|i| (*i).clone()).collect(),
                scheduled_count: in_lane
                    .iter()
                    .filter(|i| i.state == QueueState::Schemalagt)
                    .count(),
                dependent_count: in_lane
                    .iter()
                    .filter(|i| i.state == QueueState::Beroende)
                    .count(),
                waking_today: in_lane
                    .iter()
                    .filter(|i| {
                        i.not_before
                            .as_deref()
                            .is_some_and(|d| d.starts_with(&today))
                    })
                    .map(|i| (*i).clone())
                    .collect(),
            });
        }
        Ok((lanes, items))
    }

    // -----------------------------------------------------------------------
    // Rank
    // -----------------------------------------------------------------------

    /// Moves an open case to `position` inside its group (its project, or its lane when it has
    /// no project) and renumbers the ranked members densely `1..n`.
    pub fn rank_case(&self, actor: &Actor, case_id: &str, position: usize) -> Result<RankOutcome> {
        if position == 0 {
            bail!("position must be >= 1");
        }
        let case = self.get_case(actor, case_id)?;
        if !matches!(
            case.status,
            Status::Active | Status::Waiting | Status::Blocked
        ) {
            bail!(DbError::Conflict(format!(
                "case '{case_id}' is {} — only open cases can be ranked",
                case.status
            )));
        }
        let rows = self.load_open_case_rows()?;
        let me = rows
            .iter()
            .find(|r| r.id == case_id)
            .ok_or_else(|| DbError::NotFound(format!("open case '{case_id}'")))?;
        let lane = Lane::from_bucket(me.bucket.as_deref());
        let from = me.rank;
        let project_id = me.project_id.clone();
        let mut group: Vec<&OpenCaseRow> = rows
            .iter()
            .filter(|r| r.id != case_id && r.rank.is_some())
            .filter(|r| match &project_id {
                Some(pid) => r.project_id.as_ref() == Some(pid),
                None => r.project_id.is_none() && Lane::from_bucket(r.bucket.as_deref()) == lane,
            })
            .collect();
        group.sort_by(|a, b| (a.rank, &a.created_at, &a.id).cmp(&(b.rank, &b.created_at, &b.id)));
        let ids: Vec<String> = group.iter().map(|r| r.id.clone()).collect();
        let plan = plan_rank_move(&ids, case_id, position);
        let current: HashMap<&str, Option<i64>> = group
            .iter()
            .map(|r| (r.id.as_str(), r.rank))
            .chain(std::iter::once((case_id, from)))
            .collect();
        let changed_rows: Vec<RankAssignment> = plan
            .into_iter()
            .filter(|a| current.get(a.id.as_str()).copied().flatten() != Some(a.rank))
            .collect();
        let to = changed_rows
            .iter()
            .find(|a| a.id == case_id)
            .map(|a| a.rank)
            .or(from)
            .unwrap_or(1);
        self.apply_ranks("cases", &changed_rows)?;
        // E10a: ranks are global per lane/project (hidden cases may be renumbered to keep the
        // sequence dense), but the *report* of who moved only names cases the actor may see —
        // otherwise the response and the published `case.ranked` event would leak private ids.
        let visible: std::collections::HashSet<&str> = group
            .iter()
            .filter(|r| {
                let vis = Visibility::from_str(&r.visibility).unwrap_or(Visibility::Shared);
                self.can_view_in_org(
                    actor,
                    &r.owner_id,
                    vis,
                    Some(&r.assignee_id),
                    r.case_org_id.as_deref(),
                )
            })
            .map(|r| r.id.as_str())
            .collect();
        let renumbered: Vec<RankAssignment> = changed_rows
            .iter()
            .filter(|a| a.id != case_id && visible.contains(a.id.as_str()))
            .cloned()
            .collect();
        let outcome = RankOutcome {
            entity: "case".to_string(),
            id: case_id.to_string(),
            lane,
            project_id: project_id.clone(),
            from,
            to,
            changed: !changed_rows.is_empty(),
            renumbered,
        };
        if outcome.changed {
            self.record_event(
                &actor.id,
                "case.ranked",
                "case",
                case_id,
                serde_json::json!({
                    "title": case.title,
                    "lane": lane,
                    "group": project_id.clone().unwrap_or_else(|| format!("lane:{lane}")),
                    "from": from,
                    "to": to,
                    "renumbered": outcome.renumbered,
                }),
            )?;
        }
        Ok(outcome)
    }

    /// Moves an open project to `position` among the ranked open projects of its lane.
    /// Only humans may rank projects.
    pub fn rank_project(
        &self,
        actor: &Actor,
        project_id: &str,
        position: usize,
    ) -> Result<RankOutcome> {
        if position == 0 {
            bail!("position must be >= 1");
        }
        if actor.kind != "human" {
            bail!(DbError::Forbidden(format!(
                "only a human may rank projects (actor '{}' is {})",
                actor.id, actor.kind
            )));
        }
        let rows = self.load_open_project_rows()?;
        let me = rows.iter().find(|p| p.id == project_id).ok_or_else(|| {
            DbError::NotFound(format!(
                "open project '{project_id}' (closed/parked projects cannot be ranked)"
            ))
        })?;
        let vis = Visibility::from_str(&me.visibility).unwrap_or(Visibility::Shared);
        if !self.can_view_in_org(actor, &me.owner_id, vis, None, me.org_id.as_deref()) {
            bail!(DbError::Forbidden(format!(
                "project '{project_id}' is private or outside viewer orgs"
            )));
        }
        let lane = Lane::from_bucket(me.bucket.as_deref());
        let from = me.rank;
        let mut group: Vec<&OpenProjectRow> = rows
            .iter()
            .filter(|p| {
                p.id != project_id
                    && p.rank.is_some()
                    && Lane::from_bucket(p.bucket.as_deref()) == lane
            })
            .collect();
        group.sort_by(|a, b| (a.rank, &a.created_at, &a.id).cmp(&(b.rank, &b.created_at, &b.id)));
        let ids: Vec<String> = group.iter().map(|p| p.id.clone()).collect();
        let plan = plan_rank_move(&ids, project_id, position);
        let current: HashMap<&str, Option<i64>> = group
            .iter()
            .map(|p| (p.id.as_str(), p.rank))
            .chain(std::iter::once((project_id, from)))
            .collect();
        let changed_rows: Vec<RankAssignment> = plan
            .into_iter()
            .filter(|a| current.get(a.id.as_str()).copied().flatten() != Some(a.rank))
            .collect();
        let to = changed_rows
            .iter()
            .find(|a| a.id == project_id)
            .map(|a| a.rank)
            .or(from)
            .unwrap_or(1);
        self.apply_ranks("projects", &changed_rows)?;
        // E10a: report only projects the actor may see (see `rank_case`).
        let visible: std::collections::HashSet<&str> = group
            .iter()
            .filter(|p| {
                let vis = Visibility::from_str(&p.visibility).unwrap_or(Visibility::Shared);
                self.can_view_in_org(actor, &p.owner_id, vis, None, p.org_id.as_deref())
            })
            .map(|p| p.id.as_str())
            .collect();
        let renumbered: Vec<RankAssignment> = changed_rows
            .iter()
            .filter(|a| a.id != project_id && visible.contains(a.id.as_str()))
            .cloned()
            .collect();
        let outcome = RankOutcome {
            entity: "project".to_string(),
            id: project_id.to_string(),
            lane,
            project_id: None,
            from,
            to,
            changed: !changed_rows.is_empty(),
            renumbered,
        };
        if outcome.changed {
            self.record_event(
                &actor.id,
                "project.ranked",
                "project",
                project_id,
                serde_json::json!({
                    "title": me.title,
                    "lane": lane,
                    "from": from,
                    "to": to,
                    "renumbered": outcome.renumbered,
                }),
            )?;
        }
        Ok(outcome)
    }

    fn apply_ranks(&self, table: &str, rows: &[RankAssignment]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        for a in rows {
            tx.execute(
                &format!("UPDATE {table} SET rank = ?1 WHERE id = ?2"),
                params![a.rank, a.id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Dependencies
    // -----------------------------------------------------------------------

    /// Shortest chain `from -> ... -> to` following "waits on" edges, if one exists.
    fn dependency_path(&self, from: &str, to: &str) -> Result<Option<Vec<String>>> {
        let mut stmt = self
            .conn
            .prepare("SELECT depends_on_case_id FROM case_deps WHERE case_id = ?1")?;
        let mut seen: HashSet<String> = HashSet::new();
        let mut queue: std::collections::VecDeque<Vec<String>> = std::collections::VecDeque::new();
        queue.push_back(vec![from.to_string()]);
        seen.insert(from.to_string());
        while let Some(path) = queue.pop_front() {
            let last = path.last().expect("non-empty path").clone();
            if last == to {
                return Ok(Some(path));
            }
            let next: Vec<String> = stmt
                .query_map(params![last], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for n in next {
                if seen.insert(n.clone()) {
                    let mut p = path.clone();
                    p.push(n);
                    queue.push_back(p);
                }
            }
        }
        Ok(None)
    }

    /// `case_id` waits on `on_case_id`. Rejects self-references and cycles.
    /// Returns `false` when the dependency already existed.
    pub fn add_case_dependency(
        &self,
        actor: &Actor,
        case_id: &str,
        on_case_id: &str,
    ) -> Result<bool> {
        let case = self.get_case(actor, case_id)?;
        // E10a: the target must be visible to the actor, otherwise a dependency could be used
        // to probe (and later list in `blocked_by`) another person's private case.
        let on = self.get_case(actor, on_case_id)?;
        if case_id == on_case_id {
            bail!(DbError::Conflict(format!(
                "case '{case_id}' cannot depend on itself"
            )));
        }
        if case.status == Status::Closed {
            bail!(DbError::Conflict(format!(
                "case '{case_id}' is closed — it cannot get new dependencies"
            )));
        }
        if let Some(path) = self.dependency_path(on_case_id, case_id)? {
            bail!(DbError::Conflict(format!(
                "dependency cycle: {case_id} -> {}",
                path.join(" -> ")
            )));
        }
        let inserted = self.conn.execute(
            "INSERT OR IGNORE INTO case_deps (case_id, depends_on_case_id, created_at)
             VALUES (?1, ?2, ?3)",
            params![case_id, on_case_id, now_iso()],
        )?;
        if inserted == 0 {
            return Ok(false);
        }
        self.record_event(
            &actor.id,
            "case.dependency_added",
            "case",
            case_id,
            serde_json::json!({
                "title": case.title,
                "kind": "case",
                "depends_on": on_case_id,
                "depends_on_title": on.title,
                "depends_on_status": on.status.as_str(),
            }),
        )?;
        Ok(true)
    }

    /// `case_id` waits on a person. Returns `false` when that person was already set.
    pub fn add_person_dependency(
        &self,
        actor: &Actor,
        case_id: &str,
        person: &str,
    ) -> Result<bool> {
        let case = self.get_case(actor, case_id)?;
        let slug = slugify(person);
        if slug.is_empty() {
            bail!("person slug is empty");
        }
        if case.status == Status::Closed {
            bail!(DbError::Conflict(format!(
                "case '{case_id}' is closed — it cannot get new dependencies"
            )));
        }
        if case.waiting_on.as_deref() == Some(slug.as_str()) {
            return Ok(false);
        }
        self.conn.execute(
            "UPDATE cases SET waiting_on = ?1, waiting_since = ?2 WHERE id = ?3",
            params![slug, now_iso(), case_id],
        )?;
        self.record_event(
            &actor.id,
            "case.dependency_added",
            "case",
            case_id,
            serde_json::json!({
                "title": case.title,
                "kind": "person",
                "person": slug,
                "previous_person": case.waiting_on,
            }),
        )?;
        Ok(true)
    }

    /// Removes dependencies. Removing something that is not there is a `not found` error.
    pub fn remove_dependency(
        &self,
        actor: &Actor,
        case_id: &str,
        target: &UndependTarget,
    ) -> Result<()> {
        let case = self.get_case(actor, case_id)?;
        match target {
            UndependTarget::Case(on) => {
                let n = self.conn.execute(
                    "DELETE FROM case_deps WHERE case_id = ?1 AND depends_on_case_id = ?2",
                    params![case_id, on],
                )?;
                if n == 0 {
                    bail!(DbError::NotFound(format!(
                        "dependency '{case_id}' -> '{on}'"
                    )));
                }
                self.record_event(
                    &actor.id,
                    "case.dependency_removed",
                    "case",
                    case_id,
                    serde_json::json!({ "title": case.title, "kind": "case", "depends_on": on }),
                )?;
            }
            UndependTarget::Person => {
                let Some(person) = case.waiting_on.clone().filter(|w| !w.is_empty()) else {
                    bail!(DbError::NotFound(format!(
                        "person dependency on case '{case_id}'"
                    )));
                };
                self.conn.execute(
                    "UPDATE cases SET waiting_on = NULL, waiting_since = NULL WHERE id = ?1",
                    params![case_id],
                )?;
                self.record_event(
                    &actor.id,
                    "case.dependency_removed",
                    "case",
                    case_id,
                    serde_json::json!({ "title": case.title, "kind": "person", "person": person }),
                )?;
            }
            UndependTarget::All => {
                let mut stmt = self.conn.prepare(
                    "SELECT depends_on_case_id FROM case_deps WHERE case_id = ?1 ORDER BY depends_on_case_id",
                )?;
                let removed: Vec<String> = stmt
                    .query_map(params![case_id], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                drop(stmt);
                let person = case.waiting_on.clone().filter(|w| !w.is_empty());
                if removed.is_empty() && person.is_none() {
                    bail!(DbError::NotFound(format!(
                        "dependencies on case '{case_id}'"
                    )));
                }
                let tx = self.conn.unchecked_transaction()?;
                tx.execute("DELETE FROM case_deps WHERE case_id = ?1", params![case_id])?;
                tx.execute(
                    "UPDATE cases SET waiting_on = NULL, waiting_since = NULL WHERE id = ?1",
                    params![case_id],
                )?;
                tx.commit()?;
                self.record_event(
                    &actor.id,
                    "case.dependency_removed",
                    "case",
                    case_id,
                    serde_json::json!({
                        "title": case.title,
                        "kind": "all",
                        "depends_on": removed,
                        "person": person,
                    }),
                )?;
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Schedule
    // -----------------------------------------------------------------------

    /// Sets `not_before` (`YYYY-MM-DD`). Returns `false` when the date was already set.
    pub fn schedule_case(&self, actor: &Actor, case_id: &str, not_before: &str) -> Result<bool> {
        let date = parse_ymd(not_before)
            .ok_or_else(|| anyhow::anyhow!("invalid date '{not_before}' (expected YYYY-MM-DD)"))?;
        let date_s = date.format("%Y-%m-%d").to_string();
        let case = self.get_case(actor, case_id)?;
        if case.status == Status::Closed {
            bail!(DbError::Conflict(format!(
                "case '{case_id}' is closed — it cannot be scheduled"
            )));
        }
        if case.not_before.as_deref() == Some(date_s.as_str()) {
            return Ok(false);
        }
        self.conn.execute(
            "UPDATE cases SET not_before = ?1 WHERE id = ?2",
            params![date_s, case_id],
        )?;
        self.record_event(
            &actor.id,
            "case.scheduled",
            "case",
            case_id,
            serde_json::json!({
                "title": case.title,
                "not_before": date_s,
                "previous": case.not_before,
            }),
        )?;
        Ok(true)
    }

    pub fn unschedule_case(&self, actor: &Actor, case_id: &str) -> Result<()> {
        let case = self.get_case(actor, case_id)?;
        let Some(previous) = case.not_before.clone() else {
            bail!(DbError::NotFound(format!("not_before on case '{case_id}'")));
        };
        self.conn.execute(
            "UPDATE cases SET not_before = NULL WHERE id = ?1",
            params![case_id],
        )?;
        self.record_event(
            &actor.id,
            "case.scheduled",
            "case",
            case_id,
            serde_json::json!({
                "title": case.title,
                "not_before": serde_json::Value::Null,
                "previous": previous,
            }),
        )?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // import-vault support
    // -----------------------------------------------------------------------

    /// True when the case's queue state was ever changed through the CLI.
    pub fn has_cli_queue_events(&self, case_id: &str) -> Result<bool> {
        let kinds = CLI_QUEUE_EVENT_KINDS
            .iter()
            .map(|k| format!("'{k}'"))
            .collect::<Vec<_>>()
            .join(",");
        let found: Option<i64> = self
            .conn
            .query_row(
                &format!(
                    "SELECT 1 FROM events
                     WHERE entity_type = 'case' AND entity_id = ?1 AND event_kind IN ({kinds})
                     LIMIT 1"
                ),
                params![case_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Fills `rank`, `not_before` and `waiting_on` from vault frontmatter, but only where the
    /// database value is still NULL and the CLI has never touched the case. Never overwrites,
    /// never clears, writes no events.
    pub fn apply_imported_queue_fields(
        &self,
        case_id: &str,
        f: &ImportedQueueFields,
    ) -> Result<()> {
        if f.rank.is_none() && f.not_before.is_none() && f.waiting_on.is_none() {
            return Ok(());
        }
        if self.has_cli_queue_events(case_id)? {
            return Ok(());
        }
        if let Some(rank) = f.rank {
            self.conn.execute(
                "UPDATE cases SET rank = ?1 WHERE id = ?2 AND rank IS NULL",
                params![rank, case_id],
            )?;
        }
        if let Some(ref nb) = f.not_before {
            self.conn.execute(
                "UPDATE cases SET not_before = ?1 WHERE id = ?2 AND not_before IS NULL",
                params![nb, case_id],
            )?;
        }
        if let Some(ref who) = f.waiting_on {
            self.conn.execute(
                "UPDATE cases SET waiting_on = ?1, waiting_since = ?2
                 WHERE id = ?3 AND (waiting_on IS NULL OR waiting_on = '')",
                params![who, now_iso(), case_id],
            )?;
        }
        Ok(())
    }

    /// Adds `after:` edges from vault frontmatter (additive; skipped when the CLI has touched
    /// the case). Returns human-readable warnings for everything that was skipped.
    pub fn apply_imported_after(&self, case_id: &str, after: &[String]) -> Result<Vec<String>> {
        let mut warnings = Vec::new();
        if after.is_empty() || self.has_cli_queue_events(case_id)? {
            return Ok(warnings);
        }
        for dep in after {
            if dep == case_id {
                warnings.push(format!("case {case_id}: after: refers to itself"));
                continue;
            }
            if self.existing_id("cases", Some(dep))?.is_none() {
                warnings.push(format!("case {case_id}: after: unknown case '{dep}'"));
                continue;
            }
            if let Some(path) = self.dependency_path(dep, case_id)? {
                warnings.push(format!(
                    "case {case_id}: after: '{dep}' would create a cycle ({case_id} -> {})",
                    path.join(" -> ")
                ));
                continue;
            }
            self.conn.execute(
                "INSERT OR IGNORE INTO case_deps (case_id, depends_on_case_id, created_at)
                 VALUES (?1, ?2, ?3)",
                params![case_id, dep, now_iso()],
            )?;
        }
        Ok(warnings)
    }

    // -----------------------------------------------------------------------
    // next / summary integration
    // -----------------------------------------------------------------------

    /// Ids of the cases an actor may claim next: `status = active`, assigned to `actor`,
    /// state `redo`, in queue order (lane `arbete` then `liv`, or only `lane`).
    pub fn claimable_case_ids(&self, actor: &Actor, lane: Option<Lane>) -> Result<Vec<String>> {
        let report = self.queue(
            actor,
            &QueueFilter {
                lane,
                state: StateFilter::Only(QueueState::Redo),
                limit: None,
            },
        )?;
        Ok(report
            .items
            .into_iter()
            .filter(|i| i.status == "active" && i.assignee_id == actor.id)
            .map(|i| i.id)
            .collect())
    }
}

// ---------------------------------------------------------------------------
// Unit tests for the pure parts
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn noon(y: i32, m: u32, d: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(y, m, d, 12, 0, 0).unwrap()
    }

    #[test]
    fn derive_precedence_beroende_over_schemalagt_over_redo() {
        let now = noon(2026, 12, 10);
        assert_eq!(
            derive_state(now, None, None, false, None).0,
            QueueState::Redo
        );
        assert_eq!(
            derive_state(now, Some("2026-12-11"), None, false, None).0,
            QueueState::Schemalagt
        );
        assert_eq!(
            derive_state(now, Some("2026-12-10"), None, false, None).0,
            QueueState::Redo,
            "not_before today is already ready"
        );
        assert_eq!(
            derive_state(now, Some("2026-12-11"), None, true, None).0,
            QueueState::Beroende
        );
        assert_eq!(
            derive_state(now, None, None, false, Some("anna")).0,
            QueueState::Beroende
        );
        assert_eq!(
            derive_state(now, None, None, false, Some("  ")).0,
            QueueState::Redo
        );
    }

    #[test]
    fn deadline_wakes_scheduled_but_not_dependent() {
        let now = noon(2026, 12, 10);
        let (s, f) = derive_state(now, Some("2027-01-15"), Some("2026-12-12"), false, None);
        assert_eq!(s, QueueState::Redo);
        assert!(f.contains(&"vaknad_av_deadline") && f.contains(&"deadline_72h"));
        let (s, _) = derive_state(now, Some("2027-01-15"), Some("2026-12-20"), false, None);
        assert_eq!(s, QueueState::Schemalagt);
        let (s, f) = derive_state(now, None, Some("2026-12-12"), false, Some("anna"));
        assert_eq!(s, QueueState::Beroende);
        assert!(f.contains(&"deadline_blockerad"));
    }

    #[test]
    fn date_only_deadline_is_overdue_only_after_the_day() {
        let now = noon(2026, 12, 10);
        let (_, f) = derive_state(now, None, Some("2026-12-10"), false, None);
        assert!(!f.contains(&"deadline_forsenad"));
        let (_, f) = derive_state(now, None, Some("2026-12-09"), false, None);
        assert!(f.contains(&"deadline_forsenad"));
    }

    #[test]
    fn plan_rank_move_is_dense_and_clamped() {
        let g: Vec<String> = ["a", "b", "c"].iter().map(|s| s.to_string()).collect();
        let ids = |plan: &[RankAssignment]| {
            plan.iter()
                .map(|a| a.id.clone())
                .collect::<Vec<_>>()
                .join("")
        };
        let p = plan_rank_move(&g, "x", 1);
        assert_eq!(ids(&p), "xabc");
        assert_eq!(
            p.iter().map(|a| a.rank).collect::<Vec<_>>(),
            vec![1, 2, 3, 4]
        );
        assert_eq!(ids(&plan_rank_move(&g, "x", 3)), "abxc");
        assert_eq!(ids(&plan_rank_move(&g, "x", 99)), "abcx");
        // moving a member that is already in the group
        assert_eq!(ids(&plan_rank_move(&g, "a", 3)), "bca");
    }

    #[test]
    fn ymd_is_strict() {
        assert!(parse_ymd("2026-12-10").is_some());
        assert!(parse_ymd("2026-1-5").is_none());
        assert!(parse_ymd("imorgon").is_none());
        assert!(parse_ymd("2026-02-30").is_none());
    }
}

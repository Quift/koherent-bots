use anyhow::{Context, Result};
use clap::parser::ValueSource;
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use koherent::crm::{
    BatchCreateDealsRequest, CrmAccount, CrmAccountFilter, CrmContact, CrmDeal, CrmDealDetail,
    CrmInteraction, CrmPipeline, CrmPipelineBoard, CrmStage, MoveDealResult, NewCrmAccount,
    NewCrmContact, NewCrmInteraction, NewCrmPipeline, NewCrmStage, BatchCreateDealsResult,
};
use koherent::finance::{
    ConsultingSummary, FinBook, FinInvoice, FinTimeEntry, FinVoucher, FinancialReport,
    HouseholdBudgetReport, NewFinBook, NewFinInvoice, NewFinTimeEntry, NewFinVoucher,
    NewFinVoucherLine,
};
use koherent::db::Database;
use koherent::hermes1::default_hermes_kanban_db;
use koherent::mcp::run_mcp_stdio;
use koherent::migrate::default_archive_dir;
use koherent::models::{
    AgentState, Case, CaseFilter, NewCase, NewNotification, Priority, Status, SummaryPayload, Task,
    Visibility,
};
use koherent::ooda::NewDocument;
use koherent::queue::{Lane, QueueFilter, QueueReport, StateFilter, UndependTarget};
use koherent::server::{AppState, build_router};
use koherent::storage::DEFAULT_HEAVY_THRESHOLD_BYTES;
use koherent::vault::import_vault_with;
use std::path::PathBuf;
use std::sync::Arc;

fn default_db_path() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("koherent/koherent.db")
}

#[derive(Debug, Parser)]
#[command(
    name = "koherent",
    version,
    about = "Koherent Bots — Local-first Human & Agentic Life OS Engine (work.koherent.se)"
)]
struct Cli {
    /// Path to SQLite database
    #[arg(long, env = "KOHERENT_DB", default_value_os_t = default_db_path())]
    db: PathBuf,

    /// Actor executing the command (pierre-emil, solveig, hermes, claude-code, ...)
    #[arg(long, env = "KOHERENT_ACTOR", default_value = "pierre-emil")]
    actor: String,

    /// Emit machine-readable JSON output for agents and scripts
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Show active "Now" focus, human gates, active agent runs, and document health
    Summary,

    /// List open cases (filtered by status, assignee, project, or agent_state)
    Cases {
        #[arg(long)]
        status: Option<Status>,
        #[arg(long)]
        assignee: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        agent_state: Option<AgentState>,
        #[arg(long)]
        all: bool,
    },

    /// Show details and tasks for a single case
    Show { case_id: String },

    /// Add a new case (or assign directly to hermes/solveig/pierre-emil)
    Add {
        title: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        pillar: Option<String>,
        #[arg(long, default_value = "medium")]
        priority: Priority,
        #[arg(long)]
        assignee: Option<String>,
        #[arg(long, default_value = "shared")]
        visibility: Visibility,
        #[arg(long)]
        workflow: Option<String>,
        #[arg(long)]
        planned_start: Option<String>,
        #[arg(long)]
        planned_end: Option<String>,
        #[arg(long)]
        due: Option<String>,
        #[arg(long)]
        minutes: Option<i64>,
        #[arg(long, default_value = "")]
        body: String,
    },

    /// Set a case as your single active "Now" focus item (for the Omarchy Bar)
    Now { case_id: String },

    /// Atomically claim/lock a case for an agent or work session
    Claim {
        case_id: String,
        #[arg(long)]
        session: String,
    },

    /// Open a human decision gate (transitions case to blocked_on_human)
    Gate {
        case_id: String,
        #[arg(long)]
        prompt: String,
        #[arg(long)]
        human: Option<String>,
    },

    /// Resolve an open human gate and hand back to an agent or human
    ResolveGate {
        case_id: String,
        #[arg(long)]
        decision: String,
        #[arg(long, default_value = "hermes")]
        next_assignee: String,
    },

    /// Close a case with an outcome note
    Close {
        case_id: String,
        #[arg(long, default_value = "done")]
        outcome: String,
    },

    /// Manage tasks (checkbox items) inside cases
    Task {
        #[command(subcommand)]
        action: TaskCommands,
    },

    /// Manage Document Manifests & upstream dependencies
    Doc {
        #[command(subcommand)]
        action: DocCommands,
    },

    /// Run OODA loop inspections across registered documents and projects
    Ooda {
        #[command(subcommand)]
        action: OodaCommands,
    },

    /// Manage Bearer API tokens for Omarchy Bar, CLI, and Hermes agents
    Token {
        #[command(subcommand)]
        action: TokenCommands,
    },

    /// Hot/Cold media tiering (BLAKE3 verify-before-evict) and hourly Zyxel NAS backups
    Storage {
        #[command(subcommand)]
        action: StorageCommands,
    },

    /// Non-destructively import Pillars, Goals, Contracts, Projects, Cases & Tasks from Vault
    ImportVault {
        #[arg(default_value = "/home/pierre-emil/Documents")]
        vault_dir: PathBuf,
        /// Force the pre-E11 behaviour even after `import-records planning` has run
        /// (overwrites database planning texts with the vault files)
        #[arg(long)]
        legacy_overwrite: bool,
    },

    /// E11: import vault documents (books, briefings, journal, planning texts) as database records
    ImportRecords {
        #[arg(default_value = "/home/pierre-emil/Documents")]
        vault_dir: PathBuf,
        /// Only these categories (comma-separated: books,briefings,journal,planning)
        #[arg(long, value_delimiter = ',')]
        only: Vec<String>,
        /// Do everything, then roll the transaction back (report exactly what a run would do)
        #[arg(long)]
        dry_run: bool,
    },

    /// E11: full-text search (FTS5) over books, briefings, journal and planning texts
    Search {
        query: String,
        /// Restrict to kinds (repeatable): book, briefing, journal, planning, case, pillar, goal, project, contract
        #[arg(long)]
        kind: Vec<String>,
        #[arg(long, default_value_t = 10)]
        limit: usize,
        /// Treat the query as raw FTS5 syntax instead of quoted words
        #[arg(long)]
        raw: bool,
    },

    /// E11: the library (books and chapters as records)
    Book {
        #[command(subcommand)]
        action: BookCommands,
    },

    /// E11: read a record's text and version history without files
    Record {
        #[command(subcommand)]
        action: RecordCommands,
    },

    /// E11: the vault purge proposal (file -> record id or "skill duplicate"); never touches the vault
    PurgeRecords {
        #[arg(default_value = "/home/pierre-emil/Documents")]
        vault_dir: PathBuf,
        /// Write the markdown report here (stdout without --out)
        #[arg(long)]
        out: Option<PathBuf>,
    },

    /// E12a: the context map for a Hermes kanban card (pillar → goal → contract → project → ärende → kort)
    Map {
        /// Kanban card id (e.g. $HERMES_KANBAN_TASK)
        task: String,
        /// Lift the 45-line budget and the 100-char cap (never the tenant fence)
        #[arg(long)]
        full: bool,
        /// Override the card's tenant (debug only; the §5.2 limit says: don't)
        #[arg(long)]
        tenant: Option<String>,
        /// The kanban db to read the card from (env order otherwise)
        #[arg(long)]
        kanban_db: Option<PathBuf>,
        /// Vault root for vault-relative paths (~/Documents/Pierre-Emil by default)
        #[arg(long)]
        vault_dir: Option<PathBuf>,
    },

    /// E12a: the read-only tidy scanner (proposals only, nothing applied)
    Tidy {
        #[command(subcommand)]
        action: TidyCommands,
    },

    /// Atomically claim the next ready agent case (queue order) or OODA task (used by Hermes cron/workers)
    Next {
        #[arg(long, default_value = "hermes-worker")]
        session: String,
        /// Only claim from this lane (default: arbete, then liv)
        #[arg(long)]
        lane: Option<Lane>,
    },

    /// The priority queue: open cases ranked per lane, in state redo / schemalagt / beroende
    Queue {
        #[arg(long)]
        lane: Option<Lane>,
        /// redo (default) | schemalagt | beroende | alla
        #[arg(long, default_value = "redo")]
        state: StateFilter,
        #[arg(long)]
        limit: Option<usize>,
    },

    /// Move a project or case to a position in its rank group (renumbers 1..n)
    Rank {
        #[command(subcommand)]
        action: RankCommands,
    },

    /// Make a case wait for another case (--on) or for a person (--on-person)
    Depend {
        case_id: String,
        #[arg(
            long,
            conflicts_with = "on_person",
            required_unless_present = "on_person"
        )]
        on: Option<String>,
        #[arg(long)]
        on_person: Option<String>,
    },

    /// Remove a dependency (--on <case> | --person); without flags removes all of them
    Undepend {
        case_id: String,
        #[arg(long, conflicts_with = "person")]
        on: Option<String>,
        #[arg(long)]
        person: bool,
    },

    /// Do not start before a date (real external date or "not before X"), YYYY-MM-DD
    Schedule {
        case_id: String,
        #[arg(long)]
        not_before: String,
    },

    /// Clear not_before
    Unschedule { case_id: String },

    /// Send, list, or dismiss multi-device notifications across Omarchy desktops & GrapheneOS
    Notify {
        title: String,
        #[arg(default_value = "")]
        body: String,
        #[arg(long, default_value = "pierre-emil")]
        to: String,
        #[arg(long, default_value = "normal")]
        urgency: String,
        #[arg(long)]
        glyph: Option<String>,
        #[arg(long)]
        sticky: bool,
        #[arg(long)]
        case: Option<String>,
        #[arg(long)]
        action: Option<String>,
        #[arg(long)]
        replace_key: Option<String>,
    },

    /// Acknowledge or dismiss notifications (used by the Omarchy Tasks bar panel)
    Notifications {
        #[command(subcommand)]
        action: NotificationCommands,
    },

    /// Two-way integration with Hermes 1.0 ("Olympus") unified kanban.db
    Hermes {
        #[command(subcommand)]
        action: HermesCommands,
    },

    /// Multi-tenant organization management (personal/ + professional/, client onboarding & active/inactive fencing)
    Org {
        #[command(subcommand)]
        action: OrgCommands,
    },

    /// E13 AI-Native Sales & CRM Pipelines (Universe accounts, contacts, pipes, batch deals, artifacts)
    Crm {
        #[command(subcommand)]
        action: CrmCommands,
    },

    /// E14 Multi-Entity Ledger, BAS 2026 / SIE 4, Household Budget & Consulting Billing
    Fin {
        #[command(subcommand)]
        action: FinCommands,
    },

    /// One-time Vault cutover migration (pre-flight backup -> import -> personal/ & professional/ -> retire planning/)
    MigrateVault {
        #[arg(default_value = "/home/pierre-emil/Documents")]
        vault_dir: PathBuf,
        /// Execute the live cutover (omit for safe --dry-run preview)
        #[arg(long)]
        cutover: bool,
        /// Directory for pre-flight tar.gz backup and retired planning/ archive
        #[arg(long, default_value_os_t = default_archive_dir())]
        archive_dir: PathBuf,
    },

    /// Two-way Google Calendar sync (pulls meetings into koherent.db/ICS and pushes tasks to "Koherent" sub-calendar)
    Gcal {
        #[command(subcommand)]
        action: GcalCommands,
    },

    /// Run the JSON-RPC 2.0 Model Context Protocol (MCP) server over stdin/stdout
    Mcp,

    /// Run the HTTP REST + SSE daemon (koherentd)
    Serve {
        #[arg(long, env = "KOHERENT_BIND", default_value = "127.0.0.1:8787")]
        bind: String,
        /// Optional dev-only fallback actor on 127.0.0.1 when no Bearer token is supplied
        #[arg(long)]
        allow_local_dev: Option<String>,
    },

    /// Client mode only: follow the server's event stream and keep bar-<actor>.json +
    /// calendar-<actor>.ics current (requires KOHERENT_URL + token). Runs until stopped.
    Watch {
        /// Output directory (default: the same dir koherent.db would live in)
        #[arg(long)]
        out_dir: Option<PathBuf>,
        /// Refresh once and exit (for tests / cron)
        #[arg(long)]
        once: bool,
    },
}

#[derive(Debug, Subcommand)]
enum TidyCommands {
    /// Scan for org_id/kaid proposals and write them as files under --out (read-only)
    Scan {
        /// Comma-separated jobs: org-backfill, case-link
        #[arg(long)]
        jobs: String,
        /// Output directory (default ~/.local/share/koherent/tidy/)
        #[arg(long)]
        out: Option<PathBuf>,
        /// The kanban db to read cards from (env order otherwise)
        #[arg(long)]
        kanban_db: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum RankCommands {
    /// Rank a project among the open projects of its lane (humans only)
    Project { id: String, position: usize },
    /// Rank a case inside its project (or its lane when it has no project)
    Case { id: String, position: usize },
}

#[derive(Debug, Subcommand)]
enum BookCommands {
    /// List the books (author, title, chapters, bytes)
    List,
    /// Show a book's chapter index, or one chapter's full text
    Show {
        /// Book id, or a word matching exactly one book (id/title/author)
        book: String,
        /// Chapter stem (chapter-03), number, or full id
        chapter: Option<String>,
        #[arg(long)]
        version: Option<i64>,
    },
}

#[derive(Debug, Subcommand)]
enum RecordCommands {
    /// List briefings or journal entries (newest first)
    List {
        /// briefing | journal
        kind: String,
        #[arg(long)]
        owner: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Show a record's text (a past version with --version; 0 = diverged vault snapshot)
    Show {
        kind: String,
        id: String,
        #[arg(long)]
        version: Option<i64>,
    },
    /// Version history: current first, then superseded, then diverged vault snapshots
    History { kind: String, id: String },
}

fn print_queue_text(rep: &QueueReport) {
    let mut current: Option<(String, String)> = None;
    for it in &rep.items {
        let key = (it.lane.to_string(), it.state.to_string());
        if current.as_ref() != Some(&key) {
            let c = rep
                .counts
                .get(it.lane.as_str())
                .copied()
                .unwrap_or_default();
            println!(
                "\n== {} / {} ==  (redo {} | schemalagt {} | beroende {})",
                key.0, key.1, c.redo, c.schemalagt, c.beroende
            );
            current = Some(key);
        }
        let pos = it
            .position
            .map(|p| format!("{p:>3}."))
            .unwrap_or_else(|| "   -".to_string());
        let mut extra = Vec::new();
        if let Some(ref nb) = it.not_before {
            extra.push(format!("från {nb}"));
        }
        if let Some(ref w) = it.waiting_on {
            extra.push(format!("väntar på @{w}"));
        }
        if !it.blocked_by.is_empty() {
            extra.push(format!("efter {}", it.blocked_by.join(", ")));
        }
        if let Some(ref d) = it.due_at {
            extra.push(format!("deadline {d}"));
        }
        let flags = if it.flags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", it.flags.join(","))
        };
        let extra = if extra.is_empty() {
            String::new()
        } else {
            format!(" ({})", extra.join("; "))
        };
        println!(
            "{pos} [{:<8}] {} ({}){extra}{flags}",
            it.priority, it.title, it.id
        );
    }
    let t = rep.counts.get("total").copied().unwrap_or_default();
    println!(
        "\nTotal öppna: {} (redo {} | schemalagt {} | beroende {}) — {}",
        t.total(),
        t.redo,
        t.schemalagt,
        t.beroende,
        rep.today
    );
}

/// Text rendering for `summary` (shared by local and client mode so output is identical).
fn print_summary_text(s: &SummaryPayload) {
    println!("=== Koherent Summary ({}) ===", s.actor_id);
    if let Some(ref nc) = s.now_case {
        println!("NOW: [{}] {} ({})", nc.priority, nc.title, nc.id);
        for t in &s.now_case_tasks {
            let box_ch = if t.done { "x" } else { " " };
            println!("   - [{box_ch}] {} ({})", t.title, t.id);
        }
    } else {
        println!("NOW: (none selected — use `koherent now <case_id>`)");
    }
    println!(
        "Open cases: {} | Human gates: {} | Agent runs: {} | Docs: {} fresh / {} stale / {} missing",
        s.open_cases_count,
        s.human_gates.len(),
        s.active_agent_runs.len(),
        s.doc_health.fresh,
        s.doc_health.stale,
        s.doc_health.missing
    );
    for l in &s.queue {
        println!(
            "Kö {}: {} redo | {} schemalagda | {} beroende",
            l.lane, l.ready_count, l.scheduled_count, l.dependent_count
        );
        for (i, it) in l.top_ready.iter().enumerate() {
            println!("  {}. [{}] {} ({})", i + 1, it.priority, it.title, it.id);
        }
        for it in &l.waking_today {
            println!("  ⏰ vaknar i dag: {} ({})", it.title, it.id);
        }
    }
    for g in &s.human_gates {
        println!(
            "  ! GATE [{}]: {}",
            g.id,
            g.gate_prompt.as_deref().unwrap_or(&g.status_detail)
        );
    }
    if !s.upcoming_meetings.is_empty() {
        println!("Meetings (today + tomorrow):");
        for ev in &s.upcoming_meetings {
            let when = if ev.all_day {
                format!("{} (all day)", ev.start_at)
            } else {
                let fmt = |raw: &str| {
                    koherent::db::parse_calendar_instant(raw)
                        .map(|d| {
                            d.with_timezone(&chrono::Local)
                                .format("%a %d %b %H:%M")
                                .to_string()
                        })
                        .unwrap_or_else(|| raw.to_string())
                };
                let end = koherent::db::parse_calendar_instant(&ev.end_at)
                    .map(|d| d.with_timezone(&chrono::Local).format("%H:%M").to_string())
                    .unwrap_or_default();
                format!("{}–{}", fmt(&ev.start_at), end)
            };
            let loc = if ev.location.trim().is_empty() {
                String::new()
            } else {
                format!(" @ {}", ev.location.trim())
            };
            println!("  • {when}  {}{loc}", ev.title);
        }
    }
}

fn print_cases_text(cases: &[Case]) {
    for c in cases {
        let now_mark = if c.is_now { "★ " } else { "  " };
        println!(
            "{now_mark}[{:<8}] {:<7} @{:<11} {} ({})",
            c.priority.as_str(),
            c.status.as_str(),
            c.assignee_id,
            c.title,
            c.id
        );
    }
    println!("Total: {}", cases.len());
}

fn print_show_text(c: &Case, tasks: &[Task]) {
    println!("# {} ({})", c.title, c.id);
    println!(
        "Status: {} {} | Priority: {} | Assignee: {} | Agent: {}",
        c.status,
        if c.status_detail.is_empty() {
            String::new()
        } else {
            format!("— {}", c.status_detail)
        },
        c.priority,
        c.assignee_id,
        c.agent_state.as_str()
    );
    if !tasks.is_empty() {
        println!("\nTasks:");
        for t in tasks {
            println!(
                "  - [{}] {} ({})",
                if t.done { "x" } else { " " },
                t.title,
                t.id
            );
        }
    }
}

#[derive(Debug, Subcommand)]
enum TaskCommands {
    Add {
        case_id: String,
        title: String,
        #[arg(long)]
        assignee: Option<String>,
    },
    Toggle {
        task_id: String,
    },
}

#[derive(Debug, Subcommand)]
enum DocCommands {
    Register {
        #[arg(long)]
        title: String,
        #[arg(long)]
        path: PathBuf,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        case: Option<String>,
        #[arg(long, default_value = "deliverable")]
        kind: String,
        #[arg(long, default_value = "hermes")]
        assignee: String,
        #[arg(long)]
        max_age_days: Option<i64>,
        #[arg(long)]
        workflow: Option<String>,
    },
    Depend {
        doc_id: String,
        #[arg(long)]
        on: String,
    },
    Verify {
        doc_id: String,
    },
    List {
        #[arg(long)]
        project: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum OodaCommands {
    /// Scan all registered documents for missing files, upstream BLAKE3 drift, or expired freshness
    Scan,
}

#[derive(Debug, Subcommand)]
enum TokenCommands {
    Create {
        #[arg(long)]
        for_actor: String,
        #[arg(long, default_value = "default")]
        label: String,
    },
}

#[derive(Debug, Subcommand)]
enum NotificationCommands {
    List,
    AckDesktop { notification_id: String },
    Dismiss { id_or_all: String },
}

#[derive(Debug, Subcommand)]
enum GcalCommands {
    /// Sync Google Calendar <-> koherent.db and refresh calendar-<actor>.ics for the Omarchy bar
    Sync {
        /// Path to Google OAuth credentials JSON (defaults to ~/.google_workspace_mcp/credentials/pierre-emil@koherent.se.json)
        #[arg(long, env = "KOHERENT_GCAL_CREDENTIALS", default_value_os_t = koherent::gcal::default_credentials_path())]
        credentials: PathBuf,
        /// Preview sync without modifying koherent.db or Google Calendar
        #[arg(long)]
        dry_run: bool,
        /// Only pull Google Calendar events into koherent.db (skip pushing Koherent tasks to Google)
        #[arg(long)]
        no_push: bool,
    },
    /// List upcoming synced Google Calendar events from local koherent.db
    List {
        #[arg(long, default_value_t = 14)]
        days: i64,
    },
}

#[derive(Debug, Subcommand)]
enum HermesCommands {
    /// Run full two-way reconciliation between koherent.db and Hermes 1.0 ~/.hermes/kanban.db
    /// (client mode: the REST bridge between the server and this laptop's own kanban.db)
    Sync {
        /// Hermes kanban.db. Local mode: `HERMES_KANBAN_DB` (default koherent.db). Client mode
        /// (`KOHERENT_URL`): this laptop's own `~/.hermes/kanban.db`.
        #[arg(long, env = "KOHERENT_HERMES_KANBAN_DB")]
        kanban_db: Option<PathBuf>,
        #[arg(long, default_value = "default")]
        profile: String,
    },
    /// Dispatch a Koherent case directly into Hermes 1.0 kanban.db (--goal + koherent skill)
    Dispatch {
        case_id: String,
        /// Hermes kanban.db. Local mode: `HERMES_KANBAN_DB` (default koherent.db). Client mode
        /// (`KOHERENT_URL`): this laptop's own `~/.hermes/kanban.db`.
        #[arg(long, env = "KOHERENT_HERMES_KANBAN_DB")]
        kanban_db: Option<PathBuf>,
        #[arg(long, default_value = "default")]
        profile: String,
    },
    /// Reply to and unblock a Hermes 1.0 human wait (kanban-empowered or blocked card)
    Reply {
        case_or_hermes_id: String,
        #[arg(long)]
        message: String,
        /// Hermes kanban.db. Local mode: `HERMES_KANBAN_DB` (default koherent.db). Client mode
        /// (`KOHERENT_URL`): this laptop's own `~/.hermes/kanban.db`.
        #[arg(long, env = "KOHERENT_HERMES_KANBAN_DB")]
        kanban_db: Option<PathBuf>,
    },
    /// Deterministic archivist post-exit hook (BLAKE3 verify + case closure + gate sync)
    OnExit {
        #[arg(long)]
        task_id: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum OrgCommands {
    /// List organizations visible to the active actor
    List,
    /// Initialize a new consulting client under <vault>/professional/<slug>/ with F1–F9 pillars & Scout onboarding card
    InitClient {
        slug: String,
        #[arg(long, default_value = "/home/pierre-emil/Documents")]
        vault: PathBuf,
    },
    /// Flip an org between active and inactive (freezes Hermes kanban, skips OODA, optionally offloads cold NAS media)
    SetStatus {
        org_id: String,
        status: String,
        #[arg(long)]
        offload: bool,
        #[arg(
            long,
            env = "KOHERENT_NAS_COLD_DIR",
            default_value = koherent::storage::DEFAULT_NAS_COLD_DIR
        )]
        nas_cold_dir: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum StorageCommands {
    /// Offload heavy files (>=10 MiB, preserving .md/text) for a project to the Zyxel NAS cold folder
    Offload {
        project_id: String,
        #[arg(
            long,
            env = "KOHERENT_NAS_COLD_DIR",
            default_value = koherent::storage::DEFAULT_NAS_COLD_DIR
        )]
        nas_cold_dir: PathBuf,
        #[arg(long, default_value_t = DEFAULT_HEAVY_THRESHOLD_BYTES)]
        threshold_bytes: u64,
        #[arg(long)]
        dry_run: bool,
    },
    /// Re-hydrate cold NAS media files for a project back onto local storage with BLAKE3 verification
    Hydrate { project_id: String },
    /// Sweep closed/parked projects older than grace_days (default 7d) to the Zyxel NAS
    Sweep {
        #[arg(
            long,
            env = "KOHERENT_NAS_COLD_DIR",
            default_value = koherent::storage::DEFAULT_NAS_COLD_DIR
        )]
        nas_cold_dir: PathBuf,
        #[arg(long, default_value_t = 7)]
        grace_days: i64,
        #[arg(long, default_value_t = DEFAULT_HEAVY_THRESHOLD_BYTES)]
        threshold_bytes: u64,
        #[arg(long)]
        dry_run: bool,
    },
    /// Run online SQLite VACUUM INTO snapshot + incremental backup to the Zyxel NAS
    Backup {
        #[arg(
            long,
            env = "KOHERENT_NAS_BACKUP_DIR",
            default_value = koherent::storage::DEFAULT_NAS_BACKUP_DIR
        )]
        nas_backup_dir: PathBuf,
        #[arg(long)]
        watch: Vec<PathBuf>,
        /// Keep the newest N timestamped snapshots on the NAS (0 = keep all)
        #[arg(long, default_value_t = koherent::storage::DEFAULT_BACKUP_KEEP)]
        keep: usize,
    },
}

#[derive(Debug, Subcommand)]
enum CrmCommands {
    /// Target organizations (Universe)
    Account {
        #[command(subcommand)]
        action: CrmAccountCommands,
    },
    /// People & contact paths
    Contact {
        #[command(subcommand)]
        action: CrmContactCommands,
    },
    /// Sales & AI-production pipelines and stages
    Pipe {
        #[command(subcommand)]
        action: CrmPipeCommands,
    },
    /// Deals moving through pipelines (mass-create, move, dispatch to cases, attach artifacts)
    Deal {
        #[command(subcommand)]
        action: CrmDealCommands,
    },
}

#[derive(Debug, Subcommand)]
enum CrmAccountCommands {
    List {
        #[arg(long)]
        org: Option<String>,
        #[arg(long)]
        segment: Option<String>,
        #[arg(long)]
        country: Option<String>,
        #[arg(long)]
        tier: Option<String>,
        /// Filter by tag (comma-separated for AND)
        #[arg(long)]
        tag: Option<String>,
        #[arg(long)]
        q: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Add or remove tags on an account
    Tag {
        account_id: String,
        #[arg(long)]
        add: Vec<String>,
        #[arg(long)]
        remove: Vec<String>,
    },
    Add {
        #[arg(long)]
        org: String,
        #[arg(long)]
        name: String,
        #[arg(long, default_value = "")]
        segment: String,
        #[arg(long, default_value = "")]
        country: String,
        #[arg(long, default_value = "")]
        region: String,
        #[arg(long, default_value = "B")]
        tier: String,
        #[arg(long, default_value = "")]
        website: String,
        #[arg(long, default_value = "")]
        size_signal: String,
        #[arg(long, default_value = "")]
        why_now: String,
        #[arg(long, default_value = "")]
        dm_role: String,
        #[arg(long, default_value = "")]
        source: String,
    },
}

#[derive(Debug, Subcommand)]
enum CrmContactCommands {
    List {
        #[arg(long)]
        org: Option<String>,
        #[arg(long)]
        account: Option<String>,
        #[arg(long)]
        q: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    Add {
        #[arg(long)]
        org: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        account: Option<String>,
        #[arg(long, default_value = "")]
        role: String,
        #[arg(long, default_value = "")]
        email: String,
        #[arg(long, default_value = "")]
        phone: String,
        #[arg(long, default_value = "")]
        quality: String,
        #[arg(long, default_value = "")]
        source: String,
        #[arg(long, default_value = "prospect")]
        relation: String,
    },
}

#[derive(Debug, Subcommand)]
enum CrmPipeCommands {
    List {
        #[arg(long)]
        org: Option<String>,
    },
    Create {
        #[arg(long)]
        org: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        id: Option<String>,
        #[arg(long, default_value = "")]
        description: String,
        /// Preset stages: ai-native-b2b | podcast | investor | consulting
        #[arg(long, default_value = "ai-native-b2b")]
        preset: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        contract: Option<String>,
        #[arg(long, default_value = "SEK")]
        currency: String,
    },
    Show {
        pipeline_id: String,
    },
    StageAdd {
        pipeline_id: String,
        #[arg(long)]
        name: String,
        /// intake | agent | gate | outreach | human | won | lost | parked
        #[arg(long, default_value = "agent")]
        kind: String,
        #[arg(long)]
        position: Option<i64>,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        skill: Option<String>,
        #[arg(long, default_value = "")]
        artifact: String,
        #[arg(long, default_value = "")]
        prompt: String,
        #[arg(long)]
        auto_case: bool,
    },
}

#[derive(Debug, Subcommand)]
enum CrmDealCommands {
    /// Mass-create deals in a pipeline from a filtered Universe selection (idempotent)
    BatchCreate {
        pipeline_id: String,
        #[arg(long)]
        org: Option<String>,
        #[arg(long)]
        segment: Option<String>,
        #[arg(long)]
        country: Option<String>,
        #[arg(long)]
        tier: Option<String>,
        #[arg(long)]
        tag: Option<String>,
        #[arg(long)]
        q: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long)]
        stage: Option<String>,
        #[arg(long)]
        priority: Option<String>,
    },
    List {
        #[arg(long)]
        pipeline: Option<String>,
        #[arg(long)]
        stage: Option<String>,
        #[arg(long)]
        org: Option<String>,
    },
    Show {
        deal_id: String,
    },
    Move {
        deal_id: String,
        stage: String,
        /// Force-create a linked Koherent case for this stage
        #[arg(long)]
        dispatch: bool,
        /// Suppress automatic case creation even if stage has auto_create_case=1
        #[arg(long)]
        no_dispatch: bool,
        #[arg(long)]
        note: Option<String>,
    },
    BatchMove {
        pipeline_id: String,
        #[arg(long)]
        from: String,
        #[arg(long)]
        to: String,
        #[arg(long)]
        dispatch: bool,
        #[arg(long)]
        no_dispatch: bool,
    },
    Attach {
        deal_id: String,
        #[arg(long)]
        kind: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        path: String,
    },
    Log {
        deal_id: String,
        #[arg(long, default_value = "note")]
        kind: String,
        #[arg(long)]
        summary: String,
        #[arg(long, default_value = "")]
        detail: String,
    },
    /// Link a person (same org or external connector/referral) to a deal with a buying role
    ContactLink {
        deal_id: String,
        contact_id: String,
        /// decision_maker | champion | stakeholder | technical | billing | connector | referral
        #[arg(long, default_value = "stakeholder")]
        role: String,
        #[arg(long)]
        primary: bool,
        #[arg(long, default_value = "")]
        notes: String,
    },
    /// Unlink a person from a deal
    ContactUnlink {
        deal_id: String,
        contact_id: String,
    },
}

/// Client mode: an explicitly requested actor must be the one the token belongs to.
fn check_actor_matches_token(cfg: &koherent::client::RemoteConfig, wanted: &str) -> Result<()> {
    let actual = koherent::watch::resolve_actor(cfg)?;
    if actual != wanted {
        return Err(koherent::client::ClientError::Config(format!(
            "--actor {wanted} matchar inte tokenens actor {actual} (klientläge: actorn kommer alltid från token)"
        ))
        .into());
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let matches = Cli::command().get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    // An explicit `--actor` / `KOHERENT_ACTOR` (not the built-in default) must match the token's
    // actor in client mode (E10a.1): otherwise it would be silently ignored.
    let actor_explicit = matches!(
        matches.value_source("actor"),
        Some(ValueSource::CommandLine | ValueSource::EnvVariable)
    );

    // E10b: client mode. `KOHERENT_URL` routes the everyday commands over REST; `watch` only
    // exists in client mode. Without `KOHERENT_URL` nothing below changes (local SQLite).
    // Resolved first so that no command (mcp/serve included) can write locally in client mode.
    let remote = match koherent::client::RemoteConfig::from_env() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("koherent: {e}");
            std::process::exit(e.exit_code() as i32);
        }
    };

    if let Some(cfg) = &remote {
        let refused = match &cli.command {
            Commands::Serve { .. } => Some("serve"),
            // E12a: tidy runs against a local koherent.db or a copy, like import-vault.
            Commands::Tidy { .. } => Some("tidy scan"),
            _ => None,
        };
        if let Some(name) = refused {
            let e = koherent::client::ClientError::unsupported(name);
            eprintln!("koherent: {e}");
            std::process::exit(e.exit_code() as i32);
        }
        if actor_explicit && let Err(e) = check_actor_matches_token(cfg, &cli.actor) {
            let code = e
                .downcast_ref::<koherent::client::ClientError>()
                .map_or(1, |c| c.exit_code() as i32);
            eprintln!("koherent: {e:#}");
            std::process::exit(code);
        }
    }

    if matches!(cli.command, Commands::Mcp) {
        if let Some(cfg) = &remote {
            return koherent::mcp::run_mcp_stdio_remote(cfg).await;
        }
        return run_mcp_stdio(&cli.db, &cli.actor).await;
    }

    if let Commands::Serve {
        bind,
        allow_local_dev,
    } = cli.command
    {
        if allow_local_dev.is_some() && !koherent::server::bind_is_loopback(&bind) {
            anyhow::bail!(
                "--allow-local-dev is only allowed on a loopback --bind (got {bind}): it would give the whole network that actor"
            );
        }
        // Ensure DB exists and schema is migrated before accepting connections.
        let _ = Database::open_server(&cli.db)?;
        let state = Arc::new(AppState::new(cli.db.clone(), allow_local_dev));
        let app = build_router(state);
        let listener = tokio::net::TcpListener::bind(&bind)
            .await
            .with_context(|| format!("failed to bind {bind}"))?;
        if cli.json {
            println!(
                "{}",
                serde_json::json!({ "ok": true, "listening": bind, "db": cli.db })
            );
        } else {
            println!(
                "koherentd listening on http://{bind} (db: {})",
                cli.db.display()
            );
        }
        axum::serve(listener, app).await?;
        return Ok(());
    }

    if let Commands::Watch { out_dir, once } = cli.command {
        let Some(cfg) = remote else {
            eprintln!(
                "koherent: 'watch' kräver klientläge — sätt KOHERENT_URL (+ token) till servern"
            );
            std::process::exit(koherent::client::EXIT_UNSUPPORTED as i32);
        };
        if let Err(e) = run_watch(cfg, out_dir, once, cli.json).await {
            let code = e
                .downcast_ref::<koherent::client::ClientError>()
                .map_or(1, |c| c.exit_code() as i32);
            eprintln!("koherent watch: {e:#}");
            std::process::exit(code);
        }
        return Ok(());
    }

    if let Some(cfg) = remote {
        if let Err(e) = run_client(&cfg, cli.json, cli.command) {
            let code = e
                .downcast_ref::<koherent::client::ClientError>()
                .map_or(1, |c| c.exit_code() as i32);
            eprintln!("koherent: {e:#}");
            std::process::exit(code);
        }
        return Ok(());
    }

    if matches!(cli.command, Commands::Map { .. } | Commands::Tidy { .. }) {
        return run_readonly_local(&cli.db, &cli.actor, cli.json, cli.command);
    }

    let db = Database::open(&cli.db)?;
    db.ensure_actor(&cli.actor, "human", &cli.actor)?;
    let actor = db
        .get_actor(&cli.actor)?
        .context("failed to resolve active actor")?;

    match cli.command {
        Commands::Summary => {
            let s = db.build_summary(&actor)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&s)?);
            } else {
                print_summary_text(&s);
            }
        }
        Commands::Cases {
            status,
            assignee,
            project,
            agent_state,
            all,
        } => {
            let cases = db.list_cases(
                &actor,
                &CaseFilter {
                    status,
                    assignee_id: assignee,
                    project_id: project,
                    agent_state,
                    include_closed: all,
                },
            )?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&cases)?);
            } else {
                print_cases_text(&cases);
            }
        }
        Commands::Show { case_id } => {
            let c = db.get_case(&actor, &case_id)?;
            let tasks = db.list_tasks_for_case(&actor, &case_id)?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "case": c,
                        "tasks": tasks,
                    }))?
                );
            } else {
                print_show_text(&c, &tasks);
            }
        }
        Commands::Add {
            title,
            project,
            pillar,
            priority,
            assignee,
            visibility,
            workflow,
            planned_start,
            planned_end,
            due,
            minutes,
            body,
        } => {
            let assignee_id = assignee.unwrap_or_else(|| actor.id.clone());
            let (c, _) = db.create_case(
                &actor,
                NewCase {
                    id: None,
                    project_id: project,
                    pillar_id: pillar,
                    title,
                    status: Status::Active,
                    status_detail: String::new(),
                    priority,
                    owner_id: actor.id.clone(),
                    assignee_id,
                    visibility,
                    workflow_ref: workflow,
                    planned_start,
                    planned_end,
                    due_at: due,
                    estimated_minutes: minutes,
                    body_md: body,
                },
            )?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&c)?);
            } else {
                println!("Created case {} ({})", c.id, c.title);
            }
        }
        Commands::Now { case_id } => {
            let (c, _) = db.set_now_case(&actor, &case_id)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&c)?);
            } else {
                println!("NOW focus set to: {} ({})", c.title, c.id);
            }
        }
        Commands::Claim { case_id, session } => {
            let (c, _) = db.claim_case(&actor, &case_id, &session)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&c)?);
            } else {
                println!("Claimed case {} for session {}", c.id, session);
            }
        }
        Commands::Gate {
            case_id,
            prompt,
            human,
        } => {
            let (c, _) = db.open_human_gate(&actor, &case_id, &prompt, human.as_deref())?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&c)?);
            } else {
                println!(
                    "Opened human gate on {} -> @{}: {}",
                    c.id, c.assignee_id, prompt
                );
            }
        }
        Commands::ResolveGate {
            case_id,
            decision,
            next_assignee,
        } => {
            let (c, _) = db.resolve_human_gate(&actor, &case_id, &decision, &next_assignee)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&c)?);
            } else {
                println!("Resolved gate on {} -> @{}", c.id, c.assignee_id);
            }
        }
        Commands::Close { case_id, outcome } => {
            let (c, _) = db.close_case(&actor, &case_id, &outcome)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&c)?);
            } else {
                println!("Closed case {}: {}", c.id, outcome);
            }
        }
        Commands::Task { action } => match action {
            TaskCommands::Add {
                case_id,
                title,
                assignee,
            } => {
                let a = assignee.unwrap_or_else(|| actor.id.clone());
                let (t, _) = db.add_task(&actor, Some(&case_id), None, &title, &a)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&t)?);
                } else {
                    println!("Added task {} to {}", t.id, case_id);
                }
            }
            TaskCommands::Toggle { task_id } => {
                let (t, _) = db.toggle_task(&actor, &task_id)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&t)?);
                } else {
                    println!(
                        "[{}] {} ({})",
                        if t.done { "x" } else { " " },
                        t.title,
                        t.id
                    );
                }
            }
        },
        Commands::Doc { action } => match action {
            DocCommands::Register {
                title,
                path,
                project,
                case,
                kind,
                assignee,
                max_age_days,
                workflow,
            } => {
                let abs = std::fs::canonicalize(&path).unwrap_or(path);
                let doc = db.register_document(
                    &actor,
                    NewDocument {
                        id: None,
                        project_id: project,
                        case_id: case,
                        title,
                        file_path: abs.display().to_string(),
                        doc_kind: kind,
                        required: true,
                        max_age_days,
                        default_assignee_id: assignee,
                        workflow_ref: workflow,
                    },
                )?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&doc)?);
                } else {
                    println!(
                        "Registered document {} [{}] -> {}",
                        doc.id,
                        doc.freshness_state.as_str(),
                        doc.file_path
                    );
                }
            }
            DocCommands::Depend { doc_id, on } => {
                db.add_document_dependency(&doc_id, &on)?;
                if cli.json {
                    println!(
                        "{}",
                        serde_json::json!({ "ok": true, "doc_id": doc_id, "upstream": on })
                    );
                } else {
                    println!("Linked dependency: {doc_id} depends on {on}");
                }
            }
            DocCommands::Verify { doc_id } => {
                let (doc, _) = db.verify_document(&actor, &doc_id)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&doc)?);
                } else {
                    println!(
                        "Verified document {} (BLAKE3: {})",
                        doc.id,
                        doc.blake3_hash.as_deref().unwrap_or("-")
                    );
                }
            }
            DocCommands::List { project } => {
                let docs = db.list_documents(project.as_deref())?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&docs)?);
                } else {
                    for d in &docs {
                        println!(
                            "[{:<7}] {:<28} {} ({})",
                            d.freshness_state.as_str(),
                            d.id,
                            d.title,
                            d.file_path
                        );
                    }
                }
            }
        },
        Commands::Ooda { action } => match action {
            OodaCommands::Scan => {
                let (report, _) = db.scan_documents(&actor)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!(
                        "OODA Scan: {} total | {} fresh | {} stale | {} missing | {} open OODA tasks",
                        report.scanned_total,
                        report.fresh_count,
                        report.stale_count,
                        report.missing_count,
                        report.tasks_created_or_open
                    );
                    for f in &report.findings {
                        println!(
                            "  - [{}] {} (@{}): {}",
                            f.state.as_str(),
                            f.title,
                            f.assignee_id,
                            f.reason
                        );
                    }
                }
            }
        },
        Commands::Token { action } => match action {
            TokenCommands::Create { for_actor, label } => {
                db.ensure_actor(&for_actor, "agent", &for_actor)?;
                let (token_id, raw_token) = db.create_api_token(&for_actor, &label)?;
                if cli.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "token_id": token_id,
                            "actor_id": for_actor,
                            "label": label,
                            "token": raw_token,
                        }))?
                    );
                } else {
                    println!("Token created for '{for_actor}' ({token_id}):\n{raw_token}");
                }
            }
        },
        Commands::Storage { action } => match action {
            StorageCommands::Offload {
                project_id,
                nas_cold_dir,
                threshold_bytes,
                dry_run,
            } => {
                let rep = db.offload_project_media(
                    &actor,
                    &project_id,
                    &nas_cold_dir,
                    threshold_bytes,
                    dry_run,
                )?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&rep)?);
                } else {
                    println!(
                        "Offload {} (dry_run={}): {} heavy files offloaded, {} lightweight files kept local, {} bytes reclaimed",
                        rep.project_id,
                        rep.dry_run,
                        rep.files_offloaded,
                        rep.files_kept_local,
                        rep.bytes_reclaimed
                    );
                }
            }
            StorageCommands::Hydrate { project_id } => {
                let rep = db.hydrate_project_media(&actor, &project_id)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&rep)?);
                } else {
                    println!(
                        "Hydrated {}: {} heavy files restored ({} bytes)",
                        rep.project_id, rep.files_restored, rep.bytes_restored
                    );
                }
            }
            StorageCommands::Sweep {
                nas_cold_dir,
                grace_days,
                threshold_bytes,
                dry_run,
            } => {
                let rep = db.sweep_inactive_project_media(
                    &actor,
                    &nas_cold_dir,
                    grace_days,
                    threshold_bytes,
                    dry_run,
                )?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&rep)?);
                } else {
                    println!(
                        "Storage sweep: {} checked | {} offloaded | {} in {}-day grace window | {} bytes reclaimed",
                        rep.projects_checked,
                        rep.projects_offloaded,
                        rep.projects_in_grace_window,
                        grace_days,
                        rep.bytes_reclaimed
                    );
                }
            }
            StorageCommands::Backup {
                nas_backup_dir,
                watch,
                keep,
            } => {
                let rep = db.run_nas_backup(&actor, &nas_backup_dir, &watch, keep)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&rep)?);
                } else {
                    println!(
                        "Backup complete -> {} (BLAKE3: {}, files_synced: {}, restic: {})",
                        rep.db_snapshot_path, rep.db_blake3, rep.files_synced, rep.used_restic
                    );
                }
            }
        },
        Commands::ImportVault {
            vault_dir,
            legacy_overwrite,
        } => {
            let stats = import_vault_with(&db, &vault_dir, legacy_overwrite)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&stats)?);
            } else {
                println!(
                    "Imported Vault ({}): {} pillars, {} goals, {} contracts, {} projects, {} cases, {} tasks ({} warnings)",
                    vault_dir.display(),
                    stats.pillars_imported,
                    stats.goals_imported,
                    stats.contracts_imported,
                    stats.projects_imported,
                    stats.cases_imported,
                    stats.tasks_imported,
                    stats.warnings.len()
                );
                for w in &stats.warnings {
                    eprintln!("  warning: {w}");
                }
            }
        }
        Commands::ImportRecords {
            vault_dir,
            only,
            dry_run,
        } => {
            let stats = koherent::records_import::import_records(
                &db,
                &vault_dir,
                &koherent::records_import::ImportOptions { only, dry_run },
            )?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&stats)?);
            } else {
                let cat = |name: &str, c: &koherent::records_import::CatStats| {
                    println!(
                        "  {name}: {} filer — {} nya, {} uppdaterade, {} oförändrade, {} divergenta, {} hoppade",
                        c.files, c.created, c.updated, c.unchanged, c.diverged, c.skipped
                    );
                };
                println!(
                    "Import-records ({}): {} böcker{}",
                    vault_dir.display(),
                    stats.books,
                    if stats.dry_run { " (dry-run)" } else { "" }
                );
                cat("kapitel", &stats.chapters);
                cat("briefar", &stats.briefings);
                cat("journal", &stats.journal);
                let mut kinds: Vec<_> = stats.planning.keys().collect();
                kinds.sort();
                for k in kinds {
                    let c = &stats.planning[k];
                    let created = stats.planning_entities_created.get(k).copied().unwrap_or(0);
                    println!(
                        "  planning/{k}: {} filer — {} nya, {} uppdaterade, {} oförändrade, {} divergenta, {} hoppade ({} entiteter skapade)",
                        c.files, c.created, c.updated, c.unchanged, c.diverged, c.skipped, created
                    );
                }
                for w in &stats.warnings {
                    eprintln!("  warning: {w}");
                }
            }
        }
        Commands::Search {
            query,
            kind,
            limit,
            raw,
        } => {
            let hits = db.search_records(&actor, &query, &kind, limit, raw)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&hits)?);
            } else {
                for h in &hits {
                    let ctx = if h.context.is_empty() {
                        String::new()
                    } else {
                        format!(" — {}", h.context)
                    };
                    println!(
                        "[{}] {}{} — {}\n    {}",
                        h.kind, h.id, ctx, h.title, h.snippet
                    );
                }
            }
        }
        Commands::Book { action } => match action {
            BookCommands::List => {
                let books = db.list_books(&actor)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&books)?);
                } else {
                    for b in &books {
                        println!(
                            "{:40} {} — {} ({} kapitel, {} bytes)",
                            b.id, b.author, b.title, b.chapter_count, b.bytes
                        );
                    }
                }
            }
            BookCommands::Show {
                book,
                chapter,
                version,
            } => match chapter {
                None => {
                    let d = db.get_book(&actor, &book)?;
                    if cli.json {
                        println!("{}", serde_json::to_string_pretty(&d)?);
                    } else {
                        println!(
                            "{} — {} ({}): {} kapitel, {} bytes",
                            d.book.author,
                            d.book.title,
                            d.book.id,
                            d.book.chapter_count,
                            d.book.bytes
                        );
                        for c in &d.chapters {
                            println!("  {:3} {:40} {}", c.ord, c.stem, c.title);
                        }
                    }
                }
                Some(ch) => {
                    let v = db.get_chapter(&actor, &book, &ch, version)?;
                    if cli.json {
                        println!("{}", serde_json::to_string_pretty(&v)?);
                    } else {
                        println!(
                            "### {} — {} (v{}/{})",
                            v.id, v.title, v.version, v.current_version
                        );
                        println!("{}", v.text);
                    }
                }
            },
        },
        Commands::Record { action } => match action {
            RecordCommands::List { kind, owner, limit } => {
                let list = db.list_records(&actor, &kind, owner.as_deref(), limit)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&list)?);
                } else {
                    for r in &list {
                        println!(
                            "[{}] {} — {} ({}, {} bytes, {})",
                            r.kind,
                            r.id,
                            r.title,
                            r.entry_date.clone().unwrap_or_default(),
                            r.bytes,
                            r.visibility
                        );
                    }
                }
            }
            RecordCommands::Show { kind, id, version } => {
                let v = db.get_record(&actor, &kind, &id, version)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&v)?);
                } else {
                    println!(
                        "### {} {} — {} (v{}/{}, {})",
                        v.kind, v.id, v.title, v.version, v.current_version, v.updated_at
                    );
                    println!("{}", v.text);
                }
            }
            RecordCommands::History { kind, id } => {
                let hist = db.record_history(&actor, &kind, &id)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&hist)?);
                } else {
                    for h in &hist {
                        println!(
                            "  v{:>3} {:14} {:10} {:8} {} ({} bytes)",
                            h.version, h.state, h.actor_id, h.source, h.created_at, h.bytes
                        );
                    }
                }
            }
        },
        Commands::PurgeRecords { vault_dir, out } => {
            let list = koherent::records_import::purge_list(&db, &vault_dir)?;
            if cli.json {
                let s = serde_json::to_string_pretty(&list)?;
                match &out {
                    Some(p) => {
                        std::fs::write(p, format!("{s}\n"))?;
                        println!("{}", p.display());
                    }
                    None => println!("{s}"),
                }
            } else {
                let md = koherent::records_import::purge_list_markdown(&list);
                match &out {
                    Some(p) => {
                        std::fs::write(p, &md)?;
                        println!(
                            "{}: {} md-filer — {} record, {} skill-dubbletter, {} review, {} keep, {} move-out. Kvar efter godkännande: {}",
                            p.display(),
                            list.total_md,
                            list.record,
                            list.skill_duplicate,
                            list.review,
                            list.keep,
                            list.move_out,
                            list.remaining_after
                        );
                    }
                    None => println!("{md}"),
                }
            }
        }

        Commands::Queue { lane, state, limit } => {
            let rep = db.queue(&actor, &QueueFilter { lane, state, limit })?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                print_queue_text(&rep);
            }
        }
        Commands::Rank { action } => {
            let out = match action {
                RankCommands::Project { id, position } => db.rank_project(&actor, &id, position)?,
                RankCommands::Case { id, position } => db.rank_case(&actor, &id, position)?,
            };
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else if out.changed {
                let scope = match &out.project_id {
                    Some(pid) => format!("project {pid}"),
                    None => out.lane.to_string(),
                };
                println!(
                    "Ranked {} {} -> #{} in {} ({} others renumbered)",
                    out.entity,
                    out.id,
                    out.to,
                    scope,
                    out.renumbered.len()
                );
            } else {
                println!(
                    "{} {} already at #{} — nothing changed",
                    out.entity, out.id, out.to
                );
            }
        }
        Commands::Depend {
            case_id,
            on,
            on_person,
        } => {
            let (kind, target, added) = match (on, on_person) {
                (Some(dep), None) => (
                    "case",
                    dep.clone(),
                    db.add_case_dependency(&actor, &case_id, &dep)?,
                ),
                (None, Some(who)) => (
                    "person",
                    who.clone(),
                    db.add_person_dependency(&actor, &case_id, &who)?,
                ),
                _ => anyhow::bail!("use exactly one of --on <case> or --on-person <slug>"),
            };
            if cli.json {
                println!(
                    "{}",
                    serde_json::json!({ "ok": true, "case_id": case_id, "kind": kind, "target": target, "added": added })
                );
            } else if added {
                println!("{case_id} now waits on {kind} {target}");
            } else {
                println!("{case_id} already waits on {kind} {target} — nothing changed");
            }
        }
        Commands::Undepend {
            case_id,
            on,
            person,
        } => {
            let target = match (on, person) {
                (Some(dep), false) => UndependTarget::Case(dep),
                (None, true) => UndependTarget::Person,
                _ => UndependTarget::All,
            };
            db.remove_dependency(&actor, &case_id, &target)?;
            if cli.json {
                println!("{}", serde_json::json!({ "ok": true, "case_id": case_id }));
            } else {
                println!("Removed dependency from {case_id}");
            }
        }
        Commands::Schedule {
            case_id,
            not_before,
        } => {
            let changed = db.schedule_case(&actor, &case_id, &not_before)?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::json!({ "ok": true, "case_id": case_id, "not_before": not_before, "changed": changed })
                );
            } else {
                println!("{case_id} not before {not_before}");
            }
        }
        Commands::Unschedule { case_id } => {
            db.unschedule_case(&actor, &case_id)?;
            if cli.json {
                println!("{}", serde_json::json!({ "ok": true, "case_id": case_id }));
            } else {
                println!("{case_id} is no longer scheduled");
            }
        }
        Commands::Next { session, lane } => {
            let job = db.claim_next_agent_job_in_lane(&actor, &session, lane)?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({ "job": job }))?
                );
            } else if let Some(j) = job {
                println!("{}", serde_json::to_string_pretty(&j)?);
            } else {
                println!("No queued jobs for @{}", actor.id);
            }
        }
        Commands::Notify {
            title,
            body,
            to,
            urgency,
            glyph,
            sticky,
            case,
            action,
            replace_key,
        } => {
            let (notif, _) = db.send_notification(
                &actor,
                NewNotification {
                    recipient_id: to,
                    urgency,
                    title,
                    body,
                    glyph,
                    sticky,
                    case_id: case,
                    action_kind: action,
                    replace_key,
                },
            )?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&notif)?);
            } else {
                println!(
                    "Sent [{}] notification {} -> @{}: {}",
                    notif.urgency, notif.id, notif.recipient_id, notif.title
                );
            }
        }
        Commands::Notifications { action } => match action {
            NotificationCommands::List => {
                let list = db.list_unread_notifications(&actor)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&list)?);
                } else {
                    for n in &list {
                        println!("[{}] {} — {} ({})", n.urgency, n.title, n.body, n.id);
                    }
                }
            }
            NotificationCommands::AckDesktop { notification_id } => {
                db.ack_notification_desktop(&notification_id)?;
                if cli.json {
                    println!("{}", serde_json::json!({ "ok": true }));
                }
            }
            NotificationCommands::Dismiss { id_or_all } => {
                let _ = db.dismiss_notification(&actor, &id_or_all)?;
                if cli.json {
                    println!("{}", serde_json::json!({ "ok": true }));
                } else {
                    println!("Dismissed {id_or_all}");
                }
            }
        },
        Commands::Hermes { action } => match action {
            HermesCommands::Sync { kanban_db, profile } => {
                let kanban_db = kanban_db.unwrap_or_else(default_hermes_kanban_db);
                let rep = db.sync_with_hermes1(&actor, &kanban_db, &profile)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&rep)?);
                } else {
                    println!(
                        "Hermes 1.0 sync: {} pushed | {} imported | {} gates synced | {} completions | {} active cards",
                        rep.pushed_to_hermes,
                        rep.imported_from_hermes,
                        rep.gates_synced,
                        rep.completed_synced,
                        rep.active_hermes_cards
                    );
                }
            }
            HermesCommands::Dispatch {
                case_id,
                kanban_db,
                profile,
            } => {
                let kanban_db = kanban_db.unwrap_or_else(default_hermes_kanban_db);
                let hid = db.dispatch_case_to_hermes1(&actor, &case_id, &kanban_db, &profile)?;
                if cli.json {
                    println!(
                        "{}",
                        serde_json::json!({ "ok": true, "case_id": case_id, "hermes_task_id": hid })
                    );
                } else {
                    println!("Dispatched {case_id} to Hermes 1.0 card {hid} (@{profile})");
                }
            }
            HermesCommands::Reply {
                case_or_hermes_id,
                message,
                kanban_db,
            } => {
                let kanban_db = kanban_db.unwrap_or_else(default_hermes_kanban_db);
                db.reply_and_unblock_hermes1(&actor, &case_or_hermes_id, &message, &kanban_db)?;
                if cli.json {
                    println!("{}", serde_json::json!({ "ok": true }));
                } else {
                    println!("Replied and unblocked {case_or_hermes_id}");
                }
            }
            HermesCommands::OnExit { task_id } => {
                let rep = db.archivist_on_worker_exit(&actor, task_id.as_deref())?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&rep)?);
                } else {
                    println!(
                        "Archivist exit: {} tasks inspected | {} docs BLAKE3-verified | {} cases closed | {} gates synced",
                        rep.tasks_inspected, rep.docs_verified, rep.cases_closed, rep.gates_synced
                    );
                }
            }
        },
        Commands::Org { action } => match action {
            OrgCommands::List => {
                let orgs = db.list_orgs(&actor)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&orgs)?);
                } else {
                    for o in &orgs {
                        println!(
                            "[{:8}] {:16} ({}/{}) members=[{}]",
                            o.status,
                            o.id,
                            o.bucket,
                            o.kind,
                            o.members.join(", ")
                        );
                    }
                }
            }
            OrgCommands::InitClient { slug, vault } => {
                let (org, card_id) = db.init_client_org(&actor, &vault, &slug)?;
                if cli.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "org": org,
                            "onboarding_task_id": card_id
                        }))?
                    );
                } else {
                    println!(
                        "Initialized client org '{}' at {} -> Hermes Card #1 {} (@scout)",
                        org.id,
                        org.root_dir.unwrap_or_default(),
                        card_id
                    );
                }
            }
            OrgCommands::SetStatus {
                org_id,
                status,
                offload,
                nas_cold_dir,
            } => {
                let cold = offload.then_some(nas_cold_dir.as_path());
                let (org, cards, files) = db.set_org_status(&actor, &org_id, &status, cold)?;
                if cli.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "org": org,
                            "kanban_cards_affected": cards,
                            "files_offloaded": files
                        }))?
                    );
                } else {
                    println!(
                        "Org '{}' -> {} ({} kanban cards updated, {} heavy files offloaded)",
                        org.id, org.status, cards, files
                    );
                }
            }
        },
        Commands::Crm { action } => run_crm_local(&db, &actor, action, cli.json)?,
        Commands::Fin { action } => run_fin_local(&db, &actor, action, cli.json)?,
        Commands::MigrateVault {
            vault_dir,
            cutover,
            archive_dir,
        } => {
            let dry_run = !cutover;
            let rep = db.migrate_vault_cutover(&actor, &vault_dir, &archive_dir, dry_run)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                let mode = if rep.dry_run { "DRY-RUN" } else { "CUTOVER" };
                println!(
                    "[{mode}] Vault {} -> {} moves planned/applied | {} docs relinked | planning retired={} | backup={}",
                    rep.vault_dir,
                    rep.files_moved,
                    rep.docs_relinked,
                    rep.planning_retired,
                    rep.backup_archive_path.as_deref().unwrap_or("-")
                );
                for a in rep.actions.iter().take(25) {
                    println!("  [{}] {} -> {}", a.kind, a.src, a.dst);
                }
                if rep.actions.len() > 25 {
                    println!("  ... and {} more actions", rep.actions.len() - 25);
                }
            }
        }
        Commands::Gcal { action } => match action {
            GcalCommands::Sync {
                credentials,
                dry_run,
                no_push,
            } => {
                let rep =
                    koherent::gcal::run_gcal_sync(&db, &actor, &credentials, dry_run, no_push)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&rep)?);
                } else {
                    let mode = if rep.dry_run { "DRY-RUN" } else { "SYNCED" };
                    println!(
                        "[{mode}] Google Calendar ({}) <-> koherent.db ({}): pulled={} (pruned={}), pushed: +{} created, ~{} updated, ={} unchanged, -{} deleted",
                        rep.account,
                        rep.actor_id,
                        rep.pulled_upserted,
                        rep.pulled_pruned,
                        rep.pushed_created,
                        rep.pushed_updated,
                        rep.pushed_unchanged,
                        rep.pushed_deleted
                    );
                }
            }
            GcalCommands::List { days } => {
                let now = chrono::Local::now().fixed_offset();
                let from = now - chrono::Duration::hours(2);
                let to = now + chrono::Duration::days(days.max(1));
                let events = db.list_calendar_events_between(&actor.id, from, to)?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&events)?);
                } else if events.is_empty() {
                    println!("No synced Google Calendar events in the next {days} days.");
                } else {
                    for ev in &events {
                        let loc = if ev.location.is_empty() {
                            String::new()
                        } else {
                            format!(" @ {}", ev.location)
                        };
                        println!("  {} -> {}  {}{}", ev.start_at, ev.end_at, ev.title, loc);
                    }
                }
            }
        },
        Commands::Map { .. } | Commands::Tidy { .. } => {
            unreachable!("map/tidy are dispatched read-only before Database::open")
        }
        Commands::Mcp | Commands::Serve { .. } | Commands::Watch { .. } => unreachable!(),
    }

    Ok(())
}

/// E12a: `map` and `tidy scan` in local mode. They only ever open the database read-only and are
/// dispatched BEFORE `Database::open` / `ensure_actor` (which create the file, migrate the schema
/// and write actor rows plus bar/calendar snapshots next to it) — contract §4.1, C1.
fn run_readonly_local(
    db_path: &std::path::Path,
    actor: &str,
    json: bool,
    command: Commands,
) -> Result<()> {
    match command {
        Commands::Map {
            task,
            full,
            tenant,
            kanban_db,
            vault_dir,
        } => {
            let opts = koherent::cardmap::MapOpts {
                task,
                full,
                tenant,
                kanban_db,
                vault_dir,
            };
            match koherent::cardmap::run_local(db_path, actor, &opts) {
                Ok(out) => {
                    if json {
                        println!("{}", serde_json::to_string_pretty(&out.json)?);
                    } else {
                        print!("{}", out.markdown);
                    }
                }
                Err(e) => {
                    eprintln!("koherent: {e}");
                    std::process::exit(e.code as i32);
                }
            }
        }
        Commands::Tidy { action } => match action {
            TidyCommands::Scan {
                jobs,
                out,
                kanban_db,
            } => {
                let jobs: Vec<String> = jobs
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                let opts = koherent::tidy::ScanOpts {
                    jobs,
                    out,
                    kanban_db,
                };
                match koherent::tidy::run_scan(db_path, &opts) {
                    Ok(text) => print!("{text}"),
                    Err(e) => {
                        eprintln!("koherent: {e}");
                        std::process::exit(e.code as i32);
                    }
                }
            }
        },
        _ => unreachable!("run_readonly_local only handles map/tidy"),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// E10b client mode: `KOHERENT_URL` routes everyday commands over REST.
// Each arm mirrors the exact serialization the local arm uses, so `--json` is
// byte-for-byte identical (aside from timestamps/generated ids) and text output
// matches too. Commands that would write locally are refused, never silent.
// ---------------------------------------------------------------------------

fn pretty<T: serde::Serialize>(v: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}

/// Compact print of a server Value with `ok` kept (mirrors a local `json!({...})` line).
fn compact(v: &serde_json::Value) {
    println!("{v}");
}

fn qs(pairs: &[(&str, Option<String>)]) -> String {
    let mut parts = Vec::new();
    for (k, v) in pairs {
        if let Some(val) = v {
            parts.push(format!("{k}={}", koherent::client::seg(val)));
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("?{}", parts.join("&"))
    }
}

fn run_client(
    cfg: &koherent::client::RemoteConfig,
    as_json: bool,
    command: Commands,
) -> Result<()> {
    use koherent::client::{ClientError, field, seg, whole};
    use koherent::db::CalendarEvent;
    use koherent::models::{Document, NotificationRecord, OrgRecord};
    use koherent::queue::RankOutcome;
    use serde_json::{Value, json};

    match command {
        Commands::Summary => {
            let v = cfg.get("/api/v1/summary")?;
            let s: SummaryPayload = whole(&v)?;
            if as_json {
                pretty(&s)?;
            } else {
                print_summary_text(&s);
            }
        }
        Commands::Cases {
            status,
            assignee,
            project,
            agent_state,
            all,
        } => {
            let query = qs(&[
                ("status", status.map(|s| s.as_str().to_string())),
                ("assignee", assignee),
                ("project_id", project),
                ("agent_state", agent_state.map(|s| s.as_str().to_string())),
                ("include_closed", all.then(|| "true".to_string())),
            ]);
            let v = cfg.get(&format!("/api/v1/cases{query}"))?;
            let cases: Vec<Case> = field(&v, "cases")?;
            if as_json {
                pretty(&cases)?;
            } else {
                print_cases_text(&cases);
            }
        }
        Commands::Show { case_id } => {
            let v = cfg.get(&format!("/api/v1/cases/{}", seg(&case_id)))?;
            if as_json {
                pretty(&json!({ "case": v.get("case"), "tasks": v.get("tasks") }))?;
            } else {
                let c: Case = field(&v, "case")?;
                let tasks: Vec<Task> = field(&v, "tasks")?;
                print_show_text(&c, &tasks);
            }
        }
        Commands::Add {
            title,
            project,
            pillar,
            priority,
            assignee,
            visibility,
            workflow,
            planned_start,
            planned_end,
            due,
            minutes,
            body,
        } => {
            let req = json!({
                "title": title,
                "project_id": project,
                "pillar_id": pillar,
                "priority": priority,
                "assignee_id": assignee,
                "visibility": visibility,
                "workflow_ref": workflow,
                "planned_start": planned_start,
                "planned_end": planned_end,
                "due_at": due,
                "estimated_minutes": minutes,
                "body_md": body,
            });
            let v = cfg.post("/api/v1/cases", &req)?;
            let c: Case = field(&v, "case")?;
            if as_json {
                pretty(&c)?;
            } else {
                println!("Created case {} ({})", c.id, c.title);
            }
        }
        Commands::Now { case_id } => {
            let v = cfg.call(
                "POST",
                &format!("/api/v1/cases/{}/now", seg(&case_id)),
                None,
            )?;
            let c: Case = field(&v, "case")?;
            if as_json {
                pretty(&c)?;
            } else {
                println!("NOW focus set to: {} ({})", c.title, c.id);
            }
        }
        Commands::Claim { case_id, session } => {
            let req = json!({ "session_id": session });
            let v = cfg.post(&format!("/api/v1/cases/{}/claim", seg(&case_id)), &req)?;
            let c: Case = field(&v, "case")?;
            if as_json {
                pretty(&c)?;
            } else {
                println!("Claimed case {} for session {}", c.id, session);
            }
        }
        Commands::Gate {
            case_id,
            prompt,
            human,
        } => {
            let req = json!({ "prompt": prompt, "target_human": human });
            let v = cfg.post(&format!("/api/v1/cases/{}/gate", seg(&case_id)), &req)?;
            let c: Case = field(&v, "case")?;
            if as_json {
                pretty(&c)?;
            } else {
                println!(
                    "Opened human gate on {} -> @{}: {}",
                    c.id, c.assignee_id, prompt
                );
            }
        }
        Commands::ResolveGate {
            case_id,
            decision,
            next_assignee,
        } => {
            let req = json!({ "decision": decision, "next_assignee": next_assignee });
            let v = cfg.post(
                &format!("/api/v1/cases/{}/resolve-gate", seg(&case_id)),
                &req,
            )?;
            let c: Case = field(&v, "case")?;
            if as_json {
                pretty(&c)?;
            } else {
                println!("Resolved gate on {} -> @{}", c.id, c.assignee_id);
            }
        }
        Commands::Close { case_id, outcome } => {
            let req = json!({ "outcome": outcome });
            let v = cfg.post(&format!("/api/v1/cases/{}/close", seg(&case_id)), &req)?;
            let c: Case = field(&v, "case")?;
            if as_json {
                pretty(&c)?;
            } else {
                println!("Closed case {}: {}", c.id, outcome);
            }
        }
        Commands::Task { action } => match action {
            TaskCommands::Add {
                case_id,
                title,
                assignee,
            } => {
                let req = json!({ "title": title, "assignee_id": assignee });
                let v = cfg.post(&format!("/api/v1/cases/{}/tasks", seg(&case_id)), &req)?;
                let t: Task = field(&v, "task")?;
                if as_json {
                    pretty(&t)?;
                } else {
                    println!("Added task {} to {}", t.id, case_id);
                }
            }
            TaskCommands::Toggle { task_id } => {
                let v = cfg.call(
                    "POST",
                    &format!("/api/v1/tasks/{}/toggle", seg(&task_id)),
                    None,
                )?;
                let t: Task = field(&v, "task")?;
                if as_json {
                    pretty(&t)?;
                } else {
                    println!(
                        "[{}] {} ({})",
                        if t.done { "x" } else { " " },
                        t.title,
                        t.id
                    );
                }
            }
        },
        Commands::Doc { action } => match action {
            DocCommands::List { project } => {
                let query = qs(&[("project_id", project)]);
                let v = cfg.get(&format!("/api/v1/documents{query}"))?;
                let docs: Vec<Document> = field(&v, "documents")?;
                if as_json {
                    pretty(&docs)?;
                } else {
                    for d in &docs {
                        println!(
                            "[{:<7}] {:<28} {} ({})",
                            d.freshness_state.as_str(),
                            d.id,
                            d.title,
                            d.file_path
                        );
                    }
                }
            }
            DocCommands::Register { .. } => {
                return Err(ClientError::unsupported("doc register").into());
            }
            DocCommands::Depend { .. } => {
                return Err(ClientError::unsupported("doc depend").into());
            }
            DocCommands::Verify { doc_id } => {
                // The server cannot read this laptop's Documents tree (ProtectHome=tmpfs, another
                // login), so hash the file where it actually is and post the result (README
                // "doc verify"). An empty POST body keeps the server-side fallback.
                let list = cfg.get("/api/v1/documents")?;
                let docs: Vec<Document> = field(&list, "documents")?;
                let doc = docs
                    .iter()
                    .find(|d| d.id == doc_id)
                    .ok_or_else(|| {
                        anyhow::anyhow!("document '{doc_id}' not found on the server")
                    })?;
                let path = std::path::Path::new(&doc.file_path);
                let bytes = std::fs::read(path).map_err(|err| {
                    anyhow::anyhow!("cannot read {} on this machine: {err}", path.display())
                })?;
                let hash = blake3::hash(&bytes).to_hex().to_string();
                let size = i64::try_from(bytes.len()).unwrap_or(i64::MAX);
                let last_modified = std::fs::metadata(path)
                    .and_then(|meta| meta.modified())
                    .map(|ts| chrono::DateTime::<chrono::Utc>::from(ts).to_rfc3339())
                    .unwrap_or_else(|_| chrono::Utc::now().to_rfc3339());
                let answer = cfg.post(
                    &format!("/api/v1/documents/{}/verify", seg(&doc_id)),
                    &json!({
                        "blake3_hash": hash.clone(),
                        "size_bytes": size,
                        "last_modified_at": last_modified,
                    }),
                )?;
                let verified = answer.get("document").cloned().unwrap_or(answer);
                if as_json {
                    pretty(&verified)?;
                } else {
                    println!("Verified document {doc_id} (BLAKE3: {hash})");
                }
            }
        },
        Commands::Queue { lane, state, limit } => {
            let query = qs(&[
                ("lane", lane.map(|l| l.as_str().to_string())),
                ("state", Some(state.as_str().to_string())),
                ("limit", limit.map(|n| n.to_string())),
            ]);
            let v = cfg.get(&format!("/api/v1/queue{query}"))?;
            let rep: QueueReport = whole(&v)?;
            if as_json {
                pretty(&rep)?;
            } else {
                print_queue_text(&rep);
            }
        }
        Commands::Rank { action } => {
            let (path, position) = match action {
                RankCommands::Project { id, position } => {
                    (format!("/api/v1/rank/project/{}", seg(&id)), position)
                }
                RankCommands::Case { id, position } => {
                    (format!("/api/v1/rank/case/{}", seg(&id)), position)
                }
            };
            let v = cfg.post(&path, &json!({ "position": position }))?;
            let out: RankOutcome = whole(&v)?;
            if as_json {
                pretty(&out)?;
            } else if out.changed {
                let scope = match &out.project_id {
                    Some(pid) => format!("project {pid}"),
                    None => out.lane.to_string(),
                };
                println!(
                    "Ranked {} {} -> #{} in {} ({} others renumbered)",
                    out.entity,
                    out.id,
                    out.to,
                    scope,
                    out.renumbered.len()
                );
            } else {
                println!(
                    "{} {} already at #{} — nothing changed",
                    out.entity, out.id, out.to
                );
            }
        }
        Commands::Depend {
            case_id,
            on,
            on_person,
        } => {
            let req = match (&on, &on_person) {
                (Some(dep), None) => json!({ "on": dep }),
                (None, Some(who)) => json!({ "on_person": who }),
                _ => anyhow::bail!("use exactly one of --on <case> or --on-person <slug>"),
            };
            let v = cfg.post(&format!("/api/v1/cases/{}/depend", seg(&case_id)), &req)?;
            if as_json {
                compact(&v);
            } else {
                let kind = v.get("kind").and_then(Value::as_str).unwrap_or("");
                let target = v.get("target").and_then(Value::as_str).unwrap_or("");
                let added = v.get("added").and_then(Value::as_bool).unwrap_or(false);
                if added {
                    println!("{case_id} now waits on {kind} {target}");
                } else {
                    println!("{case_id} already waits on {kind} {target} — nothing changed");
                }
            }
        }
        Commands::Undepend {
            case_id,
            on,
            person,
        } => {
            let req = json!({ "on": on, "person": person });
            let v = cfg.post(&format!("/api/v1/cases/{}/undepend", seg(&case_id)), &req)?;
            if as_json {
                compact(&v);
            } else {
                println!("Removed dependency from {case_id}");
            }
        }
        Commands::Schedule {
            case_id,
            not_before,
        } => {
            let req = json!({ "not_before": not_before });
            let v = cfg.post(&format!("/api/v1/cases/{}/schedule", seg(&case_id)), &req)?;
            if as_json {
                compact(&v);
            } else {
                println!("{case_id} not before {not_before}");
            }
        }
        Commands::Unschedule { case_id } => {
            let v = cfg.call(
                "POST",
                &format!("/api/v1/cases/{}/unschedule", seg(&case_id)),
                None,
            )?;
            if as_json {
                compact(&v);
            } else {
                println!("{case_id} is no longer scheduled");
            }
        }
        Commands::Next { session, lane } => {
            let req = json!({ "session": session, "lane": lane });
            let v = cfg.post("/api/v1/next", &req)?;
            let job = v.get("job").cloned().unwrap_or(Value::Null);
            if as_json {
                pretty(&json!({ "job": job }))?;
            } else if job.is_null() {
                let me = cfg.get("/api/v1/auth/me").ok();
                let actor_id = me
                    .as_ref()
                    .and_then(|m| m.get("actor"))
                    .and_then(|a| a.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("?");
                println!("No queued jobs for @{actor_id}");
            } else {
                pretty(&job)?;
            }
        }
        Commands::Notify {
            title,
            body,
            to,
            urgency,
            glyph,
            sticky,
            case,
            action,
            replace_key,
        } => {
            let req = json!({
                "title": title,
                "body": body,
                "recipient_id": to,
                "urgency": urgency,
                "glyph": glyph,
                "sticky": sticky,
                "case_id": case,
                "action_kind": action,
                "replace_key": replace_key,
            });
            let v = cfg.post("/api/v1/notify", &req)?;
            let notif: NotificationRecord = field(&v, "notification")?;
            if as_json {
                pretty(&notif)?;
            } else {
                println!(
                    "Sent [{}] notification {} -> @{}: {}",
                    notif.urgency, notif.id, notif.recipient_id, notif.title
                );
            }
        }
        Commands::Notifications { action } => match action {
            NotificationCommands::List => {
                let v = cfg.get("/api/v1/notifications")?;
                let list: Vec<NotificationRecord> = field(&v, "notifications")?;
                if as_json {
                    pretty(&list)?;
                } else {
                    for n in &list {
                        println!("[{}] {} — {} ({})", n.urgency, n.title, n.body, n.id);
                    }
                }
            }
            NotificationCommands::AckDesktop { notification_id } => {
                cfg.call(
                    "POST",
                    &format!(
                        "/api/v1/notifications/{}/ack-desktop",
                        seg(&notification_id)
                    ),
                    None,
                )?;
                if as_json {
                    println!("{}", json!({ "ok": true }));
                }
            }
            NotificationCommands::Dismiss { id_or_all } => {
                cfg.call(
                    "POST",
                    &format!("/api/v1/notifications/{}/dismiss", seg(&id_or_all)),
                    None,
                )?;
                if as_json {
                    println!("{}", json!({ "ok": true }));
                } else {
                    println!("Dismissed {id_or_all}");
                }
            }
        },
        Commands::Org { action } => match action {
            OrgCommands::List => {
                let v = cfg.get("/api/v1/orgs")?;
                let orgs: Vec<OrgRecord> = field(&v, "orgs")?;
                if as_json {
                    pretty(&orgs)?;
                } else {
                    for o in &orgs {
                        println!(
                            "[{:8}] {:16} ({}/{}) members=[{}]",
                            o.status,
                            o.id,
                            o.bucket,
                            o.kind,
                            o.members.join(", ")
                        );
                    }
                }
            }
            OrgCommands::InitClient { .. } => {
                return Err(ClientError::unsupported("org init-client").into());
            }
            OrgCommands::SetStatus { .. } => {
                return Err(ClientError::unsupported("org set-status").into());
            }
        },
        Commands::Crm { action } => run_crm_remote(cfg, action, as_json)?,
        Commands::Fin { action } => run_fin_remote(cfg, action, as_json)?,
        Commands::Gcal { action } => match action {
            GcalCommands::List { days } => {
                let query = qs(&[("days", Some(days.to_string()))]);
                let v = cfg.get(&format!("/api/v1/gcal/events{query}"))?;
                let events: Vec<CalendarEvent> = field(&v, "events")?;
                if as_json {
                    pretty(&events)?;
                } else if events.is_empty() {
                    println!("No synced Google Calendar events in the next {days} days.");
                } else {
                    for ev in &events {
                        let loc = if ev.location.is_empty() {
                            String::new()
                        } else {
                            format!(" @ {}", ev.location)
                        };
                        println!("  {} -> {}  {}{}", ev.start_at, ev.end_at, ev.title, loc);
                    }
                }
            }
            GcalCommands::Sync { .. } => {
                return Err(ClientError::unsupported("gcal sync").into());
            }
        },
        Commands::ImportVault { .. } => {
            return Err(ClientError::unsupported("import-vault").into());
        }
        Commands::ImportRecords { .. } => {
            return Err(ClientError::unsupported("import-records").into());
        }
        Commands::PurgeRecords { .. } => {
            return Err(ClientError::unsupported("purge-records").into());
        }
        Commands::Search {
            query,
            kind,
            limit,
            raw,
        } => {
            let kinds = if kind.is_empty() {
                None
            } else {
                Some(kind.join(","))
            };
            let url = format!(
                "/api/v1/search{}",
                qs(&[
                    ("q", Some(query.clone())),
                    ("kinds", kinds),
                    ("limit", Some(limit.to_string())),
                    ("raw", (raw).then(|| "1".to_string())),
                ])
            );
            let v = cfg.get(&url)?;
            let hits: Vec<koherent::records::SearchHit> = field(&v, "hits")?;
            if as_json {
                pretty(&hits)?;
            } else {
                for h in &hits {
                    let ctx = if h.context.is_empty() {
                        String::new()
                    } else {
                        format!(" — {}", h.context)
                    };
                    println!(
                        "[{}] {}{} — {}\n    {}",
                        h.kind, h.id, ctx, h.title, h.snippet
                    );
                }
            }
        }
        Commands::Book { action } => match action {
            BookCommands::List => {
                let v = cfg.get("/api/v1/books")?;
                let books: Vec<koherent::records::BookSummary> = field(&v, "books")?;
                if as_json {
                    pretty(&books)?;
                } else {
                    for b in &books {
                        println!(
                            "{:40} {} — {} ({} kapitel, {} bytes)",
                            b.id, b.author, b.title, b.chapter_count, b.bytes
                        );
                    }
                }
            }
            BookCommands::Show {
                book,
                chapter,
                version,
            } => match &chapter {
                None => {
                    let v = cfg.get(&format!("/api/v1/books/{}", seg(&book)))?;
                    if as_json {
                        let mut d = v.clone();
                        if let Some(obj) = d.as_object_mut() {
                            obj.remove("ok");
                        }
                        pretty(&d)?;
                    } else {
                        let d: koherent::records::BookDetail = serde_json::from_value(
                            serde_json::json!({
                                "id": v.get("book").and_then(|b| b.get("id")).cloned().unwrap_or_default(),
                                "author": v.get("book").and_then(|b| b.get("author")).cloned().unwrap_or_default(),
                                "title": v.get("book").and_then(|b| b.get("title")).cloned().unwrap_or_default(),
                                "year": v.get("book").and_then(|b| b.get("year")).cloned().unwrap_or(serde_json::Value::Null),
                                "dir_name": v.get("book").and_then(|b| b.get("dir_name")).cloned().unwrap_or_default(),
                                "chapter_count": v.get("book").and_then(|b| b.get("chapter_count")).cloned().unwrap_or_default(),
                                "bytes": v.get("book").and_then(|b| b.get("bytes")).cloned().unwrap_or_default(),
                                "chapters": v.get("chapters").cloned().unwrap_or_default(),
                            }),
                        )?;
                        println!(
                            "{} — {} ({}): {} kapitel, {} bytes",
                            d.book.author,
                            d.book.title,
                            d.book.id,
                            d.book.chapter_count,
                            d.book.bytes
                        );
                        for c in &d.chapters {
                            println!("  {:3} {:40} {}", c.ord, c.stem, c.title);
                        }
                    }
                }
                Some(ch) => {
                    let url = format!(
                        "/api/v1/books/{}/chapter/{}{}",
                        seg(&book),
                        seg(ch),
                        qs(&[("version", version.map(|n| n.to_string()))])
                    );
                    let v = cfg.get(&url)?;
                    let rec: koherent::records::RecordView = field(&v, "record")?;
                    if as_json {
                        pretty(&rec)?;
                    } else {
                        println!(
                            "### {} — {} (v{}/{})",
                            rec.id, rec.title, rec.version, rec.current_version
                        );
                        println!("{}", rec.text);
                    }
                }
            },
        },
        Commands::Record { action } => match action {
            RecordCommands::List { kind, owner, limit } => {
                let url = format!(
                    "/api/v1/records{}",
                    qs(&[
                        ("kind", Some(kind.clone())),
                        ("owner", owner.clone()),
                        ("limit", Some(limit.to_string())),
                    ])
                );
                let v = cfg.get(&url)?;
                let list: Vec<koherent::records::RecordListItem> = field(&v, "records")?;
                if as_json {
                    pretty(&list)?;
                } else {
                    for r in &list {
                        println!(
                            "[{}] {} — {} ({}, {} bytes, {})",
                            r.kind,
                            r.id,
                            r.title,
                            r.entry_date.clone().unwrap_or_default(),
                            r.bytes,
                            r.visibility
                        );
                    }
                }
            }
            RecordCommands::Show { kind, id, version } => {
                let url = format!(
                    "/api/v1/records/{}/{}{}",
                    seg(&kind),
                    seg(&id),
                    qs(&[("version", version.map(|n| n.to_string()))])
                );
                let v = cfg.get(&url)?;
                let rec: koherent::records::RecordView = field(&v, "record")?;
                if as_json {
                    pretty(&rec)?;
                } else {
                    println!(
                        "### {} {} — {} (v{}/{}, {})",
                        rec.kind,
                        rec.id,
                        rec.title,
                        rec.version,
                        rec.current_version,
                        rec.updated_at
                    );
                    println!("{}", rec.text);
                }
            }
            RecordCommands::History { kind, id } => {
                let v = cfg.get(&format!(
                    "/api/v1/records/{}/{}/history",
                    seg(&kind),
                    seg(&id)
                ))?;
                let hist: Vec<koherent::records::VersionInfo> = field(&v, "history")?;
                if as_json {
                    pretty(&hist)?;
                } else {
                    for h in &hist {
                        println!(
                            "  v{:>3} {:14} {:10} {:8} {} ({} bytes)",
                            h.version, h.state, h.actor_id, h.source, h.created_at, h.bytes
                        );
                    }
                }
            }
        },
        Commands::MigrateVault { .. } => {
            return Err(ClientError::unsupported("migrate-vault").into());
        }
        Commands::Ooda { .. } => return Err(ClientError::unsupported("ooda scan").into()),
        Commands::Token { .. } => return Err(ClientError::unsupported("token create").into()),
        Commands::Storage { .. } => return Err(ClientError::unsupported("storage").into()),
        Commands::Hermes { action } => run_client_hermes(cfg, as_json, action)?,
        Commands::Map {
            task,
            full,
            tenant,
            kanban_db,
            vault_dir,
        } => {
            let opts = koherent::cardmap::MapOpts {
                task,
                full,
                tenant,
                kanban_db,
                vault_dir,
            };
            match koherent::cardmap::run_remote(cfg, &opts) {
                Ok(out) => {
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&out.json)?);
                    } else {
                        print!("{}", out.markdown);
                    }
                }
                Err(e) => {
                    eprintln!("koherent: {e}");
                    std::process::exit(e.code as i32);
                }
            }
        }
        Commands::Tidy { .. } => unreachable!("tidy is refused in client mode before run_client"),
        Commands::Mcp => return Err(ClientError::unsupported("mcp").into()),
        Commands::Serve { .. } => return Err(ClientError::unsupported("serve").into()),
        Commands::Watch { .. } => unreachable!("watch is handled before run_client"),
    }
    Ok(())
}

/// Resolves the output directory for `watch` (default: dir of the local db path).
fn watch_out_dir(explicit: Option<PathBuf>) -> PathBuf {
    explicit.unwrap_or_else(|| {
        default_db_path()
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    })
}

async fn run_watch(
    cfg: koherent::client::RemoteConfig,
    out_dir: Option<PathBuf>,
    once: bool,
    as_json: bool,
) -> Result<()> {
    use koherent::watch::{self, WatchOptions};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let out_dir = watch_out_dir(out_dir);
    std::fs::create_dir_all(&out_dir)
        .with_context(|| format!("kan inte skapa {}", out_dir.display()))?;

    if once {
        let actor = watch::resolve_actor(&cfg)?;
        let rep = watch::sync_once(&cfg, &actor, &out_dir)?;
        if as_json {
            pretty(&serde_json::json!({
                "ok": true,
                "actor": actor,
                "bar_changed": rep.bar_changed,
                "ics_changed": rep.ics_changed,
                "out_dir": out_dir,
            }))?;
        } else {
            println!(
                "watch: uppdaterade bar-{actor}.json ({}) och calendar-{actor}.ics ({}) i {}",
                if rep.bar_changed {
                    "ändrad"
                } else {
                    "oförändrad"
                },
                if rep.ics_changed {
                    "ändrad"
                } else {
                    "oförändrad"
                },
                out_dir.display()
            );
        }
        return Ok(());
    }

    let opts = WatchOptions::new(out_dir);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_signal = stop.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        stop_signal.store(true, Ordering::Relaxed);
    });
    tokio::task::spawn_blocking(move || watch::run(&cfg, &opts, Some(stop))).await??;
    Ok(())
}

/// E10c: the Hermes bridge over REST. Runs as the token's person against this laptop's own
/// `kanban.db`; the server never sees a card (contracts/e10-server-backend.md §E10c).
fn run_client_hermes(
    cfg: &koherent::client::RemoteConfig,
    as_json: bool,
    action: HermesCommands,
) -> Result<()> {
    use koherent::bridge::{Bridge, BridgeOptions};
    match action {
        HermesCommands::Sync { kanban_db, profile } => {
            let mut bridge = Bridge::open(cfg, BridgeOptions::new(kanban_db, &profile))?;
            let rep = bridge.sync()?;
            if as_json {
                pretty(&rep)?;
            } else {
                println!(
                    "Hermes 1.0 sync ({}): {} pushed | {} imported | {} gates synced | {} completions | {} unblocked | {} cancelled | {} active cards | {} unreachable",
                    bridge.me().id,
                    rep.pushed_to_hermes,
                    rep.imported_from_hermes,
                    rep.gates_synced,
                    rep.completed_synced,
                    rep.unblocked_from_server,
                    rep.closed_on_server,
                    rep.active_hermes_cards,
                    rep.cases_unreachable
                );
            }
        }
        HermesCommands::Dispatch {
            case_id,
            kanban_db,
            profile,
        } => {
            let mut bridge = Bridge::open(cfg, BridgeOptions::new(kanban_db, &profile))?;
            let hid = bridge.dispatch_case(&case_id)?;
            if as_json {
                println!(
                    "{}",
                    serde_json::json!({ "ok": true, "case_id": case_id, "hermes_task_id": hid })
                );
            } else {
                println!("Dispatched {case_id} to Hermes 1.0 card {hid} (@{profile})");
            }
        }
        HermesCommands::Reply {
            case_or_hermes_id,
            message,
            kanban_db,
        } => {
            let mut bridge = Bridge::open(cfg, BridgeOptions::new(kanban_db, "default"))?;
            bridge.reply(&case_or_hermes_id, &message)?;
            if as_json {
                println!("{}", serde_json::json!({ "ok": true }));
            } else {
                println!("Replied and unblocked {case_or_hermes_id}");
            }
        }
        // The archivist's BLAKE3 check needs the files and the database in one place; with the
        // server holding the data a worker exit is simply a sync pass (docs_verified stays 0).
        HermesCommands::OnExit { task_id: _ } => {
            let mut bridge = Bridge::open(cfg, BridgeOptions::new(None, "default"))?;
            let rep = bridge.sync()?;
            if as_json {
                pretty(&koherent::models::ArchivistExitReport {
                    tasks_inspected: rep.active_hermes_cards,
                    docs_verified: 0,
                    cases_closed: rep.completed_synced,
                    gates_synced: rep.gates_synced,
                })?;
            } else {
                println!(
                    "Hermes exit: {} cards | {} cases closed | {} gates synced",
                    rep.active_hermes_cards, rep.completed_synced, rep.gates_synced
                );
            }
        }
    }
    Ok(())
}

fn dispatch_flag(dispatch: bool, no_dispatch: bool) -> Option<bool> {
    if dispatch {
        Some(true)
    } else if no_dispatch {
        Some(false)
    } else {
        None
    }
}

fn print_crm_board(board: &CrmPipelineBoard) {
    println!(
        "Pipeline: {} [{}] ({}) — {} deals",
        board.pipeline.name, board.pipeline.id, board.pipeline.org_id, board.total_deals
    );
    for col in &board.columns {
        let tag = match col.stage.agent_profile.as_deref() {
            Some(a) => format!("{}:{}", col.stage.stage_kind.to_uppercase(), a),
            None => col.stage.stage_kind.to_uppercase(),
        };
        println!(
            "\n  {}. {} [{}] ({})  id={}",
            col.stage.position,
            col.stage.name,
            tag,
            col.deals.len(),
            col.stage.id
        );
        for d in &col.deals {
            let case_badge = d
                .active_case_id
                .as_deref()
                .map(|c| format!(" case={c}"))
                .unwrap_or_default();
            let art_badge = if d.artifacts.is_empty() {
                String::new()
            } else {
                format!(" artifacts={}", d.artifacts.len())
            };
            println!(
                "     - [{}] {:28} {:8} {:3} id={}{}{}",
                d.account_tier,
                d.title,
                d.account_segment,
                d.account_country,
                d.id,
                art_badge,
                case_badge
            );
        }
    }
}

fn print_crm_deal_detail(det: &CrmDealDetail) {
    println!(
        "Deal: {} [{}]  status={}  stage={} ({})",
        det.deal.title, det.deal.id, det.deal.status, det.stage.name, det.stage.stage_kind
    );
    println!(
        "  Org: {} | Segment: {} | Country: {} | Tier: {}",
        det.account.org_id, det.account.segment, det.account.country, det.account.tier
    );
    if !det.account.why_now.is_empty() {
        println!("  Varför nu: {}", det.account.why_now);
    }
    if let Some(ref cid) = det.deal.active_case_id {
        println!(
            "  Active case: {} ({})",
            cid,
            det.deal.active_case_state.as_deref().unwrap_or("-")
        );
    }
    if !det.contacts.is_empty() {
        println!("  Kontakter:");
        for c in &det.contacts {
            println!("    - {} ({}) {} {} [{}]", c.name, c.role, c.email, c.phone, c.contact_quality);
        }
    }
    if !det.deal.artifacts.is_empty() {
        println!("  Artefakter:");
        for a in &det.deal.artifacts {
            println!("    - [{}] {} -> {}", a.kind, a.title, a.path);
        }
    }
    if !det.interactions.is_empty() {
        println!("  Tidslinje ({}):", det.interactions.len());
        for it in det.interactions.iter().take(15) {
            println!("    - {} [{}] {}", &it.created_at[..16.min(it.created_at.len())], it.kind, it.summary);
        }
    }
}

fn run_crm_local(
    db: &Database,
    actor: &koherent::models::Actor,
    action: CrmCommands,
    as_json: bool,
) -> Result<()> {
    match action {
        CrmCommands::Account { action } => match action {
            CrmAccountCommands::List { org, segment, country, tier, tag, q, limit } => {
                let accs = db.crm_list_accounts(
                    actor,
                    &CrmAccountFilter {
                        org_id: org,
                        segment,
                        country,
                        tier,
                        tag,
                        q,
                        limit: Some(limit),
                        ..Default::default()
                    },
                )?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&accs)?);
                } else {
                    for a in &accs {
                        let tstr = if a.tags.is_empty() {
                            String::new()
                        } else {
                            format!(" tags=[{}]", a.tags.join(","))
                        };
                        println!(
                            "[{}] {:14} {:12} {:2} {:32} contacts={} deals={} id={}{}",
                            a.tier, a.org_id, a.segment, a.country, a.name, a.contact_count, a.deal_count, a.id, tstr
                        );
                    }
                    println!("({} accounts)", accs.len());
                }
            }
            CrmAccountCommands::Tag { account_id, add, remove } => {
                let acc = db.crm_update_account_tags(actor, &account_id, &add, &remove, None)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&acc)?);
                } else {
                    println!("Updated tags on {}: [{}]", acc.id, acc.tags.join(", "));
                }
            }
            CrmAccountCommands::Add {
                org, name, segment, country, region, tier, website, size_signal, why_now, dm_role, source,
            } => {
                let acc = db.crm_upsert_account(
                    actor,
                    NewCrmAccount {
                        org_id: org,
                        name,
                        segment,
                        country,
                        region,
                        tier,
                        website,
                        size_signal,
                        why_now,
                        decision_maker_role: dm_role,
                        source_url: source,
                        ..Default::default()
                    },
                )?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&acc)?);
                } else {
                    println!("Upserted account {} ({})", acc.id, acc.name);
                }
            }
        },
        CrmCommands::Contact { action } => match action {
            CrmContactCommands::List { org, account, q, limit } => {
                let cs = db.crm_list_contacts(
                    actor,
                    org.as_deref(),
                    account.as_deref(),
                    q.as_deref(),
                    Some(limit),
                )?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&cs)?);
                } else {
                    for c in &cs {
                        println!(
                            "{:24} {:24} {:28} {:16} [{}]",
                            c.name, c.role, c.email, c.phone, c.contact_quality
                        );
                    }
                    println!("({} contacts)", cs.len());
                }
            }
            CrmContactCommands::Add {
                org, name, account, role, email, phone, quality, source, relation,
            } => {
                let c = db.crm_upsert_contact(
                    actor,
                    NewCrmContact {
                        org_id: org,
                        account_id: account,
                        name,
                        role,
                        email,
                        phone,
                        contact_quality: quality,
                        source_url: source,
                        relation,
                        ..Default::default()
                    },
                )?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&c)?);
                } else {
                    println!("Upserted contact {} ({})", c.id, c.name);
                }
            }
        },
        CrmCommands::Pipe { action } => match action {
            CrmPipeCommands::List { org } => {
                let pipes = db.crm_list_pipelines(actor, org.as_deref())?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&pipes)?);
                } else {
                    for p in &pipes {
                        println!(
                            "{:28} {:15} stages={:2} deals={:3}  {}",
                            p.id, p.org_id, p.stage_count, p.deal_count, p.name
                        );
                    }
                }
            }
            CrmPipeCommands::Create {
                org, name, id, description, preset, project, contract, currency,
            } => {
                let board = db.crm_create_pipeline(
                    actor,
                    NewCrmPipeline {
                        id,
                        org_id: org,
                        name,
                        description,
                        project_id: project,
                        contract_id: contract,
                        default_currency: currency,
                        preset: Some(preset),
                        stages: vec![],
                    },
                )?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&board)?);
                } else {
                    print_crm_board(&board);
                }
            }
            CrmPipeCommands::Show { pipeline_id } => {
                let board = db.crm_get_pipeline_board(actor, &pipeline_id)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&board)?);
                } else {
                    print_crm_board(&board);
                }
            }
            CrmPipeCommands::StageAdd {
                pipeline_id, name, kind, position, agent, skill, artifact, prompt, auto_case,
            } => {
                let st = db.crm_add_stage(
                    actor,
                    &pipeline_id,
                    NewCrmStage {
                        name,
                        stage_kind: kind,
                        position,
                        agent_profile: agent,
                        skill_ref: skill,
                        prompt_template: prompt,
                        auto_create_case: auto_case,
                        expected_artifact: artifact,
                    },
                )?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&st)?);
                } else {
                    println!("Added stage {}. {} ({})", st.position, st.name, st.id);
                }
            }
        },
        CrmCommands::Deal { action } => match action {
            CrmDealCommands::BatchCreate {
                pipeline_id, org, segment, country, tier, tag, q, limit, stage, priority,
            } => {
                let res = db.crm_batch_create_deals(
                    actor,
                    BatchCreateDealsRequest {
                        pipeline_id,
                        stage_id: stage,
                        account_ids: vec![],
                        filter: CrmAccountFilter {
                            org_id: org,
                            segment,
                            country,
                            tier,
                            tag,
                            q,
                            limit,
                            ..Default::default()
                        },
                        priority,
                        value_amount: None,
                    },
                )?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!(
                        "Created {} deals in {} (stage {}), skipped {} already in pipeline",
                        res.created.len(),
                        res.pipeline_id,
                        res.stage_id,
                        res.skipped_existing
                    );
                }
            }
            CrmDealCommands::List { pipeline, stage, org } => {
                let deals = db.crm_list_deals(
                    actor,
                    pipeline.as_deref(),
                    stage.as_deref(),
                    org.as_deref(),
                )?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&deals)?);
                } else {
                    for d in &deals {
                        println!(
                            "[{}] {:26} {:28} {:10} id={}",
                            d.account_tier, d.title, d.stage_id, d.status, d.id
                        );
                    }
                    println!("({} deals)", deals.len());
                }
            }
            CrmDealCommands::Show { deal_id } => {
                let det = db.crm_get_deal_detail(actor, &deal_id)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&det)?);
                } else {
                    print_crm_deal_detail(&det);
                }
            }
            CrmDealCommands::Move {
                deal_id, stage, dispatch, no_dispatch, note,
            } => {
                let moved = db.crm_move_deal(
                    actor,
                    &deal_id,
                    &stage,
                    dispatch_flag(dispatch, no_dispatch),
                    note.as_deref(),
                )?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&moved)?);
                } else {
                    println!(
                        "Moved {} -> {} (status={}){}",
                        moved.deal.id,
                        moved.deal.stage_id,
                        moved.deal.status,
                        moved
                            .dispatched_case_id
                            .as_deref()
                            .map(|c| format!(" | dispatched case {c}"))
                            .unwrap_or_default()
                    );
                }
            }
            CrmDealCommands::BatchMove {
                pipeline_id, from, to, dispatch, no_dispatch,
            } => {
                let moved = db.crm_batch_move_deals(
                    actor,
                    &pipeline_id,
                    Some(&from),
                    &to,
                    vec![],
                    dispatch_flag(dispatch, no_dispatch),
                )?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&moved)?);
                } else {
                    let cases = moved.iter().filter(|m| m.dispatched_case_id.is_some()).count();
                    println!(
                        "Batch-moved {} deals in {} ({} -> {}), {} cases dispatched",
                        moved.len(),
                        pipeline_id,
                        from,
                        to,
                        cases
                    );
                }
            }
            CrmDealCommands::Attach { deal_id, kind, title, path } => {
                let deal = db.crm_attach_artifact(actor, &deal_id, &kind, &title, &path)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&deal)?);
                } else {
                    println!(
                        "Attached [{}] '{}' to {} ({} total artifacts)",
                        kind,
                        title,
                        deal.id,
                        deal.artifacts.len()
                    );
                }
            }
            CrmDealCommands::Log { deal_id, kind, summary, detail } => {
                let it = db.crm_log_interaction(
                    actor,
                    NewCrmInteraction {
                        deal_id: Some(deal_id),
                        kind,
                        summary,
                        detail_md: detail,
                        ..Default::default()
                    },
                )?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&it)?);
                } else {
                    println!("Logged #{} [{}]: {}", it.id, it.kind, it.summary);
                }
            }
            CrmDealCommands::ContactLink { deal_id, contact_id, role, primary, notes } => {
                let list = db.crm_link_deal_contact(actor, &deal_id, &contact_id, &role, primary, &notes)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&list)?);
                } else {
                    println!("Linked {} to {} as {} ({} total deal contacts)", contact_id, deal_id, role, list.len());
                }
            }
            CrmDealCommands::ContactUnlink { deal_id, contact_id } => {
                let list = db.crm_unlink_deal_contact(actor, &deal_id, &contact_id)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&list)?);
                } else {
                    println!("Unlinked {} from {} ({} remaining)", contact_id, deal_id, list.len());
                }
            }
        },
    }
    Ok(())
}

fn run_crm_remote(
    cfg: &koherent::client::RemoteConfig,
    action: CrmCommands,
    as_json: bool,
) -> Result<()> {
    use koherent::client::seg;
    use serde_json::json;

    let field = |v: &serde_json::Value, key: &str| -> Result<serde_json::Value> {
        v.get(key)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("server response missing '{key}'"))
    };

    match action {
        CrmCommands::Account { action } => match action {
            CrmAccountCommands::List { org, segment, country, tier, tag, q, limit } => {
                let v = cfg.get_query(
                    "/api/v1/crm/accounts",
                    &[
                        ("org_id", org.unwrap_or_default()),
                        ("segment", segment.unwrap_or_default()),
                        ("country", country.unwrap_or_default()),
                        ("tier", tier.unwrap_or_default()),
                        ("tag", tag.unwrap_or_default()),
                        ("q", q.unwrap_or_default()),
                        ("limit", limit.to_string()),
                    ],
                )?;
                let accs: Vec<CrmAccount> = serde_json::from_value(field(&v, "accounts")?)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&accs)?);
                } else {
                    for a in &accs {
                        let tstr = if a.tags.is_empty() {
                            String::new()
                        } else {
                            format!(" tags=[{}]", a.tags.join(","))
                        };
                        println!(
                            "[{}] {:14} {:12} {:2} {:32} contacts={} deals={} id={}{}",
                            a.tier, a.org_id, a.segment, a.country, a.name, a.contact_count, a.deal_count, a.id, tstr
                        );
                    }
                    println!("({} accounts)", accs.len());
                }
            }
            CrmAccountCommands::Tag { account_id, add, remove } => {
                let body = json!({ "add": add, "remove": remove });
                let v = cfg.post(&format!("/api/v1/crm/accounts/{}/tags", seg(&account_id)), &body)?;
                let acc: CrmAccount = serde_json::from_value(field(&v, "account")?)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&acc)?);
                } else {
                    println!("Updated tags on {}: [{}]", acc.id, acc.tags.join(", "));
                }
            }
            CrmAccountCommands::Add {
                org, name, segment, country, region, tier, website, size_signal, why_now, dm_role, source,
            } => {
                let body = serde_json::to_value(NewCrmAccount {
                    org_id: org,
                    name,
                    segment,
                    country,
                    region,
                    tier,
                    website,
                    size_signal,
                    why_now,
                    decision_maker_role: dm_role,
                    source_url: source,
                    ..Default::default()
                })?;
                let v = cfg.post("/api/v1/crm/accounts", &body)?;
                let acc: CrmAccount = serde_json::from_value(field(&v, "account")?)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&acc)?);
                } else {
                    println!("Upserted account {} ({})", acc.id, acc.name);
                }
            }
        },
        CrmCommands::Contact { action } => match action {
            CrmContactCommands::List { org, account, q, limit } => {
                let v = cfg.get_query(
                    "/api/v1/crm/contacts",
                    &[
                        ("org_id", org.unwrap_or_default()),
                        ("account_id", account.unwrap_or_default()),
                        ("q", q.unwrap_or_default()),
                        ("limit", limit.to_string()),
                    ],
                )?;
                let cs: Vec<CrmContact> = serde_json::from_value(field(&v, "contacts")?)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&cs)?);
                } else {
                    for c in &cs {
                        println!(
                            "{:24} {:24} {:28} {:16} [{}]",
                            c.name, c.role, c.email, c.phone, c.contact_quality
                        );
                    }
                    println!("({} contacts)", cs.len());
                }
            }
            CrmContactCommands::Add {
                org, name, account, role, email, phone, quality, source, relation,
            } => {
                let body = serde_json::to_value(NewCrmContact {
                    org_id: org,
                    account_id: account,
                    name,
                    role,
                    email,
                    phone,
                    contact_quality: quality,
                    source_url: source,
                    relation,
                    ..Default::default()
                })?;
                let v = cfg.post("/api/v1/crm/contacts", &body)?;
                let c: CrmContact = serde_json::from_value(field(&v, "contact")?)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&c)?);
                } else {
                    println!("Upserted contact {} ({})", c.id, c.name);
                }
            }
        },
        CrmCommands::Pipe { action } => match action {
            CrmPipeCommands::List { org } => {
                let v = match org {
                    Some(o) => cfg.get_query("/api/v1/crm/pipelines", &[("org_id", o)])?,
                    None => cfg.get("/api/v1/crm/pipelines")?,
                };
                let pipes: Vec<CrmPipeline> = serde_json::from_value(field(&v, "pipelines")?)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&pipes)?);
                } else {
                    for p in &pipes {
                        println!(
                            "{:28} {:15} stages={:2} deals={:3}  {}",
                            p.id, p.org_id, p.stage_count, p.deal_count, p.name
                        );
                    }
                }
            }
            CrmPipeCommands::Create {
                org, name, id, description, preset, project, contract, currency,
            } => {
                let body = serde_json::to_value(NewCrmPipeline {
                    id,
                    org_id: org,
                    name,
                    description,
                    project_id: project,
                    contract_id: contract,
                    default_currency: currency,
                    preset: Some(preset),
                    stages: vec![],
                })?;
                let v = cfg.post("/api/v1/crm/pipelines", &body)?;
                let board: CrmPipelineBoard = serde_json::from_value(field(&v, "board")?)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&board)?);
                } else {
                    print_crm_board(&board);
                }
            }
            CrmPipeCommands::Show { pipeline_id } => {
                let v = cfg.get(&format!("/api/v1/crm/pipelines/{}", seg(&pipeline_id)))?;
                let board: CrmPipelineBoard = serde_json::from_value(field(&v, "board")?)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&board)?);
                } else {
                    print_crm_board(&board);
                }
            }
            CrmPipeCommands::StageAdd {
                pipeline_id, name, kind, position, agent, skill, artifact, prompt, auto_case,
            } => {
                let body = serde_json::to_value(NewCrmStage {
                    name,
                    stage_kind: kind,
                    position,
                    agent_profile: agent,
                    skill_ref: skill,
                    prompt_template: prompt,
                    auto_create_case: auto_case,
                    expected_artifact: artifact,
                })?;
                let v = cfg.post(&format!("/api/v1/crm/pipelines/{}/stages", seg(&pipeline_id)), &body)?;
                let st: CrmStage = serde_json::from_value(field(&v, "stage")?)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&st)?);
                } else {
                    println!("Added stage {}. {} ({})", st.position, st.name, st.id);
                }
            }
        },
        CrmCommands::Deal { action } => match action {
            CrmDealCommands::BatchCreate {
                pipeline_id, org, segment, country, tier, tag, q, limit, stage, priority,
            } => {
                let body = serde_json::to_value(BatchCreateDealsRequest {
                    pipeline_id,
                    stage_id: stage,
                    account_ids: vec![],
                    filter: CrmAccountFilter {
                        org_id: org,
                        segment,
                        country,
                        tier,
                        tag,
                        q,
                        limit,
                        ..Default::default()
                    },
                    priority,
                    value_amount: None,
                })?;
                let v = cfg.post("/api/v1/crm/deals/batch", &body)?;
                let res: BatchCreateDealsResult = serde_json::from_value(field(&v, "result")?)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!(
                        "Created {} deals in {} (stage {}), skipped {} already in pipeline",
                        res.created.len(),
                        res.pipeline_id,
                        res.stage_id,
                        res.skipped_existing
                    );
                }
            }
            CrmDealCommands::List { pipeline, stage, org } => {
                let mut pairs = Vec::new();
                if let Some(p) = pipeline {
                    pairs.push(("pipeline_id", p));
                }
                if let Some(s) = stage {
                    pairs.push(("stage_id", s));
                }
                if let Some(o) = org {
                    pairs.push(("org_id", o));
                }
                let v = cfg.get_query("/api/v1/crm/deals", &pairs)?;
                let deals: Vec<CrmDeal> = serde_json::from_value(field(&v, "deals")?)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&deals)?);
                } else {
                    for d in &deals {
                        println!(
                            "[{}] {:26} {:28} {:10} id={}",
                            d.account_tier, d.title, d.stage_id, d.status, d.id
                        );
                    }
                    println!("({} deals)", deals.len());
                }
            }
            CrmDealCommands::Show { deal_id } => {
                let v = cfg.get(&format!("/api/v1/crm/deals/{}", seg(&deal_id)))?;
                let det: CrmDealDetail = serde_json::from_value(field(&v, "detail")?)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&det)?);
                } else {
                    print_crm_deal_detail(&det);
                }
            }
            CrmDealCommands::Move {
                deal_id, stage, dispatch, no_dispatch, note,
            } => {
                let body = json!({
                    "stage_id": stage,
                    "dispatch": dispatch_flag(dispatch, no_dispatch),
                    "note": note,
                });
                let v = cfg.post(&format!("/api/v1/crm/deals/{}/move", seg(&deal_id)), &body)?;
                let moved: MoveDealResult = serde_json::from_value(field(&v, "moved")?)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&moved)?);
                } else {
                    println!(
                        "Moved {} -> {} (status={}){}",
                        moved.deal.id,
                        moved.deal.stage_id,
                        moved.deal.status,
                        moved
                            .dispatched_case_id
                            .as_deref()
                            .map(|c| format!(" | dispatched case {c}"))
                            .unwrap_or_default()
                    );
                }
            }
            CrmDealCommands::BatchMove {
                pipeline_id, from, to, dispatch, no_dispatch,
            } => {
                let body = json!({
                    "pipeline_id": pipeline_id,
                    "from_stage_id": from,
                    "to_stage_id": to,
                    "dispatch": dispatch_flag(dispatch, no_dispatch),
                });
                let v = cfg.post("/api/v1/crm/deals/batch-move", &body)?;
                let moved: Vec<MoveDealResult> = serde_json::from_value(field(&v, "moved")?)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&moved)?);
                } else {
                    let cases = moved.iter().filter(|m| m.dispatched_case_id.is_some()).count();
                    println!(
                        "Batch-moved {} deals in {} ({} -> {}), {} cases dispatched",
                        moved.len(),
                        pipeline_id,
                        from,
                        to,
                        cases
                    );
                }
            }
            CrmDealCommands::Attach { deal_id, kind, title, path } => {
                let body = json!({ "kind": kind, "title": title, "path": path });
                let v = cfg.post(&format!("/api/v1/crm/deals/{}/attach", seg(&deal_id)), &body)?;
                let deal: CrmDeal = serde_json::from_value(field(&v, "deal")?)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&deal)?);
                } else {
                    println!(
                        "Attached [{}] '{}' to {} ({} total artifacts)",
                        kind,
                        title,
                        deal.id,
                        deal.artifacts.len()
                    );
                }
            }
            CrmDealCommands::Log { deal_id, kind, summary, detail } => {
                let body = serde_json::to_value(NewCrmInteraction {
                    deal_id: Some(deal_id),
                    kind,
                    summary,
                    detail_md: detail,
                    ..Default::default()
                })?;
                let v = cfg.post("/api/v1/crm/interactions", &body)?;
                let it: CrmInteraction = serde_json::from_value(field(&v, "interaction")?)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&it)?);
                } else {
                    println!("Logged #{} [{}]: {}", it.id, it.kind, it.summary);
                }
            }
            CrmDealCommands::ContactLink { deal_id, contact_id, role, primary, notes } => {
                let body = json!({
                    "contact_id": contact_id,
                    "deal_role": role,
                    "is_primary": primary,
                    "notes": notes,
                });
                let v = cfg.post(&format!("/api/v1/crm/deals/{}/contacts", seg(&deal_id)), &body)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&v)?);
                } else {
                    let n = v.get("deal_contacts").and_then(|a| a.as_array()).map_or(0, |a| a.len());
                    println!("Linked {} to {} as {} ({} total deal contacts)", contact_id, deal_id, role, n);
                }
            }
            CrmDealCommands::ContactUnlink { deal_id, contact_id } => {
                let v = cfg.post(
                    &format!("/api/v1/crm/deals/{}/contacts/{}/unlink", seg(&deal_id), seg(&contact_id)),
                    &json!({}),
                )?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&v)?);
                } else {
                    let n = v.get("deal_contacts").and_then(|a| a.as_array()).map_or(0, |a| a.len());
                    println!("Unlinked {} from {} ({} remaining)", contact_id, deal_id, n);
                }
            }
        },
    }
    Ok(())
}

// ============================================================================
// E14 — Finance & Ledger CLI
// ============================================================================

#[derive(Debug, Subcommand)]
enum FinCommands {
    /// Manage accounting books
    Book {
        #[command(subcommand)]
        action: FinBookCommands,
    },
    /// Journal vouchers (verifikat)
    Voucher {
        #[command(subcommand)]
        action: FinVoucherCommands,
    },
    /// Log & list consulting hours
    Time {
        #[command(subcommand)]
        action: FinTimeCommands,
    },
    /// Invoices (Cool Company / suppliers)
    Invoice {
        #[command(subcommand)]
        action: FinInvoiceCommands,
    },
    /// Trial balance, P&L, Balance Sheet & SKV 4700 VAT report
    Report {
        book_id: String,
        #[arg(long)]
        fy: Option<String>,
        #[arg(long)]
        include_drafts: bool,
    },
    /// Household rolling 25->24 grocery & receipt budget summary
    Budget { book_id: String },
    /// Consulting & Cool Company unbilled / invoiced summary
    Consulting { book_id: String },
    /// Export or import Swedish SIE 4E/4I accounting files
    Sie {
        #[command(subcommand)]
        action: FinSieCommands,
    },
}

#[derive(Debug, Subcommand)]
enum FinBookCommands {
    List {
        #[arg(long)]
        org: Option<String>,
    },
    Create {
        #[arg(long)]
        org: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        id: Option<String>,
        #[arg(long, default_value = "ab")]
        entity_type: String,
        #[arg(long, default_value = "bas2026")]
        chart: String,
        #[arg(long, default_value = "SEK")]
        currency: String,
        #[arg(long, default_value = "")]
        org_number: String,
        #[arg(long)]
        year: Option<i32>,
    },
}

#[derive(Debug, Subcommand)]
enum FinVoucherCommands {
    List {
        book_id: String,
        #[arg(long)]
        status: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    Add {
        book_id: String,
        #[arg(long)]
        date: String,
        #[arg(long)]
        desc: String,
        #[arg(long)]
        debit_account: String,
        #[arg(long)]
        credit_account: String,
        /// Amount in major units (e.g. 125.50 SEK)
        #[arg(long)]
        amount: f64,
        #[arg(long, default_value = "A")]
        series: String,
        #[arg(long)]
        post: bool,
    },
    Post { voucher_id: String },
    Reverse {
        voucher_id: String,
        #[arg(long)]
        date: Option<String>,
        #[arg(long)]
        reason: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum FinTimeCommands {
    List {
        book_id: String,
        #[arg(long)]
        org: Option<String>,
        #[arg(long)]
        status: Option<String>,
    },
    Log {
        book_id: String,
        #[arg(long)]
        org: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        contract: Option<String>,
        #[arg(long)]
        date: String,
        #[arg(long)]
        hours: f64,
        #[arg(long, default_value_t = 850.0)]
        rate: f64,
        #[arg(long)]
        desc: String,
    },
}

#[derive(Debug, Subcommand)]
enum FinInvoiceCommands {
    List {
        book_id: String,
        #[arg(long)]
        direction: Option<String>,
        #[arg(long)]
        status: Option<String>,
    },
    Add {
        book_id: String,
        #[arg(long)]
        org: Option<String>,
        #[arg(long)]
        counterparty: String,
        #[arg(long)]
        date: String,
        #[arg(long)]
        net: f64,
        #[arg(long, default_value_t = 0.0)]
        vat: f64,
        #[arg(long, default_value = "cool_company")]
        channel: String,
        #[arg(long, default_value = "")]
        number: String,
        #[arg(long, default_value = "sent")]
        status: String,
    },
}

#[derive(Debug, Subcommand)]
enum FinSieCommands {
    Export {
        book_id: String,
        #[arg(long)]
        fy: Option<String>,
        #[arg(long)]
        include_drafts: bool,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    Import {
        book_id: String,
        path: PathBuf,
        #[arg(long)]
        auto_post: bool,
    },
}

fn fmt_minor(minor: i64, cur: &str) -> String {
    let sign = if minor < 0 { "-" } else { "" };
    let abs = minor.unsigned_abs();
    format!("{sign}{}.{:02} {cur}", abs / 100, abs % 100)
}

fn print_fin_report(rep: &FinancialReport) {
    println!(
        "=== {} ({}) [{}] ===",
        rep.book_name, rep.fiscal_year_label, rep.currency
    );
    println!(
        "Tillgångar: {} | Skulder: {} | Eget kapital: {}",
        fmt_minor(rep.total_assets_minor, &rep.currency),
        fmt_minor(rep.total_liabilities_minor, &rep.currency),
        fmt_minor(rep.total_equity_minor, &rep.currency)
    );
    println!(
        "Intäkter: {} | Kostnader: {} | Resultat: {}",
        fmt_minor(rep.total_revenue_minor, &rep.currency),
        fmt_minor(rep.total_expenses_minor, &rep.currency),
        fmt_minor(rep.net_result_minor, &rep.currency)
    );
    for r in &rep.rows {
        println!(
            "  {:5} {:42} IB={:>12}  Net={:>12}  UB={:>12}",
            r.code,
            r.name.chars().take(42).collect::<String>(),
            fmt_minor(r.opening_minor, ""),
            fmt_minor(r.period_net_minor, ""),
            fmt_minor(r.closing_minor, "")
        );
    }
}

fn run_fin_local(db: &Database, actor: &koherent::models::Actor, action: FinCommands, as_json: bool) -> Result<()> {
    match action {
        FinCommands::Book { action } => match action {
            FinBookCommands::List { org } => {
                let books = db.fin_list_books(actor, org.as_deref())?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&books)?);
                } else {
                    for b in &books {
                        println!(
                            "{:24} {:15} {:10} {:8} {} ver={} omatch={}",
                            b.id, b.org_id, b.entity_type, b.chart_standard, b.currency, b.voucher_count, b.unmatched_tx_count
                        );
                    }
                }
            }
            FinBookCommands::Create {
                org, name, id, entity_type, chart, currency, org_number, year,
            } => {
                let b = db.fin_create_book(
                    actor,
                    NewFinBook {
                        id,
                        org_id: org,
                        name,
                        entity_type,
                        org_number,
                        chart_standard: chart,
                        currency,
                        initial_fiscal_year: year,
                        ..Default::default()
                    },
                )?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&b)?);
                } else {
                    println!("Created book {} ({}, {})", b.id, b.name, b.chart_standard);
                }
            }
        },
        FinCommands::Voucher { action } => match action {
            FinVoucherCommands::List { book_id, status, limit } => {
                let vs = db.fin_list_vouchers(actor, &book_id, None, status.as_deref(), limit)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&vs)?);
                } else {
                    for v in &vs {
                        let tag = v
                            .voucher_number
                            .map(|n| format!("{}{}", v.series, n))
                            .unwrap_or_else(|| "DRAFT".to_string());
                        println!(
                            "{:18} {:7} {} {:>12}  {}",
                            v.id, tag, v.voucher_date, fmt_minor(v.total_debit_minor, ""), v.description
                        );
                    }
                }
            }
            FinVoucherCommands::Add {
                book_id, date, desc, debit_account, credit_account, amount, series, post,
            } => {
                let minor = (amount * 100.0).round() as i64;
                let v = db.fin_create_voucher(
                    actor,
                    NewFinVoucher {
                        book_id,
                        series,
                        voucher_date: date,
                        description: desc,
                        auto_post: post,
                        lines: vec![
                            NewFinVoucherLine {
                                account_code: debit_account,
                                debit_minor: minor,
                                ..Default::default()
                            },
                            NewFinVoucherLine {
                                account_code: credit_account,
                                credit_minor: minor,
                                ..Default::default()
                            },
                        ],
                        ..Default::default()
                    },
                )?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&v)?);
                } else {
                    println!("Voucher {} [{}] ({})", v.id, v.status, v.description);
                }
            }
            FinVoucherCommands::Post { voucher_id } => {
                let v = db.fin_post_voucher(actor, &voucher_id)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&v)?);
                } else {
                    println!("Posted {} as {}{}", v.id, v.series, v.voucher_number.unwrap_or(0));
                }
            }
            FinVoucherCommands::Reverse { voucher_id, date, reason } => {
                let v = db.fin_reverse_voucher(actor, &voucher_id, date.as_deref(), reason.as_deref())?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&v)?);
                } else {
                    println!("Reversed {} -> {}{} ({})", voucher_id, v.series, v.voucher_number.unwrap_or(0), v.id);
                }
            }
        },
        FinCommands::Time { action } => match action {
            FinTimeCommands::List { book_id, org, status } => {
                let entries = db.fin_list_time_entries(actor, &book_id, org.as_deref(), status.as_deref())?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&entries)?);
                } else {
                    for t in &entries {
                        println!(
                            "{} {:12} {:5.2}h {:>10} [{}] {}",
                            t.work_date, t.org_id, t.hours, fmt_minor(t.amount_minor, "SEK"), t.status, t.description
                        );
                    }
                }
            }
            FinTimeCommands::Log { book_id, org, project, contract, date, hours, rate, desc } => {
                let t = db.fin_log_time(
                    actor,
                    NewFinTimeEntry {
                        book_id,
                        org_id: org,
                        project_id: project,
                        contract_id: contract,
                        work_date: date,
                        hours,
                        hourly_rate_minor: (rate * 100.0).round() as i64,
                        billable: true,
                        description: desc,
                        ..Default::default()
                    },
                )?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&t)?);
                } else {
                    println!("Logged {} ({:.2}h = {})", t.id, t.hours, fmt_minor(t.amount_minor, "SEK"));
                }
            }
        },
        FinCommands::Invoice { action } => match action {
            FinInvoiceCommands::List { book_id, direction, status } => {
                let invs = db.fin_list_invoices(actor, &book_id, direction.as_deref(), status.as_deref())?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&invs)?);
                } else {
                    for i in &invs {
                        println!(
                            "{} {:12} {:20} {:>12} [{}] ({})",
                            i.issue_date, i.invoice_number, i.counterparty_name, fmt_minor(i.net_minor, &i.currency), i.status, i.channel
                        );
                    }
                }
            }
            FinInvoiceCommands::Add { book_id, org, counterparty, date, net, vat, channel, number, status } => {
                let inv = db.fin_create_invoice(
                    actor,
                    NewFinInvoice {
                        book_id,
                        org_id: org,
                        counterparty_name: counterparty,
                        issue_date: date,
                        net_minor: (net * 100.0).round() as i64,
                        vat_minor: (vat * 100.0).round() as i64,
                        channel,
                        invoice_number: number,
                        status,
                        ..Default::default()
                    },
                )?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&inv)?);
                } else {
                    println!("Invoice {} ({}, {})", inv.id, inv.counterparty_name, fmt_minor(inv.net_minor, &inv.currency));
                }
            }
        },
        FinCommands::Report { book_id, fy, include_drafts } => {
            let rep = db.fin_report(actor, &book_id, fy.as_deref(), include_drafts)?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                print_fin_report(&rep);
            }
        }
        FinCommands::Budget { book_id } => {
            let rep = db.fin_household_budget_report(actor, &book_id)?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                println!(
                    "=== Familjebudget ({} -> {}, mål {}) ===",
                    rep.budget_cycle_day,
                    rep.budget_cycle_day - 1,
                    fmt_minor(rep.monthly_budget_minor, "SEK")
                );
                for p in &rep.periods {
                    println!(
                        "  {}  courses={:>12}  kvar={:>12}  övrigt={:>10}  ({} kvitton)",
                        p.budget_period,
                        fmt_minor(p.grocery_total_minor, "kr"),
                        fmt_minor(p.remaining_minor, "kr"),
                        fmt_minor(p.non_grocery_total_minor, "kr"),
                        p.receipt_count
                    );
                }
            }
        }
        FinCommands::Consulting { book_id } => {
            let s = db.fin_consulting_summary(actor, &book_id)?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&s)?);
            } else {
                println!(
                    "Ofakturerat: {:.2}h ({}) | Fakturerat: {} | Betalt: {} | Utestående: {}",
                    s.total_unbilled_hours,
                    fmt_minor(s.total_unbilled_minor, "SEK"),
                    fmt_minor(s.total_invoiced_net_minor, "SEK"),
                    fmt_minor(s.total_paid_net_minor, "SEK"),
                    fmt_minor(s.total_outstanding_net_minor, "SEK"),
                );
            }
        }
        FinCommands::Sie { action } => match action {
            FinSieCommands::Export { book_id, fy, include_drafts, out } => {
                let bytes = db.fin_export_sie4e_pc8(actor, &book_id, fy.as_deref(), include_drafts)?;
                if let Some(p) = out {
                    std::fs::write(&p, &bytes)?;
                    println!("Wrote {} bytes SIE 4E (PC8) to {}", bytes.len(), p.display());
                } else {
                    let utf8 = db.fin_export_sie4e_utf8(actor, &book_id, fy.as_deref(), include_drafts)?;
                    print!("{utf8}");
                }
            }
            FinSieCommands::Import { book_id, path, auto_post } => {
                let raw = std::fs::read(&path)?;
                let res = db.fin_import_sie4(actor, &book_id, &raw, auto_post)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!(
                        "Imported SIE 4: {} accounts, {} IB, {} vouchers",
                        res.accounts_upserted, res.opening_balances_set, res.vouchers_imported
                    );
                }
            }
        },
    }
    Ok(())
}

fn run_fin_remote(
    cfg: &koherent::client::RemoteConfig,
    action: FinCommands,
    as_json: bool,
) -> Result<()> {
    use koherent::client::{field, seg};
    use serde_json::json;

    match action {
        FinCommands::Book { action } => match action {
            FinBookCommands::List { org } => {
                let v = cfg.get_query(
                    "/api/v1/finance/books",
                    &[("org_id", org.unwrap_or_default())],
                )?;
                let books: Vec<FinBook> = field(&v, "books")?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&books)?);
                } else {
                    for b in &books {
                        println!(
                            "{:24} {:15} {:10} {:8} {} ver={} omatch={}",
                            b.id, b.org_id, b.entity_type, b.chart_standard, b.currency, b.voucher_count, b.unmatched_tx_count
                        );
                    }
                }
            }
            FinBookCommands::Create {
                org, name, id, entity_type, chart, currency, org_number, year,
            } => {
                let body = serde_json::to_value(NewFinBook {
                    id,
                    org_id: org,
                    name,
                    entity_type,
                    org_number,
                    chart_standard: chart,
                    currency,
                    initial_fiscal_year: year,
                    ..Default::default()
                })?;
                let v = cfg.post("/api/v1/finance/books", &body)?;
                let b: FinBook = field(&v, "book")?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&b)?);
                } else {
                    println!("Created book {} ({})", b.id, b.name);
                }
            }
        },
        FinCommands::Voucher { action } => match action {
            FinVoucherCommands::List { book_id, status, limit } => {
                let v = cfg.get_query(
                    &format!("/api/v1/finance/books/{}/vouchers", seg(&book_id)),
                    &[
                        ("status", status.unwrap_or_default()),
                        ("limit", limit.to_string()),
                    ],
                )?;
                let vs: Vec<FinVoucher> = field(&v, "vouchers")?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&vs)?);
                } else {
                    for x in &vs {
                        let tag = x
                            .voucher_number
                            .map(|n| format!("{}{}", x.series, n))
                            .unwrap_or_else(|| "DRAFT".to_string());
                        println!(
                            "{:18} {:7} {} {:>12}  {}",
                            x.id, tag, x.voucher_date, fmt_minor(x.total_debit_minor, ""), x.description
                        );
                    }
                }
            }
            FinVoucherCommands::Add {
                book_id, date, desc, debit_account, credit_account, amount, series, post,
            } => {
                let minor = (amount * 100.0).round() as i64;
                let body = serde_json::to_value(NewFinVoucher {
                    book_id: book_id.clone(),
                    series,
                    voucher_date: date,
                    description: desc,
                    auto_post: post,
                    lines: vec![
                        NewFinVoucherLine {
                            account_code: debit_account,
                            debit_minor: minor,
                            ..Default::default()
                        },
                        NewFinVoucherLine {
                            account_code: credit_account,
                            credit_minor: minor,
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                })?;
                let v = cfg.post(&format!("/api/v1/finance/books/{}/vouchers", seg(&book_id)), &body)?;
                let vch: FinVoucher = field(&v, "voucher")?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&vch)?);
                } else {
                    println!("Voucher {} [{}]", vch.id, vch.status);
                }
            }
            FinVoucherCommands::Post { voucher_id } => {
                let v = cfg.post(&format!("/api/v1/finance/vouchers/{}/post", seg(&voucher_id)), &json!({}))?;
                let vch: FinVoucher = field(&v, "voucher")?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&vch)?);
                } else {
                    println!("Posted {} as {}{}", vch.id, vch.series, vch.voucher_number.unwrap_or(0));
                }
            }
            FinVoucherCommands::Reverse { voucher_id, date, reason } => {
                let v = cfg.post(
                    &format!("/api/v1/finance/vouchers/{}/reverse", seg(&voucher_id)),
                    &json!({ "reversal_date": date, "reason": reason }),
                )?;
                let vch: FinVoucher = field(&v, "voucher")?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&vch)?);
                } else {
                    println!("Reversed {} -> {}", voucher_id, vch.id);
                }
            }
        },
        FinCommands::Time { action } => match action {
            FinTimeCommands::List { book_id, org, status } => {
                let v = cfg.get_query(
                    &format!("/api/v1/finance/books/{}/time-entries", seg(&book_id)),
                    &[
                        ("org_id", org.unwrap_or_default()),
                        ("status", status.unwrap_or_default()),
                    ],
                )?;
                let entries: Vec<FinTimeEntry> = field(&v, "entries")?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&entries)?);
                } else {
                    for t in &entries {
                        println!("{} {:12} {:5.2}h [{}] {}", t.work_date, t.org_id, t.hours, t.status, t.description);
                    }
                }
            }
            FinTimeCommands::Log { book_id, org, project, contract, date, hours, rate, desc } => {
                let body = serde_json::to_value(NewFinTimeEntry {
                    book_id: book_id.clone(),
                    org_id: org,
                    project_id: project,
                    contract_id: contract,
                    work_date: date,
                    hours,
                    hourly_rate_minor: (rate * 100.0).round() as i64,
                    billable: true,
                    description: desc,
                    ..Default::default()
                })?;
                let v = cfg.post(&format!("/api/v1/finance/books/{}/time-entries", seg(&book_id)), &body)?;
                let t: FinTimeEntry = field(&v, "entry")?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&t)?);
                } else {
                    println!("Logged {} ({:.2}h)", t.id, t.hours);
                }
            }
        },
        FinCommands::Invoice { action } => match action {
            FinInvoiceCommands::List { book_id, direction, status } => {
                let v = cfg.get_query(
                    &format!("/api/v1/finance/books/{}/invoices", seg(&book_id)),
                    &[
                        ("direction", direction.unwrap_or_default()),
                        ("status", status.unwrap_or_default()),
                    ],
                )?;
                let invs: Vec<FinInvoice> = field(&v, "invoices")?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&invs)?);
                } else {
                    for i in &invs {
                        println!("{} {:12} {:20} {:>12} [{}]", i.issue_date, i.invoice_number, i.counterparty_name, fmt_minor(i.net_minor, &i.currency), i.status);
                    }
                }
            }
            FinInvoiceCommands::Add { book_id, org, counterparty, date, net, vat, channel, number, status } => {
                let body = serde_json::to_value(NewFinInvoice {
                    book_id: book_id.clone(),
                    org_id: org,
                    counterparty_name: counterparty,
                    issue_date: date,
                    net_minor: (net * 100.0).round() as i64,
                    vat_minor: (vat * 100.0).round() as i64,
                    channel,
                    invoice_number: number,
                    status,
                    ..Default::default()
                })?;
                let v = cfg.post(&format!("/api/v1/finance/books/{}/invoices", seg(&book_id)), &body)?;
                let inv: FinInvoice = field(&v, "invoice")?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&inv)?);
                } else {
                    println!("Invoice {} ({})", inv.id, inv.counterparty_name);
                }
            }
        },
        FinCommands::Report { book_id, fy, include_drafts } => {
            let v = cfg.get_query(
                &format!("/api/v1/finance/books/{}/report", seg(&book_id)),
                &[
                    ("fiscal_year_id", fy.unwrap_or_default()),
                    ("include_drafts", include_drafts.to_string()),
                ],
            )?;
            let rep: FinancialReport = field(&v, "report")?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                print_fin_report(&rep);
            }
        }
        FinCommands::Budget { book_id } => {
            let v = cfg.get(&format!("/api/v1/finance/books/{}/household-budget", seg(&book_id)))?;
            let rep: HouseholdBudgetReport = field(&v, "report")?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                for p in &rep.periods {
                    println!("  {}  courses={}  kvar={}", p.budget_period, fmt_minor(p.grocery_total_minor, "kr"), fmt_minor(p.remaining_minor, "kr"));
                }
            }
        }
        FinCommands::Consulting { book_id } => {
            let v = cfg.get(&format!("/api/v1/finance/books/{}/consulting-summary", seg(&book_id)))?;
            let s: ConsultingSummary = field(&v, "summary")?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&s)?);
            } else {
                println!("Ofakturerat: {:.2}h ({}) | Fakturerat: {}", s.total_unbilled_hours, fmt_minor(s.total_unbilled_minor, "SEK"), fmt_minor(s.total_invoiced_net_minor, "SEK"));
            }
        }
        FinCommands::Sie { action } => match action {
            FinSieCommands::Export { book_id, fy, include_drafts, out } => {
                let mut path = format!(
                    "/api/v1/finance/books/{}/sie4e?include_drafts={}",
                    seg(&book_id),
                    include_drafts
                );
                if let Some(f) = fy {
                    path.push_str(&format!("&fiscal_year_id={}", seg(&f)));
                }
                let resp = cfg.request("GET", &path, None)?;
                if resp.status >= 400 {
                    anyhow::bail!("SIE export failed (HTTP {})", resp.status);
                }
                if let Some(p) = out {
                    std::fs::write(&p, &resp.body)?;
                    println!("Wrote {} bytes SIE 4E to {}", resp.body.len(), p.display());
                } else {
                    print!("{}", koherent::sie::decode_sie_bytes(&resp.body));
                }
            }
            FinSieCommands::Import { book_id, path, auto_post } => {
                let raw = std::fs::read(&path)?;
                let sie_text = koherent::sie::decode_sie_bytes(&raw);
                let v = cfg.post(
                    &format!("/api/v1/finance/books/{}/sie4-import", seg(&book_id)),
                    &json!({ "sie_text": sie_text, "auto_post": auto_post }),
                )?;
                println!("{}", serde_json::to_string_pretty(&v)?);
            }
        },
    }
    Ok(())
}

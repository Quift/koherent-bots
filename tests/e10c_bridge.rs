//! E10c — the Hermes bridge over REST (contracts/e10-server-backend.md §E10c).
//!
//! Spawns the real `koherent` binary: a `koherent serve` on a loopback port (a *server* database
//! without Hermes tables) and the CLI in client mode with `KOHERENT_URL` + a person's token,
//! running `koherent hermes sync|reply|dispatch` against each laptop's own `kanban.db`.
//!
//! * visibility: two persons, two kanbans; Solveig's bridge receives none of Pierre-Emil's
//!   private cases, none from orgs she is not in, and none of his shared cases that merely show up
//!   in her queue;
//! * roundtrip: dispatch → card, blocked → gate on the server, review → no gate, answer on the
//!   server → card unblocked, done → case closed;
//! * the split script (`scripts/e10c-split-db.py`) on a freshly built unified file.

use koherent::bridge::selects_case;
use koherent::db::{Database, HERMES_TABLES};
use koherent::models::{Actor, Case};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_koherent");
const SEED_TS: &str = "2026-12-01T10:00:00+00:00";

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

struct Fixture {
    _tmp: TempDir,
    root: PathBuf,
    server_db: PathBuf,
    pe_token: String,
    sv_token: String,
    hermes_token: String,
}

fn seed_case(
    sql: &Connection,
    id: &str,
    owner: &str,
    vis: &str,
    assignee: &str,
    org: Option<&str>,
) {
    sql.execute(
        "INSERT INTO cases (id, title, status, priority, owner_id, assignee_id, visibility,
                            agent_state, org_id, body_md, created_at, updated_at)
         VALUES (?1, ?2, 'active', 'medium', ?3, ?4, ?5, 'queued', ?6, ?7, ?8, ?8)",
        params![
            id,
            format!("Titel {id}"),
            owner,
            assignee,
            vis,
            org,
            format!("Brödtext {id}"),
            SEED_TS
        ],
    )
    .unwrap();
}

/// Server database + one `koherent serve`-ready file. No Hermes tables (`open_server`).
fn fixture() -> Fixture {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().to_path_buf();
    let server_db = root.join("server/koherent.db");
    let (pe_token, sv_token, hermes_token) = {
        let db = Database::open_server(&server_db).unwrap();
        assert!(
            !db.has_hermes_tables(),
            "the server database must not get the Hermes kernel tables"
        );
        (
            db.create_api_token("pierre-emil", "test").unwrap().1,
            db.create_api_token("solveig", "test").unwrap().1,
            db.create_api_token("hermes", "test").unwrap().1,
        )
    };
    let sql = Connection::open(&server_db).unwrap();
    sql.execute_batch("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")
        .unwrap();
    // Pierre-Emil's cases, all assigned to the generic `hermes` agent unless noted.
    seed_case(
        &sql,
        "pe-private",
        "pierre-emil",
        "private",
        "hermes",
        Some("pierre-emil"),
    );
    seed_case(
        &sql,
        "pe-client",
        "pierre-emil",
        "shared",
        "hermes",
        Some("koherent"),
    );
    seed_case(&sql, "pe-orgless", "pierre-emil", "shared", "hermes", None);
    seed_case(
        &sql,
        "pe-famille",
        "pierre-emil",
        "shared",
        "hermes",
        Some("famille"),
    );
    seed_case(
        &sql,
        "pe-builder",
        "pierre-emil",
        "shared",
        "builder",
        Some("koherent"),
    );
    seed_case(
        &sql,
        "pe-human",
        "pierre-emil",
        "shared",
        "pierre-emil",
        Some("koherent"),
    );
    // Shared, PE-owned, but explicitly handed to Solveig's own Hermes.
    seed_case(
        &sql,
        "pe-to-sv-hermes",
        "pierre-emil",
        "shared",
        "hermes-solveig",
        Some("famille"),
    );
    // Solveig's cases.
    seed_case(
        &sql,
        "sv-own",
        "solveig",
        "shared",
        "hermes",
        Some("famille"),
    );
    seed_case(
        &sql,
        "sv-private",
        "solveig",
        "private",
        "hermes",
        Some("solveig"),
    );
    Fixture {
        _tmp: tmp,
        root,
        server_db,
        pe_token,
        sv_token,
        hermes_token,
    }
}

struct Server {
    child: Child,
    port: u16,
}

impl Server {
    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn start_server(db: &Path) -> Server {
    let port = free_port();
    let child = Command::new(BIN)
        .args([
            "--db",
            db.to_str().unwrap(),
            "serve",
            "--bind",
            &format!("127.0.0.1:{port}"),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn koherent serve");
    let server = Server { child, port };
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let ok = std::net::TcpStream::connect_timeout(
            &format!("127.0.0.1:{port}").parse().unwrap(),
            Duration::from_millis(200),
        )
        .is_ok();
        if ok {
            // Port is open; wait for a real health answer.
            let out = Command::new(BIN)
                .env("KOHERENT_URL", server.url())
                .env("KOHERENT_TOKEN", "koh_probe")
                .args(["--json", "summary"])
                .output()
                .unwrap();
            // 1 = server answered (401 for the probe token); 3 = unreachable.
            if out.status.code() != Some(3) {
                return server;
            }
        }
        assert!(Instant::now() < deadline, "koherent serve never came up");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `koherent --json hermes <args>` as a person in client mode against `server`.
fn run_as(server: &Server, token: &str, fallback_db: &Path, args: &[&str]) -> std::process::Output {
    Command::new(BIN)
        .env("KOHERENT_URL", server.url())
        .env("KOHERENT_TOKEN", token)
        .env("KOHERENT_DB", fallback_db)
        .env_remove("KOHERENT_ACTOR")
        .env_remove("KOHERENT_TOKEN_FILE")
        .env_remove("KOHERENT_HERMES_KANBAN_DB")
        .env_remove("HERMES_KANBAN_DB")
        .env_remove("KOHERENT_HERMES_PROFILES")
        .arg("--json")
        .args(args)
        .output()
        .unwrap()
}

fn ok_json(out: std::process::Output, ctx: &str) -> Value {
    assert!(
        out.status.success(),
        "{ctx} exited {:?}\nstdout: {}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "{ctx}: stdout is not JSON ({e}): {}",
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

fn sync(server: &Server, token: &str, kanban: &Path) -> Value {
    let fallback = kanban.with_file_name("must-not-exist.db");
    let v = ok_json(
        run_as(
            server,
            token,
            &fallback,
            &[
                "hermes",
                "sync",
                "--kanban-db",
                kanban.to_str().unwrap(),
                "--profile",
                "builder",
            ],
        ),
        "hermes sync",
    );
    assert!(
        !fallback.exists(),
        "client mode must never fall back to a local koherent.db"
    );
    v
}

/// A fresh laptop kanban.db path (created by the bridge on first use).
fn kanban_path(f: &Fixture, who: &str) -> PathBuf {
    f.root.join(format!("{who}/kanban.db"))
}

fn cards(kanban: &Path) -> Vec<(String, String, String, String)> {
    // (idempotency_key, assignee, status, id) sorted by key
    let sql = Connection::open(kanban).unwrap();
    let mut stmt = sql
        .prepare(
            "SELECT COALESCE(idempotency_key, ''), COALESCE(assignee, ''), status, id
             FROM tasks ORDER BY idempotency_key",
        )
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}

fn keys(kanban: &Path) -> Vec<String> {
    cards(kanban).into_iter().map(|c| c.0).collect()
}

fn case_row(server_db: &Path, id: &str) -> Value {
    let sql = Connection::open(server_db).unwrap();
    sql.query_row(
        "SELECT status, agent_state, assignee_id, gate_prompt, status_detail, hermes_task_id, visibility
         FROM cases WHERE id = ?1",
        params![id],
        |r| {
            Ok(json!({
                "status": r.get::<_, String>(0)?,
                "agent_state": r.get::<_, String>(1)?,
                "assignee_id": r.get::<_, String>(2)?,
                "gate_prompt": r.get::<_, Option<String>>(3)?,
                "status_detail": r.get::<_, String>(4)?,
                "hermes_task_id": r.get::<_, Option<String>>(5)?,
                "visibility": r.get::<_, String>(6)?,
            }))
        },
    )
    .unwrap()
}

fn set_card(kanban: &Path, card: &str, status: &str, result: Option<&str>) {
    let sql = Connection::open(kanban).unwrap();
    sql.execute(
        "UPDATE tasks SET status = ?2, result = COALESCE(?3, result) WHERE id = ?1",
        params![card, status, result],
    )
    .unwrap();
}

fn comment(kanban: &Path, card: &str, author: &str, body: &str, at: i64) {
    let sql = Connection::open(kanban).unwrap();
    sql.execute(
        "INSERT INTO task_comments (task_id, author, body, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![card, author, body, at],
    )
    .unwrap();
}

fn card_id_for(kanban: &Path, case: &str) -> String {
    cards(kanban)
        .into_iter()
        .find(|c| c.0 == format!("koherent:{case}"))
        .unwrap_or_else(|| panic!("no card for {case}"))
        .3
}

fn notifications(server_db: &Path, recipient: &str) -> Vec<Value> {
    let sql = Connection::open(server_db).unwrap();
    let mut stmt = sql
        .prepare(
            "SELECT title, urgency, replace_key, read_at IS NOT NULL, delivered_desktop_at IS NOT NULL, sticky
             FROM notifications WHERE recipient_id = ?1 ORDER BY created_at, id",
        )
        .unwrap();
    stmt.query_map(params![recipient], |r| {
        Ok(json!({
            "title": r.get::<_, String>(0)?,
            "urgency": r.get::<_, String>(1)?,
            "replace_key": r.get::<_, Option<String>>(2)?,
            "read": r.get::<_, bool>(3)?,
            "pre_acked": r.get::<_, bool>(4)?,
            "sticky": r.get::<_, bool>(5)?,
        }))
    })
    .unwrap()
    .map(|r| r.unwrap())
    .collect()
}

fn rest(
    server: &Server,
    token: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let cfg = koherent::client::RemoteConfig::new(&server.url(), token).unwrap();
    let resp = cfg.request(method, path, body.as_ref()).unwrap();
    (
        resp.status,
        serde_json::from_slice(&resp.body).unwrap_or(Value::Null),
    )
}

// ---------------------------------------------------------------------------
// Visibility per person
// ---------------------------------------------------------------------------

fn actor(id: &str, kind: &str) -> Actor {
    serde_json::from_value(json!({
        "id": id, "kind": kind, "display_name": id, "oidc_sub": null, "created_at": SEED_TS
    }))
    .unwrap()
}

fn case_value(id: &str, owner: &str, vis: &str, assignee: &str) -> Case {
    serde_json::from_value(json!({
        "id": id, "project_id": null, "pillar_id": null, "title": id, "status": "active",
        "status_detail": "", "priority": "medium", "owner_id": owner, "assignee_id": assignee,
        "visibility": vis, "agent_state": "queued", "gate_prompt": null, "workflow_ref": null,
        "lock_session": null, "lock_acquired_at": null, "is_now": false, "planned_start": null,
        "planned_end": null, "due_at": null, "completed_at": null, "estimated_minutes": null,
        "body_md": "", "vault_path": null, "hermes_task_id": null, "org_id": null,
        "rank": null, "not_before": null, "waiting_on": null, "waiting_since": null,
        "created_at": SEED_TS, "updated_at": SEED_TS
    }))
    .unwrap()
}

/// The bridge-side rule on its own: a person's laptop runs what the person owns plus shared
/// cases handed to their own Hermes (`hermes-<person>`), and nothing else.
#[test]
fn selection_rule_owner_or_own_hermes() {
    let pe = actor("pierre-emil", "human");
    let sv = actor("solveig", "human");
    // Pierre-Emil's cases never go to Solveig's laptop, shared or not, org-less or not.
    for vis in ["private", "shared"] {
        assert!(selects_case(
            &pe,
            &case_value("a", "pierre-emil", vis, "hermes")
        ));
        assert!(
            !selects_case(&sv, &case_value("a", "pierre-emil", vis, "hermes")),
            "Solveig's bridge must not pick up Pierre-Emil's {vis} case"
        );
    }
    // Handed to Solveig's own Hermes: hers (shared), but not Pierre-Emil's other Hermes.
    assert!(selects_case(
        &sv,
        &case_value("b", "pierre-emil", "shared", "hermes-solveig")
    ));
    assert!(!selects_case(
        &sv,
        &case_value("b", "pierre-emil", "shared", "hermes-pierre-emil")
    ));
    assert!(!selects_case(
        &sv,
        &case_value("b", "pierre-emil", "shared", "builder")
    ));
    // An agent token never bridges.
    assert!(!selects_case(
        &actor("hermes", "agent"),
        &case_value("c", "hermes", "shared", "hermes")
    ));
}

#[test]
fn two_laptops_get_only_their_persons_cards() {
    let f = fixture();
    let server = start_server(&f.server_db);
    let pe_kanban = kanban_path(&f, "pe");
    let sv_kanban = kanban_path(&f, "sv");

    let sv_rep = sync(&server, &f.sv_token, &sv_kanban);
    let pe_rep = sync(&server, &f.pe_token, &pe_kanban);

    // Solveig: her own cases + the one handed to her Hermes. None of Pierre-Emil's.
    assert_eq!(
        keys(&sv_kanban),
        [
            "koherent:pe-to-sv-hermes",
            "koherent:sv-own",
            "koherent:sv-private"
        ],
        "Solveig's kanban: {sv_rep}"
    );
    assert_eq!(sv_rep["pushed_to_hermes"], 3);

    // Pierre-Emil: everything he owns that is assigned to an agent of his, incl. the private one.
    // Not the human-assigned one, not Solveig's, not the one handed to Solveig's Hermes.
    assert_eq!(
        keys(&pe_kanban),
        [
            "koherent:pe-builder",
            "koherent:pe-client",
            "koherent:pe-famille",
            "koherent:pe-orgless",
            "koherent:pe-private"
        ],
        "Pierre-Emil's kanban: {pe_rep}"
    );
    // The builder case becomes a builder card; generic `hermes` cases use the default profile.
    let by_key: std::collections::HashMap<_, _> = cards(&pe_kanban)
        .into_iter()
        .map(|c| (c.0.clone(), c))
        .collect();
    assert_eq!(by_key["koherent:pe-builder"].1, "builder");
    assert_eq!(by_key["koherent:pe-client"].1, "builder", "default profile");

    // Nothing of Pierre-Emil's text reached Solveig's file (titles, bodies, comments, events).
    let dump = {
        let sql = Connection::open(&sv_kanban).unwrap();
        let mut all = String::new();
        for t in ["tasks", "task_comments", "task_events"] {
            let mut stmt = sql.prepare(&format!("SELECT * FROM {t}")).unwrap();
            let n = stmt.column_count();
            let mut rows = stmt.query([]).unwrap();
            while let Some(r) = rows.next().unwrap() {
                for i in 0..n {
                    all.push_str(&format!("{:?}|", r.get_ref(i).unwrap()));
                }
            }
        }
        all
    };
    for secret in [
        "pe-private",
        "pe-client",
        "pe-orgless",
        "pe-famille",
        "pe-builder",
    ] {
        assert!(
            !dump.contains(secret),
            "Solveig's kanban.db leaked {secret}: {dump}"
        );
    }

    // The server recorded each card on exactly one laptop.
    for (case, who) in [
        ("pe-private", &pe_kanban),
        ("sv-own", &sv_kanban),
        ("pe-to-sv-hermes", &sv_kanban),
    ] {
        let row = case_row(&f.server_db, case);
        assert_eq!(row["hermes_task_id"], card_id_for(who, case), "{case}");
        assert_eq!(row["agent_state"], "queued");
    }
    // Untouched on the server: cases that no bridge took.
    assert_eq!(
        case_row(&f.server_db, "pe-human")["hermes_task_id"],
        Value::Null
    );
}

/// Defence in depth: even a modified client cannot take a case that is not its person's. The
/// server answers 403 (`hermes-link`), first for invisible cases, then for visible-but-foreign ones.
#[test]
fn server_refuses_to_link_a_case_that_is_not_the_callers() {
    let f = fixture();
    let server = start_server(&f.server_db);
    let link = |token: &str, case: &str, card: &str| {
        rest(
            &server,
            token,
            "POST",
            &format!("/api/v1/cases/{case}/hermes-link"),
            Some(json!({ "card_id": card })),
        )
    };
    // Invisible to Solveig (private / org she is not in) and visible-but-Pierre-Emil's (org-less
    // shared, famille shared): all 403 and nothing recorded.
    for case in ["pe-private", "pe-client", "pe-orgless", "pe-famille"] {
        let (st, v) = link(&f.sv_token, case, "hk_evil");
        assert_eq!(st, 403, "{case}: {v}");
        assert_eq!(
            case_row(&f.server_db, case)["hermes_task_id"],
            Value::Null,
            "{case}"
        );
    }
    // An agent token (not a person) is refused too, even for a case it can see.
    let (st, _) = link(&f.hermes_token, "sv-own", "hk_agent");
    assert_eq!(st, 403);
    // Pierre-Emil may; the same card again is idempotent; a different card is a 409.
    assert_eq!(link(&f.pe_token, "pe-client", "hk_one").0, 200);
    assert_eq!(link(&f.pe_token, "pe-client", "hk_one").0, 200);
    assert_eq!(link(&f.pe_token, "pe-client", "hk_two").0, 409);
    // A case assigned to a human is not Hermes work.
    assert_eq!(link(&f.pe_token, "pe-human", "hk_h").0, 409);
    // State updates only for the linked card.
    let state = |card: &str| {
        rest(
            &server,
            &f.pe_token,
            "POST",
            "/api/v1/cases/pe-client/hermes-state",
            Some(json!({ "card_id": card, "state": "running" })),
        )
        .0
    };
    assert_eq!(state("hk_one"), 200);
    assert_eq!(state("hk_other"), 409);
    // Solveig cannot move Pierre-Emil's case along either.
    let (st, _) = rest(
        &server,
        &f.sv_token,
        "POST",
        "/api/v1/cases/pe-client/hermes-state",
        Some(json!({ "card_id": "hk_one", "state": "review" })),
    );
    assert_eq!(st, 403);
}

// ---------------------------------------------------------------------------
// Roundtrip: dispatch → card, blocked → gate, review → no gate, answer, done
// ---------------------------------------------------------------------------

#[test]
fn roundtrip_dispatch_blocked_review_reply_done() {
    let f = fixture();
    let server = start_server(&f.server_db);
    let kanban = kanban_path(&f, "pe");
    let case = "pe-client";
    let fallback = f.root.join("must-not-exist.db");

    // 1. dispatch: a card in the laptop's kanban.db, the case linked and queued on the server.
    let rep = sync(&server, &f.pe_token, &kanban);
    assert_eq!(rep["pushed_to_hermes"], 5);
    let card = card_id_for(&kanban, case);
    let row = case_row(&f.server_db, case);
    assert_eq!(row["hermes_task_id"], card);
    assert_eq!(row["agent_state"], "queued");
    assert_eq!(row["status"], "active");
    let body: String = Connection::open(&kanban)
        .unwrap()
        .query_row("SELECT body FROM tasks WHERE id = ?1", params![card], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(body.contains("Koherent Case ID: `pe-client`") && body.contains("Owner: @pierre-emil"));
    // A second pass creates nothing new.
    let again = sync(&server, &f.pe_token, &kanban);
    assert_eq!(again["pushed_to_hermes"], 0);
    assert_eq!(cards(&kanban).len(), 5);

    // 2. the card runs → the case runs.
    set_card(&kanban, &card, "running", None);
    sync(&server, &f.pe_token, &kanban);
    assert_eq!(case_row(&f.server_db, case)["agent_state"], "running");

    // 3. blocked with a structured ask → a human gate on the server (+ a quiet panel entry).
    comment(
        &kanban,
        &card,
        "builder",
        "Subject: Val av tänder\nNeed: A eller B?",
        1_800_000_000,
    );
    set_card(&kanban, &card, "blocked", None);
    let rep = sync(&server, &f.pe_token, &kanban);
    assert_eq!(rep["gates_synced"], 1);
    let row = case_row(&f.server_db, case);
    assert_eq!(row["status"], "blocked");
    assert_eq!(row["agent_state"], "blocked_on_human");
    assert_eq!(
        row["gate_prompt"],
        "Subject: Val av tänder\nNeed: A eller B?"
    );
    assert_eq!(
        row["assignee_id"], "pierre-emil",
        "the ball is with the human"
    );
    let notes = notifications(&f.server_db, "pierre-emil");
    let gate_note = notes
        .iter()
        .find(|n| n["replace_key"] == format!("hermes-gate:{card}"))
        .unwrap_or_else(|| panic!("no gate notification: {notes:?}"));
    assert_eq!(gate_note["urgency"], "low");
    assert_eq!(gate_note["sticky"], false);
    assert_eq!(
        gate_note["pre_acked"], true,
        "Hermes Desktop already pops the card event"
    );
    // Syncing again neither duplicates the gate nor the notification.
    let rep = sync(&server, &f.pe_token, &kanban);
    assert_eq!(rep["gates_synced"], 0);
    assert_eq!(
        notifications(&f.server_db, "pierre-emil").len(),
        notes.len()
    );

    // 4. the human answers through the CLI (as the laptop's person): server gate resolved, the
    //    answer lands as a comment and the card is ready again.
    let out = run_as(
        &server,
        &f.pe_token,
        &fallback,
        &[
            "hermes",
            "reply",
            &card,
            "--message",
            "Välj A",
            "--kanban-db",
            kanban.to_str().unwrap(),
        ],
    );
    ok_json(out, "hermes reply");
    let row = case_row(&f.server_db, case);
    assert_eq!(row["status"], "active");
    assert_eq!(row["agent_state"], "queued");
    assert_eq!(row["assignee_id"], "hermes");
    assert_eq!(row["gate_prompt"], Value::Null);
    assert_eq!(
        cards(&kanban).iter().find(|c| c.3 == card).unwrap().2,
        "ready"
    );
    let last: String = Connection::open(&kanban)
        .unwrap()
        .query_row(
            "SELECT body FROM task_comments WHERE task_id = ?1 ORDER BY id DESC LIMIT 1",
            params![card],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(last, "Välj A");
    let gate_note_after = notifications(&f.server_db, "pierre-emil")
        .into_iter()
        .find(|n| n["replace_key"] == format!("hermes-gate:{card}"))
        .unwrap();
    assert_eq!(
        gate_note_after["read"], true,
        "the gate alert is retired once answered"
    );

    // 5. review never opens a human gate: no gate, no new notification, case stays automated.
    let before = notifications(&f.server_db, "pierre-emil").len();
    set_card(&kanban, &card, "review", None);
    let rep = sync(&server, &f.pe_token, &kanban);
    assert_eq!(rep["gates_synced"], 0);
    let row = case_row(&f.server_db, case);
    assert_eq!(row["status"], "active");
    assert_eq!(row["agent_state"], "running");
    assert_eq!(row["gate_prompt"], Value::Null);
    assert!(
        row["status_detail"]
            .as_str()
            .unwrap()
            .starts_with("Granskas")
    );
    assert_eq!(notifications(&f.server_db, "pierre-emil").len(), before);

    // 6. blocked again, but this time the human answers in the Tasks panel (REST resolve-gate):
    //    the next sync brings the answer to the card.
    set_card(&kanban, &card, "blocked", None);
    comment(
        &kanban,
        &card,
        "builder",
        "Behöver ett beslut igen",
        1_800_000_100,
    );
    sync(&server, &f.pe_token, &kanban);
    assert_eq!(
        case_row(&f.server_db, case)["agent_state"],
        "blocked_on_human"
    );
    let (st, _) = rest(
        &server,
        &f.pe_token,
        "POST",
        &format!("/api/v1/cases/{case}/resolve-gate"),
        Some(json!({ "decision": "Gör B", "next_assignee": "hermes" })),
    );
    assert_eq!(st, 200);
    let rep = sync(&server, &f.pe_token, &kanban);
    assert_eq!(rep["unblocked_from_server"], 1);
    assert_eq!(
        cards(&kanban).iter().find(|c| c.3 == card).unwrap().2,
        "ready"
    );
    let last: String = Connection::open(&kanban)
        .unwrap()
        .query_row(
            "SELECT body FROM task_comments WHERE task_id = ?1 ORDER BY id DESC LIMIT 1",
            params![card],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        last.contains("Gör B"),
        "the answer reaches the card: {last}"
    );

    // 7. done with a result → the case is closed on the server with that outcome.
    set_card(&kanban, &card, "done", Some("Levererad: rapport.md"));
    let rep = sync(&server, &f.pe_token, &kanban);
    assert_eq!(rep["completed_synced"], 1);
    let row = case_row(&f.server_db, case);
    assert_eq!(row["status"], "closed");
    assert_eq!(row["agent_state"], "done");
    assert_eq!(row["status_detail"], "Levererad: rapport.md");
    let finished = notifications(&f.server_db, "pierre-emil")
        .into_iter()
        .any(|n| n["replace_key"] == format!("hermes-done:{card}") && n["urgency"] == "low");
    assert!(finished, "a quiet 'finished' entry for the panel");
    // Settled: a later pass does not touch it again.
    let rep = sync(&server, &f.pe_token, &kanban);
    assert_eq!(rep["completed_synced"], 0);
}

/// Dispatches `pe-client`, runs it and blocks it with an ask; returns the card id with the gate
/// open on the server.
fn blocked_card_with_open_gate(f: &Fixture, server: &Server, kanban: &Path) -> String {
    let case = "pe-client";
    sync(server, &f.pe_token, kanban);
    let card = card_id_for(kanban, case);
    set_card(kanban, &card, "running", None);
    sync(server, &f.pe_token, kanban);
    comment(
        kanban,
        &card,
        "builder",
        "Subject: Fråga\nNeed: beslut",
        1_800_000_000,
    );
    set_card(kanban, &card, "blocked", None);
    let rep = sync(server, &f.pe_token, kanban);
    assert_eq!(rep["gates_synced"], 1);
    assert_eq!(
        case_row(&f.server_db, case)["agent_state"],
        "blocked_on_human"
    );
    card
}

fn card_status(kanban: &Path, card: &str) -> String {
    cards(kanban).into_iter().find(|c| c.3 == card).unwrap().2
}

/// (a) The human cancels a case that has an open gate. The blocked card must not be re-queued:
/// Hermes would resume work on a case that is over.
#[test]
fn a_case_closed_by_the_human_does_not_wake_its_blocked_card() {
    let f = fixture();
    let server = start_server(&f.server_db);
    let kanban = kanban_path(&f, "pe");
    let case = "pe-client";
    let card = blocked_card_with_open_gate(&f, &server, &kanban);

    let (st, _) = rest(
        &server,
        &f.pe_token,
        "POST",
        &format!("/api/v1/cases/{case}/close"),
        Some(json!({ "outcome": "Avbrutet av människan" })),
    );
    assert_eq!(st, 200);

    let rep = sync(&server, &f.pe_token, &kanban);
    assert_eq!(
        rep["unblocked_from_server"], 0,
        "a closed case is not an answer"
    );
    assert_eq!(rep["closed_on_server"], 1);
    let st = card_status(&kanban, &card);
    assert!(
        st != "ready" && st != "running",
        "the card must not be runnable again, was {st}"
    );
    assert_eq!(st, "cancelled");
    let last: String = Connection::open(&kanban)
        .unwrap()
        .query_row(
            "SELECT body FROM task_comments WHERE task_id = ?1 ORDER BY id DESC LIMIT 1",
            params![card],
            |r| r.get(0),
        )
        .unwrap();
    assert!(last.contains("Avbrutet av människan") && last.contains("körs inte om"));
    // The server keeps what the human decided, and later passes change nothing.
    for _ in 0..2 {
        let rep = sync(&server, &f.pe_token, &kanban);
        assert_eq!(rep["unblocked_from_server"], 0);
        assert_eq!(rep["closed_on_server"], 0);
        assert_eq!(rep["gates_synced"], 0);
    }
    let row = case_row(&f.server_db, case);
    assert_eq!(row["status"], "closed");
    assert_eq!(row["status_detail"], "Avbrutet av människan");
    assert_eq!(card_status(&kanban, &card), "cancelled");
}

/// (b) The human answers the gate by taking the case over (`next_assignee` = themselves). The
/// card stays blocked, no new gate appears, and the agent never takes the case back.
#[test]
fn a_gate_answered_by_a_human_takeover_leaves_the_card_blocked() {
    let f = fixture();
    let server = start_server(&f.server_db);
    let kanban = kanban_path(&f, "pe");
    let case = "pe-client";
    let card = blocked_card_with_open_gate(&f, &server, &kanban);

    let (st, _) = rest(
        &server,
        &f.pe_token,
        "POST",
        &format!("/api/v1/cases/{case}/resolve-gate"),
        Some(json!({ "decision": "Jag tar den själv", "next_assignee": "pierre-emil" })),
    );
    assert_eq!(st, 200);
    let before = case_row(&f.server_db, case);
    assert_eq!(before["assignee_id"], "pierre-emil");

    for _ in 0..3 {
        let rep = sync(&server, &f.pe_token, &kanban);
        assert_eq!(
            rep["unblocked_from_server"], 0,
            "a takeover is not a hand-back"
        );
        assert_eq!(
            rep["gates_synced"], 0,
            "no new gate for the case the human holds"
        );
        assert_eq!(card_status(&kanban, &card), "blocked");
    }
    // Even if the card were nudged to running by hand, the human keeps the case: the server row
    // is exactly as the human left it.
    let after = case_row(&f.server_db, case);
    assert_eq!(after["assignee_id"], "pierre-emil");
    assert_eq!(after["agent_state"], before["agent_state"]);
    assert_eq!(after["status"], before["status"]);
    assert_eq!(after["gate_prompt"], Value::Null);
}

/// A card made directly in the laptop's kanban (no case) gets a *private* case owned by the
/// person, so that a blocked ask can reach the Tasks panel without leaking to the other person.
#[test]
fn a_card_without_a_case_becomes_a_private_case_of_its_person() {
    let f = fixture();
    let server = start_server(&f.server_db);
    let kanban = kanban_path(&f, "sv");
    sync(&server, &f.sv_token, &kanban); // creates + migrates the file
    {
        let sql = Connection::open(&kanban).unwrap();
        sql.execute(
            "INSERT INTO tasks (id, title, body, assignee, status, created_at, idempotency_key)
             VALUES ('t_manual', 'Handgjort kort', 'Fråga mig något', 'writer', 'blocked', 1796997183, NULL)",
            [],
        )
        .unwrap();
        sql.execute(
            "INSERT INTO task_comments (task_id, author, body, created_at) VALUES ('t_manual', 'writer', 'Vilken ton?', 1796997190)",
            [],
        )
        .unwrap();
    }
    let rep = sync(&server, &f.sv_token, &kanban);
    assert_eq!(rep["imported_from_hermes"], 1);
    assert_eq!(rep["gates_synced"], 1);
    let row = case_row(&f.server_db, "hermes-t_manual");
    assert_eq!(row["visibility"], "private");
    assert_eq!(row["agent_state"], "blocked_on_human");
    assert_eq!(row["gate_prompt"], "Vilken ton?");
    assert_eq!(row["hermes_task_id"], "t_manual");
    // …and Pierre-Emil cannot see it.
    let (st, _) = rest(
        &server,
        &f.pe_token,
        "GET",
        "/api/v1/cases/hermes-t_manual",
        None,
    );
    assert_eq!(st, 403);
    // The gate's panel entry is addressed to Solveig only.
    assert!(!notifications(&f.server_db, "solveig").is_empty());
    assert!(notifications(&f.server_db, "pierre-emil").is_empty());
}

#[test]
fn manual_dispatch_of_one_case() {
    let f = fixture();
    let server = start_server(&f.server_db);
    let kanban = kanban_path(&f, "pe");
    let fallback = f.root.join("must-not-exist.db");
    let args = |case: &'static str| {
        vec![
            "hermes",
            "dispatch",
            case,
            "--kanban-db",
            kanban.to_str().unwrap(),
            "--profile",
            "writer",
        ]
    };
    // A case assigned to the person themselves is handed to their Hermes by `dispatch`.
    let v = ok_json(
        run_as(&server, &f.pe_token, &fallback, &args("pe-human")),
        "dispatch",
    );
    assert_eq!(v["case_id"], "pe-human");
    let row = case_row(&f.server_db, "pe-human");
    assert_eq!(row["assignee_id"], "hermes");
    assert_eq!(row["hermes_task_id"], v["hermes_task_id"]);
    assert_eq!(keys(&kanban), ["koherent:pe-human"]);
    assert_eq!(cards(&kanban)[0].1, "writer");
    // Already carried by a card: refused. Someone else's case: refused, nothing written.
    let out = run_as(&server, &f.pe_token, &fallback, &args("pe-human"));
    assert_eq!(out.status.code(), Some(1));
    let sv_kanban = kanban_path(&f, "sv");
    let out = run_as(
        &server,
        &f.sv_token,
        &fallback,
        &[
            "hermes",
            "dispatch",
            "pe-orgless",
            "--kanban-db",
            sv_kanban.to_str().unwrap(),
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        case_row(&f.server_db, "pe-orgless")["hermes_task_id"],
        Value::Null
    );
    assert!(keys(&sv_kanban).is_empty());
}

// ---------------------------------------------------------------------------
// Guard rails
// ---------------------------------------------------------------------------

#[test]
fn the_bridge_refuses_a_unified_koherent_db_and_an_agent_token() {
    let f = fixture();
    let server = start_server(&f.server_db);
    let fallback = f.root.join("must-not-exist.db");

    // A unified file (it has the `cases` table) is not a kanban.db: nothing may be written to it.
    let unified = f.root.join("unified.db");
    drop(Database::open(&unified).unwrap());
    let before = std::fs::read(&unified).unwrap();
    let out = run_as(
        &server,
        &f.pe_token,
        &fallback,
        &["hermes", "sync", "--kanban-db", unified.to_str().unwrap()],
    );
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("split"), "tells the way out: {err}");
    assert_eq!(
        std::fs::read(&unified).unwrap(),
        before,
        "the unified file stays untouched"
    );

    // The bridge runs as a person; an agent's token is turned away before anything is written.
    let kanban = kanban_path(&f, "agent");
    let out = run_as(
        &server,
        &f.hermes_token,
        &fallback,
        &["hermes", "sync", "--kanban-db", kanban.to_str().unwrap()],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("människas token"));
    assert!(!kanban.exists());

    // No server: exit 3, never a silent local fallback.
    let dead = Server {
        child: Command::new("sleep").arg("0").spawn().unwrap(),
        port: free_port(),
    };
    let out = run_as(
        &dead,
        &f.pe_token,
        &fallback,
        &["hermes", "sync", "--kanban-db", kanban.to_str().unwrap()],
    );
    assert_eq!(out.status.code(), Some(3));
    assert!(!fallback.exists());
}

#[test]
fn a_server_database_has_no_hermes_tables_but_still_scans_documents() {
    let f = fixture();
    let sql = Connection::open(&f.server_db).unwrap();
    for t in HERMES_TABLES {
        let n: i64 = sql
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name = ?1",
                params![t],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 0, "server database must not contain {t}");
    }
    // Code that used to write a card next to the checklist item must work without the table.
    let db = Database::open_server(&f.server_db).unwrap();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    let file = f.root.join("doc.md");
    std::fs::write(&file, "x").unwrap();
    let doc = db
        .register_document(
            &pe,
            koherent::ooda::NewDocument {
                id: Some("doc1".into()),
                project_id: None,
                case_id: None,
                title: "Doc".into(),
                file_path: file.display().to_string(),
                doc_kind: "deliverable".into(),
                required: true,
                max_age_days: None,
                default_assignee_id: "hermes".into(),
                workflow_ref: None,
            },
        )
        .unwrap();
    std::fs::remove_file(&file).unwrap();
    let (report, _) = db.scan_documents(&pe).unwrap();
    assert!(report.missing_count >= 1, "{report:?}");
    std::fs::write(&file, "x").unwrap();
    db.verify_document(&pe, &doc.id).unwrap();
    assert!(!db.has_hermes_tables());
}

/// The gate shows the worker's structured ask (`kanban_block` reason), not its latest comment,
/// which is usually a long run report that buries the question (Calibre card, 2026-12-16: the
/// panel showed "Run 680 (archivist): Woke up on…" and the human pressed Approve three times).
#[test]
fn gate_prompt_is_the_block_reason_not_the_run_report() {
    let f = fixture();
    let server = start_server(&f.server_db);
    let kanban = kanban_path(&f, "pe");
    let case = "pe-client";
    sync(&server, &f.pe_token, &kanban);
    let card = card_id_for(&kanban, case);
    set_card(&kanban, &card, "running", None);
    sync(&server, &f.pe_token, &kanban);

    let ask = "Subject: Titeldubbletter\nNeed: Välj A eller B.\nWhy: Merge beror på regeln.\nHow to reply: Svara \"A\" eller \"B\".";
    {
        let sql = Connection::open(&kanban).unwrap();
        // An older block whose reason must not win over the newest one.
        sql.execute(
            "INSERT INTO task_events (task_id, run_id, kind, payload, created_at) VALUES (?1, 1, 'blocked', ?2, 1799999000)",
            params![card, json!({ "reason": "Subject: gammal fråga" }).to_string()],
        )
        .unwrap();
        sql.execute(
            "INSERT INTO task_events (task_id, run_id, kind, payload, created_at) VALUES (?1, 2, 'blocked', ?2, 1800000000)",
            params![card, json!({ "reason": ask, "kind": "needs_input" }).to_string()],
        )
        .unwrap();
    }
    comment(
        &kanban,
        &card,
        "archivist",
        "Run 680 (archivist): Woke up on the Approved reply. Nothing has been changed.",
        1_800_000_001,
    );
    set_card(&kanban, &card, "blocked", None);
    let rep = sync(&server, &f.pe_token, &kanban);
    assert_eq!(rep["gates_synced"], 1);
    let row = case_row(&f.server_db, case);
    assert_eq!(row["agent_state"], "blocked_on_human");
    assert_eq!(row["gate_prompt"], ask);
}

/// Cross-laptop gate approval/reply: Solveig has no local kanban card for a shared `famille`
/// case owned by Pierre-Emil, yet clicking Approve or answering in her Tasks panel resolves the
/// gate on the server and Pierre-Emil's next `hermes sync` wakes his local card with her answer.
#[test]
fn second_laptop_can_reply_and_resolve_shared_gate_without_local_card() {
    let f = fixture();
    let server = start_server(&f.server_db);
    let pe_kanban = kanban_path(&f, "pe");
    let sv_kanban = kanban_path(&f, "sv");
    let case = "pe-famille";

    // Pierre-Emil's laptop dispatches `pe-famille` and its worker opens a human gate.
    sync(&server, &f.pe_token, &pe_kanban);
    let card = card_id_for(&pe_kanban, case);
    set_card(&pe_kanban, &card, "running", None);
    sync(&server, &f.pe_token, &pe_kanban);
    comment(
        &pe_kanban,
        &card,
        "archivist",
        "Subject: Bekräfta\nNeed: Godkänn eller välj B",
        1_800_000_050,
    );
    set_card(&pe_kanban, &card, "blocked", None);
    let rep = sync(&server, &f.pe_token, &pe_kanban);
    assert_eq!(rep["gates_synced"], 1);
    assert_eq!(
        case_row(&f.server_db, case)["agent_state"],
        "blocked_on_human"
    );

    // Solveig's laptop has NO local kanban card for `pe-famille`, yet she clicks Approve/Reply.
    let sv_fallback = sv_kanban.with_file_name("must-not-exist-sv.db");
    let out = run_as(
        &server,
        &f.sv_token,
        &sv_fallback,
        &[
            "hermes",
            "reply",
            case,
            "--message",
            "Approved from Solveig Tasks panel",
            "--kanban-db",
            sv_kanban.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "Solveig reply failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Server gate is now resolved and handed back to the agent.
    let row = case_row(&f.server_db, case);
    assert_eq!(row["agent_state"], "queued");
    assert!(
        row["status_detail"]
            .as_str()
            .unwrap_or("")
            .contains("Approved from Solveig Tasks panel")
    );

    // Pierre-Emil's next sync picks up Solveig's decision and wakes his local Hermes card.
    let rep = sync(&server, &f.pe_token, &pe_kanban);
    assert_eq!(rep["unblocked_from_server"], 1);
    assert_eq!(card_status(&pe_kanban, &card), "ready");
}

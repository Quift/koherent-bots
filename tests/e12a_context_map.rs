//! E12a — `koherent map <kort>`: the card-link cascade, the tenant fence (fail closed), the map's
//! form and budget, CLI/REST/MCP channels, the skill and the proof run
//! (contracts/e12-kontextkarta.md §3–§5, §7, Klart när E12a-03 … E12a-37).
//!
//! Acceptance tests written by `tester` BEFORE the implementation (locked path set: the builder
//! may not edit this file). Every test builds its own synthetic `koherent.db` + `kanban.db` in a
//! temp dir and points `HOME`, `XDG_DATA_HOME`, `KOHERENT_DB`, `KOHERENT_VAULT_DIR` and every
//! kanban env var there: nothing here touches `~/.hermes` or a live database.
//!
//! Most tests drive the real compiled binary (local mode = `KOHERENT_DB`, no `KOHERENT_URL`);
//! the REST tests go through the real axum router (`tower::oneshot`); client-mode tests spawn a
//! `koherent serve` on a loopback port.
//!
//! Fixture vocabulary: every title, id and body marker is a unique string so that "this must not
//! appear anywhere in the output" can be checked with a plain substring blocklist.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use koherent::client::RemoteConfig;
use koherent::db::Database;
use koherent::server::{AppState, build_router};
use rusqlite::{Connection, params};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tower::ServiceExt;

const BIN: &str = env!("CARGO_BIN_EXE_koherent");
const TS: &str = "2026-12-01T10:00:00+00:00";

// --- The synthetic koherent chain (org `koherent`) -------------------------------------------
const P_ID: &str = "koherent-plattform";
const P_TITLE: &str = "Pelartitel Plattform Aurora";
const P_BODY: &str = "PELARBRODTEXT-HEMLIG-111";
const G_ID: &str = "mal-kontextkarta-2027";
const G_TITLE: &str = "Maltitel Kontextkarta Boreal";
const G_BODY: &str = "MALBRODTEXT-HEMLIG-222";
const K_ID: &str = "kontrakt-e12-karta";
const K_TITLE: &str = "Kontraktstitel Karta Cirrus";
const K_BODY: &str = "KONTRAKTBRODTEXT-HEMLIG-333";
const PR_ID: &str = "projekt-koherent-bots";
const PR_TITLE: &str = "Projekttitel Bots Delta";
const C_ID: &str = "2026-12-16-e12-test-arende";
const C_TITLE: &str = "Arendetitel Karta Eskil";
const DEP_ID: &str = "dep-arende-1";
const DEP_TITLE: &str = "Beroende Arende Fenix";
const DEP_PROJECT: &str = "projekt-annat";

// --- Cards -----------------------------------------------------------------------------------
const T_MAIN: &str = "t_e12main";
const T_PARENT: &str = "t_e12parent";
const T_CHILD: &str = "t_e12child";

/// Every title and id of the chain above the case (+ the case title). The case id itself is a
/// fact printed on the card (`Case:`), so it is not a secret and not on the list.
const CHAIN_BLOCKLIST: [&str; 9] = [
    P_TITLE, P_ID, G_TITLE, G_ID, K_TITLE, K_ID, PR_TITLE, PR_ID, C_TITLE,
];

// ---------------------------------------------------------------------------------------------
// Fixture
// ---------------------------------------------------------------------------------------------

struct Fx {
    _tmp: TempDir,
    root: PathBuf,
    db: PathBuf,
    kanban: PathBuf,
    home: PathBuf,
    vault: PathBuf,
    pe_token: String,
    so_token: String,
}

const KANBAN_DDL: &str = "
    CREATE TABLE tasks (
        id TEXT PRIMARY KEY, title TEXT NOT NULL, body TEXT, assignee TEXT, status TEXT NOT NULL,
        priority INTEGER DEFAULT 0, created_by TEXT, created_at INTEGER NOT NULL,
        started_at INTEGER, completed_at INTEGER,
        workspace_kind TEXT NOT NULL DEFAULT 'scratch', workspace_path TEXT, branch_name TEXT,
        project_id TEXT, tenant TEXT, result TEXT, idempotency_key TEXT, case_id TEXT
    );
    CREATE TABLE task_links (
        parent_id TEXT NOT NULL, child_id TEXT NOT NULL, PRIMARY KEY (parent_id, child_id)
    );
";

fn main_card_body() -> String {
    format!(
        "Tenant: koherent\nGate: required\nReviews: critic\nCase: {C_ID}\nRepo: ~/src/koherent\n\n\
         ## Uppdrag\nBygg kartan.\n\n## Läs först\n- `contracts/e12-kontextkarta.md`\n- `src/server.rs`\n"
    )
}

fn case_body() -> String {
    "Bakgrund till ärendet.\n\n\
     Specifikation: `contracts/e12-kontextkarta.md`\n\n\
     ## Klart när\n- Kartan visas för kortet\n- Staketet håller\n- Skannern föreslår\n\n\
     Beror på: dep-arende-1\n"
        .to_string()
}

impl Fx {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().to_path_buf();
        let db = root.join("server/koherent.db");
        let kanban = root.join("laptop/kanban.db");
        let home = root.join("home");
        let vault = root.join("vault");
        std::fs::create_dir_all(home.join(".local/share")).unwrap();
        std::fs::create_dir_all(&vault).unwrap();
        std::fs::create_dir_all(kanban.parent().unwrap()).unwrap();
        let (pe_token, so_token) = {
            let d = Database::open(&db).unwrap();
            let pe = d.create_api_token("pierre-emil", "test").unwrap().1;
            let so = d.create_api_token("solveig", "test").unwrap().1;
            (pe, so)
        };
        let k = Connection::open(&kanban).unwrap();
        k.execute_batch(KANBAN_DDL).unwrap();
        drop(k);
        let fx = Fx {
            _tmp: tmp,
            root,
            db,
            kanban,
            home,
            vault,
            pe_token,
            so_token,
        };
        fx.seed_base();
        fx
    }

    fn sql(&self) -> Connection {
        let c = Connection::open(&self.db).unwrap();
        c.execute_batch("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")
            .unwrap();
        c
    }

    fn exec(&self, sql: &str) {
        self.sql().execute_batch(sql).unwrap();
    }

    fn org(&self, id: &str, kind: &str, members: &str, parent: Option<&str>) {
        self.sql()
            .execute(
                "INSERT INTO orgs (id, bucket, kind, status, members_json, parent_org_id, updated_at)
                 VALUES (?1, 'professional', ?2, 'active', ?3, ?4, ?5)",
                params![id, kind, members, parent, TS],
            )
            .unwrap();
    }

    #[allow(clippy::too_many_arguments)]
    fn case(
        &self,
        id: &str,
        title: &str,
        project: Option<&str>,
        pillar: Option<&str>,
        org: Option<&str>,
        status: &str,
        body: &str,
        created: &str,
        hermes: Option<&str>,
    ) {
        self.sql()
            .execute(
                "INSERT INTO cases (id, project_id, pillar_id, title, status, priority, owner_id,
                                    assignee_id, visibility, agent_state, body_md, hermes_task_id,
                                    org_id, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'medium', 'pierre-emil', 'pierre-emil', 'shared',
                         'idle', ?6, ?7, ?8, ?9, ?9)",
                params![
                    id, project, pillar, title, status, body, hermes, org, created
                ],
            )
            .unwrap();
    }

    fn project(
        &self,
        id: &str,
        title: &str,
        contract: Option<&str>,
        goal: Option<&str>,
        org: Option<&str>,
    ) {
        self.sql()
            .execute(
                "INSERT INTO projects (id, contract_id, goal_id, title, status, priority, owner_id,
                                       products_dir, repo_dir, org_id, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 'active', 'high', 'pierre-emil', 'products/koherent',
                         '~/src/koherent', ?5, ?6, ?6)",
                params![id, contract, goal, title, org, TS],
            )
            .unwrap();
    }

    fn doc(&self, id: &str, path: &str, state: &str, project: Option<&str>, org: Option<&str>) {
        self.sql()
            .execute(
                "INSERT INTO documents (id, project_id, title, file_path, doc_kind, freshness_state, org_id)
                 VALUES (?1, ?2, ?1, ?3, 'spec', ?4, ?5)",
                params![id, project, path, state, org],
            )
            .unwrap();
    }

    fn head(&self, kind: &str, id: &str, version: i64, hash: &str) {
        self.sql()
            .execute(
                "INSERT OR REPLACE INTO text_heads (kind, entity_id, version, front_md, content_hash,
                                                     actor_id, source, updated_at)
                 VALUES (?1, ?2, ?3, '', ?4, 'system', 'db', ?5)",
                params![kind, id, version, hash, TS],
            )
            .unwrap();
    }

    #[allow(clippy::too_many_arguments)]
    fn card(
        &self,
        id: &str,
        assignee: &str,
        status: &str,
        tenant: Option<&str>,
        body: &str,
        idem: Option<&str>,
        case_id: Option<&str>,
        created: i64,
    ) {
        Connection::open(&self.kanban)
            .unwrap()
            .execute(
                "INSERT INTO tasks (id, title, body, assignee, status, created_at, workspace_kind,
                                    workspace_path, branch_name, tenant, idempotency_key, case_id)
                 VALUES (?1, ?1, ?2, ?3, ?4, ?5, 'worktree', '/tmp/wt/' || ?1, 'wt/e12a-test',
                         ?6, ?7, ?8)",
                params![id, body, assignee, status, created, tenant, idem, case_id],
            )
            .unwrap();
    }

    fn link(&self, parent: &str, child: &str) {
        Connection::open(&self.kanban)
            .unwrap()
            .execute(
                "INSERT INTO task_links (parent_id, child_id) VALUES (?1, ?2)",
                params![parent, child],
            )
            .unwrap();
    }

    fn seed_base(&self) {
        self.org("acme-hemlig", "client", "[\"pierre-emil\"]", None);
        self.org(
            "acme-sub",
            "client",
            "[\"pierre-emil\"]",
            Some("acme-hemlig"),
        );
        let c = self.sql();
        c.execute(
            "INSERT INTO pillars (id, title, domain, owner_id, visibility, body_md, org_id, updated_at)
             VALUES (?1, ?2, 'arbete', 'pierre-emil', 'shared', ?3, 'koherent', ?4)",
            params![P_ID, P_TITLE, P_BODY, TS],
        )
        .unwrap();
        c.execute(
            "INSERT INTO goals (id, pillar_id, title, status, owner_id, target_date, body_md, org_id,
                                created_at, updated_at)
             VALUES (?1, ?2, ?3, 'active', 'pierre-emil', '2027-03-31', ?4, 'koherent', ?5, ?5)",
            params![G_ID, P_ID, G_TITLE, G_BODY, TS],
        )
        .unwrap();
        c.execute(
            "INSERT INTO contracts (id, goal_id, contract_type, title, status, owner_id, deadline,
                                    body_md, org_id, created_at, updated_at)
             VALUES (?1, ?2, 'self', ?3, 'active', 'pierre-emil', '2027-01-15', ?4, 'koherent', ?5, ?5)",
            params![K_ID, G_ID, K_TITLE, K_BODY, TS],
        )
        .unwrap();
        drop(c);
        self.project(PR_ID, PR_TITLE, Some(K_ID), Some(G_ID), Some("koherent"));
        self.project(
            DEP_PROJECT,
            "Annat Projekt Gamma",
            Some(K_ID),
            Some(G_ID),
            Some("koherent"),
        );
        self.case(
            C_ID,
            C_TITLE,
            Some(PR_ID),
            None,
            Some("koherent"),
            "active",
            &case_body(),
            "2026-12-16T09:00:00+00:00",
            None,
        );
        self.exec(&format!(
            "UPDATE cases SET agent_state = 'running', priority = 'high' WHERE id = '{C_ID}';"
        ));
        self.case(
            DEP_ID,
            DEP_TITLE,
            Some(DEP_PROJECT),
            None,
            Some("koherent"),
            "active",
            "",
            "2026-12-10T09:00:00+00:00",
            None,
        );
        self.head("pillar", P_ID, 2, "1111aaaa2222bbbb3333cccc");
        self.head("goal", G_ID, 1, "4444dddd5555eeee6666ffff");
        // no head for the contract: rendered `v–`
        self.head("project", PR_ID, 5, "7777abab8888cdcd9999efef");
        self.head("case", C_ID, 3, "0000fefe1111dcdc2222baba");

        self.card(
            T_PARENT,
            "projektledare",
            "done",
            Some("koherent"),
            "Kontraktskortet.",
            None,
            None,
            1_000,
        );
        self.card(
            T_MAIN,
            "builder",
            "running",
            Some("koherent"),
            &main_card_body(),
            None,
            None,
            2_000,
        );
        self.card(
            T_CHILD,
            "critic",
            "todo",
            Some("koherent"),
            "Granska.",
            None,
            None,
            3_000,
        );
        self.link(T_PARENT, T_MAIN);
        self.link(T_MAIN, T_CHILD);
    }

    /// A command with every path-bearing env var pointed into the temp dir.
    fn cmd(&self) -> Command {
        let mut c = Command::new(BIN);
        for v in [
            "KOHERENT_URL",
            "KOHERENT_TOKEN",
            "KOHERENT_TOKEN_FILE",
            "KOHERENT_ACTOR",
            "HERMES_KANBAN_DB",
            "KOHERENT_HERMES_KANBAN_DB",
            "KOHERENT_VAULT_DIR",
            "XDG_DATA_HOME",
        ] {
            c.env_remove(v);
        }
        c.env("HOME", &self.home)
            .env("XDG_DATA_HOME", self.home.join(".local/share"))
            .env("KOHERENT_DB", &self.db)
            .env("KOHERENT_VAULT_DIR", &self.vault)
            .stdin(Stdio::null());
        c
    }

    /// Local mode: `koherent --actor <actor> [--json] map <card> [extra] --kanban-db <fixture>`.
    fn map(&self, actor: &str, json: bool, card: &str, extra: &[&str]) -> Run {
        let mut c = self.cmd();
        c.args(["--actor", actor]);
        if json {
            c.arg("--json");
        }
        c.args(["map", card])
            .args(extra)
            .arg("--kanban-db")
            .arg(&self.kanban);
        Run::from(c.output().unwrap())
    }

    /// Markdown map, asserting exit 0.
    fn md(&self, actor: &str, card: &str, extra: &[&str]) -> String {
        let r = self.map(actor, false, card, extra);
        r.ok(&format!("koherent map {card} {extra:?} (actor {actor})"));
        r.out
    }

    /// JSON map, asserting exit 0 and valid JSON.
    fn json(&self, actor: &str, card: &str, extra: &[&str]) -> Value {
        let r = self.map(actor, true, card, extra);
        r.ok(&format!(
            "koherent --json map {card} {extra:?} (actor {actor})"
        ));
        serde_json::from_str(&r.out).unwrap_or_else(|e| {
            panic!("`koherent --json map {card}` is not JSON ({e}):\n{}", r.out)
        })
    }
}

struct Run {
    code: Option<i32>,
    out: String,
    err: String,
}

impl Run {
    fn from(o: std::process::Output) -> Self {
        Run {
            code: o.status.code(),
            out: String::from_utf8_lossy(&o.stdout).into_owned(),
            err: String::from_utf8_lossy(&o.stderr).into_owned(),
        }
    }
    fn ok(&self, ctx: &str) {
        assert_eq!(
            self.code,
            Some(0),
            "{ctx}: expected exit 0, got {:?}\nstdout:\n{}\nstderr:\n{}",
            self.code,
            self.out,
            self.err
        );
    }
    fn all(&self) -> String {
        format!("{}\n{}", self.out, self.err)
    }
}

// ---------------------------------------------------------------------------------------------
// Helpers on the output
// ---------------------------------------------------------------------------------------------

fn assert_absent(text: &str, blocklist: &[&str], ctx: &str) {
    for b in blocklist {
        assert!(!text.contains(b), "{ctx}: output leaks `{b}`:\n{text}");
    }
}

/// The first map row whose label (after leading blanks) is exactly `label`.
fn row<'a>(md: &'a str, label: &str) -> Option<&'a str> {
    md.lines().find(|l| {
        let t = l.trim_start();
        t.strip_prefix(label)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    })
}

fn row_or_panic<'a>(md: &'a str, label: &str) -> &'a str {
    row(md, label).unwrap_or_else(|| panic!("map has no `{label}` row:\n{md}"))
}

fn closed_row(md: &str, level: &str) -> bool {
    let want = format!("⚠ {level} ej tillgänglig för tenanten");
    md.lines().any(|l| l.to_lowercase().contains(&want))
}

fn chain_entry<'a>(v: &'a Value, level: &str) -> &'a Value {
    v["chain"]
        .as_array()
        .unwrap_or_else(|| panic!("JSON has no `chain` array: {v}"))
        .iter()
        .find(|e| e["level"] == level)
        .unwrap_or_else(|| panic!("chain has no `{level}` entry: {}", v["chain"]))
}

fn str_absent_or_null(v: &Value, key: &str) -> bool {
    v.get(key).is_none_or(|x| x.is_null())
}

/// Replaces today's date (local and UTC) so two runs on different seconds compare equal.
fn norm_date(s: &str) -> String {
    let local = chrono::Local::now().format("%Y-%m-%d").to_string();
    let utc = chrono::Utc::now().format("%Y-%m-%d").to_string();
    s.replace(&local, "<IDAG>").replace(&utc, "<IDAG>")
}

fn neighbour_pairs(v: &Value) -> Vec<(String, String)> {
    v["neighbours"]
        .as_array()
        .unwrap_or_else(|| panic!("JSON has no `neighbours` array: {v}"))
        .iter()
        .map(|n| {
            (
                n["relation"].as_str().unwrap_or("").to_string(),
                n["id"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect()
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

fn hash_and_mtime(p: &Path) -> (String, std::time::SystemTime) {
    let bytes = std::fs::read(p).unwrap();
    (
        blake3::hash(&bytes).to_hex().to_string(),
        std::fs::metadata(p).unwrap().modified().unwrap(),
    )
}

// ---------------------------------------------------------------------------------------------
// REST (in process) and server process (client mode)
// ---------------------------------------------------------------------------------------------

async fn rest_get(db: &Path, uri: &str, token: Option<&str>) -> (StatusCode, Value, String) {
    let app = build_router(Arc::new(AppState::with_oidc(db.to_path_buf(), None, None)));
    let mut b = Request::builder().uri(uri);
    if let Some(t) = token {
        b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    let resp = app.oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let v = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, v, text)
}

struct Server {
    child: Child,
    port: u16,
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

fn start_server(fx: &Fx) -> Server {
    let overall = Instant::now() + Duration::from_secs(20);
    loop {
        let port = free_port();
        let child = fx
            .cmd()
            .args(["--db", fx.db.to_str().unwrap(), "serve", "--bind"])
            .arg(format!("127.0.0.1:{port}"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn koherent serve");
        let mut server = Server { child, port };
        let cfg = RemoteConfig::new(&format!("http://127.0.0.1:{port}"), &fx.pe_token).unwrap();
        let deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < deadline {
            if matches!(server.child.try_wait(), Ok(Some(_))) {
                break;
            }
            if cfg.get("/api/v1/health").is_ok() {
                return server;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        drop(server);
        assert!(
            Instant::now() < overall,
            "koherent serve never became healthy"
        );
    }
}

/// Client mode: `KOHERENT_URL` + token; `KOHERENT_DB` points at a file that must never appear.
fn map_remote(fx: &Fx, url: &str, token: &str, json: bool, card: &str) -> Run {
    let fallback = fx.root.join("fallback/koherent.db");
    let mut c = fx.cmd();
    c.env("KOHERENT_URL", url)
        .env("KOHERENT_TOKEN", token)
        .env("KOHERENT_DB", &fallback);
    if json {
        c.arg("--json");
    }
    c.args(["map", card, "--kanban-db"]).arg(&fx.kanban);
    let r = Run::from(c.output().unwrap());
    assert!(
        !fallback.exists(),
        "client-mode `koherent map` silently created a local database"
    );
    r
}

// =============================================================================================
// Kortlänkskaskaden (§3.1) — E12a-03 … E12a-07
// =============================================================================================

/// E12a-03: each cascade step on its own links the card, and `link.via` names the step.
#[test]
fn e12a_03_each_cascade_step_links_and_reports_via() {
    let fx = Fx::new();
    fx.card(
        "t_s1",
        "builder",
        "ready",
        Some("koherent"),
        "Ingen rad här.",
        None,
        Some(C_ID),
        10,
    );
    fx.card(
        "t_s2",
        "builder",
        "ready",
        Some("koherent"),
        &format!("Inledning\n   case: {C_ID}\nmer text"),
        None,
        None,
        11,
    );
    fx.card(
        "t_s3",
        "builder",
        "ready",
        Some("koherent"),
        "Ingen rad här.",
        Some(&format!("koherent:{C_ID}")),
        None,
        12,
    );
    fx.card(
        "t_s4p",
        "projektledare",
        "done",
        Some("koherent"),
        &format!("Case: {C_ID}\n"),
        None,
        None,
        13,
    );
    fx.card(
        "t_s4",
        "builder",
        "ready",
        Some("koherent"),
        "Ingen rad här.",
        None,
        None,
        14,
    );
    fx.link("t_s4p", "t_s4");

    for (card, via) in [
        ("t_s1", "case_id"),
        ("t_s2", "case_line"),
        ("t_s3", "idempotency_key"),
        ("t_s4", "parent_card"),
    ] {
        let v = fx.json("pierre-emil", card, &[]);
        assert_eq!(v["ok"], true, "{card}: {v}");
        assert_eq!(v["link"]["via"], via, "{card}: link = {}", v["link"]);
        assert_eq!(v["link"]["case_id"], C_ID, "{card}: link = {}", v["link"]);
        assert_eq!(chain_entry(&v, "case")["title"], C_TITLE, "{card}");
        let md = fx.md("pierre-emil", card, &[]);
        assert!(
            md.contains(C_TITLE),
            "{card}: map lacks the case title:\n{md}"
        );
    }
}

/// E12a-04: step 1 beats step 2; an idempotency key without the `koherent:` prefix never hits,
/// even when a case with exactly that id exists.
#[test]
fn e12a_04_order_and_unprefixed_idempotency_key() {
    let fx = Fx::new();
    fx.card(
        "t_order",
        "builder",
        "ready",
        Some("koherent"),
        &format!("Case: {DEP_ID}\n"),
        None,
        Some(C_ID),
        10,
    );
    let v = fx.json("pierre-emil", "t_order", &[]);
    assert_eq!(v["link"]["via"], "case_id", "{}", v["link"]);
    assert_eq!(v["link"]["case_id"], C_ID, "{}", v["link"]);

    let key = "e11-vault-to-db-2026-12-11";
    fx.case(
        key,
        "Ofixerad Nyckeltitel",
        Some(PR_ID),
        None,
        Some("koherent"),
        "active",
        "",
        TS,
        None,
    );
    fx.card(
        "t_noprefix",
        "builder",
        "ready",
        Some("koherent"),
        "Repo: ~/src/koherent\n",
        Some(key),
        None,
        11,
    );
    let v = fx.json("pierre-emil", "t_noprefix", &[]);
    assert_eq!(v["link"]["via"], "none", "{}", v["link"]);
    let md = fx.md("pierre-emil", "t_noprefix", &[]);
    assert!(md.contains("Kortet saknar ärende"), "{md}");
    assert!(
        !md.contains("Ofixerad Nyckeltitel"),
        "unprefixed key matched:\n{md}"
    );
}

/// E12a-05: a `Case:` line naming a case that does not exist falls through to the next step.
#[test]
fn e12a_05_case_line_to_missing_case_falls_through() {
    let fx = Fx::new();
    fx.card(
        "t_missing",
        "builder",
        "ready",
        Some("koherent"),
        "Case: finns-inte-alls\nRepo: ~/src/koherent\n",
        Some(&format!("koherent:{C_ID}")),
        None,
        10,
    );
    let r = fx.map("pierre-emil", true, "t_missing", &[]);
    r.ok("map t_missing");
    let v: Value = serde_json::from_str(&r.out).unwrap();
    assert_eq!(v["link"]["via"], "idempotency_key", "{}", v["link"]);
    assert_eq!(v["link"]["case_id"], C_ID, "{}", v["link"]);
}

/// E12a-06: a `Case:` line pointing at a shadow case (`hermes-t_*`) never hits.
#[test]
fn e12a_06_shadow_case_is_never_used() {
    let fx = Fx::new();
    fx.case(
        "skugg-arende",
        "Skuggtitel Hemlig",
        Some(PR_ID),
        None,
        Some("koherent"),
        "active",
        "## Klart när\n- SKUGGKLART\n",
        TS,
        Some("hermes-t_abc123"),
    );
    fx.card(
        "t_shadow",
        "builder",
        "ready",
        Some("koherent"),
        "Case: skugg-arende\nRepo: ~/src/koherent\n",
        None,
        None,
        10,
    );
    fx.card(
        "t_shadow2",
        "builder",
        "ready",
        Some("koherent"),
        "Case: skugg-arende\n",
        Some(&format!("koherent:{C_ID}")),
        None,
        11,
    );

    let v = fx.json("pierre-emil", "t_shadow", &[]);
    assert_eq!(v["link"]["via"], "none", "{}", v["link"]);
    let md = fx.md("pierre-emil", "t_shadow", &[]);
    assert!(md.contains("Kortet saknar ärende"), "{md}");
    assert_absent(&md, &["Skuggtitel Hemlig", "SKUGGKLART"], "t_shadow");

    let v = fx.json("pierre-emil", "t_shadow2", &[]);
    assert_eq!(v["link"]["via"], "idempotency_key", "{}", v["link"]);
    assert_eq!(v["link"]["case_id"], C_ID);
    assert_absent(
        &v.to_string(),
        &["Skuggtitel Hemlig", "SKUGGKLART"],
        "t_shadow2 json",
    );
}

/// E12a-07: no case → exit 0, "Kortet saknar ärende", tenant, Repo:, the `Case:` suggestion and no
/// chain below the org row. A `Projekt:` line shows the chain through the project + `Ärende ⚠ saknas`.
#[test]
fn e12a_07_card_without_case_and_project_line() {
    let fx = Fx::new();
    fx.card(
        "t_none",
        "writer",
        "ready",
        Some("koherent"),
        "Repo: ~/src/koherent-ingen\nGör något.\n",
        None,
        None,
        10,
    );
    let r = fx.map("pierre-emil", false, "t_none", &[]);
    assert_eq!(
        r.code,
        Some(0),
        "card without case must exit 0: {}",
        r.all()
    );
    let md = &r.out;
    assert!(
        md.lines().any(|l| l.trim() == "Kortet saknar ärende"),
        "missing the exact line `Kortet saknar ärende`:\n{md}"
    );
    assert!(md.contains("tenant koherent"), "{md}");
    assert!(
        md.contains("~/src/koherent-ingen"),
        "Repo: line missing:\n{md}"
    );
    assert!(
        md.contains("förslag: lägg \"Case: <ärende-id>\" överst i kortets body"),
        "suggestion line missing:\n{md}"
    );
    assert_absent(md, &CHAIN_BLOCKLIST, "t_none");
    for label in ["Pelare", "Mål", "Kontrakt", "Projekt", "Ärende"] {
        if let Some(l) = row(md, label) {
            assert!(
                !l.contains('['),
                "{label} row carries an id on a card without case: {l}"
            );
        }
    }

    fx.card(
        "t_proj",
        "builder",
        "ready",
        Some("koherent"),
        &format!("Projekt: {PR_ID}\n"),
        None,
        None,
        11,
    );
    let v = fx.json("pierre-emil", "t_proj", &[]);
    assert_eq!(v["link"]["via"], "project_line", "{}", v["link"]);
    let md = fx.md("pierre-emil", "t_proj", &[]);
    for t in [P_TITLE, G_TITLE, K_TITLE, PR_TITLE] {
        assert!(md.contains(t), "project-line map lacks `{t}`:\n{md}");
    }
    let arende = row_or_panic(&md, "Ärende");
    assert!(
        arende.contains("⚠ saknas"),
        "Ärende row should be `⚠ saknas`: {arende}"
    );
    assert!(
        !md.contains(C_TITLE),
        "no case was linked, yet a case title shows:\n{md}"
    );
}

// =============================================================================================
// Fail closed och person-/tenantfilter (§5) — E12a-08 … E12a-14
// =============================================================================================

/// E12a-08: `org_id IS NULL` at pillar/goal/contract/project/case is a closed hop. Viewer is an
/// agent (`builder`), which the person filter lets through every org: only the tenant layer stops it.
#[test]
fn e12a_08_null_org_is_a_closed_hop_at_every_level() {
    for (table, id, level) in [
        ("pillars", P_ID, "pelare"),
        ("goals", G_ID, "mål"),
        ("contracts", K_ID, "kontrakt"),
        ("projects", PR_ID, "projekt"),
        ("cases", C_ID, "ärende"),
    ] {
        let fx = Fx::new();
        fx.exec(&format!(
            "UPDATE {table} SET org_id = NULL WHERE id = '{id}';"
        ));
        let r = fx.map("builder", false, T_MAIN, &[]);
        r.ok(&format!("map with NULL org on {table}"));
        let md = &r.out;
        if level == "ärende" {
            // A case outside the tenant is not a cascade hit: either the closed row or "saknar ärende".
            assert!(
                closed_row(md, level) || md.contains("Kortet saknar ärende"),
                "NULL org on the case: expected a closed row or `Kortet saknar ärende`:\n{md}"
            );
        } else {
            assert!(
                closed_row(md, level),
                "NULL org on {table}: missing `⚠ {level} ej tillgänglig för tenanten`:\n{md}"
            );
        }
        assert_absent(
            md,
            &CHAIN_BLOCKLIST,
            &format!("NULL org on {table} (markdown)"),
        );

        let v = fx.json("builder", T_MAIN, &[]);
        assert_absent(
            &v.to_string(),
            &CHAIN_BLOCKLIST,
            &format!("NULL org on {table} (json)"),
        );
        if level != "ärende" {
            let key = match level {
                "pelare" => "pillar",
                "mål" => "goal",
                "kontrakt" => "contract",
                _ => "project",
            };
            let e = chain_entry(&v, key);
            assert_eq!(e["open"], false, "{key} entry must be closed: {e}");
            assert!(
                str_absent_or_null(e, "id") && str_absent_or_null(e, "title"),
                "closed {key} entry carries id/title: {e}"
            );
        }
    }
}

/// E12a-08 (documents): a document with `org_id IS NULL` is not shown and not counted.
#[test]
fn e12a_08_null_org_document_is_hidden() {
    let fx = Fx::new();
    fx.doc(
        "d-null",
        "products/koherent/nullorg-dokument.md",
        "stale",
        Some(PR_ID),
        None,
    );
    fx.doc(
        "d-ok",
        "products/koherent/ok-dokument.md",
        "stale",
        Some(PR_ID),
        Some("koherent"),
    );
    let md = fx.md("builder", T_MAIN, &[]);
    assert!(
        md.contains("ok-dokument.md"),
        "tenant document missing:\n{md}"
    );
    assert!(
        !md.contains("nullorg-dokument"),
        "NULL-org document leaked:\n{md}"
    );
    let v = fx.json("builder", T_MAIN, &[]);
    assert_eq!(
        v["freshness"]["documents"]["stale"], 1,
        "{}",
        v["freshness"]
    );
    assert!(!v.to_string().contains("nullorg-dokument"));
}

/// §5.2: once a hop is closed, the levels above and below show `—` without id or title.
#[test]
fn e12a_08_closed_hop_blanks_levels_above_and_below() {
    let fx = Fx::new();
    fx.exec(&format!(
        "UPDATE contracts SET org_id = NULL WHERE id = '{K_ID}';"
    ));
    let md = fx.md("builder", T_MAIN, &[]);
    assert!(closed_row(&md, "kontrakt"), "{md}");
    for label in ["Pelare", "Mål", "Projekt"] {
        let l = row_or_panic(&md, label);
        assert!(
            l.contains('—'),
            "`{label}` should be `—` next to a closed hop: {l}"
        );
    }
    assert_absent(&md, &CHAIN_BLOCKLIST, "closed contract");
}

/// E12a-09: a hop in another org behaves like NULL, and no other org name/id appears anywhere —
/// including siblings, documents and `Beror på` links in that org.
#[test]
fn e12a_09_other_org_hop_is_closed_and_other_orgs_never_named() {
    let fx = Fx::new();
    fx.exec(&format!(
        "UPDATE projects SET org_id = 'acme-hemlig' WHERE id = '{PR_ID}';"
    ));
    let md = fx.md("builder", T_MAIN, &[]);
    assert!(closed_row(&md, "projekt"), "{md}");
    assert_absent(&md, &CHAIN_BLOCKLIST, "project in another org");
    assert_absent(&md, &["acme-hemlig"], "project in another org");
    let v = fx.json("builder", T_MAIN, &["--full"]);
    assert_absent(
        &v.to_string(),
        &["acme-hemlig", PR_TITLE],
        "project in another org (json)",
    );

    // Open chain, but foreign sibling, document and dependency.
    let fx = Fx::new();
    fx.case(
        "sib-frammande",
        "Syskon Frammande Titel",
        Some(PR_ID),
        None,
        Some("acme-hemlig"),
        "active",
        "",
        TS,
        None,
    );
    fx.case(
        "dep-frammande",
        "Beroende Frammande Titel",
        None,
        None,
        Some("acme-hemlig"),
        "active",
        "",
        TS,
        None,
    );
    fx.doc(
        "d-frammande",
        "products/koherent/frammande-rapport.md",
        "stale",
        Some(PR_ID),
        Some("acme-hemlig"),
    );
    fx.exec(&format!(
        "UPDATE cases SET body_md = replace(body_md, 'Beror på: dep-arende-1', 'Beror på: dep-arende-1, dep-frammande') WHERE id = '{C_ID}';"
    ));
    let block = [
        "Syskon Frammande Titel",
        "sib-frammande",
        "Beroende Frammande Titel",
        "dep-frammande",
        "frammande-rapport",
        "acme-hemlig",
    ];
    let md = fx.md("builder", T_MAIN, &["--full"]);
    assert!(
        md.contains(PR_TITLE),
        "open chain should show the project:\n{md}"
    );
    assert_absent(&md, &block, "foreign sibling/doc/dep (markdown --full)");
    let v = fx.json("builder", T_MAIN, &["--full"]);
    assert_absent(
        &v.to_string(),
        &block,
        "foreign sibling/doc/dep (json --full)",
    );
    assert!(
        neighbour_pairs(&v).contains(&("depends_on".into(), DEP_ID.into())),
        "the tenant's own dependency must stay: {}",
        v["neighbours"]
    );
}

/// E12a-10: Solveig's token gets zero koherent titles — REST 403, client-mode exit 4, local
/// `--actor solveig` exit 4, each printing only `Åtkomst nekad för tenant koherent`.
#[tokio::test(flavor = "multi_thread")]
async fn e12a_10_solveig_gets_zero_koherent_titles() {
    let fx = Fx::new();
    let block: Vec<&str> = CHAIN_BLOCKLIST
        .iter()
        .copied()
        .chain([DEP_TITLE, "Kartan visas för kortet", C_ID])
        .collect();

    let (st, v, text) = rest_get(
        &fx.db,
        &format!("/api/v1/cases/{C_ID}/context?tenant=koherent"),
        Some(&fx.so_token),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::FORBIDDEN,
        "REST with Solveig's token: {text}"
    );
    assert_eq!(
        v["ok"], false,
        "403 must be the route's JSON error, got: {text}"
    );
    assert_absent(&text, &block, "REST 403 body");

    let local = fx.map("solveig", false, T_MAIN, &[]);
    assert_eq!(
        local.code,
        Some(4),
        "local --actor solveig: {}",
        local.all()
    );
    assert!(
        local.all().contains("Åtkomst nekad för tenant koherent"),
        "{}",
        local.all()
    );
    assert_absent(&local.all(), &block, "local --actor solveig");
    assert!(!local.out.contains("KEDJAN"), "{}", local.out);

    let server = start_server(&fx);
    let url = format!("http://127.0.0.1:{}", server.port);
    for json in [false, true] {
        let r = map_remote(&fx, &url, &fx.so_token, json, T_MAIN);
        assert_eq!(
            r.code,
            Some(4),
            "client mode with Solveig's token: {}",
            r.all()
        );
        assert!(
            r.all().contains("Åtkomst nekad för tenant koherent"),
            "{}",
            r.all()
        );
        assert_absent(&r.all(), &block, "client mode, Solveig's token");
    }
}

/// E12a-11: a human member sees the chain; a private case only for owner/assignee.
#[tokio::test]
async fn e12a_11_member_sees_chain_private_case_only_owner() {
    let fx = Fx::new();
    fx.case(
        "fam-delad",
        "Familjedelad Titel",
        None,
        None,
        Some("famille"),
        "active",
        "",
        TS,
        None,
    );
    fx.case(
        "fam-privat",
        "Familjeprivat Titel",
        None,
        None,
        Some("famille"),
        "active",
        "",
        TS,
        None,
    );
    fx.exec("UPDATE cases SET visibility = 'private' WHERE id = 'fam-privat';");

    let (st, v, text) = rest_get(
        &fx.db,
        "/api/v1/cases/fam-delad/context?tenant=famille",
        Some(&fx.so_token),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "member Solveig on a shared famille case: {text}"
    );
    assert_eq!(v["ok"], true);
    assert_eq!(
        chain_entry(&v["context"], "case")["title"],
        "Familjedelad Titel"
    );

    let (st, v, _) = rest_get(
        &fx.db,
        "/api/v1/cases/fam-privat/context?tenant=famille",
        Some(&fx.pe_token),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "owner sees the private case");
    assert_eq!(
        chain_entry(&v["context"], "case")["title"],
        "Familjeprivat Titel"
    );

    let (st, v, text) = rest_get(
        &fx.db,
        "/api/v1/cases/fam-privat/context?tenant=famille",
        Some(&fx.so_token),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::FORBIDDEN,
        "non-owner on a private case: {text}"
    );
    assert_eq!(v["ok"], false);
    assert!(!text.contains("Familjeprivat Titel"), "{text}");

    // Same through the CLI (local mode) for the koherent member.
    let md = fx.md("pierre-emil", T_MAIN, &[]);
    for t in [P_TITLE, G_TITLE, K_TITLE, PR_TITLE, C_TITLE] {
        assert!(md.contains(t), "member map lacks `{t}`:\n{md}");
    }
}

/// E12a-12: 404 identical for a missing case and a case of another org; 400 without/with empty
/// or unknown tenant; 401 without token. Error bodies are the route's JSON (`ok: false`).
#[tokio::test]
async fn e12a_12_rest_error_codes() {
    let fx = Fx::new();
    fx.case(
        "acme-arende",
        "Acme Hemlig Titel",
        None,
        None,
        Some("acme-hemlig"),
        "active",
        "",
        TS,
        None,
    );

    let (st_missing, v_missing, t_missing) = rest_get(
        &fx.db,
        "/api/v1/cases/finns-inte/context?tenant=koherent",
        Some(&fx.pe_token),
    )
    .await;
    let (st_other, v_other, t_other) = rest_get(
        &fx.db,
        "/api/v1/cases/acme-arende/context?tenant=koherent",
        Some(&fx.pe_token),
    )
    .await;
    assert_eq!(st_missing, StatusCode::NOT_FOUND, "{t_missing}");
    assert_eq!(st_other, StatusCode::NOT_FOUND, "{t_other}");
    assert_eq!(
        v_missing["ok"], false,
        "404 must come from the context route: {t_missing}"
    );
    assert_eq!(
        t_missing.replace("finns-inte", "<ID>"),
        t_other.replace("acme-arende", "<ID>"),
        "the two 404 bodies differ (other-org case is distinguishable)"
    );
    assert_eq!(v_other["ok"], false);
    assert!(
        !t_other.contains("Acme Hemlig Titel") && !t_other.contains("acme-hemlig"),
        "{t_other}"
    );

    for uri in [
        format!("/api/v1/cases/{C_ID}/context"),
        format!("/api/v1/cases/{C_ID}/context?tenant="),
        format!("/api/v1/cases/{C_ID}/context?tenant=ingen-sadan-org"),
    ] {
        let (st, v, text) = rest_get(&fx.db, &uri, Some(&fx.pe_token)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{uri}: {text}");
        assert_eq!(v["ok"], false, "{uri}: {text}");
    }

    let (st, _, _) = rest_get(
        &fx.db,
        &format!("/api/v1/cases/{C_ID}/context?tenant=koherent"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // And the happy path exists (so the codes above come from a real route).
    let (st, v, text) = rest_get(
        &fx.db,
        &format!("/api/v1/cases/{C_ID}/context?tenant=koherent"),
        Some(&fx.pe_token),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    assert_eq!(v["ok"], true);
}

/// E12a-13: `parent_org_id` never widens the fence, in either direction.
#[tokio::test]
async fn e12a_13_parent_org_never_widens_the_fence() {
    let fx = Fx::new();
    fx.project(
        "acme-foraldraprojekt",
        "Foraldraprojekt Titel",
        None,
        None,
        Some("acme-hemlig"),
    );
    fx.case(
        "acme-parent-case",
        "Foraldraorg Arende",
        None,
        None,
        Some("acme-hemlig"),
        "active",
        "",
        TS,
        None,
    );
    fx.case(
        "acme-sub-case",
        "Barnorg Arende",
        Some("acme-foraldraprojekt"),
        None,
        Some("acme-sub"),
        "active",
        "",
        TS,
        None,
    );

    let (st, _, text) = rest_get(
        &fx.db,
        "/api/v1/cases/acme-parent-case/context?tenant=acme-sub",
        Some(&fx.pe_token),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::NOT_FOUND,
        "child tenant must not see the parent org's case: {text}"
    );
    assert!(!text.contains("Foraldraorg Arende"));
    let (st, _, text) = rest_get(
        &fx.db,
        "/api/v1/cases/acme-sub-case/context?tenant=acme-hemlig",
        Some(&fx.pe_token),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::NOT_FOUND,
        "parent tenant must not see the child org's case: {text}"
    );
    assert!(!text.contains("Barnorg Arende"));

    // The child's own case is visible, but its project (in the parent org) is a closed hop.
    let (st, v, text) = rest_get(
        &fx.db,
        "/api/v1/cases/acme-sub-case/context?tenant=acme-sub",
        Some(&fx.pe_token),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    let p = chain_entry(&v["context"], "project");
    assert_eq!(
        p["open"], false,
        "parent-org project must be closed for the child tenant: {p}"
    );
    assert!(
        !text.contains("Foraldraprojekt Titel") && !text.contains("acme-foraldraprojekt"),
        "{text}"
    );
}

/// E12a-14: material paths under another org's root are dropped; the tenant's own stay.
#[test]
fn e12a_14_material_paths_of_other_orgs_are_dropped() {
    let fx = Fx::new();
    let body = format!(
        "Case: {C_ID}\nRepo: ~/src/koherent\n\n## Läs först\n\
         - `products/koherent/egen-plan.md`\n\
         - `products/acme-hemlig/plan.md`\n\
         - `professional/acme-hemlig/avtal.md`\n\
         - `personal/solveig/dagbok.md`\n"
    );
    fx.card(
        "t_mat",
        "builder",
        "ready",
        Some("koherent"),
        &body,
        None,
        None,
        10,
    );
    fx.exec(&format!(
        "UPDATE cases SET body_md = replace(body_md, 'Specifikation: `contracts/e12-kontextkarta.md`',
            'Specifikation: `contracts/e12-kontextkarta.md` · `products/acme-hemlig/spec.md`') WHERE id = '{C_ID}';"
    ));
    for full in [&[][..], &["--full"][..]] {
        let md = fx.md("builder", "t_mat", full);
        assert!(
            md.contains("products/koherent/egen-plan.md"),
            "own path dropped:\n{md}"
        );
        assert!(
            md.contains("contracts/e12-kontextkarta.md"),
            "own spec dropped:\n{md}"
        );
        assert_absent(
            &md,
            &["acme-hemlig", "avtal.md", "dagbok.md", "personal/solveig"],
            "foreign material",
        );
        let v = fx.json("builder", "t_mat", full);
        assert_absent(
            &v.to_string(),
            &["acme-hemlig", "avtal.md", "dagbok.md"],
            "foreign material (json)",
        );
    }
}

// =============================================================================================
// Kartans innehåll och form (§3.2) — E12a-15 … E12a-23
// =============================================================================================

/// E12a-15: row by row against the fixture.
#[test]
fn e12a_15_rows_match_their_sources() {
    let fx = Fx::new();
    let md = norm_date(&fx.md("pierre-emil", T_MAIN, &[]));
    let lines: Vec<&str> = md.lines().collect();
    assert_eq!(
        lines[0].trim_end(),
        format!("KONTEXTKARTA  kort {T_MAIN} · builder · tenant koherent"),
        "{md}"
    );
    assert!(
        lines[1].contains("för pierre-emil"),
        "header line 2: {}",
        lines[1]
    );
    assert!(
        lines[1].contains("<IDAG>"),
        "header line 2 lacks today's date: {}",
        lines[1]
    );
    assert!(
        lines[1].trim_end().ends_with("staket: org_id = koherent"),
        "header line 2: {}",
        lines[1]
    );
    for h in [
        "KEDJAN",
        "KLART NÄR",
        "MATERIAL",
        "GRANNAR",
        "STAKET",
        "FÄRSKHET",
        "MER",
    ] {
        assert!(
            lines.iter().any(|l| l.starts_with(h)),
            "section `{h}` missing:\n{md}"
        );
    }

    let org = row_or_panic(&md, "Org");
    for s in [
        "koherent",
        "professional/internal",
        "medlemmar: pierre-emil",
    ] {
        assert!(org.contains(s), "Org row lacks `{s}`: {org}");
    }
    let pel = row_or_panic(&md, "Pelare");
    assert!(
        pel.contains(P_TITLE) && pel.contains(&format!("[{P_ID}]")),
        "{pel}"
    );
    let mal = row_or_panic(&md, "Mål");
    for s in [G_TITLE, "active", "mål 2027-03-31"] {
        assert!(mal.contains(s), "Mål row lacks `{s}`: {mal}");
    }
    let kon = row_or_panic(&md, "Kontrakt");
    for s in [K_TITLE, "(self)", "active", "deadline 2027-01-15"] {
        assert!(kon.contains(s), "Kontrakt row lacks `{s}`: {kon}");
    }
    let pro = row_or_panic(&md, "Projekt");
    for s in [PR_TITLE, "active", "high", &format!("[{PR_ID}]")] {
        assert!(pro.contains(s), "Projekt row lacks `{s}`: {pro}");
    }
    let are = row_or_panic(&md, "Ärende");
    for s in [C_TITLE, "active/running", "high"] {
        assert!(are.contains(s), "Ärende row lacks `{s}`: {are}");
    }
    assert!(
        md.contains(&format!("[{C_ID}]")),
        "case id line missing:\n{md}"
    );
    let kort = row_or_panic(&md, "Kort");
    for s in [
        T_MAIN,
        "builder",
        "worktree",
        "wt/e12a-test",
        "Gate: required",
        "Reviews: critic",
    ] {
        assert!(kort.contains(s), "Kort row lacks `{s}`: {kort}");
    }
    assert!(
        md.contains(&format!("efter: {T_PARENT} (done)")),
        "parent card line missing:\n{md}"
    );
    assert!(
        md.contains(&format!("koherent show {C_ID}")),
        "MER line missing:\n{md}"
    );
    assert!(
        md.contains(&format!("koherent map {T_MAIN} --full")),
        "MER line missing:\n{md}"
    );

    let v = fx.json("pierre-emil", T_MAIN, &[]);
    assert_eq!(v["ok"], true);
    assert_eq!(v["tenant"], "koherent");
    assert_eq!(v["viewer"], "pierre-emil");
    assert_eq!(v["card"]["id"], T_MAIN);
    assert_eq!(v["card"]["assignee"], "builder");
    assert_eq!(v["card"]["workspace_kind"], "worktree");
    assert_eq!(v["card"]["branch"], "wt/e12a-test");
    assert_eq!(v["card"]["gate"], "required");
    assert_eq!(v["card"]["reviews"], "critic");
    assert_eq!(v["card"]["repo"], "~/src/koherent");
    let levels: Vec<&str> = v["chain"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["level"].as_str())
        .collect();
    assert_eq!(
        levels,
        ["org", "pillar", "goal", "contract", "project", "case"],
        "{}",
        v["chain"]
    );
    for (lvl, id, title, status, date) in [
        ("pillar", P_ID, P_TITLE, None, None),
        ("goal", G_ID, G_TITLE, Some("active"), Some("2027-03-31")),
        (
            "contract",
            K_ID,
            K_TITLE,
            Some("active"),
            Some("2027-01-15"),
        ),
        ("project", PR_ID, PR_TITLE, Some("active"), None),
        ("case", C_ID, C_TITLE, Some("active"), None),
    ] {
        let e = chain_entry(&v, lvl);
        assert_eq!(e["id"], id, "{e}");
        assert_eq!(e["title"], title, "{e}");
        assert_eq!(e["open"], true, "{e}");
        if let Some(s) = status {
            assert_eq!(e["status"], s, "{e}");
        }
        if let Some(d) = date {
            assert_eq!(e["date"], d, "{e}");
        }
    }
}

fn long_title(tag: &str) -> String {
    let mut s = format!("{tag}-");
    let mut i = 0;
    while s.chars().count() < 300 {
        s.push_str(&format!("{i:03}q"));
        i += 1;
    }
    s
}

/// E12a-16: a maximally filled map stays ≤ 45 lines, long values are cut at 100 chars with `…`,
/// and overflow points at `--full`.
#[test]
fn e12a_16_budget_45_lines_and_100_char_values() {
    let fx = Fx::new();
    let titles: Vec<(&str, &str, String)> = vec![
        ("pillars", P_ID, long_title("PELARE")),
        ("goals", G_ID, long_title("MALET")),
        ("contracts", K_ID, long_title("KONTRAKT")),
        ("projects", PR_ID, long_title("PROJEKT")),
        ("cases", C_ID, long_title("ARENDE")),
    ];
    let c = fx.sql();
    for (t, id, title) in &titles {
        c.execute(
            &format!("UPDATE {t} SET title = ?1 WHERE id = ?2"),
            params![title, id],
        )
        .unwrap();
    }
    let klart: String = (1..=8)
        .map(|i| format!("- Klart-rad nummer {i}\n"))
        .collect();
    c.execute(
        "UPDATE cases SET body_md = ?1 WHERE id = ?2",
        params![
            format!("Specifikation: `contracts/e12-kontextkarta.md`\n\n## Klart när\n{klart}\nBeror på: dep-arende-1\n"),
            C_ID
        ],
    )
    .unwrap();
    drop(c);
    for i in 1..=9 {
        fx.case(
            &format!("syskon-{i:02}"),
            &format!("Syskon {i:02}"),
            Some(PR_ID),
            None,
            Some("koherent"),
            "active",
            "",
            &format!("2026-12-{i:02}T08:00:00+00:00"),
            None,
        );
    }
    for i in 1..=5 {
        fx.doc(
            &format!("stale-{i}"),
            &format!("products/koherent/gammalt-dokument-nummer-{i}.md"),
            "stale",
            Some(PR_ID),
            Some("koherent"),
        );
    }
    let las: String = (1..=12)
        .map(|i| format!("- `products/koherent/las-forst-fil-{i:02}.md`\n"))
        .collect();
    fx.card("t_max", "builder", "ready", Some("koherent"), &format!("Case: {C_ID}\nRepo: ~/src/koherent\nGate: required\nReviews: critic\n\n## Läs först\n{las}"), None, None, 10);
    fx.link(T_PARENT, "t_max");
    fx.link("t_max", T_CHILD);

    let md = fx.md("pierre-emil", "t_max", &[]);
    let n = md.lines().count();
    assert!(n <= 45, "map has {n} lines (> 45):\n{md}");
    for (_, _, title) in &titles {
        let head100: String = title.chars().take(101).collect();
        let head90: String = title.chars().take(90).collect();
        assert!(!md.contains(&head100), "value not cut at 100 chars:\n{md}");
        let l = md
            .lines()
            .find(|l| l.contains(&head90))
            .unwrap_or_else(|| panic!("title head `{head90}` missing:\n{md}"));
        assert!(l.contains('…'), "cut value must end in `…`: {l}");
    }
    assert!(
        !md.contains("Klart-rad nummer 4"),
        "more than 3 klart-när lines:\n{md}"
    );
    assert!(
        md.lines()
            .any(|l| l.trim_start().starts_with('+')
                && l.contains("till: koherent map t_max --full")),
        "overflow line `+N till: koherent map t_max --full` missing:\n{md}"
    );

    let full = fx.md("pierre-emil", "t_max", &["--full"]);
    assert!(
        full.contains(&titles[0].2),
        "--full must lift the 100-char cap:\n{full}"
    );
}

/// E12a-17: `--full` shows all neighbours and material rows, never opens the fence.
#[test]
fn e12a_17_full_lifts_budget_not_fence() {
    let fx = Fx::new();
    for i in 1..=12 {
        fx.case(
            &format!("granne-{i:02}"),
            &format!("Granne {i:02}"),
            Some(PR_ID),
            None,
            Some("koherent"),
            "active",
            "",
            &format!("2026-11-{i:02}T08:00:00+00:00"),
            None,
        );
    }
    fx.case(
        "granne-frammande",
        "Granne Frammande",
        Some(PR_ID),
        None,
        Some("acme-hemlig"),
        "active",
        "",
        TS,
        None,
    );
    // A neighbour-only card: no parent/child cards, no `Beror på`.
    fx.card(
        "t_grannar",
        "builder",
        "ready",
        Some("koherent"),
        &format!("Case: {DEP_ID}\n"),
        None,
        None,
        10,
    );
    fx.exec(&format!(
        "UPDATE cases SET project_id = '{PR_ID}' WHERE id = '{DEP_ID}';"
    ));
    // DEP_ID now sits in PR_ID: its siblings are C_ID + 12 granne-* (+ the foreign one).
    let short = fx.json("pierre-emil", "t_grannar", &[]);
    assert_eq!(
        short["neighbours"].as_array().map(Vec::len),
        Some(4),
        "{}",
        short["neighbours"]
    );
    assert_eq!(
        short["truncated"]["neighbours"], 9,
        "{}",
        short["truncated"]
    );
    let full = fx.json("pierre-emil", "t_grannar", &["--full"]);
    assert_eq!(
        full["neighbours"].as_array().map(Vec::len),
        Some(13),
        "{}",
        full["neighbours"]
    );
    assert!(
        !full.to_string().contains("Granne Frammande"),
        "--full opened the fence"
    );
    let md = fx.md("pierre-emil", "t_grannar", &[]);
    assert!(
        md.contains("+9 till: koherent map t_grannar --full"),
        "{md}"
    );

    // A closed row stays closed with --full.
    fx.exec(&format!(
        "UPDATE goals SET org_id = NULL WHERE id = '{G_ID}';"
    ));
    let md = fx.md("builder", T_MAIN, &["--full"]);
    assert!(closed_row(&md, "mål"), "{md}");
    assert_absent(&md, &[G_TITLE, G_ID], "--full on a closed goal");
}

/// E12a-18: at most 3 klart-när lines; a missing label is flagged; parent bodies never show.
#[test]
fn e12a_18_klart_nar_and_no_parent_bodies() {
    let fx = Fx::new();
    fx.exec(&format!(
        "UPDATE cases SET body_md = 'Intro\n\nklart när:\n- Ett\n- Två\n- Tre\n- Fyra-dold\n' WHERE id = '{C_ID}';"
    ));
    let md = fx.md("pierre-emil", T_MAIN, &["--full"]);
    for s in ["Ett", "Två", "Tre"] {
        assert!(md.contains(s), "klart-när line `{s}` missing:\n{md}");
    }
    assert!(
        !md.contains("Fyra-dold"),
        "more than 3 klart-när lines:\n{md}"
    );
    assert_absent(&md, &[P_BODY, G_BODY, K_BODY], "parent bodies");
    let v = fx.json("pierre-emil", T_MAIN, &[]);
    assert_eq!(
        v["done_when"].as_array().map(Vec::len),
        Some(3),
        "{}",
        v["done_when"]
    );
    assert_absent(
        &v.to_string(),
        &[P_BODY, G_BODY, K_BODY],
        "parent bodies (json)",
    );

    fx.exec(&format!(
        "UPDATE cases SET body_md = 'Bara bakgrund, ingen etikett.' WHERE id = '{C_ID}';"
    ));
    let md = fx.md("pierre-emil", T_MAIN, &[]);
    assert!(
        md.contains("⚠ saknas (ärendets brief har ingen \"Klart när\")"),
        "missing-label line absent:\n{md}"
    );
}

/// E12a-19: neighbours in priority order parent, child, depends_on, sibling; shadow siblings never.
#[test]
fn e12a_19_neighbours_priority_and_no_shadow_siblings() {
    let fx = Fx::new();
    fx.case(
        "sib-a",
        "Syskon A",
        Some(PR_ID),
        None,
        Some("koherent"),
        "active",
        "",
        "2026-12-01T08:00:00+00:00",
        None,
    );
    fx.case(
        "sib-b",
        "Syskon B",
        Some(PR_ID),
        None,
        Some("koherent"),
        "active",
        "",
        "2026-12-05T08:00:00+00:00",
        None,
    );
    fx.case(
        "sib-skugga",
        "Skuggsyskon Titel",
        Some(PR_ID),
        None,
        Some("koherent"),
        "active",
        "",
        "2026-12-12T08:00:00+00:00",
        Some("hermes-t_zz99"),
    );

    let v = fx.json("pierre-emil", T_MAIN, &[]);
    assert_eq!(
        neighbour_pairs(&v),
        vec![
            ("parent".to_string(), T_PARENT.to_string()),
            ("child".to_string(), T_CHILD.to_string()),
            ("depends_on".to_string(), DEP_ID.to_string()),
            ("sibling".to_string(), "sib-b".to_string()),
        ],
        "{}",
        v["neighbours"]
    );
    let full = fx.json("pierre-emil", T_MAIN, &["--full"]);
    let pairs = neighbour_pairs(&full);
    assert_eq!(
        &pairs[4..],
        &[("sibling".to_string(), "sib-a".to_string())],
        "{}",
        full["neighbours"]
    );
    let md = fx.md("pierre-emil", T_MAIN, &["--full"]);
    assert_absent(&md, &["Skuggsyskon Titel", "sib-skugga"], "shadow sibling");
    assert_absent(
        &full.to_string(),
        &["Skuggsyskon Titel", "sib-skugga"],
        "shadow sibling (json)",
    );
}

/// E12a-20: a spec path without a documents row is flagged; docs counts fresh and lists stale/missing.
#[test]
fn e12a_20_material_spec_warning_and_docs() {
    let fx = Fx::new();
    fx.doc(
        "d-f1",
        "products/koherent/farsk-1.md",
        "fresh",
        Some(PR_ID),
        Some("koherent"),
    );
    fx.doc(
        "d-f2",
        "products/koherent/farsk-2.md",
        "fresh",
        Some(PR_ID),
        Some("koherent"),
    );
    fx.doc(
        "d-st",
        "products/koherent/gammal.md",
        "stale",
        Some(PR_ID),
        Some("koherent"),
    );
    fx.doc(
        "d-mi",
        "products/koherent/borta.md",
        "missing",
        Some(PR_ID),
        Some("koherent"),
    );
    let md = fx.md("pierre-emil", T_MAIN, &[]);
    let spec = row_or_panic(&md, "spec");
    assert!(spec.contains("contracts/e12-kontextkarta.md"), "{spec}");
    assert!(spec.contains("⚠ saknar documents-rad"), "{spec}");
    let docs = row_or_panic(&md, "docs");
    assert!(docs.contains("2 fresh"), "{docs}");
    assert!(
        docs.contains("⚠ stale") && docs.contains("gammal.md"),
        "{docs}"
    );
    assert!(
        docs.contains("⚠ missing") && docs.contains("borta.md"),
        "{docs}"
    );
    let las = row_or_panic(&md, "läs");
    assert!(las.contains("src/server.rs"), "{las}");
    let v = fx.json("pierre-emil", T_MAIN, &[]);
    assert_eq!(
        v["freshness"]["documents"]["fresh"], 2,
        "{}",
        v["freshness"]
    );
    assert_eq!(v["freshness"]["documents"]["stale"], 1);
    assert_eq!(v["freshness"]["documents"]["missing"], 1);

    // Registering the spec removes the warning.
    fx.doc(
        "d-spec",
        "contracts/e12-kontextkarta.md",
        "fresh",
        Some(PR_ID),
        Some("koherent"),
    );
    let md = fx.md("pierre-emil", T_MAIN, &[]);
    let spec = row_or_panic(&md, "spec");
    assert!(!spec.contains("⚠"), "registered spec still flagged: {spec}");
    assert!(row_or_panic(&md, "docs").contains("3 fresh"), "{md}");
}

/// E12a-21: gaps are `⚠ saknas`, shortcuts are followed, all seven headings always exist.
#[test]
fn e12a_21_gaps_are_marked_and_shortcuts_followed() {
    const LABELS: [&str; 7] = [
        "Org", "Pelare", "Mål", "Kontrakt", "Projekt", "Ärende", "Kort",
    ];
    let check_all = |md: &str| {
        for l in LABELS {
            assert!(row(md, l).is_some(), "row `{l}` missing:\n{md}");
        }
    };

    // Contract without goal → Mål ⚠ saknas.
    let fx = Fx::new();
    fx.exec(&format!("UPDATE contracts SET goal_id = NULL WHERE id = '{K_ID}'; UPDATE projects SET goal_id = NULL WHERE id = '{PR_ID}';"));
    let md = fx.md("pierre-emil", T_MAIN, &[]);
    check_all(&md);
    assert!(row_or_panic(&md, "Mål").contains("⚠ saknas"), "{md}");
    assert!(
        md.contains(K_TITLE) && md.contains(PR_TITLE) && md.contains(C_TITLE),
        "{md}"
    );

    // Project without contract → Kontrakt ⚠ saknas; goal + pillar via projects.goal_id.
    let fx = Fx::new();
    fx.exec(&format!(
        "UPDATE projects SET contract_id = NULL WHERE id = '{PR_ID}';"
    ));
    let md = fx.md("pierre-emil", T_MAIN, &[]);
    check_all(&md);
    assert!(row_or_panic(&md, "Kontrakt").contains("⚠ saknas"), "{md}");
    assert!(row_or_panic(&md, "Mål").contains(G_TITLE), "{md}");
    assert!(row_or_panic(&md, "Pelare").contains(P_TITLE), "{md}");

    // Case without project → Projekt ⚠ saknas; the pillar via cases.pillar_id.
    let fx = Fx::new();
    fx.exec(&format!(
        "UPDATE cases SET project_id = NULL, pillar_id = '{P_ID}' WHERE id = '{C_ID}';"
    ));
    let md = fx.md("pierre-emil", T_MAIN, &[]);
    check_all(&md);
    assert!(row_or_panic(&md, "Projekt").contains("⚠ saknas"), "{md}");
    assert!(row_or_panic(&md, "Pelare").contains(P_TITLE), "{md}");
    assert!(row_or_panic(&md, "Ärende").contains(C_TITLE), "{md}");
}

/// E12a-22: freshness from text_heads (`v–` without head); no hash and no "färsk" in the header.
#[test]
fn e12a_22_freshness_from_text_heads() {
    let fx = Fx::new();
    let md = fx.md("pierre-emil", T_MAIN, &[]);
    let f = row_or_panic(&md, "FÄRSKHET");
    for s in [
        "v2 1111aaaa2222",
        "v1 4444dddd5555",
        "v5 7777abab8888",
        "v3 0000fefe1111",
        "v–",
    ] {
        assert!(f.contains(s), "FÄRSKHET row lacks `{s}`: {f}");
    }
    let header: String = md.lines().take(2).collect::<Vec<_>>().join("\n");
    for s in ["1111aaaa2222", "4444dddd5555", "färsk", "hash"] {
        assert!(
            !header.to_lowercase().contains(s),
            "header contains `{s}`:\n{header}"
        );
    }
    let v = fx.json("pierre-emil", T_MAIN, &[]);
    let heads = v["freshness"]["heads"]
        .as_array()
        .unwrap_or_else(|| panic!("{}", v["freshness"]));
    let pillar = heads
        .iter()
        .find(|h| h["level"] == "pillar")
        .unwrap_or_else(|| panic!("{heads:?}"));
    assert_eq!(pillar["version"], 2);
    assert_eq!(pillar["hash12"], "1111aaaa2222");
}

/// E12a-23: same db + card + day → byte-identical output; the JSON carries no timestamps.
#[test]
fn e12a_23_deterministic_output_without_timestamps() {
    let fx = Fx::new();
    let a = norm_date(&fx.md("pierre-emil", T_MAIN, &["--full"]));
    std::thread::sleep(Duration::from_millis(1100));
    let b = norm_date(&fx.md("pierre-emil", T_MAIN, &["--full"]));
    assert_eq!(a, b, "two runs differ");
    let ja = fx.map("pierre-emil", true, T_MAIN, &["--full"]);
    ja.ok("json run 1");
    let jb = fx.map("pierre-emil", true, T_MAIN, &["--full"]);
    assert_eq!(ja.out, jb.out, "two JSON runs differ");
    let v: Value = serde_json::from_str(&ja.out).unwrap();
    fn walk(v: &Value, path: &str) {
        match v {
            Value::Object(m) => {
                for (k, x) in m {
                    assert!(
                        !k.ends_with("_at"),
                        "timestamp key `{path}.{k}` in map JSON"
                    );
                    walk(x, &format!("{path}.{k}"));
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, path)),
            Value::String(s) => {
                let b = s.as_bytes();
                let ts = b.len() >= 13
                    && b[4] == b'-'
                    && b[7] == b'-'
                    && b[10] == b'T'
                    && b[..4].iter().all(u8::is_ascii_digit);
                assert!(!ts, "timestamp value `{s}` at {path}");
            }
            _ => {}
        }
    }
    walk(&v, "");
}

// =============================================================================================
// Kanal: CLI, REST, MCP (§4) — E12a-24 … E12a-29
// =============================================================================================

/// E12a-24 (+ E12a-29): local mode and client mode (REST) give the same JSON; REST's `context`
/// equals the server-filled parts of the local map and carries no `card`/`link`.
#[tokio::test(flavor = "multi_thread")]
async fn e12a_24_local_and_rest_parity() {
    let fx = Fx::new();
    let local = fx.json("pierre-emil", T_MAIN, &["--full"]);

    let (st, v, text) = rest_get(
        &fx.db,
        &format!("/api/v1/cases/{C_ID}/context?tenant=koherent&full=1"),
        Some(&fx.pe_token),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    let ctx = &v["context"];
    assert!(
        ctx.get("card").is_none() && ctx.get("link").is_none(),
        "REST context has card/link: {ctx}"
    );
    for key in ["chain", "done_when", "freshness"] {
        assert_eq!(
            ctx[key], local[key],
            "`{key}` differs between REST and local"
        );
    }

    let server = start_server(&fx);
    let url = format!("http://127.0.0.1:{}", server.port);
    let remote = map_remote(&fx, &url, &fx.pe_token, true, T_MAIN);
    remote.ok("client-mode --json map");
    let remote_v: Value = serde_json::from_str(&remote.out).unwrap();
    let local_def = fx.json("pierre-emil", T_MAIN, &[]);
    assert_eq!(remote_v, local_def, "client mode and local mode differ");
    let remote_md = map_remote(&fx, &url, &fx.pe_token, false, T_MAIN);
    remote_md.ok("client-mode map");
    assert_eq!(
        norm_date(&remote_md.out),
        norm_date(&fx.md("pierre-emil", T_MAIN, &[]))
    );
}

/// E12a-25 (map half; the scan half is in e12a_tidy_scan.rs): kanban.db and koherent.db unchanged
/// (BLAKE3 + mtime) and no file created anywhere.
#[test]
fn e12a_25_map_is_read_only_and_creates_no_file() {
    let fx = Fx::new();
    let before_files = files_under(&fx.root);
    let k0 = hash_and_mtime(&fx.kanban);
    let d0 = hash_and_mtime(&fx.db);
    std::thread::sleep(Duration::from_millis(1100));
    fx.md("pierre-emil", T_MAIN, &[]);
    fx.json("pierre-emil", T_MAIN, &["--full"]);
    fx.md("pierre-emil", T_PARENT, &[]);
    assert_eq!(hash_and_mtime(&fx.kanban), k0, "kanban.db changed");
    assert_eq!(hash_and_mtime(&fx.db), d0, "koherent.db changed");
    let after: Vec<PathBuf> = files_under(&fx.root)
        .into_iter()
        .filter(|p| {
            let s = p.to_string_lossy();
            !(s.ends_with("koherent.db-wal") || s.ends_with("koherent.db-shm"))
        })
        .collect();
    assert_eq!(after, before_files, "`koherent map` created files");
}

/// E12a-26: the kanban candidate order with fallback; exit 3 naming the searched paths; exit 6
/// for a card without tenant.
#[test]
fn e12a_26_kanban_fallback_and_exit_codes() {
    let fx = Fx::new();
    // HERMES_KANBAN_DB points at the unified koherent.db (tasks table, 0 rows), the card lives in
    // ~/.hermes/kanban.db.
    std::fs::create_dir_all(fx.home.join(".hermes")).unwrap();
    std::fs::copy(&fx.kanban, fx.home.join(".hermes/kanban.db")).unwrap();
    let r = Run::from(
        fx.cmd()
            .env("HERMES_KANBAN_DB", &fx.db)
            .args(["--json", "map", T_MAIN])
            .output()
            .unwrap(),
    );
    r.ok("map with HERMES_KANBAN_DB = empty unified db");
    let v: Value = serde_json::from_str(&r.out).unwrap();
    assert_eq!(v["card"]["id"], T_MAIN);

    // --kanban-db has no card, KOHERENT_HERMES_KANBAN_DB has it.
    let empty = fx.root.join("laptop/tom-kanban.db");
    Connection::open(&empty)
        .unwrap()
        .execute_batch(KANBAN_DDL)
        .unwrap();
    let r = Run::from(
        fx.cmd()
            .env("KOHERENT_HERMES_KANBAN_DB", &fx.kanban)
            .args(["map", T_MAIN, "--kanban-db"])
            .arg(&empty)
            .output()
            .unwrap(),
    );
    r.ok("map with an empty --kanban-db and the card in KOHERENT_HERMES_KANBAN_DB");
    assert!(r.out.contains(C_TITLE), "{}", r.out);

    // Nowhere: exit 3, and the error names the searched paths.
    let empty_home = fx.root.join("tomt-hem");
    std::fs::create_dir_all(&empty_home).unwrap();
    let r = Run::from(
        fx.cmd()
            .env("HOME", &empty_home)
            .env("HERMES_KANBAN_DB", &fx.db)
            .args(["map", "t_finns_inte", "--kanban-db"])
            .arg(&empty)
            .output()
            .unwrap(),
    );
    assert_eq!(r.code, Some(3), "card nowhere: {}", r.all());
    for p in [empty.to_string_lossy(), fx.db.to_string_lossy()] {
        assert!(
            r.all().contains(p.as_ref()),
            "error does not name searched path {p}: {}",
            r.all()
        );
    }
    assert!(
        !empty_home.join(".hermes/kanban.db").exists(),
        "map created ~/.hermes/kanban.db"
    );

    // Card without tenant: exit 6.
    fx.card(
        "t_utan_tenant",
        "builder",
        "ready",
        None,
        &format!("Case: {C_ID}\n"),
        None,
        None,
        10,
    );
    let r = fx.map("pierre-emil", false, "t_utan_tenant", &[]);
    assert_eq!(r.code, Some(6), "card without tenant: {}", r.all());
    assert!(!r.out.contains(C_TITLE));
}

/// E12a-27: server unreachable → exit 5, a readable error, no panic, no half map.
#[test]
fn e12a_27_unreachable_server_exit_5() {
    let fx = Fx::new();
    let url = format!("http://127.0.0.1:{}", free_port());
    let r = map_remote(&fx, &url, &fx.pe_token, false, T_MAIN);
    assert_eq!(r.code, Some(5), "unreachable server: {}", r.all());
    assert!(!r.err.trim().is_empty(), "no error message");
    assert!(!r.all().contains("panicked"), "{}", r.all());
    assert!(
        !r.out.contains("KEDJAN") && !r.out.contains("KONTEXTKARTA"),
        "half map printed:\n{}",
        r.out
    );
}

/// E12a-28: MCP `koherent_map` is listed and returns the CLI's markdown; client mode refuses mcp.
#[test]
fn e12a_28_mcp_koherent_map_matches_cli() {
    let fx = Fx::new();
    let mut child = fx
        .cmd()
        .env("KOHERENT_HERMES_KANBAN_DB", &fx.kanban)
        .args(["--actor", "pierre-emil", "mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        for req in [
            serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
            serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            serde_json::json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": {"name": "koherent_map", "arguments": {"task": T_MAIN}}}),
        ] {
            writeln!(stdin, "{req}").unwrap();
        }
    }
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let resps: Vec<Value> = stdout
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let by_id = |id: i64| {
        resps
            .iter()
            .find(|r| r["id"] == id)
            .unwrap_or_else(|| panic!("no response {id}: {stdout}"))
    };
    let names: Vec<&str> = by_id(2)["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(
        names.contains(&"koherent_map"),
        "tools/list lacks koherent_map: {names:?}"
    );
    let call = by_id(3);
    assert_ne!(call["result"]["isError"], true, "{call}");
    let text = call["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{call}"));
    assert_eq!(
        norm_date(text),
        norm_date(&fx.md("pierre-emil", T_MAIN, &[])),
        "MCP and CLI differ"
    );

    let r = Run::from(
        fx.cmd()
            .env("KOHERENT_URL", "http://127.0.0.1:9")
            .env("KOHERENT_TOKEN", &fx.pe_token)
            .arg("mcp")
            .output()
            .unwrap(),
    );
    assert_eq!(
        r.code,
        Some(2),
        "client mode must still refuse mcp: {}",
        r.all()
    );
}

// =============================================================================================
// Skillen (§7) — E12a-35, provkörningen — E12a-36/37
// =============================================================================================

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// E12a-35: the `koherent-karta` skill source in the repo.
#[test]
fn e12a_35_koherent_karta_skill() {
    let path = repo().join("skills/koherent-karta/SKILL.md");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut parts = text.splitn(3, "---\n");
    assert_eq!(
        parts.next(),
        Some(""),
        "SKILL.md must start with `---` frontmatter"
    );
    let front = parts.next().expect("frontmatter");
    let body = parts.next().expect("body");
    assert!(
        front.lines().any(|l| l.trim() == "name: koherent-karta"),
        "{front}"
    );
    let desc = front
        .lines()
        .find_map(|l| l.strip_prefix("description:"))
        .map(|d| d.trim().trim_matches('"').trim_matches('\''))
        .expect("description");
    assert!(desc.starts_with("Use when"), "description: {desc}");
    assert!(
        desc.chars().count() <= 60,
        "description is {} chars",
        desc.chars().count()
    );
    assert!(
        text.lines().count() < 40 + front.lines().count() + 2,
        "skill body is 40+ lines"
    );
    let first_step = body
        .lines()
        .find(|l| {
            let t = l.trim_start();
            t.starts_with("1.") || t.starts_with("- ")
        })
        .expect("a first step");
    assert!(
        first_step.contains("koherent map $HERMES_KANBAN_TASK"),
        "first step is not `koherent map $HERMES_KANBAN_TASK`: {first_step}"
    );
    assert!(body.contains("--full"), "skill does not mention --full");
    assert!(
        body.contains("--tenant") && body.contains("verifiera"),
        "skill lacks the §5.2 limit"
    );
}

/// E12a-36/37 (structure only: the run itself needs the live db's copy and is the builder's
/// proof): the script exists in the e11 pattern and Bilaga A is filled.
#[test]
fn e12a_36_37_prove_on_copy_script_and_bilaga_a() {
    let script = repo().join("scripts/e12a-prove-on-copy.sh");
    let s =
        std::fs::read_to_string(&script).unwrap_or_else(|e| panic!("{}: {e}", script.display()));
    use std::os::unix::fs::PermissionsExt;
    assert!(
        std::fs::metadata(&script).unwrap().permissions().mode() & 0o111 != 0,
        "script not executable"
    );
    for want in [".backup", "t_c07218e1", "map", "tidy scan", "## 0."] {
        assert!(s.contains(want), "script lacks `{want}`");
    }
    let contract = std::fs::read_to_string(repo().join("contracts/e12-kontextkarta.md")).unwrap();
    let bilaga = contract
        .split("## Bilaga A")
        .nth(1)
        .expect("Bilaga A section");
    assert!(
        !bilaga.contains("*Reserverad."),
        "Bilaga A is still reserved"
    );
    for want in ["t_c07218e1", "findings_hash", "utan_förslag"] {
        assert!(bilaga.contains(want), "Bilaga A lacks `{want}`");
    }
}

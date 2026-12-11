//! E10b — client mode (`KOHERENT_URL`) parity + `koherent watch` integration tests
//! (contracts/e10-server-backend.md §E10b).
//!
//! These spawn the real compiled `koherent` binary: a `koherent serve` on a loopback port and
//! then the CLI in client mode (`KOHERENT_URL` + `KOHERENT_TOKEN`) against it. For every everyday
//! command we assert the client-mode `--json` output equals the local `--json` output on an
//! identically seeded copy — timestamps (any `*_at` field) and server-assigned random ids
//! scrubbed, exactly as the acceptance ("identisk JSON bortsett från tidsstämplar") allows. Each
//! client run points `KOHERENT_DB` at a path that does not exist, so any silent local fallback
//! would be caught: the file must never appear.
//!
//! The watch tests prove that `watch --once` reproduces the exact `bar-<actor>.json` the local
//! `write_bar_snapshots` writes, that a change made through the API reaches `bar-<actor>.json`
//! within 2 s while streaming, and that the watcher reconnects after the server is restarted.

use koherent::client::RemoteConfig;
use koherent::db::Database;
use rusqlite::{Connection, params};
use serde_json::Value;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_koherent");
const SEED_TS: &str = "2026-12-01T10:00:00+00:00";

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// Opens (migrates + seeds default actors/orgs), mints a pierre-emil token, then applies `seed`.
/// Returns the bearer token (the local side ignores it).
fn make_db(path: &Path, seed: &dyn Fn(&Connection)) -> String {
    let token = {
        let db = Database::open(path).unwrap();
        db.create_api_token("pierre-emil", "test").unwrap().1
    };
    let sql = Connection::open(path).unwrap();
    sql.execute_batch("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")
        .unwrap();
    seed(&sql);
    token
}

/// Inserts an open case owned by and assigned to pierre-emil in the `koherent` (arbete) org.
fn case(sql: &Connection, id: &str, status: &str, agent_state: &str, gate_prompt: Option<&str>) {
    sql.execute(
        "INSERT INTO cases (id, title, status, priority, owner_id, assignee_id, visibility,
                            agent_state, gate_prompt, org_id, created_at, updated_at)
         VALUES (?1, ?1, ?2, 'medium', 'pierre-emil', 'pierre-emil', 'shared', ?3, ?4, 'koherent', ?5, ?5)",
        params![id, status, agent_state, gate_prompt, SEED_TS],
    )
    .unwrap();
}

/// The shared fixture used by the parity suite: three ready cases, one case parked on a human gate,
/// one checklist item, and one unread notification — all with fixed ids and timestamps.
fn seed_fixture(sql: &Connection) {
    case(sql, "alpha", "active", "idle", None);
    case(sql, "beta", "active", "idle", None);
    case(sql, "gamma", "active", "idle", None);
    case(
        sql,
        "delta",
        "blocked",
        "blocked_on_human",
        Some("Behöver ett beslut"),
    );
    sql.execute(
        "INSERT INTO case_checklists (id, case_id, title, done, assignee_id, created_at, updated_at)
         VALUES ('chk-1', 'gamma', 'Bocka av mig', 0, 'pierre-emil', ?1, ?1)",
        params![SEED_TS],
    )
    .unwrap();
    sql.execute(
        "INSERT INTO notifications (id, sender_id, recipient_id, urgency, title, body, created_at)
         VALUES ('notif-1', 'pierre-emil', 'pierre-emil', 'normal', 'Hälsning', 'Läs mig', ?1)",
        params![SEED_TS],
    )
    .unwrap();
}

// ---------------------------------------------------------------------------
// Server process (killed on drop)
// ---------------------------------------------------------------------------

struct Server {
    child: Child,
    port: u16,
    token: String,
}

impl Server {
    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
    fn cfg(&self) -> RemoteConfig {
        RemoteConfig::new(&self.url(), &self.token).unwrap()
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

/// Spawns `koherent serve` on `port` against `db` and waits until `/api/v1/health` answers.
/// Retries the whole spawn a few times (a just-freed port may not re-bind instantly on restart).
fn start_server(db: &Path, port: u16, token: &str) -> Server {
    let overall = Instant::now() + Duration::from_secs(15);
    loop {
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
        let mut server = Server {
            child,
            port,
            token: token.to_string(),
        };
        let cfg = server.cfg();
        let health_deadline = Instant::now() + Duration::from_secs(6);
        loop {
            if matches!(server.child.try_wait(), Ok(Some(_))) {
                break; // process exited (e.g. bind failed) -> respawn
            }
            if cfg.get("/api/v1/health").is_ok() {
                return server;
            }
            if Instant::now() > health_deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        drop(server); // kill the unhealthy child before retrying
        assert!(
            Instant::now() < overall,
            "koherent serve never became healthy on 127.0.0.1:{port}"
        );
        std::thread::sleep(Duration::from_millis(150));
    }
}

// ---------------------------------------------------------------------------
// CLI invocation
// ---------------------------------------------------------------------------

fn parse_json(out: std::process::Output, ctx: &str) -> Value {
    assert!(
        out.status.success(),
        "{ctx} exited {:?}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("{ctx}: stdout is not JSON ({e}):\n{text}"))
}

/// Local mode: `KOHERENT_DB` set, `KOHERENT_URL` cleared.
fn run_local(db: &Path, args: &[&str]) -> Value {
    let out = Command::new(BIN)
        .env_remove("KOHERENT_URL")
        .env_remove("KOHERENT_TOKEN")
        .env_remove("KOHERENT_TOKEN_FILE")
        .env("KOHERENT_DB", db)
        .env("KOHERENT_ACTOR", "pierre-emil")
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    parse_json(out, &format!("local `{}`", args.join(" ")))
}

/// Client mode: `KOHERENT_URL` + token set; `KOHERENT_DB` points at a path that must stay absent.
fn run_remote_raw(server: &Server, fallback_db: &Path, args: &[&str]) -> std::process::Output {
    Command::new(BIN)
        .env("KOHERENT_URL", server.url())
        .env("KOHERENT_TOKEN", &server.token)
        .env("KOHERENT_DB", fallback_db)
        .env_remove("KOHERENT_ACTOR")
        .env_remove("KOHERENT_TOKEN_FILE")
        .arg("--json")
        .args(args)
        .output()
        .unwrap()
}

fn run_remote(server: &Server, fallback_db: &Path, args: &[&str]) -> Value {
    parse_json(
        run_remote_raw(server, fallback_db, args),
        &format!("remote `{}`", args.join(" ")),
    )
}

// ---------------------------------------------------------------------------
// JSON normalisation
// ---------------------------------------------------------------------------

/// Recursively nulls every `*_at` field (wall-clock timestamps) plus any key in `extra`
/// (server-assigned random ids), so two independent runs can be compared.
fn scrub(v: &mut Value, extra: &[&str]) {
    match v {
        Value::Object(map) => {
            for (k, val) in map.iter_mut() {
                if k.ends_with("_at") || extra.contains(&k.as_str()) {
                    *val = Value::Null;
                } else {
                    scrub(val, extra);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|x| scrub(x, extra)),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Parity harness
// ---------------------------------------------------------------------------

/// Builds two identically seeded copies, runs `setup` then `args` in local mode on one and in
/// client mode (through a live server) on the other, and asserts the scrubbed `--json` is equal.
/// Also asserts client mode never touched the local database.
fn assert_parity(setup: &[&[&str]], args: &[&str], extra_scrub: &[&str]) {
    let tmp = TempDir::new().unwrap();
    let local = tmp.path().join("local/koherent.db");
    let remote = tmp.path().join("remote/koherent.db");
    let fallback = tmp.path().join("fallback/koherent.db");

    make_db(&local, &seed_fixture);
    let token = make_db(&remote, &seed_fixture);
    let server = start_server(&remote, free_port(), &token);

    for step in setup {
        run_local(&local, step);
        run_remote(&server, &fallback, step);
    }
    let mut lv = run_local(&local, args);
    let mut rv = run_remote(&server, &fallback, args);
    scrub(&mut lv, extra_scrub);
    scrub(&mut rv, extra_scrub);

    assert_eq!(
        lv,
        rv,
        "local vs client-mode parity mismatch for `{}`",
        args.join(" ")
    );
    assert!(
        !fallback.exists(),
        "client mode silently wrote to the local database for `{}`",
        args.join(" ")
    );
}

fn parity(args: &[&str], extra_scrub: &[&str]) {
    assert_parity(&[], args, extra_scrub);
}

// ---- read commands ----

#[test]
fn parity_summary() {
    parity(&["summary"], &[]);
}

#[test]
fn parity_queue() {
    parity(&["queue"], &[]);
}

#[test]
fn parity_queue_all_states() {
    parity(&["queue", "--state", "alla"], &[]);
}

#[test]
fn parity_cases() {
    parity(&["cases"], &[]);
}

#[test]
fn parity_cases_all() {
    parity(&["cases", "--all"], &[]);
}

#[test]
fn parity_show() {
    parity(&["show", "gamma"], &[]);
}

#[test]
fn parity_notifications_list() {
    parity(&["notifications", "list"], &[]);
}

#[test]
fn parity_gcal_list() {
    parity(&["gcal", "list", "--days", "7"], &[]);
}

// ---- write commands ----

#[test]
fn parity_now() {
    parity(&["now", "gamma"], &[]);
}

#[test]
fn parity_add() {
    // The new case gets a server/local-assigned id; everything else must match.
    parity(&["add", "En ny parity-sak", "--priority", "high"], &["id"]);
}

#[test]
fn parity_close() {
    parity(&["close", "gamma", "--outcome", "klar"], &[]);
}

#[test]
fn parity_gate() {
    parity(
        &[
            "gate",
            "gamma",
            "--prompt",
            "Godkänn?",
            "--human",
            "pierre-emil",
        ],
        &[],
    );
}

#[test]
fn parity_resolve_gate() {
    assert_parity(
        &[&[
            "gate",
            "gamma",
            "--prompt",
            "Godkänn?",
            "--human",
            "pierre-emil",
        ]],
        &[
            "resolve-gate",
            "gamma",
            "--decision",
            "kör",
            "--next-assignee",
            "hermes",
        ],
        &[],
    );
}

#[test]
fn parity_task_toggle() {
    parity(&["task", "toggle", "chk-1"], &[]);
}

#[test]
fn parity_rank_case() {
    parity(&["rank", "case", "gamma", "1"], &[]);
}

#[test]
fn parity_depend() {
    parity(&["depend", "gamma", "--on", "alpha"], &[]);
}

#[test]
fn parity_schedule() {
    parity(&["schedule", "gamma", "--not-before", "2027-01-15"], &[]);
}

#[test]
fn parity_next() {
    parity(&["next", "--session", "parity-sess"], &[]);
}

#[test]
fn parity_notify() {
    parity(
        &[
            "notify",
            "Rubrik",
            "Brödtext",
            "--to",
            "pierre-emil",
            "--urgency",
            "normal",
        ],
        &["id"],
    );
}

// ---------------------------------------------------------------------------
// Unsupported-in-client-mode commands fail loudly and never write locally
// ---------------------------------------------------------------------------

#[test]
fn unsupported_command_errors_without_local_write() {
    let tmp = TempDir::new().unwrap();
    let remote = tmp.path().join("remote/koherent.db");
    let fallback = tmp.path().join("fallback/koherent.db");
    let token = make_db(&remote, &seed_fixture);
    let server = start_server(&remote, free_port(), &token);

    for cmd in [
        vec!["import-vault"],
        vec!["ooda", "scan"],
        vec!["token", "create", "--for-actor", "pierre-emil"],
        // These two used to return before client mode was checked and wrote locally.
        vec!["mcp"],
        vec!["serve", "--bind", "127.0.0.1:0"],
    ] {
        let out = run_remote_raw(&server, &fallback, &cmd);
        assert!(
            !out.status.success(),
            "`{}` should fail in client mode",
            cmd.join(" ")
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("klientläge") || stderr.contains("stöds inte"),
            "`{}` should explain it is unsupported in client mode, got: {stderr}",
            cmd.join(" ")
        );
        // Exit code 2 = unsupported (koherent::client::EXIT_UNSUPPORTED).
        assert_eq!(out.status.code(), Some(2), "`{}` exit code", cmd.join(" "));
    }
    assert!(
        !fallback.exists(),
        "an unsupported client-mode command silently created the local database"
    );
}

/// A client-mode `koherent` run with an explicit actor via the given channel.
fn run_remote_actor(
    server: &Server,
    fallback_db: &Path,
    via_env: bool,
    actor: &str,
    args: &[&str],
) -> std::process::Output {
    let mut cmd = Command::new(BIN);
    cmd.env("KOHERENT_URL", server.url())
        .env("KOHERENT_TOKEN", &server.token)
        .env("KOHERENT_DB", fallback_db)
        .env_remove("KOHERENT_ACTOR")
        .env_remove("KOHERENT_TOKEN_FILE")
        .arg("--json");
    if via_env {
        cmd.env("KOHERENT_ACTOR", actor);
    } else {
        cmd.args(["--actor", actor]);
    }
    cmd.args(args).output().unwrap()
}

#[test]
fn explicit_actor_mismatch_is_refused_without_server_write() {
    let tmp = TempDir::new().unwrap();
    let remote = tmp.path().join("remote/koherent.db");
    let fallback = tmp.path().join("fallback/koherent.db");
    let token = make_db(&remote, &seed_fixture); // token belongs to pierre-emil
    let server = start_server(&remote, free_port(), &token);

    for via_env in [false, true] {
        let out = run_remote_actor(
            &server,
            &fallback,
            via_env,
            "solveig",
            &["add", "Ska aldrig skapas"],
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(2),
            "mismatching actor (via_env={via_env}) must exit 2, stderr: {stderr}"
        );
        assert!(
            stderr.contains("solveig") && stderr.contains("pierre-emil"),
            "message should name both actors, got: {stderr}"
        );
        let out = run_remote_actor(&server, &fallback, via_env, "hermes", &["summary"]);
        assert_eq!(out.status.code(), Some(2), "summary as another actor");
    }
    // Nothing was written on the server and nothing locally.
    let cases = run_remote(&server, &fallback, &["cases", "--all"]);
    assert!(
        !cases.to_string().contains("Ska aldrig skapas"),
        "the refused `add` reached the server: {cases}"
    );
    assert!(
        !fallback.exists(),
        "a refused command created a local database"
    );
}

#[test]
fn explicit_actor_matching_token_works() {
    let tmp = TempDir::new().unwrap();
    let remote = tmp.path().join("remote/koherent.db");
    let fallback = tmp.path().join("fallback/koherent.db");
    let token = make_db(&remote, &seed_fixture);
    let server = start_server(&remote, free_port(), &token);

    for via_env in [false, true] {
        let out = run_remote_actor(&server, &fallback, via_env, "pierre-emil", &["summary"]);
        let v = parse_json(out, "summary with matching explicit actor");
        assert_eq!(v["actor_id"], "pierre-emil");
    }
    // The default (no explicit actor) must not trip the check either.
    let v = run_remote(&server, &fallback, &["summary"]);
    assert_eq!(v["actor_id"], "pierre-emil");
    assert!(!fallback.exists());
}

// ---------------------------------------------------------------------------
// koherent watch
// ---------------------------------------------------------------------------

/// A streaming `koherent watch` child, killed on drop.
struct Watcher {
    child: Child,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn_watcher(server: &Server, out_dir: &Path, fallback_db: &Path) -> Watcher {
    let child = Command::new(BIN)
        .env("KOHERENT_URL", server.url())
        .env("KOHERENT_TOKEN", &server.token)
        .env("KOHERENT_DB", fallback_db)
        .args(["watch", "--out-dir", out_dir.to_str().unwrap()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn koherent watch");
    Watcher { child }
}

/// Waits up to `timeout` for `path` to satisfy `pred`, returning the matching parsed JSON.
fn wait_for_bar(path: &Path, timeout: Duration, pred: impl Fn(&Value) -> bool) -> Option<Value> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(bytes) = std::fs::read(path)
            && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
            && pred(&v)
        {
            return Some(v);
        }
        if Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn now_case_id(bar: &Value) -> Option<&str> {
    bar.get("now_case")?.get("id")?.as_str()
}

#[test]
fn watch_once_reproduces_local_bar_snapshot_byte_for_byte() {
    let tmp = TempDir::new().unwrap();
    let remote = tmp.path().join("remote/koherent.db");
    let expected_dir = tmp.path().join("expected");
    let out_dir = tmp.path().join("out");
    let fallback = tmp.path().join("fallback/koherent.db");
    std::fs::create_dir_all(&expected_dir).unwrap();

    let token = make_db(&remote, &seed_fixture);

    // A set now-focus so the snapshot carries real content.
    let server = start_server(&remote, free_port(), &token);
    run_remote(&server, &fallback, &["now", "gamma"]);

    // Expected = exactly what the local writer produces for the same database state.
    let expected = {
        let expected_db = expected_dir.join("koherent.db");
        std::fs::copy(&remote, &expected_db).unwrap();
        let db = Database::open(&expected_db).unwrap();
        db.write_bar_snapshots().unwrap();
        std::fs::read(expected_dir.join("bar-pierre-emil.json")).unwrap()
    };

    let out = run_remote(
        &server,
        &fallback,
        &["watch", "--once", "--out-dir", out_dir.to_str().unwrap()],
    );
    assert_eq!(out["ok"], Value::Bool(true));
    assert_eq!(out["actor"], Value::String("pierre-emil".into()));

    let got = std::fs::read(out_dir.join("bar-pierre-emil.json")).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&got),
        String::from_utf8_lossy(&expected),
        "watch --once must reproduce the local bar-<actor>.json byte-for-byte"
    );
    assert!(
        out_dir.join("calendar-pierre-emil.ics").exists(),
        "watch --once must also write the ICS feed"
    );
}

#[test]
fn watch_reflects_api_change_within_2s_and_reconnects_after_restart() {
    let tmp = TempDir::new().unwrap();
    let remote = tmp.path().join("remote/koherent.db");
    let out_dir = tmp.path().join("out");
    let fallback = tmp.path().join("fallback/koherent.db");
    let bar = out_dir.join("bar-pierre-emil.json");

    let token = make_db(&remote, &seed_fixture);
    let port = free_port();
    let server = start_server(&remote, port, &token);

    let _watcher = spawn_watcher(&server, &out_dir, &fallback);

    // Initial snapshot appears. (The summary defaults now-focus to the top of the queue, so we
    // drive the focus to a case that differs from that default, then to a third case.)
    let initial = wait_for_bar(&bar, Duration::from_secs(10), |v| {
        v.get("now_case").is_some()
    })
    .expect("watcher never wrote the initial bar-<actor>.json");
    assert_ne!(
        now_case_id(&initial),
        Some("gamma"),
        "pick a first target that differs from the initial now-focus"
    );

    // A change through the API must reach the bar within 2 s (SSE + debounce).
    run_remote(&server, &fallback, &["now", "gamma"]);
    let updated = wait_for_bar(&bar, Duration::from_secs(2), |v| {
        now_case_id(v) == Some("gamma")
    })
    .expect("watcher did not reflect the API change within 2 s");
    assert_eq!(now_case_id(&updated), Some("gamma"));

    // Restart the server on the same port; the watcher must reconnect and re-sync a fresh change.
    drop(server);
    let server = start_server(&remote, port, &token);
    run_remote(&server, &fallback, &["now", "beta"]);
    let after = wait_for_bar(&bar, Duration::from_secs(20), |v| {
        now_case_id(v) == Some("beta")
    })
    .expect("watcher did not reconnect and re-sync after the server restarted");
    assert_eq!(now_case_id(&after), Some("beta"));
}

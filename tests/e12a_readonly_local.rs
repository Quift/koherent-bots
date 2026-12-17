//! E12a — local-mode `koherent map` and `koherent tidy scan` never write (contract §4.1, C1).
//!
//! Regression for the review finding: `main.rs` used to run `Database::open` + `ensure_actor`
//! before dispatching, so a read-only command created `-wal`/`-shm`, `bar-*.json`/`calendar-*.ics`,
//! inserted an actor row for an unknown `--actor`, created a missing database and failed on a
//! `chmod 0400` file. These tests are the builder's own (not under the locked TEST_PATHS).

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_koherent");

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("e12a-ro-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn listing(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

fn sha(path: &Path) -> String {
    let out = Command::new("sha256sum").arg(path).output().unwrap();
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .unwrap()
        .to_string()
}

fn run(db: &Path, actor: &str, args: &[&str]) -> Output {
    Command::new(BIN)
        .env_remove("KOHERENT_URL")
        .env_remove("KOHERENT_TOKEN")
        .env("HOME", db.parent().unwrap())
        .arg("--db")
        .arg(db)
        .arg("--actor")
        .arg(actor)
        .args(args)
        .output()
        .unwrap()
}

/// A migrated koherent.db (made by the normal read/write open) plus a kanban.db with one card,
/// both copied into a fresh directory and made 0400.
fn fixture(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let prep = tmp(&format!("{name}-prep"));
    let seed = prep.join("seed.db");
    let o = run(&seed, "pierre-emil", &["summary"]);
    assert!(
        o.status.success(),
        "seed: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    let dir = tmp(name);
    let db = dir.join("k.db");
    std::fs::copy(&seed, &db).unwrap();
    // `summary` leaves the file checkpointed; a stray sidecar would defeat the test.
    for side in ["-wal", "-shm"] {
        let p = PathBuf::from(format!("{}{side}", db.display()));
        assert!(!p.exists(), "unexpected sidecar {}", p.display());
    }
    let kb = dir.join("kb.db");
    let c = rusqlite::Connection::open(&kb).unwrap();
    c.execute_batch(
        "CREATE TABLE tasks (id TEXT PRIMARY KEY, title TEXT, body TEXT, assignee TEXT, status TEXT,
            tenant TEXT, workspace_kind TEXT, workspace_path TEXT, branch_name TEXT,
            idempotency_key TEXT, created_at INTEGER);
         CREATE TABLE task_links (parent_id TEXT NOT NULL, child_id TEXT NOT NULL);
         INSERT INTO tasks (id, title, body, assignee, status, tenant, created_at)
            VALUES ('t_ro', 'ro', 'Gate: none', 'builder', 'ready', 'koherent', 1);",
    )
    .unwrap();
    drop(c);
    for p in [&db, &kb] {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o400)).unwrap();
    }
    (dir, db, kb)
}

#[test]
fn map_on_0400_db_with_unknown_actor_writes_nothing() {
    let (dir, db, kb) = fixture("map");
    let before = (listing(&dir), sha(&db));
    let o = run(
        &db,
        "probe-agent",
        &["map", "t_ro", "--kanban-db", kb.to_str().unwrap()],
    );
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        !err.contains("readonly database"),
        "map tried to write: {err}"
    );
    assert_eq!(
        before,
        (listing(&dir), sha(&db)),
        "map changed the directory or the database"
    );
    let c = rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap();
    let n: i64 = c
        .query_row(
            "SELECT count(*) FROM actors WHERE id = 'probe-agent'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 0, "an actor row was inserted for an unknown --actor");
}

#[test]
fn tidy_scan_on_0400_db_with_unknown_actor_changes_only_out() {
    let (dir, db, kb) = fixture("tidy");
    let out = dir.join("out");
    let before = (listing(&dir), sha(&db));
    let o = run(
        &db,
        "probe-agent",
        &[
            "tidy",
            "scan",
            "--jobs",
            "org-backfill,case-link",
            "--kanban-db",
            kb.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
    );
    assert!(
        o.status.success(),
        "tidy scan failed on a 0400 db: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(sha(&db), before.1, "tidy scan changed koherent.db");
    let mut expected = before.0.clone();
    expected.push("out".into());
    expected.sort();
    assert_eq!(
        listing(&dir),
        expected,
        "tidy scan created other files than --out"
    );
}

#[test]
fn map_with_a_missing_db_creates_nothing() {
    let dir = tmp("missing");
    let db = dir.join("nope").join("none.db");
    let kb = dir.join("kb.db");
    let c = rusqlite::Connection::open(&kb).unwrap();
    c.execute_batch(
        "CREATE TABLE tasks (id TEXT PRIMARY KEY, title TEXT, body TEXT, tenant TEXT, status TEXT);
         INSERT INTO tasks VALUES ('t_ro','ro','','koherent','ready');",
    )
    .unwrap();
    drop(c);
    let before = listing(&dir);
    let o = run(
        &db,
        "pierre-emil",
        &["map", "t_ro", "--kanban-db", kb.to_str().unwrap()],
    );
    assert!(!o.status.success(), "a nonexistent --db must fail");
    assert!(
        !dir.join("nope").exists(),
        "the missing db's directory was created"
    );
    assert_eq!(listing(&dir), before);
}

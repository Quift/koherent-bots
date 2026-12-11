//! E10c — `scripts/e10c-split-db.py`: split a unified koherent.db into the server database and a
//! laptop `kanban.db` (cutover step 3b). Runs the real script (python3, stdlib only) on a freshly
//! built unified file.

use koherent::db::{Database, HERMES_TABLES};
use rusqlite::{Connection, params};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const SCRIPT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/e10c-split-db.py");

struct Split {
    tmp: TempDir,
}

impl Split {
    fn p(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    fn run(&self, extra_empty: bool) -> Output {
        let mut cmd = Command::new("python3");
        cmd.arg(SCRIPT)
            .arg(self.p("unified.db"))
            .arg("--server-out")
            .arg(self.p("out/server.db"))
            .arg("--kanban-out")
            .arg(self.p("out/kanban-pe.db"));
        if extra_empty {
            cmd.arg("--empty-kanban-out")
                .arg(self.p("out/kanban-sv.db"));
        }
        cmd.output().expect("python3 runs")
    }
}

/// A unified file the way P52 has it today: Koherent tables + Hermes tables in one database,
/// `tasks.case_id` a real foreign key into `cases`.
fn unified() -> Split {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("unified.db");
    drop(Database::open(&path).unwrap());
    let sql = Connection::open(&path).unwrap();
    sql.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    let ts = "2026-12-01T10:00:00+00:00";
    for (id, org) in [("c1", "koherent"), ("c2", "famille"), ("c3", "solveig")] {
        sql.execute(
            "INSERT INTO cases (id, title, status, priority, owner_id, assignee_id, visibility,
                                agent_state, org_id, hermes_task_id, body_md, created_at, updated_at)
             VALUES (?1, ?1, 'active', 'high', 'pierre-emil', 'hermes', 'shared', 'queued', ?2,
                     ?3, 'ÅÄÖ — brödtext', ?4, ?4)",
            params![id, org, format!("t_{id}"), ts],
        )
        .unwrap();
    }
    sql.execute(
        "INSERT INTO case_checklists (id, case_id, title, done, assignee_id, created_at, updated_at)
         VALUES ('chk', 'c1', 'Punkt', 0, 'pierre-emil', ?1, ?1)",
        params![ts],
    )
    .unwrap();
    for (id, case) in [
        ("t_c1", Some("c1")),
        ("t_c2", Some("c2")),
        ("t_c3", Some("c3")),
        ("t_free", None),
    ] {
        sql.execute(
            "INSERT INTO tasks (id, title, body, assignee, status, created_at, idempotency_key, case_id, result)
             VALUES (?1, ?2, 'body', 'builder', 'done', 1796997183, ?3, ?4, 'klart')",
            params![
                id,
                format!("Kort {id}"),
                case.map(|c| format!("koherent:{c}")),
                case
            ],
        )
        .unwrap();
    }
    sql.execute(
        "INSERT INTO task_links (parent_id, child_id) VALUES ('t_c1', 't_c2')",
        [],
    )
    .unwrap();
    for i in 0..5 {
        sql.execute(
            "INSERT INTO task_events (task_id, kind, payload, created_at) VALUES ('t_c1', 'created', ?1, ?2)",
            params![format!("{{\"n\":{i}}}"), 1796997183 + i],
        )
        .unwrap();
        sql.execute(
            "INSERT INTO task_comments (task_id, author, body, created_at) VALUES ('t_c1', 'builder', ?1, ?2)",
            params![format!("Kommentar {i}"), 1796997183 + i],
        )
        .unwrap();
    }
    sql.execute(
        "INSERT INTO task_runs (task_id, profile, status, started_at) VALUES ('t_c1', 'builder', 'done', 1796997183)",
        [],
    )
    .unwrap();
    // A deleted trailing row: AUTOINCREMENT remembers the high-water mark.
    sql.execute("DELETE FROM task_events WHERE id = 5", [])
        .unwrap();
    assert!(
        sql.query_row("PRAGMA foreign_key_check", [], |_| Ok(()))
            .is_err(),
        "fixture must start with a clean foreign_key_check"
    );
    drop(sql);
    assert!(
        !path.with_extension("db-wal").exists(),
        "fixture must be a checkpointed single file"
    );
    Split { tmp }
}

fn counts(path: &Path) -> Vec<(String, i64)> {
    let sql = Connection::open(path).unwrap();
    let names: Vec<String> = sql
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    names
        .into_iter()
        .map(|t| {
            let n: i64 = sql
                .query_row(&format!("SELECT COUNT(*) FROM \"{t}\""), [], |r| r.get(0))
                .unwrap();
            (t, n)
        })
        .collect()
}

fn fk_rows(path: &Path) -> usize {
    let sql = Connection::open(path).unwrap();
    let mut stmt = sql.prepare("PRAGMA foreign_key_check").unwrap();
    stmt.query_map([], |_| Ok(())).unwrap().count()
}

fn hash_tree(dir: &Path) -> Vec<(String, String)> {
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            let bytes = std::fs::read(e.path()).unwrap();
            (
                e.file_name().to_string_lossy().to_string(),
                blake3::hash(&bytes).to_hex().to_string(),
            )
        })
        .collect();
    v.sort();
    v
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn split_moves_every_row_once_and_a_second_run_changes_nothing() {
    let s = unified();
    let before = counts(&s.p("unified.db"));
    let before_sum: i64 = before.iter().map(|(_, n)| n).sum();
    assert!(before_sum > 20, "fixture has rows: {before:?}");

    let out = s.run(true);
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("result: created"), "{}", text(&out));

    // Every table lands on exactly one side; the row sum is unchanged.
    let server = counts(&s.p("out/server.db"));
    let kanban = counts(&s.p("out/kanban-pe.db"));
    let server_names: Vec<_> = server.iter().map(|(t, _)| t.as_str()).collect();
    let kanban_names: Vec<_> = kanban.iter().map(|(t, _)| t.as_str()).collect();
    assert!(
        HERMES_TABLES
            .iter()
            .all(|t| kanban_names.contains(t) && !server_names.contains(t))
    );
    assert_eq!(kanban_names.len(), HERMES_TABLES.len());
    for (t, n) in &before {
        let after = server
            .iter()
            .chain(kanban.iter())
            .find(|(x, _)| x == t)
            .map(|(_, n)| *n);
        assert_eq!(after, Some(*n), "table {t}");
    }
    let after_sum: i64 = server.iter().chain(kanban.iter()).map(|(_, n)| n).sum();
    assert_eq!(after_sum, before_sum);

    // Foreign keys are clean in both files (tasks.case_id no longer points at a missing table).
    assert_eq!(fk_rows(&s.p("out/server.db")), 0);
    assert_eq!(fk_rows(&s.p("out/kanban-pe.db")), 0);
    {
        let sql = Connection::open(s.p("out/kanban-pe.db")).unwrap();
        let ddl: String = sql
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name='tasks'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            !ddl.contains("REFERENCES"),
            "tasks must not reference cases/documents: {ddl}"
        );
        // ids and idempotency keys are the source's own.
        let keys: Vec<String> = sql
            .prepare(
                "SELECT idempotency_key FROM tasks WHERE idempotency_key IS NOT NULL ORDER BY id",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(keys, ["koherent:c1", "koherent:c2", "koherent:c3"]);
        // AUTOINCREMENT high-water mark survives: the next event id is 6, not 5.
        sql.execute(
            "INSERT INTO task_events (task_id, kind, created_at) VALUES ('t_c1', 'x', 1)",
            [],
        )
        .unwrap();
        let next: i64 = sql
            .query_row("SELECT MAX(id) FROM task_events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(next, 6);
        sql.execute("DELETE FROM task_events WHERE kind = 'x'", [])
            .unwrap();
        // The Solveig-side file is the same schema, empty.
        let empty = counts(&s.p("out/kanban-sv.db"));
        assert!(empty.iter().all(|(_, n)| *n == 0) && empty.len() == HERMES_TABLES.len());
    }
    // The server file opens with the server's own opener and still has no Hermes tables.
    let db = Database::open_server(&s.p("out/server.db")).unwrap();
    assert!(!db.has_hermes_tables());
    drop(db);
    // (the check above and the AUTOINCREMENT probe wrote to the outputs: rebuild the tree)
    std::fs::remove_dir_all(s.p("out")).unwrap();
    assert!(s.run(true).status.success());

    // Second run: no write at all (byte-identical files, no stray files), result `unchanged`.
    let tree = hash_tree(&s.p("out"));
    let mtimes: Vec<_> = std::fs::read_dir(s.p("out"))
        .unwrap()
        .map(|e| e.unwrap().metadata().unwrap().modified().unwrap())
        .collect();
    let again = s.run(true);
    assert!(again.status.success(), "{}", text(&again));
    assert!(
        text(&again).contains("result: unchanged"),
        "{}",
        text(&again)
    );
    assert_eq!(hash_tree(&s.p("out")), tree);
    let mtimes_after: Vec<_> = std::fs::read_dir(s.p("out"))
        .unwrap()
        .map(|e| e.unwrap().metadata().unwrap().modified().unwrap())
        .collect();
    assert_eq!(mtimes, mtimes_after);
    assert_eq!(tree.len(), 3, "no temp files left behind");
}

#[test]
fn split_refuses_to_overwrite_and_never_writes_on_failure() {
    let s = unified();
    assert!(s.run(false).status.success());
    // A changed output is refused, not repaired.
    {
        let sql = Connection::open(s.p("out/kanban-pe.db")).unwrap();
        sql.execute("UPDATE tasks SET title = 'ändrad' WHERE id = 't_c1'", [])
            .unwrap();
    }
    let tree = hash_tree(&s.p("out"));
    let out = s.run(false);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        text(&out).contains("differs from the source"),
        "{}",
        text(&out)
    );
    assert_eq!(hash_tree(&s.p("out")), tree);

    // Half-existing outputs are refused too.
    std::fs::remove_file(s.p("out/server.db")).unwrap();
    let out = s.run(false);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(text(&out).contains("refusing to overwrite"));

    // A live WAL source is refused (must be a .backup copy), and nothing is written.
    let s2 = unified();
    let live = Connection::open(s2.p("unified.db")).unwrap();
    live.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
    live.execute("UPDATE cases SET title = 'ny' WHERE id = 'c1'", [])
        .unwrap();
    assert!(s2.p("unified.db-wal").metadata().unwrap().len() > 0);
    let out = s2.run(false);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(text(&out).contains("live WAL"));
    assert!(!s2.p("out").exists());
    drop(live);

    // An already split file (no Hermes tables) is not a valid source.
    let s3 = unified();
    assert!(s3.run(false).status.success());
    let out = Command::new("python3")
        .arg(SCRIPT)
        .arg(s3.p("out/server.db"))
        .arg("--server-out")
        .arg(s3.p("o2/server.db"))
        .arg("--kanban-out")
        .arg(s3.p("o2/kanban.db"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(!s3.p("o2").join("server.db").exists());
}

//! E9a — priority queue (contracts/e9-prio-queue.md).

use chrono::{DateTime, Local, TimeZone};
use koherent::db::Database;
use koherent::models::Actor;
use koherent::queue::{
    Lane, QueueFilter, QueueState, StateFilter, UndependTarget, derive_state, parse_ymd,
};
use koherent::vault::import_vault;
use rusqlite::{Connection, params};
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

struct Fixture {
    _tmp: TempDir,
    db: Database,
    sql: Connection,
    pe: Actor,
}

fn fixture() -> Fixture {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("koherent.db");
    let db = Database::open(&path).unwrap();
    let sql = Connection::open(&path).unwrap();
    sql.execute_batch("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")
        .unwrap();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    Fixture {
        _tmp: tmp,
        db,
        sql,
        pe,
    }
}

fn noon(y: i32, m: u32, d: u32) -> DateTime<Local> {
    Local.with_ymd_and_hms(y, m, d, 12, 0, 0).unwrap()
}

impl Fixture {
    fn project(&self, id: &str, org: Option<&str>, status: &str) {
        self.sql
            .execute(
                "INSERT INTO projects (id, title, status, owner_id, org_id, created_at, updated_at)
                 VALUES (?1, ?1, ?2, 'pierre-emil', ?3, '2026-12-01', '2026-12-01')",
                params![id, status, org],
            )
            .unwrap();
    }

    /// Case with explicit project/org/priority/created_at. Status defaults to active.
    fn case(
        &self,
        id: &str,
        project: Option<&str>,
        org: Option<&str>,
        priority: &str,
        created: &str,
    ) {
        self.case_status(id, project, org, priority, created, "active");
    }

    fn case_status(
        &self,
        id: &str,
        project: Option<&str>,
        org: Option<&str>,
        priority: &str,
        created: &str,
        status: &str,
    ) {
        self.sql
            .execute(
                "INSERT INTO cases (id, project_id, title, status, priority, owner_id, assignee_id,
                                    org_id, created_at, updated_at)
                 VALUES (?1, ?2, ?1, ?3, ?4, 'pierre-emil', 'pierre-emil', ?5, ?6, ?6)",
                params![id, project, status, priority, org, created],
            )
            .unwrap();
    }

    fn set(&self, sql: &str, id: &str) {
        self.sql.execute(sql, params![id]).unwrap();
    }

    fn ids(&self, filter: &QueueFilter, now: DateTime<Local>) -> Vec<String> {
        self.db
            .queue_at(&self.pe, filter, now)
            .unwrap()
            .items
            .into_iter()
            .map(|i| i.id)
            .collect()
    }

    fn event_kinds(&self, id: &str) -> Vec<String> {
        let mut stmt = self
            .sql
            .prepare("SELECT event_kind FROM events WHERE entity_id = ?1 ORDER BY id")
            .unwrap();
        stmt.query_map(params![id], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    fn rank_of(&self, table: &str, id: &str) -> Option<i64> {
        self.sql
            .query_row(
                &format!("SELECT rank FROM {table} WHERE id = ?1"),
                params![id],
                |r| r.get(0),
            )
            .unwrap()
    }
}

const ALL: QueueFilter = QueueFilter {
    lane: None,
    state: StateFilter::All,
    limit: None,
};

// ---------------------------------------------------------------------------
// 1. Migration: additive + idempotent
// ---------------------------------------------------------------------------

#[test]
fn migration_is_additive_and_can_run_twice() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("koherent.db");
    {
        let db = Database::open(&path).unwrap();
        drop(db);
        // Rewind to the pre-E9a schema and put one row of data in it.
        let c = Connection::open(&path).unwrap();
        c.execute_batch(
            "
            PRAGMA foreign_keys = ON;
            DROP INDEX idx_cases_rank;
            DROP TABLE case_deps;
            ALTER TABLE cases DROP COLUMN rank;
            ALTER TABLE cases DROP COLUMN not_before;
            ALTER TABLE cases DROP COLUMN waiting_on;
            ALTER TABLE cases DROP COLUMN waiting_since;
            ALTER TABLE projects DROP COLUMN rank;
            INSERT INTO cases (id, title, status, priority, owner_id, assignee_id, due_at, created_at, updated_at)
            VALUES ('old-1', 'Gammalt ärende', 'waiting', 'high', 'pierre-emil', 'pierre-emil',
                    '2026-12-24', '2026-11-01', '2026-11-02');
            ",
        )
        .unwrap();
    }

    for round in 1..=2 {
        let db = Database::open(&path).unwrap_or_else(|e| panic!("open #{round} failed: {e:#}"));
        let pe = db.get_actor("pierre-emil").unwrap().unwrap();
        let c = db.get_case(&pe, "old-1").unwrap();
        assert_eq!(
            c.status.as_str(),
            "waiting",
            "status untouched (round {round})"
        );
        assert_eq!(c.due_at.as_deref(), Some("2026-12-24"), "dates untouched");
        assert_eq!(c.created_at, "2026-11-01");
        assert!(c.rank.is_none() && c.not_before.is_none() && c.waiting_on.is_none());
    }

    let c = Connection::open(&path).unwrap();
    let cols = |table: &str| -> Vec<String> {
        c.prepare(&format!("PRAGMA table_info({table})"))
            .unwrap()
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    let case_cols = cols("cases");
    for col in ["rank", "not_before", "waiting_on", "waiting_since"] {
        assert_eq!(
            case_cols.iter().filter(|x| *x == col).count(),
            1,
            "cases.{col} exactly once"
        );
    }
    assert!(cols("projects").contains(&"rank".to_string()));
    assert_eq!(
        cols("case_deps"),
        vec!["case_id", "depends_on_case_id", "created_at"]
    );
    let fk_violations: i64 = c
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(fk_violations, 0);
}

// ---------------------------------------------------------------------------
// 2. The three states
// ---------------------------------------------------------------------------

#[test]
fn every_open_case_is_in_exactly_one_state() {
    let f = fixture();
    let now = noon(2026, 12, 10);
    f.case("ready", None, Some("koherent"), "medium", "2026-12-01");
    f.case(
        "sched-future",
        None,
        Some("koherent"),
        "medium",
        "2026-12-01",
    );
    f.case("sched-past", None, Some("koherent"), "medium", "2026-12-01");
    f.case(
        "sched-today",
        None,
        Some("koherent"),
        "medium",
        "2026-12-01",
    );
    f.case("blocker", None, Some("koherent"), "medium", "2026-12-01");
    f.case("dep-open", None, Some("koherent"), "medium", "2026-12-01");
    f.case("dep-closed", None, Some("koherent"), "medium", "2026-12-01");
    f.case_status(
        "done",
        None,
        Some("koherent"),
        "medium",
        "2026-12-01",
        "closed",
    );
    f.case("person", None, Some("koherent"), "medium", "2026-12-01");
    f.case(
        "sched-and-dep",
        None,
        Some("koherent"),
        "medium",
        "2026-12-01",
    );
    f.case(
        "sched-deadline-48h",
        None,
        Some("koherent"),
        "medium",
        "2026-12-01",
    );
    f.case(
        "sched-deadline-far",
        None,
        Some("koherent"),
        "medium",
        "2026-12-01",
    );
    f.case(
        "dep-deadline-48h",
        None,
        Some("koherent"),
        "medium",
        "2026-12-01",
    );
    f.case_status(
        "parked-one",
        None,
        Some("koherent"),
        "medium",
        "2026-12-01",
        "parked",
    );
    f.case_status(
        "waiting-one",
        None,
        Some("koherent"),
        "medium",
        "2026-12-01",
        "waiting",
    );
    f.case_status(
        "blocked-one",
        None,
        Some("koherent"),
        "medium",
        "2026-12-01",
        "blocked",
    );

    let pe = &f.pe;
    f.db.schedule_case(pe, "sched-future", "2026-12-11")
        .unwrap();
    f.db.schedule_case(pe, "sched-past", "2026-12-09").unwrap();
    f.db.schedule_case(pe, "sched-today", "2026-12-10").unwrap();
    f.db.add_case_dependency(pe, "dep-open", "blocker").unwrap();
    f.db.add_case_dependency(pe, "dep-closed", "done").unwrap();
    f.db.add_person_dependency(pe, "person", "Anna Berg")
        .unwrap();
    f.db.schedule_case(pe, "sched-and-dep", "2027-03-01")
        .unwrap();
    f.db.add_case_dependency(pe, "sched-and-dep", "blocker")
        .unwrap();
    f.db.schedule_case(pe, "sched-deadline-48h", "2027-03-01")
        .unwrap();
    f.set(
        "UPDATE cases SET due_at = '2026-12-12' WHERE id = ?1",
        "sched-deadline-48h",
    );
    f.db.schedule_case(pe, "sched-deadline-far", "2027-03-01")
        .unwrap();
    f.set(
        "UPDATE cases SET due_at = '2026-12-24' WHERE id = ?1",
        "sched-deadline-far",
    );
    f.db.add_person_dependency(pe, "dep-deadline-48h", "anna")
        .unwrap();
    f.set(
        "UPDATE cases SET due_at = '2026-12-12' WHERE id = ?1",
        "dep-deadline-48h",
    );

    let rep = f.db.queue_at(pe, &ALL, now).unwrap();
    let state_of = |id: &str| rep.items.iter().find(|i| i.id == id).map(|i| i.state);
    let expect = [
        ("ready", QueueState::Redo),
        ("sched-future", QueueState::Schemalagt),
        ("sched-past", QueueState::Redo),
        ("sched-today", QueueState::Redo),
        ("blocker", QueueState::Redo),
        ("dep-open", QueueState::Beroende),
        ("dep-closed", QueueState::Redo),
        ("person", QueueState::Beroende),
        ("sched-and-dep", QueueState::Beroende),
        ("sched-deadline-48h", QueueState::Redo),
        ("sched-deadline-far", QueueState::Schemalagt),
        ("dep-deadline-48h", QueueState::Beroende),
        ("waiting-one", QueueState::Redo),
        ("blocked-one", QueueState::Redo),
    ];
    for (id, st) in expect {
        assert_eq!(state_of(id), Some(st), "state of {id}");
    }
    assert_eq!(state_of("done"), None, "closed is in no state");
    assert_eq!(state_of("parked-one"), None, "parked is in no state");
    assert_eq!(
        rep.items.len(),
        expect.len(),
        "every open case appears exactly once"
    );

    let flags = |id: &str| rep.items.iter().find(|i| i.id == id).unwrap().flags.clone();
    assert!(flags("sched-deadline-48h").contains(&"vaknad_av_deadline".to_string()));
    assert!(flags("sched-deadline-far").contains(&"deadline".to_string()));
    assert!(!flags("sched-deadline-far").contains(&"deadline_72h".to_string()));
    assert!(flags("dep-deadline-48h").contains(&"deadline_blockerad".to_string()));
    assert!(!flags("ready").contains(&"org_saknas".to_string()));

    // counts add up to the open total and are independent of --state / --limit
    let total = rep.counts["total"];
    assert_eq!(total.total(), expect.len());
    let only_ready =
        f.db.queue_at(
            pe,
            &QueueFilter {
                limit: Some(1),
                ..QueueFilter::default()
            },
            now,
        )
        .unwrap();
    assert_eq!(only_ready.items.len(), 1);
    assert_eq!(only_ready.counts["total"], total);

    // closing the blocker moves dep-open to redo (state is derived, never stored)
    f.db.close_case(pe, "blocker", "klart").unwrap();
    let rep = f.db.queue_at(pe, &ALL, now).unwrap();
    assert_eq!(
        rep.items.iter().find(|i| i.id == "dep-open").unwrap().state,
        QueueState::Redo
    );
    // ... while sched-and-dep is still scheduled once its dependency is gone
    assert_eq!(
        rep.items
            .iter()
            .find(|i| i.id == "sched-and-dep")
            .unwrap()
            .state,
        QueueState::Schemalagt
    );
}

#[test]
fn derive_state_is_pure_and_deterministic() {
    let now = noon(2026, 12, 10);
    assert_eq!(
        derive_state(now, Some("2026-12-11"), None, false, None).0,
        QueueState::Schemalagt
    );
    assert_eq!(
        derive_state(now, Some("2026-12-10"), None, false, None).0,
        QueueState::Redo
    );
    assert!(parse_ymd("2026-12-11").is_some() && parse_ymd("i morgon").is_none());
}

// ---------------------------------------------------------------------------
// 3. Lanes and queue order
// ---------------------------------------------------------------------------

#[test]
fn lanes_come_from_org_bucket_and_missing_org_is_flagged() {
    let f = fixture();
    let now = noon(2026, 12, 10);
    f.case("work", None, Some("koherent"), "medium", "2026-12-01");
    f.case("life", None, Some("famille"), "medium", "2026-12-01");
    f.case("nowhere", None, None, "medium", "2026-12-01");
    f.project("p-life", Some("pierre-emil"), "active");
    f.case("via-project", Some("p-life"), None, "medium", "2026-12-01");

    let rep = f.db.queue_at(&f.pe, &ALL, now).unwrap();
    let get = |id: &str| rep.items.iter().find(|i| i.id == id).unwrap();
    assert_eq!(get("work").lane, Lane::Arbete);
    assert_eq!(get("life").lane, Lane::Liv);
    assert_eq!(get("nowhere").lane, Lane::Arbete);
    assert!(get("nowhere").flags.contains(&"org_saknas".to_string()));
    assert!(!get("work").flags.contains(&"org_saknas".to_string()));
    assert_eq!(
        get("via-project").lane,
        Lane::Liv,
        "lane falls back to the project's org"
    );
    assert!(!get("via-project").flags.contains(&"org_saknas".to_string()));
    assert_eq!(rep.counts["arbete"].redo, 2);
    assert_eq!(rep.counts["liv"].redo, 2);

    let liv = f.ids(
        &QueueFilter {
            lane: Some(Lane::Liv),
            ..QueueFilter::default()
        },
        now,
    );
    assert_eq!(liv.len(), 2);
    assert!(!liv.contains(&"work".to_string()));
}

#[test]
fn queue_order_is_project_rank_case_rank_priority_created_at() {
    let f = fixture();
    let now = noon(2026, 12, 10);
    f.project("p-first", Some("koherent"), "active");
    f.project("p-second", Some("koherent"), "active");
    f.project("p-unranked", Some("koherent"), "active");
    f.set("UPDATE projects SET rank = 2 WHERE id = ?1", "p-second");
    f.set("UPDATE projects SET rank = 1 WHERE id = ?1", "p-first");

    // p-first: case rank beats priority
    f.case(
        "first-rank2-critical",
        Some("p-first"),
        Some("koherent"),
        "critical",
        "2026-12-01",
    );
    f.case(
        "first-rank1-low",
        Some("p-first"),
        Some("koherent"),
        "low",
        "2026-12-05",
    );
    f.case(
        "first-unranked-critical",
        Some("p-first"),
        Some("koherent"),
        "critical",
        "2026-12-01",
    );
    f.set(
        "UPDATE cases SET rank = 2 WHERE id = ?1",
        "first-rank2-critical",
    );
    f.set("UPDATE cases SET rank = 1 WHERE id = ?1", "first-rank1-low");
    // p-second: priority then created_at among unranked
    f.case(
        "second-high-new",
        Some("p-second"),
        Some("koherent"),
        "high",
        "2026-12-08",
    );
    f.case(
        "second-high-old",
        Some("p-second"),
        Some("koherent"),
        "high",
        "2026-12-02",
    );
    f.case(
        "second-medium",
        Some("p-second"),
        Some("koherent"),
        "medium",
        "2026-11-01",
    );
    // unranked project and projectless cases sort last (project rank NULL)
    f.case("loose-ranked", None, Some("koherent"), "low", "2026-12-01");
    f.set("UPDATE cases SET rank = 1 WHERE id = ?1", "loose-ranked");
    f.case(
        "loose-critical",
        None,
        Some("koherent"),
        "critical",
        "2026-12-01",
    );
    f.case(
        "unranked-project-case",
        Some("p-unranked"),
        Some("koherent"),
        "medium",
        "2026-12-01",
    );
    // due_at must not influence order
    f.case(
        "due-soon-low",
        Some("p-second"),
        Some("koherent"),
        "low",
        "2026-12-09",
    );
    f.set(
        "UPDATE cases SET due_at = '2026-12-11' WHERE id = ?1",
        "due-soon-low",
    );

    let order = f.ids(&QueueFilter::default(), now);
    assert_eq!(
        order,
        vec![
            "first-rank1-low",
            "first-rank2-critical",
            "first-unranked-critical",
            "second-high-old",
            "second-high-new",
            "second-medium",
            "due-soon-low",
            "loose-ranked",
            "loose-critical",
            "unranked-project-case",
        ]
    );
    let rep = f.db.queue_at(&f.pe, &QueueFilter::default(), now).unwrap();
    let positions: Vec<usize> = rep.items.iter().map(|i| i.position.unwrap()).collect();
    assert_eq!(positions, (1..=10).collect::<Vec<_>>());
}

// ---------------------------------------------------------------------------
// 4. rank renumbers densely
// ---------------------------------------------------------------------------

#[test]
fn rank_move_renumbers_densely_and_leaves_unranked_alone() {
    let f = fixture();
    f.project("p", Some("koherent"), "active");
    for (i, id) in ["c1", "c2", "c3", "c4", "c5"].iter().enumerate() {
        f.case(
            id,
            Some("p"),
            Some("koherent"),
            "medium",
            &format!("2026-12-0{}", i + 1),
        );
    }
    f.case_status(
        "closed-ranked",
        Some("p"),
        Some("koherent"),
        "medium",
        "2026-11-01",
        "closed",
    );
    f.set("UPDATE cases SET rank = 1 WHERE id = ?1", "closed-ranked");
    f.case(
        "other-project",
        None,
        Some("koherent"),
        "medium",
        "2026-12-01",
    );

    let pe = &f.pe;
    for (id, pos) in [("c1", 1), ("c2", 2), ("c3", 3), ("c4", 4)] {
        f.db.rank_case(pe, id, pos).unwrap();
    }
    let ranks = |f: &Fixture| -> Vec<Option<i64>> {
        ["c1", "c2", "c3", "c4", "c5"]
            .iter()
            .map(|id| f.rank_of("cases", id))
            .collect()
    };
    assert_eq!(ranks(&f), vec![Some(1), Some(2), Some(3), Some(4), None]);

    // c4 -> 1: the rest shifts down, still dense
    let out = f.db.rank_case(pe, "c4", 1).unwrap();
    assert!(out.changed);
    assert_eq!((out.from, out.to), (Some(4), 1));
    assert_eq!(ranks(&f), vec![Some(2), Some(3), Some(4), Some(1), None]);

    // c4 -> 3 ("up" from 1): c1, c2 close the gap
    f.db.rank_case(pe, "c4", 3).unwrap();
    assert_eq!(ranks(&f), vec![Some(1), Some(2), Some(4), Some(3), None]);
    let mut dense: Vec<i64> = ranks(&f).into_iter().flatten().collect();
    dense.sort();
    assert_eq!(dense, vec![1, 2, 3, 4]);

    // unranked c5 joins at an out-of-range position -> clamped to the end
    let out = f.db.rank_case(pe, "c5", 99).unwrap();
    assert_eq!(out.to, 5);
    // moving to the position it already has is a no-op without an event
    let before = f.event_kinds("c5").len();
    let out = f.db.rank_case(pe, "c5", 5).unwrap();
    assert!(!out.changed);
    assert_eq!(f.event_kinds("c5").len(), before);

    // untouched: closed case and a case in another group
    assert_eq!(f.rank_of("cases", "closed-ranked"), Some(1));
    assert_eq!(f.rank_of("cases", "other-project"), None);

    // events carry the renumbering
    let kinds = f.event_kinds("c4");
    assert!(kinds.iter().filter(|k| *k == "case.ranked").count() >= 3);
    let payload: String = f
        .sql
        .query_row(
            "SELECT payload_json FROM events WHERE entity_id = 'c4' AND event_kind = 'case.ranked' ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(v["to"], 3);
    assert!(v["renumbered"].as_array().is_some_and(|a| !a.is_empty()));

    // position 0 and closed cases are rejected
    assert!(f.db.rank_case(pe, "c1", 0).is_err());
    assert!(f.db.rank_case(pe, "closed-ranked", 1).is_err());
}

#[test]
fn rank_case_without_project_is_scoped_to_its_lane() {
    let f = fixture();
    f.case("w1", None, Some("koherent"), "medium", "2026-12-01");
    f.case("w2", None, Some("koherent"), "medium", "2026-12-02");
    f.case("l1", None, Some("famille"), "medium", "2026-12-01");
    let pe = &f.pe;
    f.db.rank_case(pe, "w1", 1).unwrap();
    f.db.rank_case(pe, "l1", 1).unwrap();
    f.db.rank_case(pe, "w2", 1).unwrap();
    assert_eq!(f.rank_of("cases", "w2"), Some(1));
    assert_eq!(f.rank_of("cases", "w1"), Some(2));
    assert_eq!(
        f.rank_of("cases", "l1"),
        Some(1),
        "other lane is a separate group"
    );
}

#[test]
fn rank_project_is_human_only_and_scoped_to_lane() {
    let f = fixture();
    f.project("pa", Some("koherent"), "active");
    f.project("pb", Some("merlinstruction"), "active");
    f.project("pc", Some("koherent"), "active");
    f.project("pl", Some("famille"), "active");
    f.project("closed-p", Some("koherent"), "closed");
    let pe = &f.pe;
    f.db.rank_project(pe, "pa", 1).unwrap();
    f.db.rank_project(pe, "pb", 2).unwrap();
    f.db.rank_project(pe, "pc", 1).unwrap();
    f.db.rank_project(pe, "pl", 1).unwrap();
    assert_eq!(f.rank_of("projects", "pc"), Some(1));
    assert_eq!(f.rank_of("projects", "pa"), Some(2));
    assert_eq!(f.rank_of("projects", "pb"), Some(3));
    assert_eq!(f.rank_of("projects", "pl"), Some(1));
    assert!(f.event_kinds("pc").contains(&"project.ranked".to_string()));

    let hermes = f.db.get_actor("hermes").unwrap().unwrap();
    let err = f.db.rank_project(&hermes, "pa", 1).unwrap_err();
    assert!(err.to_string().contains("only a human"), "{err}");
    assert!(f.db.rank_project(pe, "closed-p", 1).is_err());
    assert!(f.db.rank_project(pe, "nope", 1).is_err());
}

// ---------------------------------------------------------------------------
// 5. Dependencies and the cycle check
// ---------------------------------------------------------------------------

#[test]
fn dependency_cycles_are_rejected() {
    let f = fixture();
    for id in ["a", "b", "c", "d"] {
        f.case(id, None, Some("koherent"), "medium", "2026-12-01");
    }
    let pe = &f.pe;
    assert!(f.db.add_case_dependency(pe, "a", "b").unwrap());
    assert!(f.db.add_case_dependency(pe, "b", "c").unwrap());
    assert!(
        !f.db.add_case_dependency(pe, "a", "b").unwrap(),
        "duplicate is a no-op"
    );

    let e =
        f.db.add_case_dependency(pe, "c", "a")
            .unwrap_err()
            .to_string();
    assert!(e.contains("cycle"), "{e}");
    assert!(
        f.db.add_case_dependency(pe, "b", "a").is_err(),
        "direct 2-cycle"
    );
    assert!(
        f.db.add_case_dependency(pe, "a", "a").is_err(),
        "self dependency"
    );
    assert!(f.db.add_case_dependency(pe, "a", "missing").is_err());
    // a diamond is not a cycle
    f.db.add_case_dependency(pe, "a", "c").unwrap();
    f.db.add_case_dependency(pe, "d", "a").unwrap();
    // the rejected edges were not written
    let edges: i64 = f
        .sql
        .query_row("SELECT COUNT(*) FROM case_deps", [], |r| r.get(0))
        .unwrap();
    assert_eq!(edges, 4);

    // d -> a -> b: closing b does not hide the chain, a cycle through a closed case is still a cycle
    assert!(f.db.add_case_dependency(pe, "b", "d").is_err());
    f.db.close_case(pe, "b", "x").unwrap();
    assert!(f.db.add_case_dependency(pe, "c", "a").is_err());
    // a closed case cannot get new dependencies
    assert!(f.db.add_case_dependency(pe, "b", "d").is_err());

    // undepend
    f.db.remove_dependency(pe, "a", &UndependTarget::Case("b".into()))
        .unwrap();
    assert!(
        f.db.remove_dependency(pe, "a", &UndependTarget::Case("b".into()))
            .is_err(),
        "removing a missing dependency is an error"
    );
    f.db.add_person_dependency(pe, "a", "Anna Berg").unwrap();
    assert!(!f.db.add_person_dependency(pe, "a", "anna-berg").unwrap());
    let waiting_since: Option<String> = f
        .sql
        .query_row("SELECT waiting_since FROM cases WHERE id = 'a'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(waiting_since.is_some());
    f.db.remove_dependency(pe, "a", &UndependTarget::Person)
        .unwrap();
    assert!(
        f.db.remove_dependency(pe, "a", &UndependTarget::Person)
            .is_err()
    );
    let (w, ws): (Option<String>, Option<String>) = f
        .sql
        .query_row(
            "SELECT waiting_on, waiting_since FROM cases WHERE id = 'a'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(w.is_none() && ws.is_none());
    f.db.add_person_dependency(pe, "d", "bo").unwrap();
    f.db.remove_dependency(pe, "d", &UndependTarget::All)
        .unwrap();
    assert!(
        f.db.remove_dependency(pe, "d", &UndependTarget::All)
            .is_err()
    );

    let kinds = f.event_kinds("a");
    assert!(kinds.contains(&"case.dependency_added".to_string()));
    assert!(kinds.contains(&"case.dependency_removed".to_string()));
    // the rejected a->a / c->a attempts produced no events
    assert_eq!(
        f.event_kinds("c")
            .iter()
            .filter(|k| *k == "case.dependency_added")
            .count(),
        0
    );
}

#[test]
fn deleting_a_case_cascades_its_dependency_rows() {
    let f = fixture();
    f.case("a", None, Some("koherent"), "medium", "2026-12-01");
    f.case("b", None, Some("koherent"), "medium", "2026-12-01");
    f.db.add_case_dependency(&f.pe, "a", "b").unwrap();
    f.sql
        .execute("DELETE FROM cases WHERE id = 'b'", [])
        .unwrap();
    let n: i64 = f
        .sql
        .query_row("SELECT COUNT(*) FROM case_deps", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}

#[test]
fn schedule_validates_dates_and_emits_events() {
    let f = fixture();
    f.case("a", None, Some("koherent"), "medium", "2026-12-01");
    let pe = &f.pe;
    assert!(f.db.schedule_case(pe, "a", "imorgon").is_err());
    assert!(f.db.schedule_case(pe, "a", "2026-13-01").is_err());
    assert!(f.db.schedule_case(pe, "a", "2027-01-15").unwrap());
    assert!(
        !f.db.schedule_case(pe, "a", "2027-01-15").unwrap(),
        "same date: no change"
    );
    f.db.unschedule_case(pe, "a").unwrap();
    assert!(f.db.unschedule_case(pe, "a").is_err());
    assert_eq!(
        f.event_kinds("a")
            .iter()
            .filter(|k| *k == "case.scheduled")
            .count(),
        2,
        "set + clear, nothing for the no-ops"
    );
}

// ---------------------------------------------------------------------------
// 6. next, summary
// ---------------------------------------------------------------------------

#[test]
fn next_claims_in_queue_order_and_only_ready_cases() {
    let f = fixture();
    let hermes = f.db.get_actor("hermes").unwrap().unwrap();
    let mk = |id: &str, org: &str, prio: &str| {
        f.case(id, None, Some(org), prio, "2026-12-01");
        f.set("UPDATE cases SET assignee_id = 'hermes' WHERE id = ?1", id);
    };
    mk("low-ranked-1", "koherent", "low");
    mk("critical-unranked", "koherent", "critical");
    mk("scheduled", "koherent", "critical");
    mk("dependent", "koherent", "critical");
    mk("life-case", "famille", "critical");
    f.set("UPDATE cases SET rank = 1 WHERE id = ?1", "low-ranked-1");
    f.db.schedule_case(&f.pe, "scheduled", "2099-01-01")
        .unwrap();
    f.db.add_person_dependency(&f.pe, "dependent", "anna")
        .unwrap();

    let mut claimed = Vec::new();
    // each claim uses its own session: the same session may re-claim its own case
    for i in 0..10 {
        match f
            .db
            .claim_next_agent_job(&hermes, &format!("s{i}"))
            .unwrap()
        {
            Some(koherent::mcp::AgentJob::Case { case, .. }) => claimed.push(case.id),
            Some(other) => panic!("unexpected job {other:?}"),
            None => break,
        }
    }
    assert_eq!(
        claimed,
        vec!["low-ranked-1", "critical-unranked", "life-case"],
        "arbete in rank order, then liv; scheduled/dependent never claimed"
    );

    // --lane liv only
    f.set(
        "UPDATE cases SET lock_session = NULL WHERE id = ?1",
        "life-case",
    );
    match f
        .db
        .claim_next_agent_job_in_lane(&hermes, "lane-session", Some(Lane::Liv))
        .unwrap()
    {
        Some(koherent::mcp::AgentJob::Case { case, .. }) => assert_eq!(case.id, "life-case"),
        other => panic!("expected life-case, got {other:?}"),
    }
}

#[test]
fn summary_focus_follows_queue_and_reports_lanes() {
    let f = fixture();
    f.case(
        "older-critical",
        None,
        Some("koherent"),
        "critical",
        "2026-12-01",
    );
    f.case("ranked-first", None, Some("koherent"), "low", "2026-12-02");
    f.case("sched-future", None, Some("koherent"), "high", "2026-12-01");
    f.case("sched-today", None, Some("koherent"), "high", "2026-12-01");
    f.case("depends", None, Some("koherent"), "high", "2026-12-01");
    f.case("life", None, Some("famille"), "high", "2026-12-01");
    f.set("UPDATE cases SET rank = 1 WHERE id = ?1", "ranked-first");
    f.db.schedule_case(&f.pe, "sched-future", "2099-01-01")
        .unwrap();
    let today = Local::now().format("%Y-%m-%d").to_string();
    f.db.schedule_case(&f.pe, "sched-today", &today).unwrap();
    f.db.add_case_dependency(&f.pe, "depends", "ranked-first")
        .unwrap();

    let s = f.db.build_summary(&f.pe).unwrap();
    assert_eq!(
        s.now_case.as_ref().map(|c| c.id.as_str()),
        Some("ranked-first")
    );
    let arbete = s.queue.iter().find(|l| l.lane == Lane::Arbete).unwrap();
    assert_eq!(
        arbete.ready_count, 3,
        "ranked-first, older-critical, sched-today (not_before reached)"
    );
    assert_eq!(arbete.scheduled_count, 1);
    assert_eq!(arbete.dependent_count, 1);
    assert_eq!(arbete.top_ready.len(), 3);
    assert_eq!(arbete.top_ready[0].id, "ranked-first");
    assert_eq!(
        arbete
            .waking_today
            .iter()
            .map(|i| i.id.as_str())
            .collect::<Vec<_>>(),
        vec!["sched-today"]
    );
    let liv = s.queue.iter().find(|l| l.lane == Lane::Liv).unwrap();
    assert_eq!(
        (liv.ready_count, liv.scheduled_count, liv.dependent_count),
        (1, 0, 0)
    );

    // an explicit is_now still wins over the queue
    f.db.set_now_case(&f.pe, "life").unwrap();
    let s = f.db.build_summary(&f.pe).unwrap();
    assert_eq!(s.now_case.as_ref().map(|c| c.id.as_str()), Some("life"));
}

// ---------------------------------------------------------------------------
// 7. import-vault
// ---------------------------------------------------------------------------

fn write_case(vault: &Path, id: &str, frontmatter: &str) {
    let dir = vault.join("planning/cases");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{id}.md")),
        format!("---\nstatus: active\n{frontmatter}---\n# Ärende: {id}\n\nBody.\n"),
    )
    .unwrap();
}

#[test]
fn import_fills_empty_fields_but_never_overwrites_cli_values() {
    let f = fixture();
    let vault = TempDir::new().unwrap();
    let v = vault.path();
    write_case(v, "2026-12-01-target", "");
    write_case(v, "2026-12-01-other", "");
    write_case(
        v,
        "2026-12-01-fm",
        "rank: 5\nnot-before: 2027-01-01\nwaiting-on: Anna Berg\nafter: [2026-12-01-target, \"[[planning/cases/2026-12-01-other]]\"]\n",
    );
    write_case(
        v,
        "2026-12-01-block",
        "rank: 3\nafter:\n  - 2026-12-01-target\n  - 2026-12-01-missing\n  - 2026-12-01-block\n",
    );
    write_case(v, "2026-12-01-bad", "rank: abc\nnot-before: imorgon\n");
    write_case(v, "2026-12-01-nokeys", "");
    // db-side values for a case whose frontmatter has no queue keys at all
    let stats = import_vault(&f.db, v).unwrap();
    assert_eq!(stats.cases_imported, 6);

    let (rank, nb, who): (Option<i64>, Option<String>, Option<String>) = f
        .sql
        .query_row(
            "SELECT rank, not_before, waiting_on FROM cases WHERE id = '2026-12-01-fm'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(rank, Some(5));
    assert_eq!(nb.as_deref(), Some("2027-01-01"));
    assert_eq!(who.as_deref(), Some("anna-berg"));
    let deps = |id: &str| -> Vec<String> {
        let mut stmt = f
            .sql
            .prepare("SELECT depends_on_case_id FROM case_deps WHERE case_id = ?1 ORDER BY 1")
            .unwrap();
        stmt.query_map(params![id], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    assert_eq!(
        deps("2026-12-01-fm"),
        vec!["2026-12-01-other", "2026-12-01-target"]
    );
    assert_eq!(
        deps("2026-12-01-block"),
        vec!["2026-12-01-target"],
        "unknown and self edges skipped"
    );
    assert!(
        stats.warnings.iter().any(|w| w.contains("unknown case")),
        "{:?}",
        stats.warnings
    );
    assert!(
        stats
            .warnings
            .iter()
            .any(|w| w.contains("refers to itself"))
    );
    assert!(stats.warnings.iter().any(|w| w.contains("rank: 'abc'")));
    assert!(
        stats
            .warnings
            .iter()
            .any(|w| w.contains("not-before: 'imorgon'"))
    );
    assert_eq!(f.rank_of("cases", "2026-12-01-bad"), None);

    // --- CLI takes over `fm`: re-rank, reschedule, drop the person ---
    let pe = &f.pe;
    f.db.schedule_case(pe, "2026-12-01-fm", "2027-02-02")
        .unwrap();
    f.db.rank_case(pe, "2026-12-01-fm", 1).unwrap();
    f.db.remove_dependency(pe, "2026-12-01-fm", &UndependTarget::Person)
        .unwrap();
    f.db.remove_dependency(
        pe,
        "2026-12-01-fm",
        &UndependTarget::Case("2026-12-01-other".into()),
    )
    .unwrap();
    // CLI-set values on a case the vault also sets: `block` has rank 3 from the vault; set a
    // different one straight in the db, as a stand-in for a value set earlier
    f.set(
        "UPDATE cases SET rank = 7 WHERE id = ?1",
        "2026-12-01-block",
    );
    // a case with no queue keys must keep its db values
    f.set(
        "UPDATE cases SET rank = 4, not_before = '2027-05-05', waiting_on = 'bo' WHERE id = ?1",
        "2026-12-01-nokeys",
    );

    import_vault(&f.db, v).unwrap();
    let row = |id: &str| -> (Option<i64>, Option<String>, Option<String>) {
        f.sql
            .query_row(
                "SELECT rank, not_before, waiting_on FROM cases WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
    };
    assert_eq!(
        row("2026-12-01-fm"),
        (Some(1), Some("2027-02-02".into()), None),
        "CLI wins, even where it cleared a value"
    );
    assert_eq!(
        deps("2026-12-01-fm"),
        vec!["2026-12-01-target"],
        "edge removed via CLI is not re-added; the untouched edge stays"
    );
    assert_eq!(
        row("2026-12-01-block").0,
        Some(7),
        "non-null db value beats frontmatter rank 3"
    );
    assert_eq!(
        row("2026-12-01-nokeys"),
        (Some(4), Some("2027-05-05".into()), Some("bo".into())),
        "absent keys never clear"
    );
}

#[test]
fn import_keeps_db_values_and_cleared_values() {
    let f = fixture();
    let vault = TempDir::new().unwrap();
    let v = vault.path();
    write_case(v, "keep-rank", "rank: 3\nnot-before: 2027-01-01\n");
    write_case(v, "no-keys", "");
    write_case(v, "cleared", "not-before: 2027-01-01\n");
    // pre-existing db state (rows exist before the first import of these files)
    import_vault(&f.db, v).unwrap();
    f.set(
        "UPDATE cases SET rank = 7, not_before = '2027-06-06' WHERE id = ?1",
        "keep-rank",
    );
    f.set("UPDATE cases SET rank = 4, not_before = '2027-05-05', waiting_on = 'bo', waiting_since = '2026-12-01' WHERE id = ?1", "no-keys");
    // `cleared`: vault says 2027-01-01, user unschedules via CLI afterwards
    assert_eq!(
        f.sql
            .query_row::<Option<String>, _, _>(
                "SELECT not_before FROM cases WHERE id='cleared'",
                [],
                |r| r.get(0)
            )
            .unwrap()
            .as_deref(),
        Some("2027-01-01")
    );
    f.db.unschedule_case(&f.pe, "cleared").unwrap();

    import_vault(&f.db, v).unwrap();
    import_vault(&f.db, v).unwrap();

    let q = |id: &str, col: &str| -> Option<String> {
        f.sql
            .query_row(
                &format!("SELECT CAST({col} AS TEXT) FROM cases WHERE id = ?1"),
                params![id],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(
        q("keep-rank", "rank").as_deref(),
        Some("7"),
        "non-null db value beats frontmatter"
    );
    assert_eq!(q("keep-rank", "not_before").as_deref(), Some("2027-06-06"));
    assert_eq!(
        q("no-keys", "rank").as_deref(),
        Some("4"),
        "absent keys never clear anything"
    );
    assert_eq!(q("no-keys", "not_before").as_deref(), Some("2027-05-05"));
    assert_eq!(q("no-keys", "waiting_on").as_deref(), Some("bo"));
    assert_eq!(
        q("cleared", "not_before"),
        None,
        "unschedule is not undone by the next import"
    );
    // the import itself wrote no queue events
    for id in ["keep-rank", "no-keys"] {
        assert!(
            f.event_kinds(id)
                .iter()
                .all(|k| !k.starts_with("case.ranked") && !k.starts_with("case.scheduled"))
        );
    }
}

#[test]
fn import_after_respects_cli_removed_edges() {
    let f = fixture();
    let vault = TempDir::new().unwrap();
    let v = vault.path();
    write_case(v, "up", "");
    write_case(v, "down", "after: [up]\n");
    import_vault(&f.db, v).unwrap();
    let n = |f: &Fixture| -> i64 {
        f.sql
            .query_row("SELECT COUNT(*) FROM case_deps", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(n(&f), 1);
    f.db.remove_dependency(&f.pe, "down", &UndependTarget::Case("up".into()))
        .unwrap();
    import_vault(&f.db, v).unwrap();
    assert_eq!(n(&f), 0, "CLI-removed edge is not re-added by the import");
}

// ---------------------------------------------------------------------------
// 8. CLI wiring
// ---------------------------------------------------------------------------

#[test]
fn cli_queue_rank_depend_schedule_roundtrip() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("koherent.db");
    let run = |args: &[&str]| -> (bool, String, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_koherent"))
            .arg("--db")
            .arg(&db_path)
            .args(args)
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).to_string(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        )
    };
    for t in ["Alfa", "Beta", "Gamma"] {
        let (ok, _, e) = run(&["--json", "add", t]);
        assert!(ok, "{e}");
    }
    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let a = format!("{today}-alfa");
    let b = format!("{today}-beta");
    let c = format!("{today}-gamma");

    let (ok, out, e) = run(&["--json", "rank", "case", &c, "1"]);
    assert!(ok, "{e}");
    assert!(out.contains("\"changed\": true"));
    let (ok, _, e) = run(&["rank", "case", &b, "1"]);
    assert!(ok, "{e}");
    assert!(run(&["depend", &a, "--on", &b]).0);
    let (ok, _, e) = run(&["depend", &b, "--on", &a]);
    assert!(!ok && e.contains("cycle"), "{e}");
    let (ok, _, e) = run(&["depend", &a]);
    assert!(!ok, "depend needs --on or --on-person: {e}");
    assert!(run(&["schedule", &c, "--not-before", "2099-01-01"]).0);
    assert!(!run(&["schedule", &c, "--not-before", "soon"]).0);

    let (ok, out, e) = run(&["--json", "queue", "--state", "alla"]);
    assert!(ok, "{e}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let state = |id: &str| -> String {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == id)
            .unwrap()["state"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(state(&a), "beroende");
    assert_eq!(state(&b), "redo");
    assert_eq!(state(&c), "schemalagt");
    assert_eq!(v["counts"]["total"]["redo"], 1);
    assert_eq!(v["counts"]["arbete"]["beroende"], 1);

    let (ok, out, _) = run(&["--json", "queue", "--lane", "arbete", "--limit", "5"]);
    assert!(ok);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        v["items"].as_array().unwrap().len(),
        1,
        "default state is redo"
    );
    assert!(!run(&["queue", "--state", "nonsense"]).0);
    assert!(run(&["unschedule", &c]).0);
    assert!(run(&["undepend", &a, "--on", &b]).0);
    let (ok, out, _) = run(&["summary"]);
    assert!(ok && out.contains("Kö arbete"), "{out}");
}

// ---------------------------------------------------------------------------
// 9. Review fixes: project rank per lane, closed projects, visibility
// ---------------------------------------------------------------------------

fn item<'a>(rep: &'a koherent::queue::QueueReport, id: &str) -> &'a koherent::queue::QueueItem {
    rep.items
        .iter()
        .find(|i| i.id == id)
        .unwrap_or_else(|| panic!("{id} not in queue"))
}

/// Contract §2.1/§2.2: project ranks are numbered per lane, so a case only gets the project's
/// rank when it sits in the project's own lane. A case in the other lane keeps its own lane
/// and sorts as if the project were unranked.
#[test]
fn project_rank_counts_only_for_cases_in_the_projects_lane() {
    let f = fixture();
    let now = noon(2026, 12, 10);
    // Project in `liv` (famille) ranked #1, project in `arbete` (koherent) ranked #1.
    f.project("p-liv", Some("famille"), "active");
    f.project("p-arb", Some("koherent"), "active");
    f.project("p-noorg", None, "active");
    f.set("UPDATE projects SET rank = 1 WHERE id = ?1", "p-liv");
    f.set("UPDATE projects SET rank = 1 WHERE id = ?1", "p-arb");
    f.set("UPDATE projects SET rank = 1 WHERE id = ?1", "p-noorg");

    // The repro from the review: an arbete case inside the ranked liv project.
    f.case(
        "arb-in-liv",
        Some("p-liv"),
        Some("koherent"),
        "low",
        "2026-12-09",
    );
    // A liv case inside the ranked arbete project.
    f.case(
        "liv-in-arb",
        Some("p-arb"),
        Some("famille"),
        "low",
        "2026-12-09",
    );
    // Same-lane members keep the rank.
    f.case(
        "liv-in-liv",
        Some("p-liv"),
        Some("famille"),
        "low",
        "2026-12-09",
    );
    f.case(
        "arb-in-arb",
        Some("p-arb"),
        Some("koherent"),
        "low",
        "2026-12-09",
    );
    // A case without its own org inherits the project's lane, so the rank counts.
    f.case("noorg-in-liv", Some("p-liv"), None, "low", "2026-12-09");
    // A liv case in a project that has no org (lane arbete) is in the other lane.
    f.case(
        "liv-in-noorg",
        Some("p-noorg"),
        Some("famille"),
        "low",
        "2026-12-09",
    );
    // Loose cases that must outrank the other-lane members (medium > low, no project rank).
    f.case("arb-loose", None, Some("koherent"), "medium", "2026-12-09");
    f.case("liv-loose", None, Some("famille"), "medium", "2026-12-09");

    let rep = f.db.queue_at(&f.pe, &ALL, now).unwrap();
    // The case keeps its own lane; only the project rank is dropped.
    assert_eq!(item(&rep, "arb-in-liv").lane, Lane::Arbete);
    assert_eq!(item(&rep, "arb-in-liv").project_rank, None);
    assert_eq!(item(&rep, "liv-in-arb").lane, Lane::Liv);
    assert_eq!(item(&rep, "liv-in-arb").project_rank, None);
    assert_eq!(item(&rep, "liv-in-noorg").lane, Lane::Liv);
    assert_eq!(item(&rep, "liv-in-noorg").project_rank, None);
    assert_eq!(item(&rep, "liv-in-liv").project_rank, Some(1));
    assert_eq!(item(&rep, "arb-in-arb").project_rank, Some(1));
    assert_eq!(item(&rep, "noorg-in-liv").lane, Lane::Liv);
    assert_eq!(item(&rep, "noorg-in-liv").project_rank, Some(1));

    let lane = |l: Lane| {
        f.ids(
            &QueueFilter {
                lane: Some(l),
                ..QueueFilter::default()
            },
            now,
        )
    };
    // arbete: the ranked arbete project first, the loose case next, the foreign-project case
    // (priority low, no effective project rank) after it.
    assert_eq!(
        lane(Lane::Arbete),
        vec!["arb-in-arb", "arb-loose", "arb-in-liv"]
    );
    // liv: ranked liv-project members first (created_at/id order inside the same rank), then
    // loose, then cases from foreign-lane or other-lane-org projects.
    assert_eq!(
        lane(Lane::Liv),
        vec![
            "liv-in-liv",
            "noorg-in-liv",
            "liv-loose",
            "liv-in-arb",
            "liv-in-noorg"
        ]
    );
}

#[test]
fn effective_project_rank_is_a_pure_rule() {
    use koherent::queue::effective_project_rank as e;
    for st in ["active", "waiting", "blocked"] {
        assert_eq!(e(Some(2), Some(st), Lane::Liv, Lane::Liv), Some(2), "{st}");
        assert_eq!(e(Some(2), Some(st), Lane::Liv, Lane::Arbete), None, "{st}");
    }
    for st in ["closed", "parked", "archived", ""] {
        assert_eq!(
            e(Some(2), Some(st), Lane::Arbete, Lane::Arbete),
            None,
            "{st}"
        );
    }
    assert_eq!(e(Some(2), None, Lane::Arbete, Lane::Arbete), None);
    assert_eq!(e(None, Some("active"), Lane::Arbete, Lane::Arbete), None);
}

/// Contract §2.3: only active/waiting/blocked projects give a rank. A closed or parked project
/// that still carries an old rank value must not push its cases to the top.
#[test]
fn closed_and_parked_projects_give_no_rank() {
    let f = fixture();
    let now = noon(2026, 12, 10);
    for (id, status, rank) in [
        ("p-closed", "closed", 1),
        ("p-parked", "parked", 2),
        ("p-active", "active", 3),
        ("p-waiting", "waiting", 4),
        ("p-blocked", "blocked", 5),
    ] {
        f.project(id, Some("koherent"), status);
        f.sql
            .execute(
                "UPDATE projects SET rank = ?1 WHERE id = ?2",
                params![rank, id],
            )
            .unwrap();
        f.case(
            &format!("c-{id}"),
            Some(id),
            Some("koherent"),
            "medium",
            "2026-12-01",
        );
    }
    f.case(
        "loose-critical",
        None,
        Some("koherent"),
        "critical",
        "2026-12-01",
    );

    let rep = f.db.queue_at(&f.pe, &ALL, now).unwrap();
    assert_eq!(item(&rep, "c-p-closed").project_rank, None);
    assert_eq!(item(&rep, "c-p-parked").project_rank, None);
    assert_eq!(item(&rep, "c-p-active").project_rank, Some(3));
    assert_eq!(item(&rep, "c-p-waiting").project_rank, Some(4));
    assert_eq!(item(&rep, "c-p-blocked").project_rank, Some(5));
    // Order: live ranks first, then the unranked (loose-critical before the medium cases that
    // belong to the closed/parked projects, which fall back to priority/created_at/id).
    assert_eq!(
        f.ids(&QueueFilter::default(), now),
        vec![
            "c-p-active",
            "c-p-waiting",
            "c-p-blocked",
            "loose-critical",
            "c-p-closed",
            "c-p-parked",
        ]
    );
}

/// The queue only shows what the viewer may see (`can_view_in_org`), and `counts` must not leak
/// the hidden cases either. Kills a `derive_queue_items` that skips the visibility check.
#[test]
fn queue_and_counts_hide_what_the_viewer_may_not_see() {
    let f = fixture();
    let now = noon(2026, 12, 10);
    let solveig = f.db.get_actor("solveig").unwrap().unwrap();
    // Seeded orgs: `koherent` = [pierre-emil] only, `solveig` = [solveig] only,
    // `famille` = both.
    f.case(
        "shared-visible",
        None,
        Some("koherent"),
        "medium",
        "2026-12-01",
    );
    f.case(
        "famille-shared",
        None,
        Some("famille"),
        "medium",
        "2026-12-01",
    );
    // Private case owned and assigned to Solveig, in an org Pierre-Emil belongs to.
    f.case(
        "solveig-private",
        None,
        Some("famille"),
        "high",
        "2026-12-01",
    );
    f.sql
        .execute(
            "UPDATE cases SET visibility = 'private', owner_id = 'solveig', assignee_id = 'solveig'
             WHERE id = 'solveig-private'",
            [],
        )
        .unwrap();
    // Shared case in an org Pierre-Emil is not a member of.
    f.case("solveig-org", None, Some("solveig"), "high", "2026-12-01");
    f.case(
        "solveig-org-dep",
        None,
        Some("solveig"),
        "high",
        "2026-12-01",
    );
    f.set(
        "UPDATE cases SET waiting_on = 'anna' WHERE id = ?1",
        "solveig-org-dep",
    );
    // Pierre-Emil's own private case, hidden from Solveig.
    f.case("pe-private", None, Some("famille"), "high", "2026-12-01");
    f.set(
        "UPDATE cases SET visibility = 'private' WHERE id = ?1",
        "pe-private",
    );
    // Case in koherent (Solveig is no member), also private-owned by Pierre-Emil.
    f.case(
        "pe-private-koherent",
        None,
        Some("koherent"),
        "high",
        "2026-12-01",
    );
    f.set(
        "UPDATE cases SET visibility = 'private' WHERE id = ?1",
        "pe-private-koherent",
    );

    let ids_for =
        |viewer: &koherent::models::Actor| -> (Vec<String>, koherent::queue::QueueReport) {
            let rep = f.db.queue_at(viewer, &ALL, now).unwrap();
            let mut ids: Vec<String> = rep.items.iter().map(|i| i.id.clone()).collect();
            ids.sort();
            (ids, rep)
        };

    let (pe_ids, pe_rep) = ids_for(&f.pe);
    assert_eq!(
        pe_ids,
        vec![
            "famille-shared",
            "pe-private",
            "pe-private-koherent",
            "shared-visible"
        ],
        "private case of another human and cases in foreign orgs must be hidden"
    );
    assert_eq!(pe_rep.counts["total"].redo, 4);
    assert_eq!(
        pe_rep.counts["total"].beroende, 0,
        "hidden dependent case is not counted"
    );
    assert_eq!(pe_rep.counts["total"].total(), 4);
    assert_eq!(pe_rep.counts["arbete"].redo, 2);
    assert_eq!(pe_rep.counts["liv"].redo, 2);
    // --state redo (the default) and --lane do not bring them back either.
    assert!(
        !f.ids(&QueueFilter::default(), now)
            .contains(&"solveig-private".to_string())
    );

    let (sv_ids, sv_rep) = ids_for(&solveig);
    assert_eq!(
        sv_ids,
        vec![
            "famille-shared",
            "solveig-org",
            "solveig-org-dep",
            "solveig-private"
        ],
        "Solveig must not see koherent cases or Pierre-Emil's private case"
    );
    assert_eq!(sv_rep.counts["total"].total(), 4);
    assert_eq!(sv_rep.counts["total"].beroende, 1);

    // Agents' claim list and the summary lanes use the same derivation.
    let (lanes, items) = f.db.lane_summaries_at(&f.pe, now).unwrap();
    assert!(items.iter().all(|i| !i.id.starts_with("solveig-")));
    assert_eq!(lanes.iter().map(|l| l.ready_count).sum::<usize>(), 4);
}

#[test]
fn rank_outcome_names_the_project_for_cases_in_one() {
    let f = fixture();
    f.project("p", Some("koherent"), "active");
    f.case("in-p", Some("p"), Some("koherent"), "medium", "2026-12-01");
    f.case("loose", None, Some("koherent"), "medium", "2026-12-01");
    let out = f.db.rank_case(&f.pe, "in-p", 1).unwrap();
    assert_eq!(out.project_id.as_deref(), Some("p"));
    assert_eq!(out.lane, Lane::Arbete);
    let out = f.db.rank_case(&f.pe, "loose", 1).unwrap();
    assert_eq!(out.project_id, None);
    let out = f.db.rank_project(&f.pe, "p", 1).unwrap();
    assert_eq!(out.project_id, None);
}

#[test]
fn cli_rank_case_text_says_project_for_cases_inside_a_project() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("koherent.db");
    drop(Database::open(&db_path).unwrap());
    {
        let c = Connection::open(&db_path).unwrap();
        c.execute_batch(
            "INSERT INTO projects (id, title, status, owner_id, org_id, created_at, updated_at)
               VALUES ('proj-x', 'proj-x', 'active', 'pierre-emil', 'koherent', '2026-12-01', '2026-12-01');
             INSERT INTO cases (id, project_id, title, status, priority, owner_id, assignee_id, org_id, created_at, updated_at)
               VALUES ('in-proj', 'proj-x', 'in-proj', 'active', 'medium', 'pierre-emil', 'pierre-emil', 'koherent', '2026-12-01', '2026-12-01'),
                      ('no-proj', NULL, 'no-proj', 'active', 'medium', 'pierre-emil', 'pierre-emil', 'koherent', '2026-12-01', '2026-12-01');",
        )
        .unwrap();
    }
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_koherent"))
            .arg("--db")
            .arg(&db_path)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    let a = run(&["rank", "case", "in-proj", "1"]);
    assert!(a.contains("in project proj-x"), "{a}");
    let b = run(&["rank", "case", "no-proj", "1"]);
    assert!(b.contains("in arbete"), "{b}");
    let c = run(&["rank", "project", "proj-x", "1"]);
    assert!(c.contains("in arbete"), "{c}");
}

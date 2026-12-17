//! E12a — `koherent tidy scan --jobs org-backfill,case-link`: the read-only scanner that writes
//! proposal files and applies nothing (contracts/e12-kontextkarta.md §6, Klart när E12a-25 (scan
//! half), E12a-30 … E12a-34).
//!
//! Acceptance tests written by `tester` BEFORE the implementation (locked path set). Every test
//! builds a synthetic `koherent.db` + `kanban.db` in a temp dir; `HOME`/`XDG_DATA_HOME` and all
//! kanban env vars point there, so nothing touches `~/.hermes` or a live database.
//!
//! The contract fixes the vocabulary of the files (`förslag`, `utan_förslag`, `confidence` with
//! `säker`/`ärvd`/`osäker`, `saknar_ärende`, `redan_länkat`, `via`, `findings_hash`) but not the
//! exact nesting, so the readers below are deliberately tolerant about nesting (a list with a
//! `table` field or a map keyed by table both work) and strict about content.

use koherent::db::Database;
use rusqlite::{Connection, params};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_koherent");
const TS: &str = "2026-12-01T10:00:00+00:00";
const TABLES: [&str; 6] = [
    "pillars",
    "goals",
    "contracts",
    "projects",
    "cases",
    "documents",
];

struct Fx {
    _tmp: TempDir,
    root: PathBuf,
    db: PathBuf,
    kanban: PathBuf,
    home: PathBuf,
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

impl Fx {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().to_path_buf();
        let db = root.join("data/koherent.db");
        let kanban = root.join("laptop/kanban.db");
        let home = root.join("home");
        std::fs::create_dir_all(home.join(".local/share")).unwrap();
        std::fs::create_dir_all(kanban.parent().unwrap()).unwrap();
        drop(Database::open(&db).unwrap());
        Connection::open(&kanban)
            .unwrap()
            .execute_batch(KANBAN_DDL)
            .unwrap();
        let fx = Fx {
            _tmp: tmp,
            root,
            db,
            kanban,
            home,
        };
        fx.seed();
        fx
    }

    fn sql(&self) -> Connection {
        let c = Connection::open(&self.db).unwrap();
        c.execute_batch("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")
            .unwrap();
        c
    }

    fn pillar(&self, id: &str, org: Option<&str>) {
        self.sql()
            .execute(
                "INSERT INTO pillars (id, title, domain, owner_id, org_id, updated_at)
                 VALUES (?1, ?1, 'arbete', 'pierre-emil', ?2, ?3)",
                params![id, org, TS],
            )
            .unwrap();
    }

    fn goal(&self, id: &str, pillar: Option<&str>, org: Option<&str>) {
        self.sql()
            .execute(
                "INSERT INTO goals (id, pillar_id, title, status, owner_id, org_id, created_at, updated_at)
                 VALUES (?1, ?2, ?1, 'active', 'pierre-emil', ?3, ?4, ?4)",
                params![id, pillar, org, TS],
            )
            .unwrap();
    }

    fn contract(&self, id: &str, goal: Option<&str>, org: Option<&str>) {
        self.sql()
            .execute(
                "INSERT INTO contracts (id, goal_id, title, status, owner_id, org_id, created_at, updated_at)
                 VALUES (?1, ?2, ?1, 'active', 'pierre-emil', ?3, ?4, ?4)",
                params![id, goal, org, TS],
            )
            .unwrap();
    }

    fn project(&self, id: &str, contract: Option<&str>, goal: Option<&str>, org: Option<&str>) {
        self.sql()
            .execute(
                "INSERT INTO projects (id, contract_id, goal_id, title, status, owner_id, org_id,
                                       created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?1, 'active', 'pierre-emil', ?4, ?5, ?5)",
                params![id, contract, goal, org, TS],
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
        hermes: Option<&str>,
    ) {
        self.sql()
            .execute(
                "INSERT INTO cases (id, project_id, pillar_id, title, status, owner_id, assignee_id,
                                    hermes_task_id, org_id, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 'active', 'pierre-emil', 'pierre-emil', ?5, ?6, ?7, ?7)",
                params![id, project, pillar, title, hermes, org, TS],
            )
            .unwrap();
    }

    fn doc(&self, id: &str, project: Option<&str>, case: Option<&str>) {
        self.sql()
            .execute(
                "INSERT INTO documents (id, project_id, case_id, title, file_path, org_id)
                 VALUES (?1, ?2, ?3, ?1, 'products/x/' || ?1 || '.md', NULL)",
                params![id, project, case],
            )
            .unwrap();
    }

    fn card(&self, id: &str, body: &str, idem: Option<&str>, case_id: Option<&str>, created: i64) {
        Connection::open(&self.kanban)
            .unwrap()
            .execute(
                "INSERT INTO tasks (id, title, body, assignee, status, created_at, tenant,
                                    idempotency_key, case_id)
                 VALUES (?1, ?1, ?2, 'builder', 'ready', ?3, 'koherent', ?4, ?5)",
                params![id, body, created, idem, case_id],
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

    fn seed(&self) {
        self.sql()
            .execute(
                "INSERT INTO orgs (id, bucket, kind, status, members_json, updated_at)
                 VALUES ('publierai', 'professional', 'internal', 'active', '[\"pierre-emil\"]', ?1)",
                params![TS],
            )
            .unwrap();
        // --- pillars: one per prefix, one unknown prefix, one already set
        for id in [
            "merlinstruction-film",
            "pierre-halsa",
            "solveig-tradgard",
            "koherent-drift",
            "publierai-redaktion",
            "f0-okand",
        ] {
            self.pillar(id, None);
        }
        self.pillar("koherent-redan", Some("koherent"));
        // --- goals
        self.goal("g-arvd", Some("merlinstruction-film"), None);
        self.goal("g-saker", Some("koherent-redan"), None);
        self.goal("g-utan", None, None);
        self.goal("g-redan", Some("koherent-redan"), Some("koherent"));
        // --- contracts
        self.contract("k-arvd", Some("g-arvd"), None);
        self.contract("k-utan", None, None);
        // --- projects
        self.project("p-arvd", Some("k-arvd"), None, None);
        self.project("p-mal", None, Some("g-saker"), None);
        self.project("p-utan", None, None, None);
        self.project("p-redan", None, None, Some("koherent"));
        // --- cases
        self.case(
            "c-proj",
            "Ett vanligt arende",
            Some("p-arvd"),
            None,
            None,
            None,
        );
        self.case(
            "c-saker",
            "Ett annat arende",
            Some("p-redan"),
            None,
            None,
            None,
        );
        self.case(
            "c-pelare",
            "Pelararende",
            None,
            Some("pierre-halsa"),
            None,
            None,
        );
        self.case(
            "c-titel",
            "Fixa baren i koherent nu",
            None,
            None,
            None,
            None,
        );
        self.case("c-tva", "famille och koherent mots", None, None, None, None);
        self.case("c-ingen", "Helt vanlig titel", None, None, None, None);
        self.case(
            "c-skugga",
            "Skugga koherent",
            None,
            None,
            None,
            Some("hermes-t_skugga1"),
        );
        self.case("c-redan", "Redan satt", None, None, Some("koherent"), None);
        self.case(
            "cl-arende",
            "Kortlankarende",
            Some("p-redan"),
            None,
            Some("koherent"),
            None,
        );
        // --- documents
        self.doc("d-proj", Some("p-arvd"), None);
        self.doc("d-case", None, Some("c-pelare"));
        self.doc("d-saker", Some("p-redan"), None);

        // --- kanban cards for case-link
        self.card("cl-line", "Inledning\nCase: cl-arende\n", None, None, 1);
        self.card("cl-idem", "Ingen rad.", Some("koherent:cl-arende"), None, 2);
        self.card("cl-child", "Ingen rad.", None, None, 3);
        self.link("cl-line", "cl-child");
        self.card(
            "cl-proj",
            "Projekt: p-redan\nRepo: ~/src/proj-repo\n",
            None,
            None,
            4,
        );
        self.card(
            "cl-none",
            "Repo: ~/src/koherent-tom\nGör något.\n",
            None,
            None,
            5,
        );
        self.card(
            "cl-shadow",
            "Case: c-skugga\nRepo: ~/src/skugga\n",
            None,
            None,
            6,
        );
        self.card(
            "cl-missing",
            "Case: finns-ej\nRepo: ~/src/saknas\n",
            None,
            None,
            7,
        );
        self.card("cl-linked1", "Redan.", None, Some("cl-arende"), 8);
        self.card("cl-linked2", "Redan.", None, Some("c-redan"), 9);
    }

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
        ] {
            c.env_remove(v);
        }
        c.env("HOME", &self.home)
            .env("XDG_DATA_HOME", self.home.join(".local/share"))
            .env("KOHERENT_DB", &self.db)
            .stdin(Stdio::null());
        c
    }

    /// `koherent tidy scan --jobs <jobs> --out <out> --kanban-db <fixture>`.
    fn scan(&self, jobs: &str, out: Option<&Path>) -> Run {
        let mut c = self.cmd();
        c.args(["tidy", "scan", "--jobs", jobs]);
        if let Some(o) = out {
            c.arg("--out").arg(o);
        }
        c.arg("--kanban-db").arg(&self.kanban);
        Run::from(c.output().unwrap())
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
}

fn read_json(p: &Path) -> Value {
    let text = std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{} is not JSON ({e})", p.display()))
}

fn table_name(k: &str) -> Option<&'static str> {
    let k = k.to_lowercase();
    TABLES
        .iter()
        .copied()
        .find(|t| k == *t || format!("{k}s") == *t || (k == "pillar" && *t == "pillars"))
}

fn first_str<'a>(o: &'a serde_json::Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| o.get(*k).and_then(Value::as_str))
}

/// (table, id, org, confidence) of every proposal outside `utan_förslag`.
type Proposal = (String, String, String, String);

fn proposals(v: &Value) -> BTreeSet<Proposal> {
    fn walk(v: &Value, table: Option<&str>, out: &mut BTreeSet<Proposal>) {
        match v {
            Value::Object(o) => {
                if let Some(conf) = o.get("confidence").and_then(Value::as_str) {
                    let t = first_str(o, &["table", "tabell", "level", "nivå", "kind"])
                        .and_then(table_name)
                        .or(table)
                        .unwrap_or("?");
                    let id = first_str(o, &["id", "entity_id", "row_id"]).unwrap_or("?");
                    let org = first_str(
                        o,
                        &[
                            "org_id",
                            "org",
                            "proposed_org",
                            "suggested_org",
                            "föreslagen_org",
                            "proposed_org_id",
                        ],
                    )
                    .unwrap_or("?");
                    out.insert((t.into(), id.into(), org.into(), conf.into()));
                    return;
                }
                for (k, x) in o {
                    if k == "utan_förslag" {
                        continue;
                    }
                    walk(x, table_name(k).or(table), out);
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, table, out)),
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    walk(v, None, &mut out);
    out
}

/// (table, id) of every entry under any `utan_förslag` key.
fn without(v: &Value) -> BTreeSet<(String, String)> {
    fn collect(v: &Value, table: Option<&str>, out: &mut BTreeSet<(String, String)>) {
        match v {
            Value::Array(a) => a.iter().for_each(|x| collect(x, table, out)),
            Value::Object(o) => {
                if let Some(id) = first_str(o, &["id", "entity_id", "row_id"]) {
                    let t = first_str(o, &["table", "tabell", "level", "nivå", "kind"])
                        .and_then(table_name)
                        .or(table)
                        .unwrap_or("?");
                    out.insert((t.into(), id.into()));
                } else {
                    for (k, x) in o {
                        collect(x, table_name(k).or(table), out);
                    }
                }
            }
            Value::String(id) => {
                out.insert((table.unwrap_or("?").into(), id.clone()));
            }
            _ => {}
        }
    }
    fn walk(v: &Value, out: &mut BTreeSet<(String, String)>) {
        match v {
            Value::Object(o) => {
                for (k, x) in o {
                    if k == "utan_förslag" {
                        collect(x, None, out);
                    } else {
                        walk(x, out);
                    }
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    walk(v, &mut out);
    out
}

fn findings_hash(v: &Value) -> String {
    let h = v["findings_hash"]
        .as_str()
        .unwrap_or_else(|| panic!("no top-level `findings_hash` string: {v}"))
        .to_string();
    assert!(
        h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()),
        "findings_hash is not a BLAKE3 hex digest: {h}"
    );
    h
}

fn p(t: &str, id: &str, org: &str, conf: &str) -> Proposal {
    (t.into(), id.into(), org.into(), conf.into())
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
    (
        blake3::hash(&std::fs::read(p).unwrap())
            .to_hex()
            .to_string(),
        std::fs::metadata(p).unwrap().modified().unwrap(),
    )
}

// =============================================================================================
// E12a-30 / E12a-31 — org-backfill
// =============================================================================================

/// E12a-30 + E12a-31: prefix rules, inheritance with the right confidence, `utan_förslag`,
/// title match only for exactly one org, shadow cases skipped, rows with an org never proposed.
#[test]
fn e12a_30_31_org_backfill_proposals() {
    let fx = Fx::new();
    let out = fx.root.join("tidy-out");
    fx.scan("org-backfill", Some(&out))
        .ok("tidy scan --jobs org-backfill");
    let v = read_json(&out.join("org-backfill.json"));

    let expected: BTreeSet<Proposal> = [
        p(
            "pillars",
            "merlinstruction-film",
            "merlinstruction",
            "säker",
        ),
        p("pillars", "pierre-halsa", "pierre-emil", "säker"),
        p("pillars", "solveig-tradgard", "solveig", "säker"),
        p("pillars", "koherent-drift", "koherent", "säker"),
        p("pillars", "publierai-redaktion", "publierai", "säker"),
        p("goals", "g-arvd", "merlinstruction", "ärvd"),
        p("goals", "g-saker", "koherent", "säker"),
        p("contracts", "k-arvd", "merlinstruction", "ärvd"),
        p("projects", "p-arvd", "merlinstruction", "ärvd"),
        p("projects", "p-mal", "koherent", "ärvd"),
        p("cases", "c-proj", "merlinstruction", "ärvd"),
        p("cases", "c-saker", "koherent", "säker"),
        p("cases", "c-pelare", "pierre-emil", "ärvd"),
        p("cases", "c-titel", "koherent", "osäker"),
        p("documents", "d-proj", "merlinstruction", "ärvd"),
        p("documents", "d-case", "pierre-emil", "ärvd"),
        p("documents", "d-saker", "koherent", "säker"),
    ]
    .into_iter()
    .collect();
    let got = proposals(&v);
    let missing: Vec<_> = expected.difference(&got).collect();
    let extra: Vec<_> = got.difference(&expected).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "org-backfill proposals differ\nmissing: {missing:#?}\nunexpected: {extra:#?}\nfile: {v:#}"
    );

    let want_without: BTreeSet<(String, String)> = [
        ("pillars", "f0-okand"),
        ("goals", "g-utan"),
        ("contracts", "k-utan"),
        ("projects", "p-utan"),
        ("cases", "c-tva"),
        ("cases", "c-ingen"),
    ]
    .into_iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect();
    assert_eq!(without(&v), want_without, "utan_förslag differs: {v:#}");

    // Rows that already have an org, and shadow cases, never appear as findings (covered by the
    // exact set comparisons above; spelled out here for the reader).
    for never in [
        "c-skugga",
        "koherent-redan",
        "g-redan",
        "c-redan",
        "cl-arende",
        "p-redan",
    ] {
        assert!(
            !got.iter().any(|x| x.1 == never) && !without(&v).iter().any(|x| x.1 == never),
            "`{never}` must not be a finding: {v:#}"
        );
    }
    findings_hash(&v);
    let md = std::fs::read_to_string(out.join("org-backfill.md")).expect("org-backfill.md");
    assert!(
        md.contains("f0-okand") && md.contains("merlinstruction-film"),
        "{md}"
    );
    assert!(
        !out.join("case-link.json").exists(),
        "case-link written although not selected"
    );
}

// =============================================================================================
// E12a-32 — case-link
// =============================================================================================

#[test]
fn e12a_32_case_link_groups() {
    let fx = Fx::new();
    let out = fx.root.join("tidy-out");
    fx.scan("case-link", Some(&out))
        .ok("tidy scan --jobs case-link");
    let v = read_json(&out.join("case-link.json"));

    let card_keys = ["card", "card_id", "task", "task_id", "kort", "id"];
    let objs = |key: &str| -> Vec<serde_json::Map<String, Value>> {
        fn find<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
            match v {
                Value::Object(o) => o.get(key).or_else(|| o.values().find_map(|x| find(x, key))),
                Value::Array(a) => a.iter().find_map(|x| find(x, key)),
                _ => None,
            }
        }
        find(&v, key)
            .and_then(Value::as_array)
            .unwrap_or_else(|| panic!("no `{key}` list in case-link.json: {v:#}"))
            .iter()
            .map(|x| {
                x.as_object()
                    .cloned()
                    .unwrap_or_else(|| panic!("`{key}` entry is not an object: {x}"))
            })
            .collect()
    };

    let forslag: BTreeSet<(String, String, String)> = objs("förslag")
        .iter()
        .map(|o| {
            (
                first_str(o, &card_keys).unwrap_or("?").to_string(),
                o.get("case_id")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
                    .to_string(),
                o.get("via")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
                    .to_string(),
            )
        })
        .collect();
    let want: BTreeSet<(String, String, String)> = [
        ("cl-line", "cl-arende", "case_line"),
        ("cl-idem", "cl-arende", "idempotency_key"),
        ("cl-child", "cl-arende", "parent_card"),
    ]
    .into_iter()
    .map(|(a, b, c)| (a.into(), b.into(), c.into()))
    .collect();
    assert_eq!(forslag, want, "förslag differs: {v:#}");

    let saknar = objs("saknar_ärende");
    let ids: BTreeSet<&str> = saknar
        .iter()
        .map(|o| first_str(o, &card_keys).unwrap_or("?"))
        .collect();
    assert_eq!(
        ids,
        ["cl-missing", "cl-none", "cl-proj", "cl-shadow"]
            .into_iter()
            .collect(),
        "saknar_ärende differs: {v:#}"
    );
    let none = saknar
        .iter()
        .find(|o| first_str(o, &card_keys) == Some("cl-none"))
        .unwrap();
    assert_eq!(
        none.get("tenant").and_then(Value::as_str),
        Some("koherent"),
        "{none:?}"
    );
    assert_eq!(
        first_str(none, &["repo", "Repo", "repo_dir"]),
        Some("~/src/koherent-tom"),
        "{none:?}"
    );

    let linked = match &v["redan_länkat"] {
        Value::Number(n) => n.as_u64(),
        Value::Object(o) => o.get("count").and_then(Value::as_u64),
        _ => None,
    };
    assert_eq!(
        linked,
        Some(2),
        "redan_länkat must count the 2 linked cards: {v:#}"
    );
    for l in ["cl-linked1", "cl-linked2"] {
        assert!(
            !v.to_string().contains(l),
            "already linked cards are counted, not listed: {v:#}"
        );
    }
    findings_hash(&v);
    assert!(out.join("case-link.md").exists());
}

// =============================================================================================
// E12a-33 / E12a-25 (scan half) — nothing applied
// =============================================================================================

#[test]
fn e12a_33_scan_applies_nothing_and_writes_only_out() {
    let fx = Fx::new();
    let out = fx.root.join("tidy-out");
    let before = files_under(&fx.root);
    let k0 = hash_and_mtime(&fx.kanban);
    let d0 = hash_and_mtime(&fx.db);
    std::thread::sleep(Duration::from_millis(1100));

    let r = fx.scan("org-backfill,case-link", Some(&out));
    r.ok("tidy scan --jobs org-backfill,case-link");
    assert!(
        r.out.contains("org-backfill") && r.out.contains("case-link"),
        "stdout summary: {}",
        r.out
    );
    assert_eq!(hash_and_mtime(&fx.kanban), k0, "kanban.db changed");
    assert_eq!(hash_and_mtime(&fx.db), d0, "koherent.db changed");

    let new: Vec<PathBuf> = files_under(&fx.root)
        .into_iter()
        .filter(|p| !before.contains(p))
        .filter(|p| {
            let s = p.to_string_lossy();
            !(s.ends_with("koherent.db-wal") || s.ends_with("koherent.db-shm"))
        })
        .collect();
    let want: Vec<PathBuf> = [
        "case-link.json",
        "case-link.md",
        "org-backfill.json",
        "org-backfill.md",
    ]
    .iter()
    .map(|f| out.join(f))
    .collect();
    assert_eq!(new, want, "files outside --out (or missing outputs)");

    // Unknown job → exit 2 from the scanner itself (not clap's unknown subcommand), no files.
    let bad_out = fx.root.join("bad-out");
    for jobs in ["bogus", "org-backfill,bogus"] {
        let r = fx.scan(jobs, Some(&bad_out));
        assert_eq!(r.code, Some(2), "--jobs {jobs}: {}{}", r.out, r.err);
        assert!(
            !r.err.contains("unrecognized subcommand"),
            "`tidy scan` does not exist yet: {}",
            r.err
        );
        assert!(
            r.err.contains("bogus"),
            "the error should name the bad job: {}",
            r.err
        );
        assert!(
            !bad_out.exists() || files_under(&bad_out).is_empty(),
            "--jobs {jobs} wrote files"
        );
    }

    // Default --out is ~/.local/share/koherent/tidy/ (created when missing).
    fx.scan("org-backfill", None).ok("tidy scan without --out");
    assert!(
        fx.home
            .join(".local/share/koherent/tidy/org-backfill.json")
            .exists()
    );

    // Client mode is refused (like import-vault), writing nothing.
    let client_out = fx.root.join("client-out");
    let r = Run::from(
        fx.cmd()
            .env("KOHERENT_URL", "http://127.0.0.1:9")
            .env("KOHERENT_TOKEN", "koh_test")
            .args(["tidy", "scan", "--jobs", "org-backfill", "--out"])
            .arg(&client_out)
            .output()
            .unwrap(),
    );
    assert_eq!(r.code, Some(2), "client mode: {}{}", r.out, r.err);
    assert!(
        r.err.contains("klientläge") || r.err.contains("stöds inte"),
        "{}",
        r.err
    );
    assert!(!client_out.exists());
}

// =============================================================================================
// E12a-34 — idempotence
// =============================================================================================

#[test]
fn e12a_34_idempotent_files_and_findings_hash() {
    let fx = Fx::new();
    let a = fx.root.join("out-a");
    let b = fx.root.join("out-b");
    fx.scan("org-backfill,case-link", Some(&a)).ok("run 1");
    std::thread::sleep(Duration::from_millis(1100));
    fx.scan("org-backfill,case-link", Some(&b)).ok("run 2");
    for f in [
        "org-backfill.json",
        "org-backfill.md",
        "case-link.json",
        "case-link.md",
    ] {
        assert_eq!(
            std::fs::read(a.join(f)).unwrap(),
            std::fs::read(b.join(f)).unwrap(),
            "{f} differs between two runs on unchanged data"
        );
    }
    let h_org = findings_hash(&read_json(&a.join("org-backfill.json")));
    let h_link = findings_hash(&read_json(&a.join("case-link.json")));
    assert_ne!(h_org, h_link);

    fx.pillar("koherent-nyare", None);
    fx.card("cl-ny", "Case: cl-arende\n", None, None, 20);
    let c = fx.root.join("out-c");
    fx.scan("org-backfill,case-link", Some(&c))
        .ok("run 3 on changed data");
    assert_ne!(
        findings_hash(&read_json(&c.join("org-backfill.json"))),
        h_org,
        "changed data, same org-backfill hash"
    );
    assert_ne!(
        findings_hash(&read_json(&c.join("case-link.json"))),
        h_link,
        "changed data, same case-link hash"
    );
}

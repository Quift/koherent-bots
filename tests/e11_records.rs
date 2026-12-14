//! E11 — vault documents as records (contracts/e11-vault-to-db.md).
//!
//! The fixture is a tiny synthetic vault in a TempDir (the real vault is never touched):
//! one two-chapter book, two briefings (one addressed to Solveig), one journal entry,
//! one planning case, one skill-duplicate ai file, one sync/hermes skill and one keep-file.

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use koherent::db::Database;
use koherent::mcp::handle_mcp_request;
use koherent::models::Actor;
use koherent::records_import::{
    ImportOptions, PurgeClass, import_records, purge_list, purge_list_markdown,
};
use koherent::server::{AppState, build_router};
use koherent::vault::import_vault;
use rusqlite::Connection;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt;

const BOOK_DIR: &str = "knowledge/books/Daniel Kahneman - Thinking, Fast and Slow";
const CH1: &str = "---\ntitle: Uppmärksamhetens kostnader\nchapter: 3\nyear: 2011\n---\n\n# Uppmärksamhetens kostnader\n\nCocktailpartyeffekten visar hur uppmärksamheten väljer sin riktning.\n";
const CH2: &str = "# Kohärens\n\nEn berättelse som hänger ihop ger en falsk känsla av cohérence.\n";
const BRIEF_SO: &str = "# Brief 2026-12-01\n\nQuestions pour toi, Solveig: vad händer idag?\n";
const BRIEF_PE: &str =
    "---\nowner: pierre-emil\n---\n\n# Brief 2026-12-02\n\nEgen brief om koherent.\n";
const JOURNAL: &str = "# Morgon\n\nKänslokluster och vardagsplan.\n";
const CASE_MD: &str = "---\nstatus: active\npriority: high\nowner: pierre-emil\n---\n\n# Testfall E11\n\nEtt ärende med ordet prioritetskö i texten.\n";
const AI_SRC: &str = "# Kareoke-workflow\n\nSteg ett, steg två, steg tre.\n";
const SKILL_MD: &str = "---\nname: kareoke\ndescription: Test.\n---\n\n# Kareoke\n\n<!-- Flyttad från vault ai/workflows/kareoke.md (updated: 2026-07-06) -->\n";

struct Fx {
    _tmp: TempDir,
    db: Database,
    sql: Connection,
    vault: PathBuf,
    pe: Actor,
    so: Actor,
    bin: PathBuf,
}

fn write(vault: &Path, rel: &str, content: &str) {
    let p = vault.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn fixture() -> Fx {
    let tmp = TempDir::new().unwrap();
    let vault = tmp.path().join("vault");
    let db_path = tmp.path().join("koherent.db");
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_koherent"));
    write(&vault, &format!("{BOOK_DIR}/chapter-01.md"), CH1);
    write(&vault, &format!("{BOOK_DIR}/chapter-02.md"), CH2);
    write(&vault, "vault/briefings/2026-12-01.md", BRIEF_SO);
    write(&vault, "vault/briefings/2026-12-02.md", BRIEF_PE);
    write(
        &vault,
        "journaling/daily/pierre-emil/2026-12-01.md",
        JOURNAL,
    );
    write(&vault, "planning/cases/2026-12-01-test-case.md", CASE_MD);
    write(
        &vault,
        "planning/cases/inbox.md",
        "---\nstatus: inbox\n---\n\n# Inbox\n",
    );
    // The repo convention: sync-conflict files are Syncthing noise, never imported.
    write(
        &vault,
        "planning/cases/2026-01-01-gammal.sync-conflict-2026.md",
        "# Konflikt\n",
    );
    write(&vault, "ai/workflows/kareoke.md", AI_SRC);
    write(&vault, "ai/templates/faq-ish.md", "# En mall\n");
    write(
        &vault,
        "sync/hermes/skills/merlinstruction/kareoke/SKILL.md",
        SKILL_MD,
    );
    write(&vault, "products/keep-me.md", "# Produktyta\n");
    std::fs::create_dir_all(vault.join("sync/hermes/images")).unwrap();

    let db = Database::open(&db_path).unwrap();
    let sql = Connection::open(&db_path).unwrap();
    sql.execute_batch("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")
        .unwrap();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    let so = db.get_actor("solveig").unwrap().unwrap();
    Fx {
        _tmp: tmp,
        db,
        sql,
        vault,
        pe,
        so,
        bin,
    }
}

impl Fx {
    fn import(&self) -> koherent::records_import::RecordsImportStats {
        import_records(&self.db, &self.vault, &ImportOptions::default()).unwrap()
    }

    fn counts(&self, table: &str) -> i64 {
        self.sql
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    fn ko(&self, args: &[&str]) -> std::process::Output {
        let mut c = Command::new(&self.bin);
        c.arg("--db").arg(self._tmp.path().join("koherent.db"));
        c.args(args);
        c.env("XDG_DATA_HOME", self._tmp.path().join("xdg"));
        c.output().unwrap()
    }
}

#[test]
fn import_registers_books_briefings_journal_and_planning() {
    let fx = fixture();
    let stats = fx.import();
    assert_eq!(stats.books, 1);
    assert_eq!(stats.chapters.files, 2);
    assert_eq!(stats.chapters.created, 2);
    assert_eq!(stats.briefings.files, 2);
    assert_eq!(stats.briefings.created, 2);
    assert_eq!(stats.journal.files, 1);
    assert_eq!(stats.journal.created, 1);
    assert_eq!(
        stats.planning["case"].files, 1,
        "inbox and sync-conflict are skipped"
    );
    assert_eq!(
        stats
            .planning_entities_created
            .get("case")
            .copied()
            .unwrap_or(0),
        1
    );
    assert_eq!(fx.counts("chapters"), 2);
    assert_eq!(fx.counts("briefings"), 2);
    assert_eq!(fx.counts("journal_entries"), 1);

    // The original file can be rebuilt byte for byte (front_md + body_md).
    let view = fx
        .db
        .get_chapter(&fx.pe, "thinking", "chapter-01", None)
        .unwrap();
    assert_eq!(view.text, CH1);
    assert_eq!(view.version, 1);
    assert_eq!(view.title, "Uppmärksamhetens kostnader");
    let detail = fx.db.get_book(&fx.pe, "thinking").unwrap();
    assert_eq!(detail.book.author, "Daniel Kahneman");
    assert_eq!(detail.book.year, Some(2011));
    assert_eq!(detail.book.chapter_count, 2);
    // Chapter number from the file name, title from first heading.
    assert_eq!(
        detail.chapters[0].number,
        Some(3),
        "frontmatter chapter: beats the stem"
    );
    assert_eq!(detail.chapters[1].number, Some(2), "stem prefix chapter-02");
}

#[test]
fn briefing_and_journal_ownership_and_privacy() {
    let fx = fixture();
    fx.import();
    // Addressed to Solveig -> she owns it; frontmatter wins otherwise.
    let so_brief = fx
        .db
        .get_record(&fx.pe, "briefing", "solveig:2026-12-01", None);
    assert!(
        so_brief.is_err(),
        "pierre-emil must not read Solveig's private briefing"
    );
    let listed = fx.db.list_records(&fx.pe, "briefing", None, 10).unwrap();
    assert!(listed.iter().all(|r| r.owner_id == "pierre-emil"));
    let listed = fx.db.list_records(&fx.so, "briefing", None, 10).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, "solveig:2026-12-01");
    // `briefing <date>` resolves to the viewer's own briefing.
    let mine = fx
        .db
        .get_record(&fx.so, "briefing", "2026-12-01", None)
        .unwrap();
    assert_eq!(mine.id, "solveig:2026-12-01");

    // A private journal entry is invisible to the other human: get, list and search.
    let j = fx
        .db
        .get_record(&fx.pe, "journal", "pierre-emil:daily:2026-12-01", None)
        .unwrap();
    assert_eq!(j.text, JOURNAL);
    let denied = fx
        .db
        .get_record(&fx.so, "journal", "pierre-emil:daily:2026-12-01", None);
    assert!(
        denied.is_err(),
        "Solveig must not read pierre-emil's journal"
    );
    assert!(
        fx.db
            .list_records(&fx.so, "journal", None, 10)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn second_import_is_a_noop() {
    let fx = fixture();
    fx.import();
    let heads_before = fx.counts("text_heads");
    let versions_before = fx.counts("text_versions");
    let stats = fx.import();
    assert_eq!(stats.chapters.unchanged, 2);
    assert_eq!(stats.briefings.unchanged, 2);
    assert_eq!(stats.journal.unchanged, 1);
    assert_eq!(stats.planning["case"].unchanged, 1);
    assert_eq!(
        stats.chapters.created + stats.chapters.updated + stats.chapters.diverged,
        0
    );
    assert_eq!(fx.counts("text_heads"), heads_before);
    assert_eq!(fx.counts("text_versions"), versions_before);
}

#[test]
fn file_edit_updates_text_and_history_but_db_edit_wins() {
    let fx = fixture();
    fx.import();
    // The vault is edited (source == 'vault'): import takes the new text and versions the old.
    write(
        &fx.vault,
        "journaling/daily/pierre-emil/2026-12-01.md",
        "# Morgon\n\nNy rad.\n",
    );
    let stats = fx.import();
    assert_eq!(stats.journal.updated, 1);
    let hist = fx
        .db
        .record_history(&fx.pe, "journal", "pierre-emil:daily:2026-12-01")
        .unwrap();
    assert_eq!(hist[0].version, 2);
    assert_eq!(hist[1].state, "superseded");
    assert_eq!(hist[1].version, 1);
    let old = fx
        .db
        .get_record(&fx.pe, "journal", "pierre-emil:daily:2026-12-01", Some(1))
        .unwrap();
    assert_eq!(old.text, JOURNAL);

    // A database edit (source != 'vault') wins over a later vault edit: the file's text is
    // preserved as a diverged snapshot (version 0), the db text stays current.
    fx.db
        .put_record(
            &fx.pe,
            "journal",
            "pierre-emil:daily:2026-12-01",
            "# Morgon\n\nRedigerad i databasen.\n",
            "test",
        )
        .unwrap();
    write(
        &fx.vault,
        "journaling/daily/pierre-emil/2026-12-01.md",
        "# Morgon\n\nFilen skriver över?\n",
    );
    let stats = fx.import();
    assert_eq!(stats.journal.diverged, 1);
    let cur = fx
        .db
        .get_record(&fx.pe, "journal", "pierre-emil:daily:2026-12-01", None)
        .unwrap();
    assert_eq!(cur.text, "# Morgon\n\nRedigerad i databasen.\n");
    let hist = fx
        .db
        .record_history(&fx.pe, "journal", "pierre-emil:daily:2026-12-01")
        .unwrap();
    assert!(
        hist.iter()
            .any(|h| h.version == 0 && h.state == "vault-diverged")
    );
}

#[test]
fn search_finds_the_right_chapter_and_respects_kinds() {
    let fx = fixture();
    fx.import();
    let hits = fx
        .db
        .search_records(&fx.pe, "cocktailpartyeffekten", &[], 10, false)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].kind, "chapter");
    assert!(hits[0].id.ends_with(":chapter-01"));
    // Diacritic-insensitive (unicode61 remove_diacritics 2).
    let hits = fx
        .db
        .search_records(&fx.pe, "coherence", &["book".to_string()], 10, false)
        .unwrap();
    assert_eq!(hits.len(), 1);
    // Kind filter: the same word must not leak into journal brief kinds.
    let journal_hits = fx
        .db
        .search_records(&fx.pe, "cohérence", &["journal".to_string()], 10, false)
        .unwrap();
    assert!(journal_hits.is_empty());
    // Solveig only sees shared records: the chapter, never the private journal.
    let hits = fx
        .db
        .search_records(&fx.so, "Känslokluster", &[], 10, false)
        .unwrap();
    assert!(hits.is_empty());
    let hits = fx
        .db
        .search_records(&fx.pe, "Känslokluster", &[], 10, false)
        .unwrap();
    assert_eq!(hits.len(), 1);
}

#[test]
fn import_vault_refuses_after_planning_is_db_sourced() {
    let fx = fixture();
    // Before E11 the old importer behaves exactly as before.
    import_vault(&fx.db, &fx.vault).unwrap();
    fx.import();
    let err = import_vault(&fx.db, &fx.vault).unwrap_err();
    assert!(
        err.to_string().contains("E11"),
        "expected the planning-source guard, got: {err:#}"
    );
    // --legacy-overwrite forces the pre-E11 behaviour.
    koherent::vault::import_vault_with(&fx.db, &fx.vault, true).unwrap();
}

#[test]
fn purge_list_classifies_every_file_and_stays_deterministic() {
    let fx = fixture();
    fx.import();
    let list = purge_list(&fx.db, &fx.vault).unwrap();
    let class_of = |path: &str| {
        list.entries
            .iter()
            .find(|e| e.path == path)
            .unwrap_or_else(|| panic!("missing {path} in purge list"))
            .class
    };
    assert_eq!(
        class_of(&format!("{BOOK_DIR}/chapter-01.md")),
        PurgeClass::Record
    );
    assert_eq!(
        class_of("vault/briefings/2026-12-01.md"),
        PurgeClass::Record
    );
    assert_eq!(
        class_of("journaling/daily/pierre-emil/2026-12-01.md"),
        PurgeClass::Record
    );
    assert_eq!(
        class_of("planning/cases/2026-12-01-test-case.md"),
        PurgeClass::Record
    );
    assert_eq!(
        class_of("ai/workflows/kareoke.md"),
        PurgeClass::SkillDuplicate
    );
    assert_eq!(class_of("ai/templates/faq-ish.md"), PurgeClass::Review);
    assert_eq!(
        class_of("sync/hermes/skills/merlinstruction/kareoke/SKILL.md"),
        PurgeClass::MoveOut
    );
    assert_eq!(class_of("products/keep-me.md"), PurgeClass::Keep);
    // inbox.md and sync-conflict are kept, never imported.
    assert_eq!(class_of("planning/cases/inbox.md"), PurgeClass::Keep);
    assert_eq!(
        class_of("planning/cases/2026-01-01-gammal.sync-conflict-2026.md"),
        PurgeClass::Keep
    );
    assert_eq!(list.total_md, 12);
    assert_eq!(list.record, 6);
    assert_eq!(list.skill_duplicate, 1);
    assert_eq!(list.move_out, 1);
    assert_eq!(list.remaining_after, list.keep + list.review);
    // Deterministic: identical output on a second run.
    let again = purge_list(&fx.db, &fx.vault).unwrap();
    assert_eq!(
        serde_json::to_value(&list).unwrap(),
        serde_json::to_value(&again).unwrap()
    );
    let md = purge_list_markdown(&list);
    assert!(md.contains("kvar i valvet efter godkännande: 4"), "{md}");

    // A diverged file is still a `record` (its exact text is preserved as a snapshot).
    fx.db
        .put_record(
            &fx.pe,
            "journal",
            "pierre-emil:daily:2026-12-01",
            "# Morgon\n\nDatabasen vinner.\n",
            "test",
        )
        .unwrap();
    write(
        &fx.vault,
        "journaling/daily/pierre-emil/2026-12-01.md",
        "# Morgon\n\nGammal filtext.\n",
    );
    fx.import();
    let list = purge_list(&fx.db, &fx.vault).unwrap();
    let e = list
        .entries
        .iter()
        .find(|e| e.path == "journaling/daily/pierre-emil/2026-12-01.md")
        .unwrap();
    assert_eq!(e.class, PurgeClass::Record, "{e:?}");
    assert!(e.detail.contains("divergent"), "{e:?}");
}

#[test]
fn cli_search_and_book_show() {
    let fx = fixture();
    fx.import();
    let out = fx.ko(&[
        "--json",
        "search",
        "cocktailpartyeffekten",
        "--kind",
        "book",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let hits: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(hits[0]["kind"], "chapter");

    let out = fx.ko(&["--json", "book", "show", "thinking"]);
    assert!(out.status.success());
    let detail: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(detail["chapter_count"], 2);

    let out = fx.ko(&["--json", "book", "show", "thinking", "chapter-01"]);
    assert!(out.status.success());
    let ch: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(ch["text"].as_str().unwrap(), CH1);

    let out = fx.ko(&[
        "--json",
        "record",
        "history",
        "journal",
        "pierre-emil:daily:2026-12-01",
    ]);
    assert!(out.status.success());

    // Solveig cannot open pierre-emil's private journal over the CLI either.
    let out = fx.ko(&[
        "--actor",
        "solveig",
        "record",
        "show",
        "journal",
        "pierre-emil:daily:2026-12-01",
    ]);
    assert!(!out.status.success());
}

#[test]
fn mcp_exposes_the_e11_read_tools() {
    let fx = fixture();
    fx.import();
    let list_req = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    let resp = handle_mcp_request(&fx.db, &fx.pe, &list_req).unwrap();
    let names: Vec<&str> = resp["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for want in [
        "koherent_search",
        "koherent_book_show",
        "koherent_record_get",
        "koherent_record_list",
        "koherent_record_history",
    ] {
        assert!(names.contains(&want), "missing tool {want}");
    }
    let call = serde_json::json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "koherent_search", "arguments": {"query": "cocktailpartyeffekten"}},
    });
    let resp = handle_mcp_request(&fx.db, &fx.pe, &call).unwrap();
    let text = resp["result"]["content"][0]["text"].as_str().unwrap();
    let v: Value = serde_json::from_str(text).unwrap();
    assert_eq!(v["hits"][0]["kind"], "chapter");
    // Privacy goes through the same tool path.
    let call = serde_json::json!({
        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": {"name": "koherent_record_get", "arguments": {"kind": "journal", "id": "pierre-emil:daily:2026-12-01"}},
    });
    let resp = handle_mcp_request(&fx.db, &fx.so, &call).unwrap();
    assert_eq!(resp["result"]["isError"], true);
}

struct Http {
    _tmp: TempDir,
    app: Router,
    pe: String,
    so: String,
}

async fn http_fixture() -> Http {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("koherent.db");
    let db = Database::open(&db_path).unwrap();
    let (_, pe) = db.create_api_token("pierre-emil", "test").unwrap();
    let (_, so) = db.create_api_token("solveig", "test").unwrap();
    let vault = tmp.path().join("vault");
    write(&vault, "vault/briefings/2026-12-01.md", BRIEF_SO);
    write(
        &vault,
        "journaling/daily/pierre-emil/2026-12-01.md",
        JOURNAL,
    );
    import_records(&db, &vault, &ImportOptions::default()).unwrap();
    drop(db);
    let state = Arc::new(AppState::with_oidc(db_path, None, None));
    Http {
        _tmp: tmp,
        app: build_router(state),
        pe,
        so,
    }
}

impl Http {
    async fn get(&self, uri: &str, token: Option<&str>) -> (StatusCode, Value) {
        let mut b = Request::builder().method(Method::GET).uri(uri);
        if let Some(t) = token {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        let resp = self
            .app
            .clone()
            .oneshot(b.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
}

#[tokio::test]
async fn rest_search_and_records_are_token_scoped_and_visibility_filtered() {
    let h = http_fixture().await;
    // No token -> 401.
    let (st, _) = h.get("/api/v1/search?q=Känslokluster", None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    // pierre-emil finds his own journal entry.
    let (st, v) = h.get("/api/v1/search?q=Känslokluster", Some(&h.pe)).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["hits"][0]["kind"], "journal");
    // Solveig sees nothing of it, and a direct id gives 403.
    let (st, v) = h.get("/api/v1/search?q=Känslokluster", Some(&h.so)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["hits"].as_array().unwrap().len(), 0);
    let (st, _) = h
        .get(
            "/api/v1/records/journal/pierre-emil:daily:2026-12-01",
            Some(&h.so),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // Listing + history over REST for the owner.
    let (st, v) = h.get("/api/v1/records?kind=journal", Some(&h.pe)).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["records"].as_array().unwrap().len(), 1);
    let (st, v) = h
        .get(
            "/api/v1/records/journal/pierre-emil:daily:2026-12-01/history",
            Some(&h.pe),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["history"][0]["state"], "current");
    // Empty query -> 400, unknown kind -> 400.
    let (st, _) = h.get("/api/v1/search?q=+", Some(&h.pe)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = h.get("/api/v1/records?kind=nope", Some(&h.pe)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

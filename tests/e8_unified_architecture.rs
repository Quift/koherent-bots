use koherent::db::Database;
use koherent::models::{CaseFilter, NewCase, Priority, Status, Visibility};
use koherent::ooda::NewDocument;
use koherent::vault::import_vault;
use rusqlite::{Connection, params};
use std::process::Command;
use tempfile::TempDir;

#[test]
fn unified_wal_migrates_legacy_checklists_and_coexists_with_python_hermes_writes() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("koherent.db");

    // 1. Simulate a pre-E8 SQLite DB with Koherent's old `tasks` checklist table.
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "
            CREATE TABLE actors (id TEXT PRIMARY KEY, kind TEXT NOT NULL, display_name TEXT NOT NULL, oidc_sub TEXT UNIQUE, created_at TEXT NOT NULL);
            CREATE TABLE cases (id TEXT PRIMARY KEY, project_id TEXT, pillar_id TEXT, title TEXT NOT NULL, status TEXT NOT NULL, status_detail TEXT NOT NULL DEFAULT '', priority TEXT NOT NULL DEFAULT 'medium', owner_id TEXT NOT NULL, assignee_id TEXT NOT NULL, visibility TEXT NOT NULL DEFAULT 'shared', agent_state TEXT NOT NULL DEFAULT 'idle', gate_prompt TEXT, workflow_ref TEXT, lock_session TEXT, lock_acquired_at TEXT, is_now INTEGER NOT NULL DEFAULT 0, planned_start TEXT, planned_end TEXT, due_at TEXT, completed_at TEXT, estimated_minutes INTEGER, body_md TEXT NOT NULL DEFAULT '', vault_path TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
            CREATE TABLE tasks (id TEXT PRIMARY KEY, case_id TEXT, project_id TEXT, title TEXT NOT NULL, done INTEGER NOT NULL DEFAULT 0, assignee_id TEXT NOT NULL, is_now INTEGER NOT NULL DEFAULT 0, planned_start TEXT, planned_end TEXT, due_at TEXT, completed_at TEXT, sort_order INTEGER NOT NULL DEFAULT 0, ooda_doc_id TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
            INSERT INTO actors VALUES ('pierre-emil', 'human', 'Pierre-Emil', NULL, '2026-12-09T00:00:00Z');
            INSERT INTO cases (id, title, status, owner_id, assignee_id, created_at, updated_at) VALUES ('case-legacy', 'Legacy Case', 'active', 'pierre-emil', 'pierre-emil', '2026-12-09T00:00:00Z', '2026-12-09T00:00:00Z');
            INSERT INTO tasks (id, case_id, title, done, assignee_id, sort_order, created_at, updated_at) VALUES ('chk-1', 'case-legacy', 'Old checklist row', 0, 'pierre-emil', 1, '2026-12-09T00:00:00Z', '2026-12-09T00:00:00Z');
            ",
        )
        .unwrap();
    }

    // 2. Open with unified E8 Database -> automatically migrates `tasks` -> `case_checklists`
    //    AND creates Hermes 1.0 native `tasks` + `task_*` tables in the SAME WAL file!
    let db = Database::open(&db_path).unwrap();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    let checklists = db.list_tasks_for_case(&pe, "case-legacy").unwrap();
    assert_eq!(checklists.len(), 1);
    assert_eq!(checklists[0].title, "Old checklist row");

    // 3. Concurrent Python write (simulating Hermes 1.0 Python `kanban_db.py`) into the EXACT same WAL file!
    let py_status = Command::new("python3")
        .args([
            "-c",
            r#"
import sqlite3, sys
conn = sqlite3.connect(sys.argv[1], timeout=30.0)
conn.execute("PRAGMA journal_mode=WAL")
conn.execute("PRAGMA busy_timeout=120000")
conn.execute(
    "INSERT INTO tasks (id, title, body, assignee, status, priority, created_by, created_at, workspace_kind, tenant, case_id) "
    "VALUES ('t_py_wal_1', 'Concurrent Python Hermes Card', 'Reviews: critic', 'builder', 'ready', 20, 'hermes', 1765290000, 'scratch', 'koherent', 'case-legacy')"
)
conn.commit()
conn.close()
"#,
            db_path.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(
        py_status.success(),
        "Python WAL write into unified koherent.db failed"
    );

    // 4. Rust immediately sees the Python-inserted Hermes 1.0 card inside the same DB!
    let cards = db.read_hermes1_cards_for_viewer(&pe);
    assert!(
        cards
            .iter()
            .any(|c| c.id == "t_py_wal_1" && c.assignee == "builder")
    );
}

#[test]
fn two_bucket_orgs_nda_fencing_inactive_skip_and_init_client() {
    let tmp = TempDir::new().unwrap();
    let vault = tmp.path().join("vault");
    let db = Database::open_in_memory().unwrap();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    let solveig = db.get_actor("solveig").unwrap().unwrap();

    // 1. Run `init_client_org` ("Strategic Cadence as a Service") for client `acme-corp`
    let (client_org, onboarding_tid) = db.init_client_org(&pe, &vault, "Acme Corp").unwrap();
    assert_eq!(client_org.id, "acme-corp");
    assert_eq!(client_org.bucket, "professional");
    assert_eq!(client_org.kind, "client");
    assert_eq!(client_org.parent_org_id.as_deref(), Some("koherent"));
    assert!(onboarding_tid.starts_with("t_"));
    assert!(vault.join("professional/acme-corp/org.yaml").is_file());
    assert!(
        vault
            .join("professional/acme-corp/pillars/acme-corp-f1-value-creation-offer.md")
            .is_file()
    );
    assert!(
        !vault.join("professional/acme-corp/planning").exists(),
        "new client anatomy retires planning/"
    );

    // Add a confidential case inside `acme-corp` (members: [pierre-emil] ONLY)
    std::fs::create_dir_all(vault.join("professional/acme-corp/cases")).unwrap();
    std::fs::write(
        vault.join("professional/acme-corp/cases/2026-12-09-acme-nda-audit.md"),
        "---\ntype: case\nstatus: active\npriority: high\nowner: pierre-emil\n---\n\n# Acme Confidential M&A Audit\n",
    )
    .unwrap();

    // Also add an `inactive` client org `dormant-co` that MUST be skipped by import_vault & ooda scan
    std::fs::create_dir_all(vault.join("professional/dormant-co/planning/cases")).unwrap();
    std::fs::write(
        vault.join("professional/dormant-co/org.yaml"),
        "bucket: professional\nkind: client\nstatus: inactive\nmembers: [pierre-emil]\nparent_org: koherent\n",
    )
    .unwrap();
    std::fs::write(
        vault.join("professional/dormant-co/planning/cases/2026-10-01-old-case.md"),
        "---\ntype: case\nstatus: active\nowner: pierre-emil\n---\n\n# Should Be Skipped\n",
    )
    .unwrap();

    // 2. Import two-bucket vault!
    let stats = import_vault(&db, &vault).unwrap();
    assert_eq!(stats.orgs_imported, 2);
    assert_eq!(stats.orgs_skipped_inactive, 1);

    // Pierre-Emil sees `acme-corp` case AND onboarding card; Solveig is NDA-fenced out of both!
    assert!(db.get_case(&pe, "2026-12-09-acme-nda-audit").is_ok());
    assert!(
        db.get_case(&solveig, "2026-12-09-acme-nda-audit").is_err(),
        "Solveig must be NDA-fenced from pierre-emil-only client orgs"
    );
    assert!(
        db.read_hermes1_cards_for_viewer(&pe)
            .iter()
            .any(|c| c.id == onboarding_tid)
    );
    assert!(
        !db.read_hermes1_cards_for_viewer(&solveig)
            .iter()
            .any(|c| c.id == onboarding_tid),
        "Solveig must not see client Hermes cards outside her org memberships"
    );

    // Inactive org's case was NOT imported
    assert!(db.get_case(&pe, "2026-10-01-old-case").is_err());

    // 3. Flipping `acme-corp` to `inactive` freezes its Hermes `tasks` card (`scheduled` hold) and persists `org.yaml`!
    let (updated_org, affected, _) = db
        .set_org_status(&pe, "acme-corp", "inactive", None)
        .unwrap();
    assert_eq!(updated_org.status, "inactive");
    assert_eq!(affected, 1);
    let yaml_after =
        std::fs::read_to_string(vault.join("professional/acme-corp/org.yaml")).unwrap();
    assert!(yaml_after.contains("status: inactive"));
    let pe_cards = db.read_hermes1_cards_for_viewer(&pe);
    let frozen = pe_cards.iter().find(|c| c.id == onboarding_tid).unwrap();
    assert_eq!(frozen.status, "scheduled");
}

#[test]
fn archivist_on_worker_exit_verifies_blake3_and_closes_parent_case() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("koherent.db");
    let doc_path = tmp.path().join("deliverable.md");
    std::fs::write(&doc_path, "# Initial Draft\n").unwrap();

    let db = Database::open(&db_path).unwrap();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    let hermes = db.get_actor("hermes").unwrap().unwrap();

    let (case, _) = db
        .create_case(
            &pe,
            NewCase {
                id: Some("2026-12-09-archivist-case".to_string()),
                project_id: None,
                pillar_id: None,
                title: "Write Q4 Executive Brief".to_string(),
                status: Status::Active,
                status_detail: String::new(),
                priority: Priority::High,
                owner_id: "pierre-emil".to_string(),
                assignee_id: "hermes".to_string(),
                visibility: Visibility::Shared,
                workflow_ref: None,
                planned_start: None,
                planned_end: None,
                due_at: None,
                estimated_minutes: None,
                body_md: "Draft brief and verify.".to_string(),
            },
        )
        .unwrap();

    let doc = db
        .register_document(
            &pe,
            NewDocument {
                id: Some("doc_q4_brief".to_string()),
                project_id: None,
                case_id: Some(case.id.clone()),
                title: "Q4 Executive Brief".to_string(),
                file_path: doc_path.display().to_string(),
                doc_kind: "deliverable".to_string(),
                required: true,
                max_age_days: None,
                default_assignee_id: "writer".to_string(),
                workflow_ref: None,
            },
        )
        .unwrap();

    // Dispatch case directly into unified `koherent.db` `tasks` table
    let tid = db.dispatch_case_unified(&pe, &case.id, "writer").unwrap();

    // Simulate `writer` updating the file on disk & `critic` approving -> `tasks.status = 'done'`
    std::fs::write(
        &doc_path,
        "# Final Verified Q4 Executive Brief\nApproved by critic.\n",
    )
    .unwrap();
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE tasks SET status = 'done', ooda_doc_id = ?1, result = 'Approved by critic' WHERE id = ?2",
            params![doc.id, tid],
        )
        .unwrap();
    }

    // Run `archivist` post-exit hook!
    let rep = db.archivist_on_worker_exit(&hermes, Some(&tid)).unwrap();
    assert!(rep.docs_verified >= 1);
    assert_eq!(rep.cases_closed, 1);

    let closed_case = db.get_case(&pe, &case.id).unwrap();
    assert_eq!(closed_case.status, Status::Closed);

    // Verify document hash now matches updated disk file!
    let (scan, _) = db.scan_documents(&pe).unwrap();
    assert_eq!(scan.stale_count, 0);
    assert_eq!(scan.fresh_count, 1);
    assert!(
        db.list_cases(&pe, &CaseFilter::default())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn migrate_vault_cutover_backs_up_reorganizes_strips_active_cases_relinks_docs_and_retires_planning()
 {
    let tmp = TempDir::new().unwrap();
    let vault = tmp.path().join("vault");
    let archive = tmp.path().join("archive");
    let db = Database::open_in_memory().unwrap();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();

    // Seed a mini v3.1 Vault
    for sub in [
        "planning/pillars",
        "planning/cases",
        "planning/contracts/records",
        "people",
        "journaling",
        "products/publix",
        "knowledge",
        "ai/scripts",
    ] {
        std::fs::create_dir_all(vault.join(sub)).unwrap();
    }
    std::fs::write(
        vault.join("planning/pillars/pierre-emil-p1-health.md"),
        "# P1 Health & Energy\nVision prose.\n",
    )
    .unwrap();
    std::fs::write(
        vault.join("planning/cases/2026-12-09-cutover-case.md"),
        "---\ntype: case\nstatus: active\npriority: high\nowner: pierre-emil\n---\n\n# Cutover Case\n- [ ] Step 1\n",
    )
    .unwrap();
    std::fs::write(
        vault.join("people/pierre-emil.md"),
        "# Pierre-Emil\n\n## Aktiva Ärenden\n<!-- ACTIVE-CASES:START -->\n| Old table |\n<!-- ACTIVE-CASES:END -->\n\n## Profile\nKeep this.\n",
    )
    .unwrap();
    std::fs::write(vault.join("people/pierre-emil-cv.md"), "# CV\n").unwrap();
    std::fs::write(vault.join("people/loup.md"), "# Loup\n").unwrap();
    std::fs::write(vault.join("people/alexander-hubel.md"), "# Alexander\n").unwrap();
    std::fs::write(vault.join("journaling/2026-12-09.md"), "Daily note\n").unwrap();
    let publix_doc = vault.join("products/publix/strategy.md");
    std::fs::write(&publix_doc, "# PubliX Strategy\n").unwrap();
    std::fs::write(
        vault.join("planning/contracts/records/signed-nda.pdf"),
        "PDF",
    )
    .unwrap();
    std::fs::write(vault.join("knowledge/books.md"), "# Books\n").unwrap();
    std::fs::write(vault.join("ai/scripts/generate-active-cases.py"), "# old\n").unwrap();

    // Register PubliX deliverable in OODA manifest BEFORE cutover
    let _ = db
        .register_document(
            &pe,
            NewDocument {
                id: Some("doc_publix_strategy".to_string()),
                project_id: None,
                case_id: None,
                title: "PubliX Strategy".to_string(),
                file_path: publix_doc.display().to_string(),
                doc_kind: "deliverable".to_string(),
                required: true,
                max_age_days: None,
                default_assignee_id: "writer".to_string(),
                workflow_ref: None,
            },
        )
        .unwrap();

    // 1. Dry-run touches ZERO files
    let dry = db
        .migrate_vault_cutover(&pe, &vault, &archive, true)
        .unwrap();
    assert!(dry.dry_run);
    assert!(dry.planning_retired);
    assert!(vault.join("planning").is_dir());

    // 2. Live cutover!
    let rep = db
        .migrate_vault_cutover(&pe, &vault, &archive, false)
        .unwrap();
    assert!(!rep.dry_run);
    assert!(rep.backup_blake3.is_some());
    assert!(std::path::Path::new(rep.backup_archive_path.as_ref().unwrap()).is_file());
    assert_eq!(rep.cases_imported, 1);
    assert_eq!(rep.docs_relinked, 1);
    assert!(rep.planning_retired);

    // Verify new Vault anatomy & planning/ retirement
    assert!(
        !vault.join("planning").exists(),
        "planning/ must be retired out of Vault"
    );
    assert!(
        vault
            .join("personal/pierre-emil/pillars/pierre-emil-p1-health.md")
            .is_file()
    );
    assert!(vault.join("personal/pierre-emil/cv.md").is_file());
    assert!(vault.join("personal/famille/people/loup.md").is_file());
    assert!(
        vault
            .join("professional/koherent/people/alexander-hubel.md")
            .is_file()
    );
    assert!(
        vault
            .join("professional/publix/deliverables/strategy.md")
            .is_file()
    );
    assert!(
        vault
            .join("professional/koherent/records/signed-nda.pdf")
            .is_file()
    );
    assert!(vault.join("library/books.md").is_file());
    assert!(vault.join("_system").is_dir());
    assert!(
        !vault
            .join("_system/scripts/generate-active-cases.py")
            .exists()
    );

    // Verify ACTIVE-CASES block was stripped from personal/pierre-emil/profile.md
    let profile_text =
        std::fs::read_to_string(vault.join("personal/pierre-emil/profile.md")).unwrap();
    assert!(!profile_text.contains("ACTIVE-CASES:START"));
    assert!(profile_text.contains("Keep this."));

    // Verify OODA document path was relinked & stays BLAKE3-fresh!
    let doc = db.get_document("doc_publix_strategy").unwrap();
    assert!(
        doc.file_path
            .ends_with("professional/publix/deliverables/strategy.md")
    );
    let (scan, _) = db.scan_documents(&pe).unwrap();
    assert_eq!(scan.fresh_count, 1);
    assert_eq!(scan.missing_count, 0);
}

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use koherent::db::Database;
use koherent::models::{
    AgentState, CaseFilter, FreshnessState, NewCase, Priority, Status, Visibility,
};
use koherent::ooda::NewDocument;
use koherent::server::{AppState, build_router};
use koherent::vault::import_vault;
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt;

#[test]
fn privacy_scoping_isolates_personal_cases_and_shares_family_cases() {
    let db = Database::open_in_memory().unwrap();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    let solveig = db.get_actor("solveig").unwrap().unwrap();

    let (priv_case, _) = db
        .create_case(
            &pe,
            NewCase {
                id: Some("2026-12-09-pe-private-health".to_string()),
                project_id: None,
                pillar_id: None,
                title: "Migraine log check".to_string(),
                status: Status::Active,
                status_detail: String::new(),
                priority: Priority::Medium,
                owner_id: "pierre-emil".to_string(),
                assignee_id: "pierre-emil".to_string(),
                visibility: Visibility::Private,
                workflow_ref: None,
                planned_start: None,
                planned_end: None,
                due_at: None,
                estimated_minutes: Some(15),
                body_md: String::new(),
            },
        )
        .unwrap();

    let (shared_case, _) = db
        .create_case(
            &solveig,
            NewCase {
                id: Some("2026-12-09-merlinstruction-gazette".to_string()),
                project_id: None,
                pillar_id: None,
                title: "Gazette module review".to_string(),
                status: Status::Active,
                status_detail: String::new(),
                priority: Priority::High,
                owner_id: "solveig".to_string(),
                assignee_id: "solveig".to_string(),
                visibility: Visibility::Shared,
                workflow_ref: None,
                planned_start: None,
                planned_end: None,
                due_at: None,
                estimated_minutes: Some(45),
                body_md: String::new(),
            },
        )
        .unwrap();

    let pe_visible = db.list_cases(&pe, &CaseFilter::default()).unwrap();
    assert_eq!(pe_visible.len(), 2);

    let solveig_visible = db.list_cases(&solveig, &CaseFilter::default()).unwrap();
    assert_eq!(solveig_visible.len(), 1);
    assert_eq!(solveig_visible[0].id, shared_case.id);

    // Direct lookup of PE's private case by Solveig is rejected.
    assert!(db.get_case(&solveig, &priv_case.id).is_err());
}

#[test]
fn atomic_agent_claim_lock_and_human_gate_handoff() {
    let db = Database::open_in_memory().unwrap();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    let hermes = db.get_actor("hermes").unwrap().unwrap();
    let claude = db.get_actor("claude-code").unwrap().unwrap();

    let (case, _) = db
        .create_case(
            &pe,
            NewCase {
                id: Some("2026-12-09-qa-pipeline".to_string()),
                project_id: None,
                pillar_id: None,
                title: "Run QA check on digiPlant docs".to_string(),
                status: Status::Active,
                status_detail: String::new(),
                priority: Priority::High,
                owner_id: "pierre-emil".to_string(),
                assignee_id: "hermes".to_string(),
                visibility: Visibility::Shared,
                workflow_ref: Some("ooda-qa".to_string()),
                planned_start: None,
                planned_end: None,
                due_at: None,
                estimated_minutes: None,
                body_md: String::new(),
            },
        )
        .unwrap();
    assert_eq!(case.agent_state, AgentState::Queued);

    // Hermes claims the lock.
    let (claimed, _) = db.claim_case(&hermes, &case.id, "hermes-worker-1").unwrap();
    assert_eq!(claimed.agent_state, AgentState::Running);
    assert_eq!(claimed.lock_session.as_deref(), Some("hermes-worker-1"));

    // Another concurrent agent session attempting to claim gets a lock conflict.
    let err = db
        .claim_case(&claude, &case.id, "claude-session-9")
        .unwrap_err();
    assert!(err.to_string().contains("already locked"));

    // Hermes hits a human decision gate -> hands ball back to Pierre-Emil.
    let (gated, _) = db
        .open_human_gate(
            &hermes,
            &case.id,
            "Approve fast-price vs hourly option in section 3?",
            Some("pierre-emil"),
        )
        .unwrap();
    assert_eq!(gated.status, Status::Blocked);
    assert_eq!(gated.agent_state, AgentState::BlockedOnHuman);
    assert_eq!(gated.assignee_id, "pierre-emil");
    assert!(gated.lock_session.is_none());

    let summary = db.build_summary(&pe).unwrap();
    assert_eq!(summary.human_gates.len(), 1);

    // Pierre-Emil resolves the gate -> returns to Hermes queue.
    let (resolved, _) = db
        .resolve_human_gate(&pe, &case.id, "Use fixed frame per deliverable", "hermes")
        .unwrap();
    assert_eq!(resolved.status, Status::Active);
    assert_eq!(resolved.agent_state, AgentState::Queued);
    assert_eq!(resolved.assignee_id, "hermes");
}

#[test]
fn ooda_document_loop_detects_missing_and_upstream_blake3_drift() {
    let tmp = TempDir::new().unwrap();
    let spec_path = tmp.path().join("spec.md");
    let deliverable_path = tmp.path().join("deliverable.md");

    std::fs::write(&spec_path, "# Spec v1\nInitial requirements.").unwrap();

    let db = Database::open_in_memory().unwrap();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    let hermes = db.get_actor("hermes").unwrap().unwrap();

    let spec_doc = db
        .register_document(
            &pe,
            NewDocument {
                id: Some("doc_spec".to_string()),
                project_id: None,
                case_id: None,
                title: "Architecture Spec".to_string(),
                file_path: spec_path.display().to_string(),
                doc_kind: "spec".to_string(),
                required: true,
                max_age_days: None,
                default_assignee_id: "pierre-emil".to_string(),
                workflow_ref: None,
            },
        )
        .unwrap();
    assert_eq!(spec_doc.freshness_state, FreshnessState::Fresh);

    // Deliverable does NOT exist yet on disk.
    let deliv_doc = db
        .register_document(
            &pe,
            NewDocument {
                id: Some("doc_deliv".to_string()),
                project_id: None,
                case_id: None,
                title: "Client Implementation Guide".to_string(),
                file_path: deliverable_path.display().to_string(),
                doc_kind: "deliverable".to_string(),
                required: true,
                max_age_days: None,
                default_assignee_id: "hermes".to_string(),
                workflow_ref: Some("update-guide".to_string()),
            },
        )
        .unwrap();
    assert_eq!(deliv_doc.freshness_state, FreshnessState::Missing);

    db.add_document_dependency(&deliv_doc.id, &spec_doc.id)
        .unwrap();

    // 1. OODA scan detects missing required deliverable and opens a task for Hermes.
    let (report1, _) = db.scan_documents(&pe).unwrap();
    assert_eq!(report1.missing_count, 1);
    assert_eq!(report1.tasks_created_or_open, 1);
    assert_eq!(db.list_open_ooda_tasks().unwrap().len(), 1);

    // 2. Hermes writes the deliverable and verifies it -> OODA task closes automatically!
    std::fs::write(&deliverable_path, "# Guide v1\nAligned with Spec v1.").unwrap();
    db.verify_document(&hermes, &deliv_doc.id).unwrap();
    assert_eq!(db.list_open_ooda_tasks().unwrap().len(), 0);

    let (report2, _) = db.scan_documents(&pe).unwrap();
    assert_eq!(report2.fresh_count, 2);
    assert_eq!(report2.stale_count, 0);
    assert_eq!(report2.missing_count, 0);

    // 3. Upstream spec is edited -> BLAKE3 changes -> OODA scan marks downstream deliverable STALE!
    std::fs::write(&spec_path, "# Spec v2\nAdded Zitadel OIDC requirement.").unwrap();
    let (report3, _) = db.scan_documents(&pe).unwrap();
    assert_eq!(report3.stale_count, 1);
    assert_eq!(report3.findings[0].doc_id, "doc_deliv");
    assert!(report3.findings[0].reason.contains("Upstream document"));
    let open_ooda = db.list_open_ooda_tasks().unwrap();
    assert_eq!(open_ooda.len(), 1);
    assert_eq!(open_ooda[0].assignee_id, "hermes");

    // 4. Hermes updates downstream deliverable & runs verify -> fresh again and task auto-closed!
    std::fs::write(&deliverable_path, "# Guide v2\nUpdated for Zitadel OIDC.").unwrap();
    db.verify_document(&hermes, &deliv_doc.id).unwrap();
    assert_eq!(db.list_open_ooda_tasks().unwrap().len(), 0);
    let (report4, _) = db.scan_documents(&pe).unwrap();
    assert_eq!(report4.fresh_count, 2);
}

#[test]
fn vault_importer_parses_hierarchy_links_and_checkboxes_idempotently() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("planning/pillars")).unwrap();
    std::fs::create_dir_all(root.join("planning/projects")).unwrap();
    std::fs::create_dir_all(root.join("planning/cases")).unwrap();

    std::fs::write(
        root.join("planning/pillars/pierre-emil-p1-health-vitality.md"),
        "# P1: Hälsa & Vitalitet\nBody",
    )
    .unwrap();

    std::fs::write(
        root.join("planning/projects/2026-12-09-demo-proj.md"),
        "---\ntype: project\nstatus: active\npriority: high\nowner: pierre-emil\n---\n# Projekt: Demo Proj\n`products/koherent/demo/`\n",
    )
    .unwrap();

    std::fs::write(
        root.join("planning/cases/2026-12-09-demo-case.md"),
        "---\ntype: case\nstatus: active\npriority: critical\nowner: pierre-emil\n---\n# Ärende: Demo Case\n- **Projekt:** [[planning/projects/2026-12-09-demo-proj|Demo Proj]]\n## Uppgifter\n- [x] Write contract (done 2026-12-09)\n- [ ] Ship binary\n",
    )
    .unwrap();

    let db = Database::open_in_memory().unwrap();
    let stats1 = import_vault(&db, root).unwrap();
    assert_eq!(stats1.pillars_imported, 1);
    assert_eq!(stats1.projects_imported, 1);
    assert_eq!(stats1.cases_imported, 1);
    assert_eq!(stats1.tasks_imported, 2);

    // Re-running import is idempotent (no duplicate tasks or errors).
    let stats2 = import_vault(&db, root).unwrap();
    assert_eq!(stats2.cases_imported, 1);
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    let tasks = db.list_tasks_for_case(&pe, "2026-12-09-demo-case").unwrap();
    assert_eq!(tasks.len(), 2);
    assert!(tasks[0].done);
    assert_eq!(tasks[0].completed_at.as_deref(), Some("2026-12-09"));
    assert!(!tasks[1].done);
}

#[tokio::test]
async fn http_api_enforces_bearer_tokens_and_serves_summary() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("api_test.db");
    let db = Database::open(&db_path).unwrap();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    let (_tok_id, raw_token) = db.create_api_token("pierre-emil", "bar-widget").unwrap();
    let (c, _) = db
        .create_case(
            &pe,
            NewCase {
                id: Some("2026-12-09-bar-test".to_string()),
                project_id: None,
                pillar_id: None,
                title: "Build Omarchy Widget".to_string(),
                status: Status::Active,
                status_detail: String::new(),
                priority: Priority::High,
                owner_id: "pierre-emil".to_string(),
                assignee_id: "pierre-emil".to_string(),
                visibility: Visibility::Shared,
                workflow_ref: None,
                planned_start: None,
                planned_end: None,
                due_at: None,
                estimated_minutes: None,
                body_md: String::new(),
            },
        )
        .unwrap();
    db.set_now_case(&pe, &c.id).unwrap();

    let state = Arc::new(AppState::new(db_path, None));
    let app = build_router(state);

    // 1. Unauthenticated request -> 401 Unauthorized.
    let unauth_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/summary")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);

    // 2. Authenticated request with Bearer token -> 200 OK with active Now case.
    let auth_resp = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/summary")
                .header("Authorization", format!("Bearer {raw_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(auth_resp.status(), StatusCode::OK);
    let body_bytes = auth_resp.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(json["now_case"]["id"], "2026-12-09-bar-test");
}

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use koherent::db::Database;
use koherent::mcp::handle_mcp_request;
use koherent::models::{NewCase, Priority, Status, Visibility};
use koherent::oidc::base64url_encode;
use koherent::server::{AppState, build_router};
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt;

#[test]
fn mcp_jsonrpc_claims_hermes_job_and_opens_human_gate() {
    let db = Database::open_in_memory().unwrap();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    let hermes = db.get_actor("hermes").unwrap().unwrap();

    let (case, _) = db
        .create_case(
            &pe,
            NewCase {
                id: Some("2026-12-09-hermes-doc-audit".to_string()),
                project_id: None,
                pillar_id: None,
                title: "Audit Merlinstruction module 4 references".to_string(),
                status: Status::Active,
                status_detail: String::new(),
                priority: Priority::Critical,
                owner_id: "pierre-emil".to_string(),
                assignee_id: "hermes".to_string(),
                visibility: Visibility::Shared,
                workflow_ref: Some("programme-famille".to_string()),
                planned_start: None,
                planned_end: None,
                due_at: None,
                estimated_minutes: Some(30),
                body_md: "Verify citations.".to_string(),
            },
        )
        .unwrap();

    // 1. MCP initialize
    let init_resp = handle_mcp_request(
        &db,
        &hermes,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {}
        }),
    )
    .unwrap();
    assert_eq!(init_resp["result"]["serverInfo"]["name"], "koherent");

    // 2. MCP notification returns None
    assert!(
        handle_mcp_request(
            &db,
            &hermes,
            &serde_json::json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
        )
        .is_none()
    );

    // 3. MCP tools/call -> koherent_next_agent_job claims the queued case atomically!
    let claim_resp = handle_mcp_request(
        &db,
        &hermes,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "koherent_next_agent_job",
                "arguments": { "session_id": "hermes-cron-42" }
            }
        }),
    )
    .unwrap();
    assert_eq!(claim_resp["result"]["isError"], false);
    let payload_text = claim_resp["result"]["content"][0]["text"].as_str().unwrap();
    assert!(payload_text.contains(&case.id));

    // Calling next_agent_job again from a different session finds queue empty because case is locked!
    let second_resp = handle_mcp_request(
        &db,
        &hermes,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "koherent_next_agent_job",
                "arguments": { "session_id": "hermes-cron-99" }
            }
        }),
    )
    .unwrap();
    let second_text = second_resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(second_text.contains("\"job\": null"));

    // 4. Hermes opens a human gate via MCP -> ball moves to pierre-emil (`blocked_on_human`).
    let gate_resp = handle_mcp_request(
        &db,
        &hermes,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "koherent_open_gate",
                "arguments": {
                    "case_id": case.id,
                    "prompt": "Confirm Gottman citation edition before PDF export?",
                    "target_human": "pierre-emil"
                }
            }
        }),
    )
    .unwrap();
    assert_eq!(gate_resp["result"]["isError"], false);
    assert_eq!(db.build_summary(&pe).unwrap().human_gates.len(), 1);
}

#[tokio::test]
async fn caldav_serves_rfc5545_vevents_vtodos_and_davx5_basic_auth() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("caldav_test.db");
    let db = Database::open(&db_path).unwrap();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    let (_tok_id, raw_token) = db.create_api_token("pierre-emil", "davx5-pixel11").unwrap();

    let _ = db
        .create_case(
            &pe,
            NewCase {
                id: Some("2026-12-17-orebro-filming".to_string()),
                project_id: None,
                pillar_id: None,
                title: "digiPlant filming, Örebro".to_string(),
                status: Status::Active,
                status_detail: String::new(),
                priority: Priority::High,
                owner_id: "pierre-emil".to_string(),
                assignee_id: "pierre-emil".to_string(),
                visibility: Visibility::Shared,
                workflow_ref: None,
                planned_start: Some("2026-12-17T09:00:00Z".to_string()),
                planned_end: Some("2026-12-17T16:00:00Z".to_string()),
                due_at: Some("2026-12-18".to_string()),
                estimated_minutes: Some(420),
                body_md: String::new(),
            },
        )
        .unwrap();

    let state = Arc::new(AppState::with_oidc(db_path, None, None));
    let app = build_router(state);

    // 1. /.well-known/caldav redirects to /caldav/
    let wk = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/.well-known/caldav")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(wk.status(), StatusCode::MOVED_PERMANENTLY);

    // 2. HTTP Basic Auth (`pierre-emil:<koh_token>`) as sent by DAVx5 on GrapheneOS
    let basic_creds = base64url_encode(format!("pierre-emil:{raw_token}").as_bytes());
    let propfind = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PROPFIND")
                .uri("/caldav/")
                .header(header::AUTHORIZATION, format!("Basic {basic_creds}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(propfind.status(), StatusCode::MULTI_STATUS);

    let ics_resp = app
        .oneshot(
            Request::builder()
                .uri("/caldav/pierre-emil/calendar.ics")
                .header(header::AUTHORIZATION, format!("Basic {basic_creds}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ics_resp.status(), StatusCode::OK);
    let body = ics_resp.into_body().collect().await.unwrap().to_bytes();
    let ics_text = String::from_utf8(body.to_vec()).unwrap();
    assert!(ics_text.contains("BEGIN:VCALENDAR\r\n"));
    assert!(ics_text.contains("BEGIN:VEVENT\r\n"));
    assert!(ics_text.contains("DTSTART:20261217T090000Z\r\n"));
    assert!(ics_text.contains("SUMMARY:digiPlant filming\\, Örebro\r\n"));
    assert!(ics_text.contains("BEGIN:VTODO\r\n"));
    assert!(ics_text.contains("DUE;VALUE=DATE:20261218\r\n"));
}

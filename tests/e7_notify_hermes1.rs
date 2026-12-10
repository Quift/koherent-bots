use koherent::caldav::build_icalendar_feed;
use koherent::db::Database;
use koherent::hermes1::read_hermes1_cards_snapshot;
use koherent::mcp::handle_mcp_request;
use koherent::models::{AgentState, NewCase, NewNotification, Priority, Status, Visibility};
use rusqlite::{Connection, params};
use tempfile::TempDir;

#[test]
fn koherent_notify_supports_replace_key_scoping_mcp_and_ack() {
    let db = Database::open_in_memory().unwrap();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    let solveig = db.get_actor("solveig").unwrap().unwrap();
    let hermes = db.get_actor("hermes").unwrap().unwrap();

    // 1. Hermes calls `koherent_notify` via MCP JSON-RPC with replace_key = "build-42"
    let mcp_resp = handle_mcp_request(
        &db,
        &hermes,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "koherent_notify",
                "arguments": {
                    "recipient": "pierre-emil",
                    "urgency": "normal",
                    "title": "Exporting Module 4 (40%)",
                    "body": "Rendering slides...",
                    "replace_key": "build-42"
                }
            }
        }),
    )
    .unwrap();
    assert_eq!(mcp_resp["result"]["isError"], false);

    let pe_notifs = db.list_unread_notifications(&pe).unwrap();
    assert_eq!(pe_notifs.len(), 1);
    let first_id = pe_notifs[0].id.clone();
    assert!(pe_notifs[0].delivered_desktop_at.is_none());

    // Solveig does NOT receive a personal Pierre-Emil notification
    assert!(db.list_unread_notifications(&solveig).unwrap().is_empty());

    // Desktop bar acknowledges toast delivery
    db.ack_notification_desktop(&first_id).unwrap();
    assert!(
        db.get_notification(&first_id)
            .unwrap()
            .delivered_desktop_at
            .is_some()
    );

    // 2. Sending again with same `replace_key` updates in-place AND resets `delivered_desktop_at` so bar re-toasts!
    let (updated, _) = db
        .send_notification(
            &hermes,
            NewNotification {
                recipient_id: "pierre-emil".to_string(),
                urgency: "critical".to_string(),
                title: "Module 4 Ready for Review".to_string(),
                body: "All slides exported cleanly.".to_string(),
                glyph: Some("\u{F012C}".to_string()),
                sticky: true,
                case_id: None,
                action_kind: Some("open_panel".to_string()),
                replace_key: Some("build-42".to_string()),
            },
        )
        .unwrap();
    assert_eq!(updated.id, first_id);
    assert_eq!(updated.urgency, "critical");
    assert!(updated.sticky);
    assert!(updated.delivered_desktop_at.is_none());
    assert_eq!(db.list_unread_notifications(&pe).unwrap().len(), 1);

    // 3. Broadcast `both` reaches both Pierre-Emil and Solveig
    let _ = db
        .send_notification(
            &hermes,
            NewNotification {
                recipient_id: "both".to_string(),
                urgency: "normal".to_string(),
                title: "Hourly NAS Backup Verified".to_string(),
                body: "Snapshot BLAKE3 verified on Zyxel NAS.".to_string(),
                glyph: None,
                sticky: false,
                case_id: None,
                action_kind: None,
                replace_key: None,
            },
        )
        .unwrap();
    assert_eq!(db.list_unread_notifications(&pe).unwrap().len(), 2);
    assert_eq!(db.list_unread_notifications(&solveig).unwrap().len(), 1);

    // 4. Dismissing 'all' for Pierre-Emil clears his inbox
    db.dismiss_notification(&pe, "all").unwrap();
    assert!(db.list_unread_notifications(&pe).unwrap().is_empty());
}

#[test]
fn hermes1_two_way_kanban_sync_dispatch_structured_wait_reply_and_done() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("koherent.db");
    let hermes_db_path = tmp.path().join("kanban.db");

    let db = Database::open(&db_path).unwrap();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();

    // 1. Create a case in Koherent and dispatch it to Hermes 1.0 ("Olympus") kanban.db
    let (case, _) = db
        .create_case(
            &pe,
            NewCase {
                id: Some("2026-12-09-hermes1-sync-demo".to_string()),
                project_id: None,
                pillar_id: None,
                title: "Verify Gottman bibliography".to_string(),
                status: Status::Active,
                status_detail: String::new(),
                priority: Priority::Critical,
                owner_id: "pierre-emil".to_string(),
                assignee_id: "pierre-emil".to_string(),
                visibility: Visibility::Shared,
                workflow_ref: None,
                planned_start: None,
                planned_end: None,
                due_at: Some("2026-12-12".to_string()),
                estimated_minutes: Some(45),
                body_md: "Check 2015 edition page numbers.".to_string(),
            },
        )
        .unwrap();

    let hid = db
        .dispatch_case_to_hermes1(&pe, &case.id, &hermes_db_path, "default")
        .unwrap();
    assert!(hid.starts_with("hk_"));

    // Idempotent re-dispatch returns the exact same Hermes 1.0 card ID
    let hid2 = db
        .dispatch_case_to_hermes1(&pe, &case.id, &hermes_db_path, "default")
        .unwrap();
    assert_eq!(hid, hid2);

    // 2. Simulate a native card created directly inside Hermes 1.0 (e.g. via Telegram / Desktop)
    //    AND simulate Hermes moving our dispatched card to `blocked` with a structured wait comment!
    let hconn = Connection::open(&hermes_db_path).unwrap();
    hconn
        .execute(
            "INSERT INTO tasks (id, title, body, assignee, status, priority, created_by, created_at, workspace_kind, goal_mode)
             VALUES ('hk_native99', 'Draft weekly newsletter', 'From Telegram', 'default', 'running', 20, 'telegram', 1765290000, 'scratch', 1)",
            [],
        )
        .unwrap();
    hconn
        .execute(
            "UPDATE tasks SET status = 'blocked', block_kind = 'human_confirmation' WHERE id = ?1",
            params![hid],
        )
        .unwrap();
    hconn
        .execute(
            "INSERT INTO task_comments (task_id, author, body, created_at) VALUES (?1, 'hermes', ?2, 1765290100)",
            params![hid, "Use 2015 Seven Principles edition or 1999 hardcover?"],
        )
        .unwrap();

    // 3. Run two-way sync!
    let report = db
        .sync_with_hermes1(&pe, &hermes_db_path, "default")
        .unwrap();
    assert_eq!(report.imported_from_hermes, 1);
    assert_eq!(report.gates_synced, 1);

    // Native Hermes card was mirrored into Koherent as running!
    let mirrored = db.get_case(&pe, "hermes-hk_native99").unwrap();
    assert_eq!(mirrored.agent_state, AgentState::Running);
    assert_eq!(mirrored.assignee_id, "hermes");

    // Dispatched card opened a human gate; the notification is panel-only
    // (already marked desktop-delivered, so the bar never pops a duplicate of
    // Hermes Desktop's own kanban `blocked` notification).
    let gated = db.get_case(&pe, &case.id).unwrap();
    assert_eq!(gated.status, Status::Blocked);
    assert_eq!(gated.agent_state, AgentState::BlockedOnHuman);
    assert_eq!(
        gated.gate_prompt.as_deref(),
        Some("Use 2015 Seven Principles edition or 1999 hardcover?")
    );
    let notifs = db.list_unread_notifications(&pe).unwrap();
    let gate_notif = notifs
        .iter()
        .find(|n| n.replace_key.as_deref() == Some(&format!("hermes-gate:{hid}")))
        .expect("gate stays visible in the Tasks panel");
    assert!(
        gate_notif.delivered_desktop_at.is_some(),
        "no Omarchy popup"
    );
    assert!(!gate_notif.sticky);
    assert_ne!(gate_notif.action_kind.as_deref(), Some("approve_gate"));

    // 4. Human replies inline from Omarchy `Tasks` panel -> unblocks Hermes 1.0 card back to `ready`!
    db.reply_and_unblock_hermes1(&pe, &case.id, "Use the 2015 edition", &hermes_db_path)
        .unwrap();
    let hstatus_after: String = hconn
        .query_row(
            "SELECT status FROM tasks WHERE id = ?1",
            params![hid],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hstatus_after, "ready");
    let unblocked = db.get_case(&pe, &case.id).unwrap();
    assert_eq!(unblocked.status, Status::Active);
    assert_eq!(unblocked.agent_state, AgentState::Queued);

    // 4b. Worker hands off to its reviewer (`review`): that waits for critic,
    //     not for a human -> no gate, no new notification at all.
    hconn
        .execute(
            "UPDATE tasks SET status = 'review' WHERE id = ?1",
            params![hid],
        )
        .unwrap();
    let before = db.list_unread_notifications(&pe).unwrap().len();
    let report_review = db
        .sync_with_hermes1(&pe, &hermes_db_path, "default")
        .unwrap();
    assert_eq!(report_review.gates_synced, 0);
    let in_review = db.get_case(&pe, &case.id).unwrap();
    assert_ne!(in_review.agent_state, AgentState::BlockedOnHuman);
    assert!(in_review.gate_prompt.is_none());
    assert_eq!(db.list_unread_notifications(&pe).unwrap().len(), before);

    // 5. Hermes 1.0 finishes the card (`status = 'done'`) -> sync closes Koherent case & notifies owner!
    hconn
        .execute(
            "UPDATE tasks SET status = 'done', result = 'All 14 citations verified against 2015 edition.' WHERE id = ?1",
            params![hid],
        )
        .unwrap();
    let report2 = db
        .sync_with_hermes1(&pe, &hermes_db_path, "default")
        .unwrap();
    assert_eq!(report2.completed_synced, 1);
    let closed = db.get_case(&pe, &case.id).unwrap();
    assert_eq!(closed.status, Status::Closed);
    let done_notif = db
        .list_unread_notifications(&pe)
        .unwrap()
        .into_iter()
        .find(|n| n.replace_key.as_deref() == Some(&format!("hermes-done:{hid}")))
        .expect("completion listed in the Tasks panel");
    assert!(
        done_notif.delivered_desktop_at.is_some(),
        "Hermes Desktop owns the popup"
    );
    assert!(
        !db.list_unread_notifications(&pe)
            .unwrap()
            .iter()
            .any(|n| n.replace_key.as_deref() == Some(&format!("hermes-gate:{hid}"))),
        "a done card leaves no stale gate alert behind"
    );

    // Snapshot reader returns live cards for the bar panel
    let snap = read_hermes1_cards_snapshot(&hermes_db_path);
    assert_eq!(snap.len(), 2);
}

#[test]
fn icalendar_feed_emits_all_day_due_vevents_for_intemporel_bar_calendar() {
    let db = Database::open_in_memory().unwrap();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();

    let _ = db
        .create_case(
            &pe,
            NewCase {
                id: Some("2026-12-15-deadline-only".to_string()),
                project_id: None,
                pillar_id: None,
                title: "Submit Q4 VAT return".to_string(),
                status: Status::Active,
                status_detail: String::new(),
                priority: Priority::High,
                owner_id: "pierre-emil".to_string(),
                assignee_id: "pierre-emil".to_string(),
                visibility: Visibility::Private,
                workflow_ref: None,
                planned_start: None,
                planned_end: None,
                due_at: Some("2026-12-15".to_string()),
                estimated_minutes: None,
                body_md: String::new(),
            },
        )
        .unwrap();

    let ics = build_icalendar_feed(&db, &pe).unwrap();
    assert!(ics.contains("UID:due-2026-12-15-deadline-only@work.koherent.se\r\n"));
    assert!(ics.contains("DTSTART;VALUE=DATE:20261215\r\n"));
    assert!(ics.contains("DTEND;VALUE=DATE:20261216\r\n"));
    assert!(ics.contains("SUMMARY:[DUE] Submit Q4 VAT return\r\n"));
}

//! E13 acceptance tests: AI-Native Sales & CRM Pipelines.

use koherent::crm::{
    BatchCreateDealsRequest, CrmAccountFilter, NewCrmAccount, NewCrmContact, NewCrmInteraction,
    NewCrmPipeline, NewCrmStage,
};
use koherent::db::Database;
use koherent::mcp::handle_mcp_request;
use koherent::models::OrgRecord;
use tempfile::TempDir;

fn setup_db() -> (TempDir, Database) {
    let dir = TempDir::new().unwrap();
    let db = Database::open(&dir.path().join("koherent.db")).unwrap();
    db.upsert_org(&OrgRecord {
        id: "publierai".into(),
        bucket: "professional".into(),
        kind: "internal".into(),
        status: "active".into(),
        members: vec!["pierre-emil".into()],
        parent_org_id: None,
        root_dir: None,
        updated_at: String::new(),
    })
    .unwrap();
    (dir, db)
}

#[test]
fn ai_native_crm_mass_create_dispatch_artifacts_and_tenant_fence() {
    let (_dir, db) = setup_db();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    let solveig = db.get_actor("solveig").unwrap().unwrap();

    // 1. Populate Universe accounts under publierai (pe-only) and merlinstruction (shared)
    let a1 = db
        .crm_upsert_account(
            &pe,
            NewCrmAccount {
                org_id: "publierai".into(),
                name: "Siljan News".into(),
                segment: "lokalpress".into(),
                country: "SE".into(),
                tier: "A".into(),
                size_signal: "Vita fläckar-stöd 5.92 Mkr".into(),
                why_now: "Lokallagret statsfinansierat — riks/utrikes ovanpå".into(),
                decision_maker_role: "Chefredaktör / VD".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let a2 = db
        .crm_upsert_account(
            &pe,
            NewCrmAccount {
                org_id: "publierai".into(),
                name: "Folkbladet Västerbotten".into(),
                segment: "lokalpress".into(),
                country: "SE".into(),
                tier: "A".into(),
                why_now: "5 kommuner utan fast redaktion".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let _b1 = db
        .crm_upsert_account(
            &pe,
            NewCrmAccount {
                org_id: "publierai".into(),
                name: "Liten Blogg AB".into(),
                segment: "nyhetsbrev".into(),
                country: "SE".into(),
                tier: "C".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let _pod = db
        .crm_upsert_account(
            &pe,
            NewCrmAccount {
                org_id: "merlinstruction".into(),
                name: "Famille & Éducation Podcast".into(),
                segment: "podcast-wave-1".into(),
                country: "FR".into(),
                tier: "A".into(),
                ..Default::default()
            },
        )
        .unwrap();

    // Add a verified contact on a1
    let c1 = db
        .crm_upsert_contact(
            &pe,
            NewCrmContact {
                org_id: "publierai".into(),
                account_id: Some(a1.id.clone()),
                name: "Anna Chefredaktör".into(),
                role: "Chefredaktör".into(),
                email: "anna@siljannews.se".into(),
                contact_quality: "Personlig, publicerad".into(),
                source_url: "https://siljannews.se/om-oss".into(),
                ..Default::default()
            },
        )
        .unwrap();

    // 2. Tenant fence: Solveig sees merlinstruction, NOT publierai
    let solveig_accs = db
        .crm_list_accounts(&solveig, &CrmAccountFilter::default())
        .unwrap();
    assert_eq!(solveig_accs.len(), 1);
    assert_eq!(solveig_accs[0].org_id, "merlinstruction");
    assert!(db.crm_get_account(&solveig, &a1.id).is_err());

    // 3. Create an AI-Native B2B pipeline (10 preset stages)
    let board = db
        .crm_create_pipeline(
            &pe,
            NewCrmPipeline {
                id: Some("publierai-lokalpress-sv".into()),
                org_id: "publierai".into(),
                name: "Publierai Lokalpress SE".into(),
                preset: Some("ai-native-b2b".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(board.columns.len(), 10);
    assert_eq!(board.columns[0].stage.stage_kind, "intake");
    assert_eq!(board.columns[1].stage.stage_kind, "agent");
    assert_eq!(board.columns[4].stage.stage_kind, "gate");

    // 4. Mass-create deals on Tier A lokalpress in SE (should create 2, skip on second run)
    let batch1 = db
        .crm_batch_create_deals(
            &pe,
            BatchCreateDealsRequest {
                pipeline_id: "publierai-lokalpress-sv".into(),
                filter: CrmAccountFilter {
                    org_id: Some("publierai".into()),
                    segment: Some("lokalpress".into()),
                    country: Some("SE".into()),
                    tier: Some("A".into()),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(batch1.created.len(), 2);
    assert_eq!(batch1.skipped_existing, 0);

    let d1 = batch1
        .created
        .iter()
        .find(|d| d.account_id == a1.id)
        .unwrap();
    assert_eq!(d1.primary_contact_id.as_deref(), Some(c1.id.as_str()));

    // Idempotent re-run skips both existing deals
    let batch2 = db
        .crm_batch_create_deals(
            &pe,
            BatchCreateDealsRequest {
                pipeline_id: "publierai-lokalpress-sv".into(),
                filter: CrmAccountFilter {
                    org_id: Some("publierai".into()),
                    segment: Some("lokalpress".into()),
                    country: Some("SE".into()),
                    tier: Some("A".into()),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(batch2.created.len(), 0);
    assert_eq!(batch2.skipped_existing, 2);

    // 5. Move d1 into stage 4 ("Bygg gåva / material", agent=builder, auto_create_case=true)
    let moved_agent = db
        .crm_move_deal(&pe, &d1.id, "4", None, Some("Starta prospekt-PDF"))
        .unwrap();
    let case_id = moved_agent
        .dispatched_case_id
        .expect("agent stage with auto_create_case should dispatch a case");
    assert_eq!(moved_agent.deal.active_case_id.as_deref(), Some(case_id.as_str()));
    assert_eq!(moved_agent.deal.active_case_state.as_deref(), Some("queued"));

    // Verify dispatched case carries account why_now context & builder assignee
    let dispatched_case = db.get_case(&pe, &case_id).unwrap();
    assert_eq!(dispatched_case.assignee_id, "builder");
    assert!(dispatched_case.body_md.contains("Vita fläckar-stöd"));
    assert!(dispatched_case.body_md.contains("anna@siljannews.se"));

    // 6. Attach generated gift PDF artifact
    let with_art = db
        .crm_attach_artifact(
            &pe,
            &d1.id,
            "gift_pdf",
            "Prospekt-dragning Siljan News",
            "/home/pierre-emil/Documents/professional/publierai/hitlist/dragning/siljan.pdf",
        )
        .unwrap();
    assert_eq!(with_art.artifacts.len(), 1);

    // 7. Move to stage 5 ("Godkänn utskick", kind=gate) -> blocked_on_human case!
    let moved_gate = db.crm_move_deal(&pe, &d1.id, "5", None, None).unwrap();
    assert_eq!(
        moved_gate.deal.active_case_state.as_deref(),
        Some("blocked_on_human")
    );

    // 8. Log email_sent -> updates contact.last_contacted_at
    db.crm_log_interaction(
        &pe,
        NewCrmInteraction {
            deal_id: Some(d1.id.clone()),
            kind: "email_sent".into(),
            summary: "Skickade prospekt-PDF till Anna".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let contacts_after = db
        .crm_list_contacts(&pe, Some("publierai"), Some(&a1.id), None, None)
        .unwrap();
    assert!(contacts_after[0].last_contacted_at.is_some());

    // 9. Batch-move remaining deal in stage 1 to stage 2 (Kontaktjakt)
    let bm = db
        .crm_batch_move_deals(
            &pe,
            "publierai-lokalpress-sv",
            Some("1"),
            "2",
            vec![],
            Some(false),
        )
        .unwrap();
    assert_eq!(bm.len(), 1);
    assert_eq!(bm[0].deal.account_id, a2.id);
    assert!(bm[0].dispatched_case_id.is_none());

    // 10. Move d1 to Won -> status becomes won
    let won = db.crm_move_deal(&pe, &d1.id, "9", None, None).unwrap();
    assert_eq!(won.deal.status, "won");

    // 11. Custom stage addition works
    let custom_st = db
        .crm_add_stage(
            &pe,
            "publierai-lokalpress-sv",
            NewCrmStage {
                name: "Uppföljning 30d".into(),
                stage_kind: "human".into(),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(custom_st.position, 11);

    // 12. Tag updates, multi-tag AND filtering & facets
    let tagged = db
        .crm_update_account_tags(
            &pe,
            &a1.id,
            &["Vita-Flackar".into(), "prio-jan".into()],
            &[],
            None,
        )
        .unwrap();
    assert_eq!(tagged.tags, vec!["prio-jan", "vita-flackar"]);
    let by_tag = db
        .crm_list_accounts(
            &pe,
            &CrmAccountFilter {
                org_id: Some("publierai".into()),
                tag: Some("vita-flackar,prio-jan".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(by_tag.len(), 1);
    assert_eq!(by_tag[0].id, a1.id);
    let facets = db.crm_account_facets(&pe, Some("publierai")).unwrap();
    assert!(facets.tags.iter().any(|(t, n)| t == "vita-flackar" && *n == 1));

    // 13. M:N deal_contacts: link an external connector/referral from another org + unlink
    let ext_contact = db
        .crm_upsert_contact(
            &pe,
            NewCrmContact {
                org_id: "koherent".into(),
                name: "Alexander Connector".into(),
                role: "CEO".into(),
                email: "alex@publix.io".into(),
                relation: "partner".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let dcs = db
        .crm_link_deal_contact(&pe, &d1.id, &ext_contact.id, "connector", false, "Intro via PubliX")
        .unwrap();
    assert_eq!(dcs.len(), 2); // primary c1 + external connector
    assert!(dcs.iter().any(|dc| dc.contact_id == ext_contact.id && dc.deal_role == "connector"));
    let dcs_after = db.crm_unlink_deal_contact(&pe, &d1.id, &ext_contact.id).unwrap();
    assert_eq!(dcs_after.len(), 1);

    // 14. MCP tool call roundtrip
    let mcp_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 42,
        "method": "tools/call",
        "params": {
            "name": "koherent_crm_board",
            "arguments": { "pipeline_id": "publierai-lokalpress-sv" }
        }
    });
    let resp = handle_mcp_request(&db, &pe, &mcp_req).unwrap();
    assert!(resp["error"].is_null(), "unexpected mcp error: {resp}");
    let text = resp["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("Siljan News"));
}

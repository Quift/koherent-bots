//! `designer` (Hermes profile for visual identity and layered scenes) is a seeded agent actor,
//! so a case can be assigned to it through the CLI/REST paths, not only via MCP `ensure_actor`.

use koherent::db::Database;
use koherent::models::{NewCase, Priority, Status, Visibility};
use tempfile::TempDir;

fn new_case(assignee: &str) -> NewCase {
    NewCase {
        id: Some(format!("2026-12-21-designer-case-{assignee}")),
        project_id: None,
        pillar_id: None,
        title: format!("Scene for {assignee}"),
        status: Status::Active,
        status_detail: String::new(),
        priority: Priority::Medium,
        owner_id: "pierre-emil".to_string(),
        assignee_id: assignee.to_string(),
        visibility: Visibility::Shared,
        workflow_ref: None,
        planned_start: None,
        planned_end: None,
        due_at: None,
        estimated_minutes: None,
        body_md: String::new(),
    }
}

#[test]
fn designer_is_seeded_as_agent_and_can_be_assigned_a_case() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("koherent.db");
    let db = Database::open(&db_path).unwrap();

    let designer = db
        .get_actor("designer")
        .unwrap()
        .expect("designer actor is seeded");
    assert_eq!(designer.id, "designer");
    assert_eq!(designer.kind, "agent");
    assert_eq!(
        designer.display_name,
        "Designer (Visual Identity & Scenes, Opus)"
    );

    // Foreign key `cases.assignee_id REFERENCES actors(id)` accepts it without `ensure_actor`.
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    let (case, _) = db.create_case(&pe, new_case("designer")).unwrap();
    assert_eq!(case.assignee_id, "designer");

    // Seeding is INSERT OR IGNORE: reopening an existing database keeps the actor.
    drop(db);
    let db = Database::open(&db_path).unwrap();
    assert!(db.get_actor("designer").unwrap().is_some());
}

/// A case assigned to `designer` must reach the *designer* Hermes profile, not the default one
/// (`Bridge::profile_for` only keeps an assignee that is listed in `DEFAULT_PROFILES`).
#[test]
fn designer_is_a_hermes_profile_the_bridge_routes_to() {
    assert!(
        koherent::bridge::DEFAULT_PROFILES.contains(&"designer"),
        "bridge DEFAULT_PROFILES lacks designer: {:?}",
        koherent::bridge::DEFAULT_PROFILES
    );
}

use chrono::{Duration, Utc};
use koherent::db::Database;
use koherent::models::{CaseFilter, NewCase, Priority, Project, Status, Visibility};
use koherent::storage::{COLD_MANIFEST_FILENAME, stream_blake3_and_size};
use std::os::unix::fs::PermissionsExt;
use tempfile::TempDir;

#[test]
fn hot_cold_tiering_preserves_markdown_verifies_blake3_and_rehydrates() {
    let tmp = TempDir::new().unwrap();
    let products_dir = tmp.path().join("products/merlinstruction/film-elever");
    let nas_cold = tmp.path().join("zyxel-nas/cold");
    std::fs::create_dir_all(products_dir.join("export")).unwrap();

    // 1. Create a lightweight Markdown script (should NEVER be evicted) + heavy video export.
    let script_md = products_dir.join("script.md");
    let video_mp4 = products_dir.join("export/elever-1080p.mp4");
    std::fs::write(&script_md, "# Film Élever — Script\nKeep local always.").unwrap();
    let fake_video_bytes: Vec<u8> = (0..131_072).map(|i| (i % 251) as u8).collect(); // 128 KiB
    std::fs::write(&video_mp4, &fake_video_bytes).unwrap();
    let (expected_video_hash, _) = stream_blake3_and_size(&video_mp4).unwrap();

    let db = Database::open_in_memory().unwrap();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    db.upsert_project(
        &Project {
            id: "2026-09-25-film-elever".to_string(),
            contract_id: None,
            goal_id: None,
            pillar_id: None,
            title: "Film Élever".to_string(),
            status: Status::Closed,
            status_detail: "v1 exported".to_string(),
            priority: Priority::High,
            owner_id: "pierre-emil".to_string(),
            visibility: Visibility::Shared,
            deadline: None,
            products_dir: Some(products_dir.display().to_string()),
            storage_tier: "hot".to_string(),
            vault_path: None,
            org_id: None,
            created_at: "2026-09-25".to_string(),
            updated_at: (Utc::now() - Duration::days(10)).to_rfc3339(),
        },
        "",
    )
    .unwrap();

    // 2. Dry-run reports exact reclaimable bytes without deleting anything.
    let dry = db
        .offload_project_media(&pe, "2026-09-25-film-elever", &nas_cold, 10_000, true)
        .unwrap();
    assert_eq!(dry.files_offloaded, 1);
    assert_eq!(dry.files_kept_local, 1);
    assert_eq!(dry.bytes_reclaimed, 131_072);
    assert!(video_mp4.is_file());

    // 3. Real offload moves ONLY the heavy .mp4 to NAS, keeps script.md local, and writes .koherent-cold.json.
    let off = db
        .offload_project_media(&pe, "2026-09-25-film-elever", &nas_cold, 10_000, false)
        .unwrap();
    assert_eq!(off.files_offloaded, 1);
    assert!(script_md.is_file(), "Markdown file must remain local");
    assert!(
        !video_mp4.exists(),
        "Heavy video file evicted after NAS verification"
    );
    assert!(products_dir.join(COLD_MANIFEST_FILENAME).is_file());
    assert_eq!(
        db.get_project(&pe, "2026-09-25-film-elever")
            .unwrap()
            .storage_tier,
        "cold_nas"
    );

    // 4. Re-hydrate pulls the .mp4 back from NAS, verifies BLAKE3, removes cold stub, and flips back to hot!
    let hyd = db
        .hydrate_project_media(&pe, "2026-09-25-film-elever")
        .unwrap();
    assert_eq!(hyd.files_restored, 1);
    assert_eq!(hyd.bytes_restored, 131_072);
    assert!(video_mp4.is_file());
    assert!(!products_dir.join(COLD_MANIFEST_FILENAME).exists());
    let (restored_hash, _) = stream_blake3_and_size(&video_mp4).unwrap();
    assert_eq!(restored_hash, expected_video_hash);
    assert_eq!(
        db.get_project(&pe, "2026-09-25-film-elever")
            .unwrap()
            .storage_tier,
        "hot"
    );
}

#[test]
fn verify_before_evict_never_deletes_local_file_if_nas_write_fails() {
    let tmp = TempDir::new().unwrap();
    let products_dir = tmp.path().join("products/digiplant/films");
    let broken_nas = tmp.path().join("readonly-nas");
    std::fs::create_dir_all(&products_dir).unwrap();
    std::fs::create_dir_all(&broken_nas).unwrap();

    // Make NAS mount read-only to simulate disconnected/unwritable NAS share.
    let mut perms = std::fs::metadata(&broken_nas).unwrap().permissions();
    perms.set_mode(0o555);
    std::fs::set_permissions(&broken_nas, perms).unwrap();

    let raw_clip = products_dir.join("interview-take1.mov");
    std::fs::write(&raw_clip, vec![42u8; 65_536]).unwrap();

    let db = Database::open_in_memory().unwrap();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    db.upsert_project(
        &Project {
            id: "2026-12-02-digiplant".to_string(),
            contract_id: None,
            goal_id: None,
            pillar_id: None,
            title: "digiPlant Films".to_string(),
            status: Status::Closed,
            status_detail: String::new(),
            priority: Priority::High,
            owner_id: "pierre-emil".to_string(),
            visibility: Visibility::Shared,
            deadline: None,
            products_dir: Some(products_dir.display().to_string()),
            storage_tier: "hot".to_string(),
            vault_path: None,
            org_id: None,
            created_at: "2026-12-02".to_string(),
            updated_at: Utc::now().to_rfc3339(),
        },
        "",
    )
    .unwrap();

    let res = db.offload_project_media(&pe, "2026-12-02-digiplant", &broken_nas, 10_000, false);
    assert!(
        res.is_err(),
        "Offload must fail when NAS cannot be written/verified"
    );
    assert!(
        raw_clip.is_file(),
        "Local original video MUST remain untouched when NAS verification fails!"
    );

    // Restore permissions so TempDir cleanup succeeds cleanly.
    let mut restore = std::fs::metadata(&broken_nas).unwrap().permissions();
    restore.set_mode(0o755);
    std::fs::set_permissions(&broken_nas, restore).unwrap();
}

#[test]
fn grace_window_protects_recently_closed_projects_and_hourly_backup_creates_valid_sqlite_snapshot()
{
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("live.db");
    let recent_dir = tmp.path().join("products/recent");
    let old_dir = tmp.path().join("products/old");
    let nas_cold = tmp.path().join("nas/cold");
    let nas_backup = tmp.path().join("nas/backups");
    std::fs::create_dir_all(&recent_dir).unwrap();
    std::fs::create_dir_all(&old_dir).unwrap();

    std::fs::write(recent_dir.join("cut.mp4"), vec![7u8; 32_768]).unwrap();
    std::fs::write(old_dir.join("archive.mp4"), vec![9u8; 32_768]).unwrap();
    std::fs::write(recent_dir.join("notes.md"), "Client notes").unwrap();

    let db = Database::open(&db_path).unwrap();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();

    // Recently closed (1 day ago) -> inside 7-day grace window!
    db.upsert_project(
        &Project {
            id: "proj-recent".to_string(),
            contract_id: None,
            goal_id: None,
            pillar_id: None,
            title: "Recent Client Edit".to_string(),
            status: Status::Closed,
            status_detail: String::new(),
            priority: Priority::Medium,
            owner_id: "pierre-emil".to_string(),
            visibility: Visibility::Shared,
            deadline: None,
            products_dir: Some(recent_dir.display().to_string()),
            storage_tier: "hot".to_string(),
            vault_path: None,
            org_id: None,
            created_at: "2026-12-01".to_string(),
            updated_at: (Utc::now() - Duration::days(1)).to_rfc3339(),
        },
        "",
    )
    .unwrap();

    // Closed 14 days ago -> past 7-day grace window!
    db.upsert_project(
        &Project {
            id: "proj-old".to_string(),
            contract_id: None,
            goal_id: None,
            pillar_id: None,
            title: "Completed October Project".to_string(),
            status: Status::Closed,
            status_detail: String::new(),
            priority: Priority::Medium,
            owner_id: "pierre-emil".to_string(),
            visibility: Visibility::Shared,
            deadline: None,
            products_dir: Some(old_dir.display().to_string()),
            storage_tier: "hot".to_string(),
            vault_path: None,
            org_id: None,
            created_at: "2026-10-01".to_string(),
            updated_at: (Utc::now() - Duration::days(14)).to_rfc3339(),
        },
        "",
    )
    .unwrap();

    let _ = db
        .create_case(
            &pe,
            NewCase {
                id: Some("case-in-backup".to_string()),
                project_id: Some("proj-recent".to_string()),
                pillar_id: None,
                title: "Verify backup integrity".to_string(),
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

    let sweep = db
        .sweep_inactive_project_media(&pe, &nas_cold, 7, 10_000, false)
        .unwrap();
    assert_eq!(sweep.projects_in_grace_window, 1);
    assert_eq!(sweep.projects_offloaded, 1);
    assert!(
        recent_dir.join("cut.mp4").is_file(),
        "1-day-old closed project stays hot during 7-day grace window"
    );
    assert!(
        !old_dir.join("archive.mp4").exists(),
        "14-day-old closed project offloads to NAS"
    );

    // Run hourly online SQLite VACUUM INTO + incremental file backup to NAS!
    let backup_rep = db
        .run_hourly_nas_backup(&pe, &nas_backup, std::slice::from_ref(&recent_dir))
        .unwrap();
    assert!(!backup_rep.db_blake3.is_empty());
    assert_eq!(backup_rep.files_synced, 2);

    // Open the NAS backup SQLite snapshot directly and verify our case is inside!
    let restored_db = Database::open(&nas_backup.join("db/koherent-latest.db")).unwrap();
    let cases = restored_db.list_cases(&pe, &CaseFilter::default()).unwrap();
    assert_eq!(cases.len(), 1);
    assert_eq!(cases[0].id, "case-in-backup");
}

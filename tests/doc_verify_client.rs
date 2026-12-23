//! Acceptance tests: document verification must work from the laptop.
//!
//! Card `t_08aeea57` (tester). The living-room `koherentd` cannot read
//! `/home/pierre-emil/Documents` (the login is `pierre`, `ProtectHome=tmpfs` hides `/home`), so
//! `POST /api/v1/documents/{id}/verify` has to stop hashing `documents.file_path` server-side when
//! the caller already knows the file. These tests pin the four agreed behaviours at the real
//! boundaries — the compiled CLI in client mode (`KOHERENT_URL`) and the axum REST route:
//!
//! 1. `koherent doc verify <id>` in client mode reads the file on the laptop, computes BLAKE3 +
//!    size + mtime itself and POSTs them; the server answers with the document in `fresh`.
//! 2. `POST /api/v1/documents/{id}/verify` with `{blake3_hash, size_bytes, last_modified_at}`
//!    stores exactly those values and never touches the filesystem. Without a body the current
//!    behaviour (hash `file_path`) stays unchanged.
//! 3. A body with a missing field, a wrong type or a malformed BLAKE3 hash is rejected with
//!    `400` and nothing is written ("en felaktig hash avvisas inte tyst").
//! 4. With `KOHERENT_VAULT_MIRROR` set, a `KOHERENT_VAULT_DIR/Documents/...` path is translated
//!    into the nightly NAS mirror (`personal/x` and `professional/x` at the root, everything else
//!    under `_archive/vault-mirror/`) before hashing; a miss says
//!    `file is not in the NAS mirror yet`, never `missing file`.
//! 5. The old `ClientError::unsupported("doc verify")` wall is gone: client-mode verify is a real
//!    command with a real error, not exit code 2 "stöds inte i klientläge".
//!
//! Nothing here asserts on private functions: every check goes through the CLI process, the HTTP
//! route, or the SQLite rows the route wrote (read back with a plain connection, exactly what a
//! human would inspect).

use chrono::{DateTime, Utc};
use koherent::client::RemoteConfig;
use koherent::db::Database;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_koherent");

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn blake3_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// Writes `content` to `path`, creating parents. Returns the absolute path.
fn write_file(path: &Path, content: &[u8]) -> PathBuf {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
    path.to_path_buf()
}

fn mtime_rfc3339(path: &Path) -> String {
    let modified = std::fs::metadata(path)
        .unwrap()
        .modified()
        .expect("file has an mtime");
    DateTime::<Utc>::from(modified).to_rfc3339()
}

fn ts_millis(s: &str) -> i64 {
    DateTime::parse_from_rfc3339(s)
        .unwrap_or_else(|e| panic!("not an RFC3339 timestamp: {s:?} ({e})"))
        .timestamp_millis()
}

// ---------------------------------------------------------------------------
// Database fixtures
// ---------------------------------------------------------------------------

/// Opens (migrates + seeds default actors/orgs) `path`, mints a pierre-emil token and inserts the
/// given documents. Documents carry no case/project, so they are shared and visible to the token
/// owner (`document_visible_to`).
fn make_db(path: &Path, docs: &[(&str, &Path)]) -> String {
    let token = {
        let db = Database::open(path).unwrap();
        db.create_api_token("pierre-emil", "test").unwrap().1
    };
    let sql = Connection::open(path).unwrap();
    sql.busy_timeout(Duration::from_secs(5)).unwrap();
    for (id, file_path) in docs {
        sql.execute(
            "INSERT INTO documents
                (id, title, file_path, doc_kind, required, freshness_state, default_assignee_id)
             VALUES (?1, ?1, ?2, 'deliverable', 1, 'missing', 'hermes')",
            params![id, file_path.to_string_lossy().to_string()],
        )
        .unwrap();
    }
    token
}

#[derive(Debug, PartialEq, Eq)]
struct DocRow {
    freshness: String,
    hash: Option<String>,
    size: Option<i64>,
    last_verified_at: Option<String>,
    last_modified_at: Option<String>,
}

fn doc_row(db: &Path, id: &str) -> DocRow {
    let conn = Connection::open(db).unwrap();
    conn.busy_timeout(Duration::from_secs(5)).unwrap();
    conn.query_row(
        "SELECT freshness_state, blake3_hash, size_bytes, last_verified_at, last_modified_at
         FROM documents WHERE id = ?1",
        params![id],
        |r| {
            Ok(DocRow {
                freshness: r.get(0)?,
                hash: r.get(1)?,
                size: r.get(2)?,
                last_verified_at: r.get(3)?,
                last_modified_at: r.get(4)?,
            })
        },
    )
    .unwrap()
}

// ---------------------------------------------------------------------------
// Server process (killed on drop) — same shape as tests/e10b_client_mode.rs
// ---------------------------------------------------------------------------

struct Server {
    child: Child,
    port: u16,
    token: String,
}

impl Server {
    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
    fn cfg(&self) -> RemoteConfig {
        RemoteConfig::new(&self.url(), &self.token).unwrap()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Spawns `koherent serve` on `port` against `db` and waits until `/api/v1/health` answers.
/// `extra_env` is applied to the *server* process only (used for the NAS mirror fallback), so the
/// test process environment can never leak into the daemon under test.
fn start_server(db: &Path, port: u16, token: &str, extra_env: &[(&str, &Path)]) -> Server {
    let overall = Instant::now() + Duration::from_secs(15);
    loop {
        let mut cmd = Command::new(BIN);
        cmd.args([
            "--db",
            db.to_str().unwrap(),
            "serve",
            "--bind",
            &format!("127.0.0.1:{port}"),
        ])
        .env_remove("KOHERENT_URL")
        .env_remove("KOHERENT_TOKEN")
        .env_remove("KOHERENT_TOKEN_FILE")
        .env_remove("KOHERENT_ACTOR")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        for (key, value) in extra_env {
            cmd.env(key, value);
        }
        let child = cmd.spawn().expect("spawn koherent serve");
        let mut server = Server {
            child,
            port,
            token: token.to_string(),
        };
        let cfg = server.cfg();
        let health_deadline = Instant::now() + Duration::from_secs(6);
        loop {
            if matches!(server.child.try_wait(), Ok(Some(_))) {
                break; // process exited (e.g. bind failed) -> respawn
            }
            if cfg.get("/api/v1/health").is_ok() {
                return server;
            }
            if Instant::now() > health_deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        drop(server);
        assert!(
            Instant::now() < overall,
            "koherent serve never became healthy on 127.0.0.1:{port}"
        );
        std::thread::sleep(Duration::from_millis(150));
    }
}

// ---------------------------------------------------------------------------
// CLI + HTTP invocation
// ---------------------------------------------------------------------------

/// Client mode: `KOHERENT_URL` + token set; `KOHERENT_DB` points at a path that must stay absent.
fn run_remote_raw(server: &Server, fallback_db: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .env("KOHERENT_URL", server.url())
        .env("KOHERENT_TOKEN", &server.token)
        .env("KOHERENT_DB", fallback_db)
        .env_remove("KOHERENT_ACTOR")
        .env_remove("KOHERENT_TOKEN_FILE")
        .arg("--json")
        .args(args)
        .output()
        .unwrap()
}

/// Raw REST call so HTTP status codes are observable (the CLI turns every non-2xx into one error
/// string).
fn post(server: &Server, path: &str, body: Option<&Value>) -> (u16, Value) {
    let resp = server.cfg().request("POST", path, body).unwrap();
    let v = serde_json::from_slice(&resp.body).unwrap_or(Value::Null);
    (resp.status, v)
}

fn verify_path(id: &str) -> String {
    format!("/api/v1/documents/{id}/verify")
}

// ---------------------------------------------------------------------------
// 1. The client hashes the file itself
// ---------------------------------------------------------------------------

#[test]
fn client_verify_hashes_the_file_on_the_laptop() {
    let tmp = TempDir::new().unwrap();
    let laptop_file = write_file(
        &tmp.path().join("laptop/vault/plan.md"),
        b"# Plan\n\nKlientens innehall.\n",
    );
    let local_bytes = std::fs::read(&laptop_file).unwrap();

    let db = tmp.path().join("server/koherent.db");
    let fallback = tmp.path().join("fallback/koherent.db");
    let token = make_db(&db, &[("doc-plan", &laptop_file)]);
    let server = start_server(&db, free_port(), &token, &[]);

    let out = run_remote_raw(&server, &fallback, &["doc", "verify", "doc-plan"]);
    assert!(
        out.status.success(),
        "client-mode `doc verify` must hash the local file and post it, got {:?}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "`doc verify --json`: stdout is not JSON ({e}):\n{}",
            String::from_utf8_lossy(&out.stdout)
        )
    });
    // Local mode prints the Document itself; a REST wrapper may nest it under `document`.
    let doc = v.get("document").unwrap_or(&v);

    assert_eq!(doc["id"], "doc-plan", "{v}");
    assert_eq!(
        doc["freshness_state"], "fresh",
        "server must answer with the document in `fresh`: {v}"
    );
    assert_eq!(
        doc["blake3_hash"].as_str(),
        Some(blake3_hex(&local_bytes).as_str()),
        "the stored hash must be the BLAKE3 of the file on the laptop: {v}"
    );
    assert_eq!(
        doc["size_bytes"].as_i64(),
        Some(local_bytes.len() as i64),
        "{v}"
    );
    assert!(
        doc["last_verified_at"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "last_verified_at must be set: {v}"
    );
    let lm = doc["last_modified_at"]
        .as_str()
        .unwrap_or_else(|| panic!("last_modified_at missing: {v}"));
    assert!(
        (ts_millis(lm) - ts_millis(&mtime_rfc3339(&laptop_file))).abs() <= 1000,
        "last_modified_at ({lm}) must be the file's mtime on the laptop ({})",
        mtime_rfc3339(&laptop_file)
    );

    // The server-side row proves the POST actually landed, not just the printed answer.
    let row = doc_row(&db, "doc-plan");
    assert_eq!(row.freshness, "fresh", "{row:?}");
    assert_eq!(row.hash, Some(blake3_hex(&local_bytes)), "{row:?}");
    assert_eq!(row.size, Some(local_bytes.len() as i64), "{row:?}");

    assert!(
        !fallback.exists(),
        "client mode silently created the local database during `doc verify`"
    );
}

// ---------------------------------------------------------------------------
// 2. The server stores a posted hash without touching the filesystem
// ---------------------------------------------------------------------------

#[test]
fn server_accepts_posted_hash_without_touching_the_filesystem() {
    let tmp = TempDir::new().unwrap();
    // A real file here, but with *different* content than the posted hash: the posted values must
    // win, which proves the handler never re-hashed `file_path`.
    let on_disk = write_file(
        &tmp.path().join("laptop/on-disk.md"),
        b"on-disk innehall som inte ska hashas\n",
    );
    let db = tmp.path().join("server/koherent.db");
    let token = make_db(&db, &[("doc-posted", &on_disk)]);
    let server = start_server(&db, free_port(), &token, &[]);

    let posted_bytes = b"posted payload fran datorn\n";
    let posted_hash = blake3_hex(posted_bytes);
    let posted_mtime = "2026-12-20T09:30:00+00:00";
    let (status, v) = post(
        &server,
        &verify_path("doc-posted"),
        Some(&json!({
            "blake3_hash": posted_hash,
            "size_bytes": posted_bytes.len(),
            "last_modified_at": posted_mtime,
        })),
    );
    assert_eq!(status, 200, "{v}");

    let row = doc_row(&db, "doc-posted");
    assert_eq!(row.freshness, "fresh", "{row:?}");
    assert_eq!(
        row.hash,
        Some(posted_hash.clone()),
        "the posted hash must be stored as-is, not the hash of {on_disk:?}: {row:?}"
    );
    assert_eq!(row.size, Some(posted_bytes.len() as i64), "{row:?}");
    let lm = row
        .last_modified_at
        .as_deref()
        .unwrap_or_else(|| panic!("last_modified_at not written: {row:?}"));
    assert_eq!(ts_millis(lm), ts_millis(posted_mtime), "{row:?}");
    assert!(
        row.last_verified_at
            .as_deref()
            .is_some_and(|s| !s.is_empty()),
        "{row:?}"
    );

    // The answer carries the same document (the CLI relays it unchanged).
    let doc = v.get("document").unwrap_or(&v);
    assert_eq!(
        doc["blake3_hash"].as_str(),
        Some(posted_hash.as_str()),
        "{v}"
    );
    assert_eq!(doc["freshness_state"], "fresh", "{v}");
}

/// Item 2, second half: no body keeps today's behaviour — hash the file at `file_path`.
#[test]
fn verify_without_body_still_hashes_the_file_path() {
    let tmp = TempDir::new().unwrap();
    let file = write_file(
        &tmp.path().join("laptop/real.md"),
        b"riktig fil pa servern\n",
    );
    let bytes = std::fs::read(&file).unwrap();
    let db = tmp.path().join("server/koherent.db");
    let token = make_db(&db, &[("doc-nobody", &file)]);
    let server = start_server(&db, free_port(), &token, &[]);

    let (status, v) = post(&server, &verify_path("doc-nobody"), None);
    assert_eq!(status, 200, "bodyless verify must keep working: {v}");

    let row = doc_row(&db, "doc-nobody");
    assert_eq!(row.freshness, "fresh", "{row:?}");
    assert_eq!(row.hash, Some(blake3_hex(&bytes)), "{row:?}");
    assert_eq!(row.size, Some(bytes.len() as i64), "{row:?}");
}

// ---------------------------------------------------------------------------
// 3. A bad hash body is rejected, not silently swallowed
// ---------------------------------------------------------------------------

#[test]
fn verify_rejects_malformed_hash_bodies_with_400_and_writes_nothing() {
    let tmp = TempDir::new().unwrap();
    let db = tmp.path().join("server/koherent.db");
    // The file path does not exist: a 200 here could only come from the body being ignored.
    let missing_file = tmp.path().join("laptop/never-created.md");
    let token = make_db(&db, &[("doc-guard", &missing_file)]);
    let server = start_server(&db, free_port(), &token, &[]);

    let seed_hash = "a".repeat(64);
    let sql = Connection::open(&db).unwrap();
    sql.busy_timeout(Duration::from_secs(5)).unwrap();
    sql.execute(
        "UPDATE documents
         SET freshness_state = 'stale', blake3_hash = ?1, size_bytes = 1,
             last_verified_at = ?2, last_modified_at = '2026-12-01T00:00:00+00:00'
         WHERE id = 'doc-guard'",
        params![seed_hash, "2026-12-01T00:00:00+00:00"],
    )
    .unwrap();
    drop(sql);
    let before = doc_row(&db, "doc-guard");

    let bad_bodies = [
        ("empty object (missing every field)", json!({})),
        (
            "missing blake3_hash",
            json!({"size_bytes": 5, "last_modified_at": "2026-12-20T09:30:00+00:00"}),
        ),
        (
            "missing size_bytes",
            json!({"blake3_hash": "b".repeat(64), "last_modified_at": "2026-12-20T09:30:00+00:00"}),
        ),
        (
            "size_bytes of the wrong type",
            json!({"blake3_hash": "b".repeat(64), "size_bytes": "five",
                   "last_modified_at": "2026-12-20T09:30:00+00:00"}),
        ),
        (
            "blake3_hash that is not a BLAKE3 hex digest",
            json!({"blake3_hash": "abcd", "size_bytes": 5,
                   "last_modified_at": "2026-12-20T09:30:00+00:00"}),
        ),
    ];

    for (label, body) in &bad_bodies {
        let (status, v) = post(&server, &verify_path("doc-guard"), Some(body));
        assert_eq!(
            status, 400,
            "a verify body with {label} must be rejected with 400, got {status}: {v}"
        );
        assert!(
            v["error"].as_str().is_some_and(|e| !e.is_empty()),
            "400 answers should explain the rejection, got: {v}"
        );
        assert_eq!(
            doc_row(&db, "doc-guard"),
            before,
            "a rejected verify body with {label} must not write anything"
        );
    }
}

// ---------------------------------------------------------------------------
// 4. NAS mirror fallback
// ---------------------------------------------------------------------------

#[test]
fn verify_maps_documents_paths_into_the_nas_mirror() {
    let tmp = TempDir::new().unwrap();
    let vault = tmp.path().join("home/pierre-emil"); // the laptop layout, invisible to the server
    let mirror = tmp.path().join("mnt/nas/Documents");
    std::fs::create_dir_all(&vault).unwrap();

    // Only the mirror has these files; the untranslated laptop paths stay absent.
    let personal = write_file(&mirror.join("personal/journals/dag.md"), b"personligt\0nr1");
    let professional = write_file(
        &mirror.join("professional/acme/brief.md"),
        b"professionellt\0nr2",
    );
    let archived = write_file(
        &mirror.join("_archive/vault-mirror/planning/contracts/records/elavtal-vattenfall.md"),
        b"elavtal vattenfall\0nr3",
    );
    // Decoys with different contents: the translation must land on the documented location, not on
    // a same-named file in the other half of the mirror.
    let archived_decoy = write_file(
        &mirror.join("planning/contracts/records/elavtal-vattenfall.md"),
        b"fel kopia i roten",
    );
    let personal_decoy = write_file(
        &mirror.join("_archive/vault-mirror/personal/journals/dag.md"),
        b"fel kopia i arkivet",
    );
    let professional_decoy = write_file(
        &mirror.join("_archive/vault-mirror/professional/other/fil.md"),
        b"fel kopia i arkivet",
    );

    let path_of = |rel: &str| vault.join("Documents").join(rel);
    let personal_path = path_of("personal/journals/dag.md");
    let professional_path = path_of("professional/acme/brief.md");
    let archived_path = path_of("planning/contracts/records/elavtal-vattenfall.md");
    for p in [&personal_path, &professional_path, &archived_path] {
        assert!(
            !p.exists(),
            "test setup: the untranslated path {p:?} must not exist"
        );
    }

    let db = tmp.path().join("server/koherent.db");
    let token = make_db(
        &db,
        &[
            ("doc-personal", &personal_path),
            ("doc-professional", &professional_path),
            ("doc-archived", &archived_path),
        ],
    );
    let server = start_server(
        &db,
        free_port(),
        &token,
        &[
            ("KOHERENT_VAULT_DIR", &vault),
            ("KOHERENT_VAULT_MIRROR", &mirror),
        ],
    );

    for (id, mirrored, decoy) in [
        ("doc-personal", &personal, &personal_decoy),
        ("doc-professional", &professional, &professional_decoy),
        ("doc-archived", &archived, &archived_decoy),
    ] {
        let expected = blake3_hex(&std::fs::read(mirrored).unwrap());
        let (status, v) = post(&server, &verify_path(id), None);
        assert_eq!(
            status, 200,
            "bodyless verify must hash the NAS mirror copy of {id} ({mirrored:?}), got {status}: {v}"
        );
        let row = doc_row(&db, id);
        assert_eq!(row.freshness, "fresh", "{id}: {row:?}");
        assert_eq!(
            row.hash,
            Some(expected.clone()),
            "{id} must be hashed from {mirrored:?}, not from the laptop path or a decoy"
        );
        assert_eq!(
            row.size,
            Some(std::fs::metadata(mirrored).unwrap().len() as i64),
            "{id}: {row:?}"
        );
        let decoy_hash = blake3_hex(&std::fs::read(decoy).unwrap());
        assert_ne!(
            row.hash,
            Some(decoy_hash),
            "{id} was hashed from the decoy {decoy:?} — the mirror layout mapping is wrong"
        );
    }
}

#[test]
fn verify_reports_nas_mirror_miss_without_saying_missing_file() {
    let tmp = TempDir::new().unwrap();
    let vault = tmp.path().join("home/pierre-emil");
    let mirror = tmp.path().join("mnt/nas/Documents");
    std::fs::create_dir_all(&vault).unwrap();
    std::fs::create_dir_all(&mirror).unwrap();

    // Today's file: not in the nightly 03:30 mirror yet, and not readable by the server otherwise.
    let today = vault.join("Documents/planning/2026-12-23-dagens.md");
    let db = tmp.path().join("server/koherent.db");
    let token = make_db(&db, &[("doc-today", &today)]);
    let server = start_server(
        &db,
        free_port(),
        &token,
        &[
            ("KOHERENT_VAULT_DIR", &vault),
            ("KOHERENT_VAULT_MIRROR", &mirror),
        ],
    );

    let before = doc_row(&db, "doc-today");
    let (status, v) = post(&server, &verify_path("doc-today"), None);
    assert_eq!(
        status, 409,
        "a file that is only missing from the NAS mirror is the same conflict as today's \
         missing-file answer, got {status}: {v}"
    );
    let error = v["error"].as_str().unwrap_or("");
    assert!(
        error.contains("file is not in the NAS mirror yet"),
        "the mirror miss must say `file is not in the NAS mirror yet`, got: {error:?}"
    );
    assert!(
        !error.contains("missing file"),
        "the mirror miss must never be reported as `missing file`, got: {error:?}"
    );
    assert_eq!(
        doc_row(&db, "doc-today"),
        before,
        "a mirror miss must not write anything"
    );
}

// ---------------------------------------------------------------------------
// 5. The unsupported wall is gone
// ---------------------------------------------------------------------------

#[test]
fn client_mode_doc_verify_is_no_longer_unsupported() {
    let tmp = TempDir::new().unwrap();
    let db = tmp.path().join("server/koherent.db");
    let fallback = tmp.path().join("fallback/koherent.db");
    let token = make_db(&db, &[]);
    let server = start_server(&db, free_port(), &token, &[]);

    // An unknown document: the command must fail like any other command would, but never with the
    // old "stöds inte i klientläge" wall (exit code 2 = EXIT_UNSUPPORTED).
    let out = run_remote_raw(&server, &fallback, &["doc", "verify", "doc_does_not_exist"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "verifying an unknown document should fail, got success (stdout: {})",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_ne!(
        out.status.code(),
        Some(2),
        "`doc verify` is still refusing to run in client mode (exit 2): {stderr}"
    );
    assert!(
        !stderr.contains("stöds inte") && !stderr.contains("klientläge"),
        "`doc verify` must be a real client-mode command now, got: {stderr}"
    );
    assert!(
        !fallback.exists(),
        "client mode silently created the local database during `doc verify`"
    );
}

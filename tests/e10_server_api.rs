//! E10a — `koherentd` as the single writable primary (contracts/e10-server-backend.md).
//!
//! Everything here goes through the real axum router (`tower::oneshot`), so auth, JSON shapes,
//! HTTP status codes and per-person visibility are tested as a client sees them.

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use koherent::db::Database;
use koherent::models::{Actor, EventRecord};
use koherent::queue::{Lane, QueueFilter, StateFilter};
use koherent::server::{AppState, bind_is_loopback, build_router};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tower::ServiceExt;

struct Harness {
    _tmp: TempDir,
    db_path: PathBuf,
    state: Arc<AppState>,
    app: Router,
    sql: Connection,
    pe_token: String,
    solveig_token: String,
    hermes_token: String,
}

fn harness() -> Harness {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("koherent.db");
    let db = Database::open(&db_path).unwrap();
    // Seeded actors: pierre-emil, solveig (humans), hermes (agent).
    let (_, pe_token) = db.create_api_token("pierre-emil", "test").unwrap();
    let (_, solveig_token) = db.create_api_token("solveig", "test").unwrap();
    let (_, hermes_token) = db.create_api_token("hermes", "test").unwrap();
    let sql = Connection::open(&db_path).unwrap();
    sql.execute_batch("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")
        .unwrap();
    let state = Arc::new(AppState::with_oidc(db_path.clone(), None, None));
    let app = build_router(state.clone());
    Harness {
        _tmp: tmp,
        db_path,
        state,
        app,
        sql,
        pe_token,
        solveig_token,
        hermes_token,
    }
}

impl Harness {
    /// Inserts an open case. Seeded orgs: `koherent` = [pierre-emil], `solveig` = [solveig],
    /// `famille` = both.
    fn case(&self, id: &str, org: &str, owner: &str, visibility: &str, assignee: &str) {
        self.sql
            .execute(
                "INSERT INTO cases (id, title, status, priority, owner_id, assignee_id, visibility,
                                    org_id, created_at, updated_at)
                 VALUES (?1, ?1, 'active', 'medium', ?2, ?3, ?4, ?5, ?6, ?6)",
                params![
                    id,
                    owner,
                    assignee,
                    visibility,
                    org,
                    "2026-12-01T10:00:00+00:00"
                ],
            )
            .unwrap();
    }

    async fn call(
        &self,
        method: Method,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut b = Request::builder().method(method).uri(uri);
        if let Some(t) = token {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        let req = if let Some(v) = body {
            b.header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(v.to_string()))
                .unwrap()
        } else {
            b.body(Body::empty()).unwrap()
        };
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, v)
    }

    async fn get(&self, uri: &str, token: &str) -> (StatusCode, Value) {
        self.call(Method::GET, uri, Some(token), None).await
    }

    async fn post(&self, uri: &str, token: &str, body: Value) -> (StatusCode, Value) {
        self.call(Method::POST, uri, Some(token), Some(body)).await
    }

    fn actor(&self, id: &str) -> Actor {
        Database::open(&self.db_path)
            .unwrap()
            .get_actor(id)
            .unwrap()
            .unwrap()
    }
}

fn ids(v: &Value, key: &str) -> Vec<String> {
    v[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_string())
        .collect()
}

/// Cases used by the visibility tests.
fn seed_visibility_cases(h: &Harness) {
    h.case(
        "shared-famille",
        "famille",
        "pierre-emil",
        "shared",
        "pierre-emil",
    );
    h.case(
        "pe-private",
        "famille",
        "pierre-emil",
        "private",
        "pierre-emil",
    );
    h.case(
        "pe-client",
        "koherent",
        "pierre-emil",
        "shared",
        "pierre-emil",
    );
    h.case(
        "solveig-private",
        "famille",
        "solveig",
        "private",
        "solveig",
    );
    h.case("solveig-own-org", "solveig", "solveig", "shared", "solveig");
}

#[tokio::test]
async fn every_api_route_requires_a_valid_token() {
    let h = harness();
    for (m, uri, body) in [
        (Method::GET, "/api/v1/queue", json!({})),
        (Method::POST, "/api/v1/next", json!({})),
        (Method::GET, "/api/v1/gcal/events", json!({})),
        (Method::GET, "/api/v1/orgs", json!({})),
        (Method::POST, "/api/v1/rank/case/x", json!({"position": 1})),
        (
            Method::POST,
            "/api/v1/rank/project/x",
            json!({"position": 1}),
        ),
        (Method::POST, "/api/v1/cases/x/depend", json!({"on": "y"})),
        (Method::POST, "/api/v1/cases/x/undepend", json!({})),
        (
            Method::POST,
            "/api/v1/cases/x/schedule",
            json!({"not_before": "2030-01-01"}),
        ),
        (Method::POST, "/api/v1/cases/x/unschedule", json!({})),
        (
            Method::POST,
            "/api/v1/notifications/x/ack-desktop",
            json!({}),
        ),
    ] {
        let (st, _) = h.call(m.clone(), uri, None, Some(body.clone())).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{m} {uri} without token");
        let (st, _) = h
            .call(m.clone(), uri, Some("koh_notatoken"), Some(body))
            .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{m} {uri} with a bad token");
    }
    // Health stays open (used by monitoring and by the installer's check).
    let (st, v) = h.call(Method::GET, "/api/v1/health", None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["service"], "koherentd");
}

#[tokio::test]
async fn queue_endpoint_equals_cli_json_and_hides_other_peoples_private_cases() {
    let h = harness();
    seed_visibility_cases(&h);

    for (token, who) in [(&h.pe_token, "pierre-emil"), (&h.solveig_token, "solveig")] {
        let (st, v) = h.get("/api/v1/queue?state=alla", token).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["ok"], true);

        // Same JSON as `koherent --json queue --state alla` (minus the REST `ok`).
        let db = Database::open(&h.db_path).unwrap();
        let rep = db
            .queue(
                &h.actor(who),
                &QueueFilter {
                    lane: None,
                    state: StateFilter::All,
                    limit: None,
                },
            )
            .unwrap();
        let mut expected = serde_json::to_value(&rep).unwrap();
        expected["ok"] = json!(true);
        assert_eq!(v, expected, "REST queue == CLI queue for {who}");
    }

    let (_, pe) = h.get("/api/v1/queue?state=alla", &h.pe_token).await;
    let mut pe_ids = ids(&pe, "items");
    pe_ids.sort();
    assert_eq!(
        pe_ids,
        ["pe-client", "pe-private", "shared-famille"],
        "Pierre-Emil: own private + koherent + famille, not Solveig's"
    );
    assert_eq!(pe["counts"]["total"]["redo"], 3);

    let (_, sv) = h.get("/api/v1/queue?state=alla", &h.solveig_token).await;
    let mut sv_ids = ids(&sv, "items");
    sv_ids.sort();
    assert_eq!(
        sv_ids,
        ["shared-famille", "solveig-own-org", "solveig-private"],
        "Solveig must not see Pierre-Emil's private case or the koherent org"
    );
    // Hidden cases are not counted either.
    assert_eq!(sv["counts"]["total"]["redo"], 3);
    assert_eq!(
        sv["counts"]["arbete"]["redo"].as_u64().unwrap()
            + sv["counts"]["liv"]["redo"].as_u64().unwrap(),
        3
    );
}

#[tokio::test]
async fn summary_cases_and_direct_access_respect_visibility() {
    let h = harness();
    seed_visibility_cases(&h);

    let (_, pe_sum) = h.get("/api/v1/summary", &h.pe_token).await;
    let (st, sv) = h.get("/api/v1/summary", &h.solveig_token).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sv["actor_id"], "solveig");
    assert_eq!(
        sv["open_cases_count"], 2,
        "summary counts only Solveig's own open cases (hidden ones never count)"
    );
    assert_eq!(
        sv["queue"].as_array().unwrap().len(),
        2,
        "one summary per lane"
    );
    let lane_total = |v: &Value| -> u64 {
        v["queue"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["ready_count"].as_u64().unwrap())
            .sum()
    };
    assert_eq!(
        lane_total(&sv),
        3,
        "queue summary counts the 3 cases Solveig may see"
    );
    assert_eq!(lane_total(&pe_sum), 3);
    assert_eq!(pe_sum["open_cases_count"], 3);
    assert!(!sv.to_string().contains("pe-private"));
    assert!(!sv.to_string().contains("pe-client"));

    let (_, cases) = h.get("/api/v1/cases", &h.solveig_token).await;
    let got = ids(&cases, "cases");
    assert!(!got.contains(&"pe-private".to_string()));
    assert!(got.contains(&"solveig-private".to_string()));

    let (st, _) = h.get("/api/v1/cases/pe-private", &h.solveig_token).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h.get("/api/v1/cases/pe-private", &h.pe_token).await;
    assert_eq!(st, StatusCode::OK);

    // Writes against a hidden case are refused too.
    for (uri, body) in [
        (
            "/api/v1/cases/pe-private/schedule",
            json!({"not_before": "2030-01-01"}),
        ),
        (
            "/api/v1/cases/pe-private/depend",
            json!({"on": "shared-famille"}),
        ),
        ("/api/v1/cases/pe-private/undepend", json!({})),
        ("/api/v1/cases/pe-private/unschedule", json!({})),
        ("/api/v1/rank/case/pe-private", json!({"position": 1})),
    ] {
        let (st, _) = h.post(uri, &h.solveig_token, body).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{uri}");
    }
}

#[tokio::test]
async fn queue_filters_lane_state_limit_and_rejects_bad_input() {
    let h = harness();
    h.case("work-1", "koherent", "pierre-emil", "shared", "pierre-emil");
    h.case("work-2", "koherent", "pierre-emil", "shared", "pierre-emil");
    h.case("life-1", "famille", "pierre-emil", "shared", "pierre-emil");
    h.sql
        .execute(
            "UPDATE cases SET not_before = '2099-01-01' WHERE id = 'work-2'",
            [],
        )
        .unwrap();

    let (_, v) = h.get("/api/v1/queue", &h.pe_token).await;
    let mut redo = ids(&v, "items");
    redo.sort();
    assert_eq!(redo, ["life-1", "work-1"], "default state is redo");

    let (_, v) = h.get("/api/v1/queue?state=schemalagt", &h.pe_token).await;
    assert_eq!(ids(&v, "items"), ["work-2"]);

    let (_, v) = h
        .get("/api/v1/queue?state=alla&lane=liv", &h.pe_token)
        .await;
    assert_eq!(ids(&v, "items"), ["life-1"]);

    let (_, v) = h.get("/api/v1/queue?state=alla&limit=1", &h.pe_token).await;
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_eq!(v["counts"]["total"]["redo"], 2, "counts ignore --limit");

    for bad in ["lane=nowhere", "state=bogus"] {
        let (st, v) = h.get(&format!("/api/v1/queue?{bad}"), &h.pe_token).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(v["ok"], false);
    }
}

#[tokio::test]
async fn rank_endpoints_reorder_the_queue_and_validate() {
    let h = harness();
    for id in ["a", "b", "c"] {
        h.case(id, "koherent", "pierre-emil", "shared", "pierre-emil");
    }
    for (id, rank) in [("a", 1), ("b", 2), ("c", 3)] {
        h.sql
            .execute(
                "UPDATE cases SET rank = ?1 WHERE id = ?2",
                params![rank, id],
            )
            .unwrap();
    }
    let (st, v) = h
        .post("/api/v1/rank/case/c", &h.pe_token, json!({"position": 1}))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true);
    assert_eq!(v["entity"], "case");
    assert_eq!(v["id"], "c");
    assert_eq!(v["from"], 3);
    assert_eq!(v["to"], 1);
    assert_eq!(v["changed"], true);

    let (_, q) = h.get("/api/v1/queue", &h.pe_token).await;
    assert_eq!(ids(&q, "items"), ["c", "a", "b"]);

    // Same position again: nothing changes.
    let (_, v) = h
        .post("/api/v1/rank/case/c", &h.pe_token, json!({"position": 1}))
        .await;
    assert_eq!(v["changed"], false);

    let (st, _) = h
        .post("/api/v1/rank/case/c", &h.pe_token, json!({"position": 0}))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = h
        .post(
            "/api/v1/rank/case/nope",
            &h.pe_token,
            json!({"position": 1}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Project rank: humans only.
    h.sql
        .execute(
            "INSERT INTO projects (id, title, status, owner_id, org_id, created_at, updated_at)
             VALUES ('proj', 'proj', 'active', 'pierre-emil', 'koherent', '2026-12-01', '2026-12-01')",
            [],
        )
        .unwrap();
    let (st, _) = h
        .post(
            "/api/v1/rank/project/proj",
            &h.hermes_token,
            json!({"position": 1}),
        )
        .await;
    assert_eq!(
        st,
        StatusCode::FORBIDDEN,
        "an agent token may not rank projects"
    );
    let (st, v) = h
        .post(
            "/api/v1/rank/project/proj",
            &h.pe_token,
            json!({"position": 1}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["entity"], "project");
}

#[tokio::test]
async fn depend_schedule_roundtrip_moves_cases_between_queue_states() {
    let h = harness();
    h.case(
        "blocker",
        "koherent",
        "pierre-emil",
        "shared",
        "pierre-emil",
    );
    h.case("waits", "koherent", "pierre-emil", "shared", "pierre-emil");
    let state_of = |q: &Value, id: &str| -> String {
        q["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == id)
            .unwrap()["state"]
            .as_str()
            .unwrap()
            .to_string()
    };

    // depend on a case
    let (st, v) = h
        .post(
            "/api/v1/cases/waits/depend",
            &h.pe_token,
            json!({"on": "blocker"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(
        (
            v["kind"].as_str(),
            v["target"].as_str(),
            v["added"].as_bool()
        ),
        (Some("case"), Some("blocker"), Some(true))
    );
    let (_, q) = h.get("/api/v1/queue?state=alla", &h.pe_token).await;
    assert_eq!(state_of(&q, "waits"), "beroende");
    assert_eq!(
        q["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == "waits")
            .unwrap()["blocked_by"],
        json!(["blocker"])
    );
    // idempotent
    let (_, v) = h
        .post(
            "/api/v1/cases/waits/depend",
            &h.pe_token,
            json!({"on": "blocker"}),
        )
        .await;
    assert_eq!(v["added"], false);

    // undepend
    let (st, v) = h
        .post(
            "/api/v1/cases/waits/undepend",
            &h.pe_token,
            json!({"on": "blocker"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (_, q) = h.get("/api/v1/queue?state=alla", &h.pe_token).await;
    assert_eq!(state_of(&q, "waits"), "redo");

    // depend on a person, then clear everything with an empty body
    let (_, v) = h
        .post(
            "/api/v1/cases/waits/depend",
            &h.pe_token,
            json!({"on_person": "anna"}),
        )
        .await;
    assert_eq!(v["kind"], "person");
    let (_, q) = h.get("/api/v1/queue?state=alla", &h.pe_token).await;
    assert_eq!(state_of(&q, "waits"), "beroende");
    let resp = h
        .call(
            Method::POST,
            "/api/v1/cases/waits/undepend",
            Some(&h.pe_token),
            None,
        )
        .await;
    assert_eq!(resp.0, StatusCode::OK, "{}", resp.1);
    let (_, q) = h.get("/api/v1/queue?state=alla", &h.pe_token).await;
    assert_eq!(state_of(&q, "waits"), "redo");

    // bad input
    for body in [
        json!({}),
        json!({"on": "blocker", "on_person": "anna"}),
        json!({"on_person": " "}),
    ] {
        let (st, _) = h
            .post("/api/v1/cases/waits/depend", &h.pe_token, body.clone())
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    }
    let (st, _) = h
        .post(
            "/api/v1/cases/waits/depend",
            &h.pe_token,
            json!({"on": "waits"}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "a case cannot wait for itself");

    // schedule / unschedule
    let (st, v) = h
        .post(
            "/api/v1/cases/waits/schedule",
            &h.pe_token,
            json!({"not_before": "2099-06-01"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(
        (v["changed"].as_bool(), v["not_before"].as_str()),
        (Some(true), Some("2099-06-01"))
    );
    let (_, q) = h.get("/api/v1/queue?state=alla", &h.pe_token).await;
    assert_eq!(state_of(&q, "waits"), "schemalagt");
    let (st, _) = h
        .post(
            "/api/v1/cases/waits/schedule",
            &h.pe_token,
            json!({"not_before": "soon"}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, v) = h
        .post("/api/v1/cases/waits/unschedule", &h.pe_token, json!({}))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (_, q) = h.get("/api/v1/queue?state=alla", &h.pe_token).await;
    assert_eq!(state_of(&q, "waits"), "redo");
    let (st, _) = h
        .post("/api/v1/cases/waits/unschedule", &h.pe_token, json!({}))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "nothing left to unschedule");
}

#[tokio::test]
async fn a_dependency_on_a_hidden_case_is_refused_and_never_leaks_its_id() {
    let h = harness();
    h.case(
        "shared-work",
        "famille",
        "pierre-emil",
        "shared",
        "pierre-emil",
    );
    h.case(
        "pe-secret",
        "famille",
        "pierre-emil",
        "private",
        "pierre-emil",
    );

    // Solveig cannot make anything wait on Pierre-Emil's private case.
    let (st, _) = h
        .post(
            "/api/v1/cases/shared-work/depend",
            &h.solveig_token,
            json!({"on": "pe-secret"}),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Pierre-Emil can; the case stays `beroende` for Solveig but the hidden id is not named.
    let (st, _) = h
        .post(
            "/api/v1/cases/shared-work/depend",
            &h.pe_token,
            json!({"on": "pe-secret"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (_, q) = h.get("/api/v1/queue?state=alla", &h.solveig_token).await;
    let item = &q["items"][0];
    assert_eq!(item["id"], "shared-work");
    assert_eq!(item["state"], "beroende");
    assert_eq!(item["blocked_by"], json!([]));
    assert!(!q.to_string().contains("pe-secret"));
    let (_, q) = h.get("/api/v1/queue?state=alla", &h.pe_token).await;
    let pe_item = q["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "shared-work")
        .unwrap();
    assert_eq!(pe_item["blocked_by"], json!(["pe-secret"]));
}

#[tokio::test]
async fn next_claims_in_queue_order_per_session_and_lane() {
    let h = harness();
    for (id, org) in [("w1", "koherent"), ("w2", "koherent"), ("l1", "famille")] {
        h.case(id, org, "pierre-emil", "shared", "hermes");
    }
    for (id, rank) in [("w1", 1), ("w2", 2)] {
        h.sql
            .execute(
                "UPDATE cases SET rank = ?1 WHERE id = ?2",
                params![rank, id],
            )
            .unwrap();
    }
    // Lane filter: liv first on request.
    let (st, v) = h
        .post(
            "/api/v1/next",
            &h.hermes_token,
            json!({"session": "s1", "lane": "liv"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["job"]["job_kind"], "case");
    assert_eq!(v["job"]["case"]["id"], "l1");
    assert_eq!(v["job"]["case"]["lock_session"], "s1");

    // Default lane order: arbete by rank, each claim by a new session.
    let (_, v) = h
        .post("/api/v1/next", &h.hermes_token, json!({"session": "s2"}))
        .await;
    assert_eq!(v["job"]["case"]["id"], "w1");
    // Body is optional; the default session name is hermes-worker.
    let (st, v) = h
        .call(Method::POST, "/api/v1/next", Some(&h.hermes_token), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["job"]["case"]["id"], "w2");
    assert_eq!(v["job"]["case"]["lock_session"], "hermes-worker");

    // Queue drained: `job` is null, still ok.
    let (st, v) = h
        .post("/api/v1/next", &h.hermes_token, json!({"session": "s3"}))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["ok"], true);
    assert!(v["job"].is_null());

    // Another person's token never claims cases assigned to someone else.
    let (_, v) = h
        .post("/api/v1/next", &h.solveig_token, json!({"session": "x"}))
        .await;
    assert!(v["job"].is_null());
}

#[tokio::test]
async fn gcal_events_and_orgs_are_per_person() {
    let h = harness();
    let start = (chrono::Local::now() + chrono::Duration::hours(3)).to_rfc3339();
    let end = (chrono::Local::now() + chrono::Duration::hours(4)).to_rfc3339();
    let cols: Vec<String> = h
        .sql
        .prepare("PRAGMA table_info(calendar_events)")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(1))
        .unwrap()
        .map(|c| c.unwrap())
        .collect();
    assert!(cols.contains(&"actor_id".to_string()), "{cols:?}");
    for (id, actor, title) in [
        ("ev-pe", "pierre-emil", "PE-mote"),
        ("ev-sv", "solveig", "SV-mote"),
    ] {
        h.sql
            .execute(
                "INSERT INTO calendar_events (id, actor_id, account, calendar_id, external_id,
                                              title, start_at, end_at, updated_at)
                 VALUES (?1, ?2, 'acct', 'primary', ?1, ?3, ?4, ?5, ?4)",
                params![id, actor, title, start, end],
            )
            .unwrap();
    }
    let (st, v) = h.get("/api/v1/gcal/events?days=2", &h.solveig_token).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let titles: Vec<&str> = v["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["SV-mote"], "Solveig sees only her own calendar");
    let (_, v) = h.get("/api/v1/gcal/events", &h.pe_token).await;
    assert_eq!(v["events"][0]["title"], "PE-mote");

    let (_, v) = h.get("/api/v1/orgs", &h.solveig_token).await;
    let orgs = ids(&v, "orgs");
    assert!(orgs.contains(&"famille".to_string()) && orgs.contains(&"solveig".to_string()));
    assert!(
        !orgs.contains(&"koherent".to_string()),
        "Solveig is not a member of `koherent`: {orgs:?}"
    );
    let (_, v) = h.get("/api/v1/orgs", &h.pe_token).await;
    assert!(ids(&v, "orgs").contains(&"koherent".to_string()));
}

#[tokio::test]
async fn notifications_can_only_be_acknowledged_by_their_recipient() {
    let h = harness();
    let (st, v) = h
        .post(
            "/api/v1/notify",
            &h.pe_token,
            json!({"recipient_id": "solveig", "title": "hej Solveig"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let nid = v["notification"]["id"].as_str().unwrap().to_string();

    // Pierre-Emil is not the recipient: 404 for both ack and dismiss, and nothing changes.
    for tail in ["ack-desktop", "dismiss"] {
        let (st, _) = h
            .post(
                &format!("/api/v1/notifications/{nid}/{tail}"),
                &h.pe_token,
                json!({}),
            )
            .await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{tail} by a non-recipient");
    }
    let (_, list) = h.get("/api/v1/notifications", &h.solveig_token).await;
    assert_eq!(list["notifications"].as_array().unwrap().len(), 1);
    let delivered: Option<String> = h
        .sql
        .query_row(
            "SELECT delivered_desktop_at FROM notifications WHERE id = ?1",
            params![nid],
            |r| r.get(0),
        )
        .unwrap();
    assert!(delivered.is_none());

    let (st, _) = h
        .post(
            &format!("/api/v1/notifications/{nid}/ack-desktop"),
            &h.solveig_token,
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let delivered: Option<String> = h
        .sql
        .query_row(
            "SELECT delivered_desktop_at FROM notifications WHERE id = ?1",
            params![nid],
            |r| r.get(0),
        )
        .unwrap();
    assert!(delivered.is_some());
    let (st, _) = h
        .post(
            &format!("/api/v1/notifications/{nid}/dismiss"),
            &h.solveig_token,
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (_, list) = h.get("/api/v1/notifications", &h.solveig_token).await;
    assert!(list["notifications"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn documents_follow_the_visibility_of_their_case() {
    let h = harness();
    h.case(
        "open-case",
        "famille",
        "pierre-emil",
        "shared",
        "pierre-emil",
    );
    h.case(
        "secret-case",
        "famille",
        "pierre-emil",
        "private",
        "pierre-emil",
    );
    for (title, case) in [
        ("Delat dokument", "open-case"),
        ("Hemligt dokument", "secret-case"),
    ] {
        let (st, v) = h
            .post(
                "/api/v1/documents",
                &h.pe_token,
                json!({"title": title, "file_path": format!("/nonexistent/{title}.md"), "case_id": case}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
    }
    let (_, pe) = h.get("/api/v1/documents", &h.pe_token).await;
    assert_eq!(pe["documents"].as_array().unwrap().len(), 2);
    let (_, sv) = h.get("/api/v1/documents", &h.solveig_token).await;
    let titles: Vec<&str> = sv["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Delat dokument"]);
}

fn event(kind: &str, entity_type: &str, entity_id: &str, actor: &str) -> EventRecord {
    EventRecord {
        id: 0,
        actor_id: actor.to_string(),
        event_kind: kind.to_string(),
        entity_type: entity_type.to_string(),
        entity_id: entity_id.to_string(),
        payload: json!({}),
        created_at: "2026-12-11T12:00:00+00:00".to_string(),
    }
}

/// Reads SSE frames until `want` data events arrived or `wait` passed; returns their kinds.
async fn read_sse_kinds(body: &mut Body, want: usize, wait: Duration) -> Vec<String> {
    let mut kinds = Vec::new();
    let deadline = tokio::time::Instant::now() + wait;
    while kinds.len() < want {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let Ok(Some(Ok(frame))) = tokio::time::timeout(left, body.frame()).await else {
            break;
        };
        if let Some(data) = frame.data_ref() {
            for line in String::from_utf8_lossy(data).lines() {
                if let Some(k) = line.strip_prefix("event:") {
                    kinds.push(k.trim().to_string());
                }
            }
        }
    }
    kinds
}

#[tokio::test]
async fn sse_stream_only_delivers_events_the_subscriber_may_see() {
    let h = harness();
    seed_visibility_cases(&h);
    let (nid_sv, nid_pe) = {
        let (_, a) = h
            .post(
                "/api/v1/notify",
                &h.pe_token,
                json!({"recipient_id": "solveig", "title": "x"}),
            )
            .await;
        let (_, b) = h
            .post(
                "/api/v1/notify",
                &h.solveig_token,
                json!({"recipient_id": "pierre-emil", "title": "y"}),
            )
            .await;
        (
            a["notification"]["id"].as_str().unwrap().to_string(),
            b["notification"]["id"].as_str().unwrap().to_string(),
        )
    };

    let subscribe = |token: String| {
        let app = h.app.clone();
        async move {
            let resp = app
                .oneshot(
                    Request::builder()
                        .uri("/api/v1/events/stream")
                        .header(header::AUTHORIZATION, format!("Bearer {token}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            resp.into_body()
        }
    };
    let mut pe_stream = subscribe(h.pe_token.clone()).await;
    let mut sv_stream = subscribe(h.solveig_token.clone()).await;
    let (st, _) = h
        .call(Method::GET, "/api/v1/events/stream", None, None)
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "the stream needs a token too");

    for (kind, et, id, actor) in [
        ("case.updated", "case", "pe-private", "pierre-emil"),
        ("case.updated", "case", "shared-famille", "pierre-emil"),
        ("case.updated", "case", "pe-client", "pierre-emil"),
        (
            "notification.sent",
            "notification",
            nid_sv.as_str(),
            "pierre-emil",
        ),
        (
            "notification.sent",
            "notification",
            nid_pe.as_str(),
            "solveig",
        ),
        ("auth.oidc_login", "actor", "pierre-emil", "pierre-emil"),
        ("vault.imported", "vault", "x", "system"),
    ] {
        h.state.publish(event(kind, et, id, actor));
    }

    // Pierre-Emil: 3 cases, the notification addressed to him, the vault event, his own auth event.
    let pe = read_sse_kinds(&mut pe_stream, 6, Duration::from_secs(3)).await;
    assert_eq!(
        pe,
        [
            "case.updated",
            "case.updated",
            "case.updated",
            "notification.sent",
            "auth.oidc_login",
            "vault.imported"
        ]
    );
    // Solveig: only the shared case, her notification, and the vault counter. Nothing about
    // Pierre-Emil's private/koherent cases, his notification or his login.
    let sv = read_sse_kinds(&mut sv_stream, 4, Duration::from_millis(1500)).await;
    assert_eq!(sv, ["case.updated", "notification.sent", "vault.imported"]);
}

/// Reads SSE frames until `wait` passes; returns `(event kind, parsed data)` pairs.
async fn read_sse_events(body: &mut Body, wait: Duration) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let Ok(Some(Ok(frame))) = tokio::time::timeout(left, body.frame()).await else {
            break;
        };
        if let Some(data) = frame.data_ref() {
            let text = String::from_utf8_lossy(data).to_string();
            let mut kind = None;
            for line in text.lines() {
                if let Some(k) = line.strip_prefix("event:") {
                    kind = Some(k.trim().to_string());
                } else if let Some(d) = line.strip_prefix("data:")
                    && let Some(k) = kind.take()
                {
                    out.push((k, serde_json::from_str(d.trim()).unwrap_or(Value::Null)));
                }
            }
        }
    }
    out
}

async fn subscribe(h: &Harness, token: &str) -> Body {
    let resp = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/events/stream")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    resp.into_body()
}

#[tokio::test]
async fn queue_write_endpoints_publish_events_per_viewer_and_scrub_hidden_ids() {
    let h = harness();
    seed_visibility_cases(&h);
    h.case("h1", "famille", "pierre-emil", "shared", "hermes");
    for (id, rank) in [("pe-private", 1), ("shared-famille", 2)] {
        h.sql
            .execute(
                "UPDATE cases SET rank = ?1 WHERE id = ?2",
                params![rank, id],
            )
            .unwrap();
    }
    let mut pe = subscribe(&h, &h.pe_token).await;
    let mut sv = subscribe(&h, &h.solveig_token).await;
    let t = h.pe_token.clone();
    for (uri, body) in [
        (
            "/api/v1/cases/pe-private/schedule",
            json!({"not_before": "2030-01-01"}),
        ),
        (
            "/api/v1/cases/shared-famille/schedule",
            json!({"not_before": "2030-01-02"}),
        ),
        (
            "/api/v1/cases/shared-famille/depend",
            json!({"on": "pe-client"}),
        ),
        ("/api/v1/cases/shared-famille/undepend", json!({})),
        ("/api/v1/rank/case/shared-famille", json!({"position": 1})),
        ("/api/v1/cases/shared-famille/unschedule", json!({})),
    ] {
        let (st, v) = h.post(uri, &t, body).await;
        assert_eq!(st, StatusCode::OK, "{uri}: {v}");
    }
    let (st, v) = h
        .post(
            "/api/v1/next",
            &h.hermes_token,
            json!({"session": "s1", "lane": "liv"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["job"]["case"]["id"], "h1");

    let pe_ev = read_sse_events(&mut pe, Duration::from_millis(1500)).await;
    let sv_ev = read_sse_events(&mut sv, Duration::from_millis(1500)).await;
    let kinds =
        |evs: &[(String, Value)]| -> Vec<String> { evs.iter().map(|(k, _)| k.clone()).collect() };
    let ents = |evs: &[(String, Value)]| -> Vec<String> {
        evs.iter()
            .map(|(_, d)| d["entity_id"].as_str().unwrap().to_string())
            .collect()
    };

    // Pierre-Emil hears about every change, including the private case.
    assert_eq!(
        &kinds(&pe_ev)[..6],
        [
            "case.scheduled",
            "case.scheduled",
            "case.dependency_added",
            "case.dependency_removed",
            "case.ranked",
            "case.scheduled"
        ]
    );
    assert_eq!(ents(&pe_ev)[0], "pe-private");
    assert!(
        pe_ev[6..]
            .iter()
            .any(|(k, d)| k == "case.claimed" && d["entity_id"] == "h1"),
        "`next` publishes the claim: {pe_ev:?}"
    );
    // Solveig hears about the shared case only: no event about pe-private, none naming it.
    assert_eq!(
        &kinds(&sv_ev)[..5],
        [
            "case.scheduled",
            "case.dependency_added",
            "case.dependency_removed",
            "case.ranked",
            "case.scheduled"
        ]
    );
    assert!(
        ents(&sv_ev)[..5].iter().all(|e| e == "shared-famille"),
        "{sv_ev:?}"
    );
    assert!(
        sv_ev
            .iter()
            .any(|(k, d)| k == "case.claimed" && d["entity_id"] == "h1"),
        "the shared claimed case is visible to her"
    );
    let sv_all = serde_json::to_string(&sv_ev).unwrap();
    assert!(!sv_all.contains("pe-private"), "{sv_all}");
    assert!(!sv_all.contains("pe-client"), "{sv_all}");
    // ...whereas Pierre-Emil's copy of the same events carries the ids.
    let pe_dep_add = &pe_ev[2].1["payload"];
    assert_eq!(pe_dep_add["depends_on"], "pe-client");
    assert_eq!(sv_ev[1].1["payload"].get("depends_on"), None);
    assert_eq!(sv_ev[2].1["payload"]["depends_on"], json!([]));
    let pe_ranked = &pe_ev[4].1["payload"]["renumbered"];
    assert_eq!(pe_ranked[0]["id"], "pe-private");
    assert_eq!(sv_ev[3].1["payload"]["renumbered"], json!([]));
}

#[tokio::test]
async fn rank_never_names_cases_the_caller_cannot_see() {
    let h = harness();
    // Same lane/group: Pierre-Emil's private case sits at rank 1, Solveig's shared one at 2.
    h.case(
        "pe-secret-client-x",
        "famille",
        "pierre-emil",
        "private",
        "pierre-emil",
    );
    h.case("sv-shared", "famille", "solveig", "shared", "solveig");
    for (id, rank) in [("pe-secret-client-x", 1), ("sv-shared", 2)] {
        h.sql
            .execute(
                "UPDATE cases SET rank = ?1 WHERE id = ?2",
                params![rank, id],
            )
            .unwrap();
    }
    let mut pe = subscribe(&h, &h.pe_token).await;
    let (st, v) = h
        .post(
            "/api/v1/rank/case/sv-shared",
            &h.solveig_token,
            json!({"position": 1}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["to"], 1);
    assert!(
        !v.to_string().contains("pe-secret-client-x"),
        "response leaked a hidden case id: {v}"
    );
    assert_eq!(v["renumbered"], json!([]));
    // Ranks are global per lane (documented in the contract): the hidden case was renumbered.
    let rank: i64 = h
        .sql
        .query_row(
            "SELECT rank FROM cases WHERE id = 'pe-secret-client-x'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rank, 2);
    // The recorded event (what is stored and published) doesn't name it either.
    let stored: String = h
        .sql
        .query_row(
            "SELECT payload_json FROM events WHERE event_kind = 'case.ranked'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!stored.contains("pe-secret-client-x"), "{stored}");
    // Pierre-Emil sees both (and so does his own SSE copy: the case is his to see).
    let pe_ev = read_sse_events(&mut pe, Duration::from_millis(800)).await;
    assert!(
        pe_ev.iter().all(|(_, d)| d["entity_id"] == "sv-shared"),
        "{pe_ev:?}"
    );

    // Projects: same rule.
    for (id, owner, vis, org, rank) in [
        ("p-secret", "pierre-emil", "private", "famille", 1),
        ("p-shared", "solveig", "shared", "famille", 2),
    ] {
        h.sql
            .execute(
                "INSERT INTO projects (id, title, status, owner_id, visibility, org_id, rank, created_at, updated_at)
                 VALUES (?1, ?1, 'active', ?2, ?3, ?4, ?5, '2026-12-01', '2026-12-01')",
                params![id, owner, vis, org, rank],
            )
            .unwrap();
    }
    let (st, v) = h
        .post(
            "/api/v1/rank/project/p-shared",
            &h.solveig_token,
            json!({"position": 1}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["changed"], true);
    assert!(!v.to_string().contains("p-secret"), "{v}");
}

#[tokio::test]
async fn summary_doc_health_only_counts_documents_the_viewer_may_see() {
    let h = harness();
    h.case(
        "open-case",
        "famille",
        "pierre-emil",
        "shared",
        "pierre-emil",
    );
    h.case(
        "secret-case",
        "famille",
        "pierre-emil",
        "private",
        "pierre-emil",
    );
    for (title, case) in [("Delat", "open-case"), ("Hemligt", "secret-case")] {
        let (st, v) = h
            .post(
                "/api/v1/documents",
                &h.pe_token,
                json!({"title": title, "file_path": format!("/nonexistent/{title}.md"), "case_id": case}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
    }
    let (_, pe) = h.get("/api/v1/summary", &h.pe_token).await;
    let (_, sv) = h.get("/api/v1/summary", &h.solveig_token).await;
    assert_eq!(pe["doc_health"]["total"], 2);
    assert_eq!(
        sv["doc_health"]["total"], 1,
        "the document on Pierre-Emil's private case must not be counted: {}",
        sv["doc_health"]
    );
}

#[tokio::test]
async fn hermes_bridge_endpoints_are_gone_from_the_server() {
    let h = harness();
    // The env switch is opt-in; the test binary never sets it.
    assert!(std::env::var("KOHERENT_SERVER_HERMES").is_err());
    h.case("c1", "koherent", "pierre-emil", "shared", "hermes");
    // Cards in the server's copy of the old unified file are not served in `summary` either
    // (option B: Hermes cards live in each laptop's own kanban.db).
    h.sql
        .execute(
            "INSERT INTO tasks (id, title, status, assignee, created_at)
             VALUES ('t_card', 'Ett kort', 'ready', 'builder', 1796997183)",
            [],
        )
        .unwrap();
    let local = Database::open(&h.db_path)
        .unwrap()
        .build_summary(&h.actor("pierre-emil"))
        .unwrap();
    assert_eq!(local.hermes_cards.len(), 1, "the local CLI still shows it");
    let (_, rest) = h.get("/api/v1/summary", &h.pe_token).await;
    assert_eq!(rest["hermes_cards"], json!([]));
    // E10c: the bridge runs on the laptop; the server's old `/hermes/*` endpoints are gone
    // (they used to answer 501 in E10a).
    for (uri, body) in [
        ("/api/v1/hermes/sync", json!({})),
        ("/api/v1/hermes/reply", json!({"id": "x", "reply": "y"})),
        ("/api/v1/cases/c1/hermes", json!({})),
    ] {
        let (st, _) = h.post(uri, &h.pe_token, body).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{uri}");
    }
}

#[test]
fn only_loopback_binds_count_as_loopback() {
    for ok in [
        "127.0.0.1:8787",
        "[::1]:8787",
        "localhost:8787",
        "127.0.0.2:1",
    ] {
        assert!(bind_is_loopback(ok), "{ok}");
    }
    for bad in [
        "0.0.0.0:8787",
        "192.168.1.247:8787",
        "[::]:8787",
        "example.com:80",
    ] {
        assert!(!bind_is_loopback(bad), "{bad}");
    }
}

#[test]
fn serve_refuses_allow_local_dev_on_a_non_loopback_bind() {
    let tmp = TempDir::new().unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_koherent"))
        .args([
            "--db",
            tmp.path().join("k.db").to_str().unwrap(),
            "serve",
            "--bind",
            "0.0.0.0:0",
            "--allow-local-dev",
            "pierre-emil",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("loopback"), "stderr: {err}");
    // It must fail before touching the database file.
    assert!(!tmp.path().join("k.db").exists());
}

#[test]
fn nas_backup_writes_blake3_sidecars_prunes_old_snapshots_and_keeps_latest() {
    let tmp = TempDir::new().unwrap();
    let db = Database::open(&tmp.path().join("koherent.db")).unwrap();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    let nas = tmp.path().join("nas/backups");
    let db_dir = nas.join("db");
    std::fs::create_dir_all(&db_dir).unwrap();
    // Five older hourly snapshots (+ sidecars) and an unrelated file that must never be pruned.
    for h in 1..=5 {
        let name = format!("koherent-20260101-0{h}0000.db");
        std::fs::write(db_dir.join(&name), b"old").unwrap();
        std::fs::write(db_dir.join(format!("{name}.blake3")), b"old").unwrap();
    }
    std::fs::write(db_dir.join("notes.txt"), b"keep me").unwrap();

    let rep = db.run_nas_backup(&pe, &nas, &[], 3).unwrap();

    // The new snapshot has a sidecar whose hash matches both the report and the file content.
    let snap = PathBuf::from(&rep.db_snapshot_path);
    let name = snap.file_name().unwrap().to_str().unwrap().to_string();
    let sidecar = std::fs::read_to_string(db_dir.join(format!("{name}.blake3"))).unwrap();
    assert_eq!(sidecar, format!("{}  {name}\n", rep.db_blake3));
    assert_eq!(
        blake3::hash(&std::fs::read(&snap).unwrap())
            .to_hex()
            .to_string(),
        rep.db_blake3
    );
    let latest = std::fs::read_to_string(db_dir.join("koherent-latest.db.blake3")).unwrap();
    assert!(latest.starts_with(&rep.db_blake3));

    // It opens and passes integrity_check.
    let conn = Connection::open(&snap).unwrap();
    let ok: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ok, "ok");

    // keep = 3 -> the new snapshot + the two newest old ones; older ones and their sidecars gone.
    let mut left: Vec<String> = std::fs::read_dir(&db_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(
        left,
        vec![
            "koherent-20260101-040000.db".to_string(),
            "koherent-20260101-040000.db.blake3".to_string(),
            "koherent-20260101-050000.db".to_string(),
            "koherent-20260101-050000.db.blake3".to_string(),
            name.clone(),
            format!("{name}.blake3"),
            "koherent-latest.db".to_string(),
            "koherent-latest.db.blake3".to_string(),
            "notes.txt".to_string(),
        ]
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
    );
    // The staging copy does not linger next to the database.
    assert!(
        std::fs::read_dir(tmp.path().join("backup-staging"))
            .unwrap()
            .next()
            .is_none()
    );

    // keep = 0 disables pruning.
    std::fs::write(db_dir.join("koherent-20250101-000000.db"), b"ancient").unwrap();
    db.run_nas_backup(&pe, &nas, &[], 0).unwrap();
    assert!(db_dir.join("koherent-20250101-000000.db").exists());
}

#[test]
fn lane_type_still_parses_from_the_rest_query_strings() {
    // The REST layer reuses the CLI parsers; guard the accepted spellings.
    use std::str::FromStr;
    assert_eq!(Lane::from_str("Arbete").unwrap(), Lane::Arbete);
    assert!(StateFilter::from_str("alla").is_ok());
    assert!(Lane::from_str("work").is_err());
}

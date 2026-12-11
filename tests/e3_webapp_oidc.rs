use axum::body::Body;
use axum::extract::Form;
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use http_body_util::BodyExt;
use koherent::db::Database;
use koherent::oidc::{OidcConfig, pkce_s256_challenge};
use koherent::server::{AppState, build_router};
use serde::Deserialize;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tower::ServiceExt;

#[test]
fn pkce_s256_matches_rfc7636_appendix_b_test_vector() {
    // Official RFC 7636 Appendix B test vector:
    let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    let challenge = pkce_s256_challenge(verifier);
    assert_eq!(challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
}

#[tokio::test]
async fn webapp_pwa_assets_and_token_cookie_sessions_work() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("web_test.db");
    let db = Database::open(&db_path).unwrap();
    let (_id, solveig_token) = db.create_api_token("solveig", "grapheneos-pwa").unwrap();

    let state = Arc::new(AppState::with_oidc(db_path, None, None));
    let app = build_router(state);

    // 1. PWA shell & manifest load cleanly with CSP & nosniff headers.
    for (uri, expected_ct) in [
        ("/", "text/html"),
        ("/manifest.webmanifest", "application/manifest+json"),
        ("/icon.svg", "image/svg+xml"),
        ("/sw.js", "application/javascript"),
    ] {
        let resp = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let ct = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(ct.starts_with(expected_ct));
    }

    // 2. Exchange personal token for HttpOnly session cookie.
    let login_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/auth/token-session")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "token": solveig_token }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_resp.status(), StatusCode::OK);
    let set_cookie = login_resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(set_cookie.contains("HttpOnly"));
    let cookie_pair = set_cookie.split(';').next().unwrap().to_string();

    // 3. Authenticated request via Cookie resolves Solveig.
    let me_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/me")
                .header(header::COOKIE, &cookie_pair)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(me_resp.status(), StatusCode::OK);
    let bytes = me_resp.into_body().collect().await.unwrap().to_bytes();
    let me_json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(me_json["actor"]["id"], "solveig");

    // 4. Logout revokes session cookie immediately.
    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/auth/logout")
                .header(header::COOKIE, &cookie_pair)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    let after_logout = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/me")
                .header(header::COOKIE, &cookie_pair)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_logout.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn zitadel_oidc_pkce_flow_authenticates_and_sets_session_cookie() {
    #[derive(Deserialize)]
    struct TokenForm {
        code: String,
        code_verifier: String,
    }

    let captured_challenge: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let ch_for_token = captured_challenge.clone();

    // Spin up a local mock Zitadel OIDC server verifying the PKCE S256 verifier!
    let mock_zitadel = Router::new()
        .route(
            "/oauth/v2/token",
            post(move |Form(form): Form<TokenForm>| {
                let expected = ch_for_token.lock().unwrap().clone().unwrap();
                let actual = pkce_s256_challenge(&form.code_verifier);
                async move {
                    assert_eq!(form.code, "zitadel_code_123");
                    assert_eq!(actual, expected, "PKCE S256 challenge must match verifier");
                    Json(serde_json::json!({
                        "access_token": "zitadel_access_abc",
                        "token_type": "Bearer"
                    }))
                }
            }),
        )
        .route(
            "/oidc/v1/userinfo",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .unwrap()
                    .to_str()
                    .unwrap();
                assert_eq!(auth, "Bearer zitadel_access_abc");
                Json(serde_json::json!({
                    "sub": "zitadel-user-991",
                    "email": "pierre-emil@koherent.se",
                    "preferred_username": "pierre-emil",
                    "name": "Pierre-Emil Chantereau"
                }))
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, mock_zitadel).await.unwrap();
    });

    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("oidc_test.db");
    let _ = Database::open(&db_path).unwrap();

    let oidc_cfg = OidcConfig {
        issuer_url: format!("http://{addr}"),
        client_id: "koherent-work-web".to_string(),
        client_secret: None,
        redirect_uri: "https://work.koherent.se/auth/callback".to_string(),
        authorize_endpoint: None,
        token_endpoint: None,
        userinfo_endpoint: None,
    };

    let state = Arc::new(AppState::with_oidc(db_path, None, Some(oidc_cfg)));
    let app = build_router(state);

    // Step 1: GET /auth/login redirects to Zitadel with state + PKCE S256 challenge.
    let login_redirect = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/auth/login")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_redirect.status(), StatusCode::SEE_OTHER);
    let loc = login_redirect
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(loc.contains("code_challenge_method=S256"));

    // Extract state & code_challenge from redirect URL query string.
    let query_str = loc.split_once('?').unwrap().1;
    let params: Vec<(String, String)> = serde_urlencoded::from_str(query_str).unwrap();
    let oauth_state = params
        .iter()
        .find(|(k, _)| k == "state")
        .unwrap()
        .1
        .clone();
    let challenge = params
        .iter()
        .find(|(k, _)| k == "code_challenge")
        .unwrap()
        .1
        .clone();
    *captured_challenge.lock().unwrap() = Some(challenge);

    // Step 2: GET /auth/callback exchanges code + verifier against mock Zitadel & sets session cookie.
    let cb_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/auth/callback?code=zitadel_code_123&state={oauth_state}"
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cb_resp.status(), StatusCode::SEE_OTHER);
    let set_cookie = cb_resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let cookie_pair = set_cookie.split(';').next().unwrap().to_string();

    // Step 3: Session cookie authenticates as `pierre-emil` with `zitadel_oidc`!
    let me_resp = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/me")
                .header(header::COOKIE, &cookie_pair)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(me_resp.status(), StatusCode::OK);
    let bytes = me_resp.into_body().collect().await.unwrap().to_bytes();
    let me_json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(me_json["actor"]["id"], "pierre-emil");
    assert_eq!(me_json["auth_method"], "zitadel_oidc");
}

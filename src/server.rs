use crate::caldav::{
    build_caldav_multistatus_xml, build_icalendar_feed, decode_basic_auth_password,
};
use crate::db::{Database, DbError};
use crate::hermes1::default_hermes_kanban_db;
use crate::models::{
    Actor, AgentState, CaseFilter, EventRecord, NewCase, NewNotification, Priority, Status,
    Visibility,
};
use crate::oidc::{
    OidcConfig, build_authorize_redirect_url, exchange_code_for_userinfo, random_url_safe_token,
    resolve_actor_from_claims,
};
use crate::ooda::NewDocument;
use crate::storage::DEFAULT_HEAVY_THRESHOLD_BYTES;
use crate::webapp::{INDEX_HTML, PWA_ICON_SVG, PWA_MANIFEST_JSON, PWA_SW_JS};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use serde::Deserialize;
use std::convert::Infallible;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use tokio::sync::broadcast;
use tokio_stream::wrappers::BroadcastStream;

const SESSION_COOKIE_NAME: &str = "koherent_session";

#[derive(Clone)]
pub struct AppState {
    pub db_path: PathBuf,
    pub events_tx: broadcast::Sender<EventRecord>,
    pub allow_local_dev_actor: Option<String>,
    pub oidc: Option<OidcConfig>,
}

impl AppState {
    pub fn new(db_path: PathBuf, allow_local_dev_actor: Option<String>) -> Self {
        Self::with_oidc(db_path, allow_local_dev_actor, OidcConfig::from_env())
    }

    pub fn with_oidc(
        db_path: PathBuf,
        allow_local_dev_actor: Option<String>,
        oidc: Option<OidcConfig>,
    ) -> Self {
        let (events_tx, _) = broadcast::channel(256);
        Self {
            db_path,
            events_tx,
            allow_local_dev_actor,
            oidc,
        }
    }

    pub fn open_db(&self) -> anyhow::Result<Database> {
        Database::open(&self.db_path)
    }

    pub fn publish(&self, ev: EventRecord) {
        let _ = self.events_tx.send(ev);
    }
}

pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    pub fn unauthorized(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            message: msg.into(),
        }
    }

    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: msg.into(),
        }
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(err: anyhow::Error) -> Self {
        if let Some(db_err) = err.downcast_ref::<DbError>() {
            let status = match db_err {
                DbError::NotFound(_) => StatusCode::NOT_FOUND,
                DbError::Forbidden(_) => StatusCode::FORBIDDEN,
                DbError::Conflict(_) => StatusCode::CONFLICT,
            };
            return Self {
                status,
                message: db_err.to_string(),
            };
        }
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: err.to_string(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(serde_json::json!({
                "ok": false,
                "error": self.message,
            })),
        )
            .into_response()
    }
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        // Webapp & GrapheneOS PWA assets
        .route("/", get(index_html_handler))
        .route("/manifest.webmanifest", get(manifest_handler))
        .route("/icon.svg", get(icon_handler))
        .route("/sw.js", get(sw_handler))
        // Zitadel OIDC + Session Cookie endpoints
        .route("/auth/login", get(oidc_login_handler))
        .route("/auth/callback", get(oidc_callback_handler))
        .route("/auth/token-session", post(token_session_handler))
        .route("/auth/logout", post(logout_handler))
        .route("/api/v1/auth/me", get(auth_me_handler))
        // Core REST + SSE API
        .route("/api/v1/health", get(health_handler))
        .route("/api/v1/summary", get(summary_handler))
        .route("/api/v1/projects", get(list_projects_handler))
        .route("/api/v1/projects/{id}/offload", post(offload_project_handler))
        .route("/api/v1/projects/{id}/hydrate", post(hydrate_project_handler))
        .route("/api/v1/cases", get(list_cases_handler).post(create_case_handler))
        .route("/api/v1/cases/{id}", get(get_case_handler))
        .route(
            "/api/v1/cases/{id}/tasks",
            get(list_case_tasks_handler).post(create_case_task_handler),
        )
        .route("/api/v1/cases/{id}/now", post(set_now_handler))
        .route("/api/v1/cases/{id}/claim", post(claim_case_handler))
        .route("/api/v1/cases/{id}/gate", post(open_gate_handler))
        .route("/api/v1/cases/{id}/resolve-gate", post(resolve_gate_handler))
        .route("/api/v1/cases/{id}/hermes", post(dispatch_hermes_handler))
        .route("/api/v1/cases/{id}/close", post(close_case_handler))
        .route("/api/v1/tasks/{id}/toggle", post(toggle_task_handler))
        .route("/api/v1/documents", get(list_docs_handler).post(register_doc_handler))
        .route("/api/v1/documents/{id}/verify", post(verify_doc_handler))
        .route("/api/v1/ooda/scan", post(ooda_scan_handler))
        .route("/api/v1/notify", post(send_notify_handler))
        .route("/api/v1/notifications", get(list_notifications_handler))
        .route("/api/v1/notifications/{id}/dismiss", post(dismiss_notification_handler))
        .route("/api/v1/hermes/sync", post(hermes_sync_handler))
        .route("/api/v1/hermes/reply", post(hermes_reply_handler))
        .route("/api/v1/events/stream", get(sse_stream_handler))
        // CalDAV / iCalendar (RFC 5545 + DAVx5 GrapheneOS discovery)
        .route("/.well-known/caldav", any(well_known_caldav_handler))
        .route("/caldav", any(caldav_root_handler))
        .route("/caldav/", any(caldav_root_handler))
        .route("/caldav/calendar.ics", get(caldav_ics_handler))
        .route("/caldav/{actor}/", any(caldav_actor_collection_handler))
        .route("/caldav/{actor}/calendar.ics", get(caldav_actor_ics_handler))
        .with_state(state)
}

fn extract_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let trimmed = part.trim();
        if let Some((k, v)) = trimmed.split_once('=')
            && k.trim() == name
        {
            return Some(v.trim());
        }
    }
    None
}

fn authenticate_with_method(
    state: &AppState,
    db: &Database,
    headers: &HeaderMap,
    query_token: Option<&str>,
) -> Result<(Actor, String), ApiError> {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::trim)
        .or(query_token);

    if let Some(raw_token) = bearer {
        if let Some(actor) = db.authenticate_token(raw_token)? {
            return Ok((actor, "bearer".to_string()));
        }
        return Err(ApiError::unauthorized("invalid or revoked bearer token"));
    }

    // HTTP Basic Auth (`username:koh_<token>`) for CalDAV clients such as DAVx5 on GrapheneOS.
    if let Some(basic_b64) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Basic "))
    {
        if let Some((_username, pass_token)) = decode_basic_auth_password(basic_b64)
            && let Some(actor) = db.authenticate_token(&pass_token)?
        {
            return Ok((actor, "basic_token".to_string()));
        }
        return Err(ApiError::unauthorized("invalid Basic credentials"));
    }

    if let Some(cookie_val) = extract_cookie(headers, SESSION_COOKIE_NAME)
        && !cookie_val.is_empty()
    {
        if let Some((actor, method)) = db.authenticate_web_session(cookie_val)? {
            return Ok((actor, method));
        }
        return Err(ApiError::unauthorized("expired or invalid web session"));
    }

    if let Some(ref dev_actor_id) = state.allow_local_dev_actor
        && let Some(actor) = db.get_actor(dev_actor_id)?
    {
        return Ok((actor, "local_dev".to_string()));
    }

    Err(ApiError::unauthorized(
        "authentication required (Zitadel OIDC session or Bearer token)",
    ))
}

pub(crate) fn authenticate(
    state: &AppState,
    db: &Database,
    headers: &HeaderMap,
    query_token: Option<&str>,
) -> Result<Actor, ApiError> {
    authenticate_with_method(state, db, headers, query_token).map(|(a, _)| a)
}

fn static_response(content_type: &'static str, body: &'static str) -> Response {
    let mut resp = body.into_response();
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp
}

async fn index_html_handler() -> Response {
    let mut resp = static_response("text/html; charset=utf-8", INDEX_HTML);
    resp.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; style-src 'self' 'unsafe-inline'; script-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'",
        ),
    );
    resp
}

async fn manifest_handler() -> Response {
    static_response("application/manifest+json; charset=utf-8", PWA_MANIFEST_JSON)
}

async fn icon_handler() -> Response {
    static_response("image/svg+xml; charset=utf-8", PWA_ICON_SVG)
}

async fn sw_handler() -> Response {
    static_response("application/javascript; charset=utf-8", PWA_SW_JS)
}

async fn auth_me_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let (actor, auth_method) = authenticate_with_method(&state, &db, &headers, None)?;
    Ok(Json(serde_json::json!({
        "ok": true,
        "actor": actor,
        "auth_method": auth_method,
        "oidc_enabled": state.oidc.is_some(),
    })))
}

async fn oidc_login_handler(
    State(state): State<Arc<AppState>>,
) -> Result<Redirect, ApiError> {
    let Some(ref oidc) = state.oidc else {
        return Ok(Redirect::to("/?oidc=not_configured"));
    };
    let oauth_state = random_url_safe_token(24);
    let code_verifier = random_url_safe_token(32);
    let db = state.open_db()?;
    db.store_oidc_state(&oauth_state, &code_verifier)?;
    let url = build_authorize_redirect_url(oidc, &oauth_state, &code_verifier)?;
    Ok(Redirect::to(&url))
}

#[derive(Debug, Deserialize)]
struct OidcCallbackQuery {
    code: String,
    state: String,
}

async fn oidc_callback_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<OidcCallbackQuery>,
) -> Result<Response, ApiError> {
    let Some(ref oidc) = state.oidc else {
        return Err(ApiError::bad_request("OIDC is not configured on this server"));
    };
    let verifier = {
        let db = state.open_db()?;
        db.consume_oidc_state(&q.state)?
            .ok_or_else(|| ApiError::unauthorized("invalid or expired OIDC state"))?
    };

    let userinfo = exchange_code_for_userinfo(oidc, &q.code, &verifier)
        .await
        .map_err(|e| ApiError::unauthorized(format!("OIDC exchange failed: {e}")))?;
    let (actor_id, display_name) = resolve_actor_from_claims(&userinfo);

    let session_cookie = {
        let db = state.open_db()?;
        let actor = db.bind_oidc_actor(&actor_id, &display_name, &userinfo.sub)?;
        let _ = db.record_event(
            &actor.id,
            "auth.oidc_login",
            "actor",
            &actor.id,
            serde_json::json!({ "sub": userinfo.sub, "email": userinfo.email }),
        )?;
        db.create_web_session(&actor.id, "zitadel_oidc")?
    };

    let cookie_header = format!(
        "{SESSION_COOKIE_NAME}={session_cookie}; HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000"
    );
    let mut resp = Redirect::to("/").into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&cookie_header).map_err(|e| ApiError::bad_request(e.to_string()))?,
    );
    Ok(resp)
}

#[derive(Debug, Deserialize)]
struct TokenSessionReq {
    token: String,
}

async fn token_session_handler(
    State(state): State<Arc<AppState>>,
    Json(req): Json<TokenSessionReq>,
) -> Result<Response, ApiError> {
    let db = state.open_db()?;
    let actor = db
        .authenticate_token(&req.token)?
        .ok_or_else(|| ApiError::unauthorized("invalid or revoked bearer token"))?;
    let session_cookie = db.create_web_session(&actor.id, "token_session")?;
    let cookie_header = format!(
        "{SESSION_COOKIE_NAME}={session_cookie}; HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000"
    );
    let mut resp = Json(serde_json::json!({
        "ok": true,
        "actor": actor,
    }))
    .into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&cookie_header).map_err(|e| ApiError::bad_request(e.to_string()))?,
    );
    Ok(resp)
}

async fn logout_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if let Some(cookie_val) = extract_cookie(&headers, SESSION_COOKIE_NAME) {
        let db = state.open_db()?;
        let _ = db.revoke_web_session(cookie_val);
    }
    let mut resp = Json(serde_json::json!({ "ok": true })).into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_static(
            "koherent_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0",
        ),
    );
    Ok(resp)
}

async fn health_handler() -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "ok": true,
        "service": "koherentd",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn summary_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let summary = db.build_summary(&actor)?;
    Ok(Json(serde_json::to_value(summary).unwrap()))
}

async fn list_projects_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let projects = db.list_projects(&actor)?;
    Ok(Json(serde_json::json!({ "ok": true, "projects": projects })))
}

#[derive(Debug, Default, Deserialize)]
struct OffloadReq {
    dry_run: Option<bool>,
}

fn default_nas_cold_root() -> PathBuf {
    std::env::var_os("KOHERENT_NAS_COLD_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/zyxel-nas/koherent-cold"))
}

async fn offload_project_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<OffloadReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let cold_root = default_nas_cold_root();
    let report = db.offload_project_media(
        &actor,
        &id,
        &cold_root,
        DEFAULT_HEAVY_THRESHOLD_BYTES,
        req.dry_run.unwrap_or(false),
    )?;
    Ok(Json(serde_json::json!({ "ok": true, "report": report })))
}

async fn hydrate_project_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let report = db.hydrate_project_media(&actor, &id)?;
    Ok(Json(serde_json::json!({ "ok": true, "report": report })))
}

#[derive(Debug, Default, Deserialize)]
struct CasesQuery {
    status: Option<String>,
    assignee: Option<String>,
    project_id: Option<String>,
    agent_state: Option<String>,
    include_closed: Option<bool>,
}

async fn list_cases_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<CasesQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let status = match q.status {
        Some(ref s) => Some(Status::from_str(s).map_err(|e| ApiError::bad_request(e.to_string()))?),
        None => None,
    };
    let agent_state = match q.agent_state {
        Some(ref s) => {
            Some(AgentState::from_str(s).map_err(|e| ApiError::bad_request(e.to_string()))?)
        }
        None => None,
    };
    let filter = CaseFilter {
        status,
        assignee_id: q.assignee,
        project_id: q.project_id,
        agent_state,
        include_closed: q.include_closed.unwrap_or(false),
    };
    let cases = db.list_cases(&actor, &filter)?;
    Ok(Json(serde_json::json!({ "ok": true, "cases": cases })))
}

async fn get_case_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let case = db.get_case(&actor, &id)?;
    let tasks = db.list_tasks_for_case(&actor, &id)?;
    Ok(Json(serde_json::json!({
        "ok": true,
        "case": case,
        "tasks": tasks,
    })))
}

async fn list_case_tasks_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let tasks = db.list_tasks_for_case(&actor, &id)?;
    Ok(Json(serde_json::json!({ "ok": true, "tasks": tasks })))
}

#[derive(Debug, Deserialize)]
struct CreateTaskReq {
    title: String,
    assignee_id: Option<String>,
}

async fn create_case_task_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<CreateTaskReq>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    if req.title.trim().is_empty() {
        return Err(ApiError::bad_request("task title cannot be empty"));
    }
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let assignee = req.assignee_id.unwrap_or_else(|| actor.id.clone());
    let (task, ev) = db.add_task(&actor, Some(&id), None, req.title.trim(), &assignee)?;
    state.publish(ev);
    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({ "ok": true, "task": task })),
    ))
}

#[derive(Debug, Deserialize)]
struct CreateCaseReq {
    id: Option<String>,
    title: String,
    project_id: Option<String>,
    pillar_id: Option<String>,
    priority: Option<Priority>,
    assignee_id: Option<String>,
    visibility: Option<Visibility>,
    workflow_ref: Option<String>,
    planned_start: Option<String>,
    planned_end: Option<String>,
    due_at: Option<String>,
    estimated_minutes: Option<i64>,
    body_md: Option<String>,
}

async fn create_case_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CreateCaseReq>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    if req.title.trim().is_empty() {
        return Err(ApiError::bad_request("title cannot be empty"));
    }
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let assignee_id = req.assignee_id.unwrap_or_else(|| actor.id.clone());
    let (case, ev) = db.create_case(
        &actor,
        NewCase {
            id: req.id,
            project_id: req.project_id,
            pillar_id: req.pillar_id,
            title: req.title,
            status: Status::Active,
            status_detail: String::new(),
            priority: req.priority.unwrap_or(Priority::Medium),
            owner_id: actor.id.clone(),
            assignee_id,
            visibility: req.visibility.unwrap_or(Visibility::Shared),
            workflow_ref: req.workflow_ref,
            planned_start: req.planned_start,
            planned_end: req.planned_end,
            due_at: req.due_at,
            estimated_minutes: req.estimated_minutes,
            body_md: req.body_md.unwrap_or_default(),
        },
    )?;
    state.publish(ev);
    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({ "ok": true, "case": case })),
    ))
}

async fn set_now_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let (case, ev) = db.set_now_case(&actor, &id)?;
    state.publish(ev);
    Ok(Json(serde_json::json!({ "ok": true, "case": case })))
}

#[derive(Debug, Deserialize)]
struct ClaimReq {
    session_id: String,
}

async fn claim_case_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<ClaimReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let (case, ev) = db.claim_case(&actor, &id, &req.session_id)?;
    state.publish(ev);
    Ok(Json(serde_json::json!({ "ok": true, "case": case })))
}

#[derive(Debug, Deserialize)]
struct GateReq {
    prompt: String,
    target_human: Option<String>,
}

async fn open_gate_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<GateReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let (case, ev) =
        db.open_human_gate(&actor, &id, &req.prompt, req.target_human.as_deref())?;
    state.publish(ev);
    Ok(Json(serde_json::json!({ "ok": true, "case": case })))
}

#[derive(Debug, Deserialize)]
struct ResolveGateReq {
    decision: String,
    next_assignee: Option<String>,
}

async fn resolve_gate_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<ResolveGateReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let next_assignee = req.next_assignee.as_deref().unwrap_or("hermes");
    let (case, ev) = db.resolve_human_gate(&actor, &id, &req.decision, next_assignee)?;
    state.publish(ev);
    Ok(Json(serde_json::json!({ "ok": true, "case": case })))
}

#[derive(Debug, Deserialize)]
struct CloseReq {
    outcome: Option<String>,
}

async fn close_case_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<CloseReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let (case, ev) = db.close_case(&actor, &id, req.outcome.as_deref().unwrap_or("done"))?;
    state.publish(ev);
    Ok(Json(serde_json::json!({ "ok": true, "case": case })))
}

async fn toggle_task_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let (task, ev) = db.toggle_task(&actor, &id)?;
    state.publish(ev);
    Ok(Json(serde_json::json!({ "ok": true, "task": task })))
}

#[derive(Debug, Default, Deserialize)]
struct DocsQuery {
    project_id: Option<String>,
}

async fn list_docs_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<DocsQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let _actor = authenticate(&state, &db, &headers, None)?;
    let docs = db.list_documents(q.project_id.as_deref())?;
    Ok(Json(serde_json::json!({ "ok": true, "documents": docs })))
}

#[derive(Debug, Deserialize)]
struct RegisterDocReq {
    id: Option<String>,
    project_id: Option<String>,
    case_id: Option<String>,
    title: String,
    file_path: String,
    doc_kind: Option<String>,
    required: Option<bool>,
    max_age_days: Option<i64>,
    default_assignee_id: Option<String>,
    workflow_ref: Option<String>,
}

async fn register_doc_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<RegisterDocReq>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let doc = db.register_document(
        &actor,
        NewDocument {
            id: req.id,
            project_id: req.project_id,
            case_id: req.case_id,
            title: req.title,
            file_path: req.file_path,
            doc_kind: req.doc_kind.unwrap_or_else(|| "deliverable".to_string()),
            required: req.required.unwrap_or(true),
            max_age_days: req.max_age_days,
            default_assignee_id: req
                .default_assignee_id
                .unwrap_or_else(|| "hermes".to_string()),
            workflow_ref: req.workflow_ref,
        },
    )?;
    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({ "ok": true, "document": doc })),
    ))
}

async fn verify_doc_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let (doc, ev) = db.verify_document(&actor, &id)?;
    state.publish(ev);
    Ok(Json(serde_json::json!({ "ok": true, "document": doc })))
}

async fn ooda_scan_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let (report, ev) = db.scan_documents(&actor)?;
    if let Some(ev) = ev {
        state.publish(ev);
    }
    Ok(Json(serde_json::json!({ "ok": true, "report": report })))
}

#[derive(Debug, Deserialize)]
struct SendNotifyReq {
    recipient_id: Option<String>,
    urgency: Option<String>,
    title: String,
    body: Option<String>,
    glyph: Option<String>,
    sticky: Option<bool>,
    case_id: Option<String>,
    action_kind: Option<String>,
    replace_key: Option<String>,
}

async fn send_notify_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<SendNotifyReq>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let (notif, ev) = db.send_notification(
        &actor,
        NewNotification {
            recipient_id: req.recipient_id.unwrap_or_else(|| "pierre-emil".to_string()),
            urgency: req.urgency.unwrap_or_else(|| "normal".to_string()),
            title: req.title,
            body: req.body.unwrap_or_default(),
            glyph: req.glyph,
            sticky: req.sticky.unwrap_or(false),
            case_id: req.case_id,
            action_kind: req.action_kind,
            replace_key: req.replace_key,
        },
    )?;
    state.publish(ev);
    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({ "ok": true, "notification": notif })),
    ))
}

async fn list_notifications_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let notifs = db.list_unread_notifications(&actor)?;
    Ok(Json(serde_json::json!({ "ok": true, "notifications": notifs })))
}

async fn dismiss_notification_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let ev = db.dismiss_notification(&actor, &id)?;
    state.publish(ev);
    Ok(Json(serde_json::json!({ "ok": true })))
}

async fn dispatch_hermes_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let hermes_db = default_hermes_kanban_db();
    let hid = db.dispatch_case_to_hermes1(&actor, &id, &hermes_db, "default")?;
    Ok(Json(serde_json::json!({ "ok": true, "hermes_task_id": hid })))
}

async fn hermes_sync_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let hermes_db = default_hermes_kanban_db();
    let report = db.sync_with_hermes1(&actor, &hermes_db, "default")?;
    Ok(Json(serde_json::json!({ "ok": true, "report": report })))
}

#[derive(Debug, Deserialize)]
struct HermesReplyReq {
    id: String,
    reply: String,
}

async fn hermes_reply_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<HermesReplyReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let hermes_db = default_hermes_kanban_db();
    db.reply_and_unblock_hermes1(&actor, &req.id, &req.reply, &hermes_db)?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(Debug, Default, Deserialize)]
struct SseQuery {
    token: Option<String>,
}

async fn sse_stream_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<SseQuery>,
) -> Result<Sse<impl futures_util::Stream<Item = Result<SseEvent, Infallible>>>, ApiError> {
    let db = state.open_db()?;
    let _actor = authenticate(&state, &db, &headers, q.token.as_deref())?;
    let rx = state.events_tx.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|msg| async move {
        let ev = msg.ok()?;
        let data = serde_json::to_string(&ev).ok()?;
        Some(Ok(SseEvent::default().event(ev.event_kind).data(data)))
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

async fn well_known_caldav_handler() -> Response {
    let mut resp = StatusCode::MOVED_PERMANENTLY.into_response();
    resp.headers_mut()
        .insert(header::LOCATION, HeaderValue::from_static("/caldav/"));
    resp
}

fn caldav_unauthorized_response() -> Response {
    let mut resp = ApiError::unauthorized("CalDAV authentication required").into_response();
    resp.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Basic realm=\"Koherent CalDAV\""),
    );
    resp
}

fn caldav_options_response() -> Response {
    let mut resp = StatusCode::OK.into_response();
    resp.headers_mut().insert(
        HeaderValue::from_static("dav")
            .to_str()
            .ok()
            .and_then(|s| header::HeaderName::from_str(s).ok())
            .unwrap(),
        HeaderValue::from_static("1, 2, calendar-access"),
    );
    resp.headers_mut().insert(
        header::ALLOW,
        HeaderValue::from_static("OPTIONS, GET, HEAD, PROPFIND"),
    );
    resp
}

async fn caldav_root_handler(
    method: Method,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<SseQuery>,
) -> Response {
    if method == Method::OPTIONS {
        return caldav_options_response();
    }
    let Ok(db) = state.open_db() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let Ok(actor) = authenticate(&state, &db, &headers, q.token.as_deref()) else {
        return caldav_unauthorized_response();
    };
    let xml = build_caldav_multistatus_xml(&actor.id);
    let mut resp = (StatusCode::MULTI_STATUS, xml).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/xml; charset=utf-8"),
    );
    resp
}

async fn caldav_actor_collection_handler(
    method: Method,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(target_actor): AxumPath<String>,
    Query(q): Query<SseQuery>,
) -> Response {
    if method == Method::OPTIONS {
        return caldav_options_response();
    }
    let Ok(db) = state.open_db() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let Ok(actor) = authenticate(&state, &db, &headers, q.token.as_deref()) else {
        return caldav_unauthorized_response();
    };
    if actor.id != target_actor && actor.kind != "system" {
        return StatusCode::FORBIDDEN.into_response();
    }
    let xml = build_caldav_multistatus_xml(&actor.id);
    let mut resp = (StatusCode::MULTI_STATUS, xml).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/xml; charset=utf-8"),
    );
    resp
}

async fn caldav_ics_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<SseQuery>,
) -> Response {
    let Ok(db) = state.open_db() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let Ok(actor) = authenticate(&state, &db, &headers, q.token.as_deref()) else {
        return caldav_unauthorized_response();
    };
    match build_icalendar_feed(&db, &actor) {
        Ok(ics) => {
            let mut resp = (StatusCode::OK, ics).into_response();
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/calendar; charset=utf-8"),
            );
            resp
        }
        Err(e) => ApiError::from(e).into_response(),
    }
}

async fn caldav_actor_ics_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(target_actor): AxumPath<String>,
    Query(q): Query<SseQuery>,
) -> Response {
    let Ok(db) = state.open_db() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let Ok(actor) = authenticate(&state, &db, &headers, q.token.as_deref()) else {
        return caldav_unauthorized_response();
    };
    if actor.id != target_actor && actor.kind != "system" {
        return StatusCode::FORBIDDEN.into_response();
    }
    match build_icalendar_feed(&db, &actor) {
        Ok(ics) => {
            let mut resp = (StatusCode::OK, ics).into_response();
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/calendar; charset=utf-8"),
            );
            resp
        }
        Err(e) => ApiError::from(e).into_response(),
    }
}

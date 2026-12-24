use crate::caldav::{
    build_caldav_multistatus_xml, build_icalendar_feed, decode_basic_auth_password,
};
use crate::db::{Database, DbError};
use crate::hermes1::HermesCardState;
use crate::models::{
    Actor, AgentState, CaseFilter, EventRecord, NewCase, NewNotification, Priority, Status,
    Visibility,
};
use crate::oidc::{
    OidcConfig, build_authorize_redirect_url, exchange_code_for_userinfo, random_url_safe_token,
    resolve_actor_from_claims,
};
use crate::ooda::{DocumentVerification, NewDocument};
use crate::queue::{Lane, QueueFilter, StateFilter, UndependTarget};
use crate::storage::{self, DEFAULT_HEAVY_THRESHOLD_BYTES};
use crate::webapp::{INDEX_HTML, PWA_ICON_SVG, PWA_MANIFEST_JSON, PWA_SW_JS};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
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
        Database::open_server(&self.db_path)
    }

    pub fn publish(&self, ev: EventRecord) {
        let _ = self.events_tx.send(ev);
    }

    /// Publishes every event `actor_id` recorded after `before` (see `Database::last_event_id`).
    /// Used by handlers whose DB call records events internally. SSE delivery is filtered per
    /// subscriber by `event_visible_to`.
    pub fn publish_since(&self, db: &Database, before: i64, actor_id: &str) {
        if let Ok(evs) = db.events_after(before, actor_id) {
            for ev in evs {
                self.publish(ev);
            }
        }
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

impl DbError {
    fn into_api(self) -> ApiError {
        ApiError::from(anyhow::Error::new(self))
    }
}

/// E10c: the Hermes bridge no longer exists on the server (the former `/hermes/*` endpoints are
/// gone). `KOHERENT_SERVER_HERMES=1` only keeps a single-host install on the pre-E10 layout:
/// the Hermes tables stay in the daemon's database and `summary` serves their cards.
fn server_hermes_enabled() -> bool {
    std::env::var("KOHERENT_SERVER_HERMES").is_ok_and(|v| v == "1")
}

/// True when `bind` (`host:port`) listens on loopback only.
pub fn bind_is_loopback(bind: &str) -> bool {
    let host = bind.rsplit_once(':').map_or(bind, |(h, _)| h);
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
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
        .route(
            "/api/v1/projects/{id}/offload",
            post(offload_project_handler),
        )
        .route(
            "/api/v1/projects/{id}/hydrate",
            post(hydrate_project_handler),
        )
        .route(
            "/api/v1/cases",
            get(list_cases_handler).post(create_case_handler),
        )
        .route("/api/v1/cases/{id}", get(get_case_handler))
        // E12a: the card map's server half (contracts/e12-kontextkarta.md §4.2).
        .route("/api/v1/cases/{id}/context", get(case_context_handler))
        .route("/api/v1/context", get(anchor_context_handler))
        .route(
            "/api/v1/cases/{id}/tasks",
            get(list_case_tasks_handler).post(create_case_task_handler),
        )
        .route("/api/v1/cases/{id}/now", post(set_now_handler))
        .route("/api/v1/cases/{id}/claim", post(claim_case_handler))
        .route("/api/v1/cases/{id}/gate", post(open_gate_handler))
        .route(
            "/api/v1/cases/{id}/resolve-gate",
            post(resolve_gate_handler),
        )
        .route("/api/v1/cases/{id}/hermes-link", post(hermes_link_handler))
        .route(
            "/api/v1/cases/{id}/hermes-state",
            post(hermes_state_handler),
        )
        .route("/api/v1/cases/{id}/close", post(close_case_handler))
        // E10a: priority queue (E9) over REST
        .route("/api/v1/queue", get(queue_handler))
        .route("/api/v1/search", get(records_search_handler))
        .route("/api/v1/books", get(list_books_handler))
        .route("/api/v1/books/{q}", get(book_detail_handler))
        .route("/api/v1/books/{q}/chapter/{chapter}", get(chapter_handler))
        .route("/api/v1/records", get(list_records_handler))
        .route("/api/v1/records/{kind}/{id}", get(get_record_handler))
        .route(
            "/api/v1/records/{kind}/{id}/history",
            get(record_history_handler),
        )
        .route("/api/v1/next", post(next_handler))
        .route("/api/v1/rank/case/{id}", post(rank_case_handler))
        .route("/api/v1/rank/project/{id}", post(rank_project_handler))
        .route("/api/v1/cases/{id}/depend", post(depend_handler))
        .route("/api/v1/cases/{id}/undepend", post(undepend_handler))
        .route("/api/v1/cases/{id}/schedule", post(schedule_handler))
        .route("/api/v1/cases/{id}/unschedule", post(unschedule_handler))
        .route("/api/v1/gcal/events", get(gcal_events_handler))
        .route("/api/v1/orgs", get(list_orgs_handler))
        // E13: AI-Native Sales & CRM Pipelines
        .route(
            "/api/v1/crm/accounts",
            get(crm_list_accounts_handler).post(crm_upsert_account_handler),
        )
        .route("/api/v1/crm/accounts/facets", get(crm_account_facets_handler))
        .route("/api/v1/crm/accounts/batch-tag", post(crm_batch_tag_accounts_handler))
        .route("/api/v1/crm/accounts/{id}/tags", post(crm_update_account_tags_handler))
        .route(
            "/api/v1/crm/contacts",
            get(crm_list_contacts_handler).post(crm_upsert_contact_handler),
        )
        .route(
            "/api/v1/crm/pipelines",
            get(crm_list_pipelines_handler).post(crm_create_pipeline_handler),
        )
        .route("/api/v1/crm/pipelines/{id}", get(crm_get_pipeline_board_handler))
        .route(
            "/api/v1/crm/pipelines/{id}/stages",
            post(crm_add_stage_handler),
        )
        .route("/api/v1/crm/deals", get(crm_list_deals_handler))
        .route("/api/v1/crm/deals/batch", post(crm_batch_create_deals_handler))
        .route("/api/v1/crm/deals/batch-move", post(crm_batch_move_deals_handler))
        .route("/api/v1/crm/deals/{id}", get(crm_get_deal_detail_handler))
        .route("/api/v1/crm/deals/{id}/move", post(crm_move_deal_handler))
        .route("/api/v1/crm/deals/{id}/attach", post(crm_attach_artifact_handler))
        .route(
            "/api/v1/crm/deals/{id}/contacts",
            post(crm_link_or_create_deal_contact_handler),
        )
        .route(
            "/api/v1/crm/deals/{id}/contacts/{contact_id}/unlink",
            post(crm_unlink_deal_contact_handler),
        )
        .route("/api/v1/crm/interactions", post(crm_log_interaction_handler))
        // E14 — Multi-Entity Ledger, SIE 4, Household Budget & Consulting Billing
        .route(
            "/api/v1/finance/books",
            get(fin_list_books_handler).post(fin_create_book_handler),
        )
        .route(
            "/api/v1/finance/books/{book_id}/accounts",
            get(fin_list_accounts_handler).post(fin_upsert_account_handler),
        )
        .route(
            "/api/v1/finance/books/{book_id}/fiscal-years",
            get(fin_list_fys_handler).post(fin_create_fy_handler),
        )
        .route(
            "/api/v1/finance/fiscal-years/{fy_id}/lock",
            post(fin_lock_fy_handler),
        )
        .route(
            "/api/v1/finance/fiscal-years/{fy_id}/opening-balance",
            post(fin_set_ib_handler),
        )
        .route(
            "/api/v1/finance/books/{book_id}/vouchers",
            get(fin_list_vouchers_handler).post(fin_create_voucher_handler),
        )
        .route(
            "/api/v1/finance/vouchers/{id}",
            get(fin_get_voucher_handler).delete(fin_delete_draft_voucher_handler),
        )
        .route(
            "/api/v1/finance/vouchers/{id}/post",
            post(fin_post_voucher_handler),
        )
        .route(
            "/api/v1/finance/vouchers/{id}/reverse",
            post(fin_reverse_voucher_handler),
        )
        .route(
            "/api/v1/finance/books/{book_id}/bank-accounts",
            get(fin_list_bank_accounts_handler).post(fin_upsert_bank_account_handler),
        )
        .route(
            "/api/v1/finance/bank-accounts/{bank_account_id}/import",
            post(fin_import_bank_txs_handler),
        )
        .route(
            "/api/v1/finance/books/{book_id}/bank-transactions",
            get(fin_list_bank_txs_handler),
        )
        .route(
            "/api/v1/finance/bank-transactions/{tx_id}/reconcile",
            post(fin_reconcile_bank_tx_handler),
        )
        .route(
            "/api/v1/finance/books/{book_id}/receipts",
            get(fin_list_receipts_handler).post(fin_add_receipts_handler),
        )
        .route(
            "/api/v1/finance/books/{book_id}/household-budget",
            get(fin_household_budget_handler),
        )
        .route(
            "/api/v1/finance/books/{book_id}/time-entries",
            get(fin_list_time_handler).post(fin_log_time_handler),
        )
        .route(
            "/api/v1/finance/books/{book_id}/invoices",
            get(fin_list_invoices_handler).post(fin_create_invoice_handler),
        )
        .route(
            "/api/v1/finance/invoices/{id}/status",
            post(fin_update_invoice_status_handler),
        )
        .route(
            "/api/v1/finance/books/{book_id}/consulting-summary",
            get(fin_consulting_summary_handler),
        )
        .route(
            "/api/v1/finance/books/{book_id}/report",
            get(fin_report_handler),
        )
        .route(
            "/api/v1/finance/books/{book_id}/sie4e",
            get(fin_export_sie4e_handler),
        )
        .route(
            "/api/v1/finance/books/{book_id}/sie4-import",
            post(fin_import_sie4_handler),
        )
        .route("/api/v1/mcp", post(mcp_jsonrpc_handler))
        .route("/api/v1/tasks/{id}/toggle", post(toggle_task_handler))
        .route(
            "/api/v1/documents",
            get(list_docs_handler).post(register_doc_handler),
        )
        .route("/api/v1/documents/{id}/verify", post(verify_doc_handler))
        .route("/api/v1/ooda/scan", post(ooda_scan_handler))
        .route("/api/v1/notify", post(send_notify_handler))
        .route("/api/v1/notifications", get(list_notifications_handler))
        .route(
            "/api/v1/notifications/{id}/dismiss",
            post(dismiss_notification_handler),
        )
        .route(
            "/api/v1/notifications/{id}/ack-desktop",
            post(ack_notification_desktop_handler),
        )
        .route("/api/v1/events/stream", get(sse_stream_handler))
        // CalDAV / iCalendar (RFC 5545 + DAVx5 GrapheneOS discovery)
        .route("/.well-known/caldav", any(well_known_caldav_handler))
        .route("/caldav", any(caldav_root_handler))
        .route("/caldav/", any(caldav_root_handler))
        .route("/caldav/calendar.ics", get(caldav_ics_handler))
        .route("/caldav/{actor}/", any(caldav_actor_collection_handler))
        .route(
            "/caldav/{actor}/calendar.ics",
            get(caldav_actor_ics_handler),
        )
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
    static_response(
        "application/manifest+json; charset=utf-8",
        PWA_MANIFEST_JSON,
    )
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

async fn oidc_login_handler(State(state): State<Arc<AppState>>) -> Result<Redirect, ApiError> {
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
        return Err(ApiError::bad_request(
            "OIDC is not configured on this server",
        ));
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
        HeaderValue::from_static("koherent_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0"),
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
    let mut summary = db.build_summary(&actor)?;
    // E10a: Hermes cards live in each laptop's own kanban.db (option B). Whatever sits in the
    // server's copy of the old unified file is not served to anyone.
    if !server_hermes_enabled() {
        summary.hermes_cards.clear();
    }
    Ok(Json(serde_json::to_value(summary).unwrap()))
}

async fn list_projects_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let projects = db.list_projects(&actor)?;
    Ok(Json(
        serde_json::json!({ "ok": true, "projects": projects }),
    ))
}

#[derive(Debug, Default, Deserialize)]
struct SearchParams {
    q: Option<String>,
    kinds: Option<String>,
    limit: Option<usize>,
    raw: Option<bool>,
}

/// 400 for input errors (empty query, unknown kind, FTS5 syntax), everything else via From.
fn search_err(err: anyhow::Error) -> ApiError {
    let msg = err.to_string();
    if msg.contains("empty search query")
        || msg.contains("unknown kind")
        || msg.contains("search failed")
        || msg.contains("full-text search needs")
    {
        return ApiError::bad_request(msg);
    }
    ApiError::from(err)
}

// E11: read vault records without files (contracts/e11-vault-to-db.md §5.2).

async fn records_search_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(p): Query<SearchParams>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let query = p.q.unwrap_or_default();
    let kinds: Vec<String> = p
        .kinds
        .unwrap_or_default()
        .split(',')
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_string())
        .collect();
    let limit = p.limit.unwrap_or(10).clamp(1, 100);
    let hits = db
        .search_records(&actor, &query, &kinds, limit, p.raw.unwrap_or(false))
        .map_err(search_err)?;
    Ok(Json(serde_json::json!({ "ok": true, "hits": hits })))
}

async fn list_books_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let books = db.list_books(&actor)?;
    Ok(Json(serde_json::json!({ "ok": true, "books": books })))
}

async fn book_detail_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(q): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let d = db.get_book(&actor, &q)?;
    Ok(Json(
        serde_json::json!({ "ok": true, "book": d.book, "chapters": d.chapters }),
    ))
}

#[derive(Debug, Default, Deserialize)]
struct VersionParam {
    version: Option<i64>,
}

async fn chapter_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath((q, chapter)): AxumPath<(String, String)>,
    Query(p): Query<VersionParam>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let rec = db.get_chapter(&actor, &q, &chapter, p.version)?;
    Ok(Json(serde_json::json!({ "ok": true, "record": rec })))
}

#[derive(Debug, Default, Deserialize)]
struct RecordsListParams {
    kind: Option<String>,
    owner: Option<String>,
    limit: Option<usize>,
}

async fn list_records_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(p): Query<RecordsListParams>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let Some(kind) = p.kind else {
        return Err(ApiError::bad_request("missing kind (briefing|journal)"));
    };
    let limit = p.limit.unwrap_or(20).clamp(1, 200);
    let records = db
        .list_records(&actor, &kind, p.owner.as_deref(), limit)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    Ok(Json(serde_json::json!({ "ok": true, "records": records })))
}

async fn get_record_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath((kind, id)): AxumPath<(String, String)>,
    Query(p): Query<VersionParam>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let rec = db.get_record(&actor, &kind, &id, p.version)?;
    Ok(Json(serde_json::json!({ "ok": true, "record": rec })))
}

async fn record_history_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath((kind, id)): AxumPath<(String, String)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let history = db.record_history(&actor, &kind, &id)?;
    Ok(Json(serde_json::json!({ "ok": true, "history": history })))
}

#[derive(Debug, Default, Deserialize)]
struct OffloadReq {
    dry_run: Option<bool>,
}

fn default_nas_cold_root() -> PathBuf {
    std::env::var_os("KOHERENT_NAS_COLD_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(storage::DEFAULT_NAS_COLD_DIR))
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

/// E12a query for the context routes: `tenant` is required; `full=1|true` lifts the neighbour cap.
#[derive(Debug, Deserialize)]
struct ContextParams {
    tenant: Option<String>,
    full: Option<String>,
    project: Option<String>,
}

fn context_response(
    db: &Database,
    actor: &Actor,
    anchor: crate::context::Anchor<'_>,
    p: &ContextParams,
) -> Result<Json<serde_json::Value>, ApiError> {
    use crate::context::{CtxError, build_context};
    let full = p
        .full
        .as_deref()
        .is_some_and(|f| matches!(f, "1" | "true" | "yes"));
    let tenant = p.tenant.as_deref().unwrap_or("");
    match build_context(db, actor, anchor, tenant, full) {
        Ok(ctx) => Ok(Json(serde_json::json!({ "ok": true, "context": ctx }))),
        Err(CtxError::BadRequest(m)) => Err(ApiError::bad_request(m)),
        // Generic bodies on purpose: no title, no id, and the same 404 for "missing" and "not in
        // this tenant" (E12a-12).
        Err(CtxError::Forbidden) => Err(ApiError {
            status: StatusCode::FORBIDDEN,
            message: "åtkomst nekad".into(),
        }),
        Err(CtxError::NotFound) => Err(ApiError {
            status: StatusCode::NOT_FOUND,
            message: "ärendet finns inte i tenanten".into(),
        }),
        Err(CtxError::Internal(e)) => Err(ApiError::from(e)),
    }
}

async fn case_context_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(p): Query<ContextParams>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    context_response(&db, &actor, crate::context::Anchor::Case(&id), &p)
}

/// `GET /api/v1/context?tenant=<org>[&project=<id>]`: the chain through a project (card line
/// `Projekt:`) or just the org row (card without a case).
async fn anchor_context_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(p): Query<ContextParams>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let anchor = match p.project.as_deref() {
        Some(id) if !id.is_empty() => crate::context::Anchor::Project(id),
        _ => crate::context::Anchor::OrgOnly,
    };
    context_response(&db, &actor, anchor, &p)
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
    let (case, ev) = db.open_human_gate(&actor, &id, &req.prompt, req.target_human.as_deref())?;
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
    let actor = authenticate(&state, &db, &headers, None)?;
    let docs = db.list_documents_for(&actor, q.project_id.as_deref())?;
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
    AxumPath(doc_id): AxumPath<String>,
    body: axum::body::Bytes,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let posted = parse_document_verification(&body)?;
    let (doc, ev) = match posted {
        Some(posted) => db.verify_document_with_payload(&actor, &doc_id, posted)?,
        None => db.verify_document(&actor, &doc_id)?,
    };
    state.publish(ev);
    Ok(Json(serde_json::json!({ "ok": true, "document": doc })))
}

/// The verification a laptop computes over a file the server cannot read. A bodyless POST keeps
/// today's behaviour (the server hashes `documents.file_path` itself) so older clients keep
/// working; a non-empty body must be complete and well-formed, because a bad hash must be
/// rejected rather than written quietly.
fn parse_document_verification(
    body: &[u8],
) -> Result<Option<DocumentVerification>, ApiError> {
    if body.is_empty() {
        return Ok(None);
    }
    let value: serde_json::Value = serde_json::from_slice(body)
        .map_err(|err| ApiError::bad_request(format!("body is not valid JSON: {err}")))?;
    let hash = value
        .get("blake3_hash")
        .and_then(serde_json::Value::as_str)
        .filter(|hash| {
            hash.len() == 64
                && hash
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        })
        .ok_or_else(|| {
            ApiError::bad_request("blake3_hash must be 64 lowercase hex characters")
        })?;
    let size_bytes = value
        .get("size_bytes")
        .and_then(serde_json::Value::as_i64)
        .filter(|size| *size >= 0)
        .ok_or_else(|| ApiError::bad_request("size_bytes must be a non-negative integer"))?;
    let last_modified_at = value
        .get("last_modified_at")
        .and_then(serde_json::Value::as_str)
        .filter(|ts| chrono::DateTime::parse_from_rfc3339(ts).is_ok())
        .ok_or_else(|| {
            ApiError::bad_request("last_modified_at must be an RFC3339 timestamp")
        })?;
    Ok(Some(DocumentVerification {
        blake3_hash: hash.to_string(),
        size_bytes,
        last_modified_at: last_modified_at.to_string(),
    }))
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
            recipient_id: req
                .recipient_id
                .unwrap_or_else(|| "pierre-emil".to_string()),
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
    Ok(Json(
        serde_json::json!({ "ok": true, "notifications": notifs }),
    ))
}

async fn dismiss_notification_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    if id != "all" && !db.notification_addressed_to(&actor, &id)? {
        return Err(DbError::NotFound(format!("notification '{id}'")).into_api());
    }
    let ev = db.dismiss_notification(&actor, &id)?;
    state.publish(ev);
    Ok(Json(serde_json::json!({ "ok": true })))
}

async fn ack_notification_desktop_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    if !db.notification_addressed_to(&actor, &id)? {
        return Err(DbError::NotFound(format!("notification '{id}'")).into_api());
    }
    db.ack_notification_desktop(&id)?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(Debug, Deserialize)]
struct HermesLinkReq {
    card_id: String,
    profile: Option<String>,
    assignee: Option<String>,
}

/// E10c: a laptop's bridge reports that it created kanban card `card_id` for this case.
async fn hermes_link_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<HermesLinkReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if req.card_id.trim().is_empty() {
        return Err(ApiError::bad_request("card_id cannot be empty"));
    }
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let (case, ev) = db.link_hermes_card(
        &actor,
        &id,
        req.card_id.trim(),
        req.profile.as_deref().unwrap_or("default"),
        req.assignee.as_deref(),
    )?;
    if let Some(ev) = ev {
        state.publish(ev);
    }
    Ok(Json(serde_json::json!({ "ok": true, "case": case })))
}

#[derive(Debug, Deserialize)]
struct HermesStateReq {
    card_id: String,
    state: String,
}

/// E10c: the linked card runs / waits for its reviewer / is ready again. Never a gate.
async fn hermes_state_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<HermesStateReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let card_state = HermesCardState::parse(&req.state)
        .ok_or_else(|| ApiError::bad_request("state must be queued, running or review"))?;
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let (case, ev) = db.set_hermes_card_state(&actor, &id, &req.card_id, card_state)?;
    if let Some(ev) = ev {
        state.publish(ev);
    }
    Ok(Json(serde_json::json!({ "ok": true, "case": case })))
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
    let viewer = authenticate(&state, &db, &headers, q.token.as_deref())?;
    let rx = state.events_tx.subscribe();
    let st = state.clone();
    let stream = BroadcastStream::new(rx).filter_map(move |msg| {
        let st = st.clone();
        let viewer = viewer.clone();
        async move {
            let ev = msg.ok()?;
            // E10a §1.3: a subscriber only receives events about things they may see.
            let visible = st
                .open_db()
                .map(|db| db.event_visible_to(&viewer, &ev))
                .unwrap_or(false);
            if !visible {
                return None;
            }
            // Strip secondary ids (dependency targets, renumbered peers) this viewer may not see.
            let ev = st
                .open_db()
                .map(|db| db.scrub_event_for(&viewer, &ev))
                .unwrap_or(ev);
            let data = serde_json::to_string(&ev).ok()?;
            Some(Ok(SseEvent::default().event(ev.event_kind).data(data)))
        }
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

// ---------------------------------------------------------------------------
// E10a: priority queue (E9), calendar, orgs — same JSON as `koherent --json`
// ---------------------------------------------------------------------------

/// Serialises `value` and adds `"ok": true` at the top level (objects only).
fn ok_object<T: Serialize>(value: &T) -> Result<Json<serde_json::Value>, ApiError> {
    let mut v = serde_json::to_value(value).map_err(|e| ApiError::from(anyhow::Error::new(e)))?;
    if let Some(obj) = v.as_object_mut() {
        obj.insert("ok".to_string(), serde_json::Value::Bool(true));
    }
    Ok(Json(v))
}

#[derive(Debug, Default, Deserialize)]
struct QueueQuery {
    lane: Option<String>,
    state: Option<String>,
    limit: Option<usize>,
}

async fn queue_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<QueueQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let lane = match q.lane.as_deref().filter(|s| !s.is_empty()) {
        Some(l) => Some(Lane::from_str(l).map_err(|e| ApiError::bad_request(e.to_string()))?),
        None => None,
    };
    let state_filter = match q.state.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => StateFilter::from_str(s).map_err(|e| ApiError::bad_request(e.to_string()))?,
        None => QueueFilter::default().state,
    };
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let rep = db.queue(
        &actor,
        &QueueFilter {
            lane,
            state: state_filter,
            limit: q.limit,
        },
    )?;
    ok_object(&rep)
}

#[derive(Debug, Default, Deserialize)]
struct NextReq {
    session: Option<String>,
    lane: Option<Lane>,
}

async fn next_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Option<Json<NextReq>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let before = db.last_event_id()?;
    let session = req
        .session
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "hermes-worker".to_string());
    let job = db.claim_next_agent_job_in_lane(&actor, &session, req.lane)?;
    state.publish_since(&db, before, &actor.id);
    Ok(Json(serde_json::json!({ "ok": true, "job": job })))
}

#[derive(Debug, Deserialize)]
struct RankReq {
    position: usize,
}

async fn rank_case_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<RankReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if req.position == 0 {
        return Err(ApiError::bad_request("position must be >= 1"));
    }
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let before = db.last_event_id()?;
    let out = db.rank_case(&actor, &id, req.position)?;
    state.publish_since(&db, before, &actor.id);
    ok_object(&out)
}

async fn rank_project_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<RankReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if req.position == 0 {
        return Err(ApiError::bad_request("position must be >= 1"));
    }
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let before = db.last_event_id()?;
    let out = db.rank_project(&actor, &id, req.position)?;
    state.publish_since(&db, before, &actor.id);
    ok_object(&out)
}

#[derive(Debug, Deserialize)]
struct DependReq {
    on: Option<String>,
    on_person: Option<String>,
}

async fn depend_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<DependReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let before = db.last_event_id()?;
    let (kind, target, added) = match (req.on, req.on_person) {
        (Some(dep), None) => {
            let added = db.add_case_dependency(&actor, &id, &dep)?;
            ("case", dep, added)
        }
        (None, Some(who)) => {
            if who.trim().is_empty() {
                return Err(ApiError::bad_request("on_person must not be empty"));
            }
            let added = db.add_person_dependency(&actor, &id, &who)?;
            ("person", who, added)
        }
        _ => {
            return Err(ApiError::bad_request(
                "use exactly one of `on` (case id) or `on_person` (person slug)",
            ));
        }
    };
    state.publish_since(&db, before, &actor.id);
    Ok(Json(serde_json::json!({
        "ok": true, "case_id": id, "kind": kind, "target": target, "added": added
    })))
}

#[derive(Debug, Default, Deserialize)]
struct UndependReq {
    on: Option<String>,
    person: Option<bool>,
}

async fn undepend_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<UndependReq>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let before = db.last_event_id()?;
    let target = match (req.on, req.person.unwrap_or(false)) {
        (Some(dep), false) => UndependTarget::Case(dep),
        (None, true) => UndependTarget::Person,
        (None, false) => UndependTarget::All,
        (Some(_), true) => {
            return Err(ApiError::bad_request(
                "`on` and `person` cannot be combined",
            ));
        }
    };
    db.remove_dependency(&actor, &id, &target)?;
    state.publish_since(&db, before, &actor.id);
    Ok(Json(serde_json::json!({ "ok": true, "case_id": id })))
}

#[derive(Debug, Deserialize)]
struct ScheduleReq {
    not_before: String,
}

async fn schedule_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<ScheduleReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if crate::queue::parse_ymd(&req.not_before).is_none() {
        return Err(ApiError::bad_request(format!(
            "invalid date '{}' (expected YYYY-MM-DD)",
            req.not_before
        )));
    }
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let before = db.last_event_id()?;
    let changed = db.schedule_case(&actor, &id, &req.not_before)?;
    state.publish_since(&db, before, &actor.id);
    Ok(Json(serde_json::json!({
        "ok": true, "case_id": id, "not_before": req.not_before, "changed": changed
    })))
}

async fn unschedule_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let before = db.last_event_id()?;
    db.unschedule_case(&actor, &id)?;
    state.publish_since(&db, before, &actor.id);
    Ok(Json(serde_json::json!({ "ok": true, "case_id": id })))
}

#[derive(Debug, Default, Deserialize)]
struct GcalQuery {
    days: Option<i64>,
}

async fn gcal_events_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<GcalQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    // Same window as `koherent gcal list --days N`.
    let days = q.days.unwrap_or(14);
    let now = chrono::Local::now().fixed_offset();
    let from = now - chrono::Duration::hours(2);
    let to = now + chrono::Duration::days(days.max(1));
    let events = db.list_calendar_events_between(&actor.id, from, to)?;
    Ok(Json(serde_json::json!({ "ok": true, "events": events })))
}

async fn list_orgs_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let orgs = db.list_orgs(&actor)?;
    Ok(Json(serde_json::json!({ "ok": true, "orgs": orgs })))
}

// ============================================================================
// E13: AI-Native Sales & CRM Pipelines REST handlers
// ============================================================================

#[derive(Debug, Default, Deserialize)]
struct CrmAccountsQuery {
    org_id: Option<String>,
    segment: Option<String>,
    country: Option<String>,
    tier: Option<String>,
    tag: Option<String>,
    q: Option<String>,
    has_contact: Option<bool>,
    exclude_pipeline_id: Option<String>,
    limit: Option<usize>,
}

async fn crm_list_accounts_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<CrmAccountsQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let filter = crate::crm::CrmAccountFilter {
        org_id: q.org_id,
        segment: q.segment,
        country: q.country,
        tier: q.tier,
        tag: q.tag,
        q: q.q,
        has_contact: q.has_contact,
        exclude_pipeline_id: q.exclude_pipeline_id,
        limit: q.limit.or(Some(500)),
    };
    let accounts = db.crm_list_accounts(&actor, &filter)?;
    Ok(Json(serde_json::json!({ "ok": true, "accounts": accounts })))
}

#[derive(Debug, Deserialize)]
struct CrmUpdateTagsReq {
    #[serde(default)]
    add: Vec<String>,
    #[serde(default)]
    remove: Vec<String>,
    #[serde(default)]
    replace: Option<Vec<String>>,
}

async fn crm_update_account_tags_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<CrmUpdateTagsReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let account = db.crm_update_account_tags(&actor, &id, &req.add, &req.remove, req.replace.as_deref())?;
    Ok(Json(serde_json::json!({ "ok": true, "account": account })))
}

#[derive(Debug, Deserialize)]
struct CrmBatchTagReq {
    account_ids: Vec<String>,
    #[serde(default)]
    add: Vec<String>,
    #[serde(default)]
    remove: Vec<String>,
}

async fn crm_batch_tag_accounts_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CrmBatchTagReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let updated = db.crm_batch_tag_accounts(&actor, &req.account_ids, &req.add, &req.remove)?;
    Ok(Json(serde_json::json!({ "ok": true, "updated": updated })))
}

async fn crm_upsert_account_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<crate::crm::NewCrmAccount>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let account = db.crm_upsert_account(&actor, req)?;
    Ok(Json(serde_json::json!({ "ok": true, "account": account })))
}

#[derive(Debug, Default, Deserialize)]
struct CrmOrgQuery {
    org_id: Option<String>,
}

async fn crm_account_facets_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<CrmOrgQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let facets = db.crm_account_facets(&actor, q.org_id.as_deref())?;
    Ok(Json(serde_json::json!({ "ok": true, "facets": facets })))
}

#[derive(Debug, Default, Deserialize)]
struct CrmContactsQuery {
    org_id: Option<String>,
    account_id: Option<String>,
    q: Option<String>,
    limit: Option<usize>,
}

async fn crm_list_contacts_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<CrmContactsQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let contacts = db.crm_list_contacts(
        &actor,
        q.org_id.as_deref(),
        q.account_id.as_deref(),
        q.q.as_deref(),
        q.limit.or(Some(500)),
    )?;
    Ok(Json(serde_json::json!({ "ok": true, "contacts": contacts })))
}

async fn crm_upsert_contact_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<crate::crm::NewCrmContact>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let contact = db.crm_upsert_contact(&actor, req)?;
    Ok(Json(serde_json::json!({ "ok": true, "contact": contact })))
}

async fn crm_list_pipelines_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<CrmOrgQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let pipelines = db.crm_list_pipelines(&actor, q.org_id.as_deref())?;
    Ok(Json(serde_json::json!({ "ok": true, "pipelines": pipelines })))
}

async fn crm_create_pipeline_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<crate::crm::NewCrmPipeline>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let board = db.crm_create_pipeline(&actor, req)?;
    Ok(Json(serde_json::json!({ "ok": true, "board": board })))
}

async fn crm_get_pipeline_board_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let board = db.crm_get_pipeline_board(&actor, &id)?;
    Ok(Json(serde_json::json!({ "ok": true, "board": board })))
}

async fn crm_add_stage_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<crate::crm::NewCrmStage>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let stage = db.crm_add_stage(&actor, &id, req)?;
    Ok(Json(serde_json::json!({ "ok": true, "stage": stage })))
}

#[derive(Debug, Default, Deserialize)]
struct CrmDealsQuery {
    pipeline_id: Option<String>,
    stage_id: Option<String>,
    org_id: Option<String>,
}

async fn crm_list_deals_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<CrmDealsQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let deals = db.crm_list_deals(
        &actor,
        q.pipeline_id.as_deref(),
        q.stage_id.as_deref(),
        q.org_id.as_deref(),
    )?;
    Ok(Json(serde_json::json!({ "ok": true, "deals": deals })))
}

async fn crm_batch_create_deals_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<crate::crm::BatchCreateDealsRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let before = db.last_event_id()?;
    let result = db.crm_batch_create_deals(&actor, req)?;
    state.publish_since(&db, before, &actor.id);
    Ok(Json(serde_json::json!({ "ok": true, "result": result })))
}

async fn crm_get_deal_detail_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let detail = db.crm_get_deal_detail(&actor, &id)?;
    Ok(Json(serde_json::json!({ "ok": true, "detail": detail })))
}

#[derive(Debug, Deserialize)]
struct CrmMoveDealReq {
    stage_id: String,
    #[serde(default)]
    dispatch: Option<bool>,
    #[serde(default)]
    note: Option<String>,
}

async fn crm_move_deal_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<CrmMoveDealReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let before = db.last_event_id()?;
    let moved = db.crm_move_deal(&actor, &id, &req.stage_id, req.dispatch, req.note.as_deref())?;
    state.publish_since(&db, before, &actor.id);
    Ok(Json(serde_json::json!({ "ok": true, "moved": moved })))
}

#[derive(Debug, Deserialize)]
struct CrmBatchMoveReq {
    pipeline_id: String,
    from_stage_id: Option<String>,
    to_stage_id: String,
    #[serde(default)]
    deal_ids: Vec<String>,
    #[serde(default)]
    dispatch: Option<bool>,
}

async fn crm_batch_move_deals_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CrmBatchMoveReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let before = db.last_event_id()?;
    let moved = db.crm_batch_move_deals(
        &actor,
        &req.pipeline_id,
        req.from_stage_id.as_deref(),
        &req.to_stage_id,
        req.deal_ids,
        req.dispatch,
    )?;
    state.publish_since(&db, before, &actor.id);
    Ok(Json(serde_json::json!({ "ok": true, "count": moved.len(), "moved": moved })))
}

#[derive(Debug, Deserialize)]
struct CrmAttachReq {
    kind: String,
    title: String,
    path: String,
}

async fn crm_attach_artifact_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<CrmAttachReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let deal = db.crm_attach_artifact(&actor, &id, &req.kind, &req.title, &req.path)?;
    Ok(Json(serde_json::json!({ "ok": true, "deal": deal })))
}

async fn crm_log_interaction_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<crate::crm::NewCrmInteraction>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let interaction = db.crm_log_interaction(&actor, req)?;
    Ok(Json(serde_json::json!({ "ok": true, "interaction": interaction })))
}

#[derive(Debug, Deserialize)]
struct CrmDealContactReq {
    /// Link an existing contact by ID; if omitted, creates a new contact on the deal's account.
    contact_id: Option<String>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    role: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    phone: String,
    #[serde(default)]
    contact_quality: String,
    #[serde(default)]
    source_url: String,
    #[serde(default = "default_deal_role")]
    deal_role: String,
    #[serde(default)]
    is_primary: bool,
    #[serde(default)]
    notes: String,
}

fn default_deal_role() -> String {
    "stakeholder".to_string()
}

async fn crm_link_or_create_deal_contact_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<CrmDealContactReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let contact_id = match req.contact_id.filter(|s| !s.trim().is_empty()) {
        Some(cid) => cid,
        None => {
            let deal = db.crm_get_deal(&actor, &id)?;
            let created = db.crm_upsert_contact(
                &actor,
                crate::crm::NewCrmContact {
                    org_id: deal.org_id,
                    account_id: Some(deal.account_id),
                    name: req.name,
                    role: req.role,
                    email: req.email,
                    phone: req.phone,
                    contact_quality: req.contact_quality,
                    source_url: req.source_url,
                    relation: "prospect".to_string(),
                    ..Default::default()
                },
            )?;
            created.id
        }
    };
    let deal_contacts = db.crm_link_deal_contact(
        &actor,
        &id,
        &contact_id,
        &req.deal_role,
        req.is_primary,
        &req.notes,
    )?;
    Ok(Json(serde_json::json!({ "ok": true, "deal_contacts": deal_contacts })))
}

async fn crm_unlink_deal_contact_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath((id, contact_id)): AxumPath<(String, String)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let deal_contacts = db.crm_unlink_deal_contact(&actor, &id, &contact_id)?;
    Ok(Json(serde_json::json!({ "ok": true, "deal_contacts": deal_contacts })))
}

// ============================================================================
// E14 — Koherent Ledger & Finance Handlers
// ============================================================================

fn fin_non_empty(s: Option<&str>) -> Option<&str> {
    s.map(str::trim).filter(|v| !v.is_empty())
}

#[derive(Deserialize)]
struct FinBooksQuery {
    org_id: Option<String>,
}

async fn fin_list_books_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<FinBooksQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let books = db.fin_list_books(&actor, fin_non_empty(q.org_id.as_deref()))?;
    Ok(Json(serde_json::json!({ "books": books })))
}

async fn fin_create_book_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<crate::finance::NewFinBook>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let book = db.fin_create_book(&actor, req)?;
    Ok(Json(serde_json::json!({ "ok": true, "book": book })))
}

async fn fin_list_accounts_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(book_id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let accounts = db.fin_list_accounts(&actor, &book_id)?;
    Ok(Json(serde_json::json!({ "accounts": accounts })))
}

async fn fin_upsert_account_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(book_id): AxumPath<String>,
    Json(mut req): Json<crate::finance::NewFinAccount>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    req.book_id = book_id;
    let account = db.fin_upsert_account(&actor, req)?;
    Ok(Json(serde_json::json!({ "ok": true, "account": account })))
}

async fn fin_list_fys_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(book_id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let fiscal_years = db.fin_list_fiscal_years(&actor, &book_id)?;
    Ok(Json(serde_json::json!({ "fiscal_years": fiscal_years })))
}

async fn fin_create_fy_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(book_id): AxumPath<String>,
    Json(mut req): Json<crate::finance::NewFinFiscalYear>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    req.book_id = book_id;
    let fy = db.fin_create_fiscal_year(&actor, req)?;
    Ok(Json(serde_json::json!({ "ok": true, "fiscal_year": fy })))
}

async fn fin_lock_fy_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(fy_id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let fy = db.fin_lock_fiscal_year(&actor, &fy_id)?;
    Ok(Json(serde_json::json!({ "ok": true, "fiscal_year": fy })))
}

#[derive(Deserialize)]
struct SetIbReq {
    account_code: String,
    balance_minor: i64,
}

async fn fin_set_ib_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(fy_id): AxumPath<String>,
    Json(req): Json<SetIbReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    db.fin_set_opening_balance(&actor, &fy_id, &req.account_code, req.balance_minor)?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(Deserialize)]
struct FinVouchersQuery {
    fiscal_year_id: Option<String>,
    status: Option<String>,
    limit: Option<usize>,
}

async fn fin_list_vouchers_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(book_id): AxumPath<String>,
    Query(q): Query<FinVouchersQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let vouchers = db.fin_list_vouchers(
        &actor,
        &book_id,
        fin_non_empty(q.fiscal_year_id.as_deref()),
        fin_non_empty(q.status.as_deref()),
        q.limit.unwrap_or(200),
    )?;
    Ok(Json(serde_json::json!({ "vouchers": vouchers })))
}

async fn fin_create_voucher_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(book_id): AxumPath<String>,
    Json(mut req): Json<crate::finance::NewFinVoucher>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    req.book_id = book_id;
    let voucher = db.fin_create_voucher(&actor, req)?;
    Ok(Json(serde_json::json!({ "ok": true, "voucher": voucher })))
}

async fn fin_get_voucher_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let voucher = db.fin_get_voucher(&actor, &id)?;
    Ok(Json(serde_json::json!({ "voucher": voucher })))
}

async fn fin_delete_draft_voucher_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    db.fin_delete_draft_voucher(&actor, &id)?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

async fn fin_post_voucher_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let voucher = db.fin_post_voucher(&actor, &id)?;
    Ok(Json(serde_json::json!({ "ok": true, "voucher": voucher })))
}

#[derive(Deserialize, Default)]
struct ReverseVoucherReq {
    reversal_date: Option<String>,
    reason: Option<String>,
}

async fn fin_reverse_voucher_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<ReverseVoucherReq>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let req = body.map(|b| b.0).unwrap_or_default();
    let voucher = db.fin_reverse_voucher(
        &actor,
        &id,
        req.reversal_date.as_deref(),
        req.reason.as_deref(),
    )?;
    Ok(Json(serde_json::json!({ "ok": true, "voucher": voucher })))
}

async fn fin_list_bank_accounts_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(book_id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let bank_accounts = db.fin_list_bank_accounts(&actor, &book_id)?;
    Ok(Json(serde_json::json!({ "bank_accounts": bank_accounts })))
}

async fn fin_upsert_bank_account_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(book_id): AxumPath<String>,
    Json(mut req): Json<crate::finance::NewFinBankAccount>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    req.book_id = book_id;
    let bank_account = db.fin_upsert_bank_account(&actor, req)?;
    Ok(Json(serde_json::json!({ "ok": true, "bank_account": bank_account })))
}

#[derive(Deserialize)]
struct ImportBankTxsReq {
    transactions: Vec<crate::finance::NewFinBankTransaction>,
}

async fn fin_import_bank_txs_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(bank_account_id): AxumPath<String>,
    Json(req): Json<ImportBankTxsReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let result = db.fin_import_bank_transactions(&actor, &bank_account_id, req.transactions)?;
    Ok(Json(serde_json::json!({ "ok": true, "result": result })))
}

#[derive(Deserialize)]
struct FinBankTxsQuery {
    status: Option<String>,
    bank_account_id: Option<String>,
    limit: Option<usize>,
}

async fn fin_list_bank_txs_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(book_id): AxumPath<String>,
    Query(q): Query<FinBankTxsQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let transactions = db.fin_list_bank_transactions(
        &actor,
        &book_id,
        fin_non_empty(q.status.as_deref()),
        fin_non_empty(q.bank_account_id.as_deref()),
        q.limit.unwrap_or(500),
    )?;
    Ok(Json(serde_json::json!({ "transactions": transactions })))
}

async fn fin_reconcile_bank_tx_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(tx_id): AxumPath<String>,
    Json(req): Json<crate::finance::ReconcileBankTxRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let transaction = db.fin_reconcile_bank_tx(&actor, &tx_id, req)?;
    Ok(Json(serde_json::json!({ "ok": true, "transaction": transaction })))
}

#[derive(Deserialize)]
struct FinReceiptsQuery {
    budget_period: Option<String>,
    store: Option<String>,
    category: Option<String>,
    limit: Option<usize>,
}

async fn fin_list_receipts_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(book_id): AxumPath<String>,
    Query(q): Query<FinReceiptsQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let items = db.fin_list_receipt_items(
        &actor,
        &book_id,
        fin_non_empty(q.budget_period.as_deref()),
        fin_non_empty(q.store.as_deref()),
        fin_non_empty(q.category.as_deref()),
        q.limit.unwrap_or(1000),
    )?;
    Ok(Json(serde_json::json!({ "items": items })))
}

#[derive(Deserialize)]
struct AddReceiptsReq {
    items: Vec<crate::finance::NewFinReceiptItem>,
}

async fn fin_add_receipts_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(book_id): AxumPath<String>,
    Json(req): Json<AddReceiptsReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let inserted = db.fin_add_receipt_items(&actor, &book_id, req.items)?;
    Ok(Json(serde_json::json!({ "ok": true, "inserted": inserted })))
}

async fn fin_household_budget_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(book_id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let report = db.fin_household_budget_report(&actor, &book_id)?;
    Ok(Json(serde_json::json!({ "report": report })))
}

#[derive(Deserialize)]
struct FinTimeQuery {
    org_id: Option<String>,
    status: Option<String>,
}

async fn fin_list_time_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(book_id): AxumPath<String>,
    Query(q): Query<FinTimeQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let entries = db.fin_list_time_entries(
        &actor,
        &book_id,
        fin_non_empty(q.org_id.as_deref()),
        fin_non_empty(q.status.as_deref()),
    )?;
    Ok(Json(serde_json::json!({ "entries": entries })))
}

async fn fin_log_time_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(book_id): AxumPath<String>,
    Json(mut req): Json<crate::finance::NewFinTimeEntry>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    req.book_id = book_id;
    let entry = db.fin_log_time(&actor, req)?;
    Ok(Json(serde_json::json!({ "ok": true, "entry": entry })))
}

#[derive(Deserialize)]
struct FinInvoicesQuery {
    direction: Option<String>,
    status: Option<String>,
}

async fn fin_list_invoices_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(book_id): AxumPath<String>,
    Query(q): Query<FinInvoicesQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let invoices = db.fin_list_invoices(
        &actor,
        &book_id,
        fin_non_empty(q.direction.as_deref()),
        fin_non_empty(q.status.as_deref()),
    )?;
    Ok(Json(serde_json::json!({ "invoices": invoices })))
}

async fn fin_create_invoice_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(book_id): AxumPath<String>,
    Json(mut req): Json<crate::finance::NewFinInvoice>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    req.book_id = book_id;
    let invoice = db.fin_create_invoice(&actor, req)?;
    Ok(Json(serde_json::json!({ "ok": true, "invoice": invoice })))
}

#[derive(Deserialize)]
struct UpdateInvoiceStatusReq {
    status: String,
    paid_date: Option<String>,
    net_payout_minor: Option<i64>,
}

async fn fin_update_invoice_status_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<UpdateInvoiceStatusReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let invoice = db.fin_update_invoice_status(
        &actor,
        &id,
        &req.status,
        req.paid_date.as_deref(),
        req.net_payout_minor,
    )?;
    Ok(Json(serde_json::json!({ "ok": true, "invoice": invoice })))
}

async fn fin_consulting_summary_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(book_id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let summary = db.fin_consulting_summary(&actor, &book_id)?;
    Ok(Json(serde_json::json!({ "summary": summary })))
}

#[derive(Deserialize)]
struct FinReportQuery {
    fiscal_year_id: Option<String>,
    include_drafts: Option<bool>,
}

async fn fin_report_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(book_id): AxumPath<String>,
    Query(q): Query<FinReportQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let report = db.fin_report(
        &actor,
        &book_id,
        fin_non_empty(q.fiscal_year_id.as_deref()),
        q.include_drafts.unwrap_or(false),
    )?;
    Ok(Json(serde_json::json!({ "report": report })))
}

async fn fin_export_sie4e_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(book_id): AxumPath<String>,
    Query(q): Query<FinReportQuery>,
) -> Result<Response, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let bytes = db.fin_export_sie4e_pc8(
        &actor,
        &book_id,
        fin_non_empty(q.fiscal_year_id.as_deref()),
        q.include_drafts.unwrap_or(false),
    )?;
    let filename = format!("{book_id}.se");
    let mut resp = Response::new(axum::body::Body::from(bytes));
    resp.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/plain; charset=IBM437"),
    );
    if let Ok(cd) = axum::http::HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
        resp.headers_mut()
            .insert(axum::http::header::CONTENT_DISPOSITION, cd);
    }
    Ok(resp)
}

#[derive(Deserialize)]
struct SieImportReq {
    sie_text: String,
    #[serde(default)]
    auto_post: bool,
}

async fn fin_import_sie4_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(book_id): AxumPath<String>,
    Json(req): Json<SieImportReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let result = db.fin_import_sie4(&actor, &book_id, req.sie_text.as_bytes(), req.auto_post)?;
    Ok(Json(serde_json::json!({ "ok": true, "result": result })))
}

async fn mcp_jsonrpc_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.open_db()?;
    let actor = authenticate(&state, &db, &headers, None)?;
    let resp = crate::mcp::handle_mcp_request(&db, &actor, &req);
    Ok(Json(serde_json::json!({ "response": resp })))
}

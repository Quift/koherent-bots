use crate::db::{Database, DbError};
use crate::models::{Actor, AgentState, CaseFilter, EventRecord, NewCase, Priority, Status, Visibility};
use crate::ooda::NewDocument;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use serde::Deserialize;
use std::convert::Infallible;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use tokio::sync::broadcast;
use tokio_stream::wrappers::BroadcastStream;

#[derive(Clone)]
pub struct AppState {
    pub db_path: PathBuf,
    pub events_tx: broadcast::Sender<EventRecord>,
    pub allow_local_dev_actor: Option<String>,
}

impl AppState {
    pub fn new(db_path: PathBuf, allow_local_dev_actor: Option<String>) -> Self {
        let (events_tx, _) = broadcast::channel(256);
        Self {
            db_path,
            events_tx,
            allow_local_dev_actor,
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
        .route("/api/v1/health", get(health_handler))
        .route("/api/v1/summary", get(summary_handler))
        .route("/api/v1/projects", get(list_projects_handler))
        .route("/api/v1/cases", get(list_cases_handler).post(create_case_handler))
        .route("/api/v1/cases/{id}", get(get_case_handler))
        .route("/api/v1/cases/{id}/tasks", get(list_case_tasks_handler))
        .route("/api/v1/cases/{id}/now", post(set_now_handler))
        .route("/api/v1/cases/{id}/claim", post(claim_case_handler))
        .route("/api/v1/cases/{id}/gate", post(open_gate_handler))
        .route("/api/v1/cases/{id}/resolve-gate", post(resolve_gate_handler))
        .route("/api/v1/cases/{id}/close", post(close_case_handler))
        .route("/api/v1/tasks/{id}/toggle", post(toggle_task_handler))
        .route("/api/v1/documents", get(list_docs_handler).post(register_doc_handler))
        .route("/api/v1/documents/{id}/verify", post(verify_doc_handler))
        .route("/api/v1/ooda/scan", post(ooda_scan_handler))
        .route("/api/v1/events/stream", get(sse_stream_handler))
        .with_state(state)
}

fn authenticate(
    state: &AppState,
    db: &Database,
    headers: &HeaderMap,
    query_token: Option<&str>,
) -> Result<Actor, ApiError> {
    let bearer = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::trim)
        .or(query_token);

    if let Some(raw_token) = bearer {
        if let Some(actor) = db.authenticate_token(raw_token)? {
            return Ok(actor);
        }
        return Err(ApiError::unauthorized("invalid or revoked bearer token"));
    }

    if let Some(ref dev_actor_id) = state.allow_local_dev_actor
        && let Some(actor) = db.get_actor(dev_actor_id)?
    {
        return Ok(actor);
    }

    Err(ApiError::unauthorized(
        "missing Authorization: Bearer <token> header",
    ))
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

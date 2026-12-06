//! `/api/pipelines`, `/api/validate` and `/api/runs/...`: pipelines and the runs started from them.

use crate::auth::{Principal, Role};
use crate::{err, ApiResult, AppState, ServerOptions};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use crate::support::snapshot_stream;
use axum::response::sse::{Event, Sse};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use forge_engine::{EngineError, StartRunRequest};
use futures::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::path::{Path as FsPath, PathBuf};

async fn list_pipelines(State(s): State<AppState>) -> Json<Value> {
    Json(serde_json::to_value(s.engine.library().list_pipelines()).unwrap_or_default())
}

async fn get_pipeline(State(s): State<AppState>, Path(name): Path<String>) -> ApiResult<Json<Value>> {
    let detail = s
        .engine
        .library()
        .pipeline(&name)
        .ok_or_else(|| EngineError::NotFound(format!("pipeline `{name}` not found")))?;
    Ok(Json(serde_json::to_value(detail).unwrap_or_default()))
}

#[derive(Deserialize)]
struct ValidateBody {
    yaml: String,
}

async fn validate(State(s): State<AppState>, Json(b): Json<ValidateBody>) -> Json<Value> {
    Json(serde_json::to_value(s.engine.validate_text(&b.yaml)).unwrap_or_default())
}

#[derive(Deserialize)]
struct RunsQuery {
    #[serde(default)]
    project: Option<String>,
    /// Only runs without a parent (the default); `false` lists sub-runs too.
    #[serde(default = "yes")]
    top_level: bool,
}

fn yes() -> bool {
    true
}

async fn list_runs(State(s): State<AppState>, Query(q): Query<RunsQuery>) -> Json<Value> {
    let mut runs = s.engine.list_runs();
    if let Some(p) = q.project.as_deref().filter(|p| !p.is_empty()) {
        runs.retain(|r| r.project_id.as_deref() == Some(p));
    }
    if q.top_level {
        runs.retain(|r| r.parent.is_none());
    }
    Json(serde_json::to_value(runs).unwrap_or_default())
}

fn normalize(p: &FsPath) -> PathBuf {
    let c = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    PathBuf::from(crate::support::strip_verbatim(c).to_string_lossy().to_ascii_lowercase())
}

/// Non-admins may only pick a workspace under one of the configured roots.
pub(crate) fn check_workspace(opts: &ServerOptions, principal: &Principal, workspace: Option<&str>) -> ApiResult<()> {
    let Some(ws) = workspace.map(str::trim).filter(|w| !w.is_empty()) else { return Ok(()) };
    if principal.role >= Role::Admin {
        return Ok(());
    }
    let ws = normalize(FsPath::new(ws));
    if opts.workspace_roots.iter().any(|root| ws.starts_with(normalize(root))) {
        return Ok(());
    }
    Err(err(
        StatusCode::FORBIDDEN,
        if opts.workspace_roots.is_empty() {
            "only admins can choose a workspace".to_string()
        } else {
            format!(
                "workspace must be inside: {}",
                opts.workspace_roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>().join(", ")
            )
        },
    ))
}

async fn start_run(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(mut req): Json<StartRunRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    if req.yaml.is_some() && p.role < s.opts.inline_pipelines_role {
        return Err(err(
            StatusCode::FORBIDDEN,
            format!("running pasted pipelines requires the {} role", s.opts.inline_pipelines_role),
        ));
    }
    check_workspace(&s.opts, &p, req.workspace.as_deref())?;
    req.created_by = Some(p.username.clone());
    req.origin = Some("user".into());
    // An analysis over all projects reads every project's data: only the prime role may start one, and the
    // engine records the scope itself (it refuses it in a project run).
    if req.pipeline.as_deref().map(forge_pipeline::library::base_name) == Some(forge_engine::insights::scope::SELF_IMPROVE_PIPELINE) && req.arguments.get("scope").and_then(|v| v.as_str()) == Some("all") {
        crate::support::require(&s, &p, crate::support::Need::Prime, "an analysis over all projects requires")?;
        req.insights_all = true;
    }
    let run = s.engine.start_run(req)?;
    tracing::info!("{} started run {} ({})", p.username, run.id, run.pipeline_name);
    Ok((StatusCode::CREATED, Json(serde_json::to_value(run).unwrap_or_default())))
}

/// The run, plus `children`: its direct sub-runs, oldest first.
async fn get_run(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let run = s.engine.get_run(&id)?;
    let has_review_step = s.engine.has_review_step(&run);
    let mut v = serde_json::to_value(run).unwrap_or_default();
    v["children"] = serde_json::to_value(s.engine.child_runs(&id)).unwrap_or_default();
    // The human review policy a review step of this run would get now (docs/design/human-review.md 9.1).
    v["review_policy"] = serde_json::to_value(s.engine.review_policy(&id)?).unwrap_or_default();
    v["has_review_step"] = json!(has_review_step);
    v["root_run"] = json!(s.engine.root_run(&id));
    Ok(Json(v))
}

async fn cancel_run(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    Ok(Json(serde_json::to_value(s.engine.cancel_run(&id, &p.username)?).unwrap_or_default()))
}

async fn pause_run(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    Ok(Json(serde_json::to_value(s.engine.set_paused(&id, true, &p.username)?).unwrap_or_default()))
}

async fn resume_run(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    Ok(Json(serde_json::to_value(s.engine.set_paused(&id, false, &p.username)?).unwrap_or_default()))
}

#[derive(Deserialize)]
struct ExecBody {
    execution_id: String,
    #[serde(default)]
    text: Option<String>,
}

async fn cancel_execution(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(b): Json<ExecBody>,
) -> ApiResult<Json<Value>> {
    s.engine.cancel_execution(&id, &b.execution_id, &p.username)?;
    Ok(Json(json!({"ok": true})))
}

async fn send_message(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(b): Json<ExecBody>,
) -> ApiResult<Json<Value>> {
    s.engine.send_message(&id, &b.execution_id, b.text.unwrap_or_default(), &p.username)?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
struct LogQuery {
    execution_id: String,
}

async fn get_logs(State(s): State<AppState>, Path(id): Path<String>, Query(q): Query<LogQuery>) -> ApiResult<Json<Value>> {
    let entries = s.engine.read_log(&id, &q.execution_id)?;
    Ok(Json(json!({"entries": entries})))
}

fn snapshot_event(run: &forge_engine::Run, seq: u64) -> Event {
    Event::default().event("snapshot").data(json!({"seq": seq, "run": run}).to_string())
}

async fn run_events(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let (run, seq, rx) = s.engine.subscribe(&id)?;
    let engine = s.engine.clone();
    // The client fell behind: resynchronise with a fresh snapshot.
    Ok(snapshot_stream(snapshot_event(&run, seq), rx, move || {
        let (run, seq, rx) = engine.subscribe(&id).ok()?;
        Some((snapshot_event(&run, seq), rx))
    }))
}

/// The `/api` routes of this module.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/pipelines", get(list_pipelines))
        .route("/pipelines/{name}", get(get_pipeline))
        .route("/validate", post(validate))
        .route("/runs", get(list_runs).post(start_run))
        .route("/runs/{id}", get(get_run))
        .route("/runs/{id}/events", get(run_events))
        .route("/runs/{id}/cancel", post(cancel_run))
        .route("/runs/{id}/pause", post(pause_run))
        .route("/runs/{id}/resume", post(resume_run))
        .route("/runs/{id}/executions/cancel", post(cancel_execution))
        .route("/runs/{id}/executions/message", post(send_message))
        .route("/runs/{id}/logs", get(get_logs))
}

//! Backlogs on the server side (docs/design/backlog.md). For now: `backlog_note`, the one tool
//! of the per-execution `/mcp-human` surface that only the executions of a backlog's inner
//! runs see.

use crate::mcp::ToolOut;
use crate::support::{req_str, tool};
use crate::AppState;
use forge_engine::backlog::Op;
use serde_json::{json, Value};

/// `backlog_note`: leave a note for the items that follow.
pub(crate) struct BacklogNoteTool;

impl crate::mcp::ToolSet for BacklogNoteTool {
    fn defs(&self) -> Vec<Value> {
        vec![tool(
            "backlog_note",
            "You work on an item of a backlog. Leave a short note for the items that run after yours (e.g. `the config loader moved to src/cfg`). It joins the backlog's ledger and is shown to later items. No secrets.",
            json!({"text": {"type": "string", "description": "the note, at most about 1 KB"}}),
            &["text"],
        )]
    }
}

/// The backlog and item a run belongs to: its label is `<backlog>/<item>` and its origin `backlog`.
fn item_of_run(s: &AppState, run_id: &str) -> Option<(String, String, String)> {
    let run = s.engine.get_run(run_id).ok()?;
    if run.origin != Some(forge_engine::RunOrigin::Backlog) {
        return None;
    }
    let (backlog, item) = run.label.as_deref()?.split_once('/')?;
    Some((run.project_id?, backlog.to_string(), item.to_string()))
}

/// Does this execution belong to a backlog item?
pub(crate) fn is_backlog_run(s: &AppState, run_id: &str) -> bool {
    s.engine.get_run(run_id).ok().is_some_and(|r| r.origin == Some(forge_engine::RunOrigin::Backlog))
}

pub(crate) async fn note(s: &AppState, run_id: &str, a: &Value) -> ToolOut {
    let text = req_str(a, "text")?;
    let (project, backlog, item) = item_of_run(s, run_id).ok_or_else(|| "this run doesn't belong to a backlog item".to_string())?;
    let out = s.backlogs.mutate(&project, &backlog, Op::Note { item: item.clone(), text: text.to_string() }, None, &format!("worker of #{item}")).await.map_err(|e| e.to_string())?;
    Ok(json!({"noted": item, "rev": out.rev}))
}

// ---------------------------------------------------------------------------
// REST + SSE (docs/design/backlog.md, section 8.1). Reads need viewer and writes operator
// (the path guard), the level of starting a run.
// ---------------------------------------------------------------------------

use crate::auth::Principal;
use crate::{err, ApiError, ApiResult};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, Sse};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use forge_engine::backlog::{Backlog, BacklogError, BacklogSettings, ItemInput, ItemPatch, BacklogPatch};
use futures::Stream;
use serde::Deserialize;
use std::convert::Infallible;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/projects/{id}/backlogs", get(list).post(create))
        .route("/projects/{id}/backlogs/{b}", get(get_one).patch(patch).delete(delete))
        .route("/projects/{id}/backlogs/{b}/items", post(add_items))
        .route("/projects/{id}/backlogs/{b}/items/{item}", axum::routing::patch(edit_item).delete(remove_item))
        .route("/projects/{id}/backlogs/{b}/items/{item}/{action}", post(item_action))
        .route("/projects/{id}/backlogs/{b}/reorder", post(reorder))
        .route("/projects/{id}/backlogs/{b}/events", get(events))
        .route("/projects/{id}/backlogs/{b}/log", get(log))
}

pub(crate) fn backlog_err(e: BacklogError) -> ApiError {
    match e {
        BacklogError::NotFound(m) => err(StatusCode::NOT_FOUND, m),
        BacklogError::Invalid(m) => err(StatusCode::BAD_REQUEST, m),
        BacklogError::Conflict(m) => err(StatusCode::CONFLICT, m),
        BacklogError::Internal(e) => err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

/// The project exists; for writes it must not be archived either.
fn project_ok(s: &AppState, id: &str, write: bool) -> ApiResult<()> {
    let p = s.engine.projects().get(id).ok_or_else(|| err(StatusCode::NOT_FOUND, format!("project `{id}` not found")))?;
    if write && p.archived_at.is_some() {
        return Err(err(StatusCode::CONFLICT, format!("project `{id}` is archived; restore it to change its backlogs")));
    }
    Ok(())
}

/// The backlog with what the planner derives: its state and, per item, whether it is ready.
pub(crate) fn view(b: &Backlog) -> Value {
    let mut v = serde_json::to_value(b).unwrap_or(Value::Null);
    v["derived_state"] = serde_json::to_value(b.derived_state()).unwrap_or(Value::Null);
    v["spent_usd"] = json!(b.spent());
    if let Some(items) = v["items"].as_object_mut() {
        for (id, it) in items {
            if let Some(item) = b.items.get(id) {
                it["ready"] = json!(forge_engine::backlog::sched::item_ready(b, item));
            }
        }
    }
    v
}

fn body<T: for<'de> Deserialize<'de>>(raw: Value) -> ApiResult<T> {
    serde_json::from_value(raw).map_err(|e| err(StatusCode::BAD_REQUEST, format!("invalid request: {e}")))
}

fn expected_rev(raw: &Value) -> Option<u64> {
    raw.get("expected_rev").and_then(Value::as_u64)
}

fn warnings(s: &AppState, b: &Backlog) -> Vec<String> {
    let max = s.engine.config().max_parallel_agents as u32;
    if b.settings.max_concurrency > max {
        vec![format!("max_concurrency {} is above the {max} agents Forge runs at once (--max-agents); items will queue for agent slots", b.settings.max_concurrency)]
    } else {
        vec![]
    }
}

async fn list(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    project_ok(&s, &id, false)?;
    Ok(Json(json!(s.backlogs.list(&id))))
}

async fn create(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(raw): Json<Value>) -> ApiResult<(StatusCode, Json<Value>)> {
    project_ok(&s, &id, true)?;
    #[derive(Deserialize)]
    struct New {
        id: Option<String>,
        #[serde(default)]
        title: String,
        settings: Option<Value>,
        brief: Option<String>,
    }
    let n: New = body(raw)?;
    let settings = match n.settings {
        Some(v) => Some(serde_json::from_value::<BacklogSettings>(v).map_err(|e| err(StatusCode::BAD_REQUEST, format!("invalid settings: {e}")))?),
        None => None,
    };
    let b = s.backlogs.create(&id, n.id.as_deref(), &n.title, settings, n.brief, &p.username).map_err(backlog_err)?;
    let mut v = view(&b);
    v["warnings"] = json!(warnings(&s, &b));
    Ok((StatusCode::CREATED, Json(v)))
}

fn get_backlog(s: &AppState, id: &str, b: &str) -> ApiResult<Backlog> {
    project_ok(s, id, false)?;
    s.backlogs.get(id, b).ok_or_else(|| err(StatusCode::NOT_FOUND, format!("backlog `{b}` not found in project `{id}`")))
}

async fn get_one(State(s): State<AppState>, Path((id, b)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    Ok(Json(view(&get_backlog(&s, &id, &b)?)))
}

async fn patch(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, b)): Path<(String, String)>, Json(raw): Json<Value>) -> ApiResult<Json<Value>> {
    project_ok(&s, &id, true)?;
    let mut rev = expected_rev(&raw);
    let state = raw.get("state").and_then(Value::as_str).map(String::from);
    let upd: BacklogPatch = body(raw)?;
    if upd.title.is_some() || upd.brief.is_some() || upd.settings.is_some() {
        s.backlogs.mutate(&id, &b, Op::Update(upd), rev.take(), &p.username).await.map_err(backlog_err)?;
    }
    let op = match state.as_deref() {
        None => None,
        Some("active") => Some(Op::Resume),
        Some("paused") => Some(Op::Pause),
        Some("stopped") => Some(Op::Stop),
        Some(other) => return Err(err(StatusCode::BAD_REQUEST, format!("unknown state `{other}` (active, paused, stopped)"))),
    };
    if let Some(op) = op {
        s.backlogs.mutate(&id, &b, op, rev.take(), &p.username).await.map_err(backlog_err)?;
    }
    let b = get_backlog(&s, &id, &b)?;
    let mut v = view(&b);
    v["warnings"] = json!(warnings(&s, &b));
    Ok(Json(v))
}

async fn delete(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, b)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    project_ok(&s, &id, true)?;
    s.backlogs.mutate(&id, &b, Op::Delete, None, &p.username).await.map_err(backlog_err)?;
    Ok(Json(json!({"deleted": b})))
}

async fn mutate(s: &AppState, p: &Principal, id: &str, b: &str, op: Op, rev: Option<u64>) -> ApiResult<Json<Value>> {
    project_ok(s, id, true)?;
    let out = s.backlogs.mutate(id, b, op, rev, &p.username).await.map_err(backlog_err)?;
    Ok(Json(json!(out)))
}

async fn add_items(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, b)): Path<(String, String)>, Json(raw): Json<Value>) -> ApiResult<Json<Value>> {
    project_ok(&s, &id, true)?;
    let rev = expected_rev(&raw);
    let items: Vec<ItemInput> = body(raw.get("items").cloned().unwrap_or(Value::Null))?;
    mutate(&s, &p, &id, &b, Op::Add(items), rev).await
}

async fn edit_item(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, b, item)): Path<(String, String, String)>, Json(raw): Json<Value>) -> ApiResult<Json<Value>> {
    project_ok(&s, &id, true)?;
    let rev = expected_rev(&raw);
    let patch: ItemPatch = body(raw)?;
    mutate(&s, &p, &id, &b, Op::Edit { item, patch }, rev).await
}

#[derive(Deserialize, Default)]
struct RemoveQuery {
    #[serde(default)]
    force: bool,
    expected_rev: Option<u64>,
}

async fn remove_item(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, b, item)): Path<(String, String, String)>, Query(q): Query<RemoveQuery>) -> ApiResult<Json<Value>> {
    mutate(&s, &p, &id, &b, Op::Remove { item, force: q.force }, q.expected_rev).await
}

async fn item_action(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, b, item, action)): Path<(String, String, String, String)>, bytes: axum::body::Bytes) -> ApiResult<Json<Value>> {
    // The body is optional: `{"expected_rev": n}` or nothing.
    let raw: Value = if bytes.is_empty() { json!({}) } else { serde_json::from_slice(&bytes).map_err(|e| err(StatusCode::BAD_REQUEST, format!("invalid request: {e}")))? };
    project_ok(&s, &id, true)?;
    let op = match action.as_str() {
        "cancel" => Op::Cancel(item),
        "retry" => Op::Retry(item),
        "skip" => Op::Skip(item),
        "merge" => Op::Merge(item),
        "keep" => Op::Keep(item),
        other => return Err(err(StatusCode::NOT_FOUND, format!("unknown item action `{other}` (cancel, retry, skip, merge, keep)"))),
    };
    mutate(&s, &p, &id, &b, op, expected_rev(&raw)).await
}

async fn reorder(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, b)): Path<(String, String)>, Json(raw): Json<Value>) -> ApiResult<Json<Value>> {
    project_ok(&s, &id, true)?;
    let rev = expected_rev(&raw);
    let order: Vec<String> = body(raw.get("order").cloned().unwrap_or(Value::Null))?;
    mutate(&s, &p, &id, &b, Op::Reorder(order), rev).await
}

#[derive(Deserialize, Default)]
struct LogQuery {
    limit: Option<usize>,
}

async fn log(State(s): State<AppState>, Path((id, b)): Path<(String, String)>, Query(q): Query<LogQuery>) -> ApiResult<Json<Value>> {
    get_backlog(&s, &id, &b)?;
    Ok(Json(json!(s.backlogs.log(&id, &b, q.limit.unwrap_or(100).clamp(1, 1000)))))
}

/// The snapshot, then every change (`{project, backlog, rev, items, state}`). A stopped backlog
/// has no driver: the stream is the snapshot only.
async fn events(State(s): State<AppState>, Path((id, b)): Path<(String, String)>) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let snapshot = |s: &AppState, id: &str, b: &str| {
        let rx = s.backlogs.subscribe(id, b).unwrap_or_else(|| tokio::sync::broadcast::channel(1).1);
        let backlog = s.backlogs.get(id, b)?;
        Some((Event::default().event("snapshot").data(view(&backlog).to_string()), rx))
    };
    project_ok(&s, &id, false)?;
    let (first, rx) = snapshot(&s, &id, &b).ok_or_else(|| err(StatusCode::NOT_FOUND, format!("backlog `{b}` not found in project `{id}`")))?;
    Ok(crate::support::snapshot_stream(first, rx, move || snapshot(&s, &id, &b)))
}

fn counts_line(r: &forge_engine::backlog::BacklogSummary) -> String {
    let n = |keys: &[&str]| keys.iter().map(|k| r.counts.get(*k).copied().unwrap_or(0)).sum::<usize>();
    format!("{} running, {} queued", n(&["running", "merging"]), n(&["queued", "blocked"]))
}

/// The active backlogs of all projects, one line each (for the deploy guard to name).
pub(crate) fn active_backlogs(s: &AppState) -> Vec<String> {
    s.engine
        .projects()
        .list()
        .iter()
        .flat_map(|p| s.backlogs.list(&p.id).into_iter().filter(|r| r.state == forge_engine::backlog::DerivedState::Active).map(|r| format!("backlog `{}` of project `{}` ({})", r.id, p.id, counts_line(&r))).collect::<Vec<_>>())
        .collect()
}

/// Archiving is refused while a backlog of the project has unfinished work (and isn't stopped): its items
/// could neither run nor be managed in an archived project.
pub(crate) fn refuse_archive(s: &AppState, project: &str) -> Result<(), String> {
    use forge_engine::backlog::DerivedState;
    let open: Vec<String> = s.backlogs.list(project).into_iter().filter(|r| match r.state {
            DerivedState::Active => true,
            // A paused backlog whose items are all finished has nothing left to run.
            DerivedState::Paused => s.backlogs.get(project, &r.id).is_some_and(|b| !b.is_drained()),
            _ => false,
        })
        .map(|r| format!("`{}` ({})", r.id, counts_line(&r))).collect();
    if open.is_empty() {
        Ok(())
    } else {
        Err(format!("the project has unfinished backlogs: {}. Stop them (or let them finish) first.", open.join(", ")))
    }
}

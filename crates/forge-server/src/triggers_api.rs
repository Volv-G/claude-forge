//! Triggers: `/api/projects/{id}/triggers...` (see docs/triggers.md) and the
//! public webhook endpoint `POST /hooks/{project}/{trigger}`.

use crate::auth::Principal;
use crate::support::{require, Need};
use crate::{err, ApiError, ApiResult, AppState};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use axum::{Extension, Json};
use forge_engine::triggers::{FireInput, TriggerError, WebhookRequest, WebhookResult};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

pub(crate) fn trigger_err(e: TriggerError) -> ApiError {
    match e {
        TriggerError::NotFound(m) => err(StatusCode::NOT_FOUND, m),
        TriggerError::Invalid(m) => err(StatusCode::BAD_REQUEST, m),
        TriggerError::Conflict(m) => err(StatusCode::CONFLICT, m),
    }
}

fn project_exists(s: &AppState, id: &str) -> ApiResult<()> {
    if s.engine.projects().get(id).is_none() {
        return Err(err(StatusCode::NOT_FOUND, format!("project `{id}` not found")));
    }
    Ok(())
}

pub(crate) async fn list(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    project_exists(&s, &id)?;
    let triggers: Vec<Value> = s.triggers.list(&id).iter().map(|t| s.triggers.view(&id, t, false)).collect();
    Ok(Json(json!({"triggers": triggers})))
}

pub(crate) async fn get(State(s): State<AppState>, Path((id, tid)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    project_exists(&s, &id)?;
    let t = s.triggers.get(&id, &tid).map_err(trigger_err)?;
    Ok(Json(json!({"trigger": s.triggers.view(&id, &t, false)})))
}

/// Create: the response carries the webhook secret in full, this once.
pub(crate) async fn create(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(body): Json<Value>) -> ApiResult<(StatusCode, Json<Value>)> {
    require(&s, &p, Need::Prime, "changing and firing triggers requires")?;
    let t = s.triggers.create(&id, body, &p.username).map_err(trigger_err)?;
    Ok((StatusCode::CREATED, Json(json!({"trigger": s.triggers.view(&id, &t, true)}))))
}

pub(crate) async fn update(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, tid)): Path<(String, String)>, Json(body): Json<Value>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "changing and firing triggers requires")?;
    let t = s.triggers.update(&id, &tid, body).map_err(trigger_err)?;
    Ok(Json(json!({"trigger": s.triggers.view(&id, &t, false)})))
}

pub(crate) async fn delete(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, tid)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "changing and firing triggers requires")?;
    s.triggers.delete(&id, &tid).map_err(trigger_err)?;
    Ok(Json(json!({"deleted": tid})))
}

#[derive(Deserialize, Default)]
pub(crate) struct FireBody {
    /// Optional test payload (`event.data` and `body` in templates).
    #[serde(default)]
    payload: Value,
}

pub(crate) async fn fire(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, tid)): Path<(String, String)>, body: Option<Json<FireBody>>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "changing and firing triggers requires")?;
    let payload = body.map(|b| b.0.payload).unwrap_or(Value::Null);
    // A firing can wait on a worktree lock for minutes: not on an async worker.
    let triggers = s.triggers.clone();
    let input = FireInput::manual(&id, &tid, &p.username, payload);
    let outcome = tokio::task::spawn_blocking(move || triggers.fire(&id, &tid, input))
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, format!("firing failed: {e}")))?
        .map_err(trigger_err)?;
    Ok(Json(json!({"outcome": outcome})))
}

pub(crate) async fn regenerate_secret(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, tid)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "changing and firing triggers requires")?;
    let t = s.triggers.regenerate_secret(&id, &tid).map_err(trigger_err)?;
    Ok(Json(json!({"trigger": s.triggers.view(&id, &t, true)})))
}

#[derive(Deserialize)]
pub(crate) struct HistoryQuery {
    limit: Option<usize>,
}

pub(crate) async fn history(State(s): State<AppState>, Path((id, tid)): Path<(String, String)>, Query(q): Query<HistoryQuery>) -> ApiResult<Json<Value>> {
    project_exists(&s, &id)?;
    let h = s.triggers.history(&id, &tid, q.limit.unwrap_or(50).clamp(1, 500)).map_err(trigger_err)?;
    Ok(Json(json!({"history": h})))
}

/// `POST /hooks/{project}/{trigger}`: public (outside the session auth); the
/// trigger's secret or GitHub signature is the credential. Never echoes secrets.
pub(crate) async fn webhook(
    State(s): State<AppState>,
    Path((project, tid)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let hdrs: HashMap<String, String> = headers.iter().filter_map(|(k, v)| v.to_str().ok().map(|v| (k.as_str().to_ascii_lowercase(), v.to_string()))).collect();
    let req = WebhookRequest { method: "POST".into(), headers: hdrs, query, body: body.to_vec() };
    // Hashing, file IO and starting runs: keep them off the async workers.
    let triggers = s.triggers.clone();
    let (p2, t2) = (project.clone(), tid.clone());
    let result = tokio::task::spawn_blocking(move || triggers.webhook(&p2, &t2, req)).await;
    let (status, body) = match result {
        Ok(WebhookResult::Accepted(o)) => (StatusCode::ACCEPTED, json!({"outcome": o.status, "run_id": o.run_id, "reason": o.reason})),
        Ok(WebhookResult::NotFound) => (StatusCode::NOT_FOUND, json!({"error": "no such webhook"})),
        Ok(WebhookResult::Unauthorized) => (StatusCode::UNAUTHORIZED, json!({"error": "invalid or missing secret"})),
        Ok(WebhookResult::Disabled) => (StatusCode::CONFLICT, json!({"error": "this trigger is paused"})),
        Ok(WebhookResult::RateLimited) => (StatusCode::TOO_MANY_REQUESTS, json!({"error": "too many requests"})),
        Ok(WebhookResult::BadRequest(m)) => (StatusCode::BAD_REQUEST, json!({"error": m})),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, json!({"error": "internal error"})),
    };
    (status, Json(body)).into_response()
}


// ---------------------------------------------------------------------------
// MCP tools for Prime
// ---------------------------------------------------------------------------

fn mcp_id(a: &Value) -> Result<&str, String> {
    a.get("id").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).ok_or_else(|| "missing `id` (the trigger id; see list_triggers)".to_string())
}

/// The `fire_trigger` tool (async: the firing runs on a blocking thread, see [fire]).
pub(crate) async fn mcp_fire(s: &AppState, project: &str, a: &Value) -> Result<Value, String> {
    let id = mcp_id(a)?.to_string();
    let payload = a.get("payload").cloned().unwrap_or(Value::Null);
    let (triggers, project) = (s.triggers.clone(), project.to_string());
    let input = FireInput::manual(&project, &id, "Prime", payload);
    let outcome = tokio::task::spawn_blocking(move || triggers.fire(&project, &id, input)).await.map_err(|e| format!("firing failed: {e}"))?.map_err(|e| e.to_string())?;
    Ok(json!({"outcome": outcome}))
}

pub(crate) fn mcp_call(s: &AppState, project: &str, name: &str, a: &Value) -> Option<Result<Value, String>> {
    let e = |e: TriggerError| e.to_string();
    Some(match name {
        "list_triggers" => {
            let list: Vec<Value> = s.triggers.list(project).iter().map(|t| s.triggers.view(project, t, false)).collect();
            Ok(json!({"triggers": list}))
        }
        "create_trigger" => s.triggers.create(project, a.clone(), "Prime").map_err(e).map(|t| {
            let mut v = json!({"trigger": s.triggers.view(project, &t, true)});
            if matches!(t.source, forge_engine::triggers::Source::Webhook { .. }) {
                v["note"] = json!(format!("Webhook URL: <forge base URL>/hooks/{project}/{} (POST). Send the secret in `X-Forge-Secret`, `Authorization: Bearer` or `?secret=`. The secret is shown in full only now; the user can regenerate it in the Triggers section.", t.id));
            }
            v
        }),
        "update_trigger" => mcp_id(a).and_then(|id| {
            let mut patch = a.clone();
            patch.as_object_mut().map(|m| m.remove("id"));
            s.triggers.update(project, id, patch).map_err(e).map(|t| json!({"trigger": s.triggers.view(project, &t, false)}))
        }),
        "delete_trigger" => mcp_id(a).and_then(|id| s.triggers.delete(project, id).map_err(e).map(|_| json!({"deleted": id}))),
        "trigger_history" => mcp_id(a).and_then(|id| {
            let limit = a.get("limit").and_then(Value::as_u64).unwrap_or(20).clamp(1, 100) as usize;
            s.triggers.history(project, id, limit).map_err(e).map(|h| json!({"history": h}))
        }),
        _ => return None,
    })
}

/// The trigger tools of Prime.
pub(crate) struct TriggerTools;

impl crate::mcp::ToolSet for TriggerTools {
    fn defs(&self) -> Vec<Value> {
        mcp_tool_defs()
    }
}

pub(crate) fn mcp_tool_defs() -> Vec<Value> {
    let tool = |name: &str, description: &str, properties: Value, required: &[&str]| {
        json!({"name": name, "description": description, "inputSchema": {"type": "object", "properties": properties, "required": required}})
    };
    let create_props = json!({
        "name": {"type": "string", "description": "human name (the id is a slug of it unless `id` is given)"},
        "enabled": {"type": "boolean", "description": "default true"},
        "source": {"type": "object", "description": "{kind: schedule, cron: '0 3 * * *' | every: '15m' (min 30s), timezone?: IANA} | {kind: webhook, github_secret?} (the secret is generated) | {kind: event, type: 'run.failed' or prefix 'page.', source_kind?, source_id?, where?: [{path, equals}]} | {kind: manual}"},
        "target": {"type": "object", "description": "{kind: run, pipeline, arguments?: {name: value or template}, worktree?, label?} | {kind: prime, message} | {kind: worker, name, worktree?, message}. Templates: {{ event.type }}, {{ event.data.<path> }}, {{ event.actor.name }}; webhooks also {{ body.<path> }}, {{ headers.<name> }}, {{ query.<name> }}"},
        "overlap": {"type": "string", "enum": ["skip", "queue", "parallel"], "description": "when the previous run is still active: skip (default), queue (hold one), parallel"},
        "caps": {"type": "object", "description": "optional {max_firings_per_day?, max_cost_usd_per_day?}; none by default; reaching one pauses the trigger"},
    });
    vec![
        tool("list_triggers", "List this project's triggers with source, target, enabled, next fire time (schedules) and last result. Secrets are masked.", json!({}), &[]),
        tool(
            "create_trigger",
            "Create a trigger: automation that starts a run or messages Prime/a worker on a schedule, on a webhook call or on a Forge event (see docs/triggers.md). Only propose triggers the user wants; confirm schedules and what they will cost. Webhook secrets are shown in full only in this reply.",
            create_props.clone(),
            &["name", "source", "target"],
        ),
        tool(
            "update_trigger",
            "Change a trigger (any of name, enabled, source, target, overlap, caps; `source` and `target` are replaced as a whole). Use enabled=false to pause.",
            {
                let mut p = create_props.as_object().cloned().unwrap_or_default();
                p.insert("id".into(), json!({"type": "string", "description": "trigger id"}));
                Value::Object(p)
            },
            &["id"],
        ),
        tool("delete_trigger", "Delete a trigger and its history.", json!({"id": {"type": "string"}}), &["id"]),
        tool(
            "fire_trigger",
            "Fire a trigger now (works on paused ones). `payload` is available as `event.data` / `body` in templates.",
            json!({"id": {"type": "string"}, "payload": {"description": "optional test payload (any JSON)"}}),
            &["id"],
        ),
        tool("trigger_history", "A trigger's recent firings, newest first: when, source details and outcome (started run id, delivered, skipped, failed).", json!({"id": {"type": "string"}, "limit": {"type": "integer", "description": "default 20, max 100"}}), &["id"]),
    ]
}

/// The `/api` routes of this module.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/projects/{id}/triggers", axum::routing::get(list).post(create))
        .route("/projects/{id}/triggers/{tid}", axum::routing::get(get).patch(update).delete(delete))
        .route("/projects/{id}/triggers/{tid}/fire", post(fire))
        .route("/projects/{id}/triggers/{tid}/secret", post(regenerate_secret))
        .route("/projects/{id}/triggers/{tid}/history", axum::routing::get(history))
}

/// The public webhook endpoint (the trigger's secret is the credential), 1 MB body limit.
pub(crate) fn hook_routes() -> Router<AppState> {
    Router::new().route(
        "/hooks/{project}/{trigger}",
        post(webhook).layer(axum::extract::DefaultBodyLimit::max(forge_engine::triggers::MAX_WEBHOOK_BODY)),
    )
}

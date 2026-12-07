//! Throwaway app instances of a project (docs/screenshots.md, part B): REST routes and the `app_*`
//! MCP tools of Prime and pipeline agents. Every tool call returns within 90 s; `app_start` answers
//! `status: "starting"` when the app isn't ready by then, and `app_wait` waits again.

use crate::auth::Principal;
use crate::mcp::ToolOut;
use crate::support::tool;
use crate::{err, ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use forge_engine::app_instances::{InstanceInfo, Owner};
use forge_engine::app_setting::AppCwd;
use forge_engine::screenshot::policy::Origin;
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

/// The longest an `app_*` tool call waits.
pub(crate) const MAX_WAIT_SECS: u64 = 90;

/// The origin of a ready app instance of `project`, for a screenshot.
pub(crate) fn instance_origin(s: &AppState, project: &str, instance: &str) -> Result<Origin, String> {
    let info =
        s.engine.apps().get(instance).filter(|i| i.project == project).ok_or_else(|| format!("no app instance `{instance}` in this project (see app_list)"))?;
    match info.status {
        forge_engine::app_instances::InstanceStatus::Ready => Ok(Origin::loopback(info.port)),
        other => Err(format!(
            "app instance `{instance}` is not ready ({}); call app_wait",
            serde_json::to_value(&other).ok().and_then(|v| v["status"].as_str().map(String::from)).unwrap_or_default()
        )),
    }
}

/// An instance as callers see it.
pub(crate) fn view(info: &InstanceInfo) -> Value {
    let mut v = serde_json::to_value(info).unwrap_or_default();
    v["log_url"] = json!(format!("api/projects/{}/app/instances/{}/log", info.project, info.id));
    v
}

// ---------------------------------------------------------------------------
// MCP
// ---------------------------------------------------------------------------

/// Who calls an `app_*` tool.
#[derive(Clone, Copy)]
pub(crate) enum Who<'a> {
    Prime(&'a str),
    Exec { run_id: &'a str, exec_id: &'a str },
}

pub(crate) struct AppTools;

impl crate::mcp::ToolSet for AppTools {
    fn defs(&self) -> Vec<Value> {
        let st = |d: &str| json!({"type": "string", "description": d});
        let int = |d: &str| json!({"type": "integer", "description": d});
        vec![
            tool(
                "app_start",
                "Start a throwaway instance of this project's app (its `app` setting) on a free loopback port, for previews, UI checks and screenshots. It builds nothing: build first. Returns {id, url, status, …} within 90 s; if status is `starting` or `seeding`, call app_wait (or check app_logs). The instance stops when your turn ends, on app_stop or after its lifetime.",
                json!({"cwd": st("\"workspace\" or \"worktree\" (your checkout; default from the setting)"), "seed": {"type": "boolean", "description": "run the setting's seed command after ready (default true)"}, "wait_secs": int("how long to wait for ready (0..90, default 90)")}),
                &[],
            ),
            tool("app_wait", "Wait until an app instance is ready or failed (up to timeout_secs, 1..90, default 60); returns its state.", json!({"id": st("instance id"), "timeout_secs": int("1..90, default 60")}), &["id"]),
            tool("app_stop", "Stop an app instance you started.", json!({"id": st("instance id")}), &["id"]),
            tool("app_list", "This project's app instances (id, owner, url, status, expires_at).", json!({}), &[]),
            tool("app_logs", "The last lines of an app instance's log.", json!({"id": st("instance id"), "tail": int("lines, 1..500, default 100")}), &["id"]),
        ]
    }
}

fn int_arg(a: &Value, key: &str, default: u64, lo: u64, hi: u64) -> Result<u64, String> {
    match a.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v.as_u64().filter(|n| (lo..=hi).contains(n)).ok_or_else(|| format!("`{key}` must be a whole number in {lo}..={hi}")),
    }
}

/// An `app_*` tool; `None` for other tools.
pub(crate) async fn mcp_call(s: &AppState, who: Who<'_>, name: &str, a: &Value) -> Option<ToolOut> {
    if !name.starts_with("app_") || !crate::mcp::ToolSet::handles(&AppTools, name) {
        return None;
    }
    Some(call(s, who, name, a).await)
}

async fn call(s: &AppState, who: Who<'_>, name: &str, a: &Value) -> ToolOut {
    let project = match who {
        Who::Prime(p) => p.to_string(),
        Who::Exec { run_id, .. } => s.engine.get_run(run_id).ok().and_then(|r| r.project_id).ok_or("app instances need a run that belongs to a project")?,
    };
    let apps = s.engine.apps().clone();
    let id_arg = || a.get("id").and_then(Value::as_str).ok_or_else(|| "`id` is required".to_string());
    let mine = |id: &str| -> Result<InstanceInfo, String> {
        let info = apps.get(id).filter(|i| i.project == project).ok_or_else(|| format!("no app instance `{id}` in this project"))?;
        Ok(info)
    };
    match name {
        "app_start" => {
            let cwd = match a.get("cwd").and_then(Value::as_str) {
                Some(c) => Some(AppCwd::parse(c)?),
                None => None,
            };
            // Prime has only the workspace.
            let cwd = if matches!(who, Who::Prime(_)) { Some(AppCwd::Workspace) } else { cwd };
            let seed = a.get("seed").and_then(Value::as_bool).unwrap_or(true);
            let wait = int_arg(a, "wait_secs", MAX_WAIT_SECS, 0, MAX_WAIT_SECS)?;
            let owner = match who {
                Who::Prime(p) => Owner::Chat { chat_id: p.to_string(), turn: s.chat.turn_key(p).unwrap_or(0) },
                Who::Exec { run_id, exec_id } => Owner::Exec { run_id: run_id.to_string(), exec_id: exec_id.to_string() },
            };
            let info = s.engine.app_start(&project, owner, cwd, seed).map_err(|e| e.to_string())?;
            let info = if wait > 0 { apps.wait(&info.id, Duration::from_secs(wait)).await.unwrap_or(info) } else { info };
            Ok(view(&info))
        }
        "app_wait" => {
            let id = id_arg()?;
            mine(id)?;
            let t = int_arg(a, "timeout_secs", 60, 1, MAX_WAIT_SECS)?;
            let info = apps.wait(id, Duration::from_secs(t)).await.ok_or("the instance is gone")?;
            Ok(view(&info))
        }
        "app_stop" => {
            let id = id_arg()?;
            let info = mine(id)?;
            if let Who::Exec { run_id, exec_id } = who {
                if !matches!(&info.owner, Owner::Exec { run_id: r, exec_id: e } if r == run_id && e == exec_id) {
                    return Err(format!("app instance `{id}` was started by someone else; you may stop only your own"));
                }
            }
            let info = apps.stop(id, "stopped on request").await.ok_or("the instance is gone")?;
            Ok(json!({"id": info.id, "status": view(&info)["status"]}))
        }
        "app_list" => Ok(json!({"instances": apps.list(&project).iter().map(view).collect::<Vec<_>>()})),
        "app_logs" => {
            let id = id_arg()?;
            mine(id)?;
            let tail = int_arg(a, "tail", 100, 1, 500)? as usize;
            Ok(json!({"id": id, "lines": apps.log_tail(id, tail).unwrap_or_default()}))
        }
        other => Err(format!("unknown tool `{other}`")),
    }
}

// ---------------------------------------------------------------------------
// REST
// ---------------------------------------------------------------------------

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/projects/{id}/app/instances", get(list).post(start))
        .route("/projects/{id}/app/instances/{iid}", get(one))
        .route("/projects/{id}/app/instances/{iid}/log", get(log))
        .route("/projects/{id}/app/instances/{iid}/stop", post(stop))
}

fn project_exists(s: &AppState, id: &str) -> ApiResult<()> {
    if s.engine.projects().exists(id) {
        Ok(())
    } else {
        Err(crate::error::not_found(id))
    }
}

fn instance(s: &AppState, project: &str, iid: &str) -> ApiResult<InstanceInfo> {
    project_exists(s, project)?;
    s.engine.apps().get(iid).filter(|i| i.project == project).ok_or_else(|| err(StatusCode::NOT_FOUND, format!("app instance `{iid}` not found")))
}

async fn list(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    project_exists(&s, &id)?;
    let ports = s.engine.apps().ports();
    Ok(Json(json!({"instances": s.engine.apps().list(&id).iter().map(view).collect::<Vec<_>>(), "ports": format!("{}-{}", ports.lo, ports.hi)})))
}

#[derive(Deserialize, Default)]
struct StartBody {
    cwd: Option<String>,
    seed: Option<bool>,
}

async fn start(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    body: Option<Json<StartBody>>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    project_exists(&s, &id)?;
    let b = body.map(|Json(b)| b).unwrap_or_default();
    let cwd = b.cwd.as_deref().map(AppCwd::parse).transpose().map_err(|e| err(StatusCode::UNPROCESSABLE_ENTITY, e))?;
    let info = s.engine.app_start(&id, Owner::Rest { username: p.username.clone() }, cwd, b.seed.unwrap_or(true))?;
    Ok((StatusCode::ACCEPTED, Json(view(&info))))
}

async fn one(State(s): State<AppState>, Path((id, iid)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    Ok(Json(view(&instance(&s, &id, &iid)?)))
}

#[derive(Deserialize)]
struct LogQuery {
    tail: Option<usize>,
}

async fn log(State(s): State<AppState>, Path((id, iid)): Path<(String, String)>, Query(q): Query<LogQuery>) -> ApiResult<Json<Value>> {
    instance(&s, &id, &iid)?;
    let tail = q.tail.unwrap_or(200).clamp(1, 5000);
    Ok(Json(json!({"id": iid, "lines": s.engine.apps().log_tail(&iid, tail).unwrap_or_default()})))
}

async fn stop(State(s): State<AppState>, Path((id, iid)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    instance(&s, &id, &iid)?;
    let info = s.engine.apps().stop(&iid, "stopped on request").await.ok_or_else(|| err(StatusCode::NOT_FOUND, "app instance not found"))?;
    Ok(Json(view(&info)))
}

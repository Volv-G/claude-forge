//! Session discovery: existing Claude Code sessions the server can read, over REST and as a
//! tool of the overseer's and Prime's MCP endpoints.

use crate::auth::Principal;
use crate::mcp::ToolOut;
use crate::support::{opt_str, require, tool, Need};
use crate::{err, ApiResult, AppState};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get};
use axum::Router;
use axum::{Extension, Json};
use serde_json::{json, Value};

pub(crate) fn list_sessions_def() -> Value {
    let st = |d: &str| json!({"type": "string", "description": d});
    tool(
        "list_sessions",
        "Find existing Claude Code sessions the server can read (its own account's ~/.claude/projects and the configured --sessions-dir folders), newest first. Each hit has session_id, workspace (the real cwd), title, first_user_message, last_modified, size_bytes, message_count and store. Pass a session_id to create_project(resume_session) or attach_session to restore it.",
        json!({
            "query": st("case-insensitive text to find in the workspace, title, first message or folder name"),
            "workspace": st("only sessions whose workspace starts with this path (case-insensitive; forward or back slashes both fine)"),
            "limit": {"type": "integer", "description": "max results (default 20, max 200)"},
        }),
        &[],
    )
}

pub(crate) async fn run_list_sessions(s: &AppState, query: Option<String>, workspace: Option<String>, limit: Option<u64>) -> Result<forge_engine::sessions::SessionList, String> {
    let dirs = s.opts.session_dirs.clone();
    let limit = limit.unwrap_or(20).clamp(1, 200) as usize;
    tokio::task::spawn_blocking(move || forge_engine::sessions::list_sessions(&dirs, query.as_deref(), workspace.as_deref(), limit))
        .await
        .map_err(|e| e.to_string())
}

pub(crate) async fn list_sessions_call(s: &AppState, a: &Value) -> ToolOut {
    let out = run_list_sessions(s, opt_str(a, "query").map(String::from), opt_str(a, "workspace").map(String::from), a.get("limit").and_then(Value::as_u64)).await?;
    serde_json::to_value(out).map_err(|e| e.to_string())
}

#[derive(serde::Deserialize)]
pub(crate) struct SessionsQuery {
    q: Option<String>,
    workspace: Option<String>,
    limit: Option<u64>,
}

pub(crate) async fn list_sessions_api(State(s): State<AppState>, Extension(p): Extension<Principal>, axum::extract::Query(q): axum::extract::Query<SessionsQuery>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "the overseer requires")?;
    let out = run_list_sessions(&s, q.q, q.workspace, q.limit).await.map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(serde_json::to_value(out).unwrap_or(Value::Null)))
}

/// The `/api` routes of this module.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/sessions", get(list_sessions_api))
}

/// `list_sessions`.
pub(crate) struct SessionTools;

impl crate::mcp::ToolSet for SessionTools {
    fn defs(&self) -> Vec<Value> {
        vec![list_sessions_def()]
    }
}

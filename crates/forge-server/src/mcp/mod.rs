//! Forge's MCP server for Prime agents: `POST /mcp/{project}` (Streamable HTTP
//! transport, JSON responses, no server-initiated stream).
//!
//! Only reachable directly on the loopback interface (requests that came
//! through a reverse proxy are refused) and only with the project's bearer
//! token, which Forge writes into Prime's MCP config. Every tool is scoped to
//! the project in the URL.

pub(crate) mod aliases;
mod defs;
mod human;
mod prime;
mod questions;
mod report;
pub(crate) mod rpc;
pub(crate) mod toolset;

pub(crate) use rpc::ToolOut;
pub(crate) use toolset::{Surface, ToolSet};
pub(crate) use defs::tool_list;
#[cfg(test)]
pub(crate) use defs::tool_names;
use human::*;
#[cfg(test)]
pub(crate) use prime::Ctx;
use prime::*;
pub(crate) use questions::{ask_human, cancel_question, end_turn_prime, Asking, QuestionTools};
use questions::*;
use report::*;
use rpc::BatchMode;
use crate::support::{bearer_token, opt_str, req_str, strict_string_list, tool};
use crate::{pages_api, AppState};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
#[cfg(test)]
use axum::http::header;
use axum::response::{IntoResponse, Response};
use forge_engine::projects::{valid_name, WorkerDefaults};
use forge_engine::{ExecKind, LogBody, Run, RunStatus, RunSummary, StartRunRequest};
use forge_pipeline::validate::is_blocking;
use serde_json::{json, Map, Value};
use std::time::{Duration, Instant};

/// The per-project and per-execution MCP endpoints.
pub(crate) fn routes() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/mcp/{project}", axum::routing::post(mcp_post).get(mcp_get))
        // Per-execution endpoint of pipeline agent nodes: `ask_human` and the page tools.
        .route("/mcp-human", axum::routing::post(mcp_human_post).get(mcp_get))
}

pub(crate) async fn mcp_get() -> Response {
    // No server-initiated SSE stream.
    StatusCode::METHOD_NOT_ALLOWED.into_response()
}

#[cfg(test)]
mod knowledge_tests;
#[cfg(test)]
mod tests_human;

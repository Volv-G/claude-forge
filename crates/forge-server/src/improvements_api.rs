//! REST for the improvement reports (docs/design/self-improvement.md 5.4): read them, and decide their
//! proposals (approve, reject, revert). Writes need the prime role, because proposals change roles and
//! pipelines; reports over all projects (`/api/overseer/improvements`) are prime-role only, like the overseer.

use crate::auth::Principal;
use crate::support::{require, Need};
use crate::{err, ApiResult, AppState};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use forge_engine::insights::reports::SCOPE_ALL;
use serde_json::{json, Value};

fn project_scope(s: &AppState, id: &str) -> ApiResult<String> {
    if s.engine.projects().get(id).is_none() {
        return Err(err(StatusCode::NOT_FOUND, format!("project `{id}` not found")));
    }
    Ok(id.to_string())
}

fn overseer_scope(s: &AppState, p: &Principal) -> ApiResult<String> {
    require(s, p, Need::Prime, "reports over all projects require")?;
    Ok(SCOPE_ALL.to_string())
}

async fn list_in(s: AppState, scope: String) -> ApiResult<Json<Value>> {
    let e = s.engine.clone();
    let reports = s.blocking(move || e.improvements().list(&scope)).await?;
    Ok(Json(json!({"reports": reports})))
}

async fn get_in(s: AppState, scope: String, report: String) -> ApiResult<Json<Value>> {
    let e = s.engine.clone();
    let r = s.blocking(move || e.improvements().get(&scope, &report)).await?;
    match r {
        Some(r) => Ok(Json(serde_json::to_value(r).unwrap_or_default())),
        None => Err(err(StatusCode::NOT_FOUND, "report not found")),
    }
}

/// Approve, reject or revert one proposal. Claim-once: a proposal somebody else decided first is a 409.
/// (The callers have checked the prime role: the project route before it looks the project up, the overseer's in its scope.)
async fn decide_in(s: AppState, p: Principal, scope: String, report: String, proposal: String, action: String) -> ApiResult<Json<Value>> {
    let by = p.username.clone();
    let e = s.engine.clone();
    let out = s
        .blocking(move || {
            e.improvements().get(&scope, &report).ok_or_else(|| (StatusCode::NOT_FOUND, "report not found".to_string()))?;
            match action.as_str() {
                "approve" => e.approve_proposal(&scope, &report, &proposal, &by),
                "reject" => e.reject_proposal(&scope, &report, &proposal, &by),
                "revert" => e.revert_proposal(&scope, &report, &proposal, &by),
                other => return Err((StatusCode::BAD_REQUEST, format!("unknown action `{other}` (approve, reject or revert)"))),
            }
            .map_err(|m| (if m.contains("not found") { StatusCode::NOT_FOUND } else { StatusCode::CONFLICT }, m))
        })
        .await?;
    match out {
        Ok(p) => Ok(Json(serde_json::to_value(p).unwrap_or_default())),
        Err((code, msg)) => Err(err(code, msg)),
    }
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/projects/{id}/improvements", get(list))
        .route("/projects/{id}/improvements/{report}", get(get_one))
        .route("/projects/{id}/improvements/{report}/proposals/{proposal}/{action}", post(decide))
        .route("/overseer/improvements", get(o_list))
        .route("/overseer/improvements/{report}", get(o_get))
        .route("/overseer/improvements/{report}/proposals/{proposal}/{action}", post(o_decide))
}

async fn list(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let scope = project_scope(&s, &id)?;
    list_in(s, scope).await
}

async fn get_one(State(s): State<AppState>, Path((id, report)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    let scope = project_scope(&s, &id)?;
    get_in(s, scope, report).await
}

async fn decide(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, report, proposal, action)): Path<(String, String, String, String)>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "deciding improvements requires")?;
    let scope = project_scope(&s, &id)?;
    decide_in(s, p, scope, report, proposal, action).await
}

async fn o_list(State(s): State<AppState>, Extension(p): Extension<Principal>) -> ApiResult<Json<Value>> {
    let scope = overseer_scope(&s, &p)?;
    list_in(s, scope).await
}

async fn o_get(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(report): Path<String>) -> ApiResult<Json<Value>> {
    let scope = overseer_scope(&s, &p)?;
    get_in(s, scope, report).await
}

async fn o_decide(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((report, proposal, action)): Path<(String, String, String)>) -> ApiResult<Json<Value>> {
    let scope = overseer_scope(&s, &p)?;
    decide_in(s, p, scope, report, proposal, action).await
}

//! The Forge-wide usage hold (docs/design/usage-limits.md section 8.1):
//! `GET /api/usage-hold` (viewer), `POST /api/usage-hold/resume` and `PUT /api/usage-hold`
//! (prime role, like pausing a project: a Forge-wide pause is at least as strong).

use crate::auth::Principal;
use crate::support::{require, Need};
use crate::{err, ApiResult, AppState};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/usage-hold", get(get_hold).put(put_hold)).route("/usage-hold/resume", post(resume))
}

/// The hold as the UI, REST and MCP see it: `HoldView` plus a one-line `summary`.
pub(crate) fn view_json(s: &AppState) -> Value {
    let view = s.engine.usage_hold().view();
    let mut v = serde_json::to_value(&view).unwrap_or(Value::Null);
    if let Some(m) = v.as_object_mut() {
        m.insert("summary".into(), json!(view.summary(Utc::now())));
    }
    v
}

async fn get_hold(State(s): State<AppState>) -> Json<Value> {
    Json(view_json(&s))
}

/// "Resume now": the hold lapses and the next agent session checks whether the limit has reset.
async fn resume(State(s): State<AppState>, Extension(p): Extension<Principal>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "resuming agent work requires")?;
    s.engine.usage_hold().resume_now(&p.username);
    Ok(Json(view_json(&s)))
}

#[derive(Deserialize)]
struct HoldBody {
    until: DateTime<Utc>,
    #[serde(default)]
    note: Option<String>,
}

/// "Pause agents until": a manual hold. The role is checked before the body is read, so viewers
/// and operators get 403 whatever they send.
async fn put_hold(State(s): State<AppState>, Extension(p): Extension<Principal>, Json(body): Json<Value>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "pausing agent work requires")?;
    let b: HoldBody = serde_json::from_value(body).map_err(|e| err(StatusCode::UNPROCESSABLE_ENTITY, format!("invalid body: {e} (expected {{until: RFC 3339 time, note?}})")))?;
    s.engine.usage_hold().hold_until(b.until, b.note, &p.username).map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(view_json(&s)))
}

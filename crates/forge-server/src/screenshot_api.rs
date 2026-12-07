//! Screenshots (docs/screenshots.md): one function, [`take`], behind the REST routes and the
//! `screenshot` MCP tool of Prime, the overseer and pipeline agents.
//!
//! A capture renders either a route of this Forge, as the caller's own identity and role (a
//! short-lived, read-only capture token bound to the capture's marker), or a path of a running app
//! instance of the caller's project (no token). Nothing else can be named.

use crate::auth::{CaptureGrant, Principal, Role};
use crate::mcp::ToolOut;
use crate::support::{require, tool, Need};
use crate::{err, ApiError, ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use forge_engine::events::{EventSource, EventSourceKind, ForgeEvent};
use forge_engine::screenshot::policy::{build_url, Origin};
use forge_engine::screenshot::store::{NewShot, ShotMeta, ShotScope, ShotTarget};
use forge_engine::screenshot::{CaptureError, CaptureOptions, CaptureRequest, CaptureResult, OPTION_KEYS};
use serde::Deserialize;
use serde_json::{json, Value};

/// Who asks for a screenshot.
#[derive(Clone, Copy)]
pub(crate) enum Who<'a> {
    /// A REST caller, in one of its projects.
    Rest(&'a Principal, &'a str),
    /// A project's Prime.
    Prime(&'a str),
    Overseer,
    /// A pipeline agent or worker, by its execution.
    Exec {
        run_id: &'a str,
        exec_id: &'a str,
    },
}

/// `max_height` defaults: what the model sees is ~1600 px; REST callers (the README script) crop more.
pub(crate) const MCP_MAX_HEIGHT: u32 = 1600;
pub(crate) const REST_MAX_HEIGHT: u32 = 4000;

const TARGET_KEYS: &[&str] = &["route", "instance", "path", "title"];

/// A stored capture.
pub(crate) struct Taken {
    pub shot: ShotMeta,
    pub url: String,
    pub result: CaptureResult,
}

/// A refusal: status, message and whatever the failed capture still learned.
pub(crate) struct TakeError {
    pub status: StatusCode,
    pub message: String,
    pub details: Option<Value>,
}

impl TakeError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        TakeError { status, message: message.into(), details: None }
    }

    fn of(e: CaptureError) -> Self {
        let status = match &e {
            CaptureError::Invalid(_)
            | CaptureError::Navigation { .. }
            | CaptureError::WaitFor { .. }
            | CaptureError::Policy { .. }
            | CaptureError::TooLarge(_) => StatusCode::UNPROCESSABLE_ENTITY,
            CaptureError::NoBrowser(_) | CaptureError::Busy => StatusCode::SERVICE_UNAVAILABLE,
            CaptureError::Timeout { .. } => StatusCode::GATEWAY_TIMEOUT,
            CaptureError::Browser(_) => StatusCode::BAD_GATEWAY,
        };
        TakeError { status, message: e.to_string(), details: e.partial().map(|p| p.to_json()) }
    }

    /// The text an agent gets (`isError`).
    pub(crate) fn tool_text(&self) -> String {
        match &self.details {
            Some(d) => format!("{}\n{}", self.message, d),
            None => self.message.clone(),
        }
    }

    fn api(self) -> ApiError {
        let mut body = json!({"error": self.message});
        if let Some(Value::Object(d)) = self.details {
            body.as_object_mut().unwrap().extend(d);
        }
        ApiError::Body(self.status, body)
    }
}

impl<'a> Who<'a> {
    fn scope(&self) -> ShotScope {
        match self {
            Who::Rest(_, p) | Who::Prime(p) => ShotScope::Project(p.to_string()),
            Who::Overseer => ShotScope::Overseer,
            Who::Exec { run_id, .. } => ShotScope::Run(run_id.to_string()),
        }
    }

    fn is_mcp(&self) -> bool {
        !matches!(self, Who::Rest(..))
    }

    /// The project whose app instances the caller may capture.
    fn project(&self, s: &AppState) -> Option<String> {
        match self {
            Who::Rest(_, p) | Who::Prime(p) => Some(p.to_string()),
            Who::Overseer => None,
            Who::Exec { run_id, .. } => s.engine.get_run(run_id).ok().and_then(|r| r.project_id),
        }
    }

    /// Whose eyes a Forge route is rendered with (docs/screenshots.md, "Whose eyes").
    fn grant(&self, s: &AppState, nonce: &str) -> CaptureGrant {
        let (username, role) = match self {
            Who::Rest(p, _) => (p.username.clone(), p.role),
            Who::Prime(project) => (format!("prime:{project}"), s.opts.prime_role),
            Who::Overseer => ("overseer".to_string(), s.opts.prime_role),
            // Runs record no user: an agent sees what a viewer sees.
            Who::Exec { run_id, exec_id } => (format!("agent:{run_id}/{exec_id}"), Role::Viewer),
        };
        CaptureGrant { username, role, nonce: nonce.to_string() }
    }

    fn by(&self, s: &AppState) -> String {
        match self {
            Who::Rest(p, _) => p.username.clone(),
            Who::Prime(_) => "prime".into(),
            Who::Overseer => "overseer".into(),
            Who::Exec { run_id, exec_id } => {
                let worker = s.engine.exec_identity(run_id, exec_id).ok().and_then(|i| i.worker);
                format!("agent:{}", worker.unwrap_or_else(|| exec_id.to_string()))
            }
        }
    }

    /// The chat id of Prime and the overseer (their transcript and turn).
    fn chat_id(&self) -> Option<String> {
        match self {
            Who::Prime(p) => Some(p.to_string()),
            Who::Overseer => Some(forge_engine::chat::OVERSEER_ID.to_string()),
            _ => None,
        }
    }
}

fn opt_string(args: &Value, key: &str) -> Result<Option<String>, TakeError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(TakeError::new(StatusCode::UNPROCESSABLE_ENTITY, format!("{key} must be a string"))),
    }
}

/// Take, store and announce a screenshot.
pub(crate) async fn take(s: &AppState, who: Who<'_>, args: &Value) -> Result<Taken, TakeError> {
    let invalid = |m: String| TakeError::new(StatusCode::UNPROCESSABLE_ENTITY, m);
    let obj = args.as_object().ok_or_else(|| invalid("the arguments must be an object".into()))?;
    if let Some(k) = obj.keys().find(|k| !OPTION_KEYS.contains(&k.as_str()) && !TARGET_KEYS.contains(&k.as_str())) {
        return Err(invalid(format!("unknown argument `{k}`; known: {}", [TARGET_KEYS, OPTION_KEYS].concat().join(", "))));
    }
    let options = CaptureOptions::parse(args, if who.is_mcp() { MCP_MAX_HEIGHT } else { REST_MAX_HEIGHT }).map_err(invalid)?;
    let title = opt_string(args, "title")?;
    let route = opt_string(args, "route")?;
    let instance = opt_string(args, "instance")?;
    let nonce: String = (0..16).map(|_| format!("{:02x}", rand::random::<u8>())).collect();

    // The target, its origin and URL; the capture token for Forge routes.
    let (target, origin, url, grant) = match (route, instance) {
        (Some(route), None) => {
            if args.get("path").is_some_and(|p| !p.is_null()) {
                return Err(invalid("`path` goes with `instance`; for a Forge page use `route`".into()));
            }
            let base = s.engine.mcp_base().ok_or_else(|| TakeError::new(StatusCode::SERVICE_UNAVAILABLE, "the Forge server address is not known yet"))?;
            let origin = Origin::of_url(&base).ok_or_else(|| TakeError::new(StatusCode::INTERNAL_SERVER_ERROR, "Forge's own address is not a loopback URL"))?;
            let url = build_url(&origin, &route).map_err(invalid)?;
            (ShotTarget::Route { route }, origin, url, Some(who.grant(s, &nonce)))
        }
        (None, Some(instance)) => {
            let path = opt_string(args, "path")?.unwrap_or_else(|| "/".into());
            let project = who.project(s).ok_or_else(|| invalid("app instances belong to a project; this caller has none".into()))?;
            let origin = crate::app_api::instance_origin(s, &project, &instance).map_err(invalid)?;
            let url = build_url(&origin, &path).map_err(invalid)?;
            (ShotTarget::Instance { instance, path }, origin, url, None)
        }
        (Some(_), Some(_)) => return Err(invalid("give either `route` (a Forge page) or `instance` (+ `path`), not both".into())),
        (None, None) => return Err(invalid("give `route` (a page of this Forge, e.g. \"#/runs/<id>\") or `instance` (+ `path`)".into())),
    };

    // Quotas, before any browser starts.
    let scope = who.scope();
    let (exec_id, turn) = match who {
        Who::Exec { exec_id, .. } => (Some(exec_id.to_string()), None),
        _ => (None, who.chat_id().and_then(|c| s.chat.turn_key(&c))),
    };
    let rest = !who.is_mcp();
    let shots = s.engine.shots();
    shots.check_quota(&scope, exec_id.as_deref(), turn, rest).map_err(|m| TakeError::new(StatusCode::TOO_MANY_REQUESTS, m))?;

    let cfg = s.engine.capture_config();
    let tmp = shots.tmp_dir(&scope);
    std::fs::create_dir_all(&tmp).map_err(|e| TakeError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("can't create {}: {e}", tmp.display())))?;
    let token = grant.map(|g| s.auth.captures.issue(g, cfg.capture_timeout + cfg.slot_wait + std::time::Duration::from_secs(10)));
    let req = CaptureRequest {
        url,
        allowed_origin: origin,
        origin_headers: token.iter().map(|t| ("Authorization".to_string(), format!("Bearer {t}"))).collect(),
        marker_nonce: nonce,
        options,
        agent_copy: who.is_mcp(),
        profile_parent: tmp,
    };
    let result = s.engine.capture(req).await;
    if let Some(t) = &token {
        s.auth.captures.revoke(t);
    }
    let result = result.map_err(TakeError::of)?;

    let new = NewShot {
        by: who.by(s),
        exec_id: exec_id.clone(),
        turn,
        rest,
        target,
        width: result.width,
        height: result.height,
        title,
        blocked: result.blocked.clone(),
    };
    let (store_scope, png) = (scope.clone(), result.png.clone());
    let engine = s.engine.clone();
    let shot = s
        .blocking(move || engine.shots().save(&store_scope, new, &png))
        .await
        .map_err(|_| TakeError::new(StatusCode::INTERNAL_SERVER_ERROR, "storing the screenshot failed"))?
        .map_err(|e| TakeError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("storing the screenshot failed: {e}")))?;
    let url = scope.image_url(&shot.id);

    // Show it where the agent works, and announce it.
    match who {
        Who::Exec { run_id, exec_id } => s.engine.log_screenshot(run_id, exec_id, &shot),
        Who::Prime(_) | Who::Overseer => {
            if let Some(c) = who.chat_id() {
                s.chat.log_screenshot(&c, &shot, url.clone());
            }
        }
        Who::Rest(..) => {}
    }
    if let Some(project) = who.project(s) {
        let run = match who {
            Who::Exec { run_id, .. } => Some(run_id.to_string()),
            _ => None,
        };
        let ev = ForgeEvent::new(
            &project,
            EventSource::new(EventSourceKind::System, Some("screenshot".into())),
            "screenshot.taken",
            json!({"shot": shot.id, "run_id": run, "by": shot.by, "url": url}),
        );
        s.engine.events().emit(ev);
    }
    Ok(Taken { shot, url, result })
}

/// The JSON a caller gets about a capture (the agent's text block, the REST body).
fn summary(t: &Taken) -> Value {
    let mut v = json!({
        "shot": t.shot.id,
        "pin_ref": format!("screenshot:{}/{}", t.shot.scope, t.shot.id),
        "url": t.url,
        "width": t.shot.width,
        "height": t.shot.height,
        "bytes": t.shot.bytes,
        "final_url": t.result.final_url,
        "blocked": t.result.blocked,
        "console_errors": t.result.console_errors,
    });
    if !t.result.closed_targets.is_empty() {
        v["closed_targets"] = json!(t.result.closed_targets);
    }
    if let Some((w, h)) = t.result.agent_size {
        v["agent_scale"] = json!(((w as f64 / t.shot.width.max(1) as f64) * 1000.0).round() / 1000.0);
        v["agent_size"] = json!([w, h]);
    }
    v
}

// ---------------------------------------------------------------------------
// MCP
// ---------------------------------------------------------------------------

/// The `screenshot` tool. The overseer's has no `instance` (it has no project).
pub(crate) struct ScreenshotTools {
    pub(crate) overseer: bool,
}

pub(crate) fn screenshot_def(overseer: bool) -> Value {
    let st = |d: &str| json!({"type": "string", "description": d});
    let int = |d: &str| json!({"type": "integer", "description": d});
    let mut props = json!({
        "route": st("a page of this Forge: \"#/…\" (e.g. \"#/runs/<run id>\") or \"/…\""),
        "width": int("viewport width in CSS px (320..4000, default 1280)"),
        "height": int("viewport height (200..4000, default 800)"),
        "scale": {"type": "number", "description": "device scale (0.5..3, default 1)"},
        "wait_for": st("CSS selector to wait for before capturing"),
        "wait_timeout_ms": int("how long to wait for wait_for (..30000, default 10000)"),
        "settle_ms": int("extra wait after loading and actions (..5000, default 500)"),
        "actions": {"type": "array", "description": "up to 5 steps after wait_for: {\"click\": selector, \"text\"?: prefix} or {\"scroll_into_view\": selector, \"text\"?: prefix}; \"optional\": true skips a step that matches nothing", "items": {"type": "object"}},
        "hide": {"type": "array", "items": {"type": "string"}, "description": "up to 10 CSS selectors to hide"},
        "crop": {"type": "object", "description": "capture only the box around the elements matching `selector` (those whose text starts with `text`), plus `padding` px", "properties": {"selector": {"type": "string"}, "text": {"type": "string"}, "padding": {"type": "integer"}}},
        "full_page": {"type": "boolean", "description": "the whole page instead of the viewport (up to max_height)"},
        "max_height": int("cap of the captured height in CSS px (default 1600)"),
        "title": st("optional caption stored with the screenshot"),
    });
    let mut what = "a page of this Forge (as your own role)";
    if !overseer {
        props["instance"] = st("a running app instance of this project (from app_start); use with `path`");
        props["path"] = st("path on the app instance, default \"/\"");
        what = "a page of this Forge (as your own role) or of a running app instance started with app_start";
    }
    tool(
        "screenshot",
        &format!(
            "Take a PNG screenshot of {what}, and see it. No other URLs. For readable text, crop to the element (`crop`) or keep the height under ~1600 px; the full-resolution image is stored with your run/chat and linked in the result. Returns within about 70 s."
        ),
        props,
        &[],
    )
}

impl crate::mcp::ToolSet for ScreenshotTools {
    fn defs(&self) -> Vec<Value> {
        vec![screenshot_def(self.overseer)]
    }
}

/// `screenshot` on an MCP surface; `None` for other tools.
pub(crate) async fn mcp_call(s: &AppState, who: Who<'_>, name: &str, args: &Value) -> Option<ToolOut> {
    if name != "screenshot" {
        return None;
    }
    if matches!(who, Who::Overseer) && args.get("instance").is_some_and(|v| !v.is_null()) {
        return Some(Err("the overseer can capture pages of this Forge only (`route`)".into()));
    }
    Some(match take(s, who, args).await {
        Ok(t) => {
            let text = summary(&t).to_string();
            let png = t.result.agent_png.as_deref().unwrap_or(&t.result.png);
            Ok(crate::mcp::rpc::with_image(png, &text))
        }
        Err(e) => Err(e.tool_text()),
    })
}

// ---------------------------------------------------------------------------
// REST
// ---------------------------------------------------------------------------

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/projects/{id}/screenshots", get(list_project).post(post_project))
        .route("/projects/{id}/screenshots/{shot}", get(image_project))
        .route("/runs/{id}/screenshots", get(list_run))
        .route("/runs/{id}/screenshots/{shot}", get(image_run))
        .route("/overseer/screenshots/{shot}", get(image_overseer))
}

#[derive(Deserialize)]
struct ListQuery {
    limit: Option<usize>,
}

fn project_exists(s: &AppState, id: &str) -> ApiResult<()> {
    if s.engine.projects().exists(id) {
        Ok(())
    } else {
        Err(crate::error::not_found(id))
    }
}

async fn post_project(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(args): Json<Value>,
) -> ApiResult<Response> {
    project_exists(&s, &id)?;
    let t = take(&s, Who::Rest(&p, &id), &args).await.map_err(TakeError::api)?;
    let wants_png = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|a| a.contains("image/png"));
    if wants_png {
        let meta = serde_json::to_string(&json!({"shot": t.shot, "url": t.url, "blocked": t.result.blocked, "console_errors": t.result.console_errors}))
            .unwrap_or_default();
        // A header value must be visible ASCII.
        let meta: String = meta.chars().map(|c| if c.is_ascii() && !c.is_ascii_control() { c } else { '?' }).collect();
        return Ok((
            StatusCode::CREATED,
            [(header::CONTENT_TYPE, "image/png".to_string()), (header::HeaderName::from_static("x-forge-shot"), meta)],
            t.result.png,
        )
            .into_response());
    }
    Ok((StatusCode::CREATED, Json(json!({"shot": t.shot, "url": t.url, "blocked": t.result.blocked, "console_errors": t.result.console_errors, "closed_targets": t.result.closed_targets}))).into_response())
}

fn list(s: &AppState, scope: &ShotScope, limit: Option<usize>) -> Json<Value> {
    let shots = s.engine.shots().list(scope, limit.unwrap_or(100).clamp(1, 1000));
    let items: Vec<Value> = shots.into_iter().map(|m| json!({"url": scope.image_url(&m.id), "shot": m})).collect();
    Json(json!({"screenshots": items}))
}

async fn list_project(State(s): State<AppState>, Path(id): Path<String>, Query(q): Query<ListQuery>) -> ApiResult<Json<Value>> {
    project_exists(&s, &id)?;
    Ok(list(&s, &ShotScope::Project(id), q.limit))
}

async fn list_run(State(s): State<AppState>, Path(id): Path<String>, Query(q): Query<ListQuery>) -> ApiResult<Json<Value>> {
    s.engine.get_run(&id)?;
    Ok(list(&s, &ShotScope::Run(id), q.limit))
}

async fn image(s: &AppState, scope: ShotScope, file: &str) -> ApiResult<Response> {
    let path = s.engine.shots().image(&scope, file).ok_or_else(|| err(StatusCode::NOT_FOUND, "screenshot not found"))?;
    let bytes = s.blocking(move || std::fs::read(path)).await?.map_err(|_| err(StatusCode::NOT_FOUND, "screenshot not found"))?;
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "image/png"), (header::X_CONTENT_TYPE_OPTIONS, "nosniff"), (header::CACHE_CONTROL, "private, max-age=31536000, immutable")],
        bytes,
    )
        .into_response())
}

async fn image_project(State(s): State<AppState>, Path((id, shot)): Path<(String, String)>) -> ApiResult<Response> {
    project_exists(&s, &id)?;
    image(&s, ShotScope::Project(id), &shot).await
}

async fn image_run(State(s): State<AppState>, Path((id, shot)): Path<(String, String)>) -> ApiResult<Response> {
    s.engine.get_run(&id)?;
    image(&s, ShotScope::Run(id), &shot).await
}

async fn image_overseer(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(shot): Path<String>) -> ApiResult<Response> {
    require(&s, &p, Need::Prime, "the overseer requires")?;
    image(&s, ShotScope::Overseer, &shot).await
}

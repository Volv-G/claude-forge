//! HTTP API for Claude Forge.
//!
//! ```text
//! GET  /api/health                                   (public)
//! GET  /api/auth/me    POST /api/auth/login|logout   (public)
//! POST /api/auth/password {current, new}             (any user)
//! GET  /api/pipelines   GET /api/pipelines/{name}    (viewer)
//! GET  /api/runs  GET /api/runs/{id}  GET /api/runs/{id}/events (SSE)  GET /api/runs/{id}/logs?execution_id=
//! POST /api/validate {yaml}                          (operator)
//! POST /api/runs {pipeline|yaml, arguments, workspace, label}   (operator; yaml/workspace: see ServerOptions)
//! POST /api/runs/{id}/cancel|pause|resume            (operator)
//! POST /api/runs/{id}/executions/cancel  {execution_id}         (operator)
//! POST /api/runs/{id}/executions/message {execution_id, text}   (operator)
//! GET/POST /api/users   PATCH/DELETE /api/users/{name}          (admin)
//! ```

pub mod auth;
pub mod deploy;
mod knowledge_api;
mod mcp;
mod overseer_api;
mod pages_api;
mod projects_api;
mod triggers_api;

use auth::{Auth, Identify, LoginError, Principal, Role, CSRF_HEADER};
use axum::extract::{ConnectInfo, Path, Query, Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Extension, Json, Router};
use forge_engine::chat::ChatManager;
use forge_engine::{Engine, EngineError, StartRunRequest};
use futures::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};

/// Server-side policy.
#[derive(Debug, Clone)]
pub struct ServerOptions {
    /// Directory with the built UI.
    pub ui_dir: Option<PathBuf>,
    /// Refuse to serve until at least one user exists.
    pub require_auth: bool,
    /// Always set `Secure` on the session cookie.
    pub secure_cookies: bool,
    /// Directories non-admins may use as a run workspace (any sub-directory).
    /// Empty: non-admins always use the default workspace.
    pub workspace_roots: Vec<PathBuf>,
    /// Minimum role allowed to run inline (pasted) YAML pipelines.
    pub inline_pipelines_role: Role,
    /// Minimum role to create projects and chat with Prime (Prime can run
    /// arbitrary pipelines, so this defaults to admin like inline YAML).
    pub prime_role: Role,
    /// Extra folders searched for Claude Code sessions to resume as a project's
    /// Prime (besides this account's own `~/.claude/projects`).
    pub session_dirs: Vec<PathBuf>,
    /// Permissive CORS (for running the UI dev server on another origin).
    pub dev_cors: bool,
    /// The git commit this binary was built from (reported by /api/health).
    pub commit: String,
    /// Let Prime redeploy Forge (`deploy_forge` MCP tool); see docs/self-deploy.md.
    pub self_deploy: bool,
    /// Staging folder for self-deploy (default: `staging` next to the data dir).
    pub staging_dir: Option<PathBuf>,
    /// `CARGO_TARGET_DIR` of the self-deploy build (default: `%USERPROFILE%\forge-target-deploy`).
    pub deploy_target_dir: Option<PathBuf>,
}

impl Default for ServerOptions {
    fn default() -> Self {
        ServerOptions {
            ui_dir: None,
            require_auth: false,
            secure_cookies: false,
            workspace_roots: vec![],
            inline_pipelines_role: Role::Admin,
            prime_role: Role::Admin,
            session_dirs: vec![],
            dev_cors: false,
            commit: "unknown".into(),
            self_deploy: false,
            staging_dir: None,
            deploy_target_dir: None,
        }
    }
}

#[derive(Clone)]
pub(crate) struct AppState {
    engine: Engine,
    auth: Arc<Auth>,
    opts: Arc<ServerOptions>,
    chat: Arc<ChatManager>,
    pages: Arc<forge_engine::pages::Pages>,
    triggers: Arc<forge_engine::triggers::Triggers>,
    overseer: Arc<forge_engine::overseer::Overseer>,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

pub(crate) enum ApiError {
    Engine(EngineError),
    Status(StatusCode, String),
}

impl From<EngineError> for ApiError {
    fn from(e: EngineError) -> Self {
        ApiError::Engine(e)
    }
}

pub(crate) fn err(status: StatusCode, msg: impl Into<String>) -> ApiError {
    ApiError::Status(status, msg.into())
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, body) = match &self {
            ApiError::Engine(EngineError::NotFound(m)) => (StatusCode::NOT_FOUND, json!({"error": m})),
            ApiError::Engine(EngineError::Conflict(m)) => (StatusCode::CONFLICT, json!({"error": m})),
            ApiError::Engine(EngineError::Invalid { message, diagnostics }) => {
                (StatusCode::BAD_REQUEST, json!({"error": message, "diagnostics": diagnostics}))
            }
            ApiError::Engine(EngineError::Internal(e)) => {
                (StatusCode::INTERNAL_SERVER_ERROR, json!({"error": format!("{e:#}")}))
            }
            ApiError::Status(s, m) => (*s, json!({"error": m})),
        };
        (status, Json(body)).into_response()
    }
}

pub(crate) type ApiResult<T> = Result<T, ApiError>;

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// Build the app. Creates the project chat manager (needs a Tokio runtime);
/// Prime's MCP endpoint is only wired up by [`serve`], which knows the port.
pub fn router(engine: Engine, auth: Arc<Auth>, opts: ServerOptions) -> Router {
    let chat = ChatManager::new(engine.clone());
    router_with(engine, auth, opts, chat)
}

pub fn router_with(engine: Engine, auth: Arc<Auth>, opts: ServerOptions, chat: Arc<ChatManager>) -> Router {
    use projects_api as pa;
    use knowledge_api as ka;
    use triggers_api as ta;
    use overseer_api as oa;
    // Fix stale worktree state left by a previous run (never deletes unmerged work).
    if let Ok(h) = tokio::runtime::Handle::try_current() {
        let e = engine.clone();
        h.spawn_blocking(move || e.worktree_housekeeping_all());
        // ...and an explicit background sweep (each project at most every 10 minutes).
        let e = engine.clone();
        h.spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(600));
            tick.tick().await;
            loop {
                tick.tick().await;
                let e = e.clone();
                let _ = tokio::task::spawn_blocking(move || e.worktree_sweep_all()).await;
            }
        });
    }
    let pages = forge_engine::pages::Pages::new(engine.projects().clone(), engine.events().clone());
    let triggers = forge_engine::triggers::Triggers::start(engine.clone(), chat.clone());
    let overseer = forge_engine::overseer::Overseer::new(chat.clone());
    let state = AppState { engine, auth, opts: Arc::new(opts.clone()), chat, pages, triggers, overseer };
    let api = Router::new()
        .route("/health", get(health))
        .route("/auth/me", get(me))
        .route("/auth/login", post(login))
        .route("/auth/logout", post(logout))
        .route("/auth/password", post(change_password))
        .route("/users", get(list_users).post(add_user))
        .route("/users/{name}", patch(update_user).delete(delete_user))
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
        .route("/runs/{id}/questions", get(run_questions))
        .route("/runs/{id}/questions/{qid}/answer", post(run_answer_question))
        .route("/runs/{id}/questions/{qid}/dismiss", post(run_dismiss_question))
        .route("/activity", get(pa::activity))
        .route("/sessions", get(oa::list_sessions_api))
        .route("/projects", get(pa::list_projects).post(pa::create_project))
        .route("/projects/{id}", get(pa::get_project).patch(pa::update_project).delete(pa::delete_project))
        .route("/projects/{id}/pipelines/{name}", get(pa::get_project_pipeline))
        .route("/worker-types", get(pa::worker_types))
        .route("/projects/{id}/workers", post(pa::create_worker))
        .route("/projects/{id}/workers/{name}", axum::routing::delete(pa::delete_worker).patch(pa::patch_worker))
        .route("/projects/{id}/workers/{name}/reset", post(pa::reset_worker))
        .route("/projects/{id}/workers/{name}/activity", get(pa::worker_activity))
        .route("/projects/{id}/prime/activity", get(pa::prime_activity))
        .route("/projects/{id}/worktrees", get(pa::list_worktrees).post(pa::create_worktree))
        .route("/projects/{id}/worktrees/{worker}/{name}", axum::routing::delete(pa::remove_worktree))
        .route("/projects/{id}/worktrees/{worker}/{name}/merge", post(pa::merge_worktree))
        .route("/projects/{id}/chat", get(pa::get_chat).post(pa::post_chat))
        .route("/projects/{id}/chat/events", get(pa::chat_events))
        .route("/projects/{id}/pause", post(oa::pause_project))
        .route("/projects/{id}/resume", post(oa::resume_project))
        .route("/overseer", get(oa::get_overseer))
        .route("/overseer/events", get(oa::events))
        .route("/overseer/chat", post(oa::post_chat))
        .route("/overseer/chat/stop", post(oa::stop_chat))
        .route("/overseer/chat/reset", post(oa::reset_chat))
        .route("/overseer/chat/compact", post(oa::compact_chat))
        .route("/overseer/chat/images", post(oa::upload_image).layer(axum::extract::DefaultBodyLimit::max(forge_engine::chat::MAX_IMAGE_BYTES + 64 * 1024)))
        .route("/overseer/chat/images/{file}", get(oa::get_image))
        .route("/overseer/questions/{qid}/answer", post(oa::answer_question))
        .route("/overseer/questions/{qid}/dismiss", post(oa::dismiss_question))
        .route("/projects/{id}/events", get(pa::list_events))
        .route("/projects/{id}/pages", get(pages_api::list_pages).post(pages_api::create_page))
        .route("/projects/{id}/pages/{page}", get(pages_api::get_page).delete(pages_api::delete_page).patch(pages_api::rename_page))
        .route("/projects/{id}/pages/{page}/source", axum::routing::put(pages_api::put_source))
        .route("/projects/{id}/pages/{page}/versions/{v}", get(pages_api::page_version))
        .route("/projects/{id}/pages/{page}/rollback", post(pages_api::rollback_page))
        .route("/projects/{id}/pages/{page}/share/regenerate", post(pages_api::regenerate_share))
        .route("/projects/{id}/pages/{page}/state", patch(pages_api::patch_state_api))
        .route("/projects/{id}/pages/{page}/events", get(pages_api::page_events_api))
        .route("/projects/{id}/pages/{page}/stream", get(pages_api::stream_api))
        .route("/knowledge/status", get(ka::status))
        .route("/knowledge/global", get(ka::list_global))
        .route("/knowledge/global/notes/{nid}", get(ka::get_global_note).patch(ka::patch_global_note).delete(ka::delete_global_note))
        .route("/projects/{id}/knowledge", get(ka::list_project))
        .route("/projects/{id}/knowledge/notes/{nid}", get(ka::get_project_note).patch(ka::patch_project_note).delete(ka::delete_project_note))
        .route("/projects/{id}/knowledge/notes/{nid}/promote", post(ka::promote_note))
        .route("/projects/{id}/triggers", get(ta::list).post(ta::create))
        .route("/projects/{id}/triggers/{tid}", get(ta::get).patch(ta::update).delete(ta::delete))
        .route("/projects/{id}/triggers/{tid}/fire", post(ta::fire))
        .route("/projects/{id}/triggers/{tid}/secret", post(ta::regenerate_secret))
        .route("/projects/{id}/triggers/{tid}/history", get(ta::history))
        .route(
            "/projects/{id}/chat/images",
            post(pa::upload_chat_image).layer(axum::extract::DefaultBodyLimit::max(pa::MAX_IMAGE_UPLOAD)),
        )
        .route("/projects/{id}/chat/images/{file}", get(pa::get_chat_image))
        .route("/projects/{id}/chat/stop", post(pa::stop_chat))
        .route("/projects/{id}/questions", get(pa::list_questions))
        .route("/projects/{id}/questions/{qid}/answer", post(pa::answer_question))
        .route("/projects/{id}/questions/{qid}/dismiss", post(pa::dismiss_question))
        .route("/projects/{id}/chat/reset", post(pa::reset_chat))
        .route("/projects/{id}/chat/compact", post(pa::compact_chat))
        .route(
            "/projects/{id}/prime/session",
            post(pa::import_prime_session).layer(axum::extract::DefaultBodyLimit::max(pa::MAX_SESSION_BYTES)),
        )
        .layer(axum::middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state.clone());

    // Prime's MCP endpoint: outside /api (own bearer-token auth, loopback only).
    let mcp = Router::new()
        .route("/mcp/overseer", post(overseer_api::mcp_post).get(mcp::mcp_get))
        .route("/mcp/{project}", post(mcp::mcp_post).get(mcp::mcp_get))
        // Per-execution endpoint of pipeline agent nodes: `ask_human` and the page tools.
        .route("/mcp-human", post(mcp::mcp_human_post).get(mcp::mcp_get))
        // Webhooks: public (the trigger's secret is the credential), 1 MB body limit.
        .route(
            "/hooks/{project}/{trigger}",
            post(ta::webhook).layer(axum::extract::DefaultBodyLimit::max(forge_engine::triggers::MAX_WEBHOOK_BODY)),
        )
        .with_state(state.clone());

    let pages_state = state;
    // Interactive pages: public, authorized by the secret in the URL (see pages_api).
    let page_routes = Router::new()
        .route("/p/{project}/{page}/{secret}", get(pages_api::page_html))
        .route("/p/{project}/{page}/{secret}/source", get(pages_api::page_source).options(pages_api::page_options))
        .route("/p/{project}/{page}/{secret}/state", get(pages_api::page_state).options(pages_api::page_options))
        .route("/p/{project}/{page}/{secret}/stream", get(pages_api::page_stream).options(pages_api::page_options))
        .route("/p/{project}/{page}/{secret}/events", post(pages_api::page_emit).options(pages_api::page_options))
        .with_state(pages_state);

    let mut app = Router::new().nest("/api", api).merge(mcp).merge(page_routes);
    if let Some(dir) = opts.ui_dir.filter(|d| d.join("index.html").is_file()) {
        tracing::info!("serving UI from {}", dir.display());
        let index = dir.join("index.html");
        app = app.fallback_service(ServeDir::new(dir).fallback(ServeFile::new(index)));
    }
    let app = app.layer(axum::middleware::from_fn(security_headers));
    if opts.dev_cors {
        app.layer(CorsLayer::very_permissive())
    } else {
        app
    }
}

pub async fn serve(engine: Engine, addr: SocketAddr, opts: ServerOptions) -> anyhow::Result<()> {
    let auth = Auth::new(&engine.config().data_dir, opts.require_auth, opts.secure_cookies);
    if auth.users.is_empty() {
        if opts.require_auth {
            anyhow::bail!(
                "--require-auth is set but no users exist in {}. Create one with `forge user add <name> --role admin`.",
                auth.users.path().display()
            );
        }
        tracing::warn!("no users configured: authentication is OFF for local requests and proxied requests are refused");
    } else {
        tracing::info!("authentication enabled ({} user(s))", auth.users.list().len());
    }
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let local = listener.local_addr()?;
    tracing::info!("Claude Forge listening on http://{local}");
    let chat = ChatManager::new(engine.clone());
    // Prime runs on this machine and always reaches Forge over loopback.
    chat.set_mcp_base(format!("http://127.0.0.1:{}", local.port()));
    engine.set_mcp_base(format!("http://127.0.0.1:{}", local.port()));
    // Turns that were in progress when the server last stopped: mark interrupted, re-prompt once.
    chat.recover_interrupted();
    // The local embedding model loads (and downloads on first use) in the background.
    engine.knowledge().start_model();
    if opts.self_deploy {
        tracing::info!("self-deploy enabled (running commit {})", opts.commit);
        deploy::report_last_deploy(&engine, &chat, &opts.commit);
    }
    axum::serve(listener, router_with(engine, auth, opts, chat).into_make_service_with_connect_info::<SocketAddr>()).await?;
    Ok(())
}

async fn security_headers(req: Request, next: Next) -> Response {
    let is_page = req.uri().path().starts_with("/p/");
    let ui_cache = ui_cache_control(req.uri().path());
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    if let Some(v) = ui_cache {
        if !h.contains_key(header::CACHE_CONTROL) {
            h.insert(header::CACHE_CONTROL, v.parse().unwrap());
        }
    }
    h.insert("x-content-type-options", "nosniff".parse().unwrap());
    if is_page {
        // Shared pages: framed by the Forge UI, never leak the secret URL.
        h.insert("referrer-policy", "no-referrer".parse().unwrap());
        return res;
    }
    h.insert("x-frame-options", "DENY".parse().unwrap());
    h.insert("referrer-policy", "same-origin".parse().unwrap());
    res
}

/// Cache policy for UI files. Without one, browsers cache index.html
/// heuristically (it has Last-Modified) and keep running an old bundle after a
/// deploy. Vite's assets/ files have content hashes in their names, so they can
/// be cached forever.
fn ui_cache_control(path: &str) -> Option<&'static str> {
    if path.starts_with("/api/") || path == "/api" {
        None
    } else if path.starts_with("/assets/") {
        Some("public, max-age=31536000, immutable")
    } else {
        Some("no-cache")
    }
}

/// Minimum role per endpoint.
fn required_role(method: &Method, path: &str) -> Option<Role> {
    // `path` is relative to /api.
    match path {
        "/health" | "/auth/me" | "/auth/login" | "/auth/logout" => None,
        "/auth/password" => Some(Role::Viewer),
        p if p == "/users" || p.starts_with("/users/") => Some(Role::Admin),
        // The overseer checks the prime role itself (it is admin-only by default, even to read).
        p if p == "/overseer" || p.starts_with("/overseer/") => Some(Role::Operator),
        _ if matches!(*method, Method::GET | Method::HEAD) => Some(Role::Viewer),
        _ => Some(Role::Operator),
    }
}

/// Authentication + authorization for every /api request.
async fn guard(State(s): State<AppState>, mut req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    let identity = s.auth.identify(req.headers());
    if let Identify::Ok(p) = &identity {
        req.extensions_mut().insert(p.clone());
    }
    let Some(min) = required_role(&method, &path) else {
        return next.run(req).await;
    };
    let principal = match identity {
        Identify::Ok(p) => p,
        Identify::Unauthenticated => return err(StatusCode::UNAUTHORIZED, "authentication required").into_response(),
        Identify::NotConfigured => {
            return err(
                StatusCode::FORBIDDEN,
                "authentication is not configured on this server; create a user with `forge user add`",
            )
            .into_response()
        }
    };
    if principal.role < min {
        return err(StatusCode::FORBIDDEN, format!("requires the {min} role")).into_response();
    }
    // CSRF: cookie-authenticated state changes must carry a custom header,
    // which cross-site forms cannot send.
    if principal.method == auth::AuthMethod::Session
        && !matches!(method, Method::GET | Method::HEAD | Method::OPTIONS)
        && req.headers().get(CSRF_HEADER).is_none()
    {
        return err(StatusCode::FORBIDDEN, format!("missing {CSRF_HEADER} header")).into_response();
    }
    next.run(req).await
}

// ---------------------------------------------------------------------------
// Auth endpoints
// ---------------------------------------------------------------------------

async fn health(State(s): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "claude_bin": s.engine.agent_runtime_description(),
        "auth_enabled": s.auth.enabled(),
        "commit": s.opts.commit,
        "self_deploy": s.opts.self_deploy,
    }))
}

async fn me(State(s): State<AppState>, principal: Option<Extension<Principal>>) -> Json<Value> {
    match principal {
        Some(Extension(p)) => Json(json!({
            "authenticated": true,
            "auth_enabled": s.auth.enabled(),
            "user": {"username": p.username, "role": p.role},
            "policy": {
                "inline_pipelines_role": s.opts.inline_pipelines_role,
                "prime_role": s.opts.prime_role,
                "workspace_roots": s.opts.workspace_roots,
                "default_workspace": s.engine.config().default_workspace,
                "session_dirs": s.opts.session_dirs,
            },
        })),
        None => Json(json!({"authenticated": false, "auth_enabled": s.auth.enabled()})),
    }
}

#[derive(Deserialize)]
struct LoginBody {
    username: String,
    password: String,
}

async fn login(
    State(s): State<AppState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(b): Json<LoginBody>,
) -> ApiResult<Response> {
    let peer = peer.map(|Extension(ConnectInfo(addr))| addr);
    if !s.auth.enabled() {
        return Err(err(StatusCode::BAD_REQUEST, "authentication is not enabled on this server"));
    }
    let ip = auth::client_ip(&headers, peer);
    match s.auth.login(b.username.trim(), &b.password, ip) {
        Ok((user, token)) => {
            let cookie = s.auth.session_cookie(&token, auth::is_https(&headers));
            let body = Json(json!({"user": {"username": user.username, "role": user.role}}));
            Ok(([(header::SET_COOKIE, cookie)], body).into_response())
        }
        Err(LoginError::Invalid) => Err(err(StatusCode::UNAUTHORIZED, "invalid username or password")),
        Err(LoginError::Locked(secs)) => Err(err(
            StatusCode::TOO_MANY_REQUESTS,
            format!("too many failed attempts; try again in {} min", (secs + 59) / 60),
        )),
    }
}

async fn logout(State(s): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(token) = auth::cookie_value(&headers, auth::SESSION_COOKIE) {
        s.auth.sessions.revoke(&token);
    }
    let cookie = s.auth.clear_cookie(auth::is_https(&headers));
    ([(header::SET_COOKIE, cookie)], Json(json!({"ok": true}))).into_response()
}

#[derive(Deserialize)]
struct PasswordBody {
    current: String,
    new: String,
}

async fn change_password(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(b): Json<PasswordBody>,
) -> ApiResult<Json<Value>> {
    if p.method == auth::AuthMethod::Open {
        return Err(err(StatusCode::BAD_REQUEST, "authentication is not enabled"));
    }
    if s.auth.users.authenticate(&p.username, &b.current).is_none() {
        return Err(err(StatusCode::FORBIDDEN, "current password is wrong"));
    }
    s.auth.users.update(&p.username, None, Some(&b.new), None).map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    tracing::info!("{} changed their password", p.username);
    Ok(Json(json!({"ok": true})))
}

// ---------------------------------------------------------------------------
// User administration (admin)
// ---------------------------------------------------------------------------

async fn list_users(State(s): State<AppState>) -> Json<Value> {
    Json(json!(s.auth.users.list()))
}

#[derive(Deserialize)]
struct NewUser {
    username: String,
    password: String,
    role: Role,
}

async fn add_user(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(b): Json<NewUser>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let info = s.auth.users.add(b.username.trim(), &b.password, b.role).map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    tracing::info!("{} created user {} ({})", p.username, info.username, info.role);
    Ok((StatusCode::CREATED, Json(json!(info))))
}

#[derive(Deserialize)]
struct UserPatch {
    #[serde(default)]
    role: Option<Role>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    disabled: Option<bool>,
}

async fn update_user(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
    Json(b): Json<UserPatch>,
) -> ApiResult<Json<Value>> {
    let info = s
        .auth
        .users
        .update(&name, b.role, b.password.as_deref(), b.disabled)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    // Role changes, password resets and disabling end existing sessions.
    if b.password.is_some() || b.disabled == Some(true) || b.role.is_some() {
        s.auth.sessions.revoke_user(&name);
    }
    tracing::info!("{} updated user {name}", p.username);
    Ok(Json(json!(info)))
}

async fn delete_user(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
) -> ApiResult<Json<Value>> {
    if name.eq_ignore_ascii_case(&p.username) {
        return Err(err(StatusCode::BAD_REQUEST, "you can't delete your own account"));
    }
    s.auth.users.remove(&name).map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    s.auth.sessions.revoke_user(&name);
    tracing::info!("{} deleted user {name}", p.username);
    Ok(Json(json!({"ok": true})))
}

// ---------------------------------------------------------------------------
// Pipelines & runs
// ---------------------------------------------------------------------------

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
}

async fn list_runs(State(s): State<AppState>, Query(q): Query<RunsQuery>) -> Json<Value> {
    let mut runs = s.engine.list_runs();
    if let Some(p) = q.project.as_deref().filter(|p| !p.is_empty()) {
        runs.retain(|r| r.project_id.as_deref() == Some(p));
    }
    Json(serde_json::to_value(runs).unwrap_or_default())
}

fn normalize(p: &FsPath) -> PathBuf {
    let c = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = c.to_string_lossy().to_string();
    PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s).to_ascii_lowercase())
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
    let run = s.engine.start_run(req)?;
    tracing::info!("{} started run {} ({})", p.username, run.id, run.pipeline_name);
    Ok((StatusCode::CREATED, Json(serde_json::to_value(run).unwrap_or_default())))
}

async fn get_run(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    Ok(Json(serde_json::to_value(s.engine.get_run(&id)?).unwrap_or_default()))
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

/// Read with the prime role, like `GET /projects/{id}/questions` (a project's questions include those of its runs); the path guard alone would let viewers read them.
async fn run_questions(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if p.role < s.opts.prime_role {
        return Err(err(StatusCode::FORBIDDEN, format!("run questions require the {} role", s.opts.prime_role)));
    }
    let scope = s.engine.run_question_scope(&id)?;
    Ok(Json(json!({"questions": projects_api::recent_questions(s.engine.question_views(&scope, Some(&id)))})))
}

async fn run_answer_question(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((id, qid)): Path<(String, String)>,
    Json(b): Json<projects_api::AnswerBody>,
) -> ApiResult<Json<Value>> {
    let scope = run_question_scope_of(&s, &id, &qid)?;
    projects_api::answer_in(&s, &scope, &qid, b, &p.username)
}

async fn run_dismiss_question(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((id, qid)): Path<(String, String)>,
    Json(b): Json<projects_api::DismissBody>,
) -> ApiResult<Json<Value>> {
    let scope = run_question_scope_of(&s, &id, &qid)?;
    projects_api::dismiss_in(&s, &scope, &qid, b, &p.username)
}

/// The scope of a question of this run (the question must belong to the run).
fn run_question_scope_of(s: &AppState, run_id: &str, qid: &str) -> Result<String, ApiError> {
    let scope = s.engine.run_question_scope(run_id)?;
    match s.engine.questions().get(&scope, qid) {
        Some(q) if q.run_id.as_deref() == Some(run_id) => Ok(scope),
        _ => Err(err(StatusCode::NOT_FOUND, format!("run `{run_id}` has no question `{qid}`"))),
    }
}

struct SseState {
    engine: Engine,
    run_id: String,
    rx: tokio::sync::broadcast::Receiver<forge_engine::EventEnvelope>,
    pending: Option<Event>,
}

fn snapshot_event(run: &forge_engine::Run, seq: u64) -> Event {
    Event::default().event("snapshot").data(json!({"seq": seq, "run": run}).to_string())
}

async fn run_events(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let (run, seq, rx) = s.engine.subscribe(&id)?;
    let state = SseState { engine: s.engine.clone(), run_id: id, rx, pending: Some(snapshot_event(&run, seq)) };
    let stream = futures::stream::unfold(state, |mut st| async move {
        if let Some(ev) = st.pending.take() {
            return Some((Ok(ev), st));
        }
        match st.rx.recv().await {
            Ok(env) => {
                let data = serde_json::to_string(&env).unwrap_or_default();
                Some((Ok(Event::default().event("event").data(data)), st))
            }
            Err(RecvError::Lagged(_)) => {
                // The client fell behind: resynchronise with a fresh snapshot.
                let (run, seq, rx) = st.engine.subscribe(&st.run_id).ok()?;
                st.rx = rx;
                Some((Ok(snapshot_event(&run, seq)), st))
            }
            Err(RecvError::Closed) => None,
        }
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

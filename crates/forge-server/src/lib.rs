//! HTTP API for Claude Forge.
//!
//! ```text
//! GET  /api/health                                   (public)
//! GET  /api/auth/me    POST /api/auth/login|logout   (public)
//! POST /api/auth/password {current, new}             (any user)
//! GET/POST /api/auth/tokens  DELETE /api/auth/tokens/{id}       (any user: own API tokens)
//! GET  /api/pipelines   GET /api/pipelines/{name}    (viewer)
//! GET  /api/runs  GET /api/runs/{id}  GET /api/runs/{id}/events (SSE)  GET /api/runs/{id}/logs?execution_id=
//! POST /api/validate {yaml}                          (operator)
//! POST /api/runs {pipeline|yaml, arguments, workspace, label}   (operator; yaml/workspace: see ServerOptions)
//! POST /api/runs/{id}/cancel|pause|resume            (operator)
//! POST /api/runs/{id}/executions/cancel  {execution_id}         (operator)
//! POST /api/runs/{id}/executions/message {execution_id, text}   (operator)
//! GET/POST /api/users   PATCH/DELETE /api/users/{name}          (admin)
//! GET  /api/workspaces/resolve?path=&remote=&branch=            (viewer; folder -> project/worktree)
//! GET  /api/vscode   GET /api/vscode/forge-vscode.vsix           (viewer; the VS Code extension)
//! PUT  /api/runs/{id}/review-policy {policy}                    (operator; the run family's human review policy)
//! GET  /api/reviews?status=   /api/projects/{id}/reviews[/{rid}[/file|diff|document]]   (prime role; human reviews)
//! POST /api/projects/{id}/reviews/{rid}/comments|decision  PATCH/DELETE .../comments/{cid}   (prime role)
//! GET  /api/usage-hold                                          (viewer; the Forge-wide Claude usage hold)
//! POST /api/usage-hold/resume   PUT /api/usage-hold {until, note?}   (prime role; resume now / pause agents until)
//! GET  /api/speech (viewer)   POST /api/speech/transcribe (operator)   /api/speech/settings, /api/speech/models/{name}[/download] (admin)
//! ```

pub mod auth;
pub mod deploy;
mod attachments_api;
mod backlog_api;
mod backlog_tools;
mod error;
mod grants_api;
mod helper_pairing;
mod helper_release;
mod improvements_api;
mod insights_api;
mod knowledge_api;
mod library_api;
mod mcp;
mod overseer_api;
mod pages_api;
mod pins_api;
mod projects_api;
mod questions_api;
mod reviews_api;
mod runs_api;
mod screenshot_api;
mod speech_api;
mod app_api;
mod sessions_api;
mod state;
mod support;
mod triggers_api;
mod usage_api;
mod users_api;
pub mod vscode_api;
mod workspaces_api;

pub(crate) use error::{err, ApiError, ApiResult};
pub(crate) use state::AppState;
use state::start_background;
use auth::{Auth, Identify, Role, CSRF_HEADER};
use axum::extract::{Request, State};
use axum::http::{header, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use forge_engine::chat::ChatManager;
use forge_engine::Engine;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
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
    /// The packaged VS Code extension (`GET /api/vscode/forge-vscode.vsix`); read on each request, so it
    /// need not exist yet. See [`vscode_api`].
    pub vsix_path: Option<PathBuf>,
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
            vsix_path: None,
        }
    }
}

/// Build the app. Creates the project chat manager (needs a Tokio runtime);
/// Prime's MCP endpoint is only wired up by [`serve`], which knows the port.
pub fn router(engine: Engine, auth: Arc<Auth>, opts: ServerOptions) -> Router {
    let chat = ChatManager::new(engine.clone());
    router_with(engine, auth, opts, chat)
}

pub fn router_with(engine: Engine, auth: Arc<Auth>, opts: ServerOptions, chat: Arc<ChatManager>) -> Router {
    let marker_auth = auth.clone();
    let state = AppState::new(engine, auth, opts.clone(), chat);
    start_background(&state);
    let api = Router::new()
        .route("/health", get(health))
        .merge(users_api::routes())
        .merge(attachments_api::routes())
        .merge(runs_api::routes())
        .merge(library_api::routes())
        .merge(projects_api::routes())
        .merge(sessions_api::routes())
        .merge(overseer_api::routes())
        .merge(questions_api::routes())
        .merge(reviews_api::routes())
        .merge(pages_api::routes())
        .merge(knowledge_api::routes())
        .merge(triggers_api::routes())
        .merge(backlog_api::routes())
        .merge(pins_api::routes())
        .merge(improvements_api::routes())
        .merge(workspaces_api::routes())
        .merge(vscode_api::routes())
        .merge(usage_api::routes())
        .merge(screenshot_api::routes())
        .merge(speech_api::routes())
        .merge(app_api::routes())
        .merge(grants_api::routes())
        .layer(axum::middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state.clone());

    // The MCP endpoints (outside /api: own bearer-token auth, loopback only) and the public
    // webhooks (the trigger's secret is the credential).
    let mcp = Router::new()
        .merge(overseer_api::mcp_routes())
        .merge(mcp::routes())
        .merge(triggers_api::hook_routes())
        .with_state(state.clone());

    // Interactive pages: public, authorized by the secret in the URL (see pages_api).
    let page_routes = pages_api::page_routes().with_state(state);

    let mut app = Router::new().nest("/api", api).merge(mcp).merge(page_routes);
    if let Some(dir) = opts.ui_dir.filter(|d| d.join("index.html").is_file()) {
        tracing::info!("serving UI from {}", dir.display());
        let index = dir.join("index.html");
        // A release keeps the VS Code extension in <ui>/vscode/; only the authenticated
        // /api/vscode route hands it out.
        app = app.fallback_service(ServeDir::new(dir).fallback(ServeFile::new(index)));
        app = app.layer(axum::middleware::from_fn(hide_static_vscode));
    }
    let app = app.layer(axum::middleware::from_fn(security_headers));
    let app = if opts.dev_cors { app.layer(CorsLayer::very_permissive()) } else { app };
    // Outermost: sees /api, the UI, /p/, the MCP routes and the webhooks.
    app.layer(axum::middleware::from_fn_with_state(marker_auth, capture_marker))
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
    // App instances never get Forge's own port.
    engine.apps().set_forge_port(local.port());
    // Turns that were in progress when the server last stopped: mark interrupted, re-prompt once.
    chat.recover_interrupted();
    // The local embedding model loads (and downloads on first use) in the background.
    engine.knowledge().start_model();
    if opts.self_deploy {
        tracing::info!("self-deploy enabled (running commit {})", opts.commit);
        deploy::report_last_deploy(&engine, &chat, &opts.commit);
    }
    let apps = engine.apps().clone();
    let server = axum::serve(listener, router_with(engine, auth, opts, chat).into_make_service_with_connect_info::<SocketAddr>());
    tokio::select! {
        r = server => r?,
        _ = tokio::signal::ctrl_c() => {
            // Stop the app instances before exiting (job objects would also end them on Windows).
            let n = tokio::time::timeout(std::time::Duration::from_secs(10), apps.stop_all()).await.unwrap_or(0);
            tracing::info!("shutting down; stopped {n} app instance(s)");
        }
    }
    Ok(())
}

/// 404 for any request whose path would reach `<ui>/vscode/` through the static UI, so the `.vsix`
/// is only handed out by the authenticated `/api/vscode` route.
async fn hide_static_vscode(req: Request, next: Next) -> Response {
    if vscode_api::is_static_vscode_path(req.uri().path()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    next.run(req).await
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
        // Every user manages their own API tokens.
        p if p == "/auth/tokens" || p.starts_with("/auth/tokens/") => Some(Role::Viewer),
        p if p == "/users" || p.starts_with("/users/") => Some(Role::Admin),
        // The overseer checks the prime role itself (it is admin-only by default, even to read).
        p if p == "/overseer" || p.starts_with("/overseer/") => Some(Role::Operator),
        // Access grants (docs/design/access-grants.md): the helper's endpoints authenticate with the pairing key (MAC)
        // in the handler; listing is for operators (decided choice 6); deny, the deny list, user requests and pairing
        // are for admins; revoke (always safe) for operators.
        "/grant-helper/pending" | "/grant-helper/report" => None,
        // The pairing-code flow: the helper's two calls need no login (loopback only; the key is sealed under the
        // helper's secret); confirming is the admin's browser session, like the pairing key.
        "/grant-helper/pair/start" | "/grant-helper/pair/poll" => None,
        "/grant-helper/pairing" | "/grant-helper/pair/confirm" => Some(Role::Admin),
        "/grant-helper" => Some(Role::Operator),
        p if (p == "/grants" || p.starts_with("/grants/")) && matches!(*method, Method::GET | Method::HEAD) => Some(Role::Operator),
        p if p.starts_with("/grants/") && (p.ends_with("/deny") || p == "/grants/denylist/clear") => Some(Role::Admin),
        p if p.starts_with("/projects/") && p.ends_with("/grants") => Some(Role::Admin),
        // Local speech: the settings and the model files are admin-only for every method; `GET /speech` is a viewer's,
        // `POST /speech/transcribe` an operator's (the defaults below).
        p if p == "/speech/settings" || p.starts_with("/speech/models/") => Some(Role::Admin),
        _ if matches!(*method, Method::GET | Method::HEAD) => Some(Role::Viewer),
        // Writes to the shared library and to project pipeline copies change what runs: admins only.
        p if p.starts_with("/library/") || (p.starts_with("/projects/") && p.contains("/pipelines/")) => Some(Role::Admin),
        _ => Some(Role::Operator),
    }
}

/// Authentication + authorization for every /api request.
async fn guard(State(s): State<AppState>, mut req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    // Basic credentials may need a password hash check (a cache miss): not on an async worker.
    // Bearer tokens are a hash lookup and run inline.
    let basic = req.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).is_some_and(auth::is_basic);
    let identity = if basic {
        let (auth, headers) = (s.auth.clone(), req.headers().clone());
        match s.blocking(move || auth.identify(&headers)).await {
            Ok(i) => i,
            Err(e) => return e.into_response(),
        }
    } else {
        s.auth.identify(req.headers())
    };
    if let Identify::Ok(p) = &identity {
        // Screenshots are read-only on every /api path, also those without a role check
        // (docs/screenshots.md).
        if p.method == auth::AuthMethod::Capture && !matches!(method, Method::GET | Method::HEAD) {
            return err(StatusCode::FORBIDDEN, "screenshots are read-only").into_response();
        }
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

/// The outermost layer of the whole app (docs/screenshots.md, "the capture marker"): a request from
/// a screenshot browser (`User-Agent: … ForgeCapture/<nonce>`) must carry the live capture token of
/// that same capture, else 403. So a request that slipped past the browser's interception never
/// reaches a route, and never becomes the open-mode `local` admin.
async fn capture_marker(State(auth): State<Arc<Auth>>, req: Request, next: Next) -> Response {
    if let Some(nonce) = auth::capture_marker(req.headers()) {
        let grant = req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(auth::bearer)
            .filter(|t| t.starts_with(auth::CAPTURE_PREFIX))
            .and_then(|t| auth.captures.lookup(t));
        if !grant.is_some_and(|g| !nonce.is_empty() && g.nonce == nonce) {
            return err(StatusCode::FORBIDDEN, "request from a screenshot browser without its capture token").into_response();
        }
    }
    next.run(req).await
}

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

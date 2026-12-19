//! Interactive pages over HTTP and MCP (see docs/pages.md).
//!
//! * Public, secret-authorized, outside `/api` and session auth (CORS `null`):
//!   `GET /p/{project}/{page}/{secret}` (HTML, sandboxed by CSP),
//!   `…/source`, `…/state`, `…/stream` (SSE), `POST …/events`.
//! * Forge UI (session auth, `/api/projects/{id}/pages…`): list/get/create/…
//! * Agent tools (`create_page`, …) for Prime and per-execution MCP endpoints.

use crate::mcp::ToolOut;
use crate::{err, ApiResult, AppState};
use axum::body::Bytes;
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, patch};
use axum::Router;
use axum::Json;
use crate::attachments_api::{attachment_error, store_upload, UploadQuery, MAX_ATTACHMENT_UPLOAD};
use forge_engine::attachments::{AttachmentError, AttachmentSettings, PageOwner};
use forge_engine::deliveries::{DeliveryNote, DeliveryRec};
use forge_engine::events::{EventSourceKind, ForgeEvent, Target};
use forge_engine::pages::{self, NoticeKind, PageInfo, PageNotice};
use futures::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::net::SocketAddr;
use tokio::sync::broadcast::{error::RecvError, Receiver};

/// Opaque-origin sandbox for the page document (also when opened top-level).
/// `unsafe-eval`: the runtime compiles the page's TSX in the browser.
pub const PAGE_CSP: &str = "sandbox allow-scripts allow-forms allow-popups; default-src 'self' blob: data:; script-src 'self' 'unsafe-eval' blob:; connect-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'";

const PAGE_HTML: &str = include_str!("page.html");

/// Page ids and links are plain data; this is the document the runtime boots in.
fn render_html(title: &str) -> String {
    let esc: String = title.chars().flat_map(|c| match c {
        '&' => "&amp;".chars().collect::<Vec<_>>(),
        '<' => "&lt;".chars().collect(),
        '>' => "&gt;".chars().collect(),
        '"' => "&quot;".chars().collect(),
        c => vec![c],
    }).collect();
    PAGE_HTML.replace("{{title}}", &esc)
}

// ---------------------------------------------------------------------------
// Public endpoints
// ---------------------------------------------------------------------------

/// CORS for the null origin of sandboxed pages (no credentials). Only used by page endpoints.
fn cors(mut res: Response) -> Response {
    let h = res.headers_mut();
    h.insert("access-control-allow-origin", HeaderValue::from_static("null"));
    h.insert(header::VARY, HeaderValue::from_static("Origin"));
    res
}

fn no_store(mut res: Response) -> Response {
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

fn not_found() -> Response {
    cors((StatusCode::NOT_FOUND, Json(json!({"error": "not found"}))).into_response())
}

fn bad(status: StatusCode, msg: impl Into<String>) -> Response {
    cors((status, Json(json!({"error": msg.into()}))).into_response())
}

/// `OPTIONS` preflight of the page endpoints.
pub(crate) async fn page_options() -> Response {
    let mut res = cors(StatusCode::NO_CONTENT.into_response());
    let h = res.headers_mut();
    h.insert("access-control-allow-methods", HeaderValue::from_static("GET, POST, OPTIONS"));
    h.insert("access-control-allow-headers", HeaderValue::from_static("content-type"));
    h.insert("access-control-max-age", HeaderValue::from_static("600"));
    res
}

type PageKey = Path<(String, String, String)>;

fn check(s: &AppState, project: &str, page: &str, secret: &str) -> Option<PageInfo> {
    s.pages.verify(project, page, secret)
}

/// `GET /p/{project}/{page}/{secret}`: the page document.
pub(crate) async fn page_html(State(s): State<AppState>, Path((project, page, secret)): PageKey) -> Response {
    let Some(info) = check(&s, &project, &page, &secret) else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    let mut res = ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], render_html(&info.title)).into_response();
    let h = res.headers_mut();
    h.insert("content-security-policy", HeaderValue::from_static(PAGE_CSP));
    // Defence in depth: a page document never gets the microphone, camera or location (dictation goes through the Forge UI).
    h.insert("permissions-policy", HeaderValue::from_static("microphone=(), camera=(), geolocation=()"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// `GET …/source`
pub(crate) async fn page_source(State(s): State<AppState>, Path((project, page, secret)): PageKey) -> Response {
    let Some(info) = check(&s, &project, &page, &secret) else { return not_found() };
    match s.pages.source(&project, &page, info.current_version) {
        Ok(src) => no_store(cors(Json(json!({"id": info.id, "title": info.title, "version": info.current_version, "targets": info.targets, "source": src})).into_response())),
        Err(e) => bad(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `GET …/state`
pub(crate) async fn page_state(State(s): State<AppState>, Path((project, page, secret)): PageKey) -> Response {
    if check(&s, &project, &page, &secret).is_none() {
        return not_found();
    }
    match s.pages.state(&project, &page) {
        Ok(st) => no_store(cors(Json(st).into_response())),
        Err(e) => bad(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
struct EmitBody {
    r#type: String,
    #[serde(default)]
    data: Value,
    #[serde(default)]
    targets: Option<Vec<Target>>,
    /// Ids of files uploaded through this page (by a signed-in user); delivered to the targets as paths.
    #[serde(default)]
    files: Vec<String>,
}

/// `POST …/events` `{type, data?, targets?, files?}`: a visitor's event.
pub(crate) async fn page_emit(State(s): State<AppState>, Path((project, page, secret)): PageKey, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let Some(info) = check(&s, &project, &page, &secret) else { return not_found() };
    let peer = parts.extensions.get::<axum::extract::ConnectInfo<SocketAddr>>().map(|c| c.0);
    let client = crate::auth::client_ip(&parts.headers, peer).map(|i| i.to_string()).unwrap_or_else(|| "unknown".into());
    if !s.pages.rate_ok(&project, &page, &client) {
        return bad(StatusCode::TOO_MANY_REQUESTS, format!("too many events (max {} per minute)", pages::MAX_EVENTS_PER_MINUTE));
    }
    // Event data is capped at 16 KB; the envelope gets some slack.
    let bytes = match axum::body::to_bytes(body, 64 * 1024).await {
        Ok(b) => b,
        Err(_) => return bad(StatusCode::PAYLOAD_TOO_LARGE, "request body too large"),
    };
    let b: EmitBody = match serde_json::from_slice(&bytes) {
        Ok(b) => b,
        Err(e) => return bad(StatusCode::BAD_REQUEST, format!("invalid body: {e}")),
    };
    let files = if b.files.is_empty() {
        vec![]
    } else {
        let Some(settings) = s.engine.projects().get(&project).map(|p| p.attachments.clone()) else { return not_found() };
        match s.engine.attachments().validate_page_refs(&project, &info.owner(), &b.files, &settings) {
            Ok(f) => f,
            Err(e) => {
                let status = match &e {
                    AttachmentError::Refused(r) if r.is_size() => StatusCode::PAYLOAD_TOO_LARGE,
                    AttachmentError::Refused(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    AttachmentError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
                    _ => StatusCode::BAD_REQUEST,
                };
                return bad(status, e.to_string());
            }
        }
    };
    let ids: Vec<String> = files.iter().map(|f| f.id.clone()).collect();
    match s.pages.emit_with_files(&info, &project, &b.r#type, b.data, b.targets, pages::guest(), files) {
        Ok(ev) => {
            s.engine.attachments().mark_sent(&project, &ids);
            cors((StatusCode::ACCEPTED, Json(json!({"ok": true, "id": ev.id}))).into_response())
        }
        Err(e) => bad(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

/// `GET …/stream`: SSE with `state` (full state), `source` (new version) and
/// `revoked` (the link was regenerated or the page deleted; the stream ends).
pub(crate) async fn page_stream(State(s): State<AppState>, Path((project, page, secret)): PageKey, req: Request) -> Response {
    let Some(info) = check(&s, &project, &page, &secret) else { return not_found() };
    let peer = req.extensions().get::<axum::extract::ConnectInfo<SocketAddr>>().map(|c| c.0);
    let client = crate::auth::client_ip(req.headers(), peer).map(|i| i.to_string()).unwrap_or_else(|| "unknown".into());
    let Some(guard) = ConnGuard::acquire(&s.stream_counts, &project, &page, &client, MAX_STREAMS_PER_PAGE, MAX_STREAMS_PER_IP) else {
        return bad(StatusCode::TOO_MANY_REQUESTS, "too many open connections to this page");
    };
    let first = Event::default().event("hello").data(json!({"version": info.current_version}).to_string());
    cors(page_sse(s, project, page, false, first, Some(guard)).into_response())
}

/// Concurrent public SSE connections allowed per page, and per client IP and page.
const MAX_STREAMS_PER_PAGE: usize = 50;
const MAX_STREAMS_PER_IP: usize = 5;

/// Open public streams per page: the total and per client. Lives in the `AppState`, so every
/// router has its own counts.
pub(crate) type StreamCounts = std::sync::Arc<std::sync::Mutex<HashMap<String, (usize, HashMap<String, usize>)>>>;

/// One open public stream; releases its slot when the stream is dropped.
struct ConnGuard {
    counts: StreamCounts,
    page: String,
    client: String,
}

impl ConnGuard {
    fn acquire(counts: &StreamCounts, project: &str, page: &str, client: &str, max_page: usize, max_ip: usize) -> Option<ConnGuard> {
        let key = format!("{project}/{page}");
        let mut all = counts.lock().unwrap();
        let (total, ips) = all.entry(key.clone()).or_default();
        let mine = ips.entry(client.to_string()).or_default();
        if *total >= max_page || *mine >= max_ip {
            return None;
        }
        *total += 1;
        *mine += 1;
        Some(ConnGuard { counts: counts.clone(), page: key, client: client.to_string() })
    }
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        let mut all = self.counts.lock().unwrap();
        if let Some((total, ips)) = all.get_mut(&self.page) {
            *total = total.saturating_sub(1);
            if let Some(n) = ips.get_mut(&self.client) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    ips.remove(&self.client);
                }
            }
            if *total == 0 {
                all.remove(&self.page);
            }
        }
    }
}

/// `delivery` SSE event: the public fields of one record (ids, type, target, status, times).
fn delivery_event(rec: &DeliveryRec) -> Event {
    Event::default().event("delivery").data(serde_json::to_string(rec).unwrap_or_default())
}

struct PageStream {
    s: AppState,
    project: String,
    page: String,
    rx: Receiver<PageNotice>,
    ev: Option<Receiver<ForgeEvent>>,
    dl: Receiver<DeliveryNote>,
    tick: tokio::time::Interval,
    targets: Vec<Target>,
    agents: String,
    q: VecDeque<Event>,
    /// Public streams end on revoke; the Forge UI's keeps going.
    public: bool,
    done: bool,
    _guard: Option<ConnGuard>,
}

async fn recv_event(ev: &mut Option<Receiver<ForgeEvent>>) -> Result<ForgeEvent, RecvError> {
    match ev {
        Some(r) => r.recv().await,
        None => std::future::pending().await,
    }
}

fn page_sse(s: AppState, project: String, page: String, with_events: bool, first: Event, guard: Option<ConnGuard>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(2));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut st = PageStream {
        rx: s.pages.subscribe(),
        ev: with_events.then(|| s.pages.events().subscribe()),
        dl: s.pages.events().deliveries().subscribe(),
        tick,
        targets: s.pages.get(&project, &page).map(|i| i.targets).unwrap_or_default(),
        agents: String::new(),
        s,
        project,
        page,
        q: VecDeque::from([first]),
        public: !with_events,
        done: false,
        _guard: guard,
    };
    let snapshot = st.activity_snapshot();
    st.q.push_back(snapshot);
    let stream = futures::stream::unfold(st, |mut st| async move {
        loop {
            if let Some(e) = st.q.pop_front() {
                return Some((Ok(e), st));
            }
            if st.done {
                return None;
            }
            tokio::select! {
                n = st.rx.recv() => match n {
                    Ok(n) if n.project == st.project && n.page == st.page => st.on_notice(n.kind),
                    Ok(_) => {}
                    Err(RecvError::Lagged(_)) => {
                        st.on_notice(NoticeKind::State);
                        st.on_notice(NoticeKind::Source);
                    }
                    Err(RecvError::Closed) => st.done = true,
                },
                d = st.dl.recv() => match d {
                    Ok(n) if n.project == st.project && n.page == st.page => st.q.push_back(delivery_event(&n.rec)),
                    Ok(_) => {}
                    Err(RecvError::Lagged(_)) => {
                        let snap = st.activity_snapshot();
                        st.q.push_back(snap);
                    }
                    Err(RecvError::Closed) => {}
                },
                _ = st.tick.tick() => st.poll_agents(),
                e = recv_event(&mut st.ev) => match e {
                    Ok(e) if e.project == st.project && e.source.kind == EventSourceKind::Page && e.source.id.as_deref() == Some(&st.page) => {
                        st.q.push_back(Event::default().event("event").data(serde_json::to_string(&e).unwrap_or_default()));
                    }
                    Ok(_) => {}
                    Err(RecvError::Lagged(_)) => st.q.push_back(Event::default().event("events_lagged").data("{}")),
                    Err(RecvError::Closed) => st.ev = None,
                },
            }
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

impl PageStream {
    /// Busy/idle of the page's targets; an `agents` event only when it changed.
    fn poll_agents(&mut self) {
        // The page's targets can change while the stream is open.
        if let Ok(info) = self.s.pages.get(&self.project, &self.page) {
            self.targets = info.targets;
        }
        let agents = json!({"agents": self.s.chat.target_states(&self.project, &self.targets)}).to_string();
        if agents != self.agents {
            self.q.push_back(Event::default().event("agents").data(agents.clone()));
            self.agents = agents;
        }
    }

    /// Everything the activity header needs at connect time.
    fn activity_snapshot(&mut self) -> Event {
        let agents = json!({"agents": self.s.chat.target_states(&self.project, &self.targets)});
        self.agents = agents.to_string();
        let mut v = agents;
        v["deliveries"] = json!(self.s.pages.events().deliveries().recent(&self.project, &self.page));
        Event::default().event("activity").data(v.to_string())
    }

    fn on_notice(&mut self, kind: NoticeKind) {
        let ev = |name: &str, data: Value| Event::default().event(name).data(data.to_string());
        match kind {
            NoticeKind::State => {
                if let Ok(state) = self.s.pages.state(&self.project, &self.page) {
                    self.q.push_back(ev("state", state));
                }
            }
            NoticeKind::Source => {
                if let Ok(info) = self.s.pages.get(&self.project, &self.page) {
                    self.q.push_back(ev("source", json!({"version": info.current_version, "title": info.title})));
                }
            }
            NoticeKind::Revoked if self.public => {
                self.q.push_back(ev("revoked", json!({})));
                self.done = true;
            }
            NoticeKind::Revoked => self.q.push_back(ev("share", json!({}))),
            NoticeKind::Deleted => {
                self.q.push_back(ev("revoked", json!({"deleted": true})));
                self.done = true;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Forge UI API (/api/projects/{id}/pages…)
// ---------------------------------------------------------------------------

fn page_err(e: anyhow::Error) -> crate::ApiError {
    forge_engine::PageError::from(e).into()
}

fn require_project(s: &AppState, id: &str) -> ApiResult<()> {
    if s.engine.projects().get(id).is_none() {
        return Err(err(StatusCode::NOT_FOUND, format!("project `{id}` not found")));
    }
    Ok(())
}

fn summary(info: &PageInfo, project: &str, last_event: Option<chrono::DateTime<chrono::Utc>>) -> Value {
    json!({
        "id": info.id, "title": info.title, "current_version": info.current_version, "targets": info.targets,
        "created_by": info.created_by, "created_at": info.created_at, "updated_at": info.updated_at,
        "share_path": info.share_path(project), "last_event": last_event,
    })
}

/// The share secret authorizes sending events to the page's targets (Prime by default),
/// so the API only reveals it to users who may manage pages: the same role as rename/delete
/// (operator, see `required_role`). Guests use the link; viewers just don't get to read it.
fn strip_share_unless_manager(v: &mut Value, p: &crate::auth::Principal) {
    if p.role < crate::auth::Role::Operator {
        if let Some(o) = v.as_object_mut() {
            o.remove("share_path");
            // File names can be personal.
            o.remove("attachments");
            o.remove("attachment_limits");
        }
    }
}

pub(crate) async fn list_pages(State(s): State<AppState>, axum::Extension(p): axum::Extension<crate::auth::Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require_project(&s, &id)?;
    let last = s.pages.last_events(&id);
    let mut pages: Vec<Value> = s.pages.list(&id).iter().map(|pg| summary(pg, &id, last.get(&pg.id).copied())).collect();
    pages.iter_mut().for_each(|v| strip_share_unless_manager(v, &p));
    Ok(Json(json!({"pages": pages})))
}

fn full(s: &AppState, project: &str, page: &str) -> ApiResult<Value> {
    let (info, source) = s.pages.current_source(project, page).map_err(page_err)?;
    let last = s.pages.last_events(project);
    let mut v = summary(&info, project, last.get(page).copied());
    v["source"] = json!(source);
    v["state"] = s.pages.state(project, page).map_err(page_err)?;
    v["versions"] = json!(s.pages.versions(project, page).map_err(page_err)?);
    let owner = info.owner();
    v["attachments"] = json!(page_files_json(s, project, &owner));
    if let Some(pr) = s.engine.projects().get(project) {
        v["attachment_limits"] = attachment_limits(s, project, &pr.attachments, &owner);
    }
    Ok(v)
}

pub(crate) async fn get_page(State(s): State<AppState>, axum::Extension(p): axum::Extension<crate::auth::Principal>, Path((id, page)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    require_project(&s, &id)?;
    let mut v = full(&s, &id, &page)?;
    strip_share_unless_manager(&mut v, &p);
    Ok(Json(v))
}

#[derive(Deserialize)]
pub(crate) struct NewPage {
    id: String,
    title: String,
    source: String,
    #[serde(default)]
    targets: Option<Vec<Target>>,
}

pub(crate) async fn create_page(
    State(s): State<AppState>,
    axum::Extension(p): axum::Extension<crate::auth::Principal>,
    Path(id): Path<String>,
    Json(b): Json<NewPage>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    require_project(&s, &id)?;
    s.pages.create(&id, &b.id, &b.title, &b.source, b.targets, &p.username).map_err(page_err)?;
    s.pages.sweep_orphan_files(s.engine.attachments(), &id);
    Ok((StatusCode::CREATED, Json(full(&s, &id, &b.id)?)))
}

pub(crate) async fn delete_page(State(s): State<AppState>, Path((id, page)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    require_project(&s, &id)?;
    let (e, sc, pg) = (s.clone(), id.clone(), page.clone());
    let (removed, failed) = s.blocking(move || delete_page_with_files(&e, &sc, &pg)).await?.map_err(page_err)?;
    Ok(Json(delete_json(removed, failed)))
}

#[derive(Deserialize)]
pub(crate) struct RenameBody {
    title: String,
}

/// `PATCH /api/projects/{id}/pages/{page}` `{title}`: rename (title only; the id and share link stay).
/// Role: operator, like every non-GET `/api` endpoint (see `required_role`).
pub(crate) async fn rename_page(State(s): State<AppState>, Path((id, page)): Path<(String, String)>, Json(b): Json<RenameBody>) -> ApiResult<Json<Value>> {
    require_project(&s, &id)?;
    s.pages.rename(&id, &page, &b.title).map_err(page_err)?;
    Ok(Json(full(&s, &id, &page)?))
}

#[derive(Deserialize)]
pub(crate) struct SourceBody {
    source: String,
    #[serde(default)]
    title: Option<String>,
}

pub(crate) async fn put_source(State(s): State<AppState>, Path((id, page)): Path<(String, String)>, Json(b): Json<SourceBody>) -> ApiResult<Json<Value>> {
    require_project(&s, &id)?;
    s.pages.update_source(&id, &page, &b.source, b.title.as_deref()).map_err(page_err)?;
    Ok(Json(full(&s, &id, &page)?))
}

#[derive(Deserialize)]
pub(crate) struct RollbackBody {
    version: u32,
}

pub(crate) async fn rollback_page(State(s): State<AppState>, Path((id, page)): Path<(String, String)>, Json(b): Json<RollbackBody>) -> ApiResult<Json<Value>> {
    require_project(&s, &id)?;
    s.pages.rollback(&id, &page, b.version).map_err(page_err)?;
    Ok(Json(full(&s, &id, &page)?))
}

pub(crate) async fn page_version(State(s): State<AppState>, Path((id, page, v)): Path<(String, String, u32)>) -> ApiResult<Json<Value>> {
    require_project(&s, &id)?;
    let src = s.pages.source(&id, &page, v).map_err(page_err)?;
    Ok(Json(json!({"version": v, "source": src})))
}

pub(crate) async fn regenerate_share(State(s): State<AppState>, Path((id, page)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    require_project(&s, &id)?;
    s.pages.regenerate_secret(&id, &page).map_err(page_err)?;
    Ok(Json(full(&s, &id, &page)?))
}

pub(crate) async fn patch_state_api(State(s): State<AppState>, Path((id, page)): Path<(String, String)>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    require_project(&s, &id)?;
    let ops = pages::parse_ops(b.get("ops").unwrap_or(&Value::Null)).map_err(page_err)?;
    let st = s.pages.patch_state(&id, &page, &ops).map_err(page_err)?;
    Ok(Json(st))
}

pub(crate) async fn page_events_api(State(s): State<AppState>, Path((id, page)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    require_project(&s, &id)?;
    s.pages.get(&id, &page).map_err(page_err)?;
    Ok(Json(json!({"events": s.pages.page_events(&id, &page, 50)})))
}

/// `GET /api/projects/{id}/pages/{page}/stream`: `state`, `source`, `share`, `event`, `revoked`.
pub(crate) async fn stream_api(State(s): State<AppState>, Path((id, page)): Path<(String, String)>) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    require_project(&s, &id)?;
    s.pages.get(&id, &page).map_err(page_err)?;
    Ok(page_sse(s, id, page, true, Event::default().event("hello").data("{}"), None))
}


// ---------------------------------------------------------------------------
// Page attachments (docs/design/page-uploads.md)
// ---------------------------------------------------------------------------

/// What a page may still upload: the per-file and per-message limits and what is left of the
/// page's and the project's quota.
fn attachment_limits(s: &AppState, project: &str, settings: &AttachmentSettings, owner: &PageOwner) -> Value {
    let store = s.engine.attachments();
    let (files, bytes) = store.page_usage(project, owner);
    let project_left = settings.max_project_bytes().saturating_sub(store.total_bytes(project));
    json!({
        "max_file_bytes": settings.max_file_bytes(),
        "max_files_per_message": settings.max_files_per_message,
        "max_message_bytes": settings.max_message_bytes(),
        "remaining_files": settings.max_files_per_page.saturating_sub(files),
        "remaining_bytes": settings.max_page_bytes().saturating_sub(bytes).min(project_left),
    })
}

/// A page file as the page and the details list show it (never a path).
fn page_file_json(a: &forge_engine::attachments::Attachment) -> Value {
    json!({
        "id": a.id, "name": a.name, "size": a.size, "media_type": a.media_type, "kind": a.kind,
        "uploaded_by": a.uploaded_by, "uploaded_at": a.uploaded_at, "sent": a.sent_at.is_some(),
    })
}

fn page_files_json(s: &AppState, project: &str, owner: &PageOwner) -> Vec<Value> {
    let store = s.engine.attachments();
    store.sweep_unsent(project, chrono::Duration::hours(forge_engine::attachments::UNSENT_TTL_HOURS));
    store.page_files(project, owner).iter().map(page_file_json).collect()
}

/// Project settings and page owner of an upload or delete (404s for unknown ones).
fn page_scope(s: &AppState, id: &str, page: &str) -> ApiResult<(AttachmentSettings, bool, PageOwner)> {
    let project = s.engine.projects().get(id).ok_or_else(|| err(StatusCode::NOT_FOUND, format!("project `{id}` not found")))?;
    let info = s.pages.get(id, page).map_err(page_err)?;
    Ok((project.attachments.clone(), project.archived_at.is_some(), info.owner()))
}

/// `POST /api/projects/{id}/pages/{page}/attachments?name=…` (raw body): upload a file through a
/// page. Operator (the role pages need for interaction); the page's own count, size and rate
/// limits apply on top of the project's.
pub(crate) async fn upload_page_file(
    State(s): State<AppState>,
    axum::Extension(p): axum::Extension<crate::auth::Principal>,
    Path((id, page)): Path<(String, String)>,
    Query(q): Query<UploadQuery>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let (settings, archived, owner) = page_scope(&s, &id, &page)?;
    if archived {
        return Err(err(StatusCode::CONFLICT, "the project is archived"));
    }
    if !s.pages.upload_rate_ok(&id, &page, &p.username) {
        return Err(err(StatusCode::TOO_MANY_REQUESTS, format!("too many uploads (max {} per minute)", pages::MAX_UPLOADS_PER_MINUTE)));
    }
    s.engine.attachments().sweep_unsent(&id, chrono::Duration::hours(forge_engine::attachments::UNSENT_TTL_HOURS));
    let a = store_upload(&s, &p, (id.clone(), settings.clone(), archived), Some(owner.clone()), q, body).await?;
    let limits = attachment_limits(&s, &id, &settings, &owner);
    Ok((StatusCode::CREATED, Json(json!({"file": page_file_json(&a), "limits": limits}))))
}

#[derive(Deserialize)]
pub(crate) struct DeleteFileQuery {
    #[serde(default)]
    force: Option<String>,
}

/// `DELETE /api/projects/{id}/pages/{page}/attachments/{att}[?force=1]`: delete one file this page
/// owns. A file already delivered to an agent needs `force` (409 otherwise).
pub(crate) async fn delete_page_file(
    State(s): State<AppState>,
    axum::Extension(p): axum::Extension<crate::auth::Principal>,
    Path((id, page, att)): Path<(String, String, String)>,
    Query(q): Query<DeleteFileQuery>,
) -> ApiResult<Json<Value>> {
    let (settings, _, owner) = page_scope(&s, &id, &page)?;
    let force = q.force.as_deref().is_some_and(|v| v == "1" || v == "true");
    let (e, sc, o) = (s.engine.clone(), id.clone(), owner.clone());
    let gone = s.blocking(move || e.attachments().delete_page_file(&sc, &o, &att, force)).await?.map_err(attachment_error)?;
    tracing::info!(project = id, page, id = %gone.id, "{} deleted a page attachment", p.username);
    Ok(Json(json!({"ok": true, "limits": attachment_limits(&s, &id, &settings, &owner)})))
}

/// Delete a page and the files it owns. Returns `(removed, failed)` files; files still held open
/// are removed by a later orphan sweep (they never attach to a new page with the same id).
fn delete_page_with_files(s: &AppState, project: &str, page: &str) -> anyhow::Result<(usize, usize)> {
    let owner = s.pages.get(project, page)?.owner();
    s.pages.delete(project, page)?;
    let store = s.engine.attachments();
    let (removed, failed) = store.delete_page_files(project, &owner);
    if failed > 0 {
        s.pages.sweep_orphan_files(store, project);
    }
    Ok((removed, failed))
}

fn delete_json(removed: usize, failed: usize) -> Value {
    let mut v = json!({"ok": true, "removed_files": removed});
    if failed > 0 {
        v["warning"] = json!(format!("{failed} attached file(s) are still in use and will be removed later"));
    }
    v
}

// ---------------------------------------------------------------------------
// Agent tools
// ---------------------------------------------------------------------------

pub(crate) fn tool_defs() -> Vec<Value> {
    let t = |name: &str, d: &str, props: Value, req: &[&str]| json!({"name": name, "description": d, "inputSchema": {"type": "object", "properties": props, "required": req}});
    let id = json!({"type": "string", "description": "page id (slug: lowercase letters, digits, - _)"});
    vec![
        t(
            "create_page",
            "Create an interactive React page pinned to this project, with its own secret share link (anyone with the link can open it). `source` is a TSX module `export default function Page() {…}` that may import only `react` and `forge` (`useForgeState`, `emit`, `Ask`, `Button`, and for file/image uploads `AttachBox`, `useAttachments`, `attach`; for voice dictation inside Forge `Dictate`, `useSpeech`, or `dictate` on `Ask`/`AttachBox`: the page only gets text, never audio; for editable diagrams `Diagram` with `path`: draw it by setting a `forge.diagram` v1 JSON doc or the text form like `web --> api` in the page state, see docs/pages.md). Uploaded files reach you as `[file-N]` paths in the event, framed as untrusted data (docs/pages.md). Events from the page are sent to `targets` (default: you). See the Pages section of your instructions / docs/pages.md.",
            json!({"id": id, "title": {"type": "string"}, "source": {"type": "string", "description": "TSX source (max 256 KB)"}, "targets": {"type": "array", "items": {"type": "string"}, "description": "who may receive the page's events: `prime`, `worker:<name>`, `worker:<name>@<worktree>` (default [`prime`])"}}),
            &["id", "title", "source"],
        ),
        t("update_page_source", "Replace a page's source with a new version. Open viewers hot-reload at once; the shared state is kept.", json!({"id": id, "source": {"type": "string"}, "title": {"type": "string", "description": "optional new title"}}), &["id", "source"]),
        t(
            "patch_page_state",
            "Change a page's shared state live (applied atomically, broadcast to every viewer at once). ops: set (value at path), merge (deep-merge an object), append (push onto an array), remove (delete key/index), test (fail the whole patch unless the value at path equals `value`: put it before a `set` to avoid overwriting a concurrent change). Paths are dotted (`answers.q1`, `items.0.done`); empty path = root. E.g. answer a `page.question` {id:\"q1\"} with {op:\"set\", path:\"answers.q1\", value:\"…\"}.",
            json!({"id": id, "ops": {"type": "array", "items": {"type": "object", "properties": {"op": {"type": "string", "enum": ["set", "merge", "append", "remove", "test"]}, "path": {"type": "string"}, "value": {}}, "required": ["op"]}}}),
            &["id", "ops"],
        ),
        t("get_page", "Get a page: source, version, shared state, targets and share path.", json!({"id": id}), &["id"]),
        t("list_pages", "List this project's pages (id, title, version, last event time).", json!({}), &[]),
        t("page_events", "Recent events of a page (clicks, questions, errors reported by the viewer as `page.error`), oldest first.", json!({"id": id, "limit": {"type": "integer", "description": "default 20, max 100"}}), &["id"]),
        t("rollback_page", "Make an older version the current one (creates a new version copying it).", json!({"id": id, "version": {"type": "integer"}}), &["id", "version"]),
        t("delete_page", "Delete a page, its versions and state. Open links stop working.", json!({"id": id}), &["id"]),
        t("share_page", "The page's share link path. `regenerate: true` makes a new secret and revokes every old link.", json!({"id": id, "regenerate": {"type": "boolean"}}), &["id"]),
    ]
}

/// The page tools.
pub(crate) struct PageTools;

impl crate::mcp::ToolSet for PageTools {
    fn defs(&self) -> Vec<Value> {
        tool_defs()
    }
}

fn req<'a>(a: &'a Value, k: &str) -> Result<&'a str, String> {
    a.get(k).and_then(Value::as_str).ok_or_else(|| format!("missing string argument `{k}`"))
}

fn share_note(project: &str, info: &PageInfo) -> Value {
    json!({
        "share_path": info.share_path(project),
        "share_hint": "open it below Forge's base URL, e.g. https://<host>/forge/<share_path> (http://127.0.0.1:<port>/<share_path> locally); it is also shown in the project's Pages panel",
    })
}

/// Run a page tool; `None` when `name` is not one. `who` labels the creator (`prime`, `agent`).
pub(crate) fn call(s: &AppState, project: &str, who: &str, name: &str, a: &Value) -> Option<ToolOut> {
    if !crate::mcp::ToolSet::handles(&PageTools, name) {
        return None;
    }
    Some(call_inner(s, project, who, name, a).map_err(|e| format!("{e:#}")))
}

fn call_inner(s: &AppState, project: &str, who: &str, name: &str, a: &Value) -> anyhow::Result<Value> {
    let p = &s.pages;
    let to_err = |e: String| anyhow::anyhow!(e);
    match name {
        "create_page" => {
            let targets = match a.get("targets") {
                None | Some(Value::Null) => None,
                Some(v) => Some(serde_json::from_value::<Vec<Target>>(v.clone()).map_err(|e| anyhow::anyhow!("invalid `targets`: {e}"))?),
            };
            let info = p.create(project, req(a, "id").map_err(to_err)?, req(a, "title").map_err(to_err)?, req(a, "source").map_err(to_err)?, targets, who)?;
            p.sweep_orphan_files(s.engine.attachments(), project);
            let mut v = json!({"id": info.id, "version": info.current_version, "targets": info.targets});
            v.as_object_mut().unwrap().extend(share_note(project, &info).as_object().unwrap().clone());
            Ok(v)
        }
        "update_page_source" => {
            let id = req(a, "id").map_err(to_err)?;
            let info = p.update_source(project, id, req(a, "source").map_err(to_err)?, a.get("title").and_then(Value::as_str))?;
            Ok(json!({"id": id, "version": info.current_version, "note": "viewers reload live; watch for `page.error` events (page_events) if the source fails to compile or crashes"}))
        }
        "patch_page_state" => {
            let id = req(a, "id").map_err(to_err)?;
            let ops = pages::parse_ops(a.get("ops").unwrap_or(&Value::Null))?;
            Ok(json!({"id": id, "state": p.patch_state(project, id, &ops)?}))
        }
        "get_page" => {
            let id = req(a, "id").map_err(to_err)?;
            let (info, source) = p.current_source(project, id)?;
            let mut v = json!({"id": info.id, "title": info.title, "version": info.current_version, "targets": info.targets, "source": source, "state": p.state(project, id)?, "versions": p.versions(project, id)?.len(), "attachments": page_files_json(s, project, &info.owner())});
            v.as_object_mut().unwrap().extend(share_note(project, &info).as_object().unwrap().clone());
            Ok(v)
        }
        "list_pages" => {
            let last = p.last_events(project);
            let list: Vec<Value> = p.list(project).iter().map(|i| json!({"id": i.id, "title": i.title, "version": i.current_version, "targets": i.targets, "updated_at": i.updated_at, "last_event": last.get(&i.id)})).collect();
            Ok(json!({"pages": list}))
        }
        "page_events" => {
            let id = req(a, "id").map_err(to_err)?;
            p.get(project, id)?;
            let limit = a.get("limit").and_then(Value::as_u64).unwrap_or(20).clamp(1, 100) as usize;
            Ok(json!({"events": p.page_events(project, id, limit)}))
        }
        "rollback_page" => {
            let id = req(a, "id").map_err(to_err)?;
            let v = a.get("version").and_then(Value::as_u64).ok_or_else(|| anyhow::anyhow!("missing integer argument `version`"))?;
            let info = p.rollback(project, id, v as u32)?;
            Ok(json!({"id": id, "version": info.current_version, "restored_from": v}))
        }
        "delete_page" => {
            let id = req(a, "id").map_err(to_err)?;
            let (removed, failed) = delete_page_with_files(s, project, id)?;
            let mut v = delete_json(removed, failed);
            v["deleted"] = json!(id);
            Ok(v)
        }
        "share_page" => {
            let id = req(a, "id").map_err(to_err)?;
            let regen = a.get("regenerate").and_then(Value::as_bool).unwrap_or(false);
            let info = if regen { p.regenerate_secret(project, id)? } else { p.get(project, id)? };
            let mut v = json!({"id": id, "regenerated": regen});
            v.as_object_mut().unwrap().extend(share_note(project, &info).as_object().unwrap().clone());
            Ok(v)
        }
        _ => unreachable!(),
    }
}


/// The `/api` routes of this module.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/projects/{id}/pages", get(list_pages).post(create_page))
        .route("/projects/{id}/pages/{page}", get(get_page).delete(delete_page).patch(rename_page))
        .route("/projects/{id}/pages/{page}/source", axum::routing::put(put_source))
        .route("/projects/{id}/pages/{page}/versions/{v}", get(page_version))
        .route("/projects/{id}/pages/{page}/rollback", post(rollback_page))
        .route("/projects/{id}/pages/{page}/share/regenerate", post(regenerate_share))
        .route("/projects/{id}/pages/{page}/state", patch(patch_state_api))
        .route("/projects/{id}/pages/{page}/events", get(page_events_api))
        .route("/projects/{id}/pages/{page}/stream", get(stream_api))
        .route("/projects/{id}/pages/{page}/attachments", post(upload_page_file).layer(axum::extract::DefaultBodyLimit::max(MAX_ATTACHMENT_UPLOAD)))
        .route("/projects/{id}/pages/{page}/attachments/{att}", axum::routing::delete(delete_page_file))
}

#[cfg(test)]
#[path = "pages_tests.rs"]
mod tests;

/// The public page routes, authorized by the secret in the URL.
pub(crate) fn page_routes() -> Router<AppState> {
    Router::new()
        .route("/p/{project}/{page}/{secret}", get(page_html))
        .route("/p/{project}/{page}/{secret}/source", get(page_source).options(page_options))
        .route("/p/{project}/{page}/{secret}/state", get(page_state).options(page_options))
        .route("/p/{project}/{page}/{secret}/stream", get(page_stream).options(page_options))
        .route("/p/{project}/{page}/{secret}/events", post(page_emit).options(page_options))
}

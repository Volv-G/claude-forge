//! The overseer (see docs/overseer.md): `/api/overseer/...` for the home page and
//! `POST /mcp/overseer`, the overseer agent's own MCP endpoint (loopback only,
//! bearer token, like Prime's).

use crate::auth::Principal;
use crate::mcp::rpc::{self, BatchMode};
use crate::mcp::{self, ToolOut};
use crate::support::{bearer_token, chat_images, opt_str, req_str, require, tool, Need};
use crate::projects_api::{self as pa};
use crate::{err, ApiResult, AppState};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use axum::{Extension, Json};
use forge_engine::chat::{ChatEvent, Delivery, OVERSEER_ID};
use forge_engine::engine::QuestionView;
use forge_engine::overseer::OverseerChange;
use forge_engine::questions::{QuestionStatus, OVERSEER_SCOPE};
use futures::Stream;
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::convert::Infallible;
use tokio::sync::broadcast::error::RecvError;

/// Open questions the user has to act on: all projects (except those the overseer still decides on) and the overseer's own.
fn user_questions(s: &AppState) -> Vec<QuestionView> {
    let mut scopes: Vec<String> = s.engine.projects().list().into_iter().map(|p| p.id).collect();
    scopes.push(OVERSEER_SCOPE.to_string());
    scopes
        .iter()
        .flat_map(|sc| s.engine.question_views(sc, None))
        .filter(|v| v.question.status == QuestionStatus::Open && !v.question.with_overseer())
        .collect()
}

fn snapshot_json(s: &AppState) -> ApiResult<Value> {
    let (seq, entries, status, _rx) = s.chat.subscribe(OVERSEER_ID).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(json!({
        "seq": seq, "entries": entries, "status": status,
        "prime": s.chat.primes().get(OVERSEER_ID).map(|p| json!({"model": p.model, "effort": p.effort})),
        "projects": s.overseer.cards(), "questions": user_questions(s), "available": s.overseer.available(),
    }))
}

pub(crate) async fn get_overseer(State(s): State<AppState>, Extension(p): Extension<Principal>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "the overseer requires")?;
    Ok(Json(snapshot_json(&s)?))
}

pub(crate) async fn post_chat(State(s): State<AppState>, Extension(p): Extension<Principal>, Json(b): Json<pa::ChatBody>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "the overseer requires")?;
    let images = chat_images(b.images)?;
    let msg = forge_engine::chat::SendUser { text: b.text, author: p.username.clone(), images, files: crate::support::chat_files(b.files), ..Default::default() };
    let delivery = s.chat.send_user_with(OVERSEER_ID, msg).map_err(|e| err(StatusCode::CONFLICT, format!("{e:#}")))?.delivery;
    Ok(Json(json!({"ok": true, "queued": delivery == Delivery::Queued, "steered": delivery == Delivery::Steered})))
}

pub(crate) async fn stop_chat(State(s): State<AppState>, Extension(p): Extension<Principal>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "the overseer requires")?;
    s.chat.stop(OVERSEER_ID, &p.username).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({"ok": true})))
}

pub(crate) async fn reset_chat(State(s): State<AppState>, Extension(p): Extension<Principal>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "the overseer requires")?;
    s.chat.reset(OVERSEER_ID, &p.username)?;
    Ok(Json(json!({"ok": true})))
}

/// `POST /overseer/chat/compact` (admin): compact the overseer's session.
pub(crate) async fn compact_chat(State(s): State<AppState>, Extension(p): Extension<Principal>, body: Bytes) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "the overseer requires")?;
    let instructions = pa::parse_compact_body(&body)?;
    s.chat.compact(OVERSEER_ID, instructions.as_deref(), &p.username).map_err(|e| err(StatusCode::CONFLICT, format!("{e:#}")))?;
    Ok(Json(json!({"ok": true})))
}

pub(crate) async fn upload_image(State(s): State<AppState>, Extension(p): Extension<Principal>, body: Bytes) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "the overseer requires")?;
    if body.len() > forge_engine::chat::MAX_IMAGE_BYTES {
        return Err(err(StatusCode::PAYLOAD_TOO_LARGE, format!("the image is larger than {} MB", forge_engine::chat::MAX_IMAGE_BYTES / (1024 * 1024))));
    }
    let (file, media_type) = s.chat.save_image(OVERSEER_ID, &body).map_err(|e| err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    let url = format!("api/overseer/chat/images/{file}");
    Ok(Json(json!({"file": file, "media_type": media_type, "url": url})))
}

pub(crate) async fn get_image(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(file): Path<String>) -> ApiResult<Response> {
    require(&s, &p, Need::Prime, "the overseer requires")?;
    let media = forge_engine::chat::valid_image_file(&file).ok_or_else(|| err(StatusCode::NOT_FOUND, "image not found"))?;
    let path = s.chat.image_path(OVERSEER_ID, &file);
    let bytes = s.blocking(move || std::fs::read(path)).await?.map_err(|_| err(StatusCode::NOT_FOUND, "image not found"))?;
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, media), (header::X_CONTENT_TYPE_OPTIONS, "nosniff"), (header::CACHE_CONTROL, "private, max-age=31536000, immutable")],
        bytes,
    )
        .into_response())
}

pub(crate) async fn pause_project(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "the overseer requires")?;
    s.overseer.set_paused(&id, true, false, &p.username).map_err(|e| err(StatusCode::NOT_FOUND, format!("{e:#}")))?;
    Ok(Json(json!({"ok": true})))
}

pub(crate) async fn resume_project(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "the overseer requires")?;
    s.overseer.set_paused(&id, false, false, &p.username).map_err(|e| err(StatusCode::NOT_FOUND, format!("{e:#}")))?;
    Ok(Json(json!({"ok": true})))
}

struct Stream1 {
    s: AppState,
    chat_rx: tokio::sync::broadcast::Receiver<ChatEvent>,
    hub_rx: tokio::sync::broadcast::Receiver<OverseerChange>,
    out: VecDeque<Event>,
    dirty: HashSet<String>,
}

fn ev(name: &str, data: Value) -> Event {
    Event::default().event(name).data(data.to_string())
}

/// Live stream of the overseer page: the overseer chat's events plus the changed project cards and questions.
pub(crate) async fn events(State(s): State<AppState>, Extension(p): Extension<Principal>) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    require(&s, &p, Need::Prime, "the overseer requires")?;
    let (_, _, _, chat_rx) = s.chat.subscribe(OVERSEER_ID).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let hub_rx = s.overseer.subscribe();
    let first = ev("snapshot", snapshot_json(&s)?);
    let st = Stream1 { s, chat_rx, hub_rx, out: VecDeque::from([first]), dirty: HashSet::new() };
    let stream = futures::stream::unfold(st, |mut st| async move {
        loop {
            if let Some(e) = st.out.pop_front() {
                return Some((Ok(e), st));
            }
            let debounce = async {
                if st.dirty.is_empty() {
                    std::future::pending::<()>().await
                } else {
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await
                }
            };
            tokio::select! {
                r = st.chat_rx.recv() => match r {
                    Ok(e) => st.out.push_back(ev("event", serde_json::to_value(&e).unwrap_or_default())),
                    Err(RecvError::Lagged(_)) => {
                        if let Ok(snap) = snapshot_json(&st.s) {
                            if let Ok((_, _, _, rx)) = st.s.chat.subscribe(OVERSEER_ID) {
                                st.chat_rx = rx;
                            }
                            st.out.push_back(ev("snapshot", snap));
                        }
                    }
                    Err(RecvError::Closed) => return None,
                },
                r = st.hub_rx.recv() => match r {
                    Ok(OverseerChange::Project(id)) => {
                        st.dirty.insert(id);
                    }
                    Ok(OverseerChange::Question(q)) => {
                        if !q.with_overseer() || q.status != QuestionStatus::Open {
                            st.out.push_back(ev("question", json!({"question": q})));
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        if let Ok(snap) = snapshot_json(&st.s) {
                            st.out.push_back(ev("snapshot", snap));
                        }
                    }
                    Err(RecvError::Closed) => return None,
                },
                _ = debounce => {
                    for id in std::mem::take(&mut st.dirty) {
                        match st.s.overseer.card(&id) {
                            Some(card) => st.out.push_back(ev("project", json!({"id": id, "card": card}))),
                            None => st.out.push_back(ev("project", json!({"id": id, "card": null}))),
                        }
                    }
                }
            }
        }
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

// ---------------------------------------------------------------------------
// MCP endpoint
// ---------------------------------------------------------------------------

/// The overseer's MCP endpoint.
pub(crate) fn mcp_routes() -> Router<AppState> {
    Router::new().route("/mcp/overseer", post(mcp_post).get(mcp::mcp_get))
}

pub(crate) async fn mcp_post(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(r) = rpc::refuse_proxied(&headers) {
        return r;
    }
    let token = bearer_token(&headers);
    if !s.chat.verify_token(OVERSEER_ID, token) {
        return (StatusCode::UNAUTHORIZED, "invalid MCP token").into_response();
    }
    rpc::serve(&OverseerHost { s }, &body, BatchMode::Unwrap).await
}

/// The tools of the overseer agent.
struct OverseerHost {
    s: AppState,
}

impl rpc::ToolHost for OverseerHost {
    fn server_name(&self) -> &'static str {
        "forge-overseer"
    }

    fn instructions(&self) -> &'static str {
        "Claude Forge overseer: see, dispatch work to and control projects and their Primes; triage the questions projects ask."
    }

    fn tools(&self) -> Vec<Value> {
        overseer_surface_with(self.s.grant_helper.paired()).defs()
    }

    async fn call(&self, name: &str, args: &Value) -> ToolOut {
        call(&self.s, name, args).await
    }
}

/// The overseer's own tools.
struct OverseerTools;

impl crate::mcp::ToolSet for OverseerTools {
    fn defs(&self) -> Vec<Value> {
        own_tool_defs()
    }
}

/// The tools of the overseer's endpoint.
#[cfg(test)]
pub(crate) fn overseer_surface() -> crate::mcp::Surface {
    overseer_surface_with(false)
}

/// The overseer's tools; the access-grant tools only while a grant helper is paired.
pub(crate) fn overseer_surface_with(grants: bool) -> crate::mcp::Surface {
    crate::mcp::Surface::new(vec![
        Box::new(OverseerTools),
        Box::new(mcp::QuestionTools),
        Box::new(crate::pins_api::PinTools { overseer: true }),
        Box::new(crate::backlog_tools::BacklogTools { overseer: true }),
        Box::new(crate::insights_api::ImprovementReadTools { overseer: true }),
        Box::new(crate::screenshot_api::ScreenshotTools { overseer: true }),
        Box::new(crate::grants_api::GrantTools { enabled: grants, exec: false }),
    ])
}

#[cfg(test)]
pub(crate) fn tool_defs() -> Vec<Value> {
    overseer_surface().defs()
}

fn own_tool_defs() -> Vec<Value> {
    let st = |d: &str| json!({"type": "string", "description": d});
    let id = || json!({"id": st("project id (see list_projects)")});
    let tools = vec![
        tool("list_projects", "List all projects: id, name, description, workspace, archived/paused, Prime state (idle/working/queued), model, can_edit, the project's status line, active runs, open questions, last activity and spend (today/week/total, information only).", json!({"include_archived": {"type": "boolean", "description": "default false"}}), &[]),
        tool("project_status", "Details of one project: its card plus the recent chat (Prime's last replies, notices, messages), runs, open questions, roles (each with its workers, one per place: main workspace or a worktree) and worktrees.", json!({"id": st("project id"), "recent": {"type": "integer", "description": "how many recent chat entries (default 12, max 50)"}}), &["id"]),
        tool(
            "send_to_project",
            "Send a message to a project's Prime. It lands in the project's chat as a message from `overseer` (steered into a running turn if Prime is busy). Prime's reply and run results come back to you as messages.",
            json!({"id": st("project id"), "message": st("the task / message for Prime, with the context it needs"), "images": {"type": "array", "items": {"type": "string"}, "description": "image files from this chat (the user's uploads), attached as [image-1], [image-2]…"}}),
            &["id", "message"],
        ),
        crate::sessions_api::list_sessions_def(),
        tool("stop_prime", "Stop a project's current Prime turn (queued messages are dropped).", json!({"id": st("project id")}), &["id"]),
        tool("reset_prime", "Start a new conversation for a project's Prime (it forgets the old one; the transcript stays).", json!({"id": st("project id")}), &["id"]),
        tool(
            "set_prime",
            "Change a project's Prime settings: model (empty string = default) and/or whether it may edit the workspace.",
            json!({"id": st("project id"), "model": st("model: opus, sonnet, haiku or a full id; empty = default"), "effort": st("effort: low, medium, high, xhigh, max; empty = default"), "can_edit": {"type": "boolean"}}),
            &["id"],
        ),
        tool(
            "set_overseer_model",
            "Change the model and/or effort of the overseer itself (you); applies from your next turn. Empty string = default. Only the given fields change.",
            json!({"model": st("opus, sonnet, haiku or a full model id; empty = default"), "effort": st("low, medium, high, xhigh, max; empty = default")}),
            &[],
        ),
        tool("attach_session", "Make a project's Prime continue an existing Claude Code session (by session id; forked, the original stays untouched). Prime must be idle.", json!({"id": st("project id"), "session_id": st("Claude Code session id (UUID)")}), &["id", "session_id"]),
        tool(
            "pause_project",
            "Pause a project: no new Prime turns and no new runs (messages queue). Nothing running is cancelled unless cancel_runs is true.",
            json!({"id": st("project id"), "cancel_runs": {"type": "boolean", "description": "also cancel the active runs (default false)"}}),
            &["id"],
        ),
        tool("resume_project", "Resume a paused project (queued messages are processed).", json!({"id": st("project id")}), &["id"]),
        tool("cancel_run", "Cancel a running run of a project.", json!({"project": st("project id"), "run_id": st("run id")}), &["project", "run_id"]),
        tool(
            "create_project",
            "Create a project (a workspace run by its own Prime).",
            json!({"name": st("project name"), "description": st("optional description"), "workspace": st("absolute path of an existing directory on the server; default: the default workspace"), "resume_session": st("optional Claude Code session id for its Prime to continue")}),
            &["name"],
        ),
        tool(
            "set_workspace",
            "Change a project's workspace folder (an absolute, existing folder: not a drive root, user profile folder, Forge data or system folder; resolved to its real path). Refused while the project has active runs, Prime is working, or it has worktrees of the old workspace. Resets Prime's session and every worker's session in every place; history stays. Returns warnings (e.g. the folder is not a git repository, or a different one).",
            json!({"project": st("project id"), "path": st("the new absolute workspace folder")}),
            &["project", "path"],
        ),
        tool("archive_project", "Archive a project (read-only: no chat, no new runs). Refused while Prime or runs are active.", json!({"id": st("project id")}), &["id"]),
        tool("unarchive_project", "Restore an archived project.", json!({"id": st("project id")}), &["id"]),
        tool(
            "recall",
            "Search the knowledge base: the global notes and the notes of one project (or of all projects when `project` is omitted).",
            json!({"query": st("what to look for"), "project": st("limit to one project"), "k": {"type": "integer", "description": "notes per source (default 5)"}}),
            &["query"],
        ),
        tool("get_usage_hold", "Whether Forge is waiting for a Claude usage limit to reset: the Forge-wide hold (until when, scope, who hit it), whether one session is probing, and how many agent nodes and chats wait. Read-only.", json!({}), &[]),
        tool("list_questions", "Open questions across all projects with who has to act: `overseer` (you: answer or escalate), `user` or `user (escalated)`.", json!({}), &[]),
        tool(
            "answer_question",
            "Answer a project's question that waits for you. The answer reaches the asker like a user's answer and is recorded as answered by overseer. Only for questions you can really decide.",
            json!({"project": st("project id"), "qid": st("question id, e.g. Q3"), "choices": {"type": "array", "items": {"type": "string"}, "description": "chosen options (exactly as offered)"}, "text": st("free-text answer (if the question allows it)"), "details": st("optional details to go with the chosen options (if the question allows details)")}),
            &["project", "qid"],
        ),
        tool(
            "escalate_question",
            "Pass a project's question on to the user (they see the normal dialog, tagged with the project and your note).",
            json!({"project": st("project id"), "qid": st("question id"), "note": st("one line: why the user, and your recommendation if you have one")}),
            &["project", "qid"],
        ),
        tool(
            "list_pipelines",
            "List the pipeline library: shared (Forge-wide, versioned, with owners), library folders and built-ins; with `project`, that project's view (its own copies first, its pins applied, `effective`/`shadowed_by` per entry).",
            json!({"scope": {"type": "string", "enum": ["all", "project", "shared", "library", "builtin"]}, "kind": {"type": "string", "enum": ["pipeline", "component"]}, "project": st("optional project id: list as that project sees it")}),
            &[],
        ),
        tool(
            "get_pipeline",
            "Get a pipeline by reference (`dev-loop`, `shared/dev-loop@2`, `builtin/dev-loop`; `project/x` needs `project`): YAML, problems, scope, version, owner and versions for shared ones.",
            json!({"name": st("pipeline reference"), "project": st("optional project id whose view to use")}),
            &["name"],
        ),
        tool(
            "publish_pipeline",
            "Publish a pipeline or component to the shared library as a new version. New names you publish belong to `forge` unless you give `owner`. `shadow: true` lets the name hide a built-in or library entry in every project (use rarely). Reserved names (investigate, consolidate, self-improve) can't be published.",
            json!({
                "name": st("shared name (default: the YAML `name:`)"),
                "yaml": st("the text"),
                "kind": {"type": "string", "enum": ["pipeline", "component"]},
                "notes": st("what changed in this version"),
                "shadow": {"type": "boolean", "description": "allow hiding a built-in or library entry of the same name"},
                "owner": st("set the owner: `forge` or a project id"),
            }),
            &["yaml"],
        ),
        tool(
            "delete_shared_pipeline",
            "Delete a version of a shared pipeline (or, without `version`, every version; the name keeps its owner). Pinned versions can't be deleted.",
            json!({"name": st("shared name"), "version": {"type": "integer"}}),
            &["name"],
        ),
    ];
    let _ = id;
    tools
}

fn project_of(a: &Value, key: &str) -> Result<String, String> {
    req_str(a, key).map(String::from)
}

/// The model and effort a Prime-like chat gets from a patch (`None` = keep, empty = default), validated:
/// `auto` is refused and the pair must be supported.
fn model_effort_patch(cur: &forge_engine::projects::PrimeInfo, model: Option<&str>, effort: Option<&str>) -> Result<(Option<String>, Option<String>), String> {
    use forge_engine::types::models::*;
    let m = match model {
        Some(m) => normalize_model(m, false)?,
        None => cur.model.clone(),
    };
    let e = match effort {
        Some(e) => normalize_effort(e)?,
        None => cur.effort.clone(),
    };
    check_pair(m.as_deref(), e.as_deref())?;
    Ok((m, e))
}

/// Set the overseer's own model and/or effort (stored in `overseer/state.json`).
fn set_overseer_model(s: &AppState, model: Option<&str>, effort: Option<&str>) -> Result<Value, String> {
    let primes = s.chat.primes();
    let cur = primes.get(OVERSEER_ID).unwrap_or_default();
    let (m, e) = model_effort_patch(&cur, model, effort)?;
    primes.update(OVERSEER_ID, |p| {
        p.model = m.clone();
        p.effort = e.clone();
    })
    .map_err(|e| format!("{e:#}"))?;
    Ok(json!({"model": m, "effort": e}))
}

/// `PATCH /api/overseer`: `{model?, effort?}`, empty string = default.
pub(crate) async fn patch_overseer(State(s): State<AppState>, Extension(p): Extension<Principal>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "the overseer requires")?;
    let field = |k: &str| match b.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(v)) => Ok(Some(v.as_str())),
        Some(_) => Err(err(StatusCode::BAD_REQUEST, format!("`{k}` must be a string"))),
    };
    let (model, effort) = (field("model")?, field("effort")?);
    if model.is_none() && effort.is_none() {
        return Err(err(StatusCode::BAD_REQUEST, "give `model` and/or `effort`"));
    }
    let out = set_overseer_model(&s, model, effort).map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    tracing::info!("{} set the overseer's model/effort", p.username);
    Ok(Json(out))
}

fn exists(s: &AppState, id: &str) -> Result<forge_engine::projects::Project, String> {
    s.engine.projects().get(id).ok_or_else(|| format!("project `{id}` not found"))
}

fn str_list(a: &Value, k: &str) -> Result<Vec<String>, String> {
    match a.get(k) {
        None | Some(Value::Null) => Ok(vec![]),
        Some(v) => v.as_array().ok_or(format!("`{k}` must be an array of strings"))?.iter().map(|x| x.as_str().map(String::from).ok_or(format!("`{k}` must contain strings only"))).collect(),
    }
}

pub(crate) async fn call(s: &AppState, name: &str, a: &Value) -> ToolOut {
    match name {
        "list_sessions" => crate::sessions_api::list_sessions_call(s, a).await,
        "list_pipelines" => crate::library_api::list(s, opt_str(a, "project"), opt_str(a, "scope"), opt_str(a, "kind")),
        "get_pipeline" => crate::library_api::get_one(s, opt_str(a, "project"), req_str(a, "name")?),
        "publish_pipeline" => crate::library_api::publish(s, forge_engine::shared_library::LibraryActor::Overseer, a),
        "delete_shared_pipeline" => {
            let version = match a.get("version") {
                None | Some(Value::Null) => None,
                Some(v) => Some(v.as_u64().filter(|v| *v >= 1 && *v <= u32::MAX as u64).ok_or("`version` must be a number from 1")? as u32),
            };
            crate::library_api::delete(s, forge_engine::shared_library::LibraryActor::Overseer, req_str(a, "name")?, version, Default::default())
        }
        "list_projects" => {
            let all = a.get("include_archived").and_then(Value::as_bool).unwrap_or(false);
            let cards: Vec<Value> = s.overseer.cards().into_iter().filter(|c| all || c["archived"] != json!(true)).collect();
            Ok(json!({"count": cards.len(), "projects": cards}))
        }
        "project_status" => {
            let id = project_of(a, "id")?;
            let n = a.get("recent").and_then(Value::as_u64).unwrap_or(12).clamp(1, 50) as usize;
            s.overseer.project_status(&id, n).ok_or_else(|| format!("project `{id}` not found"))
        }
        "send_to_project" => {
            let id = project_of(a, "id")?;
            let d = s.overseer.send_to_project(&id, req_str(a, "message")?, &str_list(a, "images")?).map_err(|e| format!("{e:#}"))?;
            Ok(json!({"sent": true, "delivery": match d { Delivery::Started => "Prime was idle: a turn started", Delivery::Steered => "steered into Prime's running turn", Delivery::Queued => "queued for Prime's next turn" }}))
        }
        "stop_prime" => {
            let id = project_of(a, "id")?;
            exists(s, &id)?;
            let was = s.chat.stop(&id, "overseer").map_err(|e| e.to_string())?;
            Ok(json!({"stopped": was}))
        }
        "reset_prime" => {
            let id = project_of(a, "id")?;
            exists(s, &id)?;
            s.chat.reset(&id, "overseer").map_err(|e| format!("{e:#}"))?;
            Ok(json!({"reset": true}))
        }
        "set_prime" => {
            let id = project_of(a, "id")?;
            exists(s, &id)?;
            let model = a.get("model").and_then(Value::as_str);
            let effort = a.get("effort").and_then(Value::as_str);
            let can_edit = a.get("can_edit").and_then(Value::as_bool);
            if model.is_none() && effort.is_none() && can_edit.is_none() {
                return Err("give `model`, `effort` and/or `can_edit`".into());
            }
            let cur = exists(s, &id)?.prime;
            let (m, e) = model_effort_patch(&cur, model, effort)?;
            let p = s.engine.projects().update(&id, |p| {
                p.prime.model = m;
                p.prime.effort = e;
                if let Some(e) = can_edit {
                    p.prime.can_edit = e;
                }
            }).map_err(|e| format!("{e:#}"))?;
            s.chat.notice(&id, format!("overseer set Prime: model {}, effort {}, {}", p.prime.model.as_deref().unwrap_or("default"), p.prime.effort.as_deref().unwrap_or("default"), if p.prime.can_edit { "can edit" } else { "read-only" }), "info", None);
            Ok(json!({"model": p.prime.model, "effort": p.prime.effort, "can_edit": p.prime.can_edit}))
        }
        "set_overseer_model" => {
            let model = a.get("model").and_then(Value::as_str);
            let effort = a.get("effort").and_then(Value::as_str);
            if model.is_none() && effort.is_none() {
                return Err("give `model` and/or `effort`".into());
            }
            set_overseer_model(s, model, effort)
        }
        "attach_session" => {
            let id = project_of(a, "id")?;
            let sid = req_str(a, "session_id")?.trim().to_string();
            let p = exists(s, &id)?;
            if p.archived_at.is_some() {
                return Err("the project is archived".into());
            }
            if s.chat.status(&id).busy {
                return Err("Prime is working; stop it first".into());
            }
            if !forge_engine::sessions::is_session_id(&sid) {
                return Err("session_id must be a Claude Code session id (a UUID)".into());
            }
            let file = forge_engine::sessions::find_session(&sid, &s.opts.session_dirs).ok_or_else(|| format!("session {sid} was not found in the sessions the server can read"))?;
            let sid = forge_engine::sessions::install_session_file(std::path::Path::new(&p.workspace), &file, Some(&sid)).map_err(|e| format!("{e:#}"))?;
            s.chat.resume_from(&id, &sid, "overseer").map_err(|e| format!("{e:#}"))?;
            Ok(json!({"attached": sid}))
        }
        "pause_project" | "resume_project" => {
            let id = project_of(a, "id")?;
            let pause = name == "pause_project";
            let cancel = a.get("cancel_runs").and_then(Value::as_bool).unwrap_or(false);
            let n = s.overseer.set_paused(&id, pause, cancel, "overseer").map_err(|e| format!("{e:#}"))?;
            Ok(json!({"paused": pause, "runs_cancelled": n}))
        }
        "cancel_run" => {
            let project = project_of(a, "project")?;
            let run_id = req_str(a, "run_id")?;
            let run = s.engine.get_run(run_id).map_err(|e| e.to_string())?;
            if run.project_id.as_deref() != Some(project.as_str()) {
                return Err(format!("run `{run_id}` does not belong to project `{project}`"));
            }
            let r = s.engine.cancel_run(run_id, "overseer").map_err(|e| e.to_string())?;
            Ok(json!({"run_id": run_id, "status": r.status}))
        }
        "create_project" => {
            let name = req_str(a, "name")?;
            let resume_file = match opt_str(a, "resume_session") {
                Some(r) => {
                    if !forge_engine::sessions::is_session_id(r) {
                        return Err("resume_session must be a Claude Code session id (a UUID)".into());
                    }
                    let file = forge_engine::sessions::find_session(r, &s.opts.session_dirs).ok_or_else(|| format!("session {r} was not found"))?;
                    Some((file, Some(r.to_string())))
                }
                None => None,
            };
            let new = forge_engine::engine::NewProject { name: name.to_string(), description: opt_str(a, "description").map(String::from), workspace: opt_str(a, "workspace").map(std::path::PathBuf::from), resume_file, created_by: "overseer".into() };
            let (p, resumed) = s.engine.create_project(new)?;
            if let Some(sid) = resumed {
                s.chat.resume_from(&p.id, &sid, "overseer").map_err(|e| format!("{e:#}"))?;
            }
            Ok(json!({"id": p.id, "name": p.name, "workspace": p.workspace}))
        }
        "set_workspace" => {
            let id = project_of(a, "project")?;
            exists(s, &id)?;
            let path = req_str(a, "path")?.to_string();
            let prime_busy = s.chat.status(&id).busy;
            let (engine, pid) = (s.engine.clone(), id.clone());
            let plan = tokio::task::spawn_blocking(move || {
                engine.plan_workspace_change(&pid, &path, prime_busy)
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.message().to_string())?;
            // The overseer is not the human who may abandon worktrees or share a folder: those are refused.
            let confirm = forge_engine::engine::WorkspaceConfirm::default();
            if !plan.worktrees.is_empty() || !plan.shared_with.is_empty() {
                let mut why = Vec::new();
                if !plan.worktrees.is_empty() {
                    why.push(format!("the project has worktrees of the old workspace ({}): merge or remove them first", plan.worktrees.iter().map(|w| w.id.as_str()).collect::<Vec<_>>().join(", ")));
                }
                if !plan.shared_with.is_empty() {
                    why.push(format!("the folder is already the workspace of {}: a human must confirm sharing it", plan.shared_with.join(", ")));
                }
                return Err(why.join("; "));
            }
            let project = crate::projects_api::apply_workspace(
                s, "overseer", &id, &plan, confirm, prime_busy,
            )
            .await
            .map_err(|e| e.message().to_string())?;
            Ok(
                json!({"workspace": project.workspace, "previous": plan.previous, "warnings": plan.warnings, "reset": "Prime and all worker sessions"}),
            )
        }
        "archive_project" | "unarchive_project" => {
            let id = project_of(a, "id")?;
            exists(s, &id)?;
            let archive = name == "archive_project";
            if archive {
                crate::backlog_api::refuse_archive(s, &id)?;
            }
            let prime_busy = archive && s.chat.status(&id).busy;
            s.engine.archive_project(&id, archive, prime_busy).map_err(|e| e.message().to_string())?;
            s.chat.notice(&id, if archive { "Project archived by overseer" } else { "Project restored by overseer" }, "info", None);
            Ok(json!({"archived": archive}))
        }
        "recall" => {
            let mut notes = Vec::new();
            let only = opt_str(a, "project").map(String::from);
            if let Some(p) = &only {
                exists(s, p)?;
            }
            let mut sources: Vec<Option<String>> = vec![None];
            match only {
                Some(p) => sources.push(Some(p)),
                None => sources.extend(s.engine.projects().list().into_iter().map(|p| Some(p.id))),
            }
            for src in sources {
                let mut args = a.clone();
                if let Some(o) = args.as_object_mut() {
                    o.remove("project");
                    o.insert("scope".into(), json!(if src.is_some() { "project" } else { "global" }));
                    o.entry("k").or_insert(json!(3));
                }
                if let Some(Ok(v)) = crate::knowledge_api::mcp_call(s, src.as_deref(), crate::knowledge_api::Who::Prime, "recall", &args).await {
                    for mut n in v["notes"].as_array().cloned().unwrap_or_default() {
                        n["source"] = json!(src.clone().unwrap_or_else(|| "global".into()));
                        notes.push(n);
                    }
                }
            }
            Ok(json!({"count": notes.len(), "notes": notes}))
        }
        "get_usage_hold" => Ok(crate::usage_api::view_json(s)),
        "list_questions" => {
            let qs = s.overseer.list_questions();
            Ok(json!({"count": qs.len(), "questions": qs}))
        }
        "answer_question" => {
            let q = s.overseer.answer_question_with(&project_of(a, "project")?, req_str(a, "qid")?, str_list(a, "choices")?, opt_str(a, "text").map(String::from), opt_str(a, "details").map(String::from)).map_err(|e| format!("{e:#}"))?;
            Ok(json!({"answered": q.id, "answer": q.answer.map(|x| x.display())}))
        }
        "escalate_question" => {
            let q = s.overseer.escalate_question(&project_of(a, "project")?, req_str(a, "qid")?, a.get("note").and_then(Value::as_str).unwrap_or("")).map_err(|e| format!("{e:#}"))?;
            Ok(json!({"escalated": q.id, "message": "the user will see it now"}))
        }
        "ask_human" => mcp::ask_human(s, mcp::Asking::Overseer, a).await,
        "cancel_question" => mcp::cancel_question(s, mcp::Asking::Overseer, req_str(a, "qid")?),
        "end_turn" => mcp::end_turn_prime(s, forge_engine::chat::OVERSEER_ID, a),
        "list_improvements" | "get_improvement_report" => crate::insights_api::read_call(s, opt_str(a, "project"), name, a).unwrap_or_else(|| Err(format!("unknown tool `{name}`"))),
        "pin" | "unpin" | "list_pins" | "get_pin" => crate::pins_api::mcp_call(s, crate::pins_api::Who::Overseer, name, a).await.unwrap_or_else(|| Err(format!("unknown tool `{name}`"))),
        "backlog_get" | "backlog_control" => crate::backlog_tools::mcp_call(s, crate::backlog_tools::Who::Overseer, name, a).await.unwrap_or_else(|| Err(format!("unknown tool `{name}`"))),
        "screenshot" => crate::screenshot_api::mcp_call(s, crate::screenshot_api::Who::Overseer, name, a).await.unwrap_or_else(|| Err(format!("unknown tool `{name}`"))),
        other if crate::grants_api::handles(other) => crate::grants_api::mcp_call(s, forge_engine::GrantAsker::Overseer, other, a).await.unwrap_or_else(|| Err(format!("unknown tool `{other}`"))),
        other => Err(format!("unknown tool `{other}`")),
    }
}

/// The `/api` routes of this module.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/projects/{id}/pause", post(pause_project))
        .route("/projects/{id}/resume", post(resume_project))
        .route("/overseer", get(get_overseer).patch(patch_overseer))
        .route("/overseer/events", get(events))
        .route("/overseer/chat", post(post_chat))
        .route("/overseer/chat/stop", post(stop_chat))
        .route("/overseer/chat/reset", post(reset_chat))
        .route("/overseer/chat/compact", post(compact_chat))
        .route("/overseer/chat/images", post(upload_image).layer(axum::extract::DefaultBodyLimit::max(forge_engine::chat::MAX_IMAGE_BYTES + 64 * 1024)))
        .route("/overseer/chat/images/{file}", get(get_image))
}

#[cfg(test)]
#[path = "overseer_tests.rs"]
mod tests;

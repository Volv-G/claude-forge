//! The overseer (see docs/overseer.md): `/api/overseer/...` for the home page and
//! `POST /mcp/overseer`, the overseer agent's own MCP endpoint (loopback only,
//! bearer token, like Prime's).

use crate::auth::Principal;
use crate::mcp::{self, tool, ToolOut};
use crate::projects_api::{self as pa, AnswerBody, DismissBody};
use crate::{err, ApiResult, AppState};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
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

fn require_admin(s: &AppState, p: &Principal) -> ApiResult<()> {
    if p.role < s.opts.prime_role {
        return Err(err(StatusCode::FORBIDDEN, format!("the overseer requires the {} role", s.opts.prime_role)));
    }
    Ok(())
}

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
        "projects": s.overseer.cards(), "questions": user_questions(s), "available": s.overseer.available(),
    }))
}

pub(crate) async fn get_overseer(State(s): State<AppState>, Extension(p): Extension<Principal>) -> ApiResult<Json<Value>> {
    require_admin(&s, &p)?;
    Ok(Json(snapshot_json(&s)?))
}

pub(crate) async fn post_chat(State(s): State<AppState>, Extension(p): Extension<Principal>, Json(b): Json<pa::ChatBody>) -> ApiResult<Json<Value>> {
    require_admin(&s, &p)?;
    let mut images = Vec::new();
    for i in b.images {
        let media = forge_engine::chat::valid_image_file(&i.file).ok_or_else(|| err(StatusCode::BAD_REQUEST, format!("invalid image file `{}`", i.file)))?;
        images.push(forge_engine::ChatImage { label: i.label, file: i.file, media_type: media.to_string() });
    }
    let delivery = s.chat.send_user(OVERSEER_ID, &b.text, &p.username, images).map_err(|e| err(StatusCode::CONFLICT, format!("{e:#}")))?;
    Ok(Json(json!({"ok": true, "queued": delivery == Delivery::Queued, "steered": delivery == Delivery::Steered})))
}

pub(crate) async fn stop_chat(State(s): State<AppState>, Extension(p): Extension<Principal>) -> ApiResult<Json<Value>> {
    require_admin(&s, &p)?;
    s.chat.stop(OVERSEER_ID, &p.username).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({"ok": true})))
}

pub(crate) async fn reset_chat(State(s): State<AppState>, Extension(p): Extension<Principal>) -> ApiResult<Json<Value>> {
    require_admin(&s, &p)?;
    s.chat.reset(OVERSEER_ID, &p.username).map_err(|e| err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    Ok(Json(json!({"ok": true})))
}

/// `POST /overseer/chat/compact` (admin): compact the overseer's session.
pub(crate) async fn compact_chat(State(s): State<AppState>, Extension(p): Extension<Principal>, body: Bytes) -> ApiResult<Json<Value>> {
    require_admin(&s, &p)?;
    let instructions = pa::parse_compact_body(&body)?;
    s.chat.compact(OVERSEER_ID, instructions.as_deref(), &p.username).map_err(|e| err(StatusCode::CONFLICT, format!("{e:#}")))?;
    Ok(Json(json!({"ok": true})))
}

pub(crate) async fn upload_image(State(s): State<AppState>, Extension(p): Extension<Principal>, body: Bytes) -> ApiResult<Json<Value>> {
    require_admin(&s, &p)?;
    if body.len() > forge_engine::chat::MAX_IMAGE_BYTES {
        return Err(err(StatusCode::PAYLOAD_TOO_LARGE, format!("the image is larger than {} MB", forge_engine::chat::MAX_IMAGE_BYTES / (1024 * 1024))));
    }
    let (file, media_type) = s.chat.save_image(OVERSEER_ID, &body).map_err(|e| err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    let url = format!("api/overseer/chat/images/{file}");
    Ok(Json(json!({"file": file, "media_type": media_type, "url": url})))
}

pub(crate) async fn get_image(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(file): Path<String>) -> ApiResult<Response> {
    require_admin(&s, &p)?;
    let media = forge_engine::chat::valid_image_file(&file).ok_or_else(|| err(StatusCode::NOT_FOUND, "image not found"))?;
    let bytes = std::fs::read(s.chat.image_path(OVERSEER_ID, &file)).map_err(|_| err(StatusCode::NOT_FOUND, "image not found"))?;
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, media), (header::X_CONTENT_TYPE_OPTIONS, "nosniff"), (header::CACHE_CONTROL, "private, max-age=31536000, immutable")],
        bytes,
    )
        .into_response())
}

pub(crate) async fn answer_question(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(qid): Path<String>, Json(b): Json<AnswerBody>) -> ApiResult<Json<Value>> {
    require_admin(&s, &p)?;
    pa::answer_in(&s, OVERSEER_SCOPE, &qid, b, &p.username)
}

pub(crate) async fn dismiss_question(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(qid): Path<String>, Json(b): Json<DismissBody>) -> ApiResult<Json<Value>> {
    require_admin(&s, &p)?;
    pa::dismiss_in(&s, OVERSEER_SCOPE, &qid, b, &p.username)
}

pub(crate) async fn pause_project(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require_admin(&s, &p)?;
    s.overseer.set_paused(&id, true, false, &p.username).map_err(|e| err(StatusCode::NOT_FOUND, format!("{e:#}")))?;
    Ok(Json(json!({"ok": true})))
}

pub(crate) async fn resume_project(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require_admin(&s, &p)?;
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
    require_admin(&s, &p)?;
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

pub(crate) async fn mcp_post(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if crate::auth::came_through_proxy(&headers) {
        return (StatusCode::FORBIDDEN, "the MCP endpoint is only available locally").into_response();
    }
    let token = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("");
    if !s.chat.verify_token(OVERSEER_ID, token) {
        return (StatusCode::UNAUTHORIZED, "invalid MCP token").into_response();
    }
    let msg: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return mcp::rpc_json(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("parse error: {e}")}})),
    };
    let items = match msg {
        Value::Array(items) => items,
        m => vec![m],
    };
    let batch = items.len() != 1;
    let mut out = Vec::new();
    for m in items {
        if let Some(r) = rpc(&s, m).await {
            out.push(r);
        }
    }
    match (out.len(), batch) {
        (0, _) => StatusCode::ACCEPTED.into_response(),
        (1, false) => mcp::rpc_json(out.remove(0)),
        _ => mcp::rpc_json(Value::Array(out)),
    }
}

async fn rpc(s: &AppState, msg: Value) -> Option<Value> {
    let id = msg.get("id").cloned()?;
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or(mcp::PROTOCOL_FALLBACK),
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": "forge-overseer", "version": env!("CARGO_PKG_VERSION")},
            "instructions": "Claude Forge overseer: see, dispatch work to and control projects and their Primes; triage the questions projects ask.",
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tool_defs()})),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let (text, is_error) = match call(s, name, &args).await {
                Ok(Value::String(t)) => (t, false),
                Ok(v) => (serde_json::to_string_pretty(&v).unwrap_or_default(), false),
                Err(e) => (e, true),
            };
            Ok(json!({"content": [{"type": "text", "text": text}], "isError": is_error}))
        }
        other => Err((-32601, format!("method not found: {other}"))),
    };
    Some(match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err((code, message)) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}),
    })
}

pub(crate) fn tool_defs() -> Vec<Value> {
    let st = |d: &str| json!({"type": "string", "description": d});
    let id = || json!({"id": st("project id (see list_projects)")});
    let mut tools = vec![
        tool("list_projects", "List all projects: id, name, description, workspace, archived/paused, Prime state (idle/working/queued), model, can_edit, the project's status line, active runs, open questions, last activity and spend (today/week/total, information only).", json!({"include_archived": {"type": "boolean", "description": "default false"}}), &[]),
        tool("project_status", "Details of one project: its card plus the recent chat (Prime's last replies, notices, messages), runs, open questions, workers and worktrees.", json!({"id": st("project id"), "recent": {"type": "integer", "description": "how many recent chat entries (default 12, max 50)"}}), &["id"]),
        tool(
            "send_to_project",
            "Send a message to a project's Prime. It lands in the project's chat as a message from `overseer` (steered into a running turn if Prime is busy). Prime's reply and run results come back to you as messages.",
            json!({"id": st("project id"), "message": st("the task / message for Prime, with the context it needs"), "images": {"type": "array", "items": {"type": "string"}, "description": "image files from this chat (the user's uploads), attached as [image-1], [image-2]…"}}),
            &["id", "message"],
        ),
        list_sessions_def(),
        tool("stop_prime", "Stop a project's current Prime turn (queued messages are dropped).", json!({"id": st("project id")}), &["id"]),
        tool("reset_prime", "Start a new conversation for a project's Prime (it forgets the old one; the transcript stays).", json!({"id": st("project id")}), &["id"]),
        tool(
            "set_prime",
            "Change a project's Prime settings: model (empty string = default) and/or whether it may edit the workspace.",
            json!({"id": st("project id"), "model": st("model, e.g. opus or sonnet; empty = default"), "can_edit": {"type": "boolean"}}),
            &["id"],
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
        tool("archive_project", "Archive a project (read-only: no chat, no new runs). Refused while Prime or runs are active.", json!({"id": st("project id")}), &["id"]),
        tool("unarchive_project", "Restore an archived project.", json!({"id": st("project id")}), &["id"]),
        tool(
            "recall",
            "Search the knowledge base: the global notes and the notes of one project (or of all projects when `project` is omitted).",
            json!({"query": st("what to look for"), "project": st("limit to one project"), "k": {"type": "integer", "description": "notes per source (default 5)"}}),
            &["query"],
        ),
        tool("list_questions", "Open questions across all projects with who has to act: `overseer` (you: answer or escalate), `user` or `user (escalated)`.", json!({}), &[]),
        tool(
            "answer_question",
            "Answer a project's question that waits for you. The answer reaches the asker like a user's answer and is recorded as answered by overseer. Only for questions you can really decide.",
            json!({"project": st("project id"), "qid": st("question id, e.g. Q3"), "choices": {"type": "array", "items": {"type": "string"}, "description": "chosen options (exactly as offered)"}, "text": st("free-text answer (if the question allows it)")}),
            &["project", "qid"],
        ),
        tool(
            "escalate_question",
            "Pass a project's question on to the user (they see the normal dialog, tagged with the project and your note).",
            json!({"project": st("project id"), "qid": st("question id"), "note": st("one line: why the user, and your recommendation if you have one")}),
            &["project", "qid"],
        ),
    ];
    tools.push(mcp::ask_human_def());
    tools.push(mcp::cancel_question_def());
    tools.push(mcp::end_turn_def());
    let _ = id;
    tools
}

fn project_of(a: &Value, key: &str) -> Result<String, String> {
    mcp::req_str(a, key).map(String::from)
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
        "list_sessions" => list_sessions_call(s, a).await,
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
            let d = s.overseer.send_to_project(&id, mcp::req_str(a, "message")?, &str_list(a, "images")?).map_err(|e| format!("{e:#}"))?;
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
            let model = a.get("model").and_then(Value::as_str).map(|m| m.trim().to_string());
            let can_edit = a.get("can_edit").and_then(Value::as_bool);
            if model.is_none() && can_edit.is_none() {
                return Err("give `model` and/or `can_edit`".into());
            }
            let p = s.engine.projects().update(&id, |p| {
                if let Some(m) = model {
                    p.prime.model = Some(m).filter(|m| !m.is_empty());
                }
                if let Some(e) = can_edit {
                    p.prime.can_edit = e;
                }
            }).map_err(|e| format!("{e:#}"))?;
            s.chat.notice(&id, format!("overseer set Prime: model {}, {}", p.prime.model.as_deref().unwrap_or("default"), if p.prime.can_edit { "can edit" } else { "read-only" }), "info", None);
            Ok(json!({"model": p.prime.model, "can_edit": p.prime.can_edit}))
        }
        "attach_session" => {
            let id = project_of(a, "id")?;
            let sid = mcp::req_str(a, "session_id")?.trim().to_string();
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
            let run_id = mcp::req_str(a, "run_id")?;
            let run = s.engine.get_run(run_id).map_err(|e| e.to_string())?;
            if run.project_id.as_deref() != Some(project.as_str()) {
                return Err(format!("run `{run_id}` does not belong to project `{project}`"));
            }
            let r = s.engine.cancel_run(run_id, "overseer").map_err(|e| e.to_string())?;
            Ok(json!({"run_id": run_id, "status": r.status}))
        }
        "create_project" => {
            let name = mcp::req_str(a, "name")?;
            let workspace = match mcp::opt_str(a, "workspace") {
                Some(w) => std::path::PathBuf::from(w),
                None => s.engine.config().default_workspace.clone(),
            };
            if !workspace.is_dir() {
                return Err(format!("workspace `{}` is not a directory", workspace.display()));
            }
            let workspace = std::fs::canonicalize(&workspace).map(|c| {
                let t = c.to_string_lossy().to_string();
                std::path::PathBuf::from(t.strip_prefix(r"\\?\").unwrap_or(&t))
            }).map_err(|e| e.to_string())?;
            let resumed = match mcp::opt_str(a, "resume_session") {
                Some(r) => {
                    if !forge_engine::sessions::is_session_id(r) {
                        return Err("resume_session must be a Claude Code session id (a UUID)".into());
                    }
                    let file = forge_engine::sessions::find_session(r, &s.opts.session_dirs).ok_or_else(|| format!("session {r} was not found"))?;
                    Some(forge_engine::sessions::install_session_file(&workspace, &file, Some(r)).map_err(|e| format!("{e:#}"))?)
                }
                None => None,
            };
            let p = s.engine.projects().create(name, mcp::opt_str(a, "description").map(String::from), &workspace, Some("overseer".into())).map_err(|e| format!("{e:#}"))?;
            if let Some(sid) = resumed {
                s.chat.resume_from(&p.id, &sid, "overseer").map_err(|e| format!("{e:#}"))?;
            }
            Ok(json!({"id": p.id, "name": p.name, "workspace": p.workspace}))
        }
        "archive_project" | "unarchive_project" => {
            let id = project_of(a, "id")?;
            exists(s, &id)?;
            let archive = name == "archive_project";
            if archive {
                if s.engine.list_runs().iter().any(|r| r.project_id.as_deref() == Some(id.as_str()) && r.status == forge_engine::RunStatus::Running) {
                    return Err("the project has active runs; wait for them or cancel them first".into());
                }
                if s.chat.status(&id).busy {
                    return Err("Prime is working; stop it first".into());
                }
            }
            s.engine.projects().update(&id, |p| p.archived_at = archive.then(chrono::Utc::now)).map_err(|e| format!("{e:#}"))?;
            s.chat.notice(&id, if archive { "Project archived by overseer" } else { "Project restored by overseer" }, "info", None);
            Ok(json!({"archived": archive}))
        }
        "recall" => {
            let mut notes = Vec::new();
            let only = mcp::opt_str(a, "project").map(String::from);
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
        "list_questions" => {
            let qs = s.overseer.list_questions();
            Ok(json!({"count": qs.len(), "questions": qs}))
        }
        "answer_question" => {
            let q = s.overseer.answer_question(&project_of(a, "project")?, mcp::req_str(a, "qid")?, str_list(a, "choices")?, mcp::opt_str(a, "text").map(String::from)).map_err(|e| format!("{e:#}"))?;
            Ok(json!({"answered": q.id, "answer": q.answer.map(|x| x.display())}))
        }
        "escalate_question" => {
            let q = s.overseer.escalate_question(&project_of(a, "project")?, mcp::req_str(a, "qid")?, a.get("note").and_then(Value::as_str).unwrap_or("")).map_err(|e| format!("{e:#}"))?;
            Ok(json!({"escalated": q.id, "message": "the user will see it now"}))
        }
        "ask_human" => mcp::ask_human(s, mcp::Asking::Overseer, a).await,
        "cancel_question" => mcp::cancel_question(s, mcp::Asking::Overseer, mcp::req_str(a, "qid")?),
        "end_turn" => mcp::end_turn_prime(s, forge_engine::chat::OVERSEER_ID, a),
        other => Err(format!("unknown tool `{other}`")),
    }
}

#[cfg(test)]
#[path = "overseer_tests.rs"]
mod tests;

// ---- session discovery (shared by the overseer's and Prime's MCP endpoints and REST) ----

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
    let out = run_list_sessions(s, mcp::opt_str(a, "query").map(String::from), mcp::opt_str(a, "workspace").map(String::from), a.get("limit").and_then(Value::as_u64)).await?;
    serde_json::to_value(out).map_err(|e| e.to_string())
}

#[derive(serde::Deserialize)]
pub(crate) struct SessionsQuery {
    q: Option<String>,
    workspace: Option<String>,
    limit: Option<u64>,
}

pub(crate) async fn list_sessions_api(State(s): State<AppState>, Extension(p): Extension<Principal>, axum::extract::Query(q): axum::extract::Query<SessionsQuery>) -> ApiResult<Json<Value>> {
    require_admin(&s, &p)?;
    let out = run_list_sessions(&s, q.q, q.workspace, q.limit).await.map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(serde_json::to_value(out).unwrap_or(Value::Null)))
}

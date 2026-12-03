//! `/api/projects/...`: projects, their workers and pipelines, and the Prime chat.

use crate::auth::{Principal, Role};
use crate::{err, ApiError, ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::{Extension, Json};
use forge_engine::chat::{ChatEvent, ChatStatus};
use forge_engine::sessions;
use forge_engine::{EngineError, RunStatus, RunSummary};
use futures::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use tokio::sync::broadcast::error::RecvError;

fn require_prime_role(s: &AppState, p: &Principal) -> ApiResult<()> {
    if p.role < s.opts.prime_role {
        return Err(err(StatusCode::FORBIDDEN, format!("projects and Prime require the {} role", s.opts.prime_role)));
    }
    Ok(())
}

fn not_found(id: &str) -> ApiError {
    EngineError::NotFound(format!("project `{id}` not found")).into()
}

fn internal(e: anyhow::Error) -> ApiError {
    err(StatusCode::BAD_REQUEST, format!("{e:#}"))
}

fn project_runs(s: &AppState, id: &str) -> Vec<RunSummary> {
    s.engine.list_runs().into_iter().filter(|r| r.project_id.as_deref() == Some(id)).collect()
}

/// `GET /api/activity`: everything working right now (cheap, in-memory): running runs,
/// busy worker instances and Primes mid-turn (plus the overseer for those who may use it).
pub(crate) async fn activity(State(s): State<AppState>, Extension(p): Extension<Principal>) -> Json<Value> {
    let projects = s.engine.projects().list();
    let name_of = |id: &str| projects.iter().find(|p| p.id == id).map(|p| p.name.clone()).unwrap_or_else(|| id.to_string());
    let runs: Vec<Value> = s
        .engine
        .list_runs()
        .into_iter()
        .filter(|r| r.status == RunStatus::Running)
        .map(|r| json!({"id": r.id, "pipeline": r.pipeline_name, "label": r.label, "project": r.project_id, "project_name": r.project_id.as_deref().map(name_of), "paused": r.paused}))
        .collect();
    let mut workers = Vec::new();
    let mut primes = Vec::new();
    for pr in projects.iter().filter(|pr| pr.archived_at.is_none()) {
        for w in pr.workers.values() {
            for (place, _) in w.instances.iter().filter(|(_, i)| i.busy) {
                workers.push(json!({"project": pr.id, "project_name": pr.name, "worker": w.name, "place": place}));
            }
        }
        if s.chat.status(&pr.id).busy {
            primes.push(json!({"project": pr.id, "project_name": pr.name}));
        }
    }
    let overseer = p.role >= s.opts.prime_role && s.chat.status(forge_engine::chat::OVERSEER_ID).busy;
    Json(json!({"runs": runs, "workers": workers, "primes": primes, "overseer": overseer}))
}

pub(crate) async fn list_projects(State(s): State<AppState>) -> Json<Value> {
    let runs = s.engine.list_runs();
    let out: Vec<Value> = s
        .engine
        .projects()
        .list()
        .into_iter()
        .map(|p| {
            let mine: Vec<&RunSummary> = runs.iter().filter(|r| r.project_id.as_deref() == Some(&p.id)).collect();
            let status = s.chat.status(&p.id);
            let last_chat = s.chat.entries(&p.id).ok().and_then(|(_, e)| e.last().map(|e| e.ts));
            let last_run = mine.iter().map(|r| r.created_at).max();
            json!({
                "id": p.id,
                "name": p.name,
                "description": p.description,
                "workspace": p.workspace,
                "created_at": p.created_at,
                "worker_count": p.workers.len(),
                "pipeline_count": s.engine.project_pipelines(&p.id).list_pipelines().len(),
                "run_count": mine.len(),
                "active_runs": mine.iter().filter(|r| r.status == RunStatus::Running).count(),
                "prime_busy": status.busy,
                "archived_at": p.archived_at,
                "paused_at": p.paused_at,
                "status": p.status,
                "last_activity": last_chat.into_iter().chain(last_run).max(),
            })
        })
        .collect();
    Json(Value::Array(out))
}

#[derive(Deserialize)]
pub(crate) struct NewProject {
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    workspace: Option<String>,
    /// A Claude Code session for Prime to continue: a session id (looked up in
    /// the server account's sessions and `--sessions-dir`), or, for admins, the
    /// path of a `.jsonl` transcript on the server.
    #[serde(default)]
    resume: Option<String>,
}

/// Uploaded transcripts can be large (long sessions run to tens of MB).
pub(crate) const MAX_SESSION_BYTES: usize = 256 * 1024 * 1024;

fn server_account() -> String {
    std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_else(|_| "the server account".into())
}

/// Locate the transcript for `resume` (see [`NewProject::resume`]): returns the
/// file and the session id it should contain (if known).
fn resolve_session(s: &AppState, p: &Principal, resume: &str) -> ApiResult<(std::path::PathBuf, Option<String>)> {
    if sessions::is_session_id(resume) {
        return match sessions::find_session(resume, &s.opts.session_dirs) {
            Some(path) => Ok((path, Some(resume.to_string()))),
            None => {
                let dirs: Vec<String> = sessions::search_dirs(&s.opts.session_dirs).iter().map(|d| d.display().to_string()).collect();
                Err(err(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "session {resume} was not found in: {} (the server runs as {}). Grant it read access to the folder that holds the session with deploy\\grant-sessions.ps1 -Folder <path> (run elevated), or upload the .jsonl file instead (on your machine it is %USERPROFILE%\\.claude\\projects\\<folder>\\{resume}.jsonl).",
                        dirs.join(", "),
                        server_account()
                    ),
                ))
            }
        };
    }
    if resume.to_ascii_lowercase().ends_with(".jsonl") {
        if p.role < Role::Admin {
            return Err(err(StatusCode::FORBIDDEN, "only admins can resume from a file path; give a session id or upload the file"));
        }
        let path = std::path::PathBuf::from(resume);
        if !path.is_file() {
            return Err(err(
                StatusCode::BAD_REQUEST,
                format!(
                    "`{resume}` is not a file the server can read (paths are opened on the server, as {}, which can't read other users' profiles). To use a file from your machine, upload it with Choose File instead.",
                    server_account()
                ),
            ));
        }
        let expected = path.file_stem().map(|s| s.to_string_lossy().to_string()).filter(|s| sessions::is_session_id(s));
        return Ok((path, expected));
    }
    Err(err(StatusCode::BAD_REQUEST, "resume must be a Claude Code session id (a UUID) or the path of a .jsonl transcript"))
}

pub(crate) async fn create_project(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(b): Json<NewProject>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    require_prime_role(&s, &p)?;
    let ws = b.workspace.as_deref().map(str::trim).filter(|w| !w.is_empty());
    crate::check_workspace(&s.opts, &p, ws)?;
    let workspace = match ws {
        Some(w) => std::path::PathBuf::from(w),
        None => s.engine.config().default_workspace.clone(),
    };
    if !workspace.is_dir() {
        return Err(err(StatusCode::BAD_REQUEST, format!("workspace `{}` is not a directory", workspace.display())));
    }
    let workspace = std::fs::canonicalize(&workspace).map(|c| {
        let t = c.to_string_lossy().to_string();
        std::path::PathBuf::from(t.strip_prefix(r"\\?\").unwrap_or(&t))
    });
    let workspace = workspace.map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    // Install the session before creating the project, so a bad one creates nothing.
    let resumed = match b.resume.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
        Some(r) => {
            let (file, expected) = resolve_session(&s, &p, r)?;
            Some(sessions::install_session_file(&workspace, &file, expected.as_deref()).map_err(internal)?)
        }
        None => None,
    };
    let project = s.engine.projects().create(&b.name, b.description, &workspace, Some(p.username.clone())).map_err(internal)?;
    tracing::info!("{} created project {}", p.username, project.id);
    let project = match resumed {
        Some(sid) => {
            s.chat.resume_from(&project.id, &sid, &p.username).map_err(internal)?;
            s.engine.projects().get(&project.id).unwrap_or(project)
        }
        None => project,
    };
    Ok((StatusCode::CREATED, Json(serde_json::to_value(project).unwrap_or_default())))
}

pub(crate) async fn get_project(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let project = s.engine.projects().get(&id).ok_or_else(|| not_found(&id))?;
    let pipelines = s.engine.project_pipelines(&id).list_pipelines();
    let chat: ChatStatus = s.chat.status(&id);
    let worktrees = if project.worktrees.is_empty() {
        vec![]
    } else {
        let e = s.engine.clone();
        let pid = id.clone();
        tokio::task::spawn_blocking(move || e.worktree_infos(&pid, None).unwrap_or_default()).await.unwrap_or_default()
    };
    Ok(Json(json!({
        "project": forge_engine::worker_types::project_json(&project),
        "worktrees": worktrees,
        "pipelines": pipelines,
        "runs": project_runs(&s, &id),
        "chat": chat,
    })))
}

#[derive(Deserialize)]
pub(crate) struct ProjectPatch {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    /// Model for Prime; empty string = default.
    #[serde(default)]
    prime_model: Option<String>,
    /// Archive (read-only) or restore the project.
    #[serde(default)]
    archived: Option<bool>,
    /// Allow Prime to edit the workspace (true) or make it read-only (false).
    #[serde(default)]
    prime_can_edit: Option<bool>,
    /// Env var templates for runs in a worktree (replaces the whole map).
    #[serde(default)]
    worktree_env: Option<indexmap::IndexMap<String, String>>,
    /// Folder templates deleted when a worktree is merged/removed (replaces the list; `[]` turns the
    /// default off). Default (unset): the `CARGO_TARGET_DIR` template of `worktree_env`.
    #[serde(default)]
    worktree_cleanup: Option<Vec<String>>,
    /// Absolute folder for NEW worktrees; empty string clears it (back to the data dir).
    #[serde(default)]
    worktrees_dir: Option<String>,
    /// Committer identity `{name, email}` for commits Forge makes; `{}` clears it.
    #[serde(default)]
    git_identity: Option<Value>,
    /// Knowledge base settings `{auto_recall?, k?}`.
    #[serde(default)]
    knowledge: Option<Value>,
    /// Rules added to every worker's prompt (max 4000 chars; empty clears). Readable by every
    /// signed-in user: no secrets.
    #[serde(default)]
    worker_context: Option<String>,
}

/// Parse `{auto_recall?: bool, k?: 1..=10}`.
pub(crate) fn knowledge_from_json(v: &Value) -> Result<(Option<bool>, Option<usize>), String> {
    let o = v.as_object().ok_or("knowledge must be an object {auto_recall?, k?}")?;
    if let Some(k) = o.keys().find(|k| *k != "auto_recall" && *k != "k") {
        return Err(format!("knowledge: unknown field `{k}`"));
    }
    let auto = match o.get("auto_recall") {
        None => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return Err("knowledge.auto_recall must be true or false".into()),
    };
    let k = match o.get("k") {
        None => None,
        Some(n) => match n.as_u64() {
            Some(n) if (1..=forge_engine::knowledge::MAX_AUTO_K as u64).contains(&n) => Some(n as usize),
            _ => return Err(format!("knowledge.k must be an integer from 1 to {}", forge_engine::knowledge::MAX_AUTO_K)),
        },
    };
    Ok((auto, k))
}

pub(crate) async fn update_project(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(b): Json<ProjectPatch>,
) -> ApiResult<Json<Value>> {
    require_prime_role(&s, &p)?;
    let current = s.engine.projects().get(&id).ok_or_else(|| not_found(&id))?;
    let archive_change = b.archived.filter(|a| *a != current.archived_at.is_some());
    if archive_change == Some(true) {
        if project_runs(&s, &id).iter().any(|r| r.status == RunStatus::Running) {
            return Err(err(StatusCode::CONFLICT, "the project has active runs; wait for them or cancel them first"));
        }
        if s.chat.status(&id).busy {
            return Err(err(StatusCode::CONFLICT, "Prime is working; stop it first"));
        }
    }
    if let Some(env) = &b.worktree_env {
        forge_engine::worktrees::validate_worktree_env(env).map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    }
    if let Some(list) = &b.worktree_cleanup {
        s.engine.validate_worktree_cleanup(&id, list).map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    }
    let worktrees_dir = match &b.worktrees_dir {
        Some(d) => Some(s.engine.validate_worktrees_dir(&id, d).map_err(|e| err(StatusCode::BAD_REQUEST, e))?),
        None => None,
    };
    let git_identity = match &b.git_identity {
        Some(v) => Some(forge_engine::projects::GitIdentity::from_json(v).map_err(|e| err(StatusCode::BAD_REQUEST, e))?),
        None => None,
    };
    let knowledge = match &b.knowledge {
        Some(v) => Some(knowledge_from_json(v).map_err(|e| err(StatusCode::BAD_REQUEST, e))?),
        None => None,
    };
    let worker_context = match &b.worker_context {
        Some(c) => Some(forge_engine::projects::normalize_worker_context(c).map_err(|e| err(StatusCode::BAD_REQUEST, e))?),
        None => None,
    };
    let edit_change = b.prime_can_edit.filter(|e| *e != current.prime.can_edit);
    if b.name.as_deref().is_some_and(|n| n.trim().is_empty()) {
        return Err(err(StatusCode::BAD_REQUEST, "name can't be empty"));
    }
    let project = s
        .engine
        .projects()
        .update(&id, |proj| {
            if let Some(n) = b.name {
                proj.name = n.trim().to_string();
            }
            if let Some(d) = b.description {
                proj.description = Some(d).filter(|d| !d.trim().is_empty());
            }
            if let Some(m) = b.prime_model {
                proj.prime.model = Some(m).filter(|m| !m.trim().is_empty());
            }
            if let Some(e) = edit_change {
                proj.prime.can_edit = e;
            }
            if let Some(a) = archive_change {
                proj.archived_at = a.then(chrono::Utc::now);
            }
            if let Some(env) = b.worktree_env {
                proj.worktree_env = env;
            }
            if let Some(list) = b.worktree_cleanup {
                proj.worktree_cleanup = Some(list);
            }
            if let Some(d) = worktrees_dir {
                proj.worktrees_dir = d;
            }
            if let Some(g) = git_identity {
                proj.git_identity = g;
            }
            if let Some(c) = worker_context {
                proj.worker_context = c;
            }
            if let Some((a, k)) = knowledge {
                if let Some(a) = a {
                    proj.knowledge.auto_recall = a;
                }
                if let Some(k) = k {
                    proj.knowledge.k = k;
                }
            }
        })
        .map_err(internal)?;
    if let Some(a) = archive_change {
        let text = if a { format!("Project archived by {}", p.username) } else { format!("Project restored by {}", p.username) };
        s.chat.notice(&id, text, "info", None);
        tracing::info!("{} {} project {id}", p.username, if a { "archived" } else { "restored" });
    }
    if let Some(e) = edit_change {
        let text = if e { format!("{} allowed Prime to edit the workspace", p.username) } else { format!("{} made Prime read-only", p.username) };
        s.chat.notice(&id, text, "info", None);
    }
    Ok(Json(forge_engine::worker_types::project_json(&project)))
}

pub(crate) async fn delete_project(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    if p.role < Role::Admin {
        return Err(err(StatusCode::FORBIDDEN, "deleting a project requires the admin role"));
    }
    if s.engine.projects().get(&id).is_none() {
        return Err(not_found(&id));
    }
    if project_runs(&s, &id).iter().any(|r| r.status == RunStatus::Running) {
        return Err(err(StatusCode::CONFLICT, "the project has active runs"));
    }
    if s.chat.status(&id).busy {
        return Err(err(StatusCode::CONFLICT, "Prime is working; stop it first"));
    }
    s.chat.close(&id);
    s.engine.projects().delete(&id).map_err(internal)?;
    tracing::info!("{} deleted project {id}", p.username);
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
pub(crate) struct ImportQuery {
    /// Use a session the server can read (id or admin path) instead of an uploaded body.
    session: Option<String>,
}

/// Upload a Claude Code transcript (`.jsonl`) for Prime to continue, or name one
/// the server can read (`?session=<id>`).
pub(crate) async fn import_prime_session(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Query(q): Query<ImportQuery>,
    body: axum::body::Bytes,
) -> ApiResult<Json<Value>> {
    require_prime_role(&s, &p)?;
    let project = s.engine.projects().get(&id).ok_or_else(|| not_found(&id))?;
    if project.archived_at.is_some() {
        return Err(err(StatusCode::CONFLICT, "the project is archived"));
    }
    if s.chat.status(&id).busy {
        return Err(err(StatusCode::CONFLICT, "Prime is working; stop it first"));
    }
    let sid = if let Some(resume) = q.session.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
        // A session id (or, for admins, a server path) the server can read itself: no upload.
        let (file, expected) = resolve_session(&s, &p, resume)?;
        sessions::install_session_file(std::path::Path::new(&project.workspace), &file, expected.as_deref()).map_err(internal)?
    } else {
        // Borrow the received bytes as text: no second copy of a large transcript.
        let text = std::str::from_utf8(&body).map_err(|_| err(StatusCode::BAD_REQUEST, "the transcript is not valid UTF-8"))?;
        sessions::install_session(std::path::Path::new(&project.workspace), text, None).map_err(internal)?
    };
    s.chat.resume_from(&id, &sid, &p.username).map_err(internal)?;
    tracing::info!("{} attached session {sid} to project {id}", p.username);
    Ok(Json(json!({"ok": true, "session_id": sid})))
}

pub(crate) async fn get_project_pipeline(State(s): State<AppState>, Path((id, name)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    if s.engine.projects().get(&id).is_none() {
        return Err(not_found(&id));
    }
    let detail = s
        .engine
        .project_pipelines(&id)
        .pipeline(&name)
        .ok_or_else(|| EngineError::NotFound(format!("pipeline `{name}` not found in project `{id}`")))?;
    Ok(Json(serde_json::to_value(detail).unwrap_or_default()))
}

#[derive(Deserialize)]
pub(crate) struct ResetQuery {
    /// Absent: reset every instance. A worktree id, or `main` / empty for the main workspace.
    worktree: Option<String>,
}

pub(crate) async fn reset_worker(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((id, name)): Path<(String, String)>,
    Query(q): Query<ResetQuery>,
) -> ApiResult<Json<Value>> {
    require_prime_role(&s, &p)?;
    let instance = q.worktree.as_deref().map(|w| if w == "main" { "" } else { w });
    let w = s.engine.projects().reset_worker(&id, &name, instance).map_err(|e| {
        let m = format!("{e:#}");
        err(if m.contains("busy") { StatusCode::CONFLICT } else { StatusCode::NOT_FOUND }, m)
    })?;
    let what = match instance {
        None => String::new(),
        Some("") => " (main workspace)".to_string(),
        Some(wt) => format!(" (worktree `{wt}`)"),
    };
    s.chat.notice(&id, format!("{} reset worker `{name}`{what}: it starts with a fresh memory", p.username), "info", None);
    Ok(Json(serde_json::to_value(w).unwrap_or_default()))
}

/// The built-in worker types (any signed-in user).
pub(crate) async fn worker_types() -> Json<Value> {
    Json(forge_engine::worker_types::types_json())
}

#[derive(Deserialize)]
pub(crate) struct NewWorker {
    name: String,
    #[serde(rename = "type")]
    worker_type: String,
    /// Extra instructions on top of the type's role.
    #[serde(default)]
    role: Option<String>,
}

/// `POST /api/projects/{id}/workers {name, type, role?}`: add a worker from a built-in type.
pub(crate) async fn create_worker(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(b): Json<NewWorker>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    require_prime_role(&s, &p)?;
    let projects = s.engine.projects();
    let Some(pr) = projects.get(&id) else {
        return Err(not_found(&id));
    };
    let name = b.name.trim();
    if !forge_engine::projects::valid_name(name) {
        return Err(err(StatusCode::BAD_REQUEST, "worker name must be lowercase letters, digits, `-` or `_`"));
    }
    if b.worker_type.trim().is_empty() || forge_engine::worker_types::worker_type(b.worker_type.trim()).is_none() {
        return Err(err(StatusCode::BAD_REQUEST, forge_engine::worker_types::unknown_type_error(b.worker_type.trim())));
    }
    if pr.workers.contains_key(name) {
        return Err(err(StatusCode::CONFLICT, format!("worker `{name}` already exists")));
    }
    let def = forge_engine::projects::WorkerDefaults {
        role: b.role.unwrap_or_default().trim().to_string(),
        worker_type: Some(b.worker_type.trim().to_string()),
        ..Default::default()
    };
    let w = projects.define_worker(&id, def, name).map_err(|e| err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    s.chat.notice(&id, format!("{} added worker `{name}` (type `{}`)", p.username, b.worker_type.trim()), "info", None);
    let pr = projects.get(&id).ok_or_else(|| not_found(&id))?;
    Ok((StatusCode::CREATED, Json(forge_engine::worker_types::worker_json(&w, &pr))))
}

#[derive(Deserialize)]
pub(crate) struct WorkerPatch {
    #[serde(default)]
    labels: Option<Vec<String>>,
    /// Role marker (`investigator`); empty string clears it.
    #[serde(default)]
    kind: Option<String>,
    /// Worktree id of the instance; omitted, "" or "main" = the main workspace.
    #[serde(default)]
    worktree: Option<String>,
}

pub(crate) async fn patch_worker(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((id, name)): Path<(String, String)>,
    Json(b): Json<WorkerPatch>,
) -> ApiResult<Json<Value>> {
    require_prime_role(&s, &p)?;
    let projects = s.engine.projects();
    let Some(pr) = projects.get(&id) else {
        return Err(err(StatusCode::NOT_FOUND, format!("project {id} not found")));
    };
    if !pr.workers.contains_key(&name) {
        return Err(err(StatusCode::NOT_FOUND, format!("worker {name} not found")));
    }
    let wt = match b.worktree.as_deref().map(str::trim) {
        None | Some("") | Some("main") => String::new(),
        Some(w) => w.to_string(),
    };
    if !wt.is_empty() && !pr.worktrees.contains_key(&wt) {
        return Err(err(StatusCode::NOT_FOUND, format!("worktree {wt} not found")));
    }
    if b.labels.is_none() && b.kind.is_none() {
        return Err(err(StatusCode::BAD_REQUEST, "give `labels` and/or `kind`"));
    }
    let kind = match b.kind.as_deref() {
        Some(k) => Some(forge_engine::projects::normalize_kind(Some(k)).map_err(|e| err(StatusCode::BAD_REQUEST, e))?),
        None => None,
    };
    let mut w = pr.workers[&name].clone();
    if let Some(labels) = &b.labels {
        w = projects.set_instance_labels(&id, &name, &wt, labels).map_err(|e| err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    }
    if let Some(kind) = kind {
        w = projects.update_worker(&id, &name, |w| w.kind = kind).map_err(|e| err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    }
    Ok(Json(serde_json::to_value(w).unwrap_or_default()))
}

pub(crate) async fn delete_worker(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((id, name)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    require_prime_role(&s, &p)?;
    s.engine.projects().remove_worker(&id, &name).map_err(|e| err(StatusCode::CONFLICT, format!("{e:#}")))?;
    Ok(Json(json!({"ok": true})))
}

// -- worktrees ----------------------------------------------------------------

pub(crate) async fn list_worktrees(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let e = s.engine.clone();
    let list = tokio::task::spawn_blocking(move || e.list_worktrees(&id, None)).await.map_err(|e| internal(e.into()))??;
    Ok(Json(json!({"worktrees": list})))
}

#[derive(Deserialize)]
pub(crate) struct NewWorktree {
    worker: String,
    name: String,
    #[serde(default)]
    base: Option<String>,
    #[serde(default)]
    labels: Vec<String>,
}

pub(crate) async fn create_worktree(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(b): Json<NewWorktree>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    require_prime_role(&s, &p)?;
    let e = s.engine.clone();
    let pid = id.clone();
    let info = tokio::task::spawn_blocking(move || e.create_worktree_labeled(&pid, &b.worker, &b.name, b.base.as_deref(), &b.labels))
        .await
        .map_err(|e| internal(e.into()))??;
    s.chat.notice(&id, format!("{} created worktree `{}` (branch `{}` from `{}`)", p.username, info.id, info.branch, info.base), "info", None);
    Ok((StatusCode::CREATED, Json(serde_json::to_value(info).unwrap_or_default())))
}

#[derive(Deserialize, Default)]
pub(crate) struct MergeBody {
    /// Keep the worktree and branch after merging.
    #[serde(default)]
    keep: bool,
}

pub(crate) async fn merge_worktree(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((id, worker, name)): Path<(String, String, String)>,
    body: Option<Json<MergeBody>>,
) -> ApiResult<Json<Value>> {
    require_prime_role(&s, &p)?;
    let keep = body.is_some_and(|b| b.0.keep);
    let e = s.engine.clone();
    let (pid, wid) = (id.clone(), format!("{worker}/{name}"));
    let rep = tokio::task::spawn_blocking(move || e.merge_worktree(&pid, &wid, keep)).await.map_err(|e| internal(e.into()))??;
    s.chat.notice(
        &id,
        format!("{} merged worktree `{}` into `{}` ({} commit(s)){}", p.username, rep.id, rep.base, rep.commits, if rep.kept { "" } else { "; worktree and branch removed" }) + &note(rep.removed.cleanup_note()),
        "info",
        None,
    );
    Ok(Json(serde_json::to_value(rep).unwrap_or_default()))
}

#[derive(Deserialize)]
pub(crate) struct RemoveQuery {
    /// Delete the branch too (default true).
    delete_branch: Option<bool>,
    /// Discard uncommitted changes and unmerged commits.
    force: Option<bool>,
}

pub(crate) async fn remove_worktree(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((id, worker, name)): Path<(String, String, String)>,
    Query(q): Query<RemoveQuery>,
) -> ApiResult<Json<Value>> {
    require_prime_role(&s, &p)?;
    let e = s.engine.clone();
    let (pid, wid) = (id.clone(), format!("{worker}/{name}"));
    let (delete_branch, force) = (q.delete_branch.unwrap_or(true), q.force.unwrap_or(false));
    let w2 = wid.clone();
    let rem = tokio::task::spawn_blocking(move || e.remove_worktree(&pid, &w2, delete_branch, force)).await.map_err(|e| internal(e.into()))??;
    s.chat.notice(&id, format!("{} removed worktree `{wid}`{}", p.username, note(rem.cleanup_note())), "info", None);
    Ok(Json(serde_json::to_value(rem).unwrap_or_default()))
}

// -- chat -------------------------------------------------------------------

pub(crate) async fn get_chat(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let (seq, entries) = s.chat.entries(&id).map_err(|_| not_found(&id))?;
    Ok(Json(json!({"seq": seq, "entries": entries, "status": s.chat.status(&id)})))
}

#[derive(Deserialize)]
pub(crate) struct ChatImageRef {
    pub(crate) label: String,
    pub(crate) file: String,
}

#[derive(Deserialize)]
pub(crate) struct ChatBody {
    #[serde(default)]
    pub(crate) text: String,
    /// Images uploaded with `POST .../chat/images`; the text refers to them as `[label]`.
    #[serde(default)]
    pub(crate) images: Vec<ChatImageRef>,
}

/// Uploads are capped a little above the image limit so the handler can give a clear error.
pub(crate) const MAX_IMAGE_UPLOAD: usize = 6 * 1024 * 1024;

/// Upload a chat image (the raw bytes). The type is sniffed from the bytes.
pub(crate) async fn upload_chat_image(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult<Json<Value>> {
    require_prime_role(&s, &p)?;
    let project = s.engine.projects().get(&id).ok_or_else(|| not_found(&id))?;
    if project.archived_at.is_some() {
        return Err(err(StatusCode::CONFLICT, "the project is archived"));
    }
    if body.len() > forge_engine::chat::MAX_IMAGE_BYTES {
        return Err(err(StatusCode::PAYLOAD_TOO_LARGE, format!("the image is larger than {} MB", forge_engine::chat::MAX_IMAGE_BYTES / (1024 * 1024))));
    }
    let (file, media_type) = s.chat.save_image(&id, &body).map_err(|e| err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    let url = format!("api/projects/{id}/chat/images/{file}");
    Ok(Json(json!({"file": file, "media_type": media_type, "url": url})))
}

/// Serve a chat image (viewer access, like the chat itself).
pub(crate) async fn get_chat_image(State(s): State<AppState>, Path((id, file)): Path<(String, String)>) -> ApiResult<axum::response::Response> {
    use axum::http::header;
    use axum::response::IntoResponse;
    // Strict names only (`<uuid>.<ext>`): nothing else can reach the filesystem.
    let media = forge_engine::chat::valid_image_file(&file).ok_or_else(|| err(StatusCode::NOT_FOUND, "image not found"))?;
    if s.engine.projects().get(&id).is_none() {
        return Err(not_found(&id));
    }
    let bytes = std::fs::read(s.chat.image_path(&id, &file)).map_err(|_| err(StatusCode::NOT_FOUND, "image not found"))?;
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, media),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "private, max-age=31536000, immutable"),
        ],
        bytes,
    )
        .into_response())
}

pub(crate) async fn post_chat(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(b): Json<ChatBody>,
) -> ApiResult<Json<Value>> {
    require_prime_role(&s, &p)?;
    if s.engine.projects().get(&id).is_none() {
        return Err(not_found(&id));
    }
    let mut images = Vec::new();
    for i in b.images {
        let media = forge_engine::chat::valid_image_file(&i.file).ok_or_else(|| err(StatusCode::BAD_REQUEST, format!("invalid image file `{}`", i.file)))?;
        images.push(forge_engine::ChatImage { label: i.label, file: i.file, media_type: media.to_string() });
    }
    let delivery = s.chat.send_user(&id, &b.text, &p.username, images).map_err(|e| err(StatusCode::CONFLICT, format!("{e:#}")))?;
    use forge_engine::chat::Delivery;
    Ok(Json(json!({
        "ok": true,
        "queued": delivery == Delivery::Queued,
        "steered": delivery == Delivery::Steered
    })))
}

pub(crate) async fn stop_chat(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require_prime_role(&s, &p)?;
    s.chat.stop(&id, &p.username).map_err(|_| not_found(&id))?;
    Ok(Json(json!({"ok": true})))
}

pub(crate) async fn reset_chat(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require_prime_role(&s, &p)?;
    s.chat.reset(&id, &p.username).map_err(internal)?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize, Default)]
pub(crate) struct CompactBody {
    /// Optional focus for the summary (`/compact <instructions>`).
    #[serde(default)]
    pub instructions: Option<String>,
}

/// `POST /projects/{id}/chat/compact`: compact Prime's Claude Code session (UI only; Prime has no tool for it).
pub(crate) async fn compact_chat(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>, body: axum::body::Bytes) -> ApiResult<Json<Value>> {
    require_prime_role(&s, &p)?;
    if s.engine.projects().get(&id).is_none() {
        return Err(not_found(&id));
    }
    let instructions = parse_compact_body(&body)?;
    s.chat.compact(&id, instructions.as_deref(), &p.username).map_err(|e| err(StatusCode::CONFLICT, format!("{e:#}")))?;
    Ok(Json(json!({"ok": true})))
}

struct ChatSse {
    s: AppState,
    id: String,
    with_questions: bool,
    rx: tokio::sync::broadcast::Receiver<ChatEvent>,
    pending: Option<Event>,
}

/// `with_questions`: the questions are the same data as `GET /projects/{id}/questions`, which
/// needs the prime role; the chat stream itself stays viewer-readable, so below that role the
/// snapshot carries none.
fn chat_snapshot(s: &AppState, id: &str, with_questions: bool) -> Option<(Event, tokio::sync::broadcast::Receiver<ChatEvent>)> {
    let (seq, entries, status, rx) = s.chat.subscribe(id).ok()?;
    let runs = project_runs(s, id);
    let questions = if with_questions { recent_questions(s.engine.question_views(id, None)) } else { Vec::new() };
    let data = json!({"seq": seq, "entries": entries, "status": status, "runs": runs, "questions": questions});
    Some((Event::default().event("snapshot").data(data.to_string()), rx))
}

pub(crate) async fn chat_events(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let with_questions = p.role >= s.opts.prime_role;
    let (snapshot, rx) = chat_snapshot(&s, &id, with_questions).ok_or_else(|| not_found(&id))?;
    let st = ChatSse { s, id, with_questions, rx, pending: Some(snapshot) };
    let stream = futures::stream::unfold(st, |mut st| async move {
        if let Some(ev) = st.pending.take() {
            return Some((Ok(ev), st));
        }
        match st.rx.recv().await {
            Ok(ev) => {
                let data = serde_json::to_string(&ev).unwrap_or_default();
                Some((Ok(Event::default().event("event").data(data)), st))
            }
            Err(RecvError::Lagged(_)) => {
                let (snapshot, rx) = chat_snapshot(&st.s, &st.id, st.with_questions)?;
                st.rx = rx;
                Some((Ok(snapshot), st))
            }
            Err(RecvError::Closed) => None,
        }
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

// ---------------------------------------------------------------------------
// Questions agents ask the user (see docs/ask-human.md)
// ---------------------------------------------------------------------------

use forge_engine::questions::{Answer, QuestionError, Reply};

/// Resolved questions shown besides the open ones.
const RECENT_QUESTIONS: usize = 50;

fn question_error(e: QuestionError) -> ApiError {
    match e {
        QuestionError::NotFound(m) => err(StatusCode::NOT_FOUND, m),
        QuestionError::Closed(m) => err(StatusCode::CONFLICT, m),
        QuestionError::Invalid(m) => err(StatusCode::BAD_REQUEST, m),
    }
}

/// Open questions and the most recent resolved ones, oldest first.
pub(crate) fn recent_questions(views: Vec<forge_engine::engine::QuestionView>) -> Vec<forge_engine::engine::QuestionView> {
    use forge_engine::questions::QuestionStatus;
    let closed = views.iter().filter(|v| v.question.status != QuestionStatus::Open).count();
    let mut skip = closed.saturating_sub(RECENT_QUESTIONS);
    views
        .into_iter()
        .filter(|v| {
            if v.question.status == QuestionStatus::Open {
                return true;
            }
            if skip > 0 {
                skip -= 1;
                return false;
            }
            true
        })
        .collect()
}

#[derive(Deserialize)]
pub(crate) struct AnswerBody {
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default)]
    pub text: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct DismissBody {
    #[serde(default)]
    pub explanation: String,
}

pub(crate) fn answer_in(s: &AppState, scope: &str, qid: &str, b: AnswerBody, by: &str) -> ApiResult<Json<Value>> {
    let q = s.engine.questions().resolve(scope, qid, Reply::Answer(Answer { choices: b.choices, text: b.text }), by).map_err(question_error)?;
    Ok(Json(json!({"ok": true, "question": q})))
}

pub(crate) fn dismiss_in(s: &AppState, scope: &str, qid: &str, b: DismissBody, by: &str) -> ApiResult<Json<Value>> {
    let q = s.engine.questions().resolve(scope, qid, Reply::Dismiss(b.explanation), by).map_err(question_error)?;
    Ok(Json(json!({"ok": true, "question": q})))
}

pub(crate) async fn list_questions(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require_prime_role(&s, &p)?;
    if s.engine.projects().get(&id).is_none() {
        return Err(not_found(&id));
    }
    Ok(Json(json!({"questions": recent_questions(s.engine.question_views(&id, None))})))
}

pub(crate) async fn answer_question(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((id, qid)): Path<(String, String)>,
    Json(b): Json<AnswerBody>,
) -> ApiResult<Json<Value>> {
    require_prime_role(&s, &p)?;
    if s.engine.projects().get(&id).is_none() {
        return Err(not_found(&id));
    }
    answer_in(&s, &id, &qid, b, &p.username)
}

pub(crate) async fn dismiss_question(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((id, qid)): Path<(String, String)>,
    Json(b): Json<DismissBody>,
) -> ApiResult<Json<Value>> {
    require_prime_role(&s, &p)?;
    if s.engine.projects().get(&id).is_none() {
        return Err(not_found(&id));
    }
    dismiss_in(&s, &id, &qid, b, &p.username)
}

// ---------------------------------------------------------------------------
// Events (see docs/events.md)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct EventsQuery {
    limit: Option<usize>,
    /// Event type prefix, e.g. `run.` or `page.click`.
    #[serde(rename = "type")]
    type_prefix: Option<String>,
    /// Source kind: schedule | webhook | run | page | question | manual | system.
    source: Option<String>,
}

/// `GET /api/projects/{id}/events?limit=&type=&source=`: the newest events, oldest first.
pub(crate) async fn list_events(State(s): State<AppState>, Path(id): Path<String>, Query(q): Query<EventsQuery>) -> ApiResult<Json<Value>> {
    if s.engine.projects().get(&id).is_none() {
        return Err(not_found(&id));
    }
    let source = match q.source.as_deref().filter(|s| !s.is_empty()) {
        None => None,
        Some(k) => Some(forge_engine::events::EventSourceKind::parse(k).ok_or_else(|| err(StatusCode::BAD_REQUEST, format!("unknown source kind `{k}`")))?),
    };
    let filter = forge_engine::events::EventFilter { type_prefix: q.type_prefix.filter(|t| !t.is_empty()), source };
    let events = s.engine.events().recent(&id, q.limit.unwrap_or(50).clamp(1, 500), &filter);
    Ok(Json(json!({"events": events})))
}

// -- agent activity -----------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct ActivityQuery {
    /// Absent: every instance. A worktree id, or `main` / empty for the main workspace.
    worktree: Option<String>,
    limit: Option<usize>,
}

pub(crate) async fn worker_activity(
    State(s): State<AppState>,
    Path((id, name)): Path<(String, String)>,
    Query(q): Query<ActivityQuery>,
) -> ApiResult<Json<Value>> {
    let limit = q.limit.unwrap_or(forge_engine::activity::DEFAULT_LIMIT);
    let (w, instances) = s.engine.worker_activity(&id, &name, q.worktree.as_deref(), limit)?;
    Ok(Json(json!({
        "kind": "worker",
        "name": w.name,
        "model": w.model,
        "role": w.role,
        "total_cost_usd": instances.iter().map(|i| i.totals.cost_total_usd).sum::<f64>(),
        "instances": instances,
    })))
}

pub(crate) async fn prime_activity(State(s): State<AppState>, Path(id): Path<String>, Query(q): Query<ActivityQuery>) -> ApiResult<Json<Value>> {
    let (_, entries) = s.chat.entries(&id).map_err(|_| not_found(&id))?;
    let status = s.chat.status(&id);
    let limit = q.limit.unwrap_or(forge_engine::activity::DEFAULT_LIMIT);
    let mut inst = forge_engine::activity::prime_activity(&entries, status.busy, status.session_id, chrono::Utc::now(), limit);
    inst.last_turn = status.last_turn;
    Ok(Json(json!({
        "kind": "prime",
        "name": "prime",
        "model": Value::Null,
        "role": "",
        "total_cost_usd": inst.totals.cost_total_usd,
        "instances": [inst],
    })))
}

/// A cleanup report as a `; ...` suffix for a chat notice (nothing when empty).
pub(crate) fn note(s: String) -> String {
    if s.is_empty() {
        s
    } else {
        format!("; {s}")
    }
}

/// The optional body of a compact request: empty, or `{"instructions": "..."}`.
pub(crate) fn parse_compact_body(body: &[u8]) -> ApiResult<Option<String>> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    let b: CompactBody = serde_json::from_slice(body).map_err(|e| err(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    Ok(b.instructions)
}

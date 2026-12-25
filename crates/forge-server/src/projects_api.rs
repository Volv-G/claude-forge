//! `/api/projects/...`: projects, their workers and pipelines, and the Prime chat.

use crate::auth::{Principal, Role};
use crate::support::{chat_files, chat_images, require, snapshot_stream, ChatFileRef, ChatImageRef, Need};
use crate::error::not_found;
use crate::{err, ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, Sse};
use axum::routing::{get, post};
use axum::Router;
use axum::{Extension, Json};
use forge_engine::chat::{ChatEvent, ChatStatus, SendUser};
use forge_engine::types::code_context::{CodeContext, PlaceInfo};
use forge_engine::sessions;
use forge_engine::{EngineError, RunStatus, RunSummary};
use futures::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;

fn project_runs(s: &AppState, id: &str) -> Vec<RunSummary> {
    s.engine.list_runs().into_iter().filter(|r| r.project_id.as_deref() == Some(id)).collect()
}

/// `GET /api/activity`: everything working right now (cheap, in-memory): running runs,
/// busy worker instances and Primes mid-turn (plus the overseer for those who may use it),
/// and the ids of paused and archived projects (the UI's active-projects badge skips them).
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
    let paused: Vec<&str> = projects.iter().filter(|pr| pr.archived_at.is_none() && pr.paused_at.is_some()).map(|pr| pr.id.as_str()).collect();
    let archived: Vec<&str> = projects.iter().filter(|pr| pr.archived_at.is_some()).map(|pr| pr.id.as_str()).collect();
    Json(json!({"runs": runs, "workers": workers, "primes": primes, "overseer": overseer, "paused_projects": paused, "archived_projects": archived}))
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
            // Open questions the user should answer (not those the overseer still triages).
            let open_questions = s.engine.questions().list(&p.id).iter().filter(|q| q.status == forge_engine::questions::QuestionStatus::Open && !q.with_overseer()).count();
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
                "last_turn": status.last_turn,
                "busy_workers": p.workers.values().map(|w| w.instances.values().filter(|i| i.busy).count()).sum::<usize>(),
                "last_run_status": mine.iter().max_by_key(|r| r.created_at).map(|r| r.status),
                "last_run_at": last_run,
                "open_questions": open_questions,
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
    require(&s, &p, Need::Prime, "projects and Prime require")?;
    let ws = b.workspace.as_deref().map(str::trim).filter(|w| !w.is_empty());
    crate::runs_api::check_workspace(&s.opts, &p, ws)?;
    // The session is resolved (and any bad one refused) before the project is created.
    let resume_file = match b.resume.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
        Some(r) => Some(resolve_session(&s, &p, r)?),
        None => None,
    };
    let (engine, new) = (s.engine.clone(), forge_engine::engine::NewProject { name: b.name.clone(), description: b.description.clone(), workspace: ws.map(std::path::PathBuf::from), resume_file, created_by: p.username.clone() });
    let (project, resumed) = s.blocking(move || engine.create_project(new)).await?.map_err(|m| err(StatusCode::BAD_REQUEST, m))?;
    tracing::info!("{} created project {}", p.username, project.id);
    let project = match resumed {
        Some(sid) => {
            s.chat.resume_from(&project.id, &sid, &p.username)?;
            s.engine.projects().get(&project.id).unwrap_or(project)
        }
        None => project,
    };
    Ok((StatusCode::CREATED, Json(serde_json::to_value(project).unwrap_or_default())))
}

pub(crate) async fn get_project(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let project = s.engine.projects().get(&id).ok_or_else(|| not_found(&id))?;
    // The project's own copies, each compared with the built-in of its name (if there is one).
    let own = s.engine.project_pipelines(&id);
    let builtin = s.engine.builtin_library();
    let pipelines: Vec<Value> = own
        .list_pipelines()
        .iter()
        .map(|e| {
            let mut v = serde_json::to_value(e).unwrap_or_default();
            if let Some(c) = forge_engine::library::compare_to_builtin(&own, &builtin, &e.name) {
                v["compared_to_builtin"] = serde_json::to_value(c).unwrap_or_default();
            }
            v
        })
        .collect();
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
pub(crate) struct ProjectPatchBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    /// Model for Prime; empty string = default.
    #[serde(default)]
    prime_model: Option<String>,
    /// Effort for Prime; empty string = default.
    #[serde(default)]
    prime_effort: Option<String>,
    /// Model settings `{type_defaults?, selection?, allowed?}` (see ProjectPatch::models).
    #[serde(default)]
    models: Option<Value>,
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
    /// Build folders of new worktrees seeded from a template folder: `[{from, to}]` (replaces the list; `[]` turns
    /// it off; an empty `to` means the `CARGO_TARGET_DIR` template of `worktree_env`).
    #[serde(default)]
    worktree_seed: Option<Vec<forge_engine::projects::WorktreeSeed>>,
    /// Absolute folders file pins may point into (replaces the list; `[]` clears it): existing folders, not a
    /// drive root, the profile root or a system/Forge data/app folder.
    #[serde(default)]
    pin_roots: Option<Vec<String>>,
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
    /// Shared library settings `{pins?: {<name>: <version> | null}}` (merged; `null` unpins).
    #[serde(default)]
    library: Option<Value>,
    /// Toolchain settings `{commands?: {<key>: string | null}, env?, test_wrapper?}`.
    #[serde(default)]
    toolchain: Option<Value>,
    /// App instance settings `{start?, ready_path?, env?, seed?, cwd?, …}` (docs/screenshots.md).
    #[serde(default)]
    app: Option<Value>,
    /// Human review policy: `always`, `until_waived`, `never`; empty or `inherit` clears it.
    #[serde(default)]
    human_review: Option<String>,
    /// Attachment limits and type lists `{max_file_mb?, max_message_mb?, max_files_per_message?, max_project_mb?, max_files_per_page?, max_page_mb?, allow?, deny?}` (admin only).
    #[serde(default)]
    attachments: Option<forge_engine::attachments::AttachmentSettingsPatch>,
}

pub(crate) async fn update_project(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(b): Json<ProjectPatchBody>,
) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "projects and Prime require")?;
    let current = s.engine.projects().get(&id).ok_or_else(|| not_found(&id))?;
    let archive_change = b.archived.filter(|a| *a != current.archived_at.is_some());
    let edit_change = b.prime_can_edit.filter(|e| *e != current.prime.can_edit);
    if archive_change == Some(true) {
        crate::backlog_api::refuse_archive(&s, &id).map_err(|m| err(StatusCode::CONFLICT, m))?;
    }
    if b.attachments.is_some() && p.role < Role::Admin {
        return Err(err(StatusCode::FORBIDDEN, "changing the attachment settings requires the admin role"));
    }
    let prime_busy = archive_change == Some(true) && s.chat.status(&id).busy;
    let patch = forge_engine::projects::ProjectPatch {
        name: b.name,
        description: b.description,
        prime_model: b.prime_model,
        prime_can_edit: b.prime_can_edit,
        archived: b.archived,
        worktree_env: b.worktree_env,
        worktree_cleanup: b.worktree_cleanup,
        worktree_seed: b.worktree_seed,
        pin_roots: b.pin_roots,
        worktrees_dir: b.worktrees_dir,
        git_identity: b.git_identity,
        knowledge: b.knowledge,
        worker_context: b.worker_context,
        human_review: b.human_review,
        prime_effort: b.prime_effort,
        models: b.models,
        library: b.library,
        toolchain: b.toolchain,
        attachments: b.attachments,
        app: b.app,
    };
    let project = s.engine.patch_project(&id, patch, prime_busy).map_err(crate::ApiError::from)?;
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

#[derive(Deserialize)]
pub(crate) struct WorkspaceBody {
    #[serde(default)]
    workspace: Option<String>,
    /// Only check: report the plan (warnings, worktrees, shared folder) and change nothing.
    #[serde(default)]
    dry_run: bool,
    /// Remove the project's worktrees (folders and branches) instead of refusing.
    #[serde(default)]
    abandon_worktrees: bool,
    /// Allow a folder another project already uses.
    #[serde(default)]
    allow_shared: bool,
}

/// Apply a planned workspace change for `actor` (a user name or `overseer`): the engine's atomic update (workspace,
/// every worker session of every place, Prime's session, role rules naming the old folder), then the audit line,
/// the chat notice and Prime's chat reset. Shared by the REST route and the overseer's `set_workspace`.
pub(crate) async fn apply_workspace(
    s: &AppState,
    actor: &str,
    id: &str,
    plan: &forge_engine::engine::WorkspacePlan,
    confirm: forge_engine::engine::WorkspaceConfirm,
    prime_busy: bool,
) -> Result<forge_engine::projects::Project, forge_engine::ProjectError> {
    let (engine, pid, plan2) = (s.engine.clone(), id.to_string(), plan.clone());
    let project = tokio::task::spawn_blocking(move || {
        engine.apply_workspace_change(&pid, &plan2, confirm, prime_busy)
    })
    .await
    .map_err(|e| forge_engine::ProjectError::Internal(e.to_string()))??;
    tracing::info!(
        "workspace changed from {} to {} by {actor} (project {id})",
        plan.previous,
        plan.workspace
    );
    s.chat.notice(
        id,
        format!("{actor} changed the workspace from {} to {}. Prime starts a fresh session; every worker's session was reset.", plan.previous, plan.workspace),
        "info",
        None,
    );
    if let Err(e) = s.chat.reset(id, actor) {
        tracing::warn!("resetting Prime's chat of project {id} after a workspace change: {e}");
    }
    Ok(project)
}

/// `PUT /projects/{id}/workspace`: change the project's workspace folder (docs/projects.md). Prime has no tool
/// for it: only a signed-in human with the prime role reaches this route.
pub(crate) async fn set_workspace(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(b): Json<WorkspaceBody>,
) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "projects and Prime require")?;
    if s.engine.projects().get(&id).is_none() {
        return Err(not_found(&id));
    }
    let entry = b
        .workspace
        .as_deref()
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "`workspace` is required"))?;
    crate::runs_api::check_workspace(&s.opts, &p, Some(entry))?;
    let prime_busy = s.chat.status(&id).busy;
    let (engine, e) = (s.engine.clone(), entry.to_string());
    let pid = id.clone();
    let plan = s
        .blocking(move || engine.plan_workspace_change(&pid, &e, prime_busy))
        .await?
        .map_err(crate::ApiError::from)?;
    // The canonical folder must also be allowed for a non-admin (a link inside a root may lead out of it).
    crate::runs_api::check_workspace(&s.opts, &p, Some(&plan.workspace))?;
    if b.dry_run {
        return Ok(Json(json!({"applied": false, "plan": plan})));
    }
    if !plan.worktrees.is_empty() && !b.abandon_worktrees {
        return Err(crate::ApiError::Body(
            StatusCode::CONFLICT,
            json!({
                "error": format!("the project has worktrees of the old workspace ({}): merge or remove them first, or confirm abandoning them", plan.worktrees.iter().map(|w| w.id.as_str()).collect::<Vec<_>>().join(", ")),
                "code": "worktrees",
                "plan": plan,
            }),
        ));
    }
    if !plan.shared_with.is_empty() && !b.allow_shared {
        return Err(crate::ApiError::Body(
            StatusCode::CONFLICT,
            json!({"error": format!("the folder is already the workspace of: {}", plan.shared_with.join(", ")), "code": "shared", "plan": plan}),
        ));
    }
    let confirm = forge_engine::engine::WorkspaceConfirm {
        abandon_worktrees: b.abandon_worktrees,
        allow_shared: b.allow_shared,
    };
    let project = apply_workspace(&s, &p.username, &id, &plan, confirm, prime_busy)
        .await
        .map_err(crate::ApiError::from)?;
    Ok(Json(
        json!({"applied": true, "plan": plan, "project": forge_engine::worker_types::project_json(&project)}),
    ))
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
    // Attachments (possibly personal) are removed, not kept with the `.deleted-…` folder.
    let purge = s.engine.attachments().purge_scope(&id);
    s.engine.projects().delete(&id).map_err(|e| crate::ApiError::from(forge_engine::ProjectError::from(e)))?;
    tracing::info!("{} deleted project {id}", p.username);
    if let Err(e) = purge {
        tracing::warn!("project {id}: some attachments couldn't be removed: {e}");
        return Ok(Json(json!({"ok": true, "warning": format!("Some attachments couldn't be removed: {e}")})));
    }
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
    require(&s, &p, Need::Prime, "projects and Prime require")?;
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
        let ws = std::path::PathBuf::from(&project.workspace);
        s.blocking(move || sessions::install_session_file(&ws, &file, expected.as_deref())).await?.map_err(|e| crate::ApiError::from(forge_engine::ProjectError::from(e)))?
    } else {
        // Borrow the received bytes as text: no second copy of a large transcript.
        let text = std::str::from_utf8(&body).map_err(|_| err(StatusCode::BAD_REQUEST, "the transcript is not valid UTF-8"))?;
        sessions::install_session(std::path::Path::new(&project.workspace), text, None).map_err(|e| crate::ApiError::from(forge_engine::ProjectError::from(e)))?
    };
    s.chat.resume_from(&id, &sid, &p.username)?;
    tracing::info!("{} attached session {sid} to project {id}", p.username);
    Ok(Json(json!({"ok": true, "session_id": sid})))
}

/// `GET /projects/{id}/toolchain`: the settings, what detection finds and the effective commands
/// (main workspace).
pub(crate) async fn get_toolchain(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let e = s.engine.clone();
    let info = s.blocking(move || e.toolchain_info(&id)).await??;
    Ok(Json(serde_json::to_value(info).unwrap_or_default()))
}

pub(crate) async fn get_project_pipeline(State(s): State<AppState>, Path((id, name)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    if s.engine.projects().get(&id).is_none() {
        return Err(not_found(&id));
    }
    // A plain name is the project's own copy; a reference (`shared/x@2`, `builtin/x`) resolves in
    // the project's view.
    let lib = if name.contains(['/', '@']) { s.engine.project_library(&id) } else { s.engine.project_pipelines(&id) };
    let detail = lib
        .pipeline(&name)
        .ok_or_else(|| EngineError::NotFound(lib.resolve_error(&name).unwrap_or_else(|| format!("pipeline `{name}` not found in project `{id}`"))))?;
    Ok(Json(serde_json::to_value(detail).unwrap_or_default()))
}

#[derive(Deserialize)]
pub(crate) struct ResetQuery {
    /// Absent: reset every instance. A worktree id, or `main` / empty for the main workspace.
    worktree: Option<String>,
}

/// A blocking task that panicked or was cancelled (400, as before).
fn join_err(e: tokio::task::JoinError) -> crate::ApiError {
    forge_engine::ProjectError::Invalid(e.to_string()).into()
}

pub(crate) async fn reset_worker(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((id, name)): Path<(String, String)>,
    Query(q): Query<ResetQuery>,
) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "projects and Prime require")?;
    let instance = q.worktree.as_deref().map(|w| if w == "main" { "" } else { w });
    let w = s.engine.projects().reset_worker(&id, &name, instance).map_err(crate::ApiError::from)?;
    let what = match instance {
        None => String::new(),
        Some("") => " (main workspace)".to_string(),
        Some(wt) => format!(" (worktree `{wt}`)"),
    };
    s.chat.notice(&id, format!("{} reset role `{name}`{what}: it starts with a fresh memory", p.username), "info", None);
    Ok(Json(serde_json::to_value(w).unwrap_or_default()))
}

/// Body of `POST /api/projects/{id}/roles/{name}/allow-tool`.
#[derive(Deserialize)]
pub(crate) struct AllowToolBody {
    /// The allow rule, e.g. `Write`, `mcp__forge-human__x` or `Bash(git:*)`. Broad rules are refused.
    rule: String,
    /// A run of this project to restart afterwards (cancelled when still running, started again with the same pipeline and arguments).
    #[serde(default)]
    retry_run: Option<String>,
}

/// Adds an allow rule (the fix for a denied tool call) to a role and optionally restarts a run. Shared by REST and Prime's MCP tool.
/// `Err` carries the HTTP status.
pub(crate) fn allow_role_tool(s: &AppState, who: &str, project: &str, role: &str, rule: &str, retry_run: Option<&str>) -> Result<Value, (StatusCode, String)> {
    let rule = forge_engine::allow_rules::check_rule(rule).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let projects = s.engine.projects();
    let Some(pr) = projects.get(project) else {
        return Err((StatusCode::NOT_FOUND, format!("project {project} not found")));
    };
    if !pr.workers.contains_key(role) {
        return Err((StatusCode::NOT_FOUND, format!("role {role} not found")));
    }
    // Check the run before changing anything.
    let retry = match retry_run.map(str::trim).filter(|r| !r.is_empty()) {
        Some(id) => {
            let run = s.engine.get_run(id).map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
            if run.project_id.as_deref() != Some(project) {
                return Err((StatusCode::BAD_REQUEST, format!("run {id} does not belong to project {project}")));
            }
            Some(run)
        }
        None => None,
    };
    let (w, changed) = projects.allow_tool(project, role, &rule).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    s.chat.notice(project, format!("{who} allowed `{rule}` for role `{role}`"), "info", None);
    let mut out = json!({"role": role, "rule": rule, "changed": changed, "allowed_tools": w.allowed_tools});
    if let Some(run) = retry {
        if run.status == RunStatus::Running {
            let _ = s.engine.cancel_run(&run.id, who);
        }
        let req = forge_engine::StartRunRequest {
            pipeline: Some(run.pipeline_source.clone().unwrap_or_else(|| run.pipeline_name.clone())),
            arguments: run.arguments.as_object().cloned().unwrap_or_default(),
            workspace: if run.worktree.is_some() { None } else { Some(run.workspace.clone()) },
            label: run.label.clone(),
            project: run.project_id.clone(),
            worktree: run.worktree.clone(),
            created_by: Some(who.to_string()),
            origin: Some("user".into()),
            ..Default::default()
        };
        let new = s.engine.start_run(req).map_err(|e| (StatusCode::BAD_REQUEST, format!("the rule was added, but the run could not be restarted: {e}")))?;
        out["retry_run"] = json!(new.id);
    }
    Ok(out)
}

/// `POST /api/projects/{id}/roles/{name}/allow-tool` (operators and up): adds the rule to the role's allowed tools.
pub(crate) async fn allow_tool(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, name)): Path<(String, String)>, Json(b): Json<AllowToolBody>) -> ApiResult<Json<Value>> {
    allow_role_tool(&s, &p.username, &id, &name, &b.rule, b.retry_run.as_deref()).map(Json).map_err(|(c, m)| err(c, m))
}

/// The built-in worker types (any signed-in user).
/// `GET /api/models`: what the model and effort pickers offer.
pub(crate) async fn models() -> Json<Value> {
    use forge_engine::types::models::*;
    Json(json!({
        "aliases": MODEL_ALIASES,
        "efforts": EFFORT_LEVELS,
        "effort_support": EFFORT_SUPPORT.iter().map(|(m, e)| json!({"model": m, "efforts": e})).collect::<Vec<_>>(),
        "auto": AUTO_MODEL,
        "default_note": "Unset = Claude Code's default model; a typed worker inherits the project's default for its type, then the type's. A full model id like claude-opus-4-5 is accepted too. `auto` (workers, type defaults and pipeline nodes only) lets the model optimizer pick.",
    }))
}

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

/// `POST /api/projects/{id}/roles {name, type, role?}` (alias `/workers`): add a role from a built-in type.
pub(crate) async fn create_worker(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(b): Json<NewWorker>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    require(&s, &p, Need::Prime, "projects and Prime require")?;
    let projects = s.engine.projects();
    let Some(pr) = projects.get(&id) else {
        return Err(not_found(&id));
    };
    let name = b.name.trim();
    if !forge_engine::projects::valid_name(name) {
        return Err(err(StatusCode::BAD_REQUEST, "role name must be lowercase letters, digits, `-` or `_`"));
    }
    if b.worker_type.trim().is_empty() || forge_engine::worker_types::worker_type(b.worker_type.trim()).is_none() {
        return Err(err(StatusCode::BAD_REQUEST, forge_engine::worker_types::unknown_type_error(b.worker_type.trim())));
    }
    if pr.workers.contains_key(name) {
        return Err(err(StatusCode::CONFLICT, format!("role `{name}` already exists")));
    }
    let def = forge_engine::projects::WorkerDefaults {
        role: b.role.unwrap_or_default().trim().to_string(),
        worker_type: Some(b.worker_type.trim().to_string()),
        ..Default::default()
    };
    let w = projects.define_worker(&id, def, name).map_err(|e| err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    s.chat.notice(&id, format!("{} added role `{name}` (type `{}`)", p.username, b.worker_type.trim()), "info", None);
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
    /// Model override; empty string clears it (inherit).
    #[serde(default)]
    model: Option<String>,
    /// Effort override; empty string clears it (inherit).
    #[serde(default)]
    effort: Option<String>,
}

pub(crate) async fn patch_worker(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((id, name)): Path<(String, String)>,
    Json(b): Json<WorkerPatch>,
) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "projects and Prime require")?;
    let projects = s.engine.projects();
    let Some(pr) = projects.get(&id) else {
        return Err(err(StatusCode::NOT_FOUND, format!("project {id} not found")));
    };
    if !pr.workers.contains_key(&name) {
        return Err(err(StatusCode::NOT_FOUND, format!("role {name} not found")));
    }
    let wt = match b.worktree.as_deref().map(str::trim) {
        None | Some("") | Some("main") => String::new(),
        Some(w) => w.to_string(),
    };
    if !wt.is_empty() && !pr.worktrees.contains_key(&wt) {
        return Err(err(StatusCode::NOT_FOUND, format!("worktree {wt} not found")));
    }
    if b.labels.is_none() && b.kind.is_none() && b.model.is_none() && b.effort.is_none() {
        return Err(err(StatusCode::BAD_REQUEST, "give `labels`, `kind`, `model` and/or `effort`"));
    }
    let bad = |e: String| err(StatusCode::BAD_REQUEST, e);
    let auto_ok = {
        let w = &pr.workers[&name];
        forge_engine::types::models::auto_allowed_for(w.worker_type.as_deref(), w.kind.as_deref())
    };
    let model = match &b.model {
        Some(m) => Some(forge_engine::types::models::normalize_model(m, auto_ok).map_err(bad)?),
        None => None,
    };
    let effort = match &b.effort {
        Some(e) => Some(forge_engine::types::models::normalize_effort(e).map_err(bad)?),
        None => None,
    };
    {
        let cur = &pr.workers[&name];
        let m = model.clone().unwrap_or_else(|| cur.model.clone());
        let e = effort.clone().unwrap_or_else(|| cur.effort.clone());
        forge_engine::types::models::check_pair(m.as_deref(), e.as_deref()).map_err(bad)?;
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
    if model.is_some() || effort.is_some() {
        w = projects
            .update_worker(&id, &name, |w| {
                if let Some(m) = model {
                    w.model = m;
                }
                if let Some(e) = effort {
                    w.effort = e;
                }
            })
            .map_err(|e| err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    }
    let pr = projects.get(&id).ok_or_else(|| not_found(&id))?;
    Ok(Json(forge_engine::worker_types::worker_json(&w, &pr)))
}

pub(crate) async fn delete_worker(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((id, name)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "projects and Prime require")?;
    s.engine.projects().remove_worker(&id, &name).map_err(|e| err(StatusCode::CONFLICT, format!("{e:#}")))?;
    Ok(Json(json!({"ok": true})))
}

// -- worktrees ----------------------------------------------------------------

pub(crate) async fn list_worktrees(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let e = s.engine.clone();
    let list = tokio::task::spawn_blocking(move || e.list_worktrees(&id, None)).await.map_err(join_err)??;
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
    require(&s, &p, Need::Prime, "projects and Prime require")?;
    let e = s.engine.clone();
    let pid = id.clone();
    let info = tokio::task::spawn_blocking(move || e.create_worktree_labeled(&pid, &b.worker, &b.name, b.base.as_deref(), &b.labels))
        .await
        .map_err(join_err)??;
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
    require(&s, &p, Need::Prime, "projects and Prime require")?;
    let keep = body.is_some_and(|b| b.0.keep);
    let e = s.engine.clone();
    let (pid, wid) = (id.clone(), format!("{worker}/{name}"));
    let rep = tokio::task::spawn_blocking(move || e.merge_worktree(&pid, &wid, keep)).await.map_err(join_err)??;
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
    require(&s, &p, Need::Prime, "projects and Prime require")?;
    let e = s.engine.clone();
    let (pid, wid) = (id.clone(), format!("{worker}/{name}"));
    let (delete_branch, force) = (q.delete_branch.unwrap_or(true), q.force.unwrap_or(false));
    let w2 = wid.clone();
    let rem = tokio::task::spawn_blocking(move || e.remove_worktree(&pid, &w2, delete_branch, force)).await.map_err(join_err)??;
    s.chat.notice(&id, format!("{} removed worktree `{wid}`{}", p.username, note(rem.cleanup_note())), "info", None);
    Ok(Json(serde_json::to_value(rem).unwrap_or_default()))
}

// -- chat -------------------------------------------------------------------

pub(crate) async fn get_chat(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let (seq, entries) = s.chat.entries(&id).map_err(|_| not_found(&id))?;
    Ok(Json(json!({"seq": seq, "entries": entries, "status": s.chat.status(&id)})))
}

#[derive(Deserialize)]
pub(crate) struct ChatBody {
    #[serde(default)]
    pub(crate) text: String,
    /// Images uploaded with `POST .../chat/images`; the text refers to them as `[label]`.
    #[serde(default)]
    pub(crate) images: Vec<ChatImageRef>,
    /// Files uploaded with `POST .../attachments`; the text refers to them as `[file-1]`, ....
    #[serde(default)]
    pub(crate) files: Vec<ChatFileRef>,
    /// The code the message is about (the VS Code extension); `text` is the question.
    #[serde(default)]
    pub(crate) context: Option<CodeContext>,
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
    require(&s, &p, Need::Prime, "projects and Prime require")?;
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
    let path = s.chat.image_path(&id, &file);
    let bytes = s.blocking(move || std::fs::read(path)).await?.map_err(|_| err(StatusCode::NOT_FOUND, "image not found"))?;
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
    require(&s, &p, Need::Prime, "projects and Prime require")?;
    if s.engine.projects().get(&id).is_none() {
        return Err(not_found(&id));
    }
    let images = chat_images(b.images)?;
    let place = match &b.context {
        Some(c) => {
            c.validate().map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
            let (engine, id, worktree) = (s.engine.clone(), id.clone(), c.worktree.clone());
            s.blocking(move || code_place(&engine, &id, worktree.as_deref())).await?
        }
        None => None,
    };
    let msg = SendUser { text: b.text, author: p.username.clone(), images, files: chat_files(b.files), context: b.context, place };
    let sent = s.chat.send_user_with(&id, msg).map_err(|e| err(StatusCode::CONFLICT, format!("{e:#}")))?;
    use forge_engine::chat::Delivery;
    Ok(Json(json!({
        "ok": true,
        "queued": sent.delivery == Delivery::Queued,
        "steered": sent.delivery == Delivery::Steered,
        "seq": sent.seq,
    })))
}

/// Where Prime finds the code of a question: the named worktree of the project, or the main
/// workspace (also when the worktree is unknown, e.g. merged meanwhile), with its HEAD.
fn code_place(engine: &forge_engine::Engine, project: &str, worktree: Option<&str>) -> Option<PlaceInfo> {
    let p = engine.projects().get(project)?;
    let wt = worktree.and_then(|w| p.worktrees.values().find(|t| t.id() == w));
    let (worktree, path) = match wt {
        Some(t) => (Some(t.id()), t.path.clone()),
        None => (None, p.workspace.clone()),
    };
    let head = forge_engine::git::run(std::path::Path::new(&path), &["rev-parse", "--short", "HEAD"], forge_engine::git::QUICK)
        .ok()
        .filter(|o| o.ok)
        .map(|o| o.stdout.trim().to_string())
        .filter(|h| !h.is_empty());
    Some(PlaceInfo { worktree, path: path.replace('\\', "/"), head })
}

pub(crate) async fn stop_chat(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "projects and Prime require")?;
    s.chat.stop(&id, &p.username).map_err(|_| not_found(&id))?;
    Ok(Json(json!({"ok": true})))
}

pub(crate) async fn reset_chat(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "projects and Prime require")?;
    s.chat.reset(&id, &p.username)?;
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
    require(&s, &p, Need::Prime, "projects and Prime require")?;
    if s.engine.projects().get(&id).is_none() {
        return Err(not_found(&id));
    }
    let instructions = parse_compact_body(&body)?;
    s.chat.compact(&id, instructions.as_deref(), &p.username).map_err(|e| err(StatusCode::CONFLICT, format!("{e:#}")))?;
    Ok(Json(json!({"ok": true})))
}

/// `with_questions`: the questions are the same data as `GET /projects/{id}/questions`, which
/// needs the prime role; the chat stream itself stays viewer-readable, so below that role the
/// snapshot carries none.
fn chat_snapshot(s: &AppState, id: &str, with_questions: bool) -> Option<(Event, tokio::sync::broadcast::Receiver<ChatEvent>)> {
    let (seq, entries, status, rx) = s.chat.subscribe(id).ok()?;
    let runs = project_runs(s, id);
    let questions = if with_questions { crate::questions_api::recent_questions(s.engine.question_views(id, None)) } else { Vec::new() };
    // The open human reviews, under the same role check as the questions.
    let reviews: Vec<forge_engine::reviews::Review> = if with_questions {
        s.engine.reviews().list(id).into_iter().filter(|r| r.status == forge_engine::reviews::ReviewStatus::Open).collect()
    } else {
        Vec::new()
    };
    let data = json!({"seq": seq, "entries": entries, "status": status, "runs": runs, "questions": questions, "reviews": reviews});
    Some((Event::default().event("snapshot").data(data.to_string()), rx))
}

pub(crate) async fn chat_events(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let with_questions = p.role >= s.opts.prime_role;
    let (snapshot, rx) = chat_snapshot(&s, &id, with_questions).ok_or_else(|| not_found(&id))?;
    Ok(snapshot_stream(snapshot, rx, move || chat_snapshot(&s, &id, with_questions)))
}

// ---------------------------------------------------------------------------
// Questions agents ask the user (see docs/ask-human.md)
// ---------------------------------------------------------------------------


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

/// The `/api` routes of this module.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/activity", get(activity))
        .route("/projects", get(list_projects).post(create_project))
        .route("/projects/{id}", get(get_project).patch(update_project).delete(delete_project))
        .route("/projects/{id}/workspace", axum::routing::put(set_workspace))
        .route("/projects/{id}/toolchain", get(get_toolchain))
        .route("/projects/{id}/pipelines/{name}", get(get_project_pipeline).put(crate::library_api::save_project_pipeline).delete(crate::library_api::delete_project_pipeline))
        .route("/worker-types", get(worker_types))
        .route("/models", get(models))
        // `/roles...` is the current name; `/workers...` is the same set of routes kept as an alias.
        .route("/projects/{id}/roles", post(create_worker))
        .route("/projects/{id}/roles/{name}", axum::routing::delete(delete_worker).patch(patch_worker))
        .route("/projects/{id}/roles/{name}/reset", post(reset_worker))
        .route("/projects/{id}/roles/{name}/allow-tool", post(allow_tool))
        .route("/projects/{id}/roles/{name}/activity", get(worker_activity))
        .route("/projects/{id}/workers", post(create_worker))
        .route("/projects/{id}/workers/{name}", axum::routing::delete(delete_worker).patch(patch_worker))
        .route("/projects/{id}/workers/{name}/reset", post(reset_worker))
        .route("/projects/{id}/workers/{name}/allow-tool", post(allow_tool))
        .route("/projects/{id}/workers/{name}/activity", get(worker_activity))
        .route("/projects/{id}/prime/activity", get(prime_activity))
        .route("/projects/{id}/worktrees", get(list_worktrees).post(create_worktree))
        .route("/projects/{id}/worktrees/{worker}/{name}", axum::routing::delete(remove_worktree))
        .route("/projects/{id}/worktrees/{worker}/{name}/merge", post(merge_worktree))
        .route("/projects/{id}/chat", get(get_chat).post(post_chat))
        .route("/projects/{id}/chat/events", get(chat_events))
        .route("/projects/{id}/events", get(list_events))
        .route(
            "/projects/{id}/chat/images",
            post(upload_chat_image).layer(axum::extract::DefaultBodyLimit::max(MAX_IMAGE_UPLOAD)),
        )
        .route("/projects/{id}/chat/images/{file}", get(get_chat_image))
        .route("/projects/{id}/chat/stop", post(stop_chat))
        .route("/projects/{id}/chat/reset", post(reset_chat))
        .route("/projects/{id}/chat/compact", post(compact_chat))
        .route(
            "/projects/{id}/prime/session",
            post(import_prime_session).layer(axum::extract::DefaultBodyLimit::max(MAX_SESSION_BYTES)),
        )
}

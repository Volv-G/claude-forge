//! The knowledge base over MCP and REST (see docs/knowledge.md).
//!
//! * Tools: `recall`, `get_note`, `list_notes` for Prime and every agent node;
//!   `remember`, `promote`, `update_note` only on the endpoint of investigator workers.
//! * REST: `/api/knowledge/status`, `/api/projects/{id}/knowledge…`, `/api/knowledge/global…`.

use crate::auth::Principal;
use crate::mcp::{tool, ToolOut};
use crate::{err, ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use forge_engine::knowledge::{self as kb, Author, Hit, ListFilter, NotePatch, NoteView, RecallOpts, Refs, RememberReq, Scope, ScopeSel, Source, Status};
use forge_engine::questions::NewQuestion;
use serde::Deserialize;
use serde_json::{json, Value};

pub(crate) const READ_TOOLS: &[&str] = &["recall", "get_note", "list_notes"];
pub(crate) const WRITE_TOOLS: &[&str] = &["remember", "promote", "update_note"];

/// Who calls a tool.
pub(crate) enum Who<'a> {
    Prime,
    Exec { run_id: &'a str, exec_id: &'a str },
}

pub(crate) fn tool_defs(writer: bool) -> Vec<Value> {
    let s = |d: &str| json!({"type": "string", "description": d});
    let scope = json!({"type": "string", "enum": ["project", "global", "both"], "description": "which knowledge base"});
    let tags = json!({"type": "array", "items": {"type": "string"}, "description": "only notes with all these tags"});
    let refs = json!({"type": "object", "description": "what the note is about: {files: [paths relative to the workspace], commit: sha of the commit you checked}. Notes whose files changed since the commit are marked stale.", "properties": {"files": {"type": "array", "items": {"type": "string"}}, "commit": {"type": "string"}}});
    let mut tools = vec![
        tool(
            "recall",
            "Search the knowledge base (notes agents recorded about this project and across projects): full-text (exact identifiers like `merge_worktree` work) plus semantic search. Use it BEFORE investigating something. Results have title, snippet, id, score, scope, tags, provenance and `stale` (referenced files changed since the note was written: re-check before relying on it).",
            json!({"query": s("what you want to know, in words or identifiers"), "scope": scope.clone(), "k": {"type": "integer", "description": "results (default 5, max 20)"}, "tags": tags.clone()}),
            &["query"],
        ),
        tool("get_note", "Read one note completely (id or unique id prefix, as shown by recall).", json!({"id": s("note id")}), &["id"]),
        tool(
            "list_notes",
            "List the newest active notes (title, snippet, id) without searching.",
            json!({"scope": scope, "tags": tags, "limit": {"type": "integer", "description": "default 20, max 100"}}),
            &[],
        ),
    ];
    if writer {
        tools.extend([
            tool(
                "remember",
                "Record a finding in the knowledge base (investigator only). One small focused note per finding: a title that is the question it answers, a Markdown body with the answer and why, tags, and refs (files + the current commit). A near-duplicate updates the existing note (a new revision; the old one is kept as history) instead of adding one. Never put secrets in a note: they are refused. scope `global` (knowledge valid across projects) asks the user to approve the note first.",
                json!({
                    "scope": {"type": "string", "enum": ["project", "global"], "description": "default project"},
                    "title": s("max 200 characters"),
                    "body": s("Markdown, max 20 KB"),
                    "tags": {"type": "array", "items": {"type": "string"}, "description": "max 20"},
                    "refs": refs.clone(),
                    "update_id": s("id of a project note to replace with this text"),
                }),
                &["title", "body"],
            ),
            tool(
                "promote",
                "Copy a project note to the global knowledge base (the user is asked to approve it).",
                json!({"note_id": s("id of the project note")}),
                &["note_id"],
            ),
            tool(
                "update_note",
                "Change parts of a project note (title, body, tags, refs); writes a new revision.",
                json!({"id": s("note id"), "title": s("new title"), "body": s("new body"), "tags": tags, "refs": refs}),
                &["id"],
            ),
        ]);
    }
    tools
}

fn req_str<'a>(a: &'a Value, k: &str) -> Result<&'a str, String> {
    a.get(k).and_then(Value::as_str).filter(|s| !s.trim().is_empty()).ok_or_else(|| format!("missing `{k}`"))
}

fn str_list(a: &Value, k: &str) -> Result<Vec<String>, String> {
    match a.get(k) {
        None | Some(Value::Null) => Ok(vec![]),
        Some(v) => v
            .as_array()
            .ok_or_else(|| format!("`{k}` must be an array of strings"))?
            .iter()
            .map(|x| x.as_str().map(String::from).ok_or_else(|| format!("`{k}` must all be strings")))
            .collect(),
    }
}

fn refs_of(a: &Value) -> Result<Option<Refs>, String> {
    match a.get("refs") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let files = str_list(v, "files").map_err(|e| format!("refs: {e}"))?;
            let commit = match v.get("commit") {
                None | Some(Value::Null) => None,
                Some(Value::String(c)) => Some(c.clone()),
                Some(_) => return Err("refs.commit must be a string".into()),
            };
            Ok(Some(Refs { files, commit }))
        }
    }
}

fn scope_sel(a: &Value, default: ScopeSel) -> Result<ScopeSel, String> {
    match a.get("scope").and_then(Value::as_str) {
        None => Ok(default),
        Some(s) => ScopeSel::parse(s).ok_or_else(|| "`scope` must be project, global or both".to_string()),
    }
}

fn hit_json(h: &Hit) -> Value {
    serde_json::to_value(h).unwrap_or(Value::Null)
}

/// A knowledge tool call. `None` if `name` isn't a knowledge tool.
pub(crate) async fn mcp_call(s: &AppState, project: Option<&str>, who: Who<'_>, name: &str, a: &Value) -> Option<ToolOut> {
    let writes = WRITE_TOOLS.contains(&name);
    if !READ_TOOLS.contains(&name) && !writes {
        return None;
    }
    let project = project.unwrap_or("").to_string();
    let ident = match &who {
        Who::Exec { run_id, exec_id } => s.engine.exec_identity(run_id, exec_id),
        Who::Prime => None,
    };
    if writes {
        let investigator = ident.as_ref().is_some_and(|i| s.engine.knowledge().is_investigator(&project, i.worker.as_deref()));
        if !investigator {
            return Some(Err(kb::NOT_INVESTIGATOR.to_string()));
        }
    }
    Some(call(s, project, who, ident, name, a).await)
}

pub(crate) async fn call(s: &AppState, project: String, who: Who<'_>, ident: Option<forge_engine::ExecIdentity>, name: &str, a: &Value) -> ToolOut {
    let k = s.engine.knowledge().clone();
    match name {
        "recall" => {
            let query = req_str(a, "query")?.to_string();
            let mut scope = scope_sel(a, ScopeSel::Both)?;
            if project.is_empty() {
                scope = ScopeSel::Global;
            }
            let o = RecallOpts {
                scope,
                k: a.get("k").and_then(Value::as_u64).unwrap_or(5).clamp(1, 20) as usize,
                tags: str_list(a, "tags")?.into_iter().map(|t| t.to_lowercase()).collect(),
                mark_recalled: true,
            };
            let hits = k.run(move |k| k.search(&project, &query, &o)).await.map_err(|e| format!("{e:#}"))?;
            Ok(json!({"count": hits.len(), "notes": hits.iter().map(hit_json).collect::<Vec<_>>()}))
        }
        "get_note" => {
            let id = req_str(a, "id")?.to_string();
            let found = k.run(move |k| k.find_note(&project, &id).map(|n| n.map(|n| (k.history(n.note.scope, &project, &n.note.id).unwrap_or_default(), n)))).await.map_err(|e| format!("{e:#}"))?;
            match found {
                Some((history, n)) => {
                    let mut v = serde_json::to_value(&n).unwrap_or(Value::Null);
                    if history.len() > 1 {
                        v["revisions"] = json!(history.iter().map(|h| json!({"id": h.id, "status": h.status, "updated_at": h.updated_at})).collect::<Vec<_>>());
                    }
                    Ok(v)
                }
                None => Err("note not found".into()),
            }
        }
        "list_notes" => {
            let mut scope = scope_sel(a, ScopeSel::Project)?;
            if project.is_empty() {
                scope = ScopeSel::Global;
            }
            let tags: Vec<String> = str_list(a, "tags")?.into_iter().map(|t| t.to_lowercase()).collect();
            let limit = a.get("limit").and_then(Value::as_u64).unwrap_or(20).clamp(1, 100) as usize;
            let hits = k.run(move |k| k.browse(&project, scope, "", Some(Status::Active), &tags, false, limit)).await.map_err(|e| format!("{e:#}"))?;
            Ok(json!({"count": hits.len(), "notes": hits.iter().map(hit_json).collect::<Vec<_>>()}))
        }
        "remember" | "promote" | "update_note" => {
            let ident = ident.ok_or(kb::NOT_INVESTIGATOR)?;
            let Who::Exec { run_id, exec_id } = who else { return Err(kb::NOT_INVESTIGATOR.into()) };
            let author = Author { kind: "agent".into(), name: ident.worker.clone().unwrap_or_else(|| "agent".into()), worker: ident.worker.clone(), worktree: Some(ident.worktree.clone()).filter(|w| !w.is_empty()) };
            let source = Source { run_id: Some(run_id.to_string()), exec_id: Some(exec_id.to_string()), project: Some(project.clone()).filter(|p| !p.is_empty()) };
            match name {
                "remember" => {
                    let scope = match a.get("scope").and_then(Value::as_str) {
                        None | Some("project") => Scope::Project,
                        Some("global") => Scope::Global,
                        Some(_) => return Err("`scope` must be project or global".into()),
                    };
                    if scope == Scope::Project && project.is_empty() {
                        return Err("this run has no project: record global notes (scope: global)".into());
                    }
                    let req = RememberReq {
                        project: project.clone(),
                        scope,
                        title: req_str(a, "title")?.to_string(),
                        body: req_str(a, "body")?.to_string(),
                        tags: str_list(a, "tags")?,
                        refs: refs_of(a)?.unwrap_or_default(),
                        update_id: a.get("update_id").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(String::from),
                        author,
                        source,
                    };
                    let out = k.run(move |k| k.remember(req)).await.map_err(|e| format!("{e:#}"))?;
                    finish_write(s, run_id, exec_id, &project, out).await
                }
                "promote" => {
                    let id = req_str(a, "note_id")?.to_string();
                    let p = project.clone();
                    let out = k.run(move |k| k.promote(&p, &id, author, source, false)).await.map_err(|e| format!("{e:#}"))?;
                    finish_write(s, run_id, exec_id, &project, out).await
                }
                _ => {
                    let id = req_str(a, "id")?.to_string();
                    let patch = NotePatch {
                        title: a.get("title").and_then(Value::as_str).map(String::from),
                        body: a.get("body").and_then(Value::as_str).map(String::from),
                        tags: a.get("tags").map(|_| str_list(a, "tags")).transpose()?,
                        refs: refs_of(a)?,
                        status: None,
                    };
                    let n = k.run(move |k| k.patch(Scope::Project, &project, &id, patch)).await.map_err(|e| format!("{e:#}"))?;
                    Ok(json!({"id": n.id, "supersedes": n.supersedes, "message": "updated (a new revision; the old one is kept as history)"}))
                }
            }
        }
        _ => Err(format!("unknown tool `{name}`")),
    }
}

/// Report a write; a pending global note asks the user to approve it.
async fn finish_write(s: &AppState, run_id: &str, exec_id: &str, project: &str, out: kb::RememberOut) -> ToolOut {
    if let Some(dup) = &out.duplicate_of {
        return Ok(json!({"recorded": false, "duplicate_of": dup, "message": format!("a global note with this title already exists ({dup}); nothing was written. Global notes are changed by the user.")}));
    }
    let n = &out.note;
    if out.pending_approval {
        let context = format!("{}\n\n---\nTags: {}\nProposed by: {}", n.body.chars().take(18_000).collect::<String>(), n.tags.join(", "), n.author.name);
        let q = NewQuestion {
            question: format!("Approve global note \"{}\"?", n.title),
            options: vec!["Approve".into(), "Reject".into()],
            multiple: false,
            allow_free_text: true,
            context: Some(context),
            wait: false,
        };
        let (question, _) = s.engine.ask_human_exec(run_id, exec_id, &q).map_err(|e| e.to_string())?;
        let (id, qid, pr) = (n.id.clone(), question.id.clone(), project.to_string());
        let scope = question.scope();
        let q2 = question.id.clone();
        let eng = s.engine.clone();
        s.engine
            .knowledge()
            .run(move |k| {
                let _ = k.attach_approval(&id, &pr, &qid);
                // Answered before the link existed: apply it now.
                if let Some(q) = eng.questions().get(&scope, &q2) {
                    k.on_question(&q);
                }
            })
            .await;
        return Ok(json!({
            "id": n.id, "recorded": true, "pending_approval": true, "question": question.id,
            "message": format!("global note saved as pending; the user was asked to approve it ({}). It is not recalled until approved.", question.id),
        }));
    }
    Ok(json!({
        "id": n.id,
        "recorded": true,
        "updated": out.updated,
        "supersedes": n.supersedes,
        "message": if out.updated { "an existing note was updated (a new revision; the old one is kept as history)" } else { "note recorded" },
    }))
}

// ---------------------------------------------------------------------------
// REST
// ---------------------------------------------------------------------------

fn need_prime(s: &AppState, p: &Principal) -> ApiResult<()> {
    if p.role < s.opts.prime_role {
        return Err(err(StatusCode::FORBIDDEN, format!("changing the knowledge base requires the {} role", s.opts.prime_role)));
    }
    Ok(())
}

fn bad(e: anyhow::Error) -> crate::ApiError {
    err(StatusCode::BAD_REQUEST, format!("{e:#}"))
}

pub(crate) async fn status(State(s): State<AppState>) -> Json<Value> {
    Json(s.engine.knowledge().run(|k| k.status()).await)
}

#[derive(Deserialize, Default)]
pub(crate) struct ListQuery {
    #[serde(default)]
    q: String,
    /// Comma-separated.
    #[serde(default)]
    tags: String,
    /// `active` (default), `pending_approval`, `rejected`, `archived`, `superseded` or `all`.
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    stale: bool,
    #[serde(default)]
    limit: Option<usize>,
}

async fn list_in(s: &AppState, project: String, default_scope: ScopeSel, q: ListQuery) -> ApiResult<Json<Value>> {
    let scope = match q.scope.as_deref() {
        None => default_scope,
        Some(v) => ScopeSel::parse(v).ok_or_else(|| err(StatusCode::BAD_REQUEST, "scope must be project, global or both"))?,
    };
    let status = match q.status.as_deref() {
        None | Some("") => Some(Status::Active),
        Some("all") => None,
        Some(v) => Some(Status::parse(v).ok_or_else(|| err(StatusCode::BAD_REQUEST, format!("unknown status `{v}`")))?),
    };
    let tags: Vec<String> = q.tags.split(',').map(|t| t.trim().to_lowercase()).filter(|t| !t.is_empty()).collect();
    let (text, stale, limit) = (q.q, q.stale, q.limit.unwrap_or(100));
    let hits = s.engine.knowledge().run(move |k| k.browse(&project, scope, &text, status, &tags, stale, limit)).await.map_err(bad)?;
    Ok(Json(json!({"notes": hits})))
}

pub(crate) async fn list_project(State(s): State<AppState>, Path(id): Path<String>, Query(q): Query<ListQuery>) -> ApiResult<Json<Value>> {
    if s.engine.projects().get(&id).is_none() {
        return Err(err(StatusCode::NOT_FOUND, format!("project `{id}` not found")));
    }
    list_in(&s, id, ScopeSel::Project, q).await
}

pub(crate) async fn list_global(State(s): State<AppState>, Query(q): Query<ListQuery>) -> ApiResult<Json<Value>> {
    list_in(&s, String::new(), ScopeSel::Global, q).await
}

async fn get_in(s: &AppState, scope: Scope, project: String, nid: String) -> ApiResult<Json<Value>> {
    let found = s
        .engine
        .knowledge()
        .run(move |k| {
            let n = k.get(scope, &project, &nid)?;
            let history = match &n {
                Some(n) => k.history(scope, &project, &n.note.id)?,
                None => vec![],
            };
            anyhow::Ok(n.map(|n| (n, history)))
        })
        .await
        .map_err(bad)?;
    match found {
        Some((n, history)) => {
            let mut v = serde_json::to_value(&n).unwrap_or(Value::Null);
            v["history"] = json!(history.iter().map(|h| json!({"id": h.id, "status": h.status, "title": h.title, "updated_at": h.updated_at, "supersedes": h.supersedes, "superseded_by": h.superseded_by})).collect::<Vec<_>>());
            Ok(Json(json!({"note": v})))
        }
        None => Err(err(StatusCode::NOT_FOUND, "note not found")),
    }
}

pub(crate) async fn get_project_note(State(s): State<AppState>, Path((id, nid)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    get_in(&s, Scope::Project, id, nid).await
}

pub(crate) async fn get_global_note(State(s): State<AppState>, Path(nid): Path<String>) -> ApiResult<Json<Value>> {
    get_in(&s, Scope::Global, String::new(), nid).await
}

#[derive(Deserialize)]
pub(crate) struct PatchBody {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default)]
    refs: Option<Refs>,
    #[serde(default)]
    status: Option<String>,
}

async fn patch_in(s: &AppState, p: &Principal, scope: Scope, project: String, nid: String, b: PatchBody) -> ApiResult<Json<Value>> {
    need_prime(s, p)?;
    let status = match b.status.as_deref() {
        None => None,
        Some(v) => Some(Status::parse(v).ok_or_else(|| err(StatusCode::BAD_REQUEST, format!("unknown status `{v}`")))?),
    };
    let patch = NotePatch { title: b.title, body: b.body, tags: b.tags, refs: b.refs, status };
    let found = s
        .engine
        .knowledge()
        .run(move |k| {
            if k.get(scope, &project, &nid)?.is_none() {
                return anyhow::Ok(None);
            }
            let n = k.patch(scope, &project, &nid, patch)?;
            k.get(scope, &project, &n.id)
        })
        .await
        .map_err(bad)?;
    found.map(|n: NoteView| Json(json!({"note": n}))).ok_or_else(|| err(StatusCode::NOT_FOUND, "note not found"))
}

pub(crate) async fn patch_project_note(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((id, nid)): Path<(String, String)>,
    Json(b): Json<PatchBody>,
) -> ApiResult<Json<Value>> {
    patch_in(&s, &p, Scope::Project, id, nid, b).await
}

pub(crate) async fn patch_global_note(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(nid): Path<String>, Json(b): Json<PatchBody>) -> ApiResult<Json<Value>> {
    patch_in(&s, &p, Scope::Global, String::new(), nid, b).await
}

async fn delete_in(s: &AppState, p: &Principal, scope: Scope, project: String, nid: String) -> ApiResult<Json<Value>> {
    need_prime(s, p)?;
    let gone = s.engine.knowledge().run(move |k| k.delete(scope, &project, &nid)).await.map_err(bad)?;
    if gone {
        Ok(Json(json!({"ok": true})))
    } else {
        Err(err(StatusCode::NOT_FOUND, "note not found"))
    }
}

pub(crate) async fn delete_project_note(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, nid)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    delete_in(&s, &p, Scope::Project, id, nid).await
}

pub(crate) async fn delete_global_note(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(nid): Path<String>) -> ApiResult<Json<Value>> {
    delete_in(&s, &p, Scope::Global, String::new(), nid).await
}

/// A user's promotion is the approval: the global note is active at once.
pub(crate) async fn promote_note(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, nid)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    need_prime(&s, &p)?;
    let user = p.username.clone();
    let out = s
        .engine
        .knowledge()
        .run(move |k| k.promote(&id, &nid, Author::user(&user), Source::default(), true))
        .await
        .map_err(bad)?;
    if let Some(dup) = out.duplicate_of {
        return Err(err(StatusCode::CONFLICT, format!("a global note with this title already exists ({dup})")));
    }
    Ok(Json(json!({"note": out.note})))
}

/// Used by tests and the UI list for `ListFilter` defaults.
#[allow(dead_code)]
pub(crate) fn default_filter() -> ListFilter {
    ListFilter::default()
}

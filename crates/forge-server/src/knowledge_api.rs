//! The knowledge base over MCP and REST (see docs/knowledge.md).
//!
//! * Tools: `recall`, `get_note`, `list_notes`, `rate_note` for Prime and every agent node;
//!   `remember`, `promote`, `update_note` and the consolidation tools only on the endpoint of
//!   investigator workers; `consolidate_now` for Prime (in mcp.rs).
//! * REST: `/api/knowledge/status`, `/api/projects/{id}/knowledge…`, `/api/knowledge/global…`.

use crate::auth::Principal;
use crate::mcp::ToolOut;
use crate::support::{req_str, require, str_list, tool, Need};
use crate::{err, ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::Router;
use axum::{Extension, Json};
use forge_engine::knowledge::{self as kb, Author, Hit, ListFilter, NotePatch, NoteView, RecallOpts, Refs, RememberReq, Scope, ScopeSel, Source, Status};
use forge_engine::questions::NewQuestion;
use serde::Deserialize;
use serde_json::{json, Value};

/// The knowledge tools: the read tools for everyone, plus the write tools of investigators
/// (`writer`). `handles` knows all of them: a write tool called by a non-investigator is
/// refused with a reason, not reported as unknown.
pub(crate) struct KnowledgeTools {
    pub(crate) writer: bool,
}

impl crate::mcp::ToolSet for KnowledgeTools {
    fn defs(&self) -> Vec<Value> {
        tool_defs(self.writer)
    }

    fn handles(&self, name: &str) -> bool {
        tool_defs(true).iter().any(|d| d["name"] == name)
    }
}

/// A write tool: defined for investigators only.
fn is_write_tool(name: &str) -> bool {
    use crate::mcp::ToolSet;
    KnowledgeTools { writer: true }.handles(name) && !tool_defs(false).iter().any(|d| d["name"] == name)
}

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
        tool(
            "rate_note",
            "Feedback on a note you were shown (Relevant knowledge) or found with recall: `used` (you relied on it), `irrelevant` (it was not about your task) or `wrong` (it is outdated or false: say what is wrong in `comment`). One short call per note. Notes that are often irrelevant stop being pushed into prompts; notes reported wrong are re-verified by the investigator.",
            json!({"id": s("note id (or unique prefix)"), "verdict": {"type": "string", "enum": ["used", "irrelevant", "wrong"]}, "comment": s("optional, one short line; for `wrong` what is wrong")}),
            &["id", "verdict"],
        ),
    ];
    if writer {
        let two_scope = json!({"type": "string", "enum": ["project", "global"], "description": "default project; global changes are only proposed and wait for the user's approval (see submit_global_changes)"});
        tools.extend([
            tool(
                "consolidation_candidates",
                "Consolidation: what to tidy in a scope: duplicate clusters (same title or vector similarity > 0.85), notes to re-verify (stale references, reported wrong, with the comments), the wiki pages and the main topics (tags).",
                json!({"scope": two_scope.clone()}),
                &[],
            ),
            tool(
                "merge_notes",
                "Consolidation: merge 2-10 active notes into ONE new note (a new revision superseding all of them; the old files are kept as history). In global scope this only proposes the merge.",
                json!({"scope": two_scope.clone(), "ids": {"type": "array", "items": {"type": "string"}, "description": "ids of the notes to merge"}, "title": s("title of the merged note"), "body": s("Markdown body with the union of the facts"), "tags": tags.clone(), "refs": refs.clone()}),
                &["ids", "title", "body"],
            ),
            tool(
                "archive_note",
                "Consolidation: archive a note that is no longer true or useful (status archived, kept on disk, never recalled). In global scope this only proposes it.",
                json!({"scope": two_scope.clone(), "id": s("note id"), "reason": s("why, one line")}),
                &["id", "reason"],
            ),
            tool(
                "confirm_note",
                "Consolidation: a note was re-verified and is still right: clears its `wrong` reports; with `commit` (the commit you checked against) it is no longer stale.",
                json!({"scope": two_scope.clone(), "id": s("note id"), "commit": s("git sha you checked the note against")}),
                &["id"],
            ),
            tool(
                "write_wiki_page",
                "Consolidation: create or update the topic wiki page `Wiki: <topic>` (tag wiki): a short summary of the topic's notes with links to them by id. At most 10 pages. In global scope this only proposes it.",
                json!({"scope": two_scope, "topic": s("topic name"), "body": s("Markdown summary, listing the notes as `- [title](note:<id>)`"), "tags": tags.clone(), "refs": refs.clone()}),
                &["topic", "body"],
            ),
            tool(
                "submit_global_changes",
                "Consolidation of the global scope: ask the user ONE question listing every change you proposed (merge_notes, archive_note, write_wiki_page with scope global). Call it once at the end. Nothing changes before they approve.",
                json!({}),
                &[],
            ),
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
    use crate::mcp::ToolSet;
    if !(KnowledgeTools { writer: true }).handles(name) {
        return None;
    }
    let writes = is_write_tool(name);
    let project = project.unwrap_or("").to_string();
    let ident = match &who {
        Who::Exec { run_id, exec_id } => s.engine.exec_identity(run_id, exec_id).ok(),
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
            let hits = k.run(move |k| k.browse(&project, scope, "", Some(Status::Active), &tags, false, false, limit)).await.map_err(|e| format!("{e:#}"))?;
            Ok(json!({"count": hits.len(), "notes": hits.iter().map(hit_json).collect::<Vec<_>>()}))
        }
        "rate_note" => {
            let id = req_str(a, "id")?.to_string();
            let verdict = kb::Verdict::parse(req_str(a, "verdict")?).ok_or("`verdict` must be used, irrelevant or wrong")?;
            let comment = a.get("comment").and_then(Value::as_str).unwrap_or("").to_string();
            let who = match (&who, &ident) {
                (Who::Prime, _) => "Prime".to_string(),
                (_, Some(i)) => i.worker.clone().unwrap_or_else(|| "agent".into()),
                _ => "agent".to_string(),
            };
            let (p, c, w) = (project.clone(), comment.clone(), who.clone());
            let out = k.run(move |k| k.rate(&p, &id, verdict, &c, &w)).await.map_err(|e| format!("{e:#}"))?;
            if verdict == kb::Verdict::Wrong && !project.is_empty() {
                let why = if comment.trim().is_empty() { String::new() } else { format!(": {}", comment.trim()) };
                s.chat.notice(
                    &project,
                    format!("{who} reported the knowledge note \"{}\" ({}) as wrong{why}. Ask the investigator to re-verify it (the `consolidate` pipeline does that for all flagged notes).", out.title, out.id.chars().take(8).collect::<String>()),
                    "warning",
                    None,
                );
            }
            Ok(json!({"id": out.id, "used": out.used, "irrelevant": out.irrelevant, "wrong": out.wrong, "message": "thanks, noted"}))
        }
        "remember" | "promote" | "update_note" | "consolidation_candidates" | "merge_notes" | "archive_note" | "confirm_note" | "write_wiki_page" | "submit_global_changes" => {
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
                "update_note" => {
                    let id = req_str(a, "id")?.to_string();
                    let patch = NotePatch {
                        title: a.get("title").and_then(Value::as_str).map(String::from),
                        body: a.get("body").and_then(Value::as_str).map(String::from),
                        tags: a.get("tags").map(|_| str_list(a, "tags")).transpose()?,
                        refs: refs_of(a)?,
                        status: None,
                        author: None,
                    };
                    let n = k.run(move |k| k.patch(Scope::Project, &project, &id, patch)).await.map_err(|e| format!("{e:#}"))?;
                    Ok(json!({"id": n.id, "supersedes": n.supersedes, "message": "updated (a new revision; the old one is kept as history)"}))
                }
                other => consolidation_call(s, run_id, exec_id, project, author, source, other, a).await,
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
            direct: true,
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
    /// Only notes agents rarely found useful.
    #[serde(default)]
    rare: bool,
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
    let (text, stale, rare, limit) = (q.q, q.stale, q.rare, q.limit.unwrap_or(100));
    let hits = s.engine.knowledge().run(move |k| k.browse(&project, scope, &text, status, &tags, stale, rare, limit)).await.map_err(bad)?;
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
    require(s, p, Need::Prime, "changing the knowledge base requires")?;
    let status = match b.status.as_deref() {
        None => None,
        Some(v) => Some(Status::parse(v).ok_or_else(|| err(StatusCode::BAD_REQUEST, format!("unknown status `{v}`")))?),
    };
    let patch = NotePatch { title: b.title, body: b.body, tags: b.tags, refs: b.refs, status, author: Some(Author::user(&p.username)) };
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
    require(s, p, Need::Prime, "changing the knowledge base requires")?;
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
    require(&s, &p, Need::Prime, "changing the knowledge base requires")?;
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

/// The consolidation tools (investigator only): what to tidy, and the decisions. Project
/// scope applies at once; global changes are collected per run and approved in one question.
#[allow(clippy::too_many_arguments)]
async fn consolidation_call(s: &AppState, run_id: &str, exec_id: &str, project: String, author: Author, source: Source, name: &str, a: &Value) -> ToolOut {
    let k = s.engine.knowledge().clone();
    let scope = match a.get("scope").and_then(Value::as_str) {
        None | Some("project") => Scope::Project,
        Some("global") => Scope::Global,
        Some(_) => return Err("`scope` must be project or global".into()),
    };
    if scope == Scope::Project && project.is_empty() {
        return Err("this run has no project: use scope global".into());
    }
    let author = kb::consolidate::author_of(author.worker.as_deref());
    let global = scope == Scope::Global;
    let err = |e: anyhow::Error| format!("{e:#}");
    match name {
        "consolidation_candidates" => k.run(move |k| k.consolidation_candidates(scope, &project)).await.map_err(err),
        "merge_notes" => {
            let (ids, title, body, tags, refs) = (str_list(a, "ids")?, req_str(a, "title")?.to_string(), req_str(a, "body")?.to_string(), str_list(a, "tags")?, refs_of(a)?.unwrap_or_default());
            if global {
                let c = kb::Change::Merge { ids, title, body, tags, refs };
                return propose(&k, run_id, c).await;
            }
            let n = k.run(move |k| k.merge_notes(scope, &project, &ids, &title, &body, &tags, &refs, author, source)).await.map_err(err)?;
            Ok(json!({"id": n.id, "supersedes": n.supersedes, "merged_from": n.meta.merged_from, "message": "merged: a new note replaces them (the old ones are kept as history)"}))
        }
        "archive_note" => {
            let (id, reason) = (req_str(a, "id")?.to_string(), req_str(a, "reason")?.to_string());
            if global {
                return propose(&k, run_id, kb::Change::Archive { id, reason }).await;
            }
            let n = k.run(move |k| k.archive_note(scope, &project, &id, &reason)).await.map_err(err)?;
            Ok(json!({"id": n.id, "status": n.status, "message": "archived"}))
        }
        "confirm_note" => {
            let id = req_str(a, "id")?.to_string();
            let commit = a.get("commit").and_then(Value::as_str).map(String::from).filter(|_| !global);
            if global {
                // Clearing the reports changes the global base: it waits for the user's approval.
                return propose(&k, run_id, kb::Change::Confirm { id }).await;
            }
            let n = k.run(move |k| k.confirm_note(scope, &project, &id, commit.as_deref())).await.map_err(err)?;
            Ok(json!({"id": n.id, "wrong": n.wrong, "message": "confirmed"}))
        }
        "write_wiki_page" => {
            let (title, body, tags, refs) = (kb::consolidate::wiki_title(req_str(a, "topic")?), req_str(a, "body")?.to_string(), str_list(a, "tags")?, refs_of(a)?.unwrap_or_default());
            if global {
                return propose(&k, run_id, kb::Change::Wiki { title, body, tags, refs }).await;
            }
            let (n, updated) = k.run(move |k| k.write_wiki(scope, &project, &title, &body, &tags, &refs, author, source)).await.map_err(err)?;
            Ok(json!({"id": n.id, "title": n.title, "updated": updated, "supersedes": n.supersedes}))
        }
        "submit_global_changes" => {
            let changes = k.take_proposals(run_id);
            if changes.is_empty() {
                return Ok(json!({"submitted": false, "message": "no global changes were proposed; nothing to approve"}));
            }
            let lines: Vec<String> = changes.iter().map(|c| format!("- {}", c.describe())).collect();
            let details: Vec<String> = changes
                .iter()
                .filter_map(|c| match c {
                    kb::Change::Merge { title, body, .. } | kb::Change::Wiki { title, body, .. } => Some(format!("### {title}\n{}", body.chars().take(1500).collect::<String>())),
                    kb::Change::Archive { .. } | kb::Change::Confirm { .. } => None,
                })
                .collect();
            let context = format!("{}\n\n{}", lines.join("\n"), details.join("\n\n")).chars().take(18_000).collect::<String>();
            let q = NewQuestion {
                question: format!("Apply {} proposed change(s) to the global knowledge base?", changes.len()),
                options: vec!["Approve".into(), "Reject".into()],
                multiple: false,
                allow_free_text: true,
                context: Some(context),
                wait: false,
                direct: true,
            };
            let (question, _) = s.engine.ask_human_exec(run_id, exec_id, &q).map_err(|e| e.to_string())?;
            let (qid, pr, scope_q) = (question.id.clone(), project.clone(), question.scope());
            let eng = s.engine.clone();
            let count = changes.len();
            s.engine
                .knowledge()
                .run(move |k| {
                    if let Err(e) = k.save_proposals(&pr, &qid, &changes, &author, &source) {
                        tracing::warn!("knowledge: saving the proposed global changes: {e:#}");
                    }
                    // Answered before the proposals were saved: apply the answer now.
                    if let Some(q) = eng.questions().get(&scope_q, &qid) {
                        k.on_question(&q);
                    }
                })
                .await;
            Ok(json!({"submitted": true, "changes": count, "question": question.id, "message": "the user was asked to approve all of them at once; nothing changes before they do"}))
        }
        _ => Err(format!("unknown tool `{name}`")),
    }
}

/// Collect a global change for the run's batched question (after checking it).
async fn propose(k: &std::sync::Arc<kb::Knowledge>, run_id: &str, c: kb::Change) -> ToolOut {
    let (rid, c2) = (run_id.to_string(), c.clone());
    let n = k
        .run(move |k| {
            k.check_global_change(&c2)?;
            anyhow::Ok(k.propose_global(&rid, c2))
        })
        .await
        .map_err(|e| format!("{e:#}"))?;
    Ok(json!({"proposed": true, "pending_changes": n, "change": c.describe(), "message": "proposed; call submit_global_changes once at the end to ask the user about all proposals at once"}))
}

/// The `/api` routes of this module.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/knowledge/status", get(status))
        .route("/knowledge/global", get(list_global))
        .route("/knowledge/global/notes/{nid}", get(get_global_note).patch(patch_global_note).delete(delete_global_note))
        .route("/projects/{id}/knowledge", get(list_project))
        .route("/projects/{id}/knowledge/notes/{nid}", get(get_project_note).patch(patch_project_note).delete(delete_project_note))
        .route("/projects/{id}/knowledge/notes/{nid}/promote", post(promote_note))
}

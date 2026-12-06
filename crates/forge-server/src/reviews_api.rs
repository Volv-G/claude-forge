//! Human reviews (docs/design/human-review.md section 9.1): listing them, their changed files,
//! file contents and patch, document snapshots, line comments and decisions. Every route
//! needs the prime role on the project, as answering questions does. Deciding goes through
//! `Engine::decide_review`, like the review's Forge question and the VS Code extension.
//! `PUT /runs/{id}/review-policy` sets a run family's policy (operator, like pausing a run).

use crate::auth::Principal;
use crate::error::not_found;
use crate::support::{require, Need};
use crate::{err, ApiError, ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::Router;
use axum::{Extension, Json};
use forge_engine::reviews::{git as rgit, Decision, NewComment, Review, ReviewError, ReviewStatus, Side, Subject};
use forge_engine::types::review::ReviewPolicy;
use serde::Deserialize;
use serde_json::{json, Value};

pub(crate) fn review_error(e: ReviewError) -> ApiError {
    match e {
        ReviewError::NotFound(m) => err(StatusCode::NOT_FOUND, m),
        ReviewError::Invalid(m) => err(StatusCode::BAD_REQUEST, m),
        ReviewError::Conflict { code, message } => ApiError::Coded(StatusCode::CONFLICT, code, message),
        ReviewError::Forbidden(m) => err(StatusCode::FORBIDDEN, m),
        ReviewError::Unsupported(m) => err(StatusCode::UNSUPPORTED_MEDIA_TYPE, m),
        ReviewError::TooLarge(m) => err(StatusCode::PAYLOAD_TOO_LARGE, m),
        ReviewError::Internal(m) => err(StatusCode::INTERNAL_SERVER_ERROR, m),
    }
}

fn check_project(s: &AppState, p: &Principal, id: &str) -> ApiResult<()> {
    require(s, p, Need::Prime, "human reviews require")?;
    if s.engine.projects().get(id).is_none() {
        return Err(not_found(id));
    }
    Ok(())
}

fn review_of(s: &AppState, project: &str, rid: &str) -> ApiResult<Review> {
    s.engine.reviews().get(project, rid).ok_or_else(|| err(StatusCode::NOT_FOUND, format!("review `{rid}` not found in project `{project}`")))
}

/// Run slow git work off the async threads.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(f).await.map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, format!("internal error: {e}")))
}

fn text(body: String) -> Response {
    ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], body).into_response()
}

/// A review as lists show it: the stored review plus the labels of the decisions it offers.
fn summary(s: &AppState, r: &Review) -> Value {
    let mut v = serde_json::to_value(r).unwrap_or_default();
    v["options"] = json!(s.engine.review_options(r));
    v
}

#[derive(Deserialize, Default)]
pub(crate) struct ListQuery {
    /// `open`, `approved`, ... (default: all).
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    run: Option<String>,
}

fn status_filter(q: &ListQuery) -> ApiResult<Option<ReviewStatus>> {
    match q.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(s) => serde_json::from_value(json!(s)).map(Some).map_err(|_| err(StatusCode::BAD_REQUEST, format!("unknown review status `{s}`"))),
    }
}

/// `GET /reviews?status=`: the reviews of every (not archived) project, for the extension's poll.
async fn all_reviews(State(s): State<AppState>, Extension(p): Extension<Principal>, Query(q): Query<ListQuery>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "human reviews require")?;
    let status = status_filter(&q)?;
    let mut out: Vec<Value> = Vec::new();
    for project in s.engine.projects().list().into_iter().filter(|p| p.archived_at.is_none()) {
        for r in s.engine.reviews().list(&project.id) {
            if status.is_none_or(|st| r.status == st) {
                let mut v = summary(&s, &r);
                v["project_name"] = json!(project.name);
                out.push(v);
            }
        }
    }
    Ok(Json(json!({"reviews": out})))
}

/// `GET /projects/{id}/reviews?status=&run=`.
async fn project_reviews(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>, Query(q): Query<ListQuery>) -> ApiResult<Json<Value>> {
    check_project(&s, &p, &id)?;
    let status = status_filter(&q)?;
    let list: Vec<Value> = s
        .engine
        .reviews()
        .list(&id)
        .iter()
        .filter(|r| status.is_none_or(|st| r.status == st))
        .filter(|r| q.run.as_deref().is_none_or(|run| r.run_id == run || r.root_run == run))
        .map(|r| summary(&s, r))
        .collect();
    Ok(Json(json!({"reviews": list})))
}

/// `GET /projects/{id}/reviews/{rid}`: the review with its changed files, the other rounds of
/// its step (with their comments), where the checkout is, and this Forge's instance id.
async fn get_review(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, rid)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    check_project(&s, &p, &id)?;
    let r = review_of(&s, &id, &rid)?;
    let engine = s.engine.clone();
    let r2 = r.clone();
    let files = blocking(move || engine.review_files(&r2)).await?;
    let mut v = summary(&s, &r);
    match files {
        Ok(f) => v["files"] = json!(f),
        Err(e) => {
            v["files"] = json!([]);
            v["files_error"] = json!(e.message());
        }
    }
    let rounds: Vec<Value> = s
        .engine
        .reviews()
        .rounds(&id, &r)
        .into_iter()
        .map(|x| json!({"id": x.id, "round": x.round, "status": x.status, "message": x.message, "comments": x.comments, "decided_by": x.decided_by}))
        .collect();
    v["rounds"] = json!(rounds);
    v["local_path"] = json!(match &r.subject {
        Subject::Change { workspace, .. } => workspace.clone(),
        Subject::Document { workspace, path, .. } => match path {
            Some(p) => std::path::Path::new(workspace).join(p).display().to_string(),
            None => workspace.clone(),
        },
    });
    v["forge_instance"] = json!(s.engine.instance_id());
    Ok(Json(v))
}

#[derive(Deserialize)]
pub(crate) struct FileQuery {
    path: String,
    #[serde(default)]
    side: Option<String>,
}

/// `GET /projects/{id}/reviews/{rid}/file?path=&side=base|head`: one changed file as text.
async fn review_file(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, rid)): Path<(String, String)>, Query(q): Query<FileQuery>) -> ApiResult<Response> {
    check_project(&s, &p, &id)?;
    let r = review_of(&s, &id, &rid)?;
    let side = match q.side.as_deref().unwrap_or("head") {
        "head" => Side::Head,
        "base" => Side::Base,
        other => return Err(err(StatusCode::BAD_REQUEST, format!("`side` is `base` or `head`, not `{other}`"))),
    };
    let Subject::Change { workspace, base_commit, .. } = r.subject.clone() else {
        return Err(err(StatusCode::NOT_FOUND, format!("review `{rid}` is about a document: use /document")));
    };
    let content = blocking(move || {
        let dir = std::path::Path::new(&workspace);
        let files = rgit::files(dir, &base_commit)?;
        rgit::content(dir, &base_commit, &files, &q.path, side)
    })
    .await?
    .map_err(review_error)?;
    Ok(text(content))
}

/// `GET /projects/{id}/reviews/{rid}/diff`: the unified patch of the change.
async fn review_diff(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, rid)): Path<(String, String)>) -> ApiResult<Response> {
    check_project(&s, &p, &id)?;
    let r = review_of(&s, &id, &rid)?;
    let Subject::Change { workspace, base_commit, .. } = r.subject.clone() else {
        return Err(err(StatusCode::NOT_FOUND, format!("review `{rid}` is about a document: use /document")));
    };
    let patch = blocking(move || {
        let dir = std::path::Path::new(&workspace);
        let files = rgit::files(dir, &base_commit)?;
        rgit::patch(dir, &base_commit, &files)
    })
    .await?
    .map_err(review_error)?;
    Ok(text(patch))
}

#[derive(Deserialize)]
pub(crate) struct DocumentQuery {
    #[serde(default)]
    round: Option<u32>,
}

/// `GET /projects/{id}/reviews/{rid}/document?round=`: the document snapshot of a round of
/// this review's step (default: this review's own).
async fn review_document(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, rid)): Path<(String, String)>, Query(q): Query<DocumentQuery>) -> ApiResult<Response> {
    check_project(&s, &p, &id)?;
    let r = review_of(&s, &id, &rid)?;
    if r.subject.is_change() {
        return Err(err(StatusCode::NOT_FOUND, format!("review `{rid}` is about a change: use /file or /diff")));
    }
    let target = match q.round {
        None => r.clone(),
        Some(n) => s.engine.reviews().rounds(&id, &r).into_iter().find(|x| x.round == n).ok_or_else(|| err(StatusCode::NOT_FOUND, format!("review `{rid}` has no round {n}")))?,
    };
    let body = s.engine.reviews().read_snapshot(&id, &target.id).map_err(review_error)?;
    Ok(text(body))
}

/// `POST /projects/{id}/reviews/{rid}/comments` `{path, line, side?, body}`.
async fn add_comment(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, rid)): Path<(String, String)>, Json(c): Json<NewComment>) -> ApiResult<Json<Value>> {
    check_project(&s, &p, &id)?;
    let r = review_of(&s, &id, &rid)?;
    if r.status == ReviewStatus::Open && r.subject.is_change() {
        // A change review takes comments on its changed files only.
        let engine = s.engine.clone();
        let files = blocking(move || engine.review_files(&r)).await?.map_err(review_error)?;
        let path = c.path.trim().replace('\\', "/");
        let known = files.iter().any(|f| f.path == path || (c.side == Side::Base && f.old_path.as_deref() == Some(path.as_str())));
        if !known {
            return Err(err(StatusCode::BAD_REQUEST, format!("`{path}` is not a changed file of review `{rid}`")));
        }
    }
    let comment = s.engine.reviews().add_comment(&id, &rid, c, &p.username).map_err(review_error)?;
    Ok(Json(json!({"comment": comment})))
}

#[derive(Deserialize)]
pub(crate) struct EditBody {
    body: String,
}

/// `PATCH /projects/{id}/reviews/{rid}/comments/{cid}` `{body}`: one's own comment.
async fn edit_comment(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, rid, cid)): Path<(String, String, String)>, Json(b): Json<EditBody>) -> ApiResult<Json<Value>> {
    check_project(&s, &p, &id)?;
    let comment = s.engine.reviews().edit_comment(&id, &rid, &cid, &b.body, &p.username).map_err(review_error)?;
    Ok(Json(json!({"comment": comment})))
}

/// `DELETE /projects/{id}/reviews/{rid}/comments/{cid}`: one's own comment.
async fn delete_comment(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, rid, cid)): Path<(String, String, String)>) -> ApiResult<Json<Value>> {
    check_project(&s, &p, &id)?;
    s.engine.reviews().delete_comment(&id, &rid, &cid, &p.username).map_err(review_error)?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
pub(crate) struct DecisionBody {
    decision: Decision,
    #[serde(default)]
    message: Option<String>,
    /// Where the decision was made: `vscode` or `web` (default).
    #[serde(default)]
    via: Option<String>,
}

/// `POST /projects/{id}/reviews/{rid}/decision` `{decision, message?, via?}`.
async fn decide(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, rid)): Path<(String, String)>, Json(b): Json<DecisionBody>) -> ApiResult<Json<Value>> {
    check_project(&s, &p, &id)?;
    review_of(&s, &id, &rid)?;
    let via = match b.via.as_deref().unwrap_or("web") {
        v @ ("vscode" | "web") => v.to_string(),
        other => return Err(err(StatusCode::BAD_REQUEST, format!("`via` is `vscode` or `web`, not `{other}`"))),
    };
    let engine = s.engine.clone();
    let user = p.username.clone();
    let r = blocking(move || engine.decide_review(&id, &rid, b.decision, b.message, &user, &via)).await?.map_err(review_error)?;
    Ok(Json(json!({"review": r, "converted": r.converted})))
}

#[derive(Deserialize)]
pub(crate) struct PolicyBody {
    /// `always`, `until_waived`, `never`; `null`, `""` or `inherit` clears it.
    #[serde(default)]
    policy: Option<String>,
}

/// `PUT /runs/{id}/review-policy` `{policy}`: the run family's policy, set on its root run.
async fn set_run_policy(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(b): Json<PolicyBody>) -> ApiResult<Json<Value>> {
    let policy = ReviewPolicy::parse(b.policy.as_deref().unwrap_or("")).map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    let summary = s.engine.set_run_review_policy(&id, policy, &p.username)?;
    Ok(Json(json!({"run": summary, "review_policy": s.engine.review_policy(&id)?})))
}

/// The `/api` routes of this module.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/reviews", get(all_reviews))
        .route("/projects/{id}/reviews", get(project_reviews))
        .route("/projects/{id}/reviews/{rid}", get(get_review))
        .route("/projects/{id}/reviews/{rid}/file", get(review_file))
        .route("/projects/{id}/reviews/{rid}/diff", get(review_diff))
        .route("/projects/{id}/reviews/{rid}/document", get(review_document))
        .route("/projects/{id}/reviews/{rid}/comments", post(add_comment))
        .route("/projects/{id}/reviews/{rid}/comments/{cid}", patch(edit_comment).delete(delete_comment))
        .route("/projects/{id}/reviews/{rid}/decision", post(decide))
        .route("/runs/{id}/review-policy", put(set_run_policy))
}

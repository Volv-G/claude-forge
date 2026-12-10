//! Questions the human is asked: the REST handlers to list, answer and dismiss them
//! for projects, runs and the overseer (see docs/questions.md).

use crate::auth::Principal;
use crate::error::not_found;
use crate::support::{chat_files, chat_images, require, ChatFileRef, ChatImageRef, Need};
use crate::{err, ApiError, ApiResult, AppState};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::Router;
use axum::{Extension, Json};
use forge_engine::questions::{Answer, QuestionError, Reply, OVERSEER_SCOPE};
use serde::Deserialize;
use serde_json::{json, Value};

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
    /// Images uploaded to the chat of the question's project (or the overseer's), referred to as `[image-1]`, ....
    #[serde(default)]
    pub images: Vec<ChatImageRef>,
    /// Files uploaded to the attachments of the question's project (or the overseer's), referred to as `[file-1]`, ....
    #[serde(default)]
    pub files: Vec<ChatFileRef>,
    /// Details alongside the chosen option(s) (questions that allow them).
    #[serde(default)]
    pub details: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct DismissBody {
    #[serde(default)]
    pub explanation: String,
}

pub(crate) fn answer_in(s: &AppState, scope: &str, qid: &str, b: AnswerBody, by: &str) -> ApiResult<Json<Value>> {
    let q = s.engine.questions().resolve(scope, qid, Reply::Answer(Answer { choices: b.choices, text: b.text, images: chat_images(b.images)?, files: chat_files(b.files), details: b.details }), by).map_err(question_error)?;
    Ok(Json(json!({"ok": true, "question": q})))
}

pub(crate) fn dismiss_in(s: &AppState, scope: &str, qid: &str, b: DismissBody, by: &str) -> ApiResult<Json<Value>> {
    let q = s.engine.questions().resolve(scope, qid, Reply::Dismiss(b.explanation), by).map_err(question_error)?;
    Ok(Json(json!({"ok": true, "question": q})))
}

pub(crate) async fn project_questions(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "projects and Prime require")?;
    if s.engine.projects().get(&id).is_none() {
        return Err(not_found(&id));
    }
    Ok(Json(json!({"questions": recent_questions(s.engine.question_views(&id, None))})))
}

pub(crate) async fn project_answer_question(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((id, qid)): Path<(String, String)>,
    Json(b): Json<AnswerBody>,
) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "projects and Prime require")?;
    if s.engine.projects().get(&id).is_none() {
        return Err(not_found(&id));
    }
    answer_in(&s, &id, &qid, b, &p.username)
}

pub(crate) async fn project_dismiss_question(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((id, qid)): Path<(String, String)>,
    Json(b): Json<DismissBody>,
) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "projects and Prime require")?;
    if s.engine.projects().get(&id).is_none() {
        return Err(not_found(&id));
    }
    dismiss_in(&s, &id, &qid, b, &p.username)
}

// ---- runs ----

/// Read with the prime role, like `GET /projects/{id}/questions` (a project's questions include those of its runs); the path guard alone would let viewers read them.
pub(crate) async fn run_questions(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "run questions require")?;
    let scope = s.engine.run_question_scope(&id)?;
    Ok(Json(json!({"questions": recent_questions(s.engine.question_views(&scope, Some(&id)))})))
}

pub(crate) async fn run_answer_question(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((id, qid)): Path<(String, String)>,
    Json(b): Json<AnswerBody>,
) -> ApiResult<Json<Value>> {
    let scope = run_question_scope_of(&s, &id, &qid)?;
    answer_in(&s, &scope, &qid, b, &p.username)
}

pub(crate) async fn run_dismiss_question(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((id, qid)): Path<(String, String)>,
    Json(b): Json<DismissBody>,
) -> ApiResult<Json<Value>> {
    let scope = run_question_scope_of(&s, &id, &qid)?;
    dismiss_in(&s, &scope, &qid, b, &p.username)
}

/// The scope of a question of this run (the question must belong to the run).
fn run_question_scope_of(s: &AppState, run_id: &str, qid: &str) -> Result<String, ApiError> {
    let scope = s.engine.run_question_scope(run_id)?;
    match s.engine.questions().get(&scope, qid) {
        Some(q) if q.run_id.as_deref() == Some(run_id) => Ok(scope),
        _ => Err(err(StatusCode::NOT_FOUND, format!("run `{run_id}` has no question `{qid}`"))),
    }
}

// ---- the overseer ----

pub(crate) async fn overseer_answer_question(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(qid): Path<String>, Json(b): Json<AnswerBody>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "the overseer requires")?;
    answer_in(&s, OVERSEER_SCOPE, &qid, b, &p.username)
}

pub(crate) async fn overseer_dismiss_question(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(qid): Path<String>, Json(b): Json<DismissBody>) -> ApiResult<Json<Value>> {
    require(&s, &p, Need::Prime, "the overseer requires")?;
    dismiss_in(&s, OVERSEER_SCOPE, &qid, b, &p.username)
}

/// The `/api` routes of this module.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/runs/{id}/questions", get(run_questions))
        .route("/runs/{id}/questions/{qid}/answer", post(run_answer_question))
        .route("/runs/{id}/questions/{qid}/dismiss", post(run_dismiss_question))
        .route("/overseer/questions/{qid}/answer", post(overseer_answer_question))
        .route("/overseer/questions/{qid}/dismiss", post(overseer_dismiss_question))
        .route("/projects/{id}/questions", get(project_questions))
        .route("/projects/{id}/questions/{qid}/answer", post(project_answer_question))
        .route("/projects/{id}/questions/{qid}/dismiss", post(project_dismiss_question))
}

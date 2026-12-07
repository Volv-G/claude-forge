//! Questions asked to the human by runs' agent nodes, Prime and the overseer: who asks
//! (the run registry knows the asking execution), whether the asker is still there, the
//! "waiting for you" flag of the asking node, and delivery of answers to non-blocking askers.

use crate::error::EngineError;
use crate::events::{Actor, ActorKind, EventSource, EventSourceKind, Events, ForgeEvent};
use crate::model::LogBody;
use crate::projects::ProjectStore;
use crate::questions::{self, Asker, AskerKind, NewQuestion, Pending, Question, QuestionError, QuestionStatus, QuestionStore};
use crate::run_registry::{RunHandle, RunRegistry};
use crate::runtime::AgentMessage;
use serde::Serialize;
use serde_json::json;
use std::sync::{Arc, Weak};

/// `question.answered` / `question.dismissed` for a question of a project.
fn emit_question(events: &Events, q: &crate::questions::Question) {
    let Some(project) = q.project.as_deref() else { return };
    let ty = match q.status {
        QuestionStatus::Answered => "question.answered",
        QuestionStatus::Dismissed => "question.dismissed",
        _ => return,
    };
    let answer = match q.status {
        QuestionStatus::Answered => q.answer.as_ref().map(|a| a.display()),
        _ => q.explanation.clone(),
    };
    let data = json!({
        "question_id": q.id, "question": q.question, "answer": answer, "run_id": q.run_id,
        "prime": q.asker.is_prime(), "worker": q.asker.worker,
    });
    let actor = q.resolved_by.as_deref().map(|n| Actor::new(ActorKind::User, n)).unwrap_or_else(Actor::system);
    events.emit(ForgeEvent::new(project, EventSource::new(EventSourceKind::Question, Some(q.id.clone())), ty, data).with_actor(actor));
}

/// A reply as text for an asker that takes no image blocks: the image files are listed
/// (`[image-1]: <path>`) so the agent can open them with its file tools.
pub fn with_image_paths(text: String, paths: &[(String, std::path::PathBuf)]) -> String {
    if paths.is_empty() {
        return text;
    }
    let mut out = text;
    out.push_str("\nImages of this reply (open them to see them):");
    for (label, path) in paths {
        out.push_str(&format!("\n[{label}]: {}", path.display()));
    }
    out
}

/// A question plus whether the node that asked it still exists.
#[derive(Debug, Clone, Serialize)]
pub struct QuestionView {
    #[serde(flatten)]
    pub question: Question,
    /// Open question whose asking node is gone (e.g. after a restart): the answer
    /// is stored in the worker's memory when it was a worker, otherwise dropped.
    pub asker_gone: bool,
}

/// Set an execution's "waiting for you" flag (and emit its snapshot) if it differs.
pub(crate) fn set_awaiting(h: &RunHandle, exec_id: &str, waiting: bool) {
    let current = h.state.lock().unwrap().executions.get(exec_id).map(|e| e.awaiting_human);
    if current.is_some_and(|c| c != waiting) {
        h.update_exec(exec_id, |e| {
            e.awaiting_human = waiting;
            if waiting {
                e.human_since = Some(chrono::Utc::now());
            } else if let Some(since) = e.human_since.take() {
                let ms = (chrono::Utc::now() - since).num_milliseconds().max(0) as u64;
                e.add_wait(crate::model::WaitKind::Human, ms);
            }
        });
    }
}

pub struct RunQuestions {
    store: Arc<QuestionStore>,
    projects: Arc<ProjectStore>,
    registry: Arc<RunRegistry>,
    events: Arc<Events>,
}

impl RunQuestions {
    /// Wire the question store to the runs: its hooks keep the asking nodes' flags right.
    pub fn install(store: Arc<QuestionStore>, projects: Arc<ProjectStore>, registry: Arc<RunRegistry>, events: Arc<Events>) -> Arc<Self> {
        let this = Arc::new(RunQuestions { store, projects, registry, events });
        let weak: Weak<RunQuestions> = Arc::downgrade(&this);
        {
            // The flag flips in the same step as the question (inside the store's
            // lock), so nobody sees an open question whose node isn't "waiting".
            let weak = weak.clone();
            this.store.add_pre_hook(Arc::new(move |q, waiting| {
                let Some(this) = weak.upgrade() else { return };
                // Prime's questions and a review step's own question don't drive the flag:
                // the review step alone owns its execution's "waiting for you".
                if q.asker.is_prime() || q.asker.kind == AskerKind::Review {
                    return;
                }
                let (Some(run_id), Some(exec_id)) = (q.asker.run_id.as_deref(), q.asker.exec_id.as_deref()) else { return };
                if let Some(h) = this.registry.find(run_id) {
                    set_awaiting(&h, exec_id, waiting > 0);
                }
            }));
        }
        this.store.add_observer(Arc::new(move |q| {
            if let Some(this) = weak.upgrade() {
                this.on_question_changed(q);
            }
        }));
        this
    }

    pub fn store(&self) -> &Arc<QuestionStore> {
        &self.store
    }

    /// Keep the node's "waiting for you" flag right and deliver answers to
    /// non-blocking askers (called after every question change).
    fn on_question_changed(&self, q: &Question) {
        emit_question(&self.events, q);
        if q.asker.is_prime() {
            return; // the chat manager follows Prime's questions
        }
        if q.asker.kind == AskerKind::Review {
            return; // the reviews observer decides the review; the step owns its flag
        }
        let (Some(run_id), Some(exec_id)) = (q.asker.run_id.as_deref(), q.asker.exec_id.as_deref()) else { return };
        let handle = self.registry.find(run_id);
        if let Some(h) = &handle {
            set_awaiting(h, exec_id, self.store.open_blocking_for(&q.scope(), exec_id) > 0);
        }
        if q.wait || !matches!(q.status, QuestionStatus::Answered | QuestionStatus::Dismissed) {
            return;
        }
        // The answer's files go along as paths and excerpts (the agent opens them with its tools).
        let text = self.store.reply_text(q);
        if let Some(h) = &handle {
            let tx = h.controls.lock().unwrap().get(exec_id).and_then(|c| c.input.clone());
            if let Some(tx) = tx {
                // The answer's images go along as image blocks, like a chat message's.
                let (images, missing) = self.store.answer_images(q);
                if tx.send(AgentMessage { text: text.clone(), images }).is_ok() {
                    h.log(exec_id, LogBody::System { text: format!("delivered the human's reply to {}", q.id) });
                    if !missing.is_empty() {
                        h.log(exec_id, LogBody::System { text: format!("couldn't attach {} of the reply to {}: the files are missing", missing.join(", "), q.id) });
                    }
                    return;
                }
            }
        }
        // Not running any more: a worker keeps it in its memory for its next use. A queued
        // message is text only, so it names the image files for the worker to open.
        if let (Some(project), Some(worker)) = (&q.project, &q.asker.worker) {
            self.projects.queue_worker_message(project, worker, q.asker.instance.as_deref().unwrap_or_default(), with_image_paths(text, &self.store.answer_image_paths(q)));
        }
    }

    /// Prime of a project asks the user.
    pub fn ask_prime(&self, project: &str, n: &NewQuestion) -> Result<(Question, Option<Pending>), QuestionError> {
        if self.projects.get(project).is_none() {
            return Err(QuestionError::NotFound(format!("project `{project}` not found")));
        }
        self.store.ask(Some(project.to_string()), None, Asker::prime(), n)
    }

    /// The overseer asks the user (never triaged).
    pub fn ask_overseer(&self, n: &NewQuestion) -> Result<(Question, Option<Pending>), QuestionError> {
        self.store.ask(Some(questions::OVERSEER_SCOPE.to_string()), None, Asker::prime(), n)
    }

    /// An agent node of a run asks the user.
    pub fn ask_exec(&self, run_id: &str, exec_id: &str, n: &NewQuestion) -> Result<(Question, Option<Pending>), QuestionError> {
        let h = self.registry.handle(run_id).map_err(|e| QuestionError::NotFound(e.to_string()))?;
        let (worker, instance, project) = {
            let st = h.state.lock().unwrap();
            let e = st.executions.get(exec_id).ok_or_else(|| QuestionError::NotFound(format!("execution `{exec_id}` not found")))?;
            (e.agent.as_ref().and_then(|a| a.worker.clone()), st.worktree.clone().unwrap_or_default(), st.project_id.clone())
        };
        let asker = Asker { kind: AskerKind::Agent, run_id: Some(run_id.into()), exec_id: Some(exec_id.into()), instance: worker.is_some().then_some(instance), worker, backlog: None, review: None };
        self.store.ask(project, Some(run_id.to_string()), asker, n)
    }

    /// The scope (project id, or `run:<id>`) a run's questions are stored under.
    pub fn run_scope(&self, run_id: &str) -> Result<String, EngineError> {
        let h = self.registry.handle(run_id)?;
        let project = h.state.lock().unwrap().project_id.clone();
        Ok(questions::scope_key(project.as_deref(), Some(run_id)))
    }

    /// Questions of a scope with whether their asker is still there; a project's
    /// scope restricted to one run if `run_id` is given.
    pub fn views(&self, scope: &str, run_id: Option<&str>) -> Vec<QuestionView> {
        self.store
            .list(scope)
            .into_iter()
            .filter(|q| run_id.is_none_or(|r| q.run_id.as_deref() == Some(r)))
            .map(|q| {
                let asker_gone = q.status == QuestionStatus::Open && !q.asker.is_prime() && !self.asker_live(&q);
                QuestionView { question: q, asker_gone }
            })
            .collect()
    }

    fn asker_live(&self, q: &Question) -> bool {
        // A backlog is persisted and takes its answers through a store observer, also after a
        // restart; so is a review (its question is cancelled when the review closes).
        if matches!(q.asker.kind, AskerKind::Backlog | AskerKind::Review) {
            return true;
        }
        let (Some(r), Some(e)) = (&q.asker.run_id, &q.asker.exec_id) else { return false };
        self.registry.find(r).is_some_and(|h| h.controls.lock().unwrap().contains_key(e))
    }
}

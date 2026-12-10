//! "Ask a human": questions that agents (Prime, pipeline agents, workers) put to
//! the user, and the user's answers. See docs/ask-human.md.
//!
//! Questions are stored per scope as an append-only `questions.jsonl` (every state
//! change appends the full question; the last line per id wins):
//! `<project>/questions.jsonl` for project questions (Prime's and those of the
//! project's runs) and `<data_dir>/runs/<run>/questions.jsonl` for runs without a
//! project. Observers are told about every change (after the store's lock is
//! released) so the chat, the run graph and message delivery can react.
//!
//! Locking: every scope (a project, a run without a project, the overseer) has its own state
//! lock, so questions of different scopes never wait for each other. The registry of scopes
//! is locked only to find or create a scope. A change updates the scope's state and queues
//! its line for the file under the state lock; the lines are written after it is released,
//! in queue order, under the scope's write lock. The pre-hooks run inside the state lock
//! (they must not call back into the store); observers run after the file is written, outside
//! every lock.
//!
//! Lock order: `scopes` (briefly) -> a scope's `write` -> its `state`. The state lock is never
//! held while taking the write lock, and `pre_hooks`/`observers`/`triage_gate` are only held to
//! copy what they hold.

use crate::attachments::{AttachmentStore, ChatFile};
use crate::model::ChatImage;
use crate::projects::ProjectStore;
use crate::runtime::PromptImage;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

pub const MAX_QUESTION_CHARS: usize = 20_000;
pub const MAX_OPTIONS: usize = 30;
pub const MAX_OPTION_CHARS: usize = 500;
/// At most this many images per answer (as per chat message).
pub const MAX_ANSWER_IMAGES: usize = 20;

/// Scope of the overseer's own questions (<data>/overseer/questions.jsonl).
pub const OVERSEER_SCOPE: &str = "_overseer";
crate::util::wire::string_enum! {
    /// Where a question is in the overseer's triage.
    pub enum Triage {
        /// The overseer decides (hidden from the user).
        Overseer = "overseer",
        /// The overseer passed it on to the user.
        Escalated = "escalated",
    }
}

crate::util::wire::string_enum! {
    /// What kind of agent asks.
    pub enum AskerKind {
        Prime = "prime",
        /// A pipeline agent node, possibly a worker.
        Agent = "agent",
        /// A backlog item (failure or merge decision); see `Asker::backlog`.
        Backlog = "backlog",
        /// A human review step (docs/design/human-review.md); see `Asker::review`.
        Review = "review",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionStatus {
    Open,
    Answered,
    Dismissed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Asker {
    pub kind: AskerKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    /// The worker's memory slot (worktree id; empty = main workspace).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    /// `<backlog id>/<item id>` of a backlog asker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backlog: Option<String>,
    /// The review (`R<n>`) of a review step's question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
}

impl Asker {
    pub fn prime() -> Self {
        Asker { kind: AskerKind::Prime, run_id: None, exec_id: None, worker: None, instance: None, backlog: None, review: None }
    }
    /// The asker of a backlog item's question, shown as `backlog:<backlog>/<item>`.
    pub fn backlog(backlog: &str, item: &str) -> Self {
        Asker { kind: AskerKind::Backlog, run_id: None, exec_id: None, worker: None, instance: None, backlog: Some(format!("{backlog}/{item}")), review: None }
    }

    pub fn is_prime(&self) -> bool {
        self.kind == AskerKind::Prime
    }

    /// How the overseer's lines and tools name the asker.
    pub fn label(&self) -> String {
        if self.is_prime() {
            return "Prime".into();
        }
        if let Some(b) = &self.backlog {
            return format!("backlog:{b}");
        }
        if let (Some(rv), Some(r)) = (&self.review, &self.run_id) {
            return format!("review {rv} (run {r})");
        }
        match (&self.worker, &self.run_id) {
            // A role's worker: `coder` in the main workspace, `coder@coder/x` in a worktree.
            (Some(w), Some(r)) => match self.instance.as_deref().filter(|i| !i.is_empty()) {
                Some(place) => format!("worker {w}@{place} (run {r})"),
                None => format!("worker {w} (run {r})"),
            },
            (None, Some(r)) => format!("a pipeline agent (run {r})"),
            _ => "an agent".into(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Images the user pasted or dropped into the answer, stored like chat images (in the
    /// question's project or the overseer folder, `images/<file>`); the text refers to them
    /// as `[image-1]`, .... Older answers have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ChatImage>,
    /// Files attached to the answer (`crate::attachments`, in the question's project or the
    /// overseer folder); the text refers to them as `[file-1]`, .... Older answers have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<ChatFile>,
    /// Free-text details alongside the chosen option(s) (docs/design/question-details.md): one box
    /// for the whole answer, only on questions with options that allow details. Images and files
    /// of the answer may be referred to from it. Older answers have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
}

impl Answer {
    /// One line for the asking agent / the transcript. Images the text doesn't mention
    /// are named at the end (`[image-1]`), so the agent can match the attached images.
    pub fn display(&self) -> String {
        let choices = self.choices.join("; ");
        let text = self.text.as_deref().filter(|t| !t.trim().is_empty());
        let details = self.details.as_deref().filter(|t| !t.trim().is_empty());
        let mut out = match (choices.is_empty(), text) {
            (false, Some(t)) => format!("{choices}; other: {t}"),
            (false, None) => choices,
            (true, Some(t)) => t.to_string(),
            (true, None) => String::new(),
        };
        // With details the answer gets labelled lines; without, it stays as it always was.
        if details.is_some() {
            out = format!("choice: {out}");
        }
        let mentioned = |marker: &str| text.is_some_and(|t| t.contains(marker)) || details.is_some_and(|t| t.contains(marker));
        let missing: Vec<String> = self.images.iter().map(|i| &i.label).chain(self.files.iter().map(|f| &f.label)).map(|l| format!("[{l}]")).filter(|m| !mentioned(m)).collect();
        if let Some(d) = details {
            out.push_str(&format!("\ndetails: {d}"));
        }
        for marker in missing {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&marker);
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Question {
    /// `Q<n>`, unique within the project (or the run, for runs without a project).
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The run of a pipeline agent's question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    pub asker: Asker,
    pub question: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub multiple: bool,
    pub allow_free_text: bool,
    /// The user may add free-text details (and images/files) to the chosen option(s); only
    /// meaningful with options. Older questions allow it.
    #[serde(default = "yes")]
    pub allow_details: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    /// The asker's tool call blocks until the answer.
    pub wait: bool,
    pub status: QuestionStatus,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<Answer>,
    /// Why the user dismissed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explanation: Option<String>,
    /// Must reach the user directly: never routed to the overseer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub direct: bool,
    /// "overseer" (the overseer decides first; hidden from the user) or "escalated" (passed on to the user).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triage: Option<Triage>,
    /// The overseer's note when it escalated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalation_note: Option<String>,
}

impl Question {
    /// Waiting for the overseer's decision (not shown to the user yet).
    pub fn with_overseer(&self) -> bool {
        self.status == QuestionStatus::Open && self.triage == Some(Triage::Overseer)
    }

    pub fn scope(&self) -> String {
        scope_key(self.project.as_deref(), self.run_id.as_deref())
    }

    /// `[human answer to Q3] ...` / `[human dismissed Q3] ...`
    pub fn message(&self) -> String {
        match self.status {
            QuestionStatus::Answered => format!("[human answer to {}] {}", self.id, self.answer.as_ref().map(Answer::display).unwrap_or_default()),
            QuestionStatus::Dismissed => format!("[human dismissed {}] {}", self.id, self.explanation.clone().unwrap_or_default()),
            _ => format!("[human question {}] {:?}", self.id, self.status),
        }
    }
}

fn yes() -> bool {
    true
}

/// What an asker supplies.
#[derive(Debug, Clone)]
pub struct NewQuestion {
    pub question: String,
    pub options: Vec<String>,
    pub multiple: bool,
    pub allow_free_text: bool,
    /// Offer the details box next to the options (default true).
    pub allow_details: bool,
    pub context: Option<String>,
    pub wait: bool,
    /// Skip the overseer: the user must see it (approvals, manual steps).
    pub direct: bool,
}

impl Default for NewQuestion {
    fn default() -> Self {
        NewQuestion { question: String::new(), options: vec![], multiple: false, allow_free_text: false, allow_details: true, context: None, wait: false, direct: false }
    }
}

/// The user's reply.
#[derive(Debug, Clone)]
pub enum Reply {
    Answer(Answer),
    Dismiss(String),
}

#[derive(Debug)]
pub enum QuestionError {
    NotFound(String),
    /// Already answered, dismissed or cancelled.
    Closed(String),
    Invalid(String),
}

impl std::fmt::Display for QuestionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            QuestionError::NotFound(m) | QuestionError::Closed(m) | QuestionError::Invalid(m) => f.write_str(m),
        }
    }
}
impl std::error::Error for QuestionError {}

fn invalid(m: impl Into<String>) -> QuestionError {
    QuestionError::Invalid(m.into())
}

pub fn scope_key(project: Option<&str>, run_id: Option<&str>) -> String {
    match (project, run_id) {
        (Some(p), _) => p.to_string(),
        (None, Some(r)) => format!("run:{r}"),
        (None, None) => "run:".into(),
    }
}

/// Normalise and check what an agent asked.
pub fn validate_new(n: &NewQuestion) -> Result<NewQuestion, QuestionError> {
    let mut n = n.clone();
    n.question = n.question.trim().to_string();
    if n.question.is_empty() {
        return Err(invalid("the question is empty"));
    }
    if n.question.chars().count() > MAX_QUESTION_CHARS {
        return Err(invalid(format!("the question is longer than {MAX_QUESTION_CHARS} characters")));
    }
    let mut options: Vec<String> = Vec::new();
    for o in &n.options {
        let o = o.trim();
        if o.is_empty() {
            continue;
        }
        if o.chars().count() > MAX_OPTION_CHARS {
            return Err(invalid(format!("an option is longer than {MAX_OPTION_CHARS} characters")));
        }
        if !options.iter().any(|x| x == o) {
            options.push(o.to_string());
        }
    }
    if options.len() > MAX_OPTIONS {
        return Err(invalid(format!("at most {MAX_OPTIONS} options")));
    }
    if options.is_empty() && !n.allow_free_text {
        return Err(invalid("give `options`, or leave `allow_free_text` on so the user can type an answer"));
    }
    if n.multiple && options.len() < 2 {
        return Err(invalid("`multiple` needs at least two options"));
    }
    n.options = options;
    n.context = n.context.map(|c| c.trim().to_string()).filter(|c| !c.is_empty());
    Ok(n)
}

/// Check an answer against a question.
pub fn validate_answer(q: &Question, a: &Answer) -> Result<Answer, QuestionError> {
    let text = a.text.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(String::from);
    let mut choices: Vec<String> = Vec::new();
    for c in &a.choices {
        if !q.options.iter().any(|o| o == c) {
            return Err(invalid(format!("`{c}` is not one of the options")));
        }
        if !choices.contains(c) {
            choices.push(c.clone());
        }
    }
    if !q.multiple && choices.len() > 1 {
        return Err(invalid("this question takes a single choice"));
    }
    if text.is_some() && !q.allow_free_text {
        return Err(invalid("this question does not take a free-text answer"));
    }
    let details = a.details.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(String::from);
    let takes_details = q.allow_details && !q.options.is_empty();
    if details.is_some() && !takes_details {
        return Err(invalid("this question does not take details"));
    }
    if details.as_ref().is_some_and(|d| d.chars().count() > MAX_QUESTION_CHARS) {
        return Err(invalid(format!("the details are longer than {MAX_QUESTION_CHARS} characters")));
    }
    if details.is_some() && choices.is_empty() && text.is_none() {
        return Err(invalid("choose an option to add details to"));
    }
    let images = validate_images(&a.images)?;
    if (!images.is_empty() || !a.files.is_empty()) && !q.allow_free_text && !takes_details {
        return Err(invalid("this question does not take images or files (it takes no free-text answer or details)"));
    }
    if choices.is_empty() && text.is_none() && images.is_empty() && a.files.is_empty() {
        return Err(invalid(if q.options.is_empty() { "an answer is required" } else { "choose an option (or write an answer)" }));
    }
    // The files are checked against the attachment store by `QuestionStore::resolve`.
    Ok(Answer { choices, text, images, files: a.files.clone(), details })
}

/// Labels `image-<n>` (unique) and uploaded file names `<uuid>.<ext>`; the media type comes
/// from the file name, not from the client.
fn validate_images(images: &[ChatImage]) -> Result<Vec<ChatImage>, QuestionError> {
    use crate::util::images::{valid_image_file, valid_image_label};
    if images.len() > MAX_ANSWER_IMAGES {
        return Err(invalid(format!("at most {MAX_ANSWER_IMAGES} images per answer")));
    }
    let mut out: Vec<ChatImage> = Vec::new();
    for img in images {
        if !valid_image_label(&img.label) {
            return Err(invalid(format!("invalid image label `{}`", img.label)));
        }
        if out.iter().any(|o| o.label == img.label) {
            return Err(invalid(format!("image label `{}` is used twice", img.label)));
        }
        let media = valid_image_file(&img.file).ok_or_else(|| invalid(format!("invalid image file `{}`", img.file)))?;
        out.push(ChatImage { label: img.label.clone(), file: img.file.clone(), media_type: media.to_string() });
    }
    Ok(out)
}

pub type Observer = Arc<dyn Fn(&Question) + Send + Sync>;

/// Decides whether a new question of a project goes to the overseer first (the overseer's
/// policy: which questions it takes, and whether it is able to right now).
pub type TriageGate = Arc<dyn Fn(&str, &NewQuestion) -> bool + Send + Sync>;

/// Runs INSIDE the store's lock, before a change becomes visible to anyone who
/// reads the store, with the number of open blocking questions the asking
/// execution has after the change. It must not call back into the store.
type PreHook = Arc<dyn Fn(&Question, usize) + Send + Sync>;

/// What one scope holds, behind its own lock.
#[derive(Default)]
struct ScopeState {
    /// The scope's questions, oldest first; `None` until first used (or after `forget`).
    loaded: Option<Vec<Question>>,
    waiters: HashMap<String, oneshot::Sender<Question>>,
    /// Lines (file, JSON) changed since the last write, in the order of the changes.
    outbox: Vec<(PathBuf, String)>,
}

#[derive(Default)]
struct ScopeSlot {
    state: Mutex<ScopeState>,
    /// Held while the outbox is written, so lines reach the file in order.
    write: Mutex<()>,
}

pub struct QuestionStore {
    projects: Arc<ProjectStore>,
    runs_dir: PathBuf,
    scopes: Mutex<HashMap<String, Arc<ScopeSlot>>>,
    observers: Mutex<Vec<Observer>>,
    pre_hooks: Mutex<Vec<PreHook>>,
    /// Is the overseer able to triage right now? (unset: nothing is triaged)
    triage_gate: Mutex<Option<TriageGate>>,
    overseer_dir: PathBuf,
    /// Files attached to answers (shared with the chats: the engine uses this store).
    attachments: Arc<AttachmentStore>,
}

/// Held by a blocking asker; dropping it before the answer arrived (the tool
/// call was abandoned: cancelled node, closed connection) cancels the question.
pub struct Pending {
    rx: oneshot::Receiver<Question>,
    store: Arc<QuestionStore>,
    scope: String,
    id: String,
    done: bool,
}

impl Pending {
    /// The question once it is no longer open.
    pub async fn wait(mut self) -> Question {
        let r = (&mut self.rx).await;
        self.done = true;
        match r {
            Ok(q) => q,
            // The store dropped the sender (cannot normally happen): treat as cancelled.
            Err(_) => self.store.get(&self.scope, &self.id).unwrap_or_else(|| unreachable_question(&self.id)),
        }
    }
}

fn unreachable_question(id: &str) -> Question {
    Question {
        id: id.into(),
        project: None,
        run_id: None,
        asker: Asker::prime(),
        question: String::new(),
        options: vec![],
        multiple: false,
        allow_free_text: true,
        allow_details: true,
        context: None,
        wait: true,
        status: QuestionStatus::Cancelled,
        created_at: Utc::now(),
        resolved_at: None,
        resolved_by: None,
        answer: None,
        explanation: None,
        direct: false,
        triage: None,
        escalation_note: None,
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.done {
            let _ = self.store.cancel(&self.scope, &self.id);
        }
    }
}

impl QuestionStore {
    pub fn new(projects: Arc<ProjectStore>, data_dir: &std::path::Path) -> Arc<Self> {
        Arc::new(QuestionStore { projects, runs_dir: data_dir.join("runs"), scopes: Mutex::new(HashMap::new()), observers: Mutex::new(vec![]), pre_hooks: Mutex::new(vec![]), triage_gate: Mutex::new(None), overseer_dir: data_dir.join("overseer"), attachments: Arc::new(AttachmentStore::new(data_dir)) })
    }

    /// The attachment store (chat and answer files).
    pub fn attachments(&self) -> &Arc<AttachmentStore> {
        &self.attachments
    }

    /// Route project questions to the overseer first while gate says it can take them.
    pub fn set_triage_gate(&self, gate: TriageGate) {
        *self.triage_gate.lock().unwrap() = Some(gate);
    }

    fn triage_now(&self, project: Option<&str>, n: &NewQuestion) -> bool {
        let Some(project) = project else { return false };
        let gate = self.triage_gate.lock().unwrap().clone();
        gate.is_some_and(|g| g(project, n))
    }

    pub fn add_observer(&self, o: Observer) {
        self.observers.lock().unwrap().push(o);
    }

    pub fn add_pre_hook(&self, h: PreHook) {
        self.pre_hooks.lock().unwrap().push(h);
    }

    /// Call the pre-hooks (store lock held by the caller): `list` is the scope's
    /// questions including `q` in its new state.
    fn pre_notify(&self, q: &Question, list: &[Question]) {
        let hooks = self.pre_hooks.lock().unwrap().clone();
        if hooks.is_empty() {
            return;
        }
        let waiting = list
            .iter()
            .filter(|x| x.status == QuestionStatus::Open && x.wait && x.asker.exec_id.is_some() && x.asker.exec_id == q.asker.exec_id)
            .count();
        for h in hooks {
            h(q, waiting);
        }
    }

    fn notify(&self, q: &Question) {
        let obs = self.observers.lock().unwrap().clone();
        for o in obs {
            o(q);
        }
    }

    /// Where the images of a scope's answers are stored: the chat images of the project
    /// (`<project>/images`) or of the overseer (`<data>/overseer/images`). Runs without a
    /// project have no image folder, so their answers take no images.
    pub fn images_dir(&self, scope: &str) -> Option<PathBuf> {
        if scope == OVERSEER_SCOPE {
            return Some(self.overseer_dir.join("images"));
        }
        (!scope.starts_with("run:")).then(|| self.projects.dir(scope).join("images"))
    }

    /// The images of an answered question, read for the asking agent (base64), and the
    /// labels of those that could not be read (left out rather than failing the delivery).
    pub fn answer_images(&self, q: &Question) -> (Vec<PromptImage>, Vec<String>) {
        use base64::Engine as _;
        let (mut loaded, mut missing) = (Vec::new(), Vec::new());
        let Some(answer) = q.answer.as_ref().filter(|a| q.status == QuestionStatus::Answered && !a.images.is_empty()) else { return (loaded, missing) };
        let dir = self.images_dir(&q.scope());
        for img in &answer.images {
            match dir.as_ref().map(|d| std::fs::read(d.join(&img.file))) {
                Some(Ok(bytes)) => loaded.push(PromptImage { label: img.label.clone(), media_type: img.media_type.clone(), data: base64::engine::general_purpose::STANDARD.encode(bytes) }),
                _ => missing.push(img.label.clone()),
            }
        }
        (loaded, missing)
    }

    /// The image files of an answered question (label, absolute path), for an asker that
    /// only takes text (a worker's queued message): it opens the files itself.
    pub fn answer_image_paths(&self, q: &Question) -> Vec<(String, PathBuf)> {
        let (Some(answer), Some(dir)) = (q.answer.as_ref(), self.images_dir(&q.scope())) else { return vec![] };
        answer.images.iter().map(|i| (i.label.clone(), dir.join(&i.file))).collect()
    }

    /// The files of an answered question as text for the asking agent: paths, descriptions and
    /// excerpts, framed as untrusted data (empty without files).
    pub fn answer_files_text(&self, q: &Question) -> String {
        match q.answer.as_ref().filter(|a| q.status == QuestionStatus::Answered && !a.files.is_empty()) {
            Some(a) => self.attachments.render_for_agent(&q.scope(), &a.files),
            None => String::new(),
        }
    }

    /// [`Question::message`] plus the answer's files ([`Self::answer_files_text`]).
    pub fn reply_text(&self, q: &Question) -> String {
        q.message() + &self.answer_files_text(q)
    }

    fn path(&self, scope: &str) -> PathBuf {
        if scope == OVERSEER_SCOPE {
            return self.overseer_dir.join("questions.jsonl");
        }
        match scope.strip_prefix("run:") {
            Some(run) => self.runs_dir.join(run).join("questions.jsonl"),
            None => self.projects.dir(scope).join("questions.jsonl"),
        }
    }

    fn load(&self, scope: &str) -> Vec<Question> {
        let mut out: Vec<Question> = Vec::new();
        if let Ok(text) = std::fs::read_to_string(self.path(scope)) {
            for line in text.lines().filter(|l| !l.trim().is_empty()) {
                match serde_json::from_str::<Question>(line) {
                    Ok(q) => match out.iter_mut().find(|x| x.id == q.id) {
                        Some(slot) => *slot = q,
                        None => out.push(q),
                    },
                    Err(e) => tracing::warn!("questions {scope}: skipping bad line: {e}"),
                }
            }
        }
        out
    }

    /// Queue the line of a change for the scope's file (see [`Self::flush`]).
    fn queue(&self, state: &mut ScopeState, q: &Question) {
        if let Ok(line) = serde_json::to_string(q) {
            state.outbox.push((self.path(&q.scope()), line));
        }
    }

    fn slot(&self, scope: &str) -> Arc<ScopeSlot> {
        self.scopes.lock().unwrap().entry(scope.to_string()).or_default().clone()
    }

    /// Write the queued lines of a scope, in order, outside the state lock.
    fn flush(&self, scope: &str) {
        let slot = self.slot(scope);
        let _write = slot.write.lock().unwrap();
        let lines = std::mem::take(&mut slot.state.lock().unwrap().outbox);
        for (path, line) in lines {
            if let Some(dir) = path.parent() {
                if let Err(e) = std::fs::create_dir_all(dir) {
                    tracing::warn!("questions: cannot create {}: {e}", dir.display());
                }
            }
            match std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                Ok(mut f) => {
                    if let Err(e) = writeln!(f, "{line}") {
                        tracing::warn!("questions: cannot write {}: {e}", path.display());
                    }
                }
                Err(e) => tracing::warn!("questions: cannot write {}: {e}", path.display()),
            }
        }
    }

    fn with_scope<T>(&self, scope: &str, f: impl FnOnce(&mut ScopeState, &str) -> T) -> T {
        let slot = self.slot(scope);
        let mut state = slot.state.lock().unwrap();
        if state.loaded.is_none() {
            state.loaded = Some(self.load(scope));
        }
        f(&mut state, scope)
    }

    /// All questions of a scope, oldest first.
    pub fn list(&self, scope: &str) -> Vec<Question> {
        self.with_scope(scope, |st, _| st.loaded.clone().unwrap_or_default())
    }

    pub fn get(&self, scope: &str, id: &str) -> Option<Question> {
        self.list(scope).into_iter().find(|q| q.id == id)
    }

    /// Open questions a node is blocked on.
    pub fn open_blocking_for(&self, scope: &str, exec_id: &str) -> usize {
        self.list(scope).iter().filter(|q| q.status == QuestionStatus::Open && q.wait && q.asker.exec_id.as_deref() == Some(exec_id)).count()
    }

    /// Forget a deleted project's questions (the files go with its folder).
    pub fn forget(&self, scope: &str) {
        if let Some(slot) = self.scopes.lock().unwrap().get(scope).cloned() {
            slot.state.lock().unwrap().loaded = None;
        }
    }

    /// Record a new open question. A blocking one returns a [`Pending`] to wait on.
    pub fn ask(self: &Arc<Self>, project: Option<String>, run_id: Option<String>, asker: Asker, n: &NewQuestion) -> Result<(Question, Option<Pending>), QuestionError> {
        let n = validate_new(n)?;
        let run_id = if asker.is_prime() { None } else { run_id };
        let scope = scope_key(project.as_deref(), run_id.as_deref());
        let triage = self.triage_now(project.as_deref(), &n);
        let (q, rx) = self.with_scope(&scope, |state, _| {
            let next = state.loaded.as_ref().map(|l| l.iter().filter_map(|q| q.id.strip_prefix('Q').and_then(|n| n.parse::<u64>().ok())).max().unwrap_or(0)).unwrap_or(0) + 1;
            let q = Question {
                id: format!("Q{next}"),
                project,
                run_id,
                asker,
                question: n.question,
                options: n.options,
                multiple: n.multiple,
                allow_free_text: n.allow_free_text,
                allow_details: n.allow_details,
                context: n.context,
                wait: n.wait,
                status: QuestionStatus::Open,
                created_at: Utc::now(),
                resolved_at: None,
                resolved_by: None,
                answer: None,
                explanation: None,
                direct: n.direct,
                triage: triage.then_some(Triage::Overseer),
                escalation_note: None,
            };
            let rx = n.wait.then(|| {
                let (tx, rx) = oneshot::channel();
                state.waiters.insert(q.id.clone(), tx);
                rx
            });
            let list = state.loaded.as_mut().unwrap();
            list.push(q.clone());
            self.pre_notify(&q, list);
            self.queue(state, &q);
            (q, rx)
        });
        self.flush(&scope);
        self.notify(&q);
        let pending = rx.map(|rx| Pending { rx, store: self.clone(), scope: q.scope(), id: q.id.clone(), done: false });
        Ok((q, pending))
    }

    fn close(&self, scope: &str, id: &str, apply: impl FnOnce(&mut Question) -> Result<(), QuestionError>) -> Result<Question, QuestionError> {
        let q = self.with_scope(scope, |state, _| {
            let list = state.loaded.as_mut().unwrap();
            let q = list.iter_mut().find(|q| q.id == id).ok_or_else(|| QuestionError::NotFound(format!("question `{id}` not found")))?;
            if q.status != QuestionStatus::Open {
                return Err(QuestionError::Closed(format!("question `{id}` is already {}", status_word(q.status))));
            }
            apply(q)?;
            q.resolved_at = Some(Utc::now());
            let q = q.clone();
            self.pre_notify(&q, state.loaded.as_ref().unwrap());
            self.queue(state, &q);
            if let Some(tx) = state.waiters.remove(id) {
                let _ = tx.send(q.clone());
            }
            Ok(q)
        })?;
        self.flush(scope);
        self.notify(&q);
        Ok(q)
    }

    /// The user answers or dismisses an open question.
    pub fn resolve(&self, scope: &str, id: &str, reply: Reply, by: &str) -> Result<Question, QuestionError> {
        let images_dir = self.images_dir(scope);
        let limits = self.projects.get(scope).map(|p| p.attachments).unwrap_or_default();
        let attachments = self.attachments.clone();
        let mut sent: Vec<String> = Vec::new();
        let q = self.close(scope, id, |q| {
            match reply {
                Reply::Answer(a) => {
                    let mut a = validate_answer(q, &a)?;
                    if !a.files.is_empty() {
                        a.files = attachments.validate_refs(scope, &a.files, &limits).map_err(|e| invalid(e.to_string()))?;
                        sent = a.files.iter().map(|f| f.id.clone()).collect();
                    }
                    if !a.images.is_empty() {
                        let dir = images_dir.as_ref().ok_or_else(|| invalid("answers to questions of runs without a project take no images"))?;
                        if let Some(img) = a.images.iter().find(|i| !dir.join(&i.file).is_file()) {
                            return Err(invalid(format!("image `{}` was not uploaded", img.file)));
                        }
                    }
                    q.answer = Some(a);
                    q.status = QuestionStatus::Answered;
                }
                Reply::Dismiss(why) => {
                    let why = why.trim();
                    if why.is_empty() {
                        return Err(invalid("an explanation is required to dismiss a question"));
                    }
                    q.explanation = Some(why.to_string());
                    q.status = QuestionStatus::Dismissed;
                }
            }
            q.resolved_by = Some(by.to_string());
            Ok(())
        })?;
        self.attachments.mark_sent(scope, &sent);
        Ok(q)
    }

    /// The overseer passes a question it is deciding on to the user, with a note.
    pub fn escalate(&self, scope: &str, id: &str, note: &str) -> Result<Question, QuestionError> {
        let q = self.with_scope(scope, |state, _| {
            let list = state.loaded.as_mut().unwrap();
            let q = list.iter_mut().find(|q| q.id == id).ok_or_else(|| QuestionError::NotFound(format!("question `{id}` not found")))?;
            if q.status != QuestionStatus::Open {
                return Err(QuestionError::Closed(format!("question `{id}` is already {}", status_word(q.status))));
            }
            if q.triage != Some(Triage::Overseer) {
                return Err(invalid(format!("question `{id}` is not waiting for the overseer")));
            }
            q.triage = Some(Triage::Escalated);
            q.escalation_note = Some(note.trim().to_string()).filter(|n| !n.is_empty());
            let q = q.clone();
            self.queue(state, &q);
            Ok(q)
        })?;
        self.flush(scope);
        self.notify(&q);
        Ok(q)
    }

    /// Every open question (all projects and the overseer's own), oldest first.
    pub fn open_all(&self) -> Vec<Question> {
        let mut scopes: Vec<String> = self.projects.list().into_iter().map(|p| p.id).collect();
        scopes.push(OVERSEER_SCOPE.to_string());
        let mut out: Vec<Question> = scopes.iter().flat_map(|s| self.list(s)).filter(|q| q.status == QuestionStatus::Open).collect();
        out.sort_by_key(|q| q.created_at);
        out
    }

    pub fn cancel(&self, scope: &str, id: &str) -> Result<Question, QuestionError> {
        self.close(scope, id, |q| {
            q.status = QuestionStatus::Cancelled;
            Ok(())
        })
    }

    /// Cancel the open blocking questions of an execution (it ended or was cancelled).
    pub fn cancel_exec(&self, scope: &str, exec_id: &str) {
        let ids: Vec<String> = self
            .list(scope)
            .into_iter()
            .filter(|q| q.status == QuestionStatus::Open && q.wait && q.asker.exec_id.as_deref() == Some(exec_id))
            .map(|q| q.id)
            .collect();
        for id in ids {
            let _ = self.cancel(scope, &id);
        }
    }
}

pub fn status_word(s: QuestionStatus) -> &'static str {
    match s {
        QuestionStatus::Open => "open",
        QuestionStatus::Answered => "answered",
        QuestionStatus::Dismissed => "dismissed",
        QuestionStatus::Cancelled => "cancelled",
    }
}

/// The tool result a blocked asker gets.
pub fn tool_result(q: &Question) -> Result<String, String> {
    match q.status {
        QuestionStatus::Answered => Ok(format!("The user answered {}: {}", q.id, q.answer.as_ref().map(Answer::display).unwrap_or_default())),
        QuestionStatus::Dismissed => Ok(format!("The user dismissed {} without answering: {}", q.id, q.explanation.clone().unwrap_or_default())),
        _ => Err(format!("question {} was cancelled before the user answered", q.id)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (Arc<QuestionStore>, Arc<ProjectStore>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("forge-questions-{}", rand::random::<u32>()));
        let projects = Arc::new(ProjectStore::open(&dir).unwrap());
        projects.create("Demo", None, &dir, None).unwrap();
        (QuestionStore::new(projects.clone(), &dir), projects, dir)
    }

    fn nq(options: &[&str], multiple: bool, free: bool, wait: bool) -> NewQuestion {
        NewQuestion { question: "Which?".into(), options: options.iter().map(|s| s.to_string()).collect(), multiple, allow_free_text: free, context: None, wait, direct: false, ..Default::default() }
    }

    fn agent(run: &str, exec: &str) -> Asker {
        Asker { kind: AskerKind::Agent, run_id: Some(run.into()), exec_id: Some(exec.into()), worker: None, instance: None, backlog: None, review: None }
    }

    #[test]
    fn asking_validates_and_numbers() {
        let (s, _, dir) = store();
        assert!(s.ask(Some("demo".into()), None, Asker::prime(), &NewQuestion { question: "  ".into(), allow_free_text: true, ..Default::default() }).is_err());
        // neither options nor free text: nothing to answer with
        assert!(s.ask(Some("demo".into()), None, Asker::prime(), &nq(&[], false, false, false)).is_err());
        // multiple needs options
        assert!(s.ask(Some("demo".into()), None, Asker::prime(), &nq(&["a"], true, true, false)).is_err());
        let (q1, p) = s.ask(Some("demo".into()), None, Asker::prime(), &nq(&["a", " a ", "b", ""], false, true, false)).unwrap();
        assert!(p.is_none());
        assert_eq!((q1.id.as_str(), q1.options.clone()), ("Q1", vec!["a".to_string(), "b".to_string()]));
        let (q2, _) = s.ask(Some("demo".into()), None, Asker::prime(), &nq(&[], false, true, false)).unwrap();
        assert_eq!(q2.id, "Q2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn answers_are_validated() {
        let (s, _, dir) = store();
        let (single, _) = s.ask(Some("demo".into()), None, Asker::prime(), &nq(&["a", "b"], false, false, false)).unwrap();
        let ans = |choices: &[&str], text: Option<&str>| Reply::Answer(Answer { choices: choices.iter().map(|c| c.to_string()).collect(), text: text.map(String::from), images: vec![], files: vec![], details: None });
        for bad in [ans(&[], None), ans(&["zzz"], None), ans(&["a", "b"], None), ans(&[], Some("free")), ans(&["a"], Some("free"))] {
            assert!(matches!(s.resolve("demo", &single.id, bad, "ann"), Err(QuestionError::Invalid(_))));
        }
        let q = s.resolve("demo", &single.id, ans(&["b"], None), "ann").unwrap();
        assert_eq!((q.status, q.resolved_by.as_deref(), q.answer.unwrap().display()), (QuestionStatus::Answered, Some("ann"), "b".to_string()));
        // closed: no second answer
        assert!(matches!(s.resolve("demo", &single.id, ans(&["a"], None), "ann"), Err(QuestionError::Closed(_))));

        let (multi, _) = s.ask(Some("demo".into()), None, Asker::prime(), &nq(&["a", "b", "c"], true, true, false)).unwrap();
        let q = s.resolve("demo", &multi.id, ans(&["a", "c"], Some("and d")), "ann").unwrap();
        assert_eq!(q.message(), "[human answer to Q2] a; c; other: and d");
        let (free, _) = s.ask(Some("demo".into()), None, Asker::prime(), &nq(&[], false, true, false)).unwrap();
        assert_eq!(s.resolve("demo", &free.id, ans(&[], Some("  typed ")), "ann").unwrap().answer.unwrap().display(), "typed");
        assert!(matches!(s.resolve("demo", "Q99", ans(&["a"], None), "ann"), Err(QuestionError::NotFound(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn answers_take_uploaded_images() {
        let (s, projects, dir) = store();
        let img_dir = s.images_dir("demo").unwrap();
        assert_eq!(img_dir, projects.dir("demo").join("images"));
        std::fs::create_dir_all(&img_dir).unwrap();
        let file = format!("{}.png", uuid::Uuid::new_v4());
        std::fs::write(img_dir.join(&file), b"\x89PNG\r\n\x1a\nx").unwrap();
        let img = |label: &str, file: &str| ChatImage { label: label.into(), file: file.into(), media_type: "text/html".into() };
        let ans = |text: Option<&str>, images: Vec<ChatImage>| Reply::Answer(Answer { choices: vec![], text: text.map(String::from), images, files: vec![], details: None });

        let (q, _) = s.ask(Some("demo".into()), None, Asker::prime(), &nq(&[], false, true, false)).unwrap();
        let never_uploaded = format!("{}.png", uuid::Uuid::new_v4());
        for bad in [
            ans(None, vec![img("pic", &file)]),
            ans(None, vec![img("image-1", "../x.png")]),
            ans(None, vec![img("image-1", &never_uploaded)]),
            ans(None, vec![img("image-1", &file), img("image-1", &file)]),
            ans(None, (1..=21).map(|n| img(&format!("image-{n}"), &file)).collect()),
        ] {
            assert!(matches!(s.resolve("demo", &q.id, bad, "ann"), Err(QuestionError::Invalid(_))));
        }
        // images alone answer a free-text question; the media type comes from the file name
        let done = s.resolve("demo", &q.id, ans(None, vec![img("image-1", &file)]), "ann").unwrap();
        let a = done.answer.clone().unwrap();
        assert_eq!(a.images[0].media_type, "image/png");
        assert_eq!(done.message(), "[human answer to Q1] [image-1]");
        let (loaded, missing) = s.answer_images(&done);
        assert_eq!((loaded.len(), loaded[0].label.as_str(), missing.len()), (1, "image-1", 0));
        assert_eq!(s.answer_image_paths(&done), vec![("image-1".to_string(), img_dir.join(&file))]);
        // persisted with the question
        s.forget("demo");
        assert_eq!(s.get("demo", "Q1").unwrap().answer.unwrap().images, a.images);

        // a question without free text and without details takes no images
        let (opts, _) = s.ask(Some("demo".into()), None, Asker::prime(), &NewQuestion { allow_details: false, ..nq(&["a"], false, false, false) }).unwrap();
        let with_choice = Reply::Answer(Answer { choices: vec!["a".into()], text: None, images: vec![img("image-1", &file)], files: vec![], details: None });
        assert!(matches!(s.resolve("demo", &opts.id, with_choice, "ann"), Err(QuestionError::Invalid(_))));
        // runs without a project have no image folder
        assert!(s.images_dir("run:r1").is_none());
        assert!(s.images_dir(OVERSEER_SCOPE).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn answer_display_names_the_images_the_text_does_not_mention() {
        let img = |label: &str| ChatImage { label: label.into(), file: "f.png".into(), media_type: "image/png".into() };
        let a = Answer { choices: vec!["a".into()], text: Some("see [image-2]".into()), images: vec![img("image-1"), img("image-2")], files: vec![], details: None };
        assert_eq!(a.display(), "a; other: see [image-2] [image-1]");
        // An answer stored before answers had images still loads.
        let old: Answer = serde_json::from_str(r#"{"choices":["a"],"text":"t"}"#).unwrap();
        assert!(old.images.is_empty());
        assert!(!serde_json::to_string(&old).unwrap().contains("images"));
    }

    #[test]
    fn dismissing_needs_an_explanation() {
        let (s, _, dir) = store();
        let (q, _) = s.ask(Some("demo".into()), None, Asker::prime(), &nq(&["a"], false, true, false)).unwrap();
        assert!(matches!(s.resolve("demo", &q.id, Reply::Dismiss("  ".into()), "ann"), Err(QuestionError::Invalid(_))));
        let q = s.resolve("demo", &q.id, Reply::Dismiss("not now".into()), "ann").unwrap();
        assert_eq!(q.status, QuestionStatus::Dismissed);
        assert_eq!(q.message(), "[human dismissed Q1] not now");
        assert_eq!(tool_result(&q).unwrap(), "The user dismissed Q1 without answering: not now");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn blocking_ask_gets_the_answer_and_abandoning_cancels() {
        let (s, _, dir) = store();
        let (q, p) = s.ask(Some("demo".into()), None, Asker::prime(), &nq(&["a", "b"], false, true, true)).unwrap();
        let waiter = tokio::spawn(p.unwrap().wait());
        s.resolve("demo", &q.id, Reply::Answer(Answer { choices: vec!["a".into()], text: None, images: vec![], files: vec![], details: None }), "ann").unwrap();
        let done = waiter.await.unwrap();
        assert_eq!(tool_result(&done).unwrap(), "The user answered Q1: a");

        // dropping the pending call (cancelled node / closed connection) cancels the question
        let (q2, p2) = s.ask(Some("demo".into()), None, Asker::prime(), &nq(&["a"], false, true, true)).unwrap();
        drop(p2);
        assert_eq!(s.get("demo", &q2.id).unwrap().status, QuestionStatus::Cancelled);
        assert!(s.resolve("demo", &q2.id, Reply::Dismiss("x".into()), "ann").is_err());

        // the node ending cancels what it is still blocked on
        let (q3, p3) = s.ask(None, Some("run1".into()), agent("run1", "n#1"), &nq(&[], false, true, true)).unwrap();
        assert_eq!(q3.scope(), "run:run1");
        assert_eq!(s.open_blocking_for("run:run1", "n#1"), 1);
        s.cancel_exec("run:run1", "n#1");
        assert_eq!(s.open_blocking_for("run:run1", "n#1"), 0);
        assert_eq!(p3.unwrap().wait().await.status, QuestionStatus::Cancelled);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn questions_survive_a_reload_and_observers_hear_changes() {
        let (s, projects, dir) = store();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        s.add_observer(Arc::new(move |q| sink.lock().unwrap().push((q.id.clone(), q.status))));
        let (a, _) = s.ask(Some("demo".into()), None, Asker::prime(), &nq(&["x", "y"], false, true, false)).unwrap();
        let _keep = s.ask(Some("demo".into()), Some("r1".into()), agent("r1", "n#1"), &nq(&[], false, true, true)).unwrap();
        s.ask(None, Some("r2".into()), agent("r2", "n#1"), &nq(&[], false, true, false)).unwrap();
        s.resolve("demo", &a.id, Reply::Answer(Answer { choices: vec!["y".into()], text: None, images: vec![], files: vec![], details: None }), "ann").unwrap();
        assert_eq!(*seen.lock().unwrap(), [("Q1".to_string(), QuestionStatus::Open), ("Q2".into(), QuestionStatus::Open), ("Q1".into(), QuestionStatus::Open), ("Q1".into(), QuestionStatus::Answered)]);

        let again = QuestionStore::new(projects, &dir);
        let list = again.list("demo");
        assert_eq!(list.len(), 2);
        assert_eq!((list[0].status, list[0].answer.as_ref().unwrap().display()), (QuestionStatus::Answered, "y".to_string()));
        assert_eq!((list[1].status, list[1].run_id.as_deref(), list[1].asker.exec_id.as_deref()), (QuestionStatus::Open, Some("r1"), Some("n#1")));
        // a run without a project keeps its questions in the run; numbering continues
        assert_eq!(again.list("run:r2").len(), 1);
        let (next, _) = again.ask(Some("demo".into()), None, Asker::prime(), &nq(&[], false, true, false)).unwrap();
        assert_eq!(next.id, "Q3");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn with_details(choices: &[&str], text: Option<&str>, details: Option<&str>) -> Reply {
        Reply::Answer(Answer { choices: choices.iter().map(|c| c.to_string()).collect(), text: text.map(String::from), images: vec![], files: vec![], details: details.map(String::from) })
    }

    #[test]
    fn details_go_with_the_choices_and_are_labelled_in_every_delivery() {
        let (s, _p, dir) = store();
        // single select: `choice:` and `details:` lines for the asker; nothing changes without details
        let (q, _) = s.ask(Some("demo".into()), None, Asker::prime(), &nq(&["a", "b"], false, true, false)).unwrap();
        let done = s.resolve("demo", &q.id, with_details(&["a"], None, Some("  because of X  ")), "ann").unwrap();
        assert_eq!(done.answer.as_ref().unwrap().details.as_deref(), Some("because of X"), "trimmed and stored");
        assert_eq!(done.message(), "[human answer to Q1] choice: a\ndetails: because of X");
        assert_eq!(tool_result(&done).unwrap(), "The user answered Q1: choice: a\ndetails: because of X");
        let plain = s.ask(Some("demo".into()), None, Asker::prime(), &nq(&["a", "b"], false, true, false)).unwrap().0;
        let plain = s.resolve("demo", &plain.id, with_details(&["b"], None, Some("   ")), "ann").unwrap();
        assert_eq!(plain.message(), "[human answer to Q2] b", "blank details are no details");
        // the stored line survives a restart
        let reopened = QuestionStore::new(s.projects.clone(), &dir);
        assert_eq!(reopened.get("demo", "Q1").unwrap().answer.unwrap().details.as_deref(), Some("because of X"));

        // multi select, together with Other text
        let (m, _) = s.ask(Some("demo".into()), None, Asker::prime(), &nq(&["a", "b", "c"], true, true, false)).unwrap();
        let done = s.resolve("demo", &m.id, with_details(&["a", "c"], Some("d"), Some("both matter")), "ann").unwrap();
        assert_eq!(done.answer.unwrap().display(), "choice: a; c; other: d\ndetails: both matter");

        // Other text alone still works as before
        let (o, _) = s.ask(Some("demo".into()), None, Asker::prime(), &nq(&["a", "b"], false, true, false)).unwrap();
        let done = s.resolve("demo", &o.id, with_details(&[], Some("something else"), None), "ann").unwrap();
        assert_eq!(done.message(), format!("[human answer to {}] something else", o.id));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn details_are_refused_where_they_make_no_sense() {
        let (s, _p, dir) = store();
        // opt-out
        let off = NewQuestion { allow_details: false, ..nq(&["a", "b"], false, true, false) };
        let (q, _) = s.ask(Some("demo".into()), None, Asker::prime(), &off).unwrap();
        assert!(!q.allow_details);
        assert!(matches!(s.resolve("demo", &q.id, with_details(&["a"], None, Some("x")), "ann"), Err(QuestionError::Invalid(_))));
        assert!(s.resolve("demo", &q.id, with_details(&["a"], None, None), "ann").is_ok(), "the plain answer still works");
        // no options: free text is the answer, there is nothing to add details to
        let (free, _) = s.ask(Some("demo".into()), None, Asker::prime(), &nq(&[], false, true, false)).unwrap();
        assert!(matches!(s.resolve("demo", &free.id, with_details(&[], Some("t"), Some("x")), "ann"), Err(QuestionError::Invalid(_))));
        // details alone (no choice) answer nothing
        let (q2, _) = s.ask(Some("demo".into()), None, Asker::prime(), &nq(&["a", "b"], false, true, false)).unwrap();
        assert!(matches!(s.resolve("demo", &q2.id, with_details(&[], None, Some("x")), "ann"), Err(QuestionError::Invalid(_))));
        // free text off: details still work, up to a limit
        let (q3, _) = s.ask(Some("demo".into()), None, Asker::prime(), &nq(&["a", "b"], false, false, false)).unwrap();
        let too_long = "x".repeat(MAX_QUESTION_CHARS + 1);
        assert!(matches!(s.resolve("demo", &q3.id, with_details(&["a"], None, Some(&too_long)), "ann"), Err(QuestionError::Invalid(_))));
        assert!(s.resolve("demo", &q3.id, with_details(&["a"], None, Some("ok")), "ann").is_ok());
        // an older stored question has no `allow_details`: it allows them
        let old: Question = serde_json::from_str(r#"{"id":"Q9","asker":{"kind":"prime"},"question":"?","options":["a"],"allow_free_text":true,"wait":false,"status":"open","created_at":"2026-01-01T00:00:00Z"}"#).unwrap();
        assert!(old.allow_details);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn answer_markers_of_attachments_may_sit_in_the_details() {
        let a = Answer { choices: vec!["a".into()], text: None, images: vec![ChatImage { label: "image-1".into(), file: "x.png".into(), media_type: "image/png".into() }, ChatImage { label: "image-2".into(), file: "y.png".into(), media_type: "image/png".into() }], files: vec![], details: Some("see [image-1]".into()) };
        assert_eq!(a.display(), "choice: a\ndetails: see [image-1] [image-2]");
    }
}

//! [`BacklogManager`]: owns one driver task per live backlog and the commands that reach it.

use super::driver::Driver;
use super::model::*;
use super::store::BacklogStore;
use super::BacklogError;
use crate::engine::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

/// One item to append, in the flat shape the tools use: a pipeline (`pipeline` + `arguments`)
/// or a worker turn (`worker` + `prompt` + `outputs`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemInput {
    pub id: Option<String>,
    pub title: String,
    pub pipeline: Option<String>,
    pub arguments: Map<String, Value>,
    /// See `Work::Pipeline::context_input`.
    pub context_input: Option<String>,
    /// The role of an item that gives a prompt to a role (a type name or a role of the project); `worker` is accepted too.
    #[serde(alias = "worker")]
    pub role: Option<String>,
    pub prompt: Option<String>,
    pub outputs: Vec<forge_pipeline::OutputSpec>,
    pub place: Place,
    pub deps: Vec<Dep>,
    pub lane: Option<String>,
    pub priority: i32,
    pub on_failure: Option<FailurePolicy>,
    pub merge: Option<MergePolicy>,
    pub success_when: Option<String>,
    pub max_attempts: Option<u32>,
}

/// Changes to the dependencies of an item: `set` replaces them, then `add` and `remove` apply.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DepsPatch {
    pub set: Option<Vec<Dep>>,
    pub add: Vec<Dep>,
    pub remove: Vec<String>,
}

/// Fields of an item to change; absent fields stay. An empty `lane` or `success_when` clears it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemPatch {
    pub title: Option<String>,
    pub priority: Option<i32>,
    pub position: Option<u32>,
    pub lane: Option<String>,
    pub on_failure: Option<FailurePolicy>,
    pub merge: Option<MergePolicy>,
    pub success_when: Option<String>,
    pub max_attempts: Option<u32>,
    /// Not while the item runs.
    pub work: Option<Work>,
    pub place: Option<Place>,
    pub deps: Option<DepsPatch>,
}

/// Changes to the backlog itself. `settings` is a partial object merged over the current ones.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BacklogPatch {
    pub title: Option<String>,
    pub brief: Option<String>,
    pub settings: Option<Value>,
}

/// A mutation of a backlog (docs/design/backlog.md, 5.2).
#[derive(Debug, Clone)]
pub enum Op {
    Add(Vec<ItemInput>),
    /// Append items at a place in the start order (among items of the same priority).
    AddAt(Vec<ItemInput>, AddAt),
    Edit { item: String, patch: ItemPatch },
    /// The queued items in their new order.
    Reorder(Vec<String>),
    Cancel(String),
    Retry(String),
    Skip(String),
    /// Merge the worktree of an item that waits for the merge decision (or whose merge conflicted).
    Merge(String),
    /// Accept such an item without merging; the worktree stays.
    Keep(String),
    Remove { item: String, force: bool },
    Pause,
    Resume,
    Stop,
    Update(BacklogPatch),
    /// Only a stopped or finished backlog with nothing running.
    Delete,
    /// A note a worker leaves for later items (`backlog_note`): a ledger entry.
    Note { item: String, text: String },
}

/// The result of a mutation: the new revision and the items it touched.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Outcome {
    pub rev: u64,
    pub items: Vec<String>,
}

/// A change notification: the new revision and the items that changed.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BacklogEvent {
    pub project: String,
    pub backlog: String,
    pub rev: u64,
    pub items: Vec<String>,
    /// The backlog as it is after the change.
    pub state: Box<Backlog>,
}

/// One row of the list of a project's backlogs.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BacklogSummary {
    pub id: String,
    pub title: String,
    pub state: DerivedState,
    pub counts: BTreeMap<String, usize>,
    pub cost_usd: f64,
    pub rev: u64,
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// The last change: the snapshot's `updated_at` or the newest ledger entry, whichever is later.
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

pub(super) struct Mutation {
    pub op: Op,
    pub expected_rev: Option<u64>,
    pub actor: String,
    pub reply: oneshot::Sender<Result<Outcome, BacklogError>>,
}

pub(super) enum Command {
    Mutate(Mutation),
    /// A backlog question was answered, dismissed or cancelled.
    Question(crate::questions::Question),
}

pub(super) struct DriverHandle {
    pub tx: mpsc::UnboundedSender<Command>,
    pub view: Arc<RwLock<Backlog>>,
    pub events: broadcast::Sender<BacklogEvent>,
    pub cancel: CancellationToken,
}

/// Checkouts occupied by running and merging items: `(project, backlog)` -> checkout -> label.
pub(super) type Occupancy = HashMap<(String, String), BTreeMap<String, String>>;

pub(super) struct Shared {
    pub engine: Engine,
    pub store: BacklogStore,
    pub drivers: Mutex<HashMap<(String, String), DriverHandle>>,
    /// Held while a driver plans and applies, so two backlogs of a project can't both start an
    /// item in the same checkout. The map is what each driver sees of the others.
    pub occupancy: Mutex<Occupancy>,
    pub notices: Notices,
}

#[derive(Clone)]
pub struct BacklogManager {
    pub(super) shared: Arc<Shared>,
}

impl BacklogManager {
    pub fn new(engine: Engine) -> BacklogManager {
        let store = BacklogStore::new(&engine.config().data_dir);
        let shared = Arc::new(Shared { engine, store, drivers: Mutex::new(HashMap::new()), occupancy: Mutex::new(HashMap::new()), notices: Default::default() });
        // A closed backlog question goes to the driver of its item (weakly held: the engine outlives us).
        let weak = Arc::downgrade(&shared);
        shared.engine.questions().add_observer(Arc::new(move |q| {
            if q.asker.kind != crate::questions::AskerKind::Backlog || q.status == crate::questions::QuestionStatus::Open {
                return;
            }
            let (Some(shared), Some(project), Some(label)) = (weak.upgrade(), q.project.as_ref(), q.asker.backlog.as_ref()) else { return };
            let Some((backlog, _)) = label.split_once('/') else { return };
            let tx = shared.drivers.lock().unwrap().get(&(project.clone(), backlog.to_string())).map(|h| h.tx.clone());
            if let Some(tx) = tx {
                let _ = tx.send(Command::Question(q.clone()));
            }
        }));
        // Review steps of backlog runs read and waive the backlog's policy through these hooks.
        shared.engine.set_review_policy_hooks(Arc::new(ReviewHooks(Arc::downgrade(&shared))));
        BacklogManager { shared }
    }

    /// Start the drivers of the stored backlogs. Call after the engine loaded its runs (so an
    /// interrupted inner run is already `failed`) and inside a Tokio runtime.
    pub fn load(&self) {
        for b in self.shared.store.load_all() {
            if b.state != BacklogState::Stopped {
                self.spawn(b);
            }
        }
    }

    fn spawn(&self, b: Backlog) {
        self.spawn_driver(Driver::new(self.shared.clone(), b));
    }

    fn spawn_driver(&self, driver: Driver) {
        let key = (driver.b.project.clone(), driver.b.id.clone());
        let (tx, rx) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let handle = DriverHandle { tx, view: driver.view(), events: driver.events(), cancel: cancel.clone() };
        self.shared.drivers.lock().unwrap().insert(key, handle);
        tokio::spawn(driver.run(rx, cancel));
    }

    /// Stop every driver (the stored state stays as it is).
    pub fn shutdown(&self) {
        for h in self.shared.drivers.lock().unwrap().values() {
            h.cancel.cancel();
        }
    }

    /// Create a backlog. `id` defaults to `main`.
    pub fn create(&self, project: &str, id: Option<&str>, title: &str, settings: Option<BacklogSettings>, brief: Option<String>, actor: &str) -> Result<Backlog, BacklogError> {
        let p = self.shared.engine.projects().get(project).ok_or_else(|| BacklogError::NotFound(format!("project `{project}` not found")))?;
        if p.archived_at.is_some() {
            return Err(BacklogError::Conflict(format!("project `{project}` is archived")));
        }
        let id = id.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("main");
        if !crate::projects::valid_name(id) {
            return Err(BacklogError::Invalid(format!("invalid backlog id `{id}` (lowercase letters, digits, - and _)")));
        }
        if title.trim().is_empty() {
            return Err(BacklogError::Invalid("the title is empty".into()));
        }
        let brief = brief.unwrap_or_default();
        if let Some(kind) = crate::knowledge::guard::find_secret(&brief) {
            return Err(BacklogError::Invalid(format!("the brief looks like it contains a secret ({kind}); backlogs are readable by every viewer of the project")));
        }
        if brief.len() > MAX_BRIEF_BYTES {
            return Err(BacklogError::Invalid(format!("the brief is longer than {MAX_BRIEF_BYTES} bytes")));
        }
        let mut b = Backlog::new(project, id, title.trim(), actor);
        b.brief = brief;
        if let Some(s) = settings {
            b.settings = s;
        }
        {
            let drivers = self.shared.drivers.lock().unwrap();
            let existing = self.shared.store.ids(project);
            if existing.iter().any(|e| e == id) || drivers.contains_key(&(project.to_string(), id.to_string())) {
                return Err(BacklogError::Conflict(format!("backlog `{id}` already exists in project `{project}`")));
            }
            if existing.len() >= MAX_BACKLOGS_PER_PROJECT {
                return Err(BacklogError::Conflict(format!("a project has at most {MAX_BACKLOGS_PER_PROJECT} backlogs")));
            }
        }
        self.shared.store.save(&b).map_err(BacklogError::Internal)?;
        let _ = self.shared.store.append_log(project, id, &[LogLine { rev: 0, ts: b.created_at, actor: actor.into(), op: "create".into(), item: None, detail: b.title.clone() }]);
        self.spawn(b.clone());
        Ok(b)
    }

    /// Apply a mutation. `expected_rev` makes it fail with a conflict when the backlog changed.
    pub async fn mutate(&self, project: &str, backlog: &str, op: Op, expected_rev: Option<u64>, actor: &str) -> Result<Outcome, BacklogError> {
        let tx = self.shared.drivers.lock().unwrap().get(&(project.to_string(), backlog.to_string())).map(|h| h.tx.clone());
        let Some(tx) = tx else {
            // No driver: unknown, or stopped. Resuming a stopped backlog starts its driver again.
            let stored = self.shared.store.load(project, backlog).map_err(|_| BacklogError::NotFound(format!("backlog `{backlog}` not found in project `{project}`")))?;
            return match op {
                Op::Resume if stored.state == BacklogState::Stopped => self.resume_stopped(stored, expected_rev, actor),
                Op::Delete if stored.state == BacklogState::Stopped => {
                    self.shared.store.delete(project, backlog);
                    Ok(Outcome { rev: stored.rev, items: vec![] })
                }
                _ => Err(BacklogError::Conflict("the backlog is stopped; resume it first".into())),
            };
        };
        let (reply, rx) = oneshot::channel();
        tx.send(Command::Mutate(Mutation { op, expected_rev, actor: actor.into(), reply })).map_err(|_| BacklogError::Conflict("the backlog is stopped".into()))?;
        rx.await.map_err(|_| BacklogError::Conflict("the backlog is stopped".into()))?
    }

    fn resume_stopped(&self, stored: Backlog, expected_rev: Option<u64>, actor: &str) -> Result<Outcome, BacklogError> {
        if expected_rev.is_some_and(|r| r != stored.rev) {
            return Err(BacklogError::Conflict(format!("the backlog changed (rev {}, expected {})", stored.rev, expected_rev.unwrap_or(0))));
        }
        let mut d = Driver::new(self.shared.clone(), stored);
        d.resume_stopped(actor);
        d.settle();
        let out = Outcome { rev: d.b.rev, items: vec![] };
        self.spawn_driver(d);
        Ok(out)
    }

    /// Append items; they are picked up by the driver right away.
    pub async fn add_items(&self, project: &str, backlog: &str, items: Vec<ItemInput>, expected_rev: Option<u64>, actor: &str) -> Result<Outcome, BacklogError> {
        self.mutate(project, backlog, Op::Add(items), expected_rev, actor).await
    }

    fn handle<T>(&self, project: &str, backlog: &str, f: impl FnOnce(&DriverHandle) -> T) -> Result<T, BacklogError> {
        let drivers = self.shared.drivers.lock().unwrap();
        drivers.get(&(project.to_string(), backlog.to_string())).map(f).ok_or_else(|| BacklogError::NotFound(format!("backlog `{backlog}` not found in project `{project}`")))
    }

    /// The current state of a backlog (a stopped one is read from disk).
    pub fn get(&self, project: &str, backlog: &str) -> Option<Backlog> {
        self.handle(project, backlog, |h| h.view.read().unwrap().clone()).ok().or_else(|| self.shared.store.load(project, backlog).ok())
    }

    pub fn list(&self, project: &str) -> Vec<BacklogSummary> {
        self.shared
            .store
            .ids(project)
            .iter()
            .filter_map(|id| self.get(project, id))
            .map(|b| {
                let mut counts: BTreeMap<String, usize> = BTreeMap::new();
                for i in b.items.values() {
                    let key = serde_json::to_value(i.status).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
                    *counts.entry(key).or_default() += 1;
                }
                let updated_at = b.ledger.iter().map(|e| e.at).fold(b.updated_at, |a, t| a.max(t));
                BacklogSummary { id: b.id.clone(), title: b.title.clone(), state: b.derived_state(), counts, cost_usd: b.spent(), rev: b.rev, created_at: b.created_at, updated_at }
            })
            .collect()
    }

    /// Change notifications of a backlog.
    pub fn subscribe(&self, project: &str, backlog: &str) -> Option<broadcast::Receiver<BacklogEvent>> {
        self.handle(project, backlog, |h| h.events.subscribe()).ok()
    }

    /// Where notices for Prime go: called with the project and the text of one coalesced message.
    pub fn set_notifier(&self, hook: Arc<dyn Fn(&str, String) + Send + Sync>) {
        *self.shared.notices.hook.write().unwrap() = Some(hook);
    }

    /// The window that coalesces notices of one backlog (default 30 s).
    pub fn set_notify_window(&self, window: std::time::Duration) {
        *self.shared.notices.window.lock().unwrap() = window;
    }

    /// One line per backlog of the project for Prime's prompt: `- backlog \`main\`: active, 2
    /// running, 5 queued, 1 waiting for you, $4.20 of $20` (at most 200 characters).
    pub fn prime_lines(&self, project: &str) -> Vec<String> {
        self.shared
            .store
            .ids(project)
            .iter()
            .filter_map(|id| self.get(project, id))
            .filter(|b| b.derived_state() != DerivedState::Done)
            .map(|b| {
                let n = |f: &dyn Fn(ItemStatus) -> bool| b.items.values().filter(|i| f(i.status)).count();
                let state = serde_json::to_value(b.derived_state()).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
                let mut line = format!("- backlog `{}`: {state}", b.id);
                for (count, what) in [(n(&|s| s.occupies_checkout()), "running"), (n(&|s| matches!(s, ItemStatus::Queued | ItemStatus::Blocked)), "queued"), (n(&|s| matches!(s, ItemStatus::WaitingForHuman | ItemStatus::MergeConflict)), "waiting for you")] {
                    if count > 0 {
                        line.push_str(&format!(", {count} {what}"));
                    }
                }
                line.push_str(&format!(", ${:.2}", b.spent()));
                if let Some(limit) = b.settings.budget_usd {
                    line.push_str(&format!(" of ${limit:.0}"));
                }
                clip(&line, 200)
            })
            .collect()
    }

    /// The newest `limit` lines of the audit log.
    pub fn log(&self, project: &str, backlog: &str, limit: usize) -> Vec<LogLine> {
        self.shared.store.read_log(project, backlog, limit)
    }
}

/// The backlog side of human review policies (docs/design/human-review.md section 7).
struct ReviewHooks(std::sync::Weak<Shared>);

impl ReviewHooks {
    fn view(&self, project: &str, backlog: &str) -> Option<Backlog> {
        let shared = self.0.upgrade()?;
        let h = shared.drivers.lock().unwrap().get(&(project.to_string(), backlog.to_string())).map(|h| h.view.clone());
        h.map(|v| v.read().unwrap().clone()).or_else(|| shared.store.load(project, backlog).ok())
    }
}

impl crate::engine::ReviewPolicyHooks for ReviewHooks {
    fn backlog_policy(&self, project: &str, backlog: &str) -> Option<crate::types::review::ReviewPolicy> {
        self.view(project, backlog)?.settings.human_review
    }

    fn waive_backlog(&self, project: &str, backlog: &str, actor: &str) -> Result<(), String> {
        let shared = self.0.upgrade().ok_or("the backlogs are shut down")?;
        let settings = Some(serde_json::json!({"human_review": "never"}));
        let tx = shared.drivers.lock().unwrap().get(&(project.to_string(), backlog.to_string())).map(|h| h.tx.clone());
        match tx {
            // The driver applies it like any settings change (event, `rev`); not waited for, as
            // this runs inside a decision that may be on the runtime's thread.
            Some(tx) => {
                let (reply, _rx) = oneshot::channel();
                let op = Op::Update(BacklogPatch { settings, ..Default::default() });
                tx.send(Command::Mutate(Mutation { op, expected_rev: None, actor: actor.into(), reply })).map_err(|_| "the backlog is stopped".to_string())
            }
            None => {
                let mut b = shared.store.load(project, backlog).map_err(|_| format!("backlog `{backlog}` not found"))?;
                b.settings.human_review = Some(crate::types::review::ReviewPolicy::Never);
                b.rev += 1;
                shared.store.save(&b).map_err(|e| format!("{e:#}"))
            }
        }
    }

    fn merges(&self, project: &str, backlog_item: &str) -> bool {
        let Some((backlog, item)) = backlog_item.split_once('/') else { return false };
        let Some(b) = self.view(project, backlog) else { return false };
        let policy = b.items.get(item).and_then(|i| i.merge).unwrap_or(b.settings.merge);
        matches!(policy, super::model::MergePolicy::Ask | super::model::MergePolicy::OnSuccess)
    }
}

impl ItemInput {
    /// The work this input describes: a pipeline (`pipeline` + `arguments`) or a worker turn
    /// (`role` + `prompt` + `outputs`). `id` names the item in error messages.
    pub fn work(&self, id: &str) -> Result<Work, BacklogError> {
        use BacklogError::Invalid;
        let pipeline = self.pipeline.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let role = self.role.as_deref().map(str::trim).filter(|s| !s.is_empty());
        match (pipeline, role) {
            (Some(_), Some(_)) => Err(Invalid(format!("item `{id}`: give either `pipeline` or `role`, not both"))),
            (None, None) => Err(Invalid(format!("item `{id}`: give `pipeline` (with `arguments`) or `role` (with `prompt`)"))),
            (Some(name), None) => Ok(Work::Pipeline { name: name.into(), arguments: self.arguments.clone(), context_input: self.context_input.clone() }),
            (None, Some(role)) => {
                if !crate::projects::valid_name(role) {
                    return Err(Invalid(format!("item `{id}`: invalid role name `{role}`")));
                }
                let Some(prompt) = self.prompt.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                    return Err(Invalid(format!("item `{id}`: an item for a role needs a `prompt`")));
                };
                if let Some(kind) = crate::knowledge::guard::find_secret(prompt) {
                    return Err(Invalid(format!("the prompt looks like it contains a secret ({kind}); backlogs are readable by every viewer of the project")));
                }
                Ok(Work::Worker { worker: role.into(), prompt: prompt.into(), outputs: self.outputs.clone() })
            }
        }
    }
}

/// Where `Op::AddAt` puts new items in the start order.
#[derive(Debug, Clone, PartialEq)]
pub enum AddAt {
    End,
    Top,
    /// Right behind this item.
    After(String),
}

impl AddAt {
    /// `end`, `top` or `after:<item>`.
    pub fn parse(s: &str) -> Result<AddAt, BacklogError> {
        match s.trim() {
            "" | "end" => Ok(AddAt::End),
            "top" => Ok(AddAt::Top),
            other => match other.strip_prefix("after:") {
                Some(item) if !item.trim().is_empty() => Ok(AddAt::After(item.trim().to_string())),
                _ => Err(BacklogError::Invalid(format!("unknown position `{other}` (end, top or after:<item>)"))),
            },
        }
    }
}

/// How a notice weighs for `settings.notify`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Weight {
    /// Failures, items waiting for the user and pauses: sent at `failures` and `all`.
    Important,
    /// Progress: sent at `all` only.
    Progress,
    /// Idle and done: sent unless notifications are off.
    State,
}

type Hook = Arc<dyn Fn(&str, String) + Send + Sync>;

/// Notices for Prime, coalesced: one message per backlog per window (30 s by default).
pub(super) struct Notices {
    hook: RwLock<Option<Hook>>,
    window: Mutex<std::time::Duration>,
    pending: Mutex<HashMap<(String, String), Vec<String>>>,
}

impl Default for Notices {
    fn default() -> Notices {
        Notices { hook: RwLock::new(None), window: Mutex::new(std::time::Duration::from_secs(30)), pending: Mutex::new(HashMap::new()) }
    }
}

impl Shared {
    /// Queue a line for Prime; the first line of a window starts the timer that sends them all.
    pub(super) fn notify(self: &Arc<Shared>, project: &str, backlog: &str, line: String) {
        if self.notices.hook.read().unwrap().is_none() {
            return;
        }
        let key = (project.to_string(), backlog.to_string());
        let first = {
            let mut pending = self.notices.pending.lock().unwrap();
            let lines = pending.entry(key.clone()).or_default();
            lines.push(line);
            lines.len() == 1
        };
        if first {
            let (shared, window) = (self.clone(), *self.notices.window.lock().unwrap());
            tokio::spawn(async move {
                tokio::time::sleep(window).await;
                shared.flush_notices(&key);
            });
        }
    }

    fn flush_notices(&self, key: &(String, String)) {
        let Some(lines) = self.notices.pending.lock().unwrap().remove(key) else { return };
        let hook = self.notices.hook.read().unwrap().clone();
        let Some(hook) = hook else { return };
        let b = self.drivers.lock().unwrap().get(key).map(|h| h.view.read().unwrap().clone()).or_else(|| self.store.load(&key.0, &key.1).ok());
        let tail = b.map(|b| {
            let n = |f: &dyn Fn(ItemStatus) -> bool| b.items.values().filter(|i| f(i.status)).count();
            let mut parts = Vec::new();
            for (count, what) in [(n(&|s| s.occupies_checkout()), "running"), (n(&|s| matches!(s, ItemStatus::Queued | ItemStatus::Blocked)), "queued"), (n(&|s| matches!(s, ItemStatus::WaitingForHuman | ItemStatus::MergeConflict)), "waiting for you")] {
                if count > 0 {
                    parts.push(format!("{count} {what}"));
                }
            }
            parts.push(format!("${:.2} spent", b.spent()));
            format!(" — {}.", parts.join(", "))
        });
        hook(&key.0, format!("backlog {}: {}{}", key.1, lines.join("; "), tail.unwrap_or_default()));
    }
}

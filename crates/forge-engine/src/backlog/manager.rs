//! [`BacklogManager`]: owns one driver task per backlog and the commands that reach it.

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
    pub worker: Option<String>,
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

/// The result of a mutation: the new revision and the items it touched.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AddOutcome {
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
}

pub(super) enum Command {
    Add { items: Vec<ItemInput>, expected_rev: Option<u64>, actor: String, reply: oneshot::Sender<Result<AddOutcome, BacklogError>> },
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
}

#[derive(Clone)]
pub struct BacklogManager {
    pub(super) shared: Arc<Shared>,
}

impl BacklogManager {
    pub fn new(engine: Engine) -> BacklogManager {
        let store = BacklogStore::new(&engine.config().data_dir);
        BacklogManager { shared: Arc::new(Shared { engine, store, drivers: Mutex::new(HashMap::new()), occupancy: Mutex::new(HashMap::new()) }) }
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
        let key = (b.project.clone(), b.id.clone());
        let (tx, rx) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        // The driver subscribes to run events inside `new`, before it starts anything.
        let driver = Driver::new(self.shared.clone(), b);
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

    /// Append items; they are picked up by the driver right away.
    pub async fn add_items(&self, project: &str, backlog: &str, items: Vec<ItemInput>, expected_rev: Option<u64>, actor: &str) -> Result<AddOutcome, BacklogError> {
        let tx = self.handle(project, backlog, |h| h.tx.clone())?;
        let (reply, rx) = oneshot::channel();
        tx.send(Command::Add { items, expected_rev, actor: actor.into(), reply }).map_err(|_| BacklogError::Conflict("the backlog is stopped".into()))?;
        rx.await.map_err(|_| BacklogError::Conflict("the backlog is stopped".into()))?
    }

    fn handle<T>(&self, project: &str, backlog: &str, f: impl FnOnce(&DriverHandle) -> T) -> Result<T, BacklogError> {
        let drivers = self.shared.drivers.lock().unwrap();
        drivers.get(&(project.to_string(), backlog.to_string())).map(f).ok_or_else(|| BacklogError::NotFound(format!("backlog `{backlog}` not found in project `{project}`")))
    }

    /// The current state of a backlog.
    pub fn get(&self, project: &str, backlog: &str) -> Option<Backlog> {
        self.handle(project, backlog, |h| h.view.read().unwrap().clone()).ok()
    }

    pub fn list(&self, project: &str) -> Vec<BacklogSummary> {
        let drivers = self.shared.drivers.lock().unwrap();
        let mut out: Vec<BacklogSummary> = drivers
            .iter()
            .filter(|((p, _), _)| p == project)
            .map(|(_, h)| {
                let b = h.view.read().unwrap();
                let mut counts: BTreeMap<String, usize> = BTreeMap::new();
                for i in b.items.values() {
                    let key = serde_json::to_value(i.status).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
                    *counts.entry(key).or_default() += 1;
                }
                BacklogSummary { id: b.id.clone(), title: b.title.clone(), state: b.derived_state(), counts, cost_usd: b.spent(), rev: b.rev }
            })
            .collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    /// Change notifications of a backlog.
    pub fn subscribe(&self, project: &str, backlog: &str) -> Option<broadcast::Receiver<BacklogEvent>> {
        self.handle(project, backlog, |h| h.events.subscribe()).ok()
    }

    /// The newest `limit` lines of the audit log.
    pub fn log(&self, project: &str, backlog: &str, limit: usize) -> Vec<LogLine> {
        self.shared.store.read_log(project, backlog, limit)
    }
}

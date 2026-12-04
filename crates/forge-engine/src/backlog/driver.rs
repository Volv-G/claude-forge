//! The driver of one backlog: the only writer of its state (docs/design/backlog.md, 5.1).
//!
//! A single task selects over commands, run events and a reconciliation timer. After each
//! message it plans against its state, applies the effects and plans again until nothing
//! changes, then persists. The methods are synchronous, so tests drive them step by step.

use super::manager::{AddOutcome, BacklogEvent, Command, ItemInput, Shared};
use super::model::*;
use super::sched::{self, Effect, Env};
use crate::engine::Engine;
use crate::model::{Run, RunOrigin, RunStatus};
use crate::worker_runs::{start_worker_run_with_outputs, WorkerRunSpec};
use crate::GlobalEvent;
use chrono::Utc;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

/// How often running items are checked against the run registry, in case an event was lost.
const RECONCILE_EVERY: Duration = Duration::from_secs(60);
/// A bound on plan/apply rounds per message (a planner bug must not spin forever).
const MAX_ROUNDS: usize = 1000;

/// How an attempt ended.
pub(super) struct Ended {
    status: AttemptStatus,
    error: Option<String>,
    cost_usd: f64,
    outputs: Value,
}

pub(super) struct Driver {
    shared: Arc<Shared>,
    pub(super) b: Backlog,
    global: broadcast::Receiver<GlobalEvent>,
    view: Arc<RwLock<Backlog>>,
    events: broadcast::Sender<BacklogEvent>,
    log: Vec<LogLine>,
    changed: BTreeSet<String>,
    dirty: bool,
    /// `done` was logged for the current drained state.
    done_logged: bool,
}

impl Driver {
    /// Subscribes to run events first, before anything can be started.
    pub(super) fn new(shared: Arc<Shared>, b: Backlog) -> Driver {
        let global = shared.engine.subscribe_global();
        let (events, _) = broadcast::channel(256);
        Driver { shared, view: Arc::new(RwLock::new(b.clone())), b, global, events, log: Vec::new(), changed: BTreeSet::new(), dirty: false, done_logged: false }
    }

    pub(super) fn view(&self) -> Arc<RwLock<Backlog>> {
        self.view.clone()
    }

    pub(super) fn events(&self) -> broadcast::Sender<BacklogEvent> {
        self.events.clone()
    }

    fn engine(&self) -> &Engine {
        &self.shared.engine
    }

    pub(super) async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Command>, cancel: CancellationToken) {
        self.reconcile();
        self.settle();
        let mut tick = tokio::time::interval(RECONCILE_EVERY);
        tick.tick().await;
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                cmd = commands.recv() => match cmd {
                    Some(Command::Add { items, expected_rev, actor, reply }) => {
                        let r = self.add_items(items, expected_rev, &actor);
                        self.settle();
                        let _ = reply.send(r.map(|items| AddOutcome { rev: self.b.rev, items }));
                    }
                    None => break,
                },
                ev = self.global.recv() => match ev {
                    Ok(GlobalEvent::Run(s)) if s.status.is_terminal() => {
                        self.on_run(&s.id);
                        self.settle();
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!("backlog {}/{}: lagged {n} run events; reconciling", self.b.project, self.b.id);
                        self.reconcile();
                        self.settle();
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                _ = tick.tick() => {
                    self.reconcile();
                    self.settle();
                }
            }
        }
        self.shared.occupancy.lock().unwrap().remove(&(self.b.project.clone(), self.b.id.clone()));
    }

    // -- planning and applying ------------------------------------------------------------

    /// Plan, apply and plan again until nothing changes; then persist if anything did.
    pub(super) fn settle(&mut self) {
        let key = (self.b.project.clone(), self.b.id.clone());
        {
            let shared = self.shared.clone();
            let mut occupancy = shared.occupancy.lock().unwrap();
            for _ in 0..MAX_ROUNDS {
                let busy_checkouts = occupancy.iter().filter(|((p, b), _)| *p == key.0 && *b != key.1).flat_map(|(_, m)| m.clone()).collect();
                let env = Env { free_agent_slots: usize::MAX, busy_checkouts, worktrees_open: 0, spent: self.b.spent() };
                let effects = sched::plan(&self.b, &env);
                let mut any = false;
                for e in effects {
                    any |= self.apply(e);
                }
                if !any {
                    break;
                }
                occupancy.insert(key.clone(), self.own_checkouts());
            }
            occupancy.insert(key, self.own_checkouts());
            if !self.b.is_drained() {
                self.done_logged = false;
            }
        }
        self.persist();
    }

    fn own_checkouts(&self) -> BTreeMap<String, String> {
        self.b.items.values().filter(|i| i.status.occupies_checkout()).map(|i| (sched::checkout_of(&self.b, i), format!("#{} in backlog {}", i.id, self.b.id))).collect()
    }

    /// Apply one effect; true when the state changed.
    fn apply(&mut self, e: Effect) -> bool {
        match e {
            Effect::Start { item, .. } => self.start_item(&item),
            Effect::Block { item, waiting_on } => {
                let Some(i) = self.b.items.get_mut(&item) else { return false };
                if i.status == ItemStatus::Blocked && i.blocked_by.as_deref() == Some(waiting_on.as_str()) {
                    return false;
                }
                (i.status, i.blocked_by) = (ItemStatus::Blocked, Some(waiting_on));
                self.touch(&item);
                true
            }
            Effect::Unblock { item } => {
                let Some(i) = self.b.items.get_mut(&item).filter(|i| i.status == ItemStatus::Blocked) else { return false };
                (i.status, i.blocked_by) = (ItemStatus::Queued, None);
                self.touch(&item);
                true
            }
            Effect::Skip { item, reason } => {
                let Some(i) = self.b.items.get_mut(&item).filter(|i| matches!(i.status, ItemStatus::Queued | ItemStatus::Blocked)) else { return false };
                (i.status, i.blocked_by) = (ItemStatus::Skipped, None);
                let title = i.title.clone();
                self.b.push_ledger(LedgerEntry { item: item.clone(), title, status: Some(ItemStatus::Skipped), summary: reason.clone(), at: Utc::now(), note: false });
                self.record("system", "item.skipped", Some(&item), &reason);
                self.touch(&item);
                true
            }
            Effect::PauseBacklog { reason } => {
                if self.b.state != BacklogState::Active {
                    return false;
                }
                self.b.state = BacklogState::Paused;
                self.record("system", "paused", None, &reason);
                self.dirty = true;
                true
            }
            // Asking the user and merging belong to later steps; the planner doesn't emit them yet.
            Effect::Ask { .. } | Effect::Merge { .. } => false,
            Effect::Finish => {
                if !self.done_logged {
                    self.done_logged = true;
                    self.record("system", "done", None, "");
                }
                false
            }
        }
    }

    fn touch(&mut self, item: &str) {
        self.changed.insert(item.to_string());
        self.dirty = true;
    }

    fn record(&mut self, actor: &str, op: &str, item: Option<&str>, detail: &str) {
        self.log.push(LogLine { rev: 0, ts: Utc::now(), actor: actor.into(), op: op.into(), item: item.map(String::from), detail: detail.into() });
        self.dirty = true;
    }

    /// Bump the revision, write the snapshot and the audit lines, publish.
    fn persist(&mut self) {
        if !self.dirty {
            return;
        }
        self.b.rev += 1;
        self.b.updated_at = Utc::now();
        for l in &mut self.log {
            l.rev = self.b.rev;
        }
        let (project, id) = (self.b.project.clone(), self.b.id.clone());
        if let Err(e) = self.shared.store.save(&self.b) {
            tracing::error!("saving backlog {project}/{id}: {e:#}");
        }
        if let Err(e) = self.shared.store.append_log(&project, &id, &self.log) {
            tracing::warn!("writing the log of backlog {project}/{id}: {e:#}");
        }
        self.log.clear();
        *self.view.write().unwrap() = self.b.clone();
        let items = std::mem::take(&mut self.changed).into_iter().collect();
        let _ = self.events.send(BacklogEvent { project, backlog: id, rev: self.b.rev, items });
        self.dirty = false;
    }

    // -- starting ---------------------------------------------------------------------------

    fn start_item(&mut self, id: &str) -> bool {
        let Some(item) = self.b.items.get(id).filter(|i| matches!(i.status, ItemStatus::Queued | ItemStatus::Blocked)).cloned() else { return false };
        let launched = self.launch(&item);
        let now = Utc::now();
        let n = item.attempts.len() as u32 + 1;
        let Some(i) = self.b.items.get_mut(id) else { return false };
        i.blocked_by = None;
        let run_id = launched.as_ref().ok().map(|r| r.id.clone());
        i.attempts.push(Attempt { n, run_id: run_id.clone(), started_at: now, ended_at: None, status: AttemptStatus::Running, error: None, cost_usd: 0.0 });
        i.status = ItemStatus::Running;
        if let Place::Worktree { id } = &i.place {
            i.worktree = Some(id.clone());
        }
        self.touch(id);
        match launched {
            Ok(run) => {
                self.record("system", "item.started", Some(id), &format!("attempt {n}, run {}", run.id));
                // The run record is registered before this returns, so even a run that is
                // already over is found right away instead of waiting for an event.
                if run.status.is_terminal() {
                    self.on_run(&run.id);
                }
            }
            // A planning failure (unknown pipeline, bad arguments, missing worktree) is a failed attempt.
            Err(e) => self.end_attempt(id, Ended { status: AttemptStatus::Failed, error: Some(e), cost_usd: 0.0, outputs: Value::Null }),
        }
        true
    }

    fn launch(&self, item: &Item) -> Result<Run, String> {
        let worktree = match &item.place {
            Place::Main => None,
            Place::Worktree { id } => Some(id.clone()),
            Place::NewWorktree { .. } => return Err("places of kind `new_worktree` are not supported yet".into()),
        };
        let label = format!("{}/{}", self.b.id, item.id);
        let created_by = format!("backlog:{} ({})", self.b.id, item.created_by);
        match &item.work {
            Work::Pipeline { name, arguments } => self
                .engine()
                .start_run(crate::StartRunRequest {
                    pipeline: Some(name.clone()),
                    arguments: arguments.clone(),
                    label: Some(label),
                    project: Some(self.b.project.clone()),
                    worktree,
                    created_by: Some(created_by),
                    origin: Some(RunOrigin::Backlog),
                    ..Default::default()
                })
                .map_err(|e| e.to_string()),
            Work::Worker { worker, prompt, outputs } => {
                let outputs = if outputs.is_empty() {
                    vec![forge_pipeline::OutputSpec { name: "summary".into(), ty: forge_pipeline::ValueType::String, description: None, optional: false }]
                } else {
                    outputs.clone()
                };
                start_worker_run_with_outputs(
                    self.engine(),
                    WorkerRunSpec {
                        project: &self.b.project,
                        worker,
                        worktree: worktree.as_deref(),
                        prompt: prompt.clone(),
                        label: Some(label),
                        cause: None,
                        created_by: Some(created_by),
                        outputs,
                        origin: Some(RunOrigin::Backlog),
                        create_from_type: true,
                    },
                    &|_, _| {},
                )
                .map_err(|e| format!("{e:#}"))
            }
        }
    }

    // -- run ends ---------------------------------------------------------------------------

    /// The item whose current attempt runs `run_id`.
    fn item_of_run(&self, run_id: &str) -> Option<String> {
        self.b
            .items
            .values()
            .find(|i| i.status == ItemStatus::Running && i.last_attempt().is_some_and(|a| a.status == AttemptStatus::Running && a.run_id.as_deref() == Some(run_id)))
            .map(|i| i.id.clone())
    }

    /// A run ended (an event, or a look at the registry). Idempotent: an attempt that already
    /// ended is not touched again, so a late or duplicate event changes nothing.
    pub(super) fn on_run(&mut self, run_id: &str) {
        let Some(id) = self.item_of_run(run_id) else { return };
        match self.engine().get_run(run_id) {
            Ok(run) if run.status.is_terminal() => {
                let ended = self.ended_from_run(&id, &run);
                self.end_attempt(&id, ended);
            }
            Ok(_) => {}
            Err(e) => self.end_attempt(&id, Ended { status: AttemptStatus::Failed, error: Some(format!("run {run_id}: {e}")), cost_usd: 0.0, outputs: Value::Null }),
        }
    }

    /// Look at the run of every running item and apply the ends that were missed.
    pub(super) fn reconcile(&mut self) {
        let runs: Vec<String> = self.b.items.values().filter(|i| i.status == ItemStatus::Running).filter_map(|i| i.last_attempt().and_then(|a| a.run_id.clone())).collect();
        for r in runs {
            self.on_run(&r);
        }
        // An item left running without a live attempt (a crash between the two writes) would block forever.
        let stuck: Vec<String> = self.b.items.values().filter(|i| i.status == ItemStatus::Running && i.last_attempt().is_none_or(|a| a.status != AttemptStatus::Running)).map(|i| i.id.clone()).collect();
        for id in stuck {
            if let Some(i) = self.b.items.get_mut(&id) {
                i.status = ItemStatus::Queued;
            }
            self.touch(&id);
        }
    }

    fn ended_from_run(&self, id: &str, run: &Run) -> Ended {
        let cost_usd = run.executions.values().filter_map(|e| e.agent.as_ref()).map(|a| a.cost_usd).sum();
        let item = &self.b.items[id];
        let (status, error) = match run.status {
            RunStatus::Succeeded => match &item.success_when {
                None => (AttemptStatus::Succeeded, None),
                Some(expr) => match forge_pipeline::expr::Expr::parse(expr) {
                    Ok(e) if forge_pipeline::expr::truthy(&e.eval(&json!({ "outputs": run.outputs }))) => (AttemptStatus::Succeeded, None),
                    Ok(_) => (AttemptStatus::Failed, Some(format!("the run succeeded but `success_when: {expr}` is not true"))),
                    Err(e) => (AttemptStatus::Failed, Some(format!("invalid success_when `{expr}`: {e}"))),
                },
            },
            RunStatus::Cancelled => (AttemptStatus::Cancelled, run.error.clone()),
            // `load_existing_runs` marks runs cut short by a restart this way.
            RunStatus::Failed if run.error.as_deref().is_some_and(|e| e.starts_with("interrupted")) => (AttemptStatus::Interrupted, run.error.clone()),
            RunStatus::Failed | RunStatus::Running => (AttemptStatus::Failed, Some(run.error.clone().unwrap_or_else(|| "the run failed".into()))),
        };
        Ended { status, error, cost_usd, outputs: run.outputs.clone() }
    }

    /// Record how the current attempt ended and move the item on: success, cancel, retry or failure.
    fn end_attempt(&mut self, id: &str, ended: Ended) {
        let Some(i) = self.b.items.get_mut(id) else { return };
        let was_interrupted = i.attempts.len() >= 2 && i.attempts[i.attempts.len() - 2].status == AttemptStatus::Interrupted;
        // A second interruption in a row counts as a failure.
        let ended = Ended { status: if ended.status == AttemptStatus::Interrupted && was_interrupted { AttemptStatus::Failed } else { ended.status }, ..ended };
        if let Some(a) = i.attempts.last_mut() {
            (a.status, a.ended_at, a.error, a.cost_usd) = (ended.status, Some(Utc::now()), ended.error.clone(), ended.cost_usd);
        }
        let error = ended.error.clone().unwrap_or_default();
        let (title, n) = (i.title.clone(), i.attempts.len());
        let outcome = match ended.status {
            AttemptStatus::Succeeded => {
                i.outputs = ended.outputs;
                i.summary = Some(summarize(&i.outputs));
                i.status = ItemStatus::Succeeded;
                ("item.succeeded", Some(ItemStatus::Succeeded))
            }
            AttemptStatus::Cancelled => {
                i.status = ItemStatus::Cancelled;
                ("item.cancelled", Some(ItemStatus::Cancelled))
            }
            // Cut short by a restart: once more, without counting. A second cut counts as a failure.
            AttemptStatus::Interrupted if !was_interrupted => {
                i.status = ItemStatus::Queued;
                ("item.requeued", None)
            }
            _ if i.counted_attempts() < i.max_attempts => {
                i.status = ItemStatus::Queued;
                ("item.retrying", None)
            }
            _ => {
                i.status = ItemStatus::Failed;
                i.summary = Some(clip(&error, MAX_SUMMARY_BYTES));
                ("item.failed", Some(ItemStatus::Failed))
            }
        };
        if let Some(status) = outcome.1 {
            let summary = if status == ItemStatus::Succeeded { i.summary.clone().unwrap_or_default() } else { error.clone() };
            self.b.push_ledger(LedgerEntry { item: id.into(), title, status: Some(status), summary, at: Utc::now(), note: false });
        }
        self.record("system", outcome.0, Some(id), &format!("attempt {n}: {error}"));
        self.touch(id);
    }

    // -- commands ---------------------------------------------------------------------------

    /// Validate and append a batch of items (all or none). Returns the new item ids.
    pub(super) fn add_items(&mut self, inputs: Vec<ItemInput>, expected_rev: Option<u64>, actor: &str) -> Result<Vec<String>, super::BacklogError> {
        use super::BacklogError::{Conflict, Invalid};
        if expected_rev.is_some_and(|r| r != self.b.rev) {
            return Err(Conflict(format!("the backlog changed (rev {}, expected {})", self.b.rev, expected_rev.unwrap_or(0))));
        }
        if self.b.state == BacklogState::Stopped {
            return Err(Conflict("the backlog is stopped".into()));
        }
        if inputs.is_empty() {
            return Err(Invalid("no items".into()));
        }
        if self.b.items.len() + inputs.len() > MAX_ITEMS {
            return Err(Conflict(format!("a backlog has at most {MAX_ITEMS} items")));
        }
        let mut taken: BTreeSet<String> = self.b.items.keys().cloned().collect();
        let mut next_pos = self.b.items.values().map(|i| i.position + 1).max().unwrap_or(0);
        let now = Utc::now();
        let mut items = Vec::new();
        for input in inputs {
            let id = match input.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(id) if !crate::projects::valid_name(id) => return Err(Invalid(format!("invalid item id `{id}` (lowercase letters, digits, - and _)"))),
                Some(id) if taken.contains(id) => return Err(Invalid(format!("item `{id}` already exists"))),
                Some(id) => id.to_string(),
                None => unique_id(&input.title, &taken),
            };
            if input.title.trim().is_empty() {
                return Err(Invalid(format!("item `{id}` has no title")));
            }
            let work = self.work_of(&id, &input)?;
            if let Some(expr) = &input.success_when {
                forge_pipeline::expr::Expr::parse(expr).map_err(|e| Invalid(format!("item `{id}`: invalid success_when: {e}")))?;
            }
            let success_when = input.success_when.clone().or_else(|| self.default_success_when(&work));
            taken.insert(id.clone());
            items.push(Item {
                id: id.clone(),
                title: input.title.trim().to_string(),
                work,
                place: input.place,
                deps: input.deps,
                lane: input.lane.filter(|l| !l.trim().is_empty()),
                priority: input.priority,
                position: next_pos,
                on_failure: input.on_failure,
                merge: input.merge,
                success_when,
                max_attempts: input.max_attempts.unwrap_or(1).max(1),
                status: ItemStatus::Queued,
                blocked_by: None,
                attempts: Vec::new(),
                outputs: Value::Null,
                summary: None,
                worktree: None,
                question: None,
                created_by: actor.into(),
                created_at: now,
            });
            next_pos += 1;
        }
        // Unknown dependencies and cycles, over the existing items plus the new ones.
        let mut all = self.b.clone();
        for i in &items {
            all.items.insert(i.id.clone(), i.clone());
        }
        sched::check_backlog_deps(&all).map_err(Invalid)?;
        let ids: Vec<String> = items.iter().map(|i| i.id.clone()).collect();
        for i in items {
            self.b.items.insert(i.id.clone(), i);
        }
        for id in &ids {
            self.touch(id);
        }
        self.record(actor, "add", None, &ids.join(", "));
        Ok(ids)
    }

    fn work_of(&self, id: &str, input: &ItemInput) -> Result<Work, super::BacklogError> {
        use super::BacklogError::Invalid;
        match (input.pipeline.as_deref().map(str::trim).filter(|s| !s.is_empty()), input.worker.as_deref().map(str::trim).filter(|s| !s.is_empty())) {
            (Some(_), Some(_)) => Err(Invalid(format!("item `{id}`: give either `pipeline` or `worker`, not both"))),
            (None, None) => Err(Invalid(format!("item `{id}`: give `pipeline` (with `arguments`) or `worker` (with `prompt`)"))),
            (Some(name), None) => Ok(Work::Pipeline { name: name.into(), arguments: input.arguments.clone() }),
            (None, Some(worker)) => {
                if !crate::projects::valid_name(worker) {
                    return Err(Invalid(format!("item `{id}`: invalid worker name `{worker}`")));
                }
                match input.prompt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(prompt) => Ok(Work::Worker { worker: worker.into(), prompt: prompt.into(), outputs: input.outputs.clone() }),
                    None => Err(Invalid(format!("item `{id}`: a worker item needs a `prompt`"))),
                }
            }
        }
    }

    /// `outputs.done` when the item's pipeline declares a boolean output `done` (the dev-loop does):
    /// without it an exhausted loop (`done == false`) would count as success.
    fn default_success_when(&self, work: &Work) -> Option<String> {
        let Work::Pipeline { name, .. } = work else { return None };
        let spec = self.engine().project_library(&self.b.project).pipeline(name)?.spec?;
        let declared = spec.body.outputs.iter().any(|o| o.name == "done" && o.ty == forge_pipeline::ValueType::Boolean);
        (declared || spec.body.output_values.contains_key("done")).then(|| "outputs.done".to_string())
    }
}

/// The text a finished item leaves in the ledger: the output `summary`, else `review`, else the
/// clipped JSON of the outputs.
fn summarize(outputs: &Value) -> String {
    for key in ["summary", "review"] {
        if let Some(s) = outputs.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            return clip(s.trim(), MAX_SUMMARY_BYTES);
        }
    }
    match outputs {
        Value::Null => String::new(),
        Value::Object(m) if m.is_empty() => String::new(),
        v => clip(&v.to_string(), MAX_SUMMARY_BYTES),
    }
}

fn unique_id(title: &str, taken: &BTreeSet<String>) -> String {
    let base = crate::util::ids::slugify(title, 48, "item");
    let mut id = base.clone();
    let mut n = 2;
    while taken.contains(&id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

#[cfg(test)]
pub(super) fn test_ended(status: AttemptStatus, error: &str) -> Ended {
    Ended { status, error: Some(error.into()), cost_usd: 0.0, outputs: Value::Null }
}

#[cfg(test)]
impl Driver {
    pub(super) fn end_attempt_for_test(&mut self, id: &str, ended: Ended) {
        self.end_attempt(id, ended);
        self.persist();
    }
}

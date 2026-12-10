//! The driver of one backlog: the only writer of its state (docs/design/backlog.md, 5.1).
//!
//! A single task selects over commands, run events and a reconciliation timer. After each
//! message it plans against its state, applies the effects and plans again until nothing
//! changes, then persists. The methods are synchronous, so tests drive them step by step.

use super::manager::{AddAt, BacklogEvent, BacklogPatch, Command, ItemInput, ItemPatch, Op, Outcome, Shared, Weight};
use super::model::*;
use super::context::{referenced_items, Rendered};
use super::sched::{self, Effect, Env};
use crate::engine::Engine;
use crate::events::{Actor, ActorKind, EventSource, EventSourceKind, ForgeEvent};
use crate::questions::{Asker, NewQuestion, Question, QuestionStatus};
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
/// Worktrees created by a backlog carry the label `backlog/<id>` on the worker instance.
const BACKLOG_LABEL: &str = "backlog/";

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
    /// Cost reported so far by the agent executions of the running attempts (run -> execution -> USD),
    /// so the budget sees money as it is spent, not when an attempt ends.
    live_cost: std::collections::HashMap<String, std::collections::HashMap<String, f64>>,
    /// What was last published about each item and the backlog (the bus events follow the changes).
    published: BTreeMap<String, ItemStatus>,
    published_state: (BacklogState, DerivedState),
    /// Items that started since the last persist.
    started: Vec<String>,
    /// Why and by whom the state last changed (for `backlog.paused` / `.resumed`).
    state_note: (String, String),
}

impl Driver {
    /// Subscribes to run events first, before anything can be started.
    pub(super) fn new(shared: Arc<Shared>, b: Backlog) -> Driver {
        let global = shared.engine.subscribe_global();
        let (events, _) = broadcast::channel(256);
        let published = b.items.values().map(|i| (i.id.clone(), i.status)).collect();
        let published_state = (b.state, b.derived_state());
        Driver { shared, view: Arc::new(RwLock::new(b.clone())), b, global, events, log: Vec::new(), changed: BTreeSet::new(), dirty: false, done_logged: false, live_cost: Default::default(), published, published_state, started: Vec::new(), state_note: Default::default() }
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
        // The usage hold: settle when it starts or ends blocking, and at its `until` (a lapsed
        // hold lets the next item start, whose agent node then probes).
        let mut hold_rx = self.engine().usage_hold().subscribe();
        let mut hold_open = true;
        let mut held = hold_rx.borrow_and_update().blocks_new_work(chrono::Utc::now());
        loop {
            // A hold that lapsed (or began) since `held` was read, e.g. between the settle above and the view below on a
            // loaded machine, would schedule no sleep and wake nobody until the reconcile tick: settle now.
            let blocked = self.engine().usage_hold().blocks_new_work();
            if blocked != held {
                held = blocked;
                self.settle();
            }
            let lapse = {
                let v = self.engine().usage_hold().view();
                v.hold.filter(|h| !v.probing && h.until > chrono::Utc::now()).map(|h| h.until)
            };
            let hold_sleep = async {
                match lapse {
                    Some(t) => tokio::time::sleep((t - chrono::Utc::now()).to_std().unwrap_or_default()).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                r = hold_rx.changed(), if hold_open => {
                    if r.is_err() {
                        hold_open = false;
                    } else {
                        let now = hold_rx.borrow_and_update().blocks_new_work(chrono::Utc::now());
                        if now != held {
                            held = now;
                            self.settle();
                        }
                    }
                }
                _ = hold_sleep => {
                    held = self.engine().usage_hold().blocks_new_work();
                    self.settle();
                }
                _ = cancel.cancelled() => break,
                cmd = commands.recv() => match cmd {
                    Some(Command::Question(q)) => {
                        self.on_question(&q);
                        self.settle();
                    }
                    Some(Command::Mutate(m)) => {
                        let r = self.mutate(m.op, m.expected_rev, &m.actor);
                        let exit = matches!(&r, Ok(a) if a.exit);
                        if matches!(&r, Ok(a) if a.deleted) {
                            self.shared.store.delete(&self.b.project, &self.b.id);
                        } else {
                            self.settle();
                        }
                        if exit {
                            // Gone from the manager before the caller hears back, so a resume
                            // sent right after finds no driver and starts a new one.
                            self.shared.drivers.lock().unwrap().remove(&(self.b.project.clone(), self.b.id.clone()));
                        }
                        let _ = m.reply.send(r.map(|a| Outcome { rev: self.b.rev, items: a.items }));
                        if exit {
                            break;
                        }
                    }
                    None => break,
                },
                ev = self.global.recv() => match ev {
                    Ok(GlobalEvent::Run(s)) if s.status.is_terminal() => {
                        self.on_run(&s.id);
                        self.settle();
                    }
                    // A run of an item parked on (or left) a human review.
                    Ok(GlobalEvent::Run(s)) => {
                        if let Some(id) = self.item_of_run(&s.id) {
                            if self.sync_review(&id, &s.id, s.parked) {
                                self.settle();
                            }
                        }
                    }
                    Ok(GlobalEvent::Execution { run_id, execution, .. }) => {
                        if let Some(cost) = execution.agent.as_ref().map(|a| a.cost_usd).filter(|c| *c > 0.0) {
                            if self.note_exec_cost(&run_id, &execution.id, cost) {
                                self.settle();
                            }
                        }
                    }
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
            // Items started in earlier rounds of this pass don't show in the engine's free slots yet.
            let mut started = 0usize;
            for _ in 0..MAX_ROUNDS {
                let busy_checkouts = occupancy.iter().filter(|((p, b), _)| *p == key.0 && *b != key.1).flat_map(|(_, m)| m.clone()).collect();
                let (worktrees_open, worktrees_existing) = self.worktree_facts();
                let env = Env { free_agent_slots: self.engine().free_agent_slots().saturating_sub(started), busy_checkouts, worktrees_open, worktrees_existing, spent: self.b.spent() + self.live_spent(), usage_held: self.engine().usage_hold().blocks_new_work() };
                let effects = sched::plan(&self.b, &env);
                let mut any = false;
                for e in effects {
                    let start = if let sched::Effect::Start { item, .. } = &e { Some(item.clone()) } else { None };
                    any |= self.apply(e);
                    // A start that failed while planning (no such pipeline, ...) took no slot.
                    if start.is_some_and(|id| self.b.items.get(&id).is_some_and(|i| i.status.occupies_checkout())) {
                        started += 1;
                    }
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

    /// `(unmerged backlog-created worktrees, ids of all worktrees)` of the project; only looked up
    /// while an item that needs a new worktree is waiting.
    fn worktree_facts(&self) -> (usize, BTreeSet<String>) {
        let waiting = self.b.items.values().any(|i| matches!(i.status, ItemStatus::Queued | ItemStatus::Blocked) && matches!(i.place, Place::NewWorktree { .. }));
        if !waiting {
            return (0, BTreeSet::new());
        }
        let infos = self.engine().worktree_infos(&self.b.project, None).unwrap_or_default();
        let open = infos.iter().filter(|w| w.labels.iter().any(|l| l.starts_with(BACKLOG_LABEL))).count();
        (open, infos.into_iter().map(|w| w.id).collect())
    }

    /// What the running attempts' executions have cost so far.
    pub(super) fn live_spent(&self) -> f64 {
        self.live_cost.values().flat_map(|m| m.values()).sum::<f64>() + 0.0
    }

    /// An execution of one of our running runs reports its cost. True when it matters (a budget is set), so
    /// the caller plans again: crossing the budget pauses the backlog while the items keep running.
    pub(super) fn note_exec_cost(&mut self, run_id: &str, exec: &str, cost: f64) -> bool {
        if self.item_of_run(run_id).is_none() && self.item_of_resolution(run_id).is_none() {
            return false;
        }
        self.live_cost.entry(run_id.to_string()).or_default().insert(exec.to_string(), cost);
        self.b.settings.budget_usd.is_some()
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
        if op == "paused" || op == "resumed" {
            self.state_note = (detail.to_string(), actor.to_string());
        }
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
        let changed: Vec<String> = std::mem::take(&mut self.changed).into_iter().collect();
        self.publish(&changed);
        let _ = self.events.send(BacklogEvent { project, backlog: id, rev: self.b.rev, items: changed, state: Box::new(self.b.clone()) });
        self.dirty = false;
    }

    // -- the event bus ----------------------------------------------------------------------

    /// Tell the event bus what changed (docs/events.md: `backlog.*`): items that reached a state
    /// worth reporting, and the backlog going idle, done, paused or resumed. Only changes since
    /// the last publish count, so nothing is reported twice.
    fn publish(&mut self, changed: &[String]) {
        for id in std::mem::take(&mut self.started) {
            self.emit_item("backlog.item.started", &id, json!({}));
        }
        for id in changed {
            let Some(item) = self.b.items.get(id) else {
                self.published.remove(id);
                continue;
            };
            let status = item.status;
            if self.published.insert(id.clone(), status) == Some(status) {
                continue;
            }
            match status {
                ItemStatus::Succeeded => self.emit_item("backlog.item.succeeded", id, json!({})),
                ItemStatus::Failed => self.emit_item("backlog.item.failed", id, json!({})),
                ItemStatus::Cancelled => self.emit_item("backlog.item.cancelled", id, json!({})),
                ItemStatus::Skipped => self.emit_item("backlog.item.skipped", id, json!({})),
                ItemStatus::WaitingForHuman | ItemStatus::MergeConflict => {
                    let reason = if status == ItemStatus::MergeConflict || item.last_attempt().is_some_and(|a| a.status == AttemptStatus::Succeeded) { "merge" } else { "failure" };
                    let data = json!({"question_id": item.question, "reason": reason});
                    self.emit_item("backlog.item.waiting", id, data);
                }
                _ => {}
            }
        }
        let now = (self.b.state, self.b.derived_state());
        let before = std::mem::replace(&mut self.published_state, now);
        let (reason, by) = std::mem::take(&mut self.state_note);
        let by = if by.is_empty() { "system".to_string() } else { by };
        let ty = match (before, now) {
            ((s0, _), (BacklogState::Paused, _)) if s0 != BacklogState::Paused => Some("backlog.paused"),
            ((BacklogState::Paused, _), (BacklogState::Active, _)) => Some("backlog.resumed"),
            ((_, d0), (BacklogState::Active, d)) if d != d0 && d == DerivedState::Idle => Some("backlog.idle"),
            ((_, d0), (BacklogState::Active, d)) if d != d0 && d == DerivedState::Done => Some("backlog.done"),
            _ => None,
        };
        if let Some(ty) = ty {
            let mut counts: BTreeMap<String, usize> = BTreeMap::new();
            for i in self.b.items.values() {
                *counts.entry(serde_json::to_value(i.status).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default()).or_default() += 1;
            }
            let actor = if by == "system" { Actor::system() } else { Actor::new(ActorKind::User, by) };
            self.notify_backlog(ty, &reason);
            self.emit(ty, actor, json!({"backlog": self.b.id, "reason": reason, "counts": counts, "cost_usd": self.b.spent()}));
        }
    }

    fn emit_item(&self, ty: &str, id: &str, extra: Value) {
        let Some(i) = self.b.items.get(id) else { return };
        let a = i.last_attempt();
        let mut data = json!({
            "backlog": self.b.id, "item": i.id, "title": i.title, "attempt": i.attempts.len(),
            "run_id": a.and_then(|a| a.run_id.clone()), "worktree": i.worktree,
            "summary": i.summary.as_deref().map(|s| clip(s, MAX_SUMMARY_BYTES)),
            "error": a.and_then(|a| a.error.as_deref()).map(|e| clip(e, MAX_SUMMARY_BYTES)),
            "cost_usd": i.cost_usd(),
        });
        if let (Some(d), Some(x)) = (data.as_object_mut(), extra.as_object()) {
            d.extend(x.clone());
        }
        self.notify_item(ty, id, &extra);
        self.emit(ty, Actor::system(), data);
    }

    fn emit(&self, ty: &str, actor: Actor, data: Value) {
        let source = EventSource::new(EventSourceKind::Backlog, Some(self.b.id.clone()));
        self.engine().events().emit(ForgeEvent::new(&self.b.project, source, ty, data).with_actor(actor));
    }

    // -- notices for Prime ------------------------------------------------------------------

    /// Queue a line for Prime (coalesced by the manager), subject to `settings.notify`.
    fn notify(&self, weight: Weight, line: String) {
        let send = match self.b.settings.notify {
            NotifyLevel::All => true,
            NotifyLevel::Failures => weight != Weight::Progress,
            NotifyLevel::None => false,
        };
        if send {
            Shared::notify(&self.shared, &self.b.project, &self.b.id, line);
        }
    }

    fn notify_item(&self, ty: &str, id: &str, extra: &Value) {
        let Some(i) = self.b.items.get(id) else { return };
        let a = i.last_attempt();
        let (weight, text) = match ty {
            "backlog.item.succeeded" => (Weight::Progress, format!("#{id} succeeded{}", i.summary.as_deref().filter(|s| !s.is_empty()).map(|s| format!(" (summary: {})", clip(s, 160))).unwrap_or_default())),
            "backlog.item.failed" => (Weight::Important, format!("#{id} failed: {} (attempt {}/{})", clip(a.and_then(|a| a.error.as_deref()).unwrap_or("no reason recorded"), 160), i.attempts.len(), i.max_attempts)),
            "backlog.item.waiting" => (Weight::Important, format!("#{id} waiting for you ({})", extra["reason"].as_str().unwrap_or("decision"))),
            "backlog.item.cancelled" => (Weight::Progress, format!("#{id} cancelled")),
            "backlog.item.skipped" => (Weight::Progress, format!("#{id} skipped")),
            _ => return,
        };
        self.notify(weight, text);
    }

    fn notify_backlog(&self, ty: &str, reason: &str) {
        let with = |what: &str| if reason.is_empty() { what.to_string() } else { format!("{what} ({reason})") };
        match ty {
            "backlog.paused" => self.notify(Weight::Important, with("paused")),
            "backlog.resumed" => self.notify(Weight::Progress, with("resumed")),
            "backlog.idle" => self.notify(Weight::State, "idle: nothing left to do".into()),
            "backlog.done" => self.notify(Weight::State, "done".into()),
            _ => {}
        }
    }

    // -- starting ---------------------------------------------------------------------------

    fn start_item(&mut self, id: &str) -> bool {
        let Some(item) = self.b.items.get(id).filter(|i| matches!(i.status, ItemStatus::Queued | ItemStatus::Blocked)).cloned() else { return false };
        let (worktree, launched) = self.launch(&item);
        let now = Utc::now();
        let n = item.attempts.len() as u32 + 1;
        let Some(i) = self.b.items.get_mut(id) else { return false };
        i.blocked_by = None;
        let run_id = launched.as_ref().ok().map(|r| r.id.clone());
        i.attempts.push(Attempt { n, run_id: run_id.clone(), started_at: now, ended_at: None, status: AttemptStatus::Running, error: None, cost_usd: 0.0 });
        i.status = ItemStatus::Running;
        // Kept even when the run didn't start: the worktree exists and belongs to the item.
        if worktree.is_some() {
            i.worktree = worktree;
        }
        self.touch(id);
        match launched {
            Ok(run) => {
                self.record("system", "item.started", Some(id), &format!("attempt {n}, run {}", run.id));
                self.started.push(id.to_string());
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

    /// The worktree an item works in (created or adopted for `new_worktree`).
    fn prepare_place(&self, item: &Item) -> Result<Option<String>, String> {
        match &item.place {
            Place::Main => Ok(None),
            Place::Worktree { id } => Ok(Some(id.clone())),
            Place::NewWorktree { worker, name } => {
                let name = name.clone().unwrap_or_else(|| sched::default_worktree_name(&self.b.id, &item.id));
                let id = format!("{worker}/{name}");
                let label = format!("{BACKLOG_LABEL}{}", self.b.id);
                let existing = self.engine().worktree_infos(&self.b.project, Some(worker)).map_err(|e| e.to_string())?.into_iter().find(|w| w.id == id);
                match existing {
                    // A retry or a restart: the worktree is kept across attempts.
                    Some(w) if w.labels.contains(&label) => Ok(Some(id)),
                    Some(_) => Err(format!("worktree `{id}` exists and isn't this backlog's; give the item another name or use `place: {{worktree: {id}}}`")),
                    None => self.engine().create_worktree_labeled(&self.b.project, worker, &name, self.b.settings.base.as_deref(), &[label]).map(|w| Some(w.id)).map_err(|e| e.to_string()),
                }
            }
        }
    }

    /// Start the item's run. Returns the worktree it works in (even when the run didn't start)
    /// and the run.
    fn launch(&self, item: &Item) -> (Option<String>, Result<Run, String>) {
        let worktree = match self.prepare_place(item) {
            Ok(w) => w,
            Err(e) => return (None, Err(e)),
        };
        (worktree.clone(), self.start_work(item, worktree))
    }

    fn start_work(&self, item: &Item, worktree: Option<String>) -> Result<Run, String> {
        let label = format!("{}/{}", self.b.id, item.id);
        let created_by = format!("backlog:{} ({})", self.b.id, item.created_by);
        // Templates are rendered over the backlog scope; the context block goes in front of the
        // prompt (worker items) or of one input (pipeline items).
        let rendered = super::context::render_work(&self.b, item)?;
        let context = super::context::context_block(&self.b, item);
        match (&item.work, rendered) {
            (Work::Pipeline { name, context_input, .. }, Rendered::Pipeline(mut arguments)) => {
                if let Some(block) = context {
                    if let Some(input) = self.context_input_of(name, context_input.as_deref()) {
                        if let Some(Value::String(v)) = arguments.get(&input) {
                            let joined = format!("{block}\n---\n\n{v}");
                            arguments.insert(input, Value::String(joined));
                        }
                    }
                }
                // The item title is the natural commit subject: pass it where the pipeline asks.
                let declared = self.declared_inputs(name);
                for (input, value) in [("commit_message", item.title.clone()), ("commit_ref", format!("backlog item {}/{}", self.b.id, item.id))] {
                    let unset = arguments.get(input).is_none_or(|v| v.as_str().is_some_and(|s| s.trim().is_empty()));
                    if declared.iter().any(|d| d == input) && unset {
                        arguments.insert(input.into(), Value::String(value));
                    }
                }
                self.engine()
                    .start_run(crate::StartRunRequest {
                        pipeline: Some(name.clone()),
                        arguments,
                        label: Some(label),
                        project: Some(self.b.project.clone()),
                        worktree,
                        created_by: Some(created_by),
                        origin: Some(RunOrigin::Backlog),
                        backlog_item: Some(format!("{}/{}", self.b.id, item.id)),
                        ..Default::default()
                    })
                    .map_err(|e| e.to_string())
            }
            (Work::Worker { worker, outputs, .. }, Rendered::Worker(prompt)) => {
                let outputs = if outputs.is_empty() {
                    vec![forge_pipeline::OutputSpec { name: "summary".into(), ty: forge_pipeline::ValueType::String, description: None, optional: false }]
                } else {
                    outputs.clone()
                };
                let prompt = match context {
                    Some(block) => format!("{block}\n---\n\n{prompt}"),
                    None => prompt,
                };
                start_worker_run_with_outputs(
                    self.engine(),
                    WorkerRunSpec {
                        project: &self.b.project,
                        worker,
                        worktree: worktree.as_deref(),
                        prompt,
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
            _ => Err("internal error: the rendered work doesn't match the item".into()),
        }
    }

    /// The names of the inputs `pipeline` declares (empty when it can't be found).
    fn declared_inputs(&self, pipeline: &str) -> Vec<String> {
        let Some(spec) = self.engine().project_library(&self.b.project).pipeline(pipeline).and_then(|p| p.spec) else { return Vec::new() };
        spec.body.inputs.iter().map(|i| i.name.clone()).collect()
    }

    /// The input of `pipeline` that gets the context block: the one named, else the first required
    /// string input; none when injection is turned off (`""`) or the pipeline has no such input.
    fn context_input_of(&self, pipeline: &str, configured: Option<&str>) -> Option<String> {
        match configured {
            Some("") => None,
            Some(name) => Some(name.to_string()),
            None => {
                let spec = self.engine().project_library(&self.b.project).pipeline(pipeline)?.spec?;
                spec.body.inputs.iter().find(|i| i.ty == forge_pipeline::ValueType::String && !i.optional && i.default.is_none()).map(|i| i.name.clone())
            }
        }
    }

    // -- run ends ---------------------------------------------------------------------------

    /// The last human review of a change in the run family of `run_id` was approved.
    fn change_review_approved(&self, run_id: &str) -> bool {
        use crate::reviews::ReviewStatus::{Approved, ApprovedForward};
        let reviews = self.engine().reviews().list(&self.b.project);
        reviews.iter().filter(|r| r.root_run == run_id && r.subject.is_change()).max_by_key(|r| r.created_at).is_some_and(|r| matches!(r.status, Approved | ApprovedForward))
    }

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
        let Some(id) = self.item_of_run(run_id) else {
            if let Some(id) = self.item_of_resolution(run_id) {
                self.on_resolution_run(&id, run_id);
            }
            return;
        };
        match self.engine().get_run(run_id) {
            Ok(run) if run.status.is_terminal() => {
                let ended = self.ended_from_run(&id, &run);
                self.end_attempt(&id, ended);
            }
            Ok(_) => {}
            Err(e) => self.end_attempt(&id, Ended { status: AttemptStatus::Failed, error: Some(format!("run {run_id}: {e}")), cost_usd: 0.0, outputs: Value::Null }),
        }
    }

    /// Follow whether an item's run is parked on a human review: `awaiting_review` is the open
    /// review of its run family. Returns whether it changed.
    pub(super) fn sync_review(&mut self, id: &str, run_id: &str, parked: bool) -> bool {
        let review = parked.then(|| {
            self.engine()
                .reviews()
                .list(&self.b.project)
                .into_iter()
                .filter(|r| r.root_run == run_id && r.status == crate::reviews::ReviewStatus::Open)
                .map(|r| r.id)
                .next_back()
                .unwrap_or_else(|| "review".into())
        });
        let Some(i) = self.b.items.get_mut(id) else { return false };
        if i.awaiting_review == review {
            return false;
        }
        i.awaiting_review = review.clone();
        match &review {
            Some(r) => self.record("system", "item.awaiting_review", Some(id), &format!("waiting for review {r}")),
            None => self.record("system", "item.review_done", Some(id), "the human review moved on"),
        }
        self.touch(id);
        true
    }

    /// Look at the run of every running item and apply the ends that were missed.
    pub(super) fn reconcile(&mut self) {
        let runs: Vec<(String, String)> = self
            .b
            .items
            .values()
            .filter(|i| i.status == ItemStatus::Running)
            .filter_map(|i| i.last_attempt().and_then(|a| a.run_id.clone()).map(|r| (i.id.clone(), r)))
            .collect();
        for (id, r) in runs {
            self.on_run(&r);
            if self.b.items.get(&id).is_some_and(|i| i.status == ItemStatus::Running) {
                let parked = self.engine().get_run(&r).is_ok_and(|run| run.parked.is_some());
                self.sync_review(&id, &r, parked);
            }
        }
        self.reconcile_questions();
        // Automatic conflict resolutions whose run ended unseen; the ones still running keep their item.
        let resolving: Vec<String> = self.b.items.values().filter(|i| i.status == ItemStatus::Merging).filter_map(|i| i.running_resolution().and_then(|r| r.run_id.clone())).collect();
        for r in resolving {
            self.on_run(&r);
        }
        let merging: Vec<String> = self.b.items.values().filter(|i| i.status == ItemStatus::Merging && i.running_resolution().is_none()).map(|i| i.id.clone()).collect();
        for id in merging {
            self.resume_merge(&id);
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
        // The cost of its executions is in the attempt now.
        if let Some(run) = self.b.items.get(id).and_then(|i| i.last_attempt()).and_then(|a| a.run_id.clone()) {
            self.live_cost.remove(&run);
        }
        let default_merge = self.b.settings.merge;
        // The person approved this exact tree in a human review: `merge: ask` doesn't ask again.
        let review_approved = self.b.items.get(id).and_then(|i| i.last_attempt()).and_then(|a| a.run_id.clone()).is_some_and(|run| self.change_review_approved(&run));
        let Some(i) = self.b.items.get_mut(id) else { return };
        i.awaiting_review = None;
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
                // With a worktree the merge policy decides; the item counts as done (for its
                // dependents and the ledger) only once its work is merged or kept.
                match (i.worktree.is_some(), i.merge.unwrap_or(default_merge)) {
                    (false, _) | (true, MergePolicy::Never) => {
                        i.status = ItemStatus::Succeeded;
                        ("item.succeeded", Some(ItemStatus::Succeeded))
                    }
                    (true, MergePolicy::OnSuccess) => {
                        i.status = ItemStatus::Merging;
                        ("item.merging", None)
                    }
                    (true, MergePolicy::Ask) if review_approved => {
                        i.status = ItemStatus::Merging;
                        ("item.merging", None)
                    }
                    (true, MergePolicy::Ask) => {
                        i.status = ItemStatus::WaitingForHuman;
                        ("item.waiting", None)
                    }
                }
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
            // A real failure: the failure policy decides what happens to the item (below).
            _ => {
                i.status = ItemStatus::Failed;
                ("item.attempt_failed", None)
            }
        };
        if let Some(status) = outcome.1 {
            let summary = if status == ItemStatus::Succeeded { i.summary.clone().unwrap_or_default() } else { error.clone() };
            self.b.push_ledger(LedgerEntry { item: id.into(), title, status: Some(status), summary, at: Utc::now(), note: false });
        }
        self.record("system", outcome.0, Some(id), &format!("attempt {n}: {error}"));
        self.touch(id);
        let now = self.b.items.get(id).map(|i| i.status);
        if outcome.0 == "item.attempt_failed" {
            self.failure_policy(id, &error);
        } else if now == Some(ItemStatus::Merging) {
            self.do_merge(id);
        } else if now == Some(ItemStatus::WaitingForHuman) {
            self.ask_merge(id);
        }
    }

    // -- failure policies and questions -----------------------------------------------------

    /// What happens to an item whose last attempt failed for good: the item's `on_failure`, else
    /// the backlog's. `Retry` starts another attempt while attempts are left, then hands over.
    fn failure_policy(&mut self, id: &str, error: &str) {
        let Some(item) = self.b.items.get(id) else { return };
        let counted = item.counted_attempts();
        let mut policy = item.on_failure.clone().unwrap_or_else(|| self.b.settings.on_failure.clone());
        loop {
            match policy {
                FailurePolicy::Retry { max, then } => {
                    if counted < max {
                        if let Some(i) = self.b.items.get_mut(id) {
                            i.status = ItemStatus::Queued;
                        }
                        self.record("system", "item.retrying", Some(id), &format!("attempt {} of {max}", counted + 1));
                        self.touch(id);
                        return;
                    }
                    policy = *then;
                }
                FailurePolicy::Skip => return self.fail_item(id, error),
                FailurePolicy::Stop => {
                    self.fail_item(id, error);
                    if self.b.state == BacklogState::Active {
                        self.b.state = BacklogState::Paused;
                        self.record("system", "paused", None, &format!("item {id} failed"));
                    }
                    return;
                }
                FailurePolicy::Ask => return self.ask_failure(id, error),
            }
        }
    }

    /// The item ends `Failed` (its dependents follow their `DepFail`).
    fn fail_item(&mut self, id: &str, error: &str) {
        let Some(i) = self.b.items.get_mut(id) else { return };
        i.status = ItemStatus::Failed;
        i.blocked_by = None;
        i.question = None;
        i.summary = Some(clip(error, MAX_SUMMARY_BYTES));
        let entry = LedgerEntry { item: id.into(), title: i.title.clone(), status: Some(ItemStatus::Failed), summary: clip(error, MAX_SUMMARY_BYTES), at: Utc::now(), note: false };
        self.b.push_ledger(entry);
        self.record("system", "item.failed", Some(id), error);
        self.touch(id);
    }

    fn skip_item(&mut self, id: &str, why: &str) {
        let Some(i) = self.b.items.get_mut(id) else { return };
        (i.status, i.blocked_by, i.question) = (ItemStatus::Skipped, None, None);
        let entry = LedgerEntry { item: id.into(), title: i.title.clone(), status: Some(ItemStatus::Skipped), summary: why.into(), at: Utc::now(), note: false };
        self.b.push_ledger(entry);
        self.touch(id);
    }

    fn requeue(&mut self, id: &str) {
        if let Some(i) = self.b.items.get_mut(id) {
            (i.status, i.blocked_by, i.question) = (ItemStatus::Queued, None, None);
        }
        self.touch(id);
    }

    /// A non-blocking question to the user in the project's question scope, asked as
    /// `backlog:<backlog>/<item>`. Returns its id.
    fn ask(&self, id: &str, question: String, options: &[&str], context: String) -> Result<String, String> {
        let n = NewQuestion { question, options: options.iter().map(|s| s.to_string()).collect(), context: Some(context), wait: false, direct: true, allow_details: false, ..Default::default() };
        self.engine().questions().ask(Some(self.b.project.clone()), None, Asker::backlog(&self.b.id, id), &n).map(|(q, _)| q.id).map_err(|e| format!("{e:?}"))
    }

    fn run_context(&self, id: &str) -> String {
        let run = self.b.items.get(id).and_then(|i| i.last_attempt()).and_then(|a| a.run_id.clone());
        format!("Backlog `{}`, item #{id}.{}", self.b.id, run.map(|r| format!(" Run: {r}.")).unwrap_or_default())
    }

    fn ask_failure(&mut self, id: &str, error: &str) {
        let Some(i) = self.b.items.get(id) else { return };
        let q = format!("Item #{id} ({}) failed on attempt {}: {}\nRetry it, skip it, or stop the backlog?", i.title, i.attempts.len(), clip(error, 600));
        match self.ask(id, q, &["retry", "skip", "stop"], self.run_context(id)) {
            Ok(qid) => self.wait_for_human(id, qid, "failure"),
            Err(e) => {
                // Nobody can be asked: the failure stands.
                self.record("system", "ask_failed", Some(id), &e);
                self.fail_item(id, error);
            }
        }
    }

    /// The merge question of an item with the `Ask` policy.
    fn ask_merge(&mut self, id: &str) {
        let Some(wt) = self.b.items.get(id).and_then(|i| i.worktree.clone()) else { return };
        let info = self.engine().list_worktrees(&self.b.project, None).ok().and_then(|l| l.into_iter().find(|w| w.id == wt));
        let what = match info {
            Some(w) => format!("`{}` ({} commit(s)) into `{}`", w.branch, w.ahead.map(|n| n.to_string()).unwrap_or_else(|| "?".into()), w.base),
            None => format!("worktree `{wt}`"),
        };
        let title = self.b.items[id].title.clone();
        match self.ask(id, format!("Item #{id} ({title}) is done. Merge {what}?\nmerge it, keep the worktree for yourself, or abandon the item (skip it; the worktree stays)."), &["merge", "keep", "abandon"], self.run_context(id)) {
            Ok(qid) => self.wait_for_human(id, qid, "merge"),
            // No question: the item stays `WaitingForHuman` and the merge/keep/skip operations decide.
            Err(e) => self.record("system", "ask_failed", Some(id), &e),
        }
    }

    fn ask_merge_conflict(&mut self, id: &str, error: &str) {
        let q = format!("Merging the worktree of item #{id} failed: {}\nRetry the merge, leave it for you to resolve, or skip the item?", clip(error, 600));
        match self.ask(id, q, &["retry merge", "leave for manual", "skip"], self.run_context(id)) {
            Ok(qid) => self.wait_for_human(id, qid, "merge conflict"),
            Err(e) => self.record("system", "ask_failed", Some(id), &e),
        }
    }

    fn wait_for_human(&mut self, id: &str, question: String, reason: &str) {
        if let Some(i) = self.b.items.get_mut(id) {
            i.question = Some(question.clone());
            if i.status != ItemStatus::MergeConflict {
                i.status = ItemStatus::WaitingForHuman;
            }
        }
        self.record("system", "item.waiting", Some(id), &format!("{reason}: question {question}"));
        self.touch(id);
    }

    /// Withdraw the open question of an item (it was settled another way).
    fn close_question(&mut self, id: &str) {
        let Some(q) = self.b.items.get_mut(id).and_then(|i| i.question.take()) else { return };
        let _ = self.engine().questions().cancel(&self.b.project, &q);
        self.touch(id);
    }

    /// The user (or Prime) answered, dismissed or cancelled the question of an item.
    pub(super) fn on_question(&mut self, q: &Question) {
        if q.status == QuestionStatus::Open {
            return;
        }
        let Some(id) = self.b.items.values().find(|i| i.question.as_deref() == Some(q.id.as_str()) && matches!(i.status, ItemStatus::WaitingForHuman | ItemStatus::MergeConflict)).map(|i| i.id.clone()) else { return };
        let item = &self.b.items[&id];
        // What it was about: a failure, the merge decision or a refused merge.
        let failure = item.status == ItemStatus::WaitingForHuman && item.last_attempt().is_some_and(|a| a.status != AttemptStatus::Succeeded);
        let conflict = item.status == ItemStatus::MergeConflict;
        let error = item.last_attempt().and_then(|a| a.error.clone()).unwrap_or_default();
        if let Some(i) = self.b.items.get_mut(&id) {
            i.question = None;
        }
        self.touch(&id);
        let choice = if q.status == QuestionStatus::Answered { q.answer.as_ref().and_then(|a| a.choices.first()).map(|c| c.to_lowercase()) } else { None };
        self.record("user", "question.closed", Some(&id), choice.as_deref().unwrap_or("no answer"));
        // Without a recognised answer the item keeps waiting; the operations are still there.
        match (failure, conflict, choice.as_deref()) {
            (true, _, Some("retry")) => self.requeue(&id),
            (true, _, Some("skip")) => self.skip_item(&id, "skipped by the user"),
            (true, _, Some("stop")) => {
                self.fail_item(&id, &error);
                if self.b.state == BacklogState::Active {
                    self.b.state = BacklogState::Paused;
                    self.record("user", "paused", None, &format!("stopped after item {id} failed"));
                }
            }
            (false, false, Some("merge")) | (_, true, Some("retry merge")) => self.do_merge(&id),
            (false, false, Some("keep")) => self.finish_success(&id),
            (false, false, Some("abandon")) | (_, true, Some("skip")) => self.skip_item(&id, "skipped by the user"),
            _ => {}
        }
    }

    /// Questions answered while no driver listened (a restart) are applied; vanished ones forgotten.
    fn reconcile_questions(&mut self) {
        let asked: Vec<String> = self.b.items.values().filter_map(|i| i.question.clone()).collect();
        if asked.is_empty() {
            return;
        }
        let list = self.engine().questions().list(&self.b.project);
        for qid in asked {
            match list.iter().find(|q| q.id == qid) {
                Some(q) if q.status != QuestionStatus::Open => self.on_question(&q.clone()),
                Some(_) => {}
                None => {
                    if let Some(i) = self.b.items.values_mut().find(|i| i.question.as_deref() == Some(qid.as_str())) {
                        i.question = None;
                    }
                    self.dirty = true;
                }
            }
        }
    }

    // -- merging ----------------------------------------------------------------------------

    /// Merge the item's worktree into its base (rebase + fast-forward, removing the worktree).
    /// The item ends `Succeeded`, or `MergeConflict` with the reason when the merge is refused.
    fn do_merge(&mut self, id: &str) {
        self.merge_once(id, true);
    }

    /// The merge itself. With `may_resolve`, rebase conflicts start the one automatic resolution
    /// of this merge (when the backlog allows it) instead of asking the user right away.
    fn merge_once(&mut self, id: &str, may_resolve: bool) {
        let Some(wt) = self.b.items.get(id).and_then(|i| i.worktree.clone()) else { return };
        if let Some(i) = self.b.items.get_mut(id) {
            i.status = ItemStatus::Merging;
        }
        // Written before the merge, so a crash in the middle leaves a `Merging` item to re-check.
        self.touch(id);
        self.persist();
        let (engine, project, wt2) = (self.engine().clone(), self.b.project.clone(), wt.clone());
        match blocking(move || engine.merge_worktree(&project, &wt2, false)) {
            Ok(report) => {
                self.record("system", "item.merged", Some(id), &format!("{} commit(s) of {} into {}", report.commits, report.branch, report.base));
                self.finish_success(id);
            }
            Err(e) => {
                let error = e.to_string();
                if may_resolve && self.b.settings.auto_resolve_conflicts && crate::worktrees::is_rebase_conflict(&e) && self.start_resolution(id, &wt, &error) {
                    return;
                }
                self.merge_failed(id, &error)
            }
        }
    }

    /// The role that resolves the conflicts of an item: the role of a worker item, else the one
    /// the worktree was made for.
    fn resolver_role(item: &Item, wt: &str) -> String {
        match (&item.work, &item.place) {
            (Work::Worker { worker, .. }, _) | (_, Place::NewWorktree { worker, .. }) => worker.clone(),
            _ => wt.split('/').next().unwrap_or(wt).to_string(),
        }
    }

    /// Start the automatic resolution of a merge that hit rebase conflicts: a worker run of the
    /// item's role in its worktree. The item stays `Merging` (its checkout stays occupied) until
    /// the run ends ([`Self::on_resolution_run`]). False when it could not start (the caller asks).
    fn start_resolution(&mut self, id: &str, wt: &str, error: &str) -> bool {
        if self.b.settings.budget_usd.is_some_and(|max| self.b.spent() + self.live_spent() >= max) {
            self.record("system", "item.resolve_skipped", Some(id), "the budget is spent");
            return false;
        }
        let Some(item) = self.b.items.get(id).cloned() else { return false };
        let base = self.engine().worktree_infos(&self.b.project, None).ok().and_then(|l| l.into_iter().find(|w| w.id == wt)).map(|w| w.base).or_else(|| self.b.settings.base.clone()).unwrap_or_else(|| "the base branch".into());
        let role = Self::resolver_role(&item, wt);
        let prompt = resolution_prompt(&item, &base, error);
        let started = start_worker_run_with_outputs(
            self.engine(),
            WorkerRunSpec {
                project: &self.b.project,
                worker: &role,
                worktree: Some(wt),
                prompt,
                label: Some(format!("{}/{}", self.b.id, id)),
                cause: None,
                created_by: Some(format!("backlog:{} (merge conflict of #{id})", self.b.id)),
                outputs: Vec::new(),
                origin: Some(RunOrigin::Backlog),
                create_from_type: true,
            },
            &|_, _| {},
        );
        let run = match started {
            Ok(run) => run,
            Err(e) => {
                self.record("system", "item.resolve_failed", Some(id), &format!("could not start the automatic resolution: {e:#}"));
                return false;
            }
        };
        let n = item.attempts.len() as u32;
        if let Some(i) = self.b.items.get_mut(id) {
            i.resolutions.push(Attempt { n, run_id: Some(run.id.clone()), started_at: Utc::now(), ended_at: None, status: AttemptStatus::Running, error: None, cost_usd: 0.0 });
            i.blocked_by = Some(format!("resolving merge conflicts (role {role}, run {})", run.id));
        }
        self.record("system", "item.resolving", Some(id), &format!("role {role}, run {}: {}", run.id, clip(error, 300)));
        self.touch(id);
        if run.status.is_terminal() {
            self.on_resolution_run(id, &run.id);
        }
        true
    }

    /// The item whose running conflict resolution is `run_id`.
    fn item_of_resolution(&self, run_id: &str) -> Option<String> {
        self.b.items.values().find(|i| i.status == ItemStatus::Merging && i.running_resolution().is_some_and(|r| r.run_id.as_deref() == Some(run_id))).map(|i| i.id.clone())
    }

    /// The run of an automatic resolution ended (or a look at the registry): record it and retry the
    /// merge once, without another resolution. A failed or cancelled run hands over to the user.
    fn on_resolution_run(&mut self, id: &str, run_id: &str) {
        let (status, error, cost) = match self.engine().get_run(run_id) {
            Ok(run) if run.status.is_terminal() => {
                let cost: f64 = run.executions.values().filter_map(|e| e.agent.as_ref()).map(|a| a.cost_usd).sum();
                match run.status {
                    RunStatus::Succeeded => (AttemptStatus::Succeeded, None, cost),
                    RunStatus::Cancelled => (AttemptStatus::Cancelled, Some(run.error.clone().unwrap_or_else(|| "the run was cancelled".into())), cost),
                    _ => (AttemptStatus::Failed, Some(run.error.clone().unwrap_or_else(|| "the run failed".into())), cost),
                }
            }
            Ok(_) => return,
            Err(e) => (AttemptStatus::Failed, Some(format!("run {run_id}: {e}")), 0.0),
        };
        self.end_resolution(id, status, error.clone(), cost);
        match status {
            AttemptStatus::Succeeded => self.merge_once(id, false),
            _ => self.merge_failed(id, &format!("the merge hit rebase conflicts and the automatic resolution (run {run_id}) did not succeed: {}", error.unwrap_or_default())),
        }
    }

    /// Record how the running resolution of an item ended, in the item and the ledger.
    fn end_resolution(&mut self, id: &str, status: AttemptStatus, error: Option<String>, cost_usd: f64) {
        let Some(i) = self.b.items.get_mut(id) else { return };
        let Some(r) = i.resolutions.last_mut().filter(|r| r.status == AttemptStatus::Running) else { return };
        (r.status, r.ended_at, r.error, r.cost_usd) = (status, Some(Utc::now()), error.clone(), cost_usd);
        let run = r.run_id.clone().unwrap_or_default();
        // Cut short (cancelled): what the run reported so far is what it cost.
        let live = self.live_cost.remove(&run).map(|m| m.values().sum::<f64>()).unwrap_or(0.0);
        r.cost_usd = if cost_usd > 0.0 { cost_usd } else { live };
        i.blocked_by = None;
        let title = i.title.clone();
        let summary = match status {
            AttemptStatus::Succeeded => format!("merge conflicts resolved automatically (run {run}); merging again"),
            _ => format!("automatic resolution of merge conflicts did not succeed (run {run}): {}", error.as_deref().unwrap_or("no reason recorded")),
        };
        self.b.push_ledger(LedgerEntry { item: id.into(), title, status: None, summary: summary.clone(), at: Utc::now(), note: false });
        self.record("system", "item.resolved", Some(id), &summary);
        self.touch(id);
    }

    fn merge_failed(&mut self, id: &str, error: &str) {
        if let Some(i) = self.b.items.get_mut(id) {
            i.status = ItemStatus::MergeConflict;
            i.blocked_by = Some(clip(error, MAX_SUMMARY_BYTES));
        }
        self.record("system", "item.merge_failed", Some(id), error);
        self.touch(id);
        self.ask_merge_conflict(id, error);
    }

    /// The item's work is done and its worktree merged (or kept): it counts as succeeded.
    fn finish_success(&mut self, id: &str) {
        let Some(i) = self.b.items.get_mut(id) else { return };
        i.status = ItemStatus::Succeeded;
        i.blocked_by = None;
        i.question = None;
        let entry = LedgerEntry { item: id.into(), title: i.title.clone(), status: Some(ItemStatus::Succeeded), summary: i.summary.clone().unwrap_or_default(), at: Utc::now(), note: false };
        self.b.push_ledger(entry);
        self.touch(id);
    }

    /// After a restart: a `Merging` item whose worktree is gone was merged; otherwise merge again.
    fn resume_merge(&mut self, id: &str) {
        let Some(wt) = self.b.items.get(id).and_then(|i| i.worktree.clone()) else { return };
        let present = self.engine().worktree_infos(&self.b.project, None).map(|l| l.iter().any(|w| w.id == wt));
        match present {
            Ok(false) => {
                self.record("system", "item.merged", Some(id), "the worktree is gone: merged before the restart");
                self.finish_success(id);
            }
            _ => self.do_merge(id),
        }
    }

    /// Merge the worktree of an item waiting for the merge decision (or whose merge conflicted).
    fn merge_item(&mut self, id: &str, actor: &str) -> Result<Vec<String>, BacklogError> {
        self.check_merge_state(id)?;
        self.close_question(id);
        self.record(actor, "merge", Some(id), "");
        self.do_merge(id);
        Ok(vec![id.to_string()])
    }

    /// Accept the item without merging: the worktree stays for the user.
    fn keep_item(&mut self, id: &str, actor: &str) -> Result<Vec<String>, BacklogError> {
        self.check_merge_state(id)?;
        self.close_question(id);
        self.record(actor, "keep", Some(id), "");
        self.finish_success(id);
        Ok(vec![id.to_string()])
    }

    fn check_merge_state(&self, id: &str) -> Result<(), BacklogError> {
        let it = self.item(id)?;
        if !matches!(it.status, ItemStatus::WaitingForHuman | ItemStatus::MergeConflict) || it.worktree.is_none() {
            return Err(Conflict(format!("item `{id}` is {}; only an item with a worktree that waits for the merge decision can be merged or kept", status_word(it.status))));
        }
        Ok(())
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
            let work = input.work(&id)?;
            // Templates must parse; the items they refer to become dependencies.
            let mut deps = input.deps.clone();
            for r in referenced_items(&work).map_err(|e| Invalid(format!("item `{id}`: {e}")))? {
                if !deps.iter().any(|d| d.item == r) {
                    deps.push(Dep::wait(&r));
                }
            }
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
                deps,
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
                resolutions: Vec::new(),
                awaiting_review: None,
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

    /// Apply one mutation (the rules of docs/design/backlog.md, 5.2). The caller settles afterwards.
    pub(super) fn mutate(&mut self, op: Op, expected_rev: Option<u64>, actor: &str) -> Result<Applied, BacklogError> {
        if expected_rev.is_some_and(|r| r != self.b.rev) {
            return Err(Conflict(format!("the backlog changed (rev {}, expected {})", self.b.rev, expected_rev.unwrap_or(0))));
        }
        let mut applied = Applied::default();
        applied.items = match op {
            Op::Add(inputs) => self.add_items(inputs, None, actor)?,
            Op::AddAt(inputs, at) => {
                if let AddAt::After(item) = &at {
                    self.item(item)?;
                }
                let ids = self.add_items(inputs, None, actor)?;
                self.place_items(&ids, &at);
                ids
            }
            Op::Edit { item, patch } => self.edit_item(&item, patch, actor)?,
            Op::Reorder(order) => self.reorder(&order, actor)?,
            Op::Cancel(item) => self.cancel_item(&item, actor)?,
            Op::Retry(item) => self.retry_or_skip(&item, true, actor)?,
            Op::Skip(item) => self.retry_or_skip(&item, false, actor)?,
            Op::Merge(item) => self.merge_item(&item, actor)?,
            Op::Keep(item) => self.keep_item(&item, actor)?,
            Op::Remove { item, force } => self.remove_item(&item, force, actor)?,
            Op::Pause => {
                self.set_state(BacklogState::Paused, "paused", actor)?;
                vec![]
            }
            Op::Resume => {
                self.set_state(BacklogState::Active, "resumed", actor)?;
                vec![]
            }
            Op::Stop => {
                let stopped = self.stop(actor);
                applied.exit = true;
                stopped
            }
            Op::Update(patch) => {
                self.update(patch, actor)?;
                vec![]
            }
            Op::Note { item, text } => self.add_note(&item, &text, actor)?,
            Op::Delete => {
                if self.b.items.values().any(|i| i.status.occupies_checkout()) {
                    return Err(Conflict("items are still running; stop the backlog first".into()));
                }
                if self.b.state != BacklogState::Stopped && !self.b.is_drained() {
                    return Err(Conflict("the backlog still has unfinished items; stop it first".into()));
                }
                (applied.exit, applied.deleted) = (true, true);
                vec![]
            }
        };
        Ok(applied)
    }

    /// A stopped backlog that is being resumed: active again, the driver has just been created.
    pub(super) fn resume_stopped(&mut self, actor: &str) {
        self.b.state = BacklogState::Active;
        self.record(actor, "resumed", None, "");
    }

    fn item(&self, id: &str) -> Result<&Item, BacklogError> {
        self.b.items.get(id).ok_or_else(|| NotFound(format!("item `{id}` not found")))
    }

    /// A note of a worker for the items that follow: a ledger entry without a status.
    fn add_note(&mut self, id: &str, text: &str, actor: &str) -> Result<Vec<String>, BacklogError> {
        let title = self.item(id)?.title.clone();
        let text = text.trim();
        if text.is_empty() {
            return Err(Invalid("the note is empty".into()));
        }
        no_secret("the note", text)?;
        self.b.push_ledger(LedgerEntry { item: id.into(), title, status: None, summary: text.into(), at: Utc::now(), note: true });
        self.record(actor, "note", Some(id), "");
        self.touch(id);
        Ok(vec![id.to_string()])
    }

    fn set_state(&mut self, to: BacklogState, op: &str, actor: &str) -> Result<(), BacklogError> {
        if self.b.state == BacklogState::Stopped {
            return Err(Conflict("the backlog is stopped; resume it first".into()));
        }
        if self.b.state != to {
            self.b.state = to;
            self.record(actor, op, None, "");
        }
        Ok(())
    }

    /// Cancel every running item and stop: the driver exits after this.
    fn stop(&mut self, actor: &str) -> Vec<String> {
        let running: Vec<(String, String)> = self.b.items.values().filter(|i| i.status == ItemStatus::Running).filter_map(|i| i.last_attempt().and_then(|a| a.run_id.clone()).map(|r| (i.id.clone(), r))).collect();
        let mut ids = Vec::new();
        for (id, run) in running {
            let _ = self.engine().cancel_run(&run, &format!("backlog:{} ({actor})", self.b.id));
            // This driver won't be around to see the run end.
            self.end_attempt(&id, Ended { status: AttemptStatus::Cancelled, error: Some("the backlog was stopped".into()), cost_usd: 0.0, outputs: Value::Null });
            ids.push(id);
        }
        // Automatic conflict resolutions stop too; the merge waits for the user.
        let resolving: Vec<(String, String)> = self.b.items.values().filter(|i| i.status == ItemStatus::Merging).filter_map(|i| i.running_resolution().and_then(|r| r.run_id.clone()).map(|r| (i.id.clone(), r))).collect();
        for (id, run) in resolving {
            let _ = self.engine().cancel_run(&run, &format!("backlog:{} ({actor})", self.b.id));
            self.end_resolution(&id, AttemptStatus::Cancelled, Some("the backlog was stopped".into()), 0.0);
            self.merge_failed(&id, &format!("the merge hit rebase conflicts; the automatic resolution (run {run}) was cancelled because the backlog was stopped"));
            ids.push(id);
        }
        self.b.state = BacklogState::Stopped;
        self.record(actor, "stopped", None, "");
        ids
    }

    fn update(&mut self, p: BacklogPatch, actor: &str) -> Result<(), BacklogError> {
        let mut next = self.b.clone();
        if let Some(t) = p.title {
            if t.trim().is_empty() {
                return Err(Invalid("the title is empty".into()));
            }
            next.title = t.trim().to_string();
        }
        if let Some(brief) = p.brief {
            if brief.len() > MAX_BRIEF_BYTES {
                return Err(Invalid(format!("the brief is longer than {MAX_BRIEF_BYTES} bytes")));
            }
            no_secret("the brief", &brief)?;
            next.brief = brief;
        }
        if let Some(patch) = p.settings {
            next.settings = merge_settings(&next.settings, &patch).map_err(Invalid)?;
        }
        if next.title != self.b.title || next.brief != self.b.brief || next.settings != self.b.settings {
            (self.b.title, self.b.brief, self.b.settings) = (next.title, next.brief, next.settings);
            self.record(actor, "update", None, "");
        }
        Ok(())
    }

    fn edit_item(&mut self, id: &str, p: ItemPatch, actor: &str) -> Result<Vec<String>, BacklogError> {
        let old = self.item(id)?.clone();
        let mut it = old.clone();
        if (p.work.is_some() || p.place.is_some()) && matches!(old.status, ItemStatus::Running | ItemStatus::Merging) {
            return Err(Conflict(format!("item `{id}` is {}; cancel it first to change its work or place", if old.status == ItemStatus::Running { "running" } else { "merging" })));
        }
        if let Some(t) = p.title {
            if t.trim().is_empty() {
                return Err(Invalid("the title is empty".into()));
            }
            it.title = t.trim().to_string();
        }
        if let Some(v) = p.priority {
            it.priority = v;
        }
        if let Some(v) = p.position {
            it.position = v;
        }
        if let Some(l) = p.lane {
            it.lane = Some(l.trim().to_string()).filter(|l| !l.is_empty());
        }
        if p.on_failure.is_some() {
            it.on_failure = p.on_failure;
        }
        if p.merge.is_some() {
            it.merge = p.merge;
        }
        if let Some(expr) = p.success_when {
            it.success_when = Some(expr.trim().to_string()).filter(|e| !e.is_empty());
            if let Some(e) = &it.success_when {
                forge_pipeline::expr::Expr::parse(e).map_err(|e| Invalid(format!("invalid success_when: {e}")))?;
            }
        }
        if let Some(n) = p.max_attempts {
            it.max_attempts = n.max(1);
        }
        if let Some(w) = p.work {
            match &w {
                Work::Pipeline { name, .. } if name.trim().is_empty() => return Err(Invalid("the pipeline name is empty".into())),
                Work::Worker { worker, prompt, .. } if !crate::projects::valid_name(worker) || prompt.trim().is_empty() => return Err(Invalid("an item for a role needs a valid role name and a prompt".into())),
                _ => {}
            }
            // The default `success_when` follows the pipeline, an explicit one stays.
            if old.success_when.is_none() || old.success_when.as_deref() == Some("outputs.done") {
                it.success_when = self.default_success_when(&w);
            }
            // Templates must parse; the items they refer to become dependencies.
            for r in referenced_items(&w).map_err(|e| Invalid(format!("item `{id}`: {e}")))? {
                if !it.deps.iter().any(|d| d.item == r) {
                    it.deps.push(Dep::wait(&r));
                }
            }
            it.work = w;
        }
        if let Some(place) = p.place {
            it.place = place;
        }
        if let Some(d) = p.deps {
            if let Some(set) = d.set {
                it.deps = set;
            }
            for dep in d.add {
                match it.deps.iter_mut().find(|x| x.item == dep.item) {
                    Some(existing) => *existing = dep,
                    None => it.deps.push(dep),
                }
            }
            it.deps.retain(|x| !d.remove.contains(&x.item));
        }
        if it == old {
            return Ok(vec![]);
        }
        if it.deps != old.deps {
            let mut all = self.b.clone();
            all.items.insert(id.to_string(), it.clone());
            sched::check_backlog_deps(&all).map_err(Invalid)?;
        }
        self.b.items.insert(id.to_string(), it);
        self.record(actor, "edit", Some(id), "");
        self.touch(id);
        Ok(vec![id.to_string()])
    }

    /// Move freshly added items to `at` in the start order: the positions of all items are
    /// renumbered in the new order (only their order matters).
    fn place_items(&mut self, ids: &[String], at: &AddAt) {
        if *at == AddAt::End {
            return;
        }
        let mut order: Vec<String> = sched::start_order(&self.b).iter().map(|i| i.id.clone()).filter(|i| !ids.contains(i)).collect();
        let index = match at {
            AddAt::Top => 0,
            AddAt::After(item) => order.iter().position(|i| i == item).map_or(order.len(), |p| p + 1),
            AddAt::End => order.len(),
        };
        for (n, id) in ids.iter().enumerate() {
            order.insert(index + n, id.clone());
        }
        for (pos, id) in order.iter().enumerate() {
            if let Some(i) = self.b.items.get_mut(id) {
                if i.position != pos as u32 {
                    i.position = pos as u32;
                    self.changed.insert(id.clone());
                }
            }
        }
    }

    fn reorder(&mut self, order: &[String], actor: &str) -> Result<Vec<String>, BacklogError> {
        let mut seen = BTreeSet::new();
        for id in order {
            let it = self.item(id)?;
            if !matches!(it.status, ItemStatus::Queued | ItemStatus::Blocked) {
                return Err(Conflict(format!("item `{id}` has started; only queued items can be reordered")));
            }
            if !seen.insert(id.as_str()) {
                return Err(Invalid(format!("item `{id}` is listed twice")));
            }
        }
        // The listed items take over the positions they hold now, in the new order.
        let mut slots: Vec<u32> = order.iter().map(|id| self.b.items[id].position).collect();
        slots.sort_unstable();
        let mut moved = Vec::new();
        for (id, pos) in order.iter().zip(slots) {
            let it = self.b.items.get_mut(id).expect("checked");
            if it.position != pos {
                it.position = pos;
                moved.push(id.clone());
            }
        }
        for id in &moved {
            self.touch(id);
        }
        if !moved.is_empty() {
            self.record(actor, "reorder", None, &order.join(", "));
        }
        Ok(moved)
    }

    fn cancel_item(&mut self, id: &str, actor: &str) -> Result<Vec<String>, BacklogError> {
        let it = self.item(id)?;
        match it.status {
            s if s.is_terminal() => return Err(Conflict(format!("item `{id}` is already {}", status_word(s)))),
            ItemStatus::Merging if it.running_resolution().is_some() => {
                // Cancelling the automatic conflict resolution cancels the item.
                let run = it.running_resolution().and_then(|r| r.run_id.clone()).unwrap_or_default();
                let _ = self.engine().cancel_run(&run, &format!("backlog:{} ({actor})", self.b.id));
                self.end_resolution(id, AttemptStatus::Cancelled, Some(format!("cancelled by {actor}")), 0.0);
                let (title, i) = (self.b.items[id].title.clone(), self.b.items.get_mut(id).expect("checked"));
                (i.status, i.blocked_by) = (ItemStatus::Cancelled, None);
                self.b.push_ledger(LedgerEntry { item: id.into(), title, status: Some(ItemStatus::Cancelled), summary: "cancelled while resolving merge conflicts".into(), at: Utc::now(), note: false });
            }
            ItemStatus::Merging => return Err(Conflict(format!("item `{id}` is being merged"))),
            ItemStatus::Running => {
                // The item becomes `Cancelled` when its run ends.
                if let Some(run) = it.last_attempt().and_then(|a| a.run_id.clone()) {
                    let by = format!("backlog:{} ({actor})", self.b.id);
                    if self.engine().cancel_run(&run, &by).map(|s| s.status.is_terminal()).unwrap_or(true) {
                        self.on_run(&run);
                    }
                }
            }
            _ => {
                // Why it never finished depends on what it was waiting for.
                let why = match (it.status, it.last_attempt().map(|a| a.status)) {
                    (ItemStatus::Queued | ItemStatus::Blocked, _) => "cancelled before it ran",
                    (ItemStatus::WaitingForHuman, Some(AttemptStatus::Succeeded)) | (ItemStatus::MergeConflict, _) => "cancelled while waiting for the merge decision",
                    _ => "cancelled while waiting for a decision about its failure",
                };
                self.close_question(id);
                let (title, i) = (self.b.items[id].title.clone(), self.b.items.get_mut(id).expect("checked"));
                (i.status, i.blocked_by) = (ItemStatus::Cancelled, None);
                self.b.push_ledger(LedgerEntry { item: id.into(), title, status: Some(ItemStatus::Cancelled), summary: why.into(), at: Utc::now(), note: false });
            }
        }
        self.record(actor, "cancel", Some(id), "");
        self.touch(id);
        Ok(vec![id.to_string()])
    }

    fn retry_or_skip(&mut self, id: &str, retry: bool, actor: &str) -> Result<Vec<String>, BacklogError> {
        let it = self.item(id)?;
        let verb = if retry { "retry" } else { "skip" };
        if !matches!(it.status, ItemStatus::Failed | ItemStatus::Cancelled | ItemStatus::WaitingForHuman | ItemStatus::MergeConflict) {
            return Err(Conflict(format!("item `{id}` is {}; only failed, cancelled or waiting items can be {verb}ed", status_word(it.status))));
        }
        self.close_question(id);
        if retry {
            self.requeue(id);
        } else {
            self.skip_item(id, "skipped by the user");
        }
        self.record(actor, verb, Some(id), "");
        self.touch(id);
        Ok(vec![id.to_string()])
    }

    fn remove_item(&mut self, id: &str, force: bool, actor: &str) -> Result<Vec<String>, BacklogError> {
        let it = self.item(id)?;
        if matches!(it.status, ItemStatus::Running | ItemStatus::Merging) {
            return Err(Conflict(format!("item `{id}` is {}; cancel it first", status_word(it.status))));
        }
        let dependents: Vec<String> = self.b.items.values().filter(|i| i.deps.iter().any(|d| d.item == id)).map(|i| i.id.clone()).collect();
        if !dependents.is_empty() && !force {
            return Err(Conflict(format!("items depend on `{id}`: {} (use force to drop those dependencies)", dependents.join(", "))));
        }
        self.b.items.shift_remove(id);
        for d in &dependents {
            if let Some(i) = self.b.items.get_mut(d) {
                i.deps.retain(|x| x.item != id);
            }
            self.touch(d);
        }
        self.record(actor, "remove", Some(id), &dependents.join(", "));
        self.touch(id);
        Ok(std::iter::once(id.to_string()).chain(dependents).collect())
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

/// What the role is asked to do when merging the item's worktree hit rebase conflicts.
fn resolution_prompt(item: &Item, base: &str, error: &str) -> String {
    format!(
        "Merging the work of backlog item #{id} ({title}) into `{base}` failed: rebasing this worktree's branch onto `{base}` hit conflicts.\n\
         Forge said: {error}\n\n\
         Resolve it here, in this worktree:\n\
         1. Run `git rebase {base}`.\n\
         2. Resolve every conflict keeping the intent of both sides: the changes that landed on `{base}` and this item's own work. Don't drop either side's behaviour.\n\
         3. Run the targeted tests of the parts the conflicting files belong to (not the whole suite) and fix what the combination broke.\n\
         4. Finish the rebase (`git rebase --continue`) and leave the tree clean: no uncommitted changes, no rebase in progress. Don't merge into `{base}` yourself and don't push.\n\n\
         Forge merges again when you are done. If you can't resolve it, run `git rebase --abort` and end your turn with status blocked and the reason.",
        id = item.id,
        title = item.title,
        error = clip(error, 600),
    )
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

/// What a mutation did besides changing items.
#[derive(Debug, Default)]
pub(super) struct Applied {
    pub items: Vec<String>,
    /// The driver stops (stop, delete).
    pub exit: bool,
    pub deleted: bool,
}

use super::BacklogError::{self, Conflict, Invalid, NotFound};

fn status_word(s: ItemStatus) -> String {
    serde_json::to_value(s).ok().and_then(|v| v.as_str().map(|s| s.replace('_', " "))).unwrap_or_default()
}

/// The settings with the keys of `patch` replaced (`lanes` as a whole).
fn merge_settings(cur: &BacklogSettings, patch: &Value) -> Result<BacklogSettings, String> {
    let Some(p) = patch.as_object() else { return Err("settings must be an object".into()) };
    let mut v = serde_json::to_value(cur).map_err(|e| e.to_string())?;
    let o = v.as_object_mut().expect("settings are an object");
    for (k, val) in p {
        if !o.contains_key(k) {
            return Err(format!("unknown setting `{k}`"));
        }
        // `human_review` takes the policy names; `""`/`inherit` (or null) inherit the project's.
        if let (true, Some(s)) = (k == "human_review", val.as_str()) {
            let p = crate::types::review::ReviewPolicy::parse(s)?;
            o.insert(k.clone(), serde_json::to_value(p).unwrap_or(Value::Null));
            continue;
        }
        o.insert(k.clone(), val.clone());
    }
    let s: BacklogSettings = serde_json::from_value(v).map_err(|e| format!("invalid settings: {e}"))?;
    if s.max_concurrency == 0 || s.max_worktrees == 0 {
        return Err("max_concurrency and max_worktrees must be at least 1".into());
    }
    if s.budget_usd.is_some_and(|b| b < 0.0) {
        return Err("budget_usd can't be negative".into());
    }
    Ok(s)
}

/// Run slow synchronous work (git) without holding up the runtime's other tasks.
fn blocking<T>(f: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => tokio::task::block_in_place(f),
        _ => f(),
    }
}

fn no_secret(what: &str, text: &str) -> Result<(), BacklogError> {
    match crate::knowledge::guard::find_secret(text) {
        Some(kind) => Err(Invalid(format!("{what} looks like it contains a secret ({kind}); backlogs are readable by every viewer of the project"))),
        None => Ok(()),
    }
}

//! The registry of runs: every run's live handle (state, events, persistence) and the
//! controls that act on a run or on one of its executions (cancel, pause, message).

use crate::error::{invalid, EngineError};
use crate::model::*;
use crate::store::Store;
use chrono::Utc;
use indexmap::IndexMap;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, Weak};
use tokio::sync::{broadcast, mpsc, watch};
use tokio_util::sync::CancellationToken;

/// What a pin shows of an execution (see [`RunRegistry::exec_facts`]).
#[derive(Debug, Clone)]
pub struct ExecFacts {
    pub name: String,
    pub status: crate::model::ExecStatus,
    pub worker: Option<String>,
}

/// Who an agent execution is (see [`RunRegistry::exec_identity`]).
#[derive(Debug, Clone)]
pub struct ExecIdentity {
    pub project: Option<String>,
    pub worker: Option<String>,
    /// Worktree id, or empty for the main workspace.
    pub worktree: String,
}

/// Engine-wide event feed (all runs), for project chats and dashboards.
#[derive(Debug, Clone)]
pub enum GlobalEvent {
    Run(RunSummary),
    Execution { run_id: String, project_id: Option<String>, origin: Option<RunOrigin>, execution: Box<Execution> },
}

pub(crate) struct ExecControl {
    pub(crate) cancel: CancellationToken,
    pub(crate) input: Option<mpsc::UnboundedSender<crate::runtime::AgentMessage>>,
}

/// What a run asks the persister to write.
pub(crate) enum Persist {
    Snapshot,
    Log(String, LogEntry),
    Raw(String, String),
}

enum Job {
    Snapshot { run_id: String, handle: Weak<RunHandle> },
    Log { run_id: String, exec_id: String, entry: LogEntry },
    Raw { run_id: String, exec_id: String, line: String },
    /// Answered once everything queued before it has been written.
    Flush(std::sync::mpsc::SyncSender<()>),
}

/// The one thread that writes every run's files: it appends logs in the order they were
/// queued and coalesces snapshots (the latest state of a run at write time wins). It keeps
/// running until every sender is gone, and then has written everything queued.
pub(crate) struct Persister {
    tx: std::sync::mpsc::Sender<Job>,
}

impl Persister {
    pub(crate) fn new(store: Store) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("persist-runs".into())
            .spawn(move || {
                while let Ok(first) = rx.recv() {
                    let mut batch = vec![first];
                    while let Ok(more) = rx.try_recv() {
                        batch.push(more);
                    }
                    let mut snapshots: Vec<(String, Weak<RunHandle>)> = Vec::new();
                    let mut flushes = Vec::new();
                    for job in batch {
                        match job {
                            Job::Snapshot { run_id, handle } => {
                                if !snapshots.iter().any(|(id, _)| *id == run_id) {
                                    snapshots.push((run_id, handle));
                                }
                            }
                            Job::Log { run_id, exec_id, entry } => {
                                if let Err(e) = store.append_log(&run_id, &exec_id, &entry) {
                                    tracing::warn!("log write failed: {e}");
                                }
                            }
                            Job::Raw { run_id, exec_id, line } => {
                                let _ = store.append_raw(&run_id, &exec_id, &line);
                            }
                            Job::Flush(done) => flushes.push(done),
                        }
                    }
                    for (_, handle) in snapshots {
                        let Some(h) = handle.upgrade() else { continue };
                        let run = h.state.lock().unwrap().clone();
                        drop(h);
                        if let Err(e) = store.save_run(&run) {
                            tracing::warn!("snapshot write failed: {e}");
                        }
                    }
                    for done in flushes {
                        let _ = done.send(());
                    }
                }
            })
            .expect("spawn persistence thread");
        Persister { tx }
    }

    /// Wait until everything queued so far has been written.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn flush(&self) {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        if self.tx.send(Job::Flush(tx)).is_ok() {
            let _ = rx.recv();
        }
    }
}

/// A run's way to the persister.
pub(crate) struct RunPersist {
    tx: std::sync::mpsc::Sender<Job>,
    run_id: String,
    handle: Weak<RunHandle>,
}

impl RunPersist {
    pub(crate) fn send(&self, p: Persist) -> Result<(), ()> {
        let run_id = self.run_id.clone();
        let job = match p {
            Persist::Snapshot => Job::Snapshot { run_id, handle: self.handle.clone() },
            Persist::Log(exec_id, entry) => Job::Log { run_id, exec_id, entry },
            Persist::Raw(exec_id, line) => Job::Raw { run_id, exec_id, line },
        };
        self.tx.send(job).map_err(|_| ())
    }
}

pub struct RunHandle {
    pub id: String,
    pub(crate) project_id: Option<String>,
    pub(crate) origin: Option<RunOrigin>,
    pub(crate) global: broadcast::Sender<GlobalEvent>,
    pub(crate) state: Mutex<Run>,
    pub(crate) seq: AtomicU64,
    pub(crate) events: broadcast::Sender<EventEnvelope>,
    pub(crate) cancel: CancellationToken,
    pub(crate) paused_tx: watch::Sender<bool>,
    pub(crate) controls: Mutex<HashMap<String, ExecControl>>,
    /// Why a cancel token fired, by execution id (`root` for the whole run), e.g. "was
    /// superseded by round 3": a sub-pipeline node passes it on to its child run.
    pub(crate) cancel_reasons: Mutex<HashMap<String, String>>,
    pub(crate) persist: RunPersist,
}

impl RunHandle {
    pub(crate) fn new(run: Run, persister: &Persister, global: broadcast::Sender<GlobalEvent>) -> Arc<Self> {
        let (events, _) = broadcast::channel(8192);
        let (paused_tx, _) = watch::channel(run.paused);
        Arc::new_cyclic(|weak| RunHandle {
            id: run.id.clone(),
            project_id: run.project_id.clone(),
            origin: run.origin.clone(),
            global,
            persist: RunPersist { tx: persister.tx.clone(), run_id: run.id.clone(), handle: weak.clone() },
            state: Mutex::new(run),
            seq: AtomicU64::new(0),
            events,
            cancel: CancellationToken::new(),
            paused_tx,
            controls: Mutex::new(HashMap::new()),
            cancel_reasons: Mutex::new(HashMap::new()),
        })
    }

    /// Broadcast an event of the run. The caller holds the state lock (the guard proves it), so
    /// events are numbered in the order the state changed. Returns the event's seq.
    pub(crate) fn emit(&self, _state: &MutexGuard<'_, Run>, event: RunEvent) -> u64 {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.events.send(EventEnvelope { seq, run_id: self.id.clone(), event });
        seq
    }

    pub(crate) fn persist_snapshot(&self) {
        let _ = self.persist.send(Persist::Snapshot);
    }

    pub(crate) fn update_run(&self, f: impl FnOnce(&mut Run)) {
        let mut st = self.state.lock().unwrap();
        f(&mut st);
        let summary = st.summary();
        self.emit(&st, RunEvent::Run { run: summary.clone() });
        drop(st);
        self.persist_snapshot();
        let _ = self.global.send(GlobalEvent::Run(summary));
    }

    pub(crate) fn insert_exec(&self, exec: Execution) {
        let mut st = self.state.lock().unwrap();
        st.executions.insert(exec.id.clone(), exec.clone());
        self.emit(&st, RunEvent::Execution { execution: exec.clone() });
        drop(st);
        self.persist_snapshot();
        self.emit_global_exec(exec);
    }

    pub(crate) fn update_exec(&self, exec_id: &str, f: impl FnOnce(&mut Execution)) {
        self.update_exec_with(exec_id, f);
    }

    /// Like [`Self::update_exec`], returning what `f` computed (under the same lock);
    /// `None` if the execution doesn't exist.
    pub(crate) fn update_exec_with<R>(&self, exec_id: &str, f: impl FnOnce(&mut Execution) -> R) -> Option<R> {
        let mut st = self.state.lock().unwrap();
        let e = st.executions.get_mut(exec_id)?;
        let out = f(e);
        let snapshot = e.clone();
        self.emit(&st, RunEvent::Execution { execution: snapshot.clone() });
        drop(st);
        self.persist_snapshot();
        self.emit_global_exec(snapshot);
        Some(out)
    }

    pub(crate) fn emit_global_exec(&self, execution: Execution) {
        if self.global.receiver_count() > 0 {
            let _ = self.global.send(GlobalEvent::Execution {
                run_id: self.id.clone(),
                project_id: self.project_id.clone(),
                origin: self.origin.clone(),
                execution: Box::new(execution),
            });
        }
    }

    pub(crate) fn log(&self, exec_id: &str, body: LogBody) {
        let st = self.state.lock().unwrap();
        let entry = self.log_locked(&st, exec_id, body);
        drop(st);
        let _ = self.persist.send(Persist::Log(exec_id.to_string(), entry));
    }

    /// Emit a log entry; the caller holds the state lock (the guard proves it) and persists the returned entry.
    fn log_locked(&self, state: &MutexGuard<'_, Run>, exec_id: &str, body: LogBody) -> LogEntry {
        // The entry carries the seq its event is about to get (the state lock is held).
        let entry = LogEntry { seq: self.seq.load(Ordering::SeqCst) + 1, ts: Utc::now(), body };
        let seq = self.emit(state, RunEvent::Log { execution_id: exec_id.to_string(), entry: entry.clone() });
        debug_assert_eq!(seq, entry.seq);
        entry
    }

    /// Act on a run that is still live: "is it finished?", the root log line and `f` all
    /// happen under one acquisition of the state lock, so a run can't finish in between.
    /// `f` returns whether it changed the run (then the run update is emitted and persisted).
    pub(crate) fn act_live(&self, log_text: String, f: impl FnOnce(&RunHandle, &mut Run) -> bool) -> Result<RunSummary, EngineError> {
        let mut st = self.state.lock().unwrap();
        if st.status.is_terminal() {
            return Err(EngineError::Conflict("run has already finished".into()));
        }
        let entry = self.log_locked(&st, ROOT_EXECUTION_ID, LogBody::System { text: log_text });
        let changed = f(self, &mut st);
        let summary = st.summary();
        if changed {
            self.emit(&st, RunEvent::Run { run: summary.clone() });
        }
        drop(st);
        let _ = self.persist.send(Persist::Log(ROOT_EXECUTION_ID.to_string(), entry));
        if changed {
            self.persist_snapshot();
            let _ = self.global.send(GlobalEvent::Run(summary.clone()));
        }
        Ok(summary)
    }
}

/// All runs the engine knows (running and finished), oldest first.
pub struct RunRegistry {
    runs: RwLock<IndexMap<String, Arc<RunHandle>>>,
    /// Child run ids by parent run id, oldest first (sub-pipelines).
    children: RwLock<HashMap<String, Vec<String>>>,
    store: Store,
    persister: Persister,
}

impl RunRegistry {
    pub fn new(store: Store) -> Self {
        let persister = Persister::new(store.clone());
        RunRegistry { runs: RwLock::new(IndexMap::new()), children: RwLock::new(HashMap::new()), store, persister }
    }

    /// The persister every run of this registry writes through.
    pub(crate) fn persister(&self) -> &Persister {
        &self.persister
    }

    pub(crate) fn insert(&self, handle: Arc<RunHandle>) {
        let parent = handle.state.lock().unwrap().parent.as_ref().map(|p| p.run_id.clone());
        if let Some(parent) = parent {
            let mut children = self.children.write().unwrap();
            let ids = children.entry(parent).or_default();
            if !ids.contains(&handle.id) {
                ids.push(handle.id.clone());
            }
        }
        self.runs.write().unwrap().insert(handle.id.clone(), handle);
    }

    /// Ids of the direct child runs of a run (its sub-runs), oldest first.
    pub fn children(&self, run_id: &str) -> Vec<String> {
        self.children.read().unwrap().get(run_id).cloned().unwrap_or_default()
    }

    /// Summaries of the direct child runs of a run, oldest first.
    pub fn child_summaries(&self, run_id: &str) -> Vec<RunSummary> {
        self.children(run_id).iter().filter_map(|id| self.find(id)).map(|h| h.state.lock().unwrap().summary()).collect()
    }

    /// The handle of a run, if it exists.
    pub(crate) fn find(&self, run_id: &str) -> Option<Arc<RunHandle>> {
        self.runs.read().unwrap().get(run_id).cloned()
    }

    pub(crate) fn handle(&self, run_id: &str) -> Result<Arc<RunHandle>, EngineError> {
        self.find(run_id).ok_or_else(|| EngineError::NotFound(format!("run `{run_id}` not found")))
    }

    /// Every run's handle, oldest first.
    pub(crate) fn handles(&self) -> Vec<Arc<RunHandle>> {
        self.runs.read().unwrap().values().cloned().collect()
    }

    /// The runs of a project that are still running.
    pub fn active_for_project(&self, project: &str) -> Vec<RunSummary> {
        let runs = self.runs.read().unwrap();
        runs.values()
            .rev()
            .filter_map(|h| {
                let st = h.state.lock().unwrap();
                (st.project_id.as_deref() == Some(project) && st.status == RunStatus::Running).then(|| st.summary())
            })
            .collect()
    }

    /// The status of a run, if it exists (without copying the run).
    pub fn run_status(&self, run_id: &str) -> Option<RunStatus> {
        Some(self.find(run_id)?.state.lock().unwrap().status)
    }

    pub fn get_run(&self, run_id: &str) -> Result<Run, EngineError> {
        Ok(self.handle(run_id)?.state.lock().unwrap().clone())
    }

    /// Newest first.
    pub fn list_runs(&self) -> Vec<RunSummary> {
        let runs = self.runs.read().unwrap();
        runs.values().rev().map(|h| h.state.lock().unwrap().summary()).collect()
    }

    /// Ids of the runs still running in a worktree of a project.
    pub fn active_runs(&self, project: &str, worktree: &str) -> Vec<String> {
        let runs = self.runs.read().unwrap();
        runs.values()
            .rev()
            .filter_map(|h| {
                let st = h.state.lock().unwrap();
                (st.project_id.as_deref() == Some(project) && st.worktree.as_deref() == Some(worktree) && st.status == RunStatus::Running).then(|| st.id.clone())
            })
            .collect()
    }

    /// A consistent snapshot plus a receiver for every later event.
    pub fn subscribe(&self, run_id: &str) -> Result<(Run, u64, broadcast::Receiver<EventEnvelope>), EngineError> {
        let h = self.handle(run_id)?;
        let state = h.state.lock().unwrap();
        let rx = h.events.subscribe();
        let seq = h.seq.load(Ordering::SeqCst);
        Ok((state.clone(), seq, rx))
    }

    pub fn read_log(&self, run_id: &str, exec_id: &str) -> Result<Vec<LogEntry>, EngineError> {
        self.handle(run_id)?;
        Ok(self.store.read_log(run_id, exec_id))
    }

    /// The facts of one execution that a pin shows (node name, status, worker), without cloning
    /// the run. `NotFound` if the run or execution is unknown.
    pub fn exec_facts(&self, run_id: &str, exec_id: &str) -> Result<ExecFacts, EngineError> {
        let h = self.handle(run_id)?;
        let st = h.state.lock().unwrap();
        let e = st.executions.get(exec_id).ok_or_else(|| EngineError::NotFound(format!("execution `{exec_id}` not found")))?;
        Ok(ExecFacts { name: e.name.clone(), status: e.status, worker: e.agent.as_ref().and_then(|a| a.worker.clone()) })
    }

    /// Who an execution of a run is: its project, worker (if it runs as one) and
    /// worktree. `NotFound` if the run or execution is unknown.
    pub fn exec_identity(&self, run_id: &str, exec_id: &str) -> Result<ExecIdentity, EngineError> {
        let h = self.handle(run_id)?;
        let st = h.state.lock().unwrap();
        let e = st.executions.get(exec_id).ok_or_else(|| EngineError::NotFound(format!("execution `{exec_id}` not found")))?;
        Ok(ExecIdentity {
            project: st.project_id.clone(),
            worker: e.agent.as_ref().and_then(|a| a.worker.clone()),
            worktree: st.worktree.clone().unwrap_or_default(),
        })
    }

    /// Cancel a run. Whether it is still running is decided under the same lock as the act.
    pub fn cancel_run(&self, run_id: &str, actor: &str) -> Result<RunSummary, EngineError> {
        let h = self.handle(run_id)?;
        h.cancel_reasons.lock().unwrap().entry(ROOT_EXECUTION_ID.to_string()).or_insert_with(|| format!("cancelled by {actor}"));
        self.cancel_run_because(run_id, format!("run cancelled by {actor}"))
    }

    /// Cancel a run, logging `log_text` on its root (a parent cancelling its sub-run says why).
    pub(crate) fn cancel_run_because(&self, run_id: &str, log_text: String) -> Result<RunSummary, EngineError> {
        let h = self.handle(run_id)?;
        h.act_live(log_text, |h, _| {
            h.cancel.cancel();
            // Wake a paused scheduler so it can observe the cancellation.
            let _ = h.paused_tx.send_replace(false);
            false
        })
    }

    /// Pause or resume a run and, recursively, its running sub-runs.
    pub fn set_paused(&self, run_id: &str, paused: bool, actor: &str) -> Result<RunSummary, EngineError> {
        let h = self.handle(run_id)?;
        let summary = h.act_live(format!("run {} by {actor}", if paused { "paused" } else { "resumed" }), |h, run| {
            let _ = h.paused_tx.send_replace(paused);
            run.paused = paused;
            true
        })?;
        for child in self.children(run_id) {
            if self.run_status(&child) == Some(RunStatus::Running) {
                let _ = self.set_paused(&child, paused, actor);
            }
        }
        Ok(summary)
    }

    pub fn cancel_execution(&self, run_id: &str, exec_id: &str, actor: &str) -> Result<(), EngineError> {
        let h = self.handle(run_id)?;
        let token = h
            .controls
            .lock()
            .unwrap()
            .get(exec_id)
            .map(|c| c.cancel.clone())
            .ok_or_else(|| EngineError::Conflict(format!("execution `{exec_id}` is not running")))?;
        h.log(exec_id, LogBody::System { text: format!("cancelled by {actor}") });
        h.cancel_reasons.lock().unwrap().insert(exec_id.to_string(), format!("was cancelled by {actor}"));
        token.cancel();
        Ok(())
    }

    pub fn send_message(&self, run_id: &str, exec_id: &str, text: String, actor: &str) -> Result<(), EngineError> {
        if text.trim().is_empty() {
            return Err(invalid("message is empty"));
        }
        let h = self.handle(run_id)?;
        let tx = h
            .controls
            .lock()
            .unwrap()
            .get(exec_id)
            .and_then(|c| c.input.clone())
            .ok_or_else(|| EngineError::Conflict(format!("execution `{exec_id}` is not a live agent session")))?;
        h.log(exec_id, LogBody::System { text: format!("message from {actor}") });
        tx.send(text.into()).map_err(|_| EngineError::Conflict("agent session no longer accepts input".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forge_pipeline::ComponentSpec;
    use serde_json::Value;

    struct Fixture {
        registry: RunRegistry,
        root: std::path::PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root); // our own unique folder
        }
    }

    fn fixture(tag: &str) -> Fixture {
        let root = std::env::temp_dir().join(format!("forge-registry-{tag}-{}", rand::random::<u32>()));
        let store = Store::new(&root).unwrap();
        Fixture { registry: RunRegistry::new(store), root }
    }

    fn add_run(f: &Fixture, id: &str, project: Option<&str>, worktree: Option<&str>) -> Arc<RunHandle> {
        let (global, _) = broadcast::channel(16);
        let h = RunHandle::new(new_run(id, project, worktree), f.registry.persister(), global);
        f.registry.insert(h.clone());
        h
    }

    fn new_run(id: &str, project: Option<&str>, worktree: Option<&str>) -> Run {
        Run {
            id: id.into(),
            pipeline_name: "p".into(),
            pipeline_source: None,
            label: None,
            created_by: None,
            project_id: project.map(Into::into),
            origin: None,
            worktree: worktree.map(Into::into),
            trigger: None,
            spec: ComponentSpec::default(),
            graph: None,
            arguments: Value::Null,
            workspace: String::new(),
            status: RunStatus::Running,
            paused: false,
            created_at: Utc::now(),
            ended_at: None,
            error: None,
            outputs: Value::Null,
            executions: IndexMap::new(),
            insights_scope: None,
            review_policy: None,
            backlog_item: None,
            base_commit: None,
            parked: None,
            parent: None,
        }
    }

    fn drain(rx: &mut broadcast::Receiver<EventEnvelope>) -> Vec<RunEvent> {
        let mut out = vec![];
        while let Ok(e) = rx.try_recv() {
            out.push(e.event);
        }
        out
    }

    fn is_root_log(e: &RunEvent, needle: &str) -> bool {
        matches!(e, RunEvent::Log { entry, .. } if matches!(&entry.body, LogBody::System { text } if text.contains(needle)))
    }

    #[test]
    fn cancel_run_on_a_live_run_logs_and_cancels() {
        let f = fixture("cancel-live");
        let h = add_run(&f, "r1", None, None);
        let (_, _, mut rx) = f.registry.subscribe("r1").unwrap();
        let summary = f.registry.cancel_run("r1", "alice").unwrap();
        assert_eq!(summary.id, "r1");
        assert!(h.cancel.is_cancelled());
        assert!(drain(&mut rx).iter().any(|e| is_root_log(e, "run cancelled by alice")));
    }

    #[test]
    fn cancel_run_on_a_finished_run_changes_nothing() {
        let f = fixture("cancel-done");
        let h = add_run(&f, "r1", None, None);
        h.update_run(|r| r.status = RunStatus::Succeeded);
        let (_, _, mut rx) = f.registry.subscribe("r1").unwrap();
        assert!(matches!(f.registry.cancel_run("r1", "alice"), Err(EngineError::Conflict(_))));
        assert!(!h.cancel.is_cancelled());
        assert!(drain(&mut rx).is_empty());
    }

    #[test]
    fn set_paused_toggles_a_live_run_and_refuses_a_finished_one() {
        let f = fixture("pause");
        let h = add_run(&f, "r1", None, None);
        let (_, _, mut rx) = f.registry.subscribe("r1").unwrap();
        assert!(f.registry.set_paused("r1", true, "bob").unwrap().paused);
        assert!(*h.paused_tx.borrow());
        assert!(h.state.lock().unwrap().paused);
        let events = drain(&mut rx);
        assert!(events.iter().any(|e| is_root_log(e, "run paused by bob")));
        assert!(events.iter().any(|e| matches!(e, RunEvent::Run { run } if run.paused)));
        assert!(!f.registry.set_paused("r1", false, "bob").unwrap().paused);

        h.update_run(|r| r.status = RunStatus::Failed);
        let _ = drain(&mut rx);
        assert!(matches!(f.registry.set_paused("r1", true, "bob"), Err(EngineError::Conflict(_))));
        assert!(!h.state.lock().unwrap().paused);
        assert!(drain(&mut rx).is_empty());
    }

    /// A run finishing concurrently with cancel/pause: the control is either applied
    /// before the run finished (logged ahead of the terminal update) or refused with
    /// nothing logged at all; never logged after the run ended.
    #[test]
    fn controls_racing_a_finishing_run_are_all_or_nothing() {
        let f = fixture("race");
        for i in 0..200 {
            let id = format!("r{i}");
            let h = add_run(&f, &id, None, None);
            let (_, _, mut rx) = f.registry.subscribe(&id).unwrap();
            let finisher = {
                let h = h.clone();
                std::thread::spawn(move || h.update_run(|r| r.status = RunStatus::Succeeded))
            };
            let result = if i % 2 == 0 { f.registry.cancel_run(&id, "x").map(|_| ()) } else { f.registry.set_paused(&id, true, "x").map(|_| ()) };
            finisher.join().unwrap();
            let events = drain(&mut rx);
            let log_at = events.iter().position(|e| is_root_log(e, " by x"));
            let finished_at = events.iter().position(|e| matches!(e, RunEvent::Run { run } if run.status.is_terminal()));
            match result {
                Ok(()) => assert!(log_at.unwrap() < finished_at.unwrap(), "run {id}: control logged after the run finished"),
                Err(_) => assert!(log_at.is_none(), "run {id}: refused control still logged"),
            }
            if i % 2 == 1 {
                assert_eq!(h.state.lock().unwrap().paused, result.is_ok(), "run {id}: paused flag out of step with the result");
            }
        }
    }

    #[test]
    fn active_runs_filters_by_project_worktree_and_status() {
        let f = fixture("active");
        add_run(&f, "a", Some("p"), Some("w/1"));
        add_run(&f, "b", Some("p"), Some("w/2"));
        add_run(&f, "c", Some("q"), Some("w/1"));
        let done = add_run(&f, "d", Some("p"), Some("w/1"));
        done.update_run(|r| r.status = RunStatus::Succeeded);
        assert_eq!(f.registry.active_runs("p", "w/1"), vec!["a".to_string()]);
        assert!(f.registry.active_runs("p", "").is_empty());
    }

    #[test]
    fn one_persister_writes_interleaved_runs_completely_and_in_order() {
        let f = fixture("persist");
        let a = add_run(&f, "ra", None, None);
        let b = add_run(&f, "rb", None, None);
        let say = |h: &Arc<RunHandle>, exec: &str, text: String| h.log(exec, LogBody::System { text });
        for i in 0..30 {
            say(&a, "n#1", format!("a{i}"));
            say(&b, "n#1", format!("b{i}"));
            a.update_run(|r| r.label = Some(format!("a-label-{i}")));
            b.update_run(|r| r.label = Some(format!("b-label-{i}")));
            say(&a, "m#1", format!("am{i}"));
        }
        f.registry.persister().flush();
        let store = f.registry.store.clone();
        let texts = |run: &str, exec: &str| -> Vec<String> {
            store.read_log(run, exec).into_iter().map(|e| match e.body { LogBody::System { text } => text, _ => String::new() }).collect()
        };
        let seq = |p: &str, n: usize| (0..n).map(|i| format!("{p}{i}")).collect::<Vec<_>>();
        assert_eq!(texts("ra", "n#1"), seq("a", 30));
        assert_eq!(texts("rb", "n#1"), seq("b", 30));
        assert_eq!(texts("ra", "m#1"), seq("am", 30));
        assert!(texts("rb", "m#1").is_empty());
        // The snapshots are the latest state of each run.
        let runs = store.load_runs();
        let label = |id: &str| runs.iter().find(|r| r.id == id).and_then(|r| r.label.clone());
        assert_eq!(label("ra").as_deref(), Some("a-label-29"));
        assert_eq!(label("rb").as_deref(), Some("b-label-29"));
    }
    #[test]
    fn active_for_project_lists_only_that_projects_running_runs() {
        let f = fixture("active-project");
        add_run(&f, "a", Some("p"), None);
        add_run(&f, "b", Some("p"), Some("w/1"));
        add_run(&f, "c", Some("q"), None);
        let done = add_run(&f, "d", Some("p"), None);
        done.update_run(|r| r.status = RunStatus::Succeeded);
        let ids: Vec<String> = f.registry.active_for_project("p").into_iter().map(|r| r.id).collect();
        assert_eq!(ids, vec!["b".to_string(), "a".to_string()], "newest first");
        assert!(f.registry.active_for_project("nope").is_empty());
    }

    #[test]
    fn children_are_indexed_by_parent_run_oldest_first() {
        let f = fixture("children");
        add_run(&f, "top", Some("p"), None);
        let child = |id: &str, parent: &str| {
            let mut run = new_run(id, Some("p"), None);
            run.parent = Some(RunParent { run_id: parent.into(), exec_id: "dev#1".into(), depth: 1, chain: vec!["feature".into()] });
            let (global, _) = broadcast::channel(16);
            f.registry.insert(RunHandle::new(run, f.registry.persister(), global));
        };
        child("c1", "top");
        child("c2", "top");
        child("g1", "c1");
        assert_eq!(f.registry.children("top"), ["c1", "c2"]);
        assert_eq!(f.registry.children("c1"), ["g1"]);
        assert!(f.registry.children("c2").is_empty());
        let summaries = f.registry.child_summaries("top");
        assert_eq!(summaries.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["c1", "c2"]);
        assert_eq!(summaries[0].parent.as_ref().map(|p| p.run_id.as_str()), Some("top"));
        // Inserting a handle again doesn't list it twice.
        let again = f.registry.find("c1").unwrap();
        f.registry.insert(again);
        assert_eq!(f.registry.children("top"), ["c1", "c2"]);
    }
}

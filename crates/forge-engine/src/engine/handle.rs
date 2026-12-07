//! The handle an agent or task node runs with: its sink into the run, the run context and node outcomes.

use super::*;

/// Handle given to executors/runtimes to report on one execution.
#[derive(Clone)]
pub struct ExecSink {
    pub(super) run: Arc<RunHandle>,
    pub(super) exec_id: String,
}

/// The concurrency limits of a run's nodes.
pub(super) struct Slots {
    pub(super) agent: Arc<Semaphore>,
    pub(super) task: Arc<Semaphore>,
}

/// What a run's nodes work with: the run's handle and the engine's collaborators they use.
pub(super) struct RunCtx {
    pub(super) run: Arc<RunHandle>,
    /// The worktree id the run belongs to, `""` for the main workspace (fixed at launch).
    pub(super) worktree: String,
    pub(super) sessions: Arc<ExecSessions>,
    pub(super) slots: Slots,
    pub(super) projects: Arc<ProjectStore>,
    pub(super) knowledge: Arc<crate::knowledge::Knowledge>,
    pub(super) questions: Arc<QuestionStore>,
    pub(super) store: Store,
    pub(super) events: Arc<Events>,
    /// The agent runtimes by name (shared with the engine, which can register more).
    pub(super) runtimes: Arc<RwLock<HashMap<String, Arc<dyn AgentRuntime>>>>,
    pub(super) workspace: PathBuf,
    /// Library the run resolves components from (project-aware).
    pub(super) library: Arc<FileLibrary>,
    /// Env vars every node gets (worktree runs: `FORGE_WORKTREE*` and the project's `worktree_env`).
    pub(super) extra_env: Vec<(String, String)>,
    /// `FORGE_INSIGHTS_PROJECTS` of the run's tasks: the projects its scope allows (see `insights::scope`).
    pub(super) insights_projects: String,
    /// The model advisor (docs/design/self-improvement.md section 7).
    pub(super) advisor: Arc<crate::advisor::Advisor>,
    /// Starts and controls the child runs of sub-pipeline nodes.
    pub(super) children: Arc<dyn ChildRuns>,
    /// Human reviews: the store, policies and deciding.
    pub(super) reviews: Arc<ReviewHost>,
    /// Poked when a node starts or stops waiting only for a human, so `drive_run` checks
    /// whether the run is parked.
    pub(super) park_check: Arc<tokio::sync::Notify>,
    /// The Forge-wide usage hold (docs/design/usage-limits.md).
    pub(super) usage_hold: Arc<crate::usage_hold::UsageHold>,
    /// App instances: an agent's are stopped when its session ends (docs/screenshots.md).
    pub(super) apps: Arc<crate::app_instances::AppInstances>,
    /// Bumped when an execution of the run starts or stops waiting for the usage hold (node
    /// timeouts leave that time out).
    pub(super) usage_changed: tokio::sync::watch::Sender<u64>,
}

#[derive(Debug, Clone)]
pub(super) struct Outcome {
    pub(super) status: ExecStatus,
    pub(super) outputs: Value,
    pub(super) error: Option<String>,
    /// The activation never reported (its task panicked or was aborted).
    pub(super) lost: bool,
}

impl ExecSink {
    pub fn exec_id(&self) -> &str {
        &self.exec_id
    }
    pub fn log(&self, body: LogBody) {
        self.run.log(&self.exec_id, body);
    }
    pub fn system(&self, text: impl Into<String>) {
        self.log(LogBody::System { text: text.into() });
    }
    pub fn raw(&self, line: &str) {
        let _ = self.run.persist.send(Persist::Raw(self.exec_id.clone(), line.to_string()));
    }
    pub fn update_agent(&self, f: impl FnOnce(&mut AgentInfo)) {
        self.run.update_exec(&self.exec_id, |e| f(e.agent.get_or_insert_with(AgentInfo::default)));
    }
    /// Record that this execution waited since `since` for `kind` (waits under a millisecond aren't recorded).
    pub fn add_wait(&self, kind: crate::model::WaitKind, since: std::time::Instant) {
        let ms = since.elapsed().as_millis() as u64;
        if ms > 0 {
            self.run.update_exec(&self.exec_id, |e| e.add_wait(kind, ms));
        }
    }
    pub fn update_task(&self, f: impl FnOnce(&mut TaskInfo)) {
        self.run.update_exec(&self.exec_id, |e| f(e.task.get_or_insert_with(TaskInfo::default)));
    }
}

impl AgentSink for ExecSink {
    fn log(&self, body: LogBody) {
        ExecSink::log(self, body)
    }
    fn raw(&self, line: &str) {
        ExecSink::raw(self, line)
    }
    fn update_agent_with(&self, f: &mut dyn FnMut(&mut AgentInfo)) {
        ExecSink::update_agent(self, f);
    }
}

impl RunCtx {
    pub(super) fn sink(&self, exec_id: &str) -> ExecSink {
        ExecSink { run: self.run.clone(), exec_id: exec_id.to_string() }
    }
}

impl Outcome {
    pub(super) fn ok(outputs: Value) -> Self {
        Outcome { status: ExecStatus::Succeeded, outputs, error: None, lost: false }
    }
    pub(super) fn failed(outputs: Value, error: impl Into<String>) -> Self {
        Outcome { status: ExecStatus::Failed, outputs, error: Some(error.into()), lost: false }
    }
    pub(super) fn cancelled() -> Self {
        Outcome { status: ExecStatus::Cancelled, outputs: Value::Null, error: None, lost: false }
    }
    /// A failed activation that never reported an outcome.
    pub(super) fn lost(error: impl Into<String>) -> Self {
        Outcome { status: ExecStatus::Failed, outputs: Value::Null, error: Some(error.into()), lost: true }
    }
}

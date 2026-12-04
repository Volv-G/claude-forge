//! The handle an agent or task node runs with: its sink into the run, the run context and node outcomes.

use super::*;

/// Handle given to executors/runtimes to report on one execution.
#[derive(Clone)]
pub struct ExecSink {
    pub(super) run: Arc<RunHandle>,
    pub(super) exec_id: String,
}

pub(super) struct RunCtx {
    pub(super) inner: Arc<Inner>,
    pub(super) run: Arc<RunHandle>,
    pub(super) workspace: PathBuf,
    /// Library the run resolves components from (project-aware).
    pub(super) library: Arc<FileLibrary>,
    /// Env vars every node gets (worktree runs: `FORGE_WORKTREE*` and the project's `worktree_env`).
    pub(super) extra_env: Vec<(String, String)>,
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
        self.run.update_exec(&self.exec_id, |e| f(e.agent.get_or_insert_with(AgentInfo::default)));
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

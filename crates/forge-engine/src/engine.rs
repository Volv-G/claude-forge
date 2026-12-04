//! The engine: owns runs, executes their graphs, and exposes control/observe APIs.

use crate::events::{Actor, EventSource, EventSourceKind, Events, ForgeEvent};
use crate::library::FileLibrary;
use crate::worktrees::{Housekeeping, MergeReport, Removed, WorktreeInfo};
use crate::projects::{Project, ProjectStore, WorkerDefaults, Worktree};
use crate::questions::{self, NewQuestion, Pending, Question, QuestionError, QuestionStore};
use crate::model::*;
use crate::process;
use crate::runtime::claude_code::ClaudeCodeRuntime;
use crate::runtime::{AgentError, AgentIo, AgentRequest, AgentRuntime, AgentSink};
use crate::exec_sessions::ExecSessions;
use crate::run_registry::{ExecControl, Persist, RunHandle, RunRegistry};
pub use crate::run_questions::QuestionView;
pub use crate::error::{anyhow_not_found, EngineError};
pub(crate) use crate::error::invalid;
pub use crate::run_registry::{ExecIdentity, GlobalEvent};
use crate::run_questions::RunQuestions;
use crate::store::Store;
use crate::turn::{TurnCtx, TurnState, TurnStatus, Verdict, MAX_RETRIES};
use anyhow::Result;
use chrono::Utc;
use forge_pipeline::expr::truthy;
use forge_pipeline::graph::{resolve_node, InputDef, InputSource, NodeImpl, ResolvedNode};
use forge_pipeline::template::render_str;
use forge_pipeline::validate::{is_blocking, validate_component, ComponentLibrary, Diagnostic};
use forge_pipeline::wire::{parse_wire, resolve_path, WireRef, PIPELINE};
use forge_pipeline::{parse_component, AgentImpl, ComponentSpec, NodeKind, OutputSpec, TaskImpl, ValueType};
use futures::future::BoxFuture;
use futures::FutureExt;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc, Semaphore};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

// ---------------------------------------------------------------------------
// Configuration & public API types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub data_dir: PathBuf,
    pub pipeline_dirs: Vec<PathBuf>,
    pub component_dirs: Vec<PathBuf>,
    pub claude_bin: Option<PathBuf>,
    /// Maximum agent sessions running at once (across all runs).
    pub max_parallel_agents: usize,
    /// Maximum deterministic tasks running at once (across all runs).
    pub max_parallel_tasks: usize,
    /// Remove `ANTHROPIC_API_KEY` from agent environments so the Claude Code
    /// CLI uses its own login (e.g. a Claude subscription) instead.
    pub strip_api_key: bool,
    pub default_workspace: PathBuf,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StartRunRequest {
    /// Name of a pipeline in the library.
    #[serde(default)]
    pub pipeline: Option<String>,
    /// Inline pipeline (YAML or JSON text).
    #[serde(default)]
    pub yaml: Option<String>,
    #[serde(default)]
    pub arguments: Map<String, Value>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    /// Project to run in: its pipelines resolve first, its workspace is the
    /// default, and `worker:` agent nodes use its workers.
    #[serde(default)]
    pub project: Option<String>,
    /// Worktree (`<worker>/<name>`) of the project to run in: it becomes the run's workspace.
    #[serde(default)]
    pub worktree: Option<String>,
    /// Who started the run. Set by the server from the authenticated user,
    /// never taken from the request body.
    #[serde(skip)]
    pub created_by: Option<String>,
    /// `user` (default) or `prime`. Set by the server, never from the body.
    #[serde(skip)]
    pub origin: Option<String>,
    /// The trigger starting this run. Set by the trigger system, never from the body.
    #[serde(skip)]
    pub trigger: Option<crate::events::TriggerCause>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ValidationResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spec: Option<ComponentSpec>,
    /// Resolved nodes/ports/wires for rendering (absent if a node can't be resolved).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graph: Option<forge_pipeline::view::GraphView>,
    pub diagnostics: Vec<Diagnostic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ---------------------------------------------------------------------------
// Engine
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

struct Inner {
    config: EngineConfig,
    store: Store,
    library: Arc<FileLibrary>,
    runtimes: RwLock<HashMap<String, Arc<dyn AgentRuntime>>>,
    registry: Arc<RunRegistry>,
    worktrees: crate::worktrees::WorktreeManager,
    run_questions: Arc<RunQuestions>,
    sessions: ExecSessions,
    agent_slots: Arc<Semaphore>,
    task_slots: Arc<Semaphore>,
    projects: Arc<ProjectStore>,
    global: broadcast::Sender<GlobalEvent>,
    questions: Arc<QuestionStore>,
    knowledge: Arc<crate::knowledge::Knowledge>,
    events: Arc<crate::events::Events>,
}

/// Pipelines shipped inside the binary, `(name, yaml)`: the knowledge pipelines and the
/// worker loops. The library only gets this list; it doesn't know what is in it.
pub const BUILTIN_PIPELINES: &[(&str, &str)] = &[
    (crate::knowledge::INVESTIGATE_PIPELINE_NAME, crate::knowledge::INVESTIGATE_PIPELINE),
    (crate::knowledge::CONSOLIDATE_PIPELINE_NAME, crate::knowledge::CONSOLIDATE_PIPELINE),
    ("dev-loop", include_str!("pipelines/dev-loop.yaml")),
    ("design-loop", include_str!("pipelines/design-loop.yaml")),
];

impl Engine {
    pub fn new(config: EngineConfig) -> Result<Self> {
        let store = Store::new(&config.data_dir)?;
        // Only a template: every use takes a fresh copy, so files are read again per use.
        let library = Arc::new(FileLibrary::new(config.pipeline_dirs.clone(), config.component_dirs.clone(), BUILTIN_PIPELINES));
        let mut runtimes: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
        match ClaudeCodeRuntime::detect(config.claude_bin.clone()) {
            Some(bin) => {
                tracing::info!("claude-code runtime: {}", bin.display());
                runtimes.insert("claude-code".into(), Arc::new(ClaudeCodeRuntime::new(bin, config.strip_api_key)));
            }
            None => tracing::warn!("Claude Code binary not found; agent nodes will fail (set --claude-bin or FORGE_CLAUDE_BIN)"),
        }
        let projects = Arc::new(ProjectStore::open(&config.data_dir)?);
        let (global, _) = broadcast::channel(4096);
        let questions = QuestionStore::new(projects.clone(), &config.data_dir);
        let events = crate::events::Events::new(projects.clone());
        let knowledge = crate::knowledge::Knowledge::new(&config.data_dir, projects.clone());
        {
            // The user's answer to "Approve global note …?" decides the note.
            let k = knowledge.clone();
            questions.add_observer(Arc::new(move |q| {
                let (k, q) = (k.clone(), q.clone());
                crate::knowledge::run_blocking(move || k.on_question(&q));
            }));
        }
        let registry = Arc::new(RunRegistry::new(store.clone()));
        let worktrees = crate::worktrees::WorktreeManager::new(projects.clone(), config.data_dir.clone(), registry.clone());
        let run_questions = RunQuestions::install(questions.clone(), projects.clone(), registry.clone(), events.clone());
        let inner = Arc::new(Inner {
            events,
            knowledge,
            projects,
            global,
            questions,
            agent_slots: Arc::new(Semaphore::new(config.max_parallel_agents.max(1))),
            task_slots: Arc::new(Semaphore::new(config.max_parallel_tasks.max(1))),
            config,
            store,
            library,
            runtimes: RwLock::new(runtimes),
            worktrees,
            registry,
            run_questions,
            sessions: ExecSessions::default(),
        });
        let engine = Engine { inner };
        engine.load_existing_runs();
        Ok(engine)
    }

    // -- ask a human -------------------------------------------------------

    pub fn questions(&self) -> &Arc<QuestionStore> {
        &self.inner.questions
    }

    /// The knowledge base (see docs/knowledge.md).
    pub fn knowledge(&self) -> &Arc<crate::knowledge::Knowledge> {
        &self.inner.knowledge
    }

    /// Who an execution of a run is: its project, worker (if it runs as one) and
    /// worktree. `NotFound` if the run or execution is unknown.
    pub fn exec_identity(&self, run_id: &str, exec_id: &str) -> Result<ExecIdentity, EngineError> {
        self.inner.registry.exec_identity(run_id, exec_id)
    }

    /// Add (or replace) an agent runtime, e.g. a fake one in tests.
    pub fn register_runtime(&self, name: &str, runtime: Arc<dyn AgentRuntime>) {
        self.inner.runtimes.write().unwrap().insert(name.to_string(), runtime);
    }

    /// The `end_turn` tool of an agent execution: validate and record what its turn
    /// amounts to (see docs/turns.md). The execution's session ends normally afterwards.
    pub fn end_turn_exec(&self, run_id: &str, exec_id: &str, args: &Value) -> Result<crate::turn::TurnStatus, EngineError> {
        self.inner.sessions.end_turn(&self.inner.registry, &self.inner.questions, run_id, exec_id, args)
    }

    /// The event bus (see docs/events.md).
    pub fn events(&self) -> &Arc<crate::events::Events> {
        &self.inner.events
    }

    /// Base URL (loopback) agents use to reach Forge's MCP endpoints.
    pub fn set_mcp_base(&self, base: String) {
        self.inner.sessions.set_mcp_base(base);
    }

    /// A new bearer token for an execution's `forge-human` MCP endpoint (valid until
    /// the agent session ends).
    pub fn issue_exec_token(&self, run_id: &str, exec_id: &str) -> String {
        self.inner.sessions.issue_token(run_id, exec_id)
    }

    /// (run id, execution id) a per-execution MCP token belongs to.
    pub fn resolve_exec_token(&self, presented: &str) -> Option<(String, String)> {
        self.inner.sessions.resolve_token(presented)
    }

    /// Prime of a project asks the user.
    pub fn ask_human_prime(&self, project: &str, n: &NewQuestion) -> Result<(Question, Option<Pending>), QuestionError> {
        self.inner.run_questions.ask_prime(project, n)
    }

    /// The overseer asks the user (never triaged).
    pub fn ask_human_overseer(&self, n: &NewQuestion) -> Result<(Question, Option<Pending>), QuestionError> {
        self.inner.run_questions.ask_overseer(n)
    }

    /// An agent node of a run asks the user.
    pub fn ask_human_exec(&self, run_id: &str, exec_id: &str, n: &NewQuestion) -> Result<(Question, Option<Pending>), QuestionError> {
        self.inner.run_questions.ask_exec(run_id, exec_id, n)
    }

    /// The scope (project id, or `run:<id>`) a run's questions are stored under.
    pub fn run_question_scope(&self, run_id: &str) -> Result<String, EngineError> {
        self.inner.run_questions.run_scope(run_id)
    }

    /// Questions of a scope with whether their asker is still there; a project's
    /// scope restricted to one run if `run_id` is given.
    pub fn question_views(&self, scope: &str, run_id: Option<&str>) -> Vec<QuestionView> {
        self.inner.run_questions.views(scope, run_id)
    }

    fn load_existing_runs(&self) {
        let mut runs = self.inner.store.load_runs();
        runs.reverse(); // oldest first so the index map stays chronological
        for mut run in runs {
            if run.status == RunStatus::Running {
                let now = Utc::now();
                run.status = RunStatus::Failed;
                run.error = Some("interrupted: the server stopped while this run was in progress".into());
                run.ended_at = Some(now);
                for e in run.executions.values_mut() {
                    if !e.status.is_terminal() {
                        e.status = ExecStatus::Cancelled;
                        e.ended_at = Some(now);
                        e.awaiting_human = false;
                        if let Some(a) = e.agent.as_mut() {
                            a.accepts_input = false;
                            a.pid = None;
                            if a.last_turn.as_ref().is_some_and(|t| t.status == crate::turn::TurnState::Running) {
                                let mut t = a.last_turn.clone().unwrap();
                                t.status = crate::turn::TurnState::Interrupted;
                                t.ended_at = Some(now);
                                t.summary = "interrupted by a server restart or crash".into();
                                a.last_turn = Some(t.clone());
                                if let (Some(project), Some(worker)) = (run.project_id.as_deref(), a.worker.as_deref()) {
                                    self.inner.projects.interrupt_worker_turn(project, worker, run.worktree.as_deref().unwrap_or_default(), t);
                                }
                            }
                        }
                    }
                }
                let _ = self.inner.store.save_run(&run);
            }
            let handle = RunHandle::new(run, self.inner.store.clone(), self.inner.global.clone());
            self.inner.registry.insert(handle);
        }
    }

    pub fn config(&self) -> &EngineConfig {
        &self.inner.config
    }

    /// Worktrees of a project (optionally one worker's). A read: it only prunes
    /// stale git metadata (never work); deleting leftovers is [Self::worktree_housekeeping]'s job.
    pub fn list_worktrees(&self, project: &str, worker: Option<&str>) -> Result<Vec<WorktreeInfo>, EngineError> {
        self.inner.worktrees.list_worktrees(project, worker)
    }

    /// Worktrees with their (briefly cached) git status, without housekeeping.
    pub fn worktree_infos(&self, project: &str, worker: Option<&str>) -> Result<Vec<WorktreeInfo>, EngineError> {
        self.inner.worktrees.worktree_infos(project, worker)
    }

    pub fn create_worktree(&self, project: &str, worker: &str, name: &str, base: Option<&str>) -> Result<WorktreeInfo, EngineError> {
        self.inner.worktrees.create_worktree(project, worker, name, base)
    }

    /// Like [Self::create_worktree], and sets the labels of the worker's new instance there.
    pub fn create_worktree_labeled(&self, project: &str, worker: &str, name: &str, base: Option<&str>, labels: &[String]) -> Result<WorktreeInfo, EngineError> {
        self.inner.worktrees.create_worktree_labeled(project, worker, name, base, labels)
    }

    /// Rebase the worktree's branch onto its base, fast-forward the base, then
    /// (unless `keep`) remove the worktree, its branch and the workers' sessions in it.
    pub fn merge_worktree(&self, project: &str, id: &str, keep: bool) -> Result<MergeReport, EngineError> {
        self.inner.worktrees.merge_worktree(project, id, keep)
    }

    /// Abandon (or clean up) a worktree: delete its directory, its branch
    /// (unless `delete_branch` is false) and the workers' sessions in it.
    pub fn remove_worktree(&self, project: &str, id: &str, delete_branch: bool, force: bool) -> Result<Removed, EngineError> {
        self.inner.worktrees.remove_worktree(project, id, delete_branch, force)
    }

    /// Where NEW worktrees of `p` go (`<worker>/<name>` below it). Only used at creation:
    /// every other operation uses the path recorded in the registry.
    pub fn new_worktree_root(&self, p: &Project) -> PathBuf {
        self.inner.worktrees.new_worktree_root(p)
    }

    /// Validate a `worktrees_dir` value for `project`; `""` clears the setting (`Ok(None)`).
    /// The folder must be absolute, outside the workspace, not be (or contain) the data dir,
    pub fn validate_worktrees_dir(&self, project: &str, dir: &str) -> std::result::Result<Option<String>, String> {
        self.inner.worktrees.validate_worktrees_dir(project, dir)
    }

    /// Folders a cleanup must never touch (see [crate::worktree_cleanup::protected_paths]).
    pub fn cleanup_protected(&self, p: &Project) -> Vec<PathBuf> {
        self.inner.worktrees.cleanup_protected(p)
    }

    /// Check `worktree_cleanup` templates of `project` against its data/workspace/profile folders.
    pub fn validate_worktree_cleanup(&self, project: &str, templates: &[String]) -> std::result::Result<(), String> {
        self.inner.worktrees.validate_worktree_cleanup(project, templates)
    }

    /// Fix stale state; never deletes unmerged work (that is only reported).
    pub fn worktree_housekeeping(&self, project: &str) -> Result<Housekeeping, EngineError> {
        self.inner.worktrees.worktree_housekeeping(project)
    }

    /// Housekeeping for one project unless it ran within the last 10 minutes (any caller).
    pub fn worktree_sweep(&self, project: &str) -> Option<Housekeeping> {
        self.inner.worktrees.worktree_sweep(project)
    }

    /// Rate-limited housekeeping for every project (the periodic background sweep).
    pub fn worktree_sweep_all(&self) {
        self.inner.worktrees.worktree_sweep_all()
    }

    /// Housekeeping for every project (run at server start).
    pub fn worktree_housekeeping_all(&self) {
        self.inner.worktrees.worktree_housekeeping_all()
    }

    #[cfg(test)]
    pub(crate) fn worktree_manager(&self) -> &crate::worktrees::WorktreeManager {
        &self.inner.worktrees
    }

    /// The shared library (the configured directories and the built-in pipelines), read afresh.
    pub fn library(&self) -> FileLibrary {
        self.inner.library.as_ref().clone()
    }

    pub fn projects(&self) -> &Arc<ProjectStore> {
        &self.inner.projects
    }

    /// Feed of run/execution updates across all runs.
    pub fn subscribe_global(&self) -> broadcast::Receiver<GlobalEvent> {
        self.inner.global.subscribe()
    }

    pub fn agent_runtime(&self, name: &str) -> Option<Arc<dyn AgentRuntime>> {
        self.inner.runtimes.read().unwrap().get(name).cloned()
    }

    /// The library as seen from a project: its own pipelines first.
    pub fn project_library(&self, project: &str) -> FileLibrary {
        let mut pipeline_dirs = vec![self.inner.projects.pipelines_dir(project)];
        pipeline_dirs.extend(self.inner.config.pipeline_dirs.iter().cloned());
        FileLibrary::new(pipeline_dirs, self.inner.config.component_dirs.clone(), BUILTIN_PIPELINES)
    }

    /// Only the project's own pipelines.
    pub fn project_pipelines(&self, project: &str) -> FileLibrary {
        FileLibrary::new(vec![self.inner.projects.pipelines_dir(project)], self.inner.config.component_dirs.clone(), &[])
    }

    /// Validate pipeline text as it would be validated inside `project`.
    pub fn validate_in_project(&self, project: Option<&str>, text: &str) -> ValidationResult {
        let library = match project {
            Some(p) => Arc::new(self.project_library(p)),
            None => Arc::new(self.library()),
        };
        match parse_component(text) {
            Ok(spec) => {
                let diagnostics = validate_component(&spec, library.as_ref());
                ValidationResult { graph: forge_pipeline::view::graph_view(&spec, library.as_ref()).ok(), spec: Some(spec), diagnostics, error: None }
            }
            Err(e) => ValidationResult { spec: None, graph: None, diagnostics: vec![], error: Some(e) },
        }
    }

    pub fn agent_runtime_description(&self) -> Option<String> {
        self.inner.runtimes.read().unwrap().get("claude-code").map(|r| r.describe())
    }

    pub fn validate_text(&self, text: &str) -> ValidationResult {
        self.validate_in_project(None, text)
    }

    pub fn list_runs(&self) -> Vec<RunSummary> {
        self.inner.registry.list_runs()
    }

    /// What a worker is doing and has done, per instance (busy first); see [`crate::activity::worker_activity`].
    pub fn worker_activity(
        &self,
        project: &str,
        worker: &str,
        worktree: Option<&str>,
        limit: usize,
    ) -> Result<(crate::projects::Worker, Vec<crate::activity::InstanceActivity>), EngineError> {
        crate::activity::worker_activity(&self.inner.projects, &self.inner.registry, project, worker, worktree, limit)
    }

    pub fn get_run(&self, run_id: &str) -> Result<Run, EngineError> {
        self.inner.registry.get_run(run_id)
    }

    /// A consistent snapshot plus a receiver for every later event.
    pub fn subscribe(&self, run_id: &str) -> Result<(Run, u64, broadcast::Receiver<EventEnvelope>), EngineError> {
        self.inner.registry.subscribe(run_id)
    }

    pub fn read_log(&self, run_id: &str, exec_id: &str) -> Result<Vec<LogEntry>, EngineError> {
        self.inner.registry.read_log(run_id, exec_id)
    }

    pub fn cancel_run(&self, run_id: &str, actor: &str) -> Result<RunSummary, EngineError> {
        self.inner.registry.cancel_run(run_id, actor)
    }

    pub fn set_paused(&self, run_id: &str, paused: bool, actor: &str) -> Result<RunSummary, EngineError> {
        self.inner.registry.set_paused(run_id, paused, actor)
    }

    pub fn cancel_execution(&self, run_id: &str, exec_id: &str, actor: &str) -> Result<(), EngineError> {
        self.inner.registry.cancel_execution(run_id, exec_id, actor)
    }

    pub fn send_message(&self, run_id: &str, exec_id: &str, text: String, actor: &str) -> Result<(), EngineError> {
        self.inner.registry.send_message(run_id, exec_id, text, actor)
    }

    pub fn start_run(&self, req: StartRunRequest) -> Result<Run, EngineError> {
        let mut plan = self.plan_run(&req)?;
        // Held until the run is registered as active, so remove/merge of this worktree can't slip in between.
        let wt_lock = req.worktree.as_deref().map(str::trim).filter(|s| !s.is_empty()).zip(plan.project.as_ref()).map(|(id, p)| self.inner.worktrees.lock(&p.id, id));
        let _wt_guard = wt_lock.as_ref().map(|l| l.lock().unwrap_or_else(|e| e.into_inner()));
        if _wt_guard.is_some() {
            // Look the project and worktree up again now that nobody can change them.
            plan.project = plan.project.as_ref().and_then(|p| self.inner.projects.get(&p.id)).or(plan.project);
            (plan.worktree, plan.workspace) = self.resolve_placement(&req, plan.project.as_ref())?;
        }
        Ok(self.launch(plan))
    }

    /// Everything that decides whether and how a run starts: project policy, pipeline
    /// resolution and validation, argument coercion, worktree and workspace. Starts nothing.
    pub fn plan_run(&self, req: &StartRunRequest) -> Result<RunPlan, EngineError> {
        let project = match req.project.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => Some(self.inner.projects.get(id).ok_or_else(|| EngineError::NotFound(format!("project `{id}` not found")))?),
            None => None,
        };
        if let Some(p) = project.as_ref().filter(|p| p.archived_at.is_some()) {
            return Err(EngineError::Conflict(format!("project `{}` is archived; restore it to start runs", p.id)));
        }
        if let Some(p) = project.as_ref().filter(|p| p.paused_at.is_some()) {
            return Err(EngineError::Conflict(format!("project `{}` is paused; resume it to start runs", p.id)));
        }
        let library: Arc<FileLibrary> = match &project {
            Some(p) => Arc::new(self.project_library(&p.id)),
            None => Arc::new(self.library()),
        };
        let (pipeline_name, spec) = match (&req.pipeline, &req.yaml) {
            (Some(name), None) => {
                let detail = library
                    .pipeline(name)
                    .ok_or_else(|| EngineError::NotFound(format!("pipeline `{name}` not found")))?;
                let spec = detail.spec.ok_or_else(|| EngineError::Invalid {
                    message: format!("pipeline `{name}` failed to parse"),
                    diagnostics: detail.diagnostics.clone(),
                })?;
                (name.clone(), spec)
            }
            (None, Some(text)) => {
                let spec = parse_component(text).map_err(invalid)?;
                (spec.name.clone().unwrap_or_else(|| "inline".into()), spec)
            }
            _ => return Err(invalid("give exactly one of `pipeline` or `yaml`")),
        };

        let diagnostics = validate_component(&spec, library.as_ref());
        if diagnostics.iter().any(is_blocking) {
            return Err(EngineError::Invalid { message: "pipeline is invalid".into(), diagnostics });
        }
        if project.is_none() && uses_workers(&spec, library.as_ref()) {
            return Err(invalid("`worker:` agent nodes only work in a project run (pass `project`)"));
        }

        // Arguments: defaults, then provided values; check required inputs.
        let mut arguments = Map::new();
        for input in &spec.body.inputs {
            if let Some(d) = &input.default {
                arguments.insert(input.name.clone(), d.clone());
            }
        }
        for (k, v) in &req.arguments {
            if !spec.body.inputs.iter().any(|i| &i.name == k) {
                return Err(invalid(format!("pipeline has no input `{k}`")));
            }
            arguments.insert(k.clone(), coerce(v.clone(), spec.body.inputs.iter().find(|i| &i.name == k).map(|i| i.ty)));
        }
        crate::knowledge::check_run_preconditions(&pipeline_name, req.yaml.is_some(), &arguments, project.as_ref()).map_err(invalid)?;
        let missing: Vec<&str> = spec
            .body
            .inputs
            .iter()
            .filter(|i| !i.optional && !arguments.contains_key(&i.name))
            .map(|i| i.name.as_str())
            .collect();
        if !missing.is_empty() {
            return Err(invalid(format!("missing required input(s): {}", missing.join(", "))));
        }

        let (worktree, workspace) = self.resolve_placement(req, project.as_ref())?;
        Ok(RunPlan {
            project,
            library,
            pipeline_name,
            spec,
            arguments,
            worktree,
            workspace,
            label: req.label.clone().filter(|l| !l.trim().is_empty()),
            created_by: req.created_by.clone(),
            origin: req.origin.clone().unwrap_or_else(|| "user".into()),
            trigger: req.trigger.clone(),
        })
    }

    /// The worktree a request asks for (with its environment) and the directory the run works in.
    fn resolve_placement(&self, req: &StartRunRequest, project: Option<&Project>) -> Result<(Option<(Worktree, Vec<(String, String)>)>, PathBuf), EngineError> {
        let worktree = match req.worktree.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            None => None,
            Some(id) => {
                let p = project.ok_or_else(|| invalid("`worktree` needs a project run (pass `project`)"))?;
                if req.workspace.as_deref().is_some_and(|w| !w.trim().is_empty()) {
                    return Err(invalid("give either `worktree` or `workspace`, not both"));
                }
                let wt = p.worktrees.get(id).ok_or_else(|| EngineError::NotFound(format!("worktree `{id}` not found in project `{}`", p.id)))?;
                let env = crate::worktrees::run_env(p, wt).map_err(invalid)?;
                Some((wt.clone(), env))
            }
        };
        let workspace = match req.workspace.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            _ if worktree.is_some() => PathBuf::from(&worktree.as_ref().unwrap().0.path),
            Some(w) => PathBuf::from(w),
            None => match project {
                Some(p) => PathBuf::from(&p.workspace),
                None => self.inner.config.default_workspace.clone(),
            },
        };
        if !workspace.is_dir() {
            return Err(invalid(format!("workspace `{}` is not a directory", workspace.display())));
        }
        Ok((worktree, dunce_canonicalize(&workspace)))
    }

    /// Build, register and spawn a planned run (needs a tokio runtime).
    pub fn launch(&self, plan: RunPlan) -> Run {
        let RunPlan { project, library, pipeline_name, spec, arguments, worktree, workspace, label, created_by, origin, trigger } = plan;
        let id = format!("{}-{:04x}", Utc::now().format("%Y%m%d-%H%M%S"), rand::random::<u16>());
        let mut root = Execution::new(ROOT_EXECUTION_ID.into(), None, ROOT_EXECUTION_ID.into(), pipeline_name.clone(), ExecKind::Pipeline);
        root.status = ExecStatus::Running;
        root.started_at = Some(Utc::now());
        root.inputs = Value::Object(arguments.clone());
        root.description = spec.description.clone();
        let mut executions = IndexMap::new();
        executions.insert(root.id.clone(), root);
        let run = Run {
            id: id.clone(),
            pipeline_name,
            label,
            created_by,
            project_id: project.as_ref().map(|p| p.id.clone()),
            origin: Some(origin),
            worktree: worktree.as_ref().map(|(w, _)| w.id()),
            trigger,
            spec: spec.clone(),
            graph: forge_pipeline::view::graph_view(&spec, library.as_ref()).ok(),
            arguments: Value::Object(arguments.clone()),
            workspace: workspace.display().to_string(),
            status: RunStatus::Running,
            paused: false,
            created_at: Utc::now(),
            ended_at: None,
            error: None,
            outputs: Value::Null,
            executions,
        };
        let handle = RunHandle::new(run.clone(), self.inner.store.clone(), self.inner.global.clone());
        handle.persist_snapshot();
        let _ = self.inner.global.send(GlobalEvent::Run(run.summary()));
        self.inner.registry.insert(handle.clone());

        let extra_env = worktree.map(|(_, env)| env).unwrap_or_default();
        let ctx = Arc::new(RunCtx { inner: self.inner.clone(), run: handle.clone(), workspace, library, extra_env });
        tokio::spawn(drive_run(ctx, spec, Value::Object(arguments)));
        run
    }
}

/// A run that passed every check and is ready to [`Engine::launch`].
pub struct RunPlan {
    project: Option<Project>,
    library: Arc<FileLibrary>,
    pipeline_name: String,
    spec: ComponentSpec,
    arguments: Map<String, Value>,
    worktree: Option<(Worktree, Vec<(String, String)>)>,
    workspace: PathBuf,
    label: Option<String>,
    created_by: Option<String>,
    origin: String,
    trigger: Option<crate::events::TriggerCause>,
}

fn dunce_canonicalize(p: &Path) -> PathBuf {
    // Strip the `\\?\` verbatim prefix Windows adds; tools choke on it.
    crate::util::paths::clean_verbatim(std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))
}

/// Light coercion of user-provided argument values toward the declared type
/// (forms send strings).
fn coerce(v: Value, ty: Option<ValueType>) -> Value {
    match (ty, &v) {
        (Some(ValueType::Number | ValueType::Integer), Value::String(s)) => {
            s.trim().parse::<i64>().map(Value::from).or_else(|_| s.trim().parse::<f64>().map(Value::from)).unwrap_or(v)
        }
        (Some(ValueType::Boolean), Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Value::Bool(true),
            "false" | "0" | "no" | "" => Value::Bool(false),
            _ => v,
        },
        (Some(ValueType::Object | ValueType::Array), Value::String(s)) => serde_json::from_str(s).unwrap_or(v),
        _ => v,
    }
}

/// Handle given to executors/runtimes to report on one execution.
#[derive(Clone)]
pub struct ExecSink {
    run: Arc<RunHandle>,
    exec_id: String,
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

// ---------------------------------------------------------------------------
// Execution
// ---------------------------------------------------------------------------

struct RunCtx {
    inner: Arc<Inner>,
    run: Arc<RunHandle>,
    workspace: PathBuf,
    /// Library the run resolves components from (project-aware).
    library: Arc<FileLibrary>,
    /// Env vars every node gets (worktree runs: `FORGE_WORKTREE*` and the project's `worktree_env`).
    extra_env: Vec<(String, String)>,
}

impl RunCtx {
    fn sink(&self, exec_id: &str) -> ExecSink {
        ExecSink { run: self.run.clone(), exec_id: exec_id.to_string() }
    }
}

#[derive(Debug, Clone)]
struct Outcome {
    status: ExecStatus,
    outputs: Value,
    error: Option<String>,
}

impl Outcome {
    fn ok(outputs: Value) -> Self {
        Outcome { status: ExecStatus::Succeeded, outputs, error: None }
    }
    fn failed(outputs: Value, error: impl Into<String>) -> Self {
        Outcome { status: ExecStatus::Failed, outputs, error: Some(error.into()) }
    }
    fn cancelled() -> Self {
        Outcome { status: ExecStatus::Cancelled, outputs: Value::Null, error: None }
    }
}

fn set_path(scope: &mut Value, key: &str, v: Value) {
    if !scope.is_object() {
        *scope = json!({});
    }
    scope.as_object_mut().unwrap().insert(key.to_string(), v);
}


/// Truthiness for `enabled` inputs and `if` primaries (`"false"`, `"0"`, `"no"`
/// and empty text are falsy, as outputs often come from shell scripts).
fn is_truthy(v: Option<&Value>) -> bool {
    match v {
        None => false,
        Some(Value::String(s)) => {
            let t = s.trim().to_ascii_lowercase();
            !(t.is_empty() || matches!(t.as_str(), "false" | "0" | "no" | "null"))
        }
        Some(v) => truthy(v),
    }
}

// ---------------------------------------------------------------------------
// Graph scheduler (graph model v2, see docs/graph-model.md)
// ---------------------------------------------------------------------------

/// Provenance of a value: for every `any` node it descends from, that
/// activation's `count` (its wave).
type Stamp = BTreeMap<String, u32>;

fn merge_stamp(into: &mut Stamp, from: &Stamp) {
    for (k, c) in from {
        let e = into.entry(k.clone()).or_insert(0);
        *e = (*e).max(*c);
    }
}

/// The latest value of one output.
#[derive(Clone)]
struct Val {
    /// `None` = skipped.
    v: Option<Value>,
    stamp: Stamp,
    /// Bumped each time the producing node completes (or is skipped).
    seq: u64,
}

struct NodeRt {
    rn: Arc<ResolvedNode>,
    /// Nodes this node has wires from.
    upstream: Vec<String>,
    /// The `exhausted` output of this `any` node is wired somewhere.
    exhausted_wired: bool,
    /// Executions created so far (the activation counter).
    activations: u32,
    /// Times an `any` node fired (its `count`).
    firings: u32,
    /// Per input: the newest value version already consumed.
    consumed: HashMap<String, u64>,
    /// Per `any` node: the newest wave already consumed.
    consumed_stamp: Stamp,
    running: bool,
    run_stamp: Stamp,
    /// The running activation: its id and cancel token (to supersede it), and whether
    /// it was superseded by a newer round of an `any` node.
    run_exec: String,
    run_cancel: Option<CancellationToken>,
    superseded: bool,
    /// Stamp of the last skip, so the same skip isn't recorded again.
    last_skip: Option<Stamp>,
    /// An `any` node's current outputs are all skipped.
    out_skipped: bool,
    /// Every node upstream of this one (transitively), itself excluded.
    ancestors: Vec<String>,
}

enum Src {
    Const(Value),
    Missing,
    Skipped(u64, Stamp),
    Value(Value, u64, Stamp),
}

enum Step {
    Idle,
    /// Ready, but held back because the run is paused.
    Held,
    /// Advance the consumed marks only (skipped arrivals at an `any` node).
    Consume { consumed: HashMap<String, u64> },
    Skip { reason: String, stamp: Stamp, consumed: HashMap<String, u64> },
    /// An `any` node whose inputs are all skipped: skipped too, unless something upstream may still deliver.
    SkipAny { reason: String, stamp: Stamp, consumed: HashMap<String, u64> },
    Run { inputs: Map<String, Value>, stamp: Stamp, consumed: HashMap<String, u64> },
    Fire { source: String, value: Value, stamp: Stamp, consumed: HashMap<String, u64> },
    Exhaust { stamp: Stamp, consumed: HashMap<String, u64> },
}

struct Sched {
    nodes: IndexMap<String, NodeRt>,
    vals: HashMap<(String, String), Val>,
    seq: u64,
    /// Canonical processing order: topological over the graph without feedback edges, ties by id.
    order: Vec<String>,
    /// Output values of the pipeline: name -> wire (or literal).
    output_values: IndexMap<String, Value>,
}

impl Sched {
    fn build(lib: &dyn ComponentLibrary, spec: &ComponentSpec, arguments: &Value) -> Result<Sched, String> {
        let (nodes, output_values) = spec.as_graph()?;
        let mut rts: IndexMap<String, NodeRt> = IndexMap::new();
        for (id, node) in &nodes {
            let rn = resolve_node(node, lib).map_err(|e| format!("node `{id}`: {e}"))?;
            let mut upstream: Vec<String> = Vec::new();
            for i in &rn.inputs {
                if let InputSource::Wire(w) = &i.source {
                    if !w.is_pipeline() && !upstream.contains(&w.node) {
                        upstream.push(w.node.clone());
                    }
                }
            }
            rts.insert(
                id.clone(),
                NodeRt {
                    rn: Arc::new(rn),
                    upstream,
                    exhausted_wired: false,
                    activations: 0,
                    firings: 0,
                    consumed: HashMap::new(),
                    consumed_stamp: Stamp::new(),
                    running: false,
                    run_stamp: Stamp::new(),
                    run_exec: String::new(),
                    run_cancel: None,
                    superseded: false,
                    last_skip: None,
                    out_skipped: false,
                    ancestors: Vec::new(),
                },
            );
        }
        let mut exhausted: Vec<String> = Vec::new();
        for n in rts.values() {
            for i in &n.rn.inputs {
                if let InputSource::Wire(w) = &i.source {
                    if w.output == "exhausted" {
                        exhausted.push(w.node.clone());
                    }
                }
            }
        }
        for v in output_values.values() {
            if let Some(w) = v.as_str().and_then(|s| parse_wire(s).ok()) {
                if w.output == "exhausted" {
                    exhausted.push(w.node);
                }
            }
        }
        for id in exhausted {
            if let Some(n) = rts.get_mut(&id) {
                n.exhausted_wired = true;
            }
        }
        let mut vals = HashMap::new();
        for input in &spec.body.inputs {
            let v = arguments.get(&input.name).cloned().unwrap_or(Value::Null);
            vals.insert((PIPELINE.to_string(), input.name.clone()), Val { v: Some(v), stamp: Stamp::new(), seq: 1 });
        }
        let order = canonical_order(&rts);
        let ids: Vec<String> = rts.keys().cloned().collect();
        for id in &ids {
            let mut seen: BTreeSet<String> = BTreeSet::new();
            let mut stack: Vec<String> = rts[id].upstream.clone();
            while let Some(u) = stack.pop() {
                if u != *id && rts.contains_key(&u) && seen.insert(u.clone()) {
                    stack.extend(rts[&u].upstream.iter().cloned());
                }
            }
            rts.get_mut(id).unwrap().ancestors = seen.into_iter().collect();
        }
        Ok(Sched { nodes: rts, vals, seq: 1, order, output_values })
    }

    fn src(&self, def: &InputDef) -> Src {
        match &def.source {
            InputSource::Literal(v) => Src::Const(v.clone()),
            InputSource::Unwired => Src::Const(if def.name == "enabled" { json!(true) } else { def.default.clone().unwrap_or(Value::Null) }),
            InputSource::Wire(w) => match self.vals.get(&(w.node.clone(), w.output.clone())) {
                None => Src::Missing,
                Some(val) => match &val.v {
                    None => Src::Skipped(val.seq, val.stamp.clone()),
                    Some(v) => Src::Value(resolve_path(v, &w.path), val.seq, val.stamp.clone()),
                },
            },
        }
    }

    /// The current wave (firing count) of an `any` node.
    fn cur(&self, any: &str) -> u32 {
        self.nodes.get(any).map(|n| n.firings).unwrap_or(0)
    }

    /// A value from an older round of some `any` node than that node is in now.
    fn stale(&self, stamp: &Stamp) -> bool {
        stamp.iter().any(|(a, c)| *c < self.cur(a))
    }

    /// Decide what (if anything) a node should do now. Planning only reads the
    /// state (a snapshot of this round); `pending` holds the nodes already known
    /// to act in this round, which a node never runs ahead of.
    fn plan(&self, id: &str, paused: bool, pending: &HashSet<String>) -> Step {
        let n = &self.nodes[id];
        if n.running {
            return Step::Idle;
        }
        if n.rn.kind == NodeKind::Any {
            return self.plan_any(id);
        }
        let mut inputs = Map::new();
        let mut consumed = HashMap::new();
        let mut stamps: Vec<Stamp> = Vec::new();
        let mut fresh = false;
        let mut missing = false;
        let mut skip: Option<String> = None;
        // Stamps of the inputs that cause a skip (they must belong to the current round).
        let mut skip_stamps: Vec<Stamp> = Vec::new();
        for def in &n.rn.inputs {
            let default = def.default.clone().unwrap_or(Value::Null);
            match self.src(def) {
                Src::Const(v) => {
                    if def.name == "enabled" && !is_truthy(Some(&v)) {
                        skip.get_or_insert_with(|| "`enabled` is false".into());
                    }
                    inputs.insert(def.name.clone(), coerce(v, Some(def.ty)));
                }
                Src::Missing => {
                    if def.required {
                        missing = true;
                    } else {
                        inputs.insert(def.name.clone(), default);
                    }
                }
                Src::Skipped(seq, st) => {
                    fresh |= seq > n.consumed.get(&def.name).copied().unwrap_or(0);
                    consumed.insert(def.name.clone(), seq);
                    stamps.push(st.clone());
                    if def.required {
                        skip.get_or_insert_with(|| format!("input `{}` is wired to a skipped output", def.name));
                        skip_stamps.push(st);
                    } else {
                        inputs.insert(def.name.clone(), default);
                    }
                }
                Src::Value(v, seq, st) => {
                    fresh |= seq > n.consumed.get(&def.name).copied().unwrap_or(0);
                    consumed.insert(def.name.clone(), seq);
                    if def.name == "enabled" && !is_truthy(Some(&v)) {
                        skip.get_or_insert_with(|| "`enabled` is false".into());
                        skip_stamps.push(st.clone());
                    }
                    stamps.push(st);
                    inputs.insert(def.name.clone(), coerce(v, Some(def.ty)));
                }
            }
        }
        // A node with nothing wired in (only constants) runs once, at the start.
        if !n.rn.inputs.iter().any(|d| matches!(d.source, InputSource::Wire(_))) {
            fresh = n.activations == 0;
        }
        if !fresh {
            return Step::Idle;
        }
        if let Some(reason) = skip {
            // A skipped required input skips the node at once, even if another required
            // input is still missing or from another round: unless a newer round of an
            // `any` node it descends from exists (then wait for that round's value).
            if skip_stamps.iter().any(|s| self.stale(s)) {
                return Step::Idle;
            }
            let mut stamp = Stamp::new();
            stamps.iter().for_each(|s| merge_stamp(&mut stamp, s));
            if n.last_skip.as_ref() == Some(&stamp) {
                return Step::Consume { consumed };
            }
            return Step::Skip { reason, stamp, consumed };
        }
        if missing {
            return Step::Idle;
        }
        // Never run ahead of a direct upstream node that is running or about to act.
        if n.upstream.iter().any(|u| self.nodes.get(u).is_some_and(|x| x.running) || pending.contains(u)) {
            return Step::Idle;
        }
        // Waves: every input that descends from an `any` node must carry the same
        // count for it, which is the current one: never an older round.
        let mut counts: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
        for st in &stamps {
            for (k, c) in st {
                counts.entry(k.clone()).or_default().insert(*c);
            }
        }
        let mut stamp = Stamp::new();
        for (k, set) in &counts {
            if set.len() > 1 {
                return Step::Idle;
            }
            let c = *set.iter().next().unwrap();
            if c < self.cur(k) || c < n.consumed_stamp.get(k).copied().unwrap_or(0) {
                return Step::Idle;
            }
            stamp.insert(k.clone(), c);
        }
        if paused {
            return Step::Held;
        }
        Step::Run { inputs, stamp, consumed }
    }

    fn plan_any(&self, id: &str) -> Step {
        let n = &self.nodes[id];
        let max = match &n.rn.imp {
            NodeImpl::Any(a) => a.max_activations,
            _ => 0,
        };
        let mut skip_enabled: Option<String> = None;
        // Everything seen (to consume) vs. only arrivals to drop/ignore.
        let mut consumed: HashMap<String, u64> = HashMap::new();
        let mut seen: HashMap<String, u64> = HashMap::new();
        let mut best: Option<(u64, String, Value, Stamp)> = None;
        let mut skipped_stamp = Stamp::new();
        let (mut all_skipped, mut any_wire) = (true, false);
        for def in &n.rn.inputs {
            if def.name == "enabled" {
                match self.src(def) {
                    Src::Const(v) | Src::Value(v, ..) => {
                        if !is_truthy(Some(&v)) {
                            skip_enabled = Some("`enabled` is false".into());
                        }
                    }
                    Src::Skipped(..) => skip_enabled = Some("`enabled` is wired to a skipped output".into()),
                    Src::Missing => {
                        if def.required {
                            return Step::Idle;
                        }
                    }
                }
                continue;
            }
            if !matches!(def.source, InputSource::Wire(_)) {
                continue;
            }
            any_wire = true;
            let done = n.consumed.get(&def.name).copied().unwrap_or(0);
            match self.src(def) {
                Src::Const(_) => {}
                Src::Missing => all_skipped = false,
                Src::Skipped(seq, st) => {
                    seen.insert(def.name.clone(), seq);
                    merge_stamp(&mut skipped_stamp, &st);
                    if seq > done {
                        consumed.insert(def.name.clone(), seq);
                    }
                }
                Src::Value(v, seq, st) => {
                    all_skipped = false;
                    if seq > done {
                        // An arrival from an older round of this very node is dropped: it
                        // neither fires the node nor uses an activation slot.
                        if st.get(id).is_some_and(|c| *c < n.firings) {
                            consumed.insert(def.name.clone(), seq);
                        } else if best.as_ref().is_none_or(|b| seq < b.0) {
                            best = Some((seq, def.name.clone(), v, st));
                        }
                    }
                }
            }
        }
        if let Some((seq, name, value, stamp)) = best {
            consumed.insert(name.clone(), seq);
            if let Some(reason) = skip_enabled {
                return Step::Skip { reason, stamp, consumed };
            }
            if n.firings >= max {
                return Step::Exhaust { stamp, consumed };
            }
            return Step::Fire { source: name, value, stamp, consumed };
        }
        // Skipped only when no input can deliver any more: every input has been
        // skipped and (checked by the scheduler) nothing upstream is running or ready.
        if all_skipped && any_wire && !n.out_skipped {
            return Step::SkipAny { reason: "every input was skipped".into(), stamp: skipped_stamp, consumed: seen };
        }
        if !consumed.is_empty() {
            return Step::Consume { consumed };
        }
        Step::Idle
    }

    /// Is anything upstream of this `any` node running or about to act?
    fn ancestors_busy(&self, id: &str, pending: &HashSet<String>) -> bool {
        self.nodes[id].ancestors.iter().any(|a| self.nodes[a].running || pending.contains(a))
    }

    /// Start an activation of a node.
    fn begin(&mut self, ctx: &RunCtx, id: &str, stamp: Stamp, consumed: HashMap<String, u64>, token: CancellationToken) -> (String, Arc<ResolvedNode>) {
        self.take(id, consumed, &stamp);
        let n = self.nodes.get_mut(id).unwrap();
        n.activations += 1;
        n.running = true;
        n.run_stamp = stamp;
        n.run_cancel = Some(token);
        n.superseded = false;
        n.last_skip = None;
        let (activation, rn) = (n.activations, n.rn.clone());
        let exec = self.new_exec(id, activation);
        let exec_id = exec.id.clone();
        self.nodes.get_mut(id).unwrap().run_exec = exec_id.clone();
        ctx.run.insert_exec(exec);
        (exec_id, rn)
    }

    /// An `any` node just fired round `count`: activations still running on an
    /// older round of it are obsolete. Cancel them (they end `superseded`).
    fn supersede(&mut self, any: &str, count: u32) -> Vec<String> {
        let mut out = Vec::new();
        for (id, n) in self.nodes.iter_mut() {
            if n.running && n.run_stamp.get(any).is_some_and(|c| *c < count) {
                n.superseded = true;
                if let Some(t) = &n.run_cancel {
                    t.cancel();
                }
                out.push(format!("{} ({id})", n.run_exec));
            }
        }
        out
    }

    /// Cancel everything in flight (a guard tripped).
    fn cancel_all(&self) {
        for n in self.nodes.values().filter(|n| n.running) {
            if let Some(t) = &n.run_cancel {
                t.cancel();
            }
        }
    }

    /// A superseded activation ended: discard its outputs.
    fn discard(&mut self, id: &str) {
        let n = self.nodes.get_mut(id).unwrap();
        n.running = false;
        n.superseded = false;
        n.run_cancel = None;
    }

    /// Nothing is ready or running. Nodes that never ran and still wait for a
    /// required input nobody produced are skipped ("inputs never arrived"), so
    /// normal skip propagation resolves everything downstream. Returns whether
    /// anything changed.
    fn resolve_unarrived(&mut self, ctx: &RunCtx) -> bool {
        let mut changed = false;
        for id in self.order.clone() {
            let n = &self.nodes[&id];
            if n.running || n.activations > 0 {
                continue;
            }
            let wired: Vec<&InputDef> = n.rn.inputs.iter().filter(|d| matches!(d.source, InputSource::Wire(_))).collect();
            if !wired.iter().any(|d| d.required && matches!(self.src(d), Src::Missing)) {
                continue;
            }
            let mut stamp = Stamp::new();
            for d in &wired {
                if let Src::Value(_, _, st) | Src::Skipped(_, st) = self.src(d) {
                    merge_stamp(&mut stamp, &st);
                }
            }
            self.skip(ctx, &id, Some("inputs never arrived".into()), stamp, HashMap::new());
            changed = true;
        }
        changed
    }

    fn new_exec(&self, id: &str, activation: u32) -> Execution {
        let n = &self.nodes[id];
        let mut e = Execution::new(
            format!("{id}#{activation}"),
            Some(ROOT_EXECUTION_ID.to_string()),
            id.to_string(),
            n.rn.display_name.clone().unwrap_or_else(|| id.to_string()),
            ExecKind::from(n.rn.kind),
        );
        e.activation = activation;
        e.component = n.rn.component.clone();
        e.description = n.rn.description.clone();
        e.depends_on = n.upstream.clone();
        e.max_attempts = n.rn.retries + 1;
        if let NodeImpl::Agent(a) = &n.rn.imp {
            e.agent = Some(AgentInfo { runtime: a.runtime.clone().unwrap_or_else(|| "claude-code".into()), ..Default::default() });
        }
        e
    }

    /// Record the outputs of an activation: `values` maps output name -> value
    /// (absent = skipped).
    fn publish(&mut self, id: &str, mut values: HashMap<String, Value>, stamp: &Stamp) {
        self.seq += 1;
        let seq = self.seq;
        let names: Vec<String> = self.nodes[id].rn.outputs.iter().map(|o| o.name.clone()).collect();
        for name in names {
            let v = values.remove(&name);
            self.vals.insert((id.to_string(), name), Val { v, stamp: stamp.clone(), seq });
        }
    }

    /// Update only some outputs (the others keep their latest values).
    fn publish_only(&mut self, id: &str, values: HashMap<String, Value>, stamp: &Stamp) {
        self.seq += 1;
        let seq = self.seq;
        for (name, v) in values {
            self.vals.insert((id.to_string(), name), Val { v: Some(v), stamp: stamp.clone(), seq });
        }
    }

    fn take(&mut self, id: &str, consumed: HashMap<String, u64>, stamp: &Stamp) {
        let n = self.nodes.get_mut(id).unwrap();
        n.consumed.extend(consumed);
        merge_stamp(&mut n.consumed_stamp, stamp);
    }

    fn skip(&mut self, ctx: &RunCtx, id: &str, reason: Option<String>, stamp: Stamp, consumed: HashMap<String, u64>) {
        self.take(id, consumed, &stamp);
        let n = self.nodes.get_mut(id).unwrap();
        n.activations += 1;
        n.out_skipped = true;
        n.last_skip = Some(stamp.clone());
        let activation = n.activations;
        let mut e = self.new_exec(id, activation);
        e.status = ExecStatus::Skipped;
        e.skip_reason = reason;
        e.ended_at = Some(Utc::now());
        e.outputs = json!({"enabled": false});
        ctx.run.insert_exec(e);
        self.publish(id, HashMap::from([("enabled".to_string(), json!(false))]), &stamp);
    }

    /// An `any` node fires. Returns the error if the activation failed (guard).
    fn fire(&mut self, ctx: &RunCtx, id: &str, step: Step) -> Option<String> {
        match step {
            Step::Fire { source, value, mut stamp, consumed } => {
                self.take(id, consumed, &stamp);
                let n = self.nodes.get_mut(id).unwrap();
                n.activations += 1;
                n.firings += 1;
                n.out_skipped = false;
                let (activation, count) = (n.activations, n.firings);
                stamp.insert(id.to_string(), count);
                let outputs = json!({"value": value, "source": source, "count": count, "enabled": true});
                let mut e = self.new_exec(id, activation);
                e.status = ExecStatus::Succeeded;
                e.inputs = json!({ source.clone(): value.clone() });
                e.outputs = outputs.clone();
                e.started_at = Some(Utc::now());
                e.ended_at = Some(Utc::now());
                ctx.run.insert_exec(e);
                let values = HashMap::from([
                    ("value".to_string(), value),
                    ("source".to_string(), json!(source)),
                    ("count".to_string(), json!(count)),
                    ("enabled".to_string(), json!(true)),
                ]);
                self.publish(id, values, &stamp);
                None
            }
            Step::Exhaust { stamp, consumed } => {
                self.take(id, consumed, &stamp);
                let n = self.nodes.get_mut(id).unwrap();
                n.activations += 1;
                n.out_skipped = !n.exhausted_wired;
                let (activation, wired) = (n.activations, n.exhausted_wired);
                let max = match &n.rn.imp {
                    NodeImpl::Any(a) => a.max_activations,
                    _ => 0,
                };
                let mut e = self.new_exec(id, activation);
                e.started_at = Some(Utc::now());
                e.ended_at = Some(Utc::now());
                if wired {
                    e.status = ExecStatus::Succeeded;
                    e.outputs = json!({"exhausted": true, "enabled": true});
                    ctx.run.insert_exec(e);
                    let values = HashMap::from([("exhausted".to_string(), json!(true)), ("enabled".to_string(), json!(true))]);
                    self.publish_only(id, values, &stamp);
                    None
                } else {
                    e.status = ExecStatus::Failed;
                    let error = format!("`{id}` received an input after its {max} allowed activation(s) (max_activations); wire its `exhausted` output to handle this");
                    e.error = Some(error.clone());
                    e.outputs = json!({"enabled": false});
                    let exec_id = e.id.clone();
                    ctx.run.insert_exec(e);
                    self.publish(id, HashMap::from([("enabled".to_string(), json!(false))]), &stamp);
                    Some(format!("{exec_id}: {error}"))
                }
            }
            _ => None,
        }
    }

    /// An activation finished: publish its outputs.
    fn complete(&mut self, id: &str, outcome: &Outcome) {
        let stamp = {
            let n = self.nodes.get_mut(id).unwrap();
            n.running = false;
            n.run_stamp.clone()
        };
        let mut values: HashMap<String, Value> = HashMap::new();
        if outcome.status == ExecStatus::Succeeded {
            let map = outcome.outputs.as_object().cloned().unwrap_or_default();
            let rn = self.nodes[id].rn.clone();
            let negative = rn.kind == NodeKind::If && {
                let primary = rn.declared_outputs.first().map(|o| o.name.as_str()).unwrap_or("");
                !is_truthy(map.get(primary))
            };
            for o in &rn.outputs {
                let name = o.name.as_str();
                let declared = rn.declared_outputs.iter().any(|d| d.name == name);
                match name {
                    "enabled" => {
                        values.insert("enabled".into(), json!(true));
                    }
                    "negative" if rn.kind == NodeKind::If => {
                        if negative {
                            values.insert("negative".into(), json!(true));
                        }
                    }
                    _ if declared && negative => {}
                    _ => {
                        values.insert(name.to_string(), map.get(name).cloned().unwrap_or(Value::Null));
                    }
                }
            }
        } else {
            values.insert("enabled".into(), json!(false));
        }
        self.publish(id, values, &stamp);
    }

    fn read_wire(&self, w: &WireRef) -> Value {
        match self.vals.get(&(w.node.clone(), w.output.clone())) {
            Some(Val { v: Some(v), .. }) => resolve_path(v, &w.path),
            _ => Value::Null,
        }
    }

    fn outputs(&self) -> (Value, Option<String>) {
        let mut out = Map::new();
        for (k, v) in &self.output_values {
            match v {
                Value::String(s) => match parse_wire(s) {
                    Ok(w) => {
                        out.insert(k.clone(), self.read_wire(&w));
                    }
                    Err(e) => return (Value::Object(out), Some(format!("output `{k}`: {e}"))),
                },
                other => {
                    out.insert(k.clone(), other.clone());
                }
            }
        }
        (Value::Object(out), None)
    }
}

/// Canonical processing order: topological over the graph without feedback
/// edges (edges into an `any` node from its own cycle), ties broken by id, so
/// scheduling never depends on the order the nodes are declared in.
fn canonical_order(rts: &IndexMap<String, NodeRt>) -> Vec<String> {
    let mut succ: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (id, n) in rts {
        for u in &n.upstream {
            if rts.contains_key(u) {
                succ.entry(u.as_str()).or_default().insert(id.as_str());
            }
        }
    }
    let reaches = |from: &str, to: &str| -> bool {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut stack = vec![from];
        while let Some(x) = stack.pop() {
            if x == to {
                return true;
            }
            if seen.insert(x) {
                stack.extend(succ.get(x).into_iter().flatten().copied());
            }
        }
        false
    };
    let mut indeg: BTreeMap<&str, usize> = rts.keys().map(|k| (k.as_str(), 0)).collect();
    let mut fwd: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (id, n) in rts {
        for u in &n.upstream {
            if !rts.contains_key(u) {
                continue;
            }
            let feedback = n.rn.kind == NodeKind::Any && reaches(id, u);
            if !feedback {
                *indeg.get_mut(id.as_str()).unwrap() += 1;
                fwd.entry(u.as_str()).or_default().push(id.as_str());
            }
        }
    }
    let mut ready: BTreeSet<&str> = indeg.iter().filter(|(_, d)| **d == 0).map(|(k, _)| *k).collect();
    let mut order: Vec<String> = Vec::new();
    while let Some(x) = ready.iter().next().copied() {
        ready.remove(x);
        order.push(x.to_string());
        for y in fwd.get(x).into_iter().flatten() {
            let d = indeg.get_mut(y).unwrap();
            *d -= 1;
            if *d == 0 {
                ready.insert(y);
            }
        }
    }
    // Defensive: validation rejects cycles without an `any` node.
    let mut rest: Vec<String> = rts.keys().filter(|k| !order.contains(k)).cloned().collect();
    rest.sort();
    order.extend(rest);
    order
}

/// Why a spawned node task ended without reporting an outcome.
fn lost_activation(e: &tokio::task::JoinError) -> String {
    if e.is_panic() {
        "executor task panicked".into()
    } else {
        "executor task was aborted".into()
    }
}

async fn drive_run(ctx: Arc<RunCtx>, spec: ComponentSpec, arguments: Value) {
    let cancel = ctx.run.cancel.clone();
    let mut sched = match Sched::build(ctx.library.as_ref(), &spec, &arguments) {
        Ok(s) => s,
        Err(e) => {
            ctx.sink(ROOT_EXECUTION_ID).system(format!("invalid graph: {e}"));
            return finish_run(&ctx, ExecStatus::Failed, Value::Null, Some(e));
        }
    };
    let order = sched.order.clone();
    let mut joinset: JoinSet<(String, Outcome)> = JoinSet::new();
    // Which node each spawned task runs, so a lost task (abort/panic) is attributed.
    let mut task_nodes: HashMap<tokio::task::Id, String> = HashMap::new();
    let mut paused_rx = ctx.run.paused_tx.subscribe();
    let (mut failed, mut cancelled, mut halted) = (false, false, false);
    let mut guard_error: Option<String> = None;

    loop {
        let paused = *paused_rx.borrow_and_update();
        let mut held = false;
        // Each round plans every node against the same snapshot, in a canonical
        // (topological, then by id) order independent of how the YAML is ordered,
        // then applies the steps in that order.
        while !cancel.is_cancelled() && !halted {
            let mut pending: HashSet<String> = HashSet::new();
            let mut steps: Vec<(String, Step)> = Vec::with_capacity(order.len());
            for id in &order {
                let step = sched.plan(id, paused, &pending);
                if !matches!(step, Step::Idle | Step::Consume { .. }) {
                    pending.insert(id.clone());
                }
                steps.push((id.clone(), step));
            }
            held = steps.iter().any(|(_, s)| matches!(s, Step::Held));
            let mut progressed = false;
            for (id, step) in steps {
                if halted {
                    break;
                }
                match step {
                    Step::Idle | Step::Held => {}
                    Step::Consume { consumed } => {
                        sched.nodes.get_mut(&id).unwrap().consumed.extend(consumed);
                        progressed = true;
                    }
                    Step::SkipAny { reason, stamp, consumed } => {
                        if sched.ancestors_busy(&id, &pending) {
                            continue;
                        }
                        sched.skip(&ctx, &id, Some(reason), stamp, consumed);
                        progressed = true;
                    }
                    Step::Skip { reason, stamp, consumed } => {
                        sched.skip(&ctx, &id, Some(reason), stamp, consumed);
                        progressed = true;
                    }
                    step @ (Step::Fire { .. } | Step::Exhaust { .. }) => {
                        let fired = matches!(step, Step::Fire { .. });
                        if let Some(e) = sched.fire(&ctx, &id, step) {
                            failed = true;
                            halted = true;
                            guard_error.get_or_insert(e);
                            // Stop scheduling: cancel what is in flight and fail promptly.
                            sched.cancel_all();
                        } else if fired {
                            let count = sched.nodes[&id].firings;
                            for victim in sched.supersede(&id, count) {
                                ctx.sink(ROOT_EXECUTION_ID).system(format!("{victim} superseded: `{id}` started round {count}"));
                            }
                        }
                        progressed = true;
                    }
                    Step::Run { inputs, stamp, consumed } => {
                        // Planned before an `any` fired earlier in this round: obsolete.
                        if sched.stale(&stamp) {
                            continue;
                        }
                        let token = cancel.child_token();
                        let (exec_id, rn) = sched.begin(&ctx, &id, stamp, consumed, token.clone());
                        let fut = exec_node(ctx.clone(), exec_id, rn, inputs, token);
                        let id2 = id.clone();
                        let handle = joinset.spawn(async move {
                            let out = AssertUnwindSafe(fut)
                                .catch_unwind()
                                .await
                                .unwrap_or_else(|_| Outcome::failed(Value::Null, "internal error: executor panicked"));
                            (id2, out)
                        });
                        task_nodes.insert(handle.id(), id.clone());
                        progressed = true;
                    }
                }
            }
            if !progressed {
                break;
            }
        }

        if joinset.is_empty() {
            if cancel.is_cancelled() || halted {
                break;
            }
            if held {
                // Paused with work waiting: wait for resume (or cancel).
                tokio::select! {
                    _ = paused_rx.changed() => {}
                    _ = cancel.cancelled() => {}
                }
                continue;
            }
            // Nothing is ready or running: resolve nodes that can never run.
            if sched.resolve_unarrived(&ctx) {
                continue;
            }
            break;
        }

        tokio::select! {
            Some(res) = joinset.join_next_with_id() => {
                let (node, outcome) = match res {
                    Ok((tid, (node, outcome))) => {
                        task_nodes.remove(&tid);
                        (node, outcome)
                    }
                    // The task was aborted or panicked outside the executor's own guard:
                    // the activation is lost; mark it failed rather than leaving it running.
                    Err(e) => match task_nodes.remove(&e.id()) {
                        Some(node) => (node, Outcome::failed(Value::Null, lost_activation(&e))),
                        None => continue,
                    },
                };
                let (exec_id, superseded) = {
                    let n = &sched.nodes[&node];
                    (n.run_exec.clone(), n.superseded)
                };
                if superseded && !halted {
                    // Cancelled because a newer round started: not a failure, outputs discarded.
                    ctx.run.update_exec(&exec_id, |e| {
                        e.status = ExecStatus::Superseded;
                        e.error = None;
                        e.skip_reason = Some("superseded: a newer round started".into());
                        e.ended_at.get_or_insert_with(Utc::now);
                    });
                    sched.discard(&node);
                } else {
                    if outcome.status == ExecStatus::Failed && outcome.outputs.is_null() && outcome.error.as_deref().is_some_and(|m| m.starts_with("executor ") || m.starts_with("internal error")) {
                        // Make sure a lost activation shows its failure.
                        let err = outcome.error.clone();
                        ctx.run.update_exec(&exec_id, |e| {
                            if !e.status.is_terminal() {
                                e.status = ExecStatus::Failed;
                                e.error = err;
                                e.ended_at = Some(Utc::now());
                            }
                        });
                    }
                    match outcome.status {
                        ExecStatus::Failed => failed = true,
                        ExecStatus::Cancelled => cancelled = true,
                        _ => {}
                    }
                    sched.complete(&node, &outcome);
                }
            }
            _ = paused_rx.changed() => {}
            _ = cancel.cancelled(), if !cancel.is_cancelled() => {}
        }
    }

    let (outputs, out_err) = sched.outputs();
    let status = if failed || out_err.is_some() {
        ExecStatus::Failed
    } else if cancelled || cancel.is_cancelled() {
        ExecStatus::Cancelled
    } else {
        ExecStatus::Succeeded
    };
    let error = out_err.or(guard_error);
    finish_run(&ctx, status, outputs, error);
}

fn finish_run(ctx: &RunCtx, status: ExecStatus, outputs: Value, out_err: Option<String>) {
    let now = Utc::now();
    ctx.run.update_exec(ROOT_EXECUTION_ID, |e| {
        e.status = status;
        e.outputs = outputs.clone();
        e.ended_at = Some(now);
        e.error = out_err.clone();
    });
    ctx.run.update_run(|r| {
        r.status = match status {
            ExecStatus::Succeeded => RunStatus::Succeeded,
            ExecStatus::Cancelled => RunStatus::Cancelled,
            _ => RunStatus::Failed,
        };
        r.outputs = outputs;
        r.ended_at = Some(now);
        r.paused = false;
        if r.status == RunStatus::Failed {
            r.error = out_err.or_else(|| {
                let failed: Vec<String> = r
                    .executions
                    .values()
                    .filter(|e| e.status == ExecStatus::Failed && matches!(e.kind, ExecKind::Task | ExecKind::Agent | ExecKind::If | ExecKind::Any))
                    .map(|e| e.id.clone())
                    .collect();
                Some(if failed.is_empty() { "run failed".into() } else { format!("failed: {}", failed.join(", ")) })
            });
        }
    });
    let run = ctx.run.state.lock().unwrap().clone();
    emit_run_finished(&ctx.inner.events, &run);
}

/// `run.finished` / `run.failed` / `run.cancelled` for a run of a project.
fn emit_run_finished(events: &Events, run: &crate::model::Run) {
    use crate::model::RunStatus;
    let Some(project) = run.project_id.as_deref() else { return };
    let (ty, status) = match run.status {
        RunStatus::Succeeded => ("run.finished", "succeeded"),
        RunStatus::Failed => ("run.failed", "failed"),
        RunStatus::Cancelled => ("run.cancelled", "cancelled"),
        RunStatus::Running => return,
    };
    let outputs = if run.outputs.is_null() {
        Value::Null
    } else {
        let s = run.outputs.to_string();
        if s.len() <= 2000 { run.outputs.clone() } else { Value::String(crate::events::clip(&s, 2000)) }
    };
    let data = json!({
        "run_id": run.id, "pipeline": run.pipeline_name, "label": run.label, "status": status,
        "outputs": outputs, "worktree": run.worktree, "origin": run.origin, "error": run.error,
    });
    events.emit(
        ForgeEvent::new(project, EventSource::new(EventSourceKind::Run, Some(run.id.clone())), ty, data)
            .with_actor(Actor::system())
            .with_cause(run.trigger.clone()),
    );
}

/// Execute one activation of a node (with retries and timeout) and record its result.
async fn exec_node(ctx: Arc<RunCtx>, exec_id: String, rn: Arc<ResolvedNode>, inputs: Map<String, Value>, cancel: CancellationToken) -> Outcome {
    let sink = ctx.sink(&exec_id);
    let finish = |outcome: Outcome| {
        let now = Utc::now();
        ctx.run.update_exec(&exec_id, |e| {
            e.status = outcome.status;
            if !outcome.outputs.is_null() {
                let mut outs = outcome.outputs.clone();
                if let (Some(m), true) = (outs.as_object_mut(), outcome.status == ExecStatus::Succeeded) {
                    m.insert("enabled".into(), json!(true));
                    // An `if` node whose primary output is falsy: declared outputs are
                    // skipped and `negative` carries true.
                    if rn.kind == NodeKind::If {
                        let primary = rn.declared_outputs.first().map(|o| o.name.clone()).unwrap_or_default();
                        if !is_truthy(m.get(&primary)) {
                            for o in &rn.declared_outputs {
                                m.remove(&o.name);
                            }
                            m.insert("negative".into(), json!(true));
                        }
                    }
                }
                e.outputs = outs;
            }
            e.error = outcome.error.clone();
            e.ended_at = Some(now);
        });
        outcome
    };

    // Template scope: the node's own inputs only.
    let mut scope = json!({
        "run": {"id": ctx.run.id, "workspace": ctx.workspace.display().to_string()},
    });
    set_path(&mut scope, "inputs", Value::Object(inputs.clone()));
    set_path(&mut scope, "node", json!({"id": exec_id, "name": rn.display_name.clone().unwrap_or_else(|| exec_id.clone())}));

    let started = Utc::now();
    ctx.run.update_exec(&exec_id, |e| {
        e.status = ExecStatus::Running;
        e.started_at = Some(started);
        e.inputs = Value::Object(inputs);
    });

    let attempts = rn.retries + 1;
    let mut outcome = Outcome::cancelled();
    for attempt in 1..=attempts {
        if cancel.is_cancelled() {
            outcome = Outcome::cancelled();
            break;
        }
        ctx.run.update_exec(&exec_id, |e| {
            e.attempt = attempt;
            e.status = ExecStatus::Running;
            e.error = None;
        });
        let attempt_token = cancel.child_token();
        {
            let mut controls = ctx.run.controls.lock().unwrap();
            controls.insert(exec_id.clone(), ExecControl { cancel: attempt_token.clone(), input: None });
        }
        let fut = run_impl(ctx.clone(), exec_id.clone(), rn.clone(), scope.clone(), attempt_token.clone());
        outcome = match rn.timeout_secs {
            Some(secs) => {
                let mut fut = fut;
                tokio::select! {
                    r = &mut fut => r,
                    _ = tokio::time::sleep(std::time::Duration::from_secs(secs)) => {
                        attempt_token.cancel();
                        let _ = fut.await;
                        Outcome::failed(Value::Null, format!("timed out after {secs}s"))
                    }
                }
            }
            None => fut.await,
        };
        ctx.run.controls.lock().unwrap().remove(&exec_id);

        // An individually cancelled node (not the whole run) carries a reason.
        if outcome.status == ExecStatus::Cancelled && !cancel.is_cancelled() {
            outcome.error.get_or_insert_with(|| "cancelled by user".into());
        }
        if outcome.status == ExecStatus::Succeeded {
            let missing: Vec<&str> = rn
                .declared_outputs
                .iter()
                .filter(|o| !o.optional && outcome.outputs.get(&o.name).is_none_or(Value::is_null))
                .map(|o| o.name.as_str())
                .collect();
            if !missing.is_empty() {
                outcome = Outcome::failed(outcome.outputs, format!("missing output(s): {}", missing.join(", ")));
            }
        }
        if outcome.status != ExecStatus::Failed || attempt == attempts || cancel.is_cancelled() {
            break;
        }
        sink.system(format!("attempt {attempt}/{attempts} failed: {}; retrying", outcome.error.clone().unwrap_or_default()));
    }
    finish(outcome)
}

fn run_impl(ctx: Arc<RunCtx>, exec_id: String, rn: Arc<ResolvedNode>, scope: Value, cancel: CancellationToken) -> BoxFuture<'static, Outcome> {
    async move {
        match &rn.imp {
            NodeImpl::Task(t) | NodeImpl::If(t) => run_task(&ctx, &exec_id, t, &rn.declared_outputs, scope, cancel).await,
            NodeImpl::Agent(a) => run_agent(&ctx, &exec_id, a, &rn.declared_outputs, scope, cancel).await,
            NodeImpl::Any(_) => Outcome::failed(Value::Null, "an `any` node has nothing to run"),
        }
    }
    .boxed()
}

// ---------------------------------------------------------------------------
// Deterministic tasks
// ---------------------------------------------------------------------------

const MAX_CAPTURE: usize = 1 << 20;

/// Read a stream line by line (lossy UTF-8), logging each line and keeping up
/// to `MAX_CAPTURE` bytes.
async fn pump<R: AsyncRead + Unpin>(reader: R, sink: ExecSink, stderr: bool) -> String {
    let mut reader = BufReader::new(reader);
    let mut buf = Vec::new();
    let mut captured = String::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let text = String::from_utf8_lossy(&buf).to_string();
                if captured.len() < MAX_CAPTURE {
                    captured.push_str(&text);
                }
                let line = text.trim_end_matches(['\r', '\n']).to_string();
                sink.log(if stderr { LogBody::Stderr { text: line } } else { LogBody::Stdout { text: line } });
            }
        }
    }
    captured
}

fn parse_output_text(text: &str, ty: ValueType) -> Value {
    let trimmed = text.trim_end_matches(['\r', '\n']);
    if ty == ValueType::String {
        return Value::String(trimmed.to_string());
    }
    serde_json::from_str(trimmed.trim()).unwrap_or_else(|_| Value::String(trimmed.to_string()))
}

fn env_key(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect()
}

fn resolve_dir(base: &Path, rendered: Option<String>) -> PathBuf {
    match rendered.filter(|s| !s.trim().is_empty()) {
        Some(p) => {
            let p = PathBuf::from(p);
            if p.is_absolute() {
                p
            } else {
                base.join(p)
            }
        }
        None => base.to_path_buf(),
    }
}

async fn run_task(ctx: &RunCtx, exec_id: &str, t: &TaskImpl, declared: &[OutputSpec], mut scope: Value, cancel: CancellationToken) -> Outcome {
    let sink = ctx.sink(exec_id);
    let work = ctx.inner.store.work_dir(&ctx.run.id, exec_id);
    let outputs_dir = work.join("outputs");
    if let Err(e) = std::fs::create_dir_all(&outputs_dir) {
        return Outcome::failed(Value::Null, format!("cannot create work dir: {e}"));
    }
    let output_paths: Map<String, Value> = declared
        .iter()
        .map(|o| (o.name.clone(), Value::String(outputs_dir.join(&o.name).display().to_string())))
        .collect();
    set_path(&mut scope, "outputs", Value::Object(output_paths.clone()));
    if let Some(node) = scope.get_mut("node").and_then(Value::as_object_mut) {
        node.insert("workdir".into(), Value::String(work.display().to_string()));
    }

    let render = |s: &str| render_str(s, &scope).map_err(|e| e.to_string());
    let argv: Vec<String> = match (&t.command, &t.script) {
        (Some(cmd), _) => match cmd.iter().map(|a| render(a)).collect::<Result<Vec<_>, _>>() {
            Ok(v) => v,
            Err(e) => return Outcome::failed(Value::Null, e),
        },
        (None, Some(script)) => {
            let script = match render(script) {
                Ok(s) => s,
                Err(e) => return Outcome::failed(Value::Null, e),
            };
            match process::shell_prefix(t.shell.as_ref()) {
                Ok(mut prefix) => {
                    prefix.push(script);
                    prefix
                }
                Err(e) => return Outcome::failed(Value::Null, e),
            }
        }
        (None, None) => return Outcome::failed(Value::Null, "task has no command"),
    };
    if argv.is_empty() || argv[0].is_empty() {
        return Outcome::failed(Value::Null, "empty command");
    }
    let cwd = match t.cwd.as_deref().map(render).transpose() {
        Ok(c) => resolve_dir(&ctx.workspace, c),
        Err(e) => return Outcome::failed(Value::Null, e),
    };

    let _permit = acquire(&ctx.inner.task_slots, &sink, "task").await;

    let program = process::which(&argv[0]).unwrap_or_else(|| PathBuf::from(&argv[0]));
    let mut cmd = process::command(&program);
    cmd.args(&argv[1..]).current_dir(&cwd).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.stdin(if t.stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    cmd.env("FORGE_RUN_ID", &ctx.run.id)
        .env("FORGE_EXECUTION_ID", exec_id)
        .env("FORGE_WORKSPACE", &ctx.workspace)
        .env("FORGE_WORKDIR", &work)
        .env("FORGE_OUTPUTS_DIR", &outputs_dir);
    for (k, v) in &ctx.extra_env {
        cmd.env(k, v);
    }
    for (name, path) in &output_paths {
        cmd.env(format!("FORGE_OUTPUT_{}", env_key(name)), path.as_str().unwrap_or_default());
    }
    if let Some(inputs) = scope.get("inputs").and_then(Value::as_object) {
        for (k, v) in inputs {
            cmd.env(format!("FORGE_INPUT_{}", env_key(k)), forge_pipeline::expr::to_display(v));
        }
    }
    for (k, v) in &t.env {
        match render(v) {
            Ok(v) => {
                cmd.env(k, v);
            }
            Err(e) => return Outcome::failed(Value::Null, format!("env `{k}`: {e}")),
        }
    }

    let command_line = process::display_command_line(&argv);
    sink.update_task(|ti| {
        ti.command_line = command_line.clone();
        ti.cwd = Some(cwd.display().to_string());
        ti.exit_code = None;
    });
    sink.system(format!("$ {command_line}"));

    let (mut child, group) = match process::spawn(&mut cmd) {
        Ok(c) => c,
        Err(e) => return Outcome::failed(Value::Null, format!("failed to start `{}`: {e}", argv[0])),
    };
    let pid = child.id();
    sink.update_task(|ti| ti.pid = pid);
    if let (Some(input), Some(mut w)) = (t.stdin.as_deref(), child.stdin.take()) {
        match render(input) {
            Ok(text) => {
                tokio::spawn(async move {
                    let _ = w.write_all(text.as_bytes()).await;
                });
            }
            Err(e) => return Outcome::failed(Value::Null, format!("stdin: {e}")),
        }
    }
    let out_task = tokio::spawn(pump(child.stdout.take().unwrap(), sink.clone(), false));
    let err_task = tokio::spawn(pump(child.stderr.take().unwrap(), sink.clone(), true));

    let status = tokio::select! {
        s = child.wait() => s,
        _ = cancel.cancelled() => {
            group.kill().await;
            let _ = child.wait().await;
            out_task.abort();
            err_task.abort();
            sink.update_task(|ti| ti.pid = None);
            return Outcome::cancelled();
        }
    };
    group.reap().await;
    let stdout = out_task.await.unwrap_or_default();
    let stderr = err_task.await.unwrap_or_default();
    let code = status.as_ref().ok().and_then(|s| s.code()).unwrap_or(-1);
    sink.update_task(|ti| {
        ti.exit_code = Some(code);
        ti.pid = None;
    });

    let mut outputs = Map::new();
    outputs.insert("stdout".into(), Value::String(stdout.trim_end().to_string()));
    outputs.insert("stderr".into(), Value::String(stderr.trim_end().to_string()));
    outputs.insert("exit_code".into(), json!(code));
    let mut missing = Vec::new();
    for o in declared {
        if matches!(o.name.as_str(), "stdout" | "stderr" | "exit_code") {
            continue;
        }
        match std::fs::read_to_string(outputs_dir.join(&o.name)) {
            Ok(text) => {
                outputs.insert(o.name.clone(), parse_output_text(&text, o.ty));
            }
            Err(_) if o.optional => {}
            Err(_) => missing.push(o.name.clone()),
        }
    }
    let outputs = Value::Object(outputs);
    if code != 0 && !t.allow_failure {
        return Outcome::failed(outputs, format!("exited with code {code}"));
    }
    if !missing.is_empty() {
        return Outcome::failed(
            outputs,
            format!("output(s) not written: {} (write them to {{{{ outputs.<name> }}}} / $FORGE_OUTPUT_<NAME>)", missing.join(", ")),
        );
    }
    Outcome::ok(outputs)
}

async fn acquire(sem: &Arc<Semaphore>, sink: &ExecSink, what: &str) -> tokio::sync::OwnedSemaphorePermit {
    match sem.clone().try_acquire_owned() {
        Ok(p) => p,
        Err(_) => {
            sink.system(format!("waiting for a free {what} slot"));
            sem.clone().acquire_owned().await.expect("semaphore closed")
        }
    }
}

// ---------------------------------------------------------------------------
// Agent nodes
// ---------------------------------------------------------------------------

fn output_schema(declared: &[OutputSpec]) -> Option<Value> {
    if declared.is_empty() {
        return None;
    }
    let mut props = Map::new();
    let mut required = Vec::new();
    for o in declared {
        let mut s = o.ty.json_schema();
        if let (Some(d), Some(m)) = (&o.description, s.as_object_mut()) {
            m.insert("description".into(), Value::String(d.clone()));
        }
        props.insert(o.name.clone(), s);
        if !o.optional {
            required.push(Value::String(o.name.clone()));
        }
    }
    Some(json!({"type": "object", "properties": props, "required": required, "additionalProperties": false}))
}

/// True if any agent node (inline or in a referenced component) uses `worker:`.
fn uses_workers(spec: &ComponentSpec, library: &FileLibrary) -> bool {
    let Ok((nodes, _)) = spec.as_graph() else { return false };
    nodes.values().any(|n| match &n.component {
        Some(c) => library.get(c).is_some_and(|c| c.body.agent.as_ref().is_some_and(|a| a.worker.is_some())),
        None => n.agent.as_ref().is_some_and(|a| a.worker.is_some()),
    })
}

/// Text that marks a resumed session that no longer exists.
fn is_missing_session_error(msg: &str) -> bool {
    let m = msg.to_ascii_lowercase();
    m.contains("no conversation found") || m.contains("session not found")
}

/// Counts the tool calls and keeps the last text of an agent session (for turn enforcement) while passing everything on.
struct TurnSink {
    inner: ExecSink,
    calls: AtomicU64,
    text: Mutex<String>,
}

impl AgentSink for TurnSink {
    fn log(&self, body: LogBody) {
        match &body {
            LogBody::ToolUse { name, .. } if !name.ends_with("end_turn") => {
                self.calls.fetch_add(1, Ordering::SeqCst);
            }
            LogBody::AgentText { text } => *self.text.lock().unwrap() = text.clone(),
            _ => {}
        }
        self.inner.log(body);
    }
    fn raw(&self, line: &str) {
        self.inner.raw(line)
    }
    fn update_agent_with(&self, f: &mut dyn FnMut(&mut AgentInfo)) {
        AgentSink::update_agent_with(&self.inner, f)
    }
}

/// Name of the per-node MCP server and the tool it offers.
pub const HUMAN_MCP_SERVER: &str = "forge-human";
pub const HUMAN_TOOL: &str = "mcp__forge-human__ask_human";

const HUMAN_GUIDANCE: &str = "You can ask the human with the `ask_human` tool (mcp__forge-human__ask_human) when you are blocked on a decision only they can make; give `options` when you can. Don't ask what you can decide yourself.";

/// Knowledge tools every agent node has on its forge-human endpoint.
pub const KNOWLEDGE_TOOLS: &[&str] = &["recall", "get_note", "list_notes", "rate_note"];
/// The worker's resolved role, followed by the node's own `system_prompt` when that differs.
fn worker_system_prompt(role: &str, node_prompt: Option<String>) -> String {
    match node_prompt {
        Some(extra) if extra.trim() != role.trim() => format!("{role}\n\n{extra}"),
        _ => role.to_string(),
    }
}

/// Added for investigator workers.
pub const INVESTIGATOR_TOOLS: &[&str] = &["remember", "promote", "update_note", "consolidation_candidates", "merge_notes", "archive_note", "confirm_note", "write_wiki_page", "submit_global_changes"];

/// Workers must end every turn with `end_turn` (see docs/turns.md).
fn turn_guidance(worker: bool) -> &'static str {
    if worker {
        " Always finish a turn with the `end_turn` tool (mcp__forge-human__end_turn): status done (summary of what you did), waiting_for_run (run_ids), waiting_for_human (question_id) or blocked (reason). Never end a turn right after announcing a step (\"now I'll commit\") without doing it: do it, or call end_turn with blocked/waiting and why. Keep heavy operations sequential: never deploy in parallel with builds or tests."
    } else {
        " You may record how your turn ended with the `end_turn` tool (mcp__forge-human__end_turn)."
    }
}

fn knowledge_guidance(investigator: bool) -> &'static str {
    if investigator {
        " The project has a knowledge base: use `recall` before investigating, and record each non-obvious, reusable finding with `remember` (small focused notes with refs to the files and the current commit; never secrets)."
    } else {
        " The project has a knowledge base: `recall` searches it (use it before investigating something), `get_note` and `list_notes` read it, and `rate_note` tells which recalled notes you used, found irrelevant or wrong. Only the investigator writes to it."
    }
}

/// Give an agent request its own `forge-human` MCP server (config file, token,
/// allowed tool, guidance). Returns the config file to delete when the session
/// ends; `None` when the server has no MCP endpoint (CLI/tests).
fn register_human_mcp(ctx: &RunCtx, exec_id: &str, req: &mut AgentRequest, investigator: bool, worker: bool) -> Option<PathBuf> {
    let base = ctx.inner.sessions.mcp_base()?;
    let token = ctx.inner.sessions.issue_token(&ctx.run.id, exec_id);
    let cfg = json!({"mcpServers": {HUMAN_MCP_SERVER: {
        "type": "http",
        "url": format!("{base}/mcp-human"),
        "headers": {"Authorization": format!("Bearer {token}")},
    }}});
    let path = ctx.inner.store.run_dir(&ctx.run.id).join("mcp").join(format!("{}.json", crate::store::exec_file_token(exec_id)));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).ok()?;
    }
    std::fs::write(&path, serde_json::to_vec_pretty(&cfg).ok()?).ok()?;
    req.extra_args.extend(["--mcp-config".to_string(), path.display().to_string()]);
    if !req.allowed_tools.iter().any(|t| t == HUMAN_TOOL) {
        req.allowed_tools.push(HUMAN_TOOL.to_string());
    }
    let end_turn = format!("mcp__{HUMAN_MCP_SERVER}__end_turn");
    if !req.allowed_tools.contains(&end_turn) {
        req.allowed_tools.push(end_turn);
    }
    let writer_tools: &[&str] = if investigator { INVESTIGATOR_TOOLS } else { &[] };
    for t in KNOWLEDGE_TOOLS.iter().chain(writer_tools) {
        let full = format!("mcp__{HUMAN_MCP_SERVER}__{t}");
        if !req.allowed_tools.contains(&full) {
            req.allowed_tools.push(full);
        }
    }
    // The tool blocks until the human answers; Claude Code's default tool timeout would cut that short.
    req.env.entry("MCP_TOOL_TIMEOUT".into()).or_insert_with(|| "86400000".into());
    req.system_prompt = Some(match req.system_prompt.take() {
        Some(s) if !s.trim().is_empty() => format!("{s}\n\n{HUMAN_GUIDANCE}{}{}", knowledge_guidance(investigator), turn_guidance(worker)),
        _ => format!("{HUMAN_GUIDANCE}{}{}", knowledge_guidance(investigator), turn_guidance(worker)),
    });
    Some(path)
}

async fn run_agent(ctx: &RunCtx, exec_id: &str, a: &AgentImpl, declared: &[OutputSpec], scope: Value, cancel: CancellationToken) -> Outcome {
    let sink = ctx.sink(exec_id);
    let runtime_name = a.runtime.clone().unwrap_or_else(|| "claude-code".into());
    let Some(runtime) = ctx.inner.runtimes.read().unwrap().get(&runtime_name).cloned() else {
        return Outcome::failed(Value::Null, format!("agent runtime `{runtime_name}` is not available (is the Claude Code CLI installed?)"));
    };
    let render = |s: &str| render_str(s, &scope).map_err(|e| e.to_string());
    let render_opt = |s: &Option<String>| -> Result<Option<String>, String> {
        Ok(s.as_deref().map(render).transpose()?.filter(|v| !v.trim().is_empty()))
    };
    let req = (|| -> Result<AgentRequest, String> {
        let mut env = IndexMap::new();
        for (k, v) in &ctx.extra_env {
            env.insert(k.clone(), v.clone());
        }
        for (k, v) in &a.env {
            env.insert(k.clone(), render(v)?);
        }
        env.insert("FORGE_RUN_ID".into(), ctx.run.id.clone());
        env.insert("FORGE_EXECUTION_ID".into(), exec_id.to_string());
        Ok(AgentRequest {
            prompt: render(&a.prompt)?,
            system_prompt: render_opt(&a.system_prompt)?,
            model: render_opt(&a.model)?,
            effort: a.effort.clone(),
            permission_mode: a.permission_mode.clone(),
            allowed_tools: a.allowed_tools.clone(),
            disallowed_tools: a.disallowed_tools.clone(),
            cwd: resolve_dir(&ctx.workspace, render_opt(&a.cwd)?),
            resume: render_opt(&a.resume)?,
            fork: a.fork,
            prior_cost_usd: 0.0,
            max_turns: a.max_turns,
            max_budget_usd: a.max_budget_usd,
            env,
            extra_args: a.extra_args.clone(),
            output_schema: output_schema(declared),
            session_name: Some(format!("forge {} {}", ctx.run.id, exec_id)),
            images: vec![],
        })
    })();
    let mut req = match req {
        Ok(r) => r,
        Err(e) => return Outcome::failed(Value::Null, e),
    };
    let worker = match render_opt(&a.worker) {
        Ok(w) => w,
        Err(e) => return Outcome::failed(Value::Null, e),
    };

    // Permanent worker: its definition supplies defaults, its session is resumed,
    // and only one node can use it at a time.
    let mut worker_guard = None;
    let mut resumed_worker_session = false;
    if let Some(name) = &worker {
        let Some(project) = ctx.run.project_id.clone() else {
            return Outcome::failed(Value::Null, format!("node uses worker `{name}` but the run has no project"));
        };
        let projects = ctx.inner.projects.clone();
        // A missing worker named like a built-in type is created from it (linked, template defaults;
        // the node's own system_prompt, model and tools still apply to this node by the precedence below).
        let defaults = if crate::worker_types::worker_type(name).is_some() {
            WorkerDefaults { worker_type: Some(name.clone()), ..Default::default() }
        } else {
            WorkerDefaults {
                kind: None,
                worker_type: None,
                role: a.system_prompt.clone().unwrap_or_default(),
                model: a.model.clone(),
                permission_mode: a.permission_mode.clone(),
                allowed_tools: a.allowed_tools.clone(),
                disallowed_tools: a.disallowed_tools.clone(),
            }
        };
        let from_type = defaults.worker_type.is_some() && !projects.get(&project).is_some_and(|p| p.workers.contains_key(name));
        if let Err(e) = projects.ensure_worker(&project, name, defaults) {
            return Outcome::failed(Value::Null, format!("worker `{name}`: {e:#}"));
        }
        if from_type {
            sink.system(format!("created worker `{name}` from the built-in type"));
        }
        let instance = ctx.run.state.lock().unwrap().worktree.clone().unwrap_or_default();
        let lock = projects.worker_lock(&project, name, &instance);
        let guard = match lock.clone().try_lock_owned() {
            Ok(g) => g,
            Err(_) => {
                sink.system(format!("waiting for worker `{name}` (busy in another node{})", if instance.is_empty() { String::new() } else { format!(", worktree `{instance}`") }));
                tokio::select! {
                    g = lock.lock_owned() => g,
                    _ = cancel.cancelled() => return Outcome::cancelled(),
                }
            }
        };
        // Re-read after waiting: the previous user may have advanced the session.
        let Some(w) = projects.get(&project).and_then(|p| p.workers.get(name).cloned()) else {
            return Outcome::failed(Value::Null, format!("worker `{name}` was removed"));
        };
        let resolved = match projects.get(&project) {
            Some(p) => crate::worker_types::resolve(&w, &p),
            None => return Outcome::failed(Value::Null, format!("project `{project}` was removed")),
        };
        if !resolved.role.trim().is_empty() {
            req.system_prompt = Some(worker_system_prompt(&resolved.role, req.system_prompt.take()));
        }
        req.model = req.model.take().or(resolved.model);
        req.permission_mode = req.permission_mode.take().or(resolved.permission_mode);
        if req.allowed_tools.is_empty() {
            req.allowed_tools = resolved.allowed_tools;
        }
        if req.disallowed_tools.is_empty() {
            req.disallowed_tools = resolved.disallowed_tools;
        }
        let inst = w.instances.get(&instance).cloned().unwrap_or_default();
        // Messages that arrived while the worker was away (human answers to its questions).
        if !inst.pending_messages.is_empty() {
            let key = instance.clone();
            let _ = projects.update_worker(&project, name, |w| {
                if let Some(i) = w.instances.get_mut(&key) {
                    i.pending_messages.clear();
                }
            });
            req.prompt = format!("Messages that arrived for you while you were away:\n{}\n\n---\n\n{}", inst.pending_messages.join("\n"), req.prompt);
        }
        if req.resume.is_none() {
            resumed_worker_session = inst.session_id.is_some();
            req.resume = inst.session_id.clone();
            req.prior_cost_usd = inst.session_cost_usd;
        }
        // Sessions are stored per directory: an instance always runs where it started.
        match &inst.cwd {
            Some(cwd) => req.cwd = PathBuf::from(cwd),
            None => {
                let cwd = req.cwd.display().to_string();
                let key = instance.clone();
                let _ = projects.update_worker(&project, name, |w| w.instances.entry(key).or_default().cwd = Some(cwd));
            }
        }
        req.session_name = Some(format!("forge worker {project}/{name}"));
        projects.set_worker_busy(&project, name, &instance, true);
        worker_guard = Some((guard, project, name.clone(), instance));
    }
    let release_worker = |session: Option<String>, cumulative_cost: Option<f64>| {
        if let Some((_, project, name, instance)) = &worker_guard {
            let projects = &ctx.inner.projects;
            // The worktree may have been removed meanwhile: don't resurrect its instance.
            let alive = instance.is_empty() || projects.worktree(project, instance).is_some();
            if alive {
                let _ = projects.update_worker(project, name, |w| {
                    let i = w.instances.entry(instance.clone()).or_default();
                    if session.is_some() {
                        i.session_id = session.clone();
                        if let Some(c) = cumulative_cost {
                            i.session_cost_usd = c;
                        }
                    }
                    i.last_used_at = Some(Utc::now());
                });
            }
            projects.set_worker_busy(project, name, instance, false);
        }
    };

    if !req.cwd.is_dir() {
        release_worker(None, None);
        return Outcome::failed(Value::Null, format!("agent cwd `{}` is not a directory", req.cwd.display()));
    }

    let _permit = acquire(&ctx.inner.agent_slots, &sink, "agent").await;
    if cancel.is_cancelled() {
        release_worker(None, None);
        return Outcome::cancelled();
    }

    sink.update_agent(|info| {
        info.runtime = runtime_name.clone();
        info.num_turns = 0;
        info.cost_usd = 0.0;
        info.worker = worker.clone();
        info.last_turn = worker.is_some().then(|| TurnStatus::running(Utc::now(), false));
    });
    if let Some((_, project, name, instance)) = &worker_guard {
        let started = Utc::now();
        let key = instance.clone();
        let _ = ctx.inner.projects.update_worker(project, name, |w| w.instances.entry(key).or_default().last_turn = Some(TurnStatus::running(started, false)));
    }
    ctx.inner.sessions.begin(&ctx.run.id, exec_id);
    // Every agent node can ask the human: its own MCP endpoint (loopback, per-execution
    // token) that exposes only `ask_human`.
    let mut investigator = false;
    if let Some(project) = ctx.run.project_id.clone() {
        investigator = ctx.inner.knowledge.is_investigator(&project, worker.as_deref());
        // Auto-recall: relevant notes of the knowledge base go into the system prompt.
        let text = req.prompt.clone();
        if let Some(found) = ctx.inner.knowledge.run(move |k| k.auto_recall(&project, &text)).await {
            req.system_prompt = Some(match req.system_prompt.take() {
                Some(s) if !s.trim().is_empty() => format!("{s}\n\n{}", found.block),
                _ => found.block.clone(),
            });
            let ids: Vec<&str> = found.ids.iter().map(|i| i.get(..8).unwrap_or(i)).collect();
            sink.system(format!("recalled {} knowledge note(s): {}", ids.len(), ids.join(", ")));
        }
    }
    let human_mcp = register_human_mcp(ctx, exec_id, &mut req, investigator, worker.is_some());
    let has_schema = req.output_schema.is_some();
    let mut attempt_req = req.clone();
    // Workers are held to ending their turns with end_turn (see docs/turns.md).
    let enforce = worker.is_some();
    let turn_sink = Arc::new(TurnSink { inner: sink.clone(), calls: AtomicU64::new(0), text: Mutex::new(String::new()) });
    let mut turn_ctx = TurnCtx { started_at: Some(Utc::now()), ..Default::default() };
    let mut final_turn: Option<TurnStatus> = None;
    // Cost of all attempts (reprompts) of this execution.
    let mut attempts_cost = 0.0f64;
    let result = loop {
        let (tx, rx) = mpsc::unbounded_channel();
        if let Some(c) = ctx.run.controls.lock().unwrap().get_mut(exec_id) {
            c.input = Some(tx);
        }
        let result = runtime.run(attempt_req.clone(), AgentIo { sink: turn_sink.clone(), input: rx, cancel: cancel.clone() }).await;
        if let Some(c) = ctx.run.controls.lock().unwrap().get_mut(exec_id) {
            c.input = None;
        }
        if let Ok(r) = &result {
            attempts_cost += r.cost_usd;
        }
        match &result {
            Err(AgentError::Failed(msg)) if resumed_worker_session && is_missing_session_error(msg) => {
                // The worker's stored session is gone (e.g. Claude data cleared):
                // start it fresh rather than failing the node.
                sink.system("the worker's previous session no longer exists; starting a fresh session");
                resumed_worker_session = false;
                attempt_req.resume = None;
                continue;
            }
            Ok(r) if enforce && !r.is_error => {
                turn_ctx.end = ctx.inner.sessions.take_end(&ctx.run.id, exec_id);
                turn_ctx.tool_calls = turn_sink.calls.swap(0, Ordering::SeqCst) as u32;
                turn_ctx.last_text = std::mem::take(&mut *turn_sink.text.lock().unwrap());
                turn_ctx.structured_ok = has_schema
                    && matches!(r.structured_output.clone().or_else(|| r.result.as_deref().and_then(|t| serde_json::from_str::<Value>(t.trim()).ok())), Some(Value::Object(_)));
                match turn_ctx.decide() {
                    Verdict::Final(t) => {
                        final_turn = Some(t);
                        break result;
                    }
                    Verdict::Reprompt => {
                        turn_ctx.retries += 1;
                        sink.system(format!("the worker ended its turn without end_turn; reminding it ({}/{})", turn_ctx.retries, MAX_RETRIES));
                        // Same session, same node.
                        attempt_req.resume = r.session_id.clone().or(attempt_req.resume.clone());
                        attempt_req.prompt = crate::turn::REPROMPT.to_string();
                        attempt_req.images = Vec::new();
                        attempt_req.fork = false;
                        attempt_req.prior_cost_usd = r.cumulative_cost_usd;
                        resumed_worker_session = false;
                        continue;
                    }
                }
            }
            _ => break result,
        }
    };
    let final_turn = match (final_turn, &result) {
        (Some(t), _) => Some(t),
        (None, _) if enforce => {
            let why = match &result {
                Err(AgentError::Cancelled) => "stopped before it finished".to_string(),
                Err(AgentError::Failed(m)) => m.clone(),
                Ok(r) => format!("ended with `{}`", r.subtype),
            };
            Some(TurnStatus::finished(if matches!(result, Err(AgentError::Cancelled)) { TurnState::Interrupted } else { TurnState::Unfinished }, why, turn_ctx.started_at.unwrap_or_else(Utc::now), turn_ctx.retries, false))
        }
        _ => None,
    };
    if let Some(t) = &final_turn {
        sink.update_agent(|info| info.last_turn = Some(t.clone()));
        if let Some((_, project, name, instance)) = &worker_guard {
            let key = instance.clone();
            let t = t.clone();
            let _ = ctx.inner.projects.update_worker(project, name, |w| w.instances.entry(key).or_default().last_turn = Some(t));
        }
    }
    ctx.inner.sessions.end(&ctx.run.id, exec_id);
    release_worker(result.as_ref().ok().and_then(|r| r.session_id.clone()), result.as_ref().ok().map(|r| r.cumulative_cost_usd));
    drop(worker_guard);
    if let Some(path) = human_mcp {
        let _ = std::fs::remove_file(path);
    }
    // A blocked ask_human can't outlive the session that asked it.
    let scope = questions::scope_key(ctx.run.project_id.as_deref(), Some(&ctx.run.id));
    ctx.inner.questions.cancel_exec(&scope, exec_id);

    match result {
        Err(AgentError::Cancelled) => Outcome::cancelled(),
        Err(AgentError::Failed(msg)) => Outcome::failed(Value::Null, msg),
        Ok(r) => {
            let mut outputs = Map::new();
            outputs.insert("result".into(), r.result.clone().map(Value::String).unwrap_or(Value::Null));
            outputs.insert("session_id".into(), r.session_id.clone().map(Value::String).unwrap_or(Value::Null));
            outputs.insert("cost_usd".into(), json!(attempts_cost));
            let structured = r.structured_output.clone().or_else(|| {
                // Fall back to parsing the final text as JSON.
                has_schema.then(|| r.result.as_deref().and_then(|t| serde_json::from_str::<Value>(t.trim()).ok())).flatten()
            });
            if let Some(Value::Object(m)) = &structured {
                for o in declared {
                    if let Some(v) = m.get(&o.name) {
                        outputs.insert(o.name.clone(), v.clone());
                    }
                }
            }
            let outputs = Value::Object(outputs);
            if r.is_error {
                return Outcome::failed(outputs, format!("agent ended with `{}`: {}", r.subtype, r.result.unwrap_or_default()));
            }
            if has_schema && !matches!(structured, Some(Value::Object(_))) {
                return Outcome::failed(outputs, "agent did not return the structured output");
            }
            Outcome::ok(outputs)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forge_pipeline::validate::EmptyLibrary;
    use std::time::Duration;

    #[test]
    fn node_system_prompt_is_appended_to_the_template_role() {
        use crate::projects::{Project, Worker};
        let p: Project = serde_json::from_value(json!({"id": "demo", "name": "demo", "workspace": "/w", "created_at": "2026-01-01T00:00:00Z"})).unwrap();
        // A worker created lazily from the `coder` type has an empty own role.
        let w = Worker::blank("coder");
        let mut w = w;
        w.worker_type = Some("coder".into());
        let role = crate::worker_types::resolve(&w, &p).role;
        let composed = worker_system_prompt(&role, Some("node text".into()));
        assert!(composed.starts_with("You are a coder") && composed.ends_with("\n\nnode text"), "{composed}");
        assert_eq!(worker_system_prompt("same", Some(" same ".into())), "same");
        assert_eq!(worker_system_prompt("r", None), "r");
    }

    fn sched(yaml: &str) -> Sched {
        let spec = parse_component(yaml).unwrap();
        Sched::build(&EmptyLibrary, &spec, &json!({})).unwrap()
    }

    fn stamp(pairs: &[(&str, u32)]) -> Stamp {
        pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    fn set(s: &mut Sched, node: &str, out: &str, v: Option<Value>, st: Stamp, seq: u64) {
        s.vals.insert((node.into(), out.into()), Val { v, stamp: st, seq });
    }

    const LOOP: &str = r#"
nodes:
  w: { any: { max_activations: 2 }, inputs: { a: f.stdout } }
  f: { task: { script: x }, inputs: { n: w.count } }
"#;

    #[test]
    fn any_drops_arrivals_from_older_rounds() {
        let mut s = sched(LOOP);
        s.nodes.get_mut("w").unwrap().firings = 2;
        // Older round of `w`: dropped (consumed), no firing, no activation slot used.
        set(&mut s, "f", "stdout", Some(json!("old")), stamp(&[("w", 1)]), 5);
        assert!(matches!(s.plan("w", false, &HashSet::new()), Step::Consume { .. }));
        // The current round fires... unless the slots are used up (then it is the guard).
        set(&mut s, "f", "stdout", Some(json!("new")), stamp(&[("w", 2)]), 6);
        assert!(matches!(s.plan("w", false, &HashSet::new()), Step::Exhaust { .. }));
        s.nodes.get_mut("w").unwrap().firings = 1;
        set(&mut s, "f", "stdout", Some(json!("new")), stamp(&[("w", 1)]), 7);
        assert!(matches!(s.plan("w", false, &HashSet::new()), Step::Fire { .. }));
        // Stale arrival with the slots used up must not trip the guard.
        s.nodes.get_mut("w").unwrap().firings = 2;
        set(&mut s, "f", "stdout", Some(json!("old")), stamp(&[("w", 1)]), 8);
        assert!(matches!(s.plan("w", false, &HashSet::new()), Step::Consume { .. }));
    }

    #[test]
    fn firing_supersedes_older_in_flight_activations() {
        let mut s = sched(LOOP);
        let token = CancellationToken::new();
        {
            let f = s.nodes.get_mut("f").unwrap();
            f.running = true;
            f.run_stamp = stamp(&[("w", 1)]);
            f.run_exec = "f#1".into();
            f.run_cancel = Some(token.clone());
        }
        assert!(s.supersede("w", 1).is_empty(), "same round is not superseded");
        assert!(!token.is_cancelled());
        let victims = s.supersede("w", 2);
        assert_eq!(victims.len(), 1);
        assert!(token.is_cancelled());
        assert!(s.nodes["f"].superseded);
        s.discard("f");
        assert!(!s.nodes["f"].running);
    }

    const JOIN2: &str = r#"
nodes:
  w: { any: { max_activations: 3 }, inputs: { a: pipeline_in.x } }
  x: { task: { script: x }, inputs: { n: w.count } }
  y: { task: { script: x }, inputs: { n: w.count } }
  n: { task: { script: x }, inputs: { a: x.stdout, b: y.stdout } }
"#;

    #[test]
    fn skipped_input_skips_even_while_another_is_missing() {
        let mut s = sched(JOIN2);
        set(&mut s, "x", "stdout", None, Stamp::new(), 3);
        // `y` has produced nothing yet.
        match s.plan("n", false, &HashSet::new()) {
            Step::Skip { reason, .. } => assert!(reason.contains("skipped output"), "{reason}"),
            _ => panic!("n should be skipped at once"),
        }
        // A skipped value from a round that is no longer current waits for the new round.
        s.nodes.get_mut("w").unwrap().firings = 2;
        set(&mut s, "x", "stdout", None, stamp(&[("w", 1)]), 4);
        assert!(matches!(s.plan("n", false, &HashSet::new()), Step::Idle));
        // From the current round: skipped immediately.
        set(&mut s, "x", "stdout", None, stamp(&[("w", 2)]), 5);
        assert!(matches!(s.plan("n", false, &HashSet::new()), Step::Skip { .. }));
        // The same skip is not recorded twice.
        let mut st = Stamp::new();
        st.insert("w".into(), 2);
        s.nodes.get_mut("n").unwrap().last_skip = Some(st);
        assert!(matches!(s.plan("n", false, &HashSet::new()), Step::Consume { .. }));
    }

    #[test]
    fn a_node_never_runs_ahead_of_an_upstream_about_to_act() {
        let mut s = sched(JOIN2);
        set(&mut s, "x", "stdout", Some(json!(1)), Stamp::new(), 3);
        set(&mut s, "y", "stdout", Some(json!(2)), Stamp::new(), 4);
        assert!(matches!(s.plan("n", false, &HashSet::new()), Step::Run { .. }));
        let pending: HashSet<String> = ["y".to_string()].into();
        assert!(matches!(s.plan("n", false, &pending), Step::Idle), "y is about to act in this round");
        s.nodes.get_mut("x").unwrap().running = true;
        assert!(matches!(s.plan("n", false, &HashSet::new()), Step::Idle));
    }

    const ANY_SKIP: &str = r#"
nodes:
  src: { task: { script: x } }
  slow: { task: { script: x }, inputs: { v: src.stdout } }
  m: { any: { max_activations: 2 }, inputs: { a: src.stdout, b: slow.stdout } }
"#;

    #[test]
    fn any_is_skipped_only_when_nothing_can_arrive_any_more() {
        let mut s = sched(ANY_SKIP);
        set(&mut s, "src", "stdout", None, Stamp::new(), 2);
        // `slow` has not produced anything: an input may still deliver.
        assert!(!matches!(s.plan("m", false, &HashSet::new()), Step::SkipAny { .. }));
        set(&mut s, "slow", "stdout", None, Stamp::new(), 3);
        assert!(matches!(s.plan("m", false, &HashSet::new()), Step::SkipAny { .. }));
        // Skipped, yes, but never while something upstream runs or is about to act.
        s.nodes.get_mut("slow").unwrap().running = true;
        assert!(s.ancestors_busy("m", &HashSet::new()));
        s.nodes.get_mut("slow").unwrap().running = false;
        assert!(!s.ancestors_busy("m", &HashSet::new()));
        assert!(s.ancestors_busy("m", &["src".to_string()].into()));
    }

    #[test]
    fn canonical_order_ignores_declaration_order() {
        let a = sched(LOOP);
        let b = sched("nodes:\n  f: { task: { script: x }, inputs: { n: w.count } }\n  w: { any: { max_activations: 2 }, inputs: { a: f.stdout } }\n");
        assert_eq!(a.order, b.order);
        assert_eq!(a.order, vec!["w", "f"]);
    }

    #[tokio::test]
    async fn a_lost_task_is_reported_not_forgotten() {
        let mut set: JoinSet<(String, Outcome)> = JoinSet::new();
        let h = set.spawn(async {
            tokio::time::sleep(Duration::from_secs(30)).await;
            ("n".to_string(), Outcome::ok(Value::Null))
        });
        let id = h.id();
        set.abort_all();
        let err = set.join_next_with_id().await.unwrap().unwrap_err();
        assert_eq!(err.id(), id);
        assert!(lost_activation(&err).contains("aborted"), "{}", lost_activation(&err));
    }
}

//! The engine: owns runs, executes their graphs, and exposes control/observe APIs.

use crate::events::{Actor, EventSource, EventSourceKind, Events, ForgeEvent};
use crate::library::{FileLibrary, SharedView};
use forge_pipeline::library::base_name;
use crate::worktrees::{Housekeeping, MergeReport, Removed, WorktreeInfo};
use crate::error::ProjectError;
use crate::projects::{Project, ProjectPatch, ProjectStore, WorkerDefaults, Worktree};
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
use crate::turn::{TurnCtx, TurnState, TurnStatus, MAX_RETRIES};
use anyhow::Result;
use chrono::Utc;
use forge_pipeline::expr::truthy;
use forge_pipeline::graph::{resolve_node, InputDef, InputSource, NodeImpl, ResolvedNode};
use forge_pipeline::template::render_str;
use forge_pipeline::validate::{is_blocking, validate_component_as, ComponentLibrary, Diagnostic};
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
use tokio::io::{AsyncRead, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc, Semaphore};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

mod handle;
mod sched;
mod drive;
mod task;
mod agent;
mod approval;
mod advice;
mod improvements;
mod agent_mcp;
mod subpipeline;
mod shared;
mod toolchain;
mod screenshots;
mod apps;
mod grants;
mod workspace;
pub use workspace::{validate_workspace_folder, WorkspaceConfirm, WorkspacePlan, WorkspaceWorktree};
pub use grants::{delivers as grant_delivers, grant_message, GrantAsker};
pub use toolchain::ToolchainInfo;
pub use shared::SharedDeleted;
mod review;
#[cfg(test)]
mod tests;

pub use handle::{ExecSink};
pub use agent_mcp::{HUMAN_ALLOW_ALL, HUMAN_MCP_SERVER, HUMAN_TOOL, KNOWLEDGE_TOOLS, INVESTIGATOR_TOOLS, OPTIMIZER_TOOLS};
pub use review::{ReviewPolicyHooks, VSCODE_EXTENSION_ID};
use review::*;
use handle::*;
use sched::*;
use drive::*;
use task::*;
use agent::*;
use agent_mcp::*;
use subpipeline::*;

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
    /// default, and `role:` agent nodes use its roles.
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
    pub origin: Option<RunOrigin>,
    /// The trigger starting this run. Set by the trigger system, never from the body.
    #[serde(skip)]
    pub trigger: Option<crate::events::TriggerCause>,
    /// The caller may start a `self-improve` run over all projects (the overseer, or a prime-role
    /// user). Set by the server, never from the body.
    #[serde(skip)]
    pub insights_all: bool,
    /// A child run: the snapshot of `pipeline` its parent resolved, used instead of looking the
    /// name up again (preconditions still apply by name). Set by the engine, never from the body.
    #[serde(skip)]
    pub resolved: Option<ComponentSpec>,
    /// A child run: the canonical id of `resolved` (`project/x`, `shared/x@3`, ...), recorded as
    /// the run's `pipeline_source` and used by the cycle check. Set by the engine, never from the body.
    #[serde(skip)]
    pub resolved_source: Option<String>,
    /// A child run: the run and sub-pipeline execution starting it. Set by the engine, never from the body.
    #[serde(skip)]
    pub parent: Option<RunParent>,
    /// `<backlog>/<item>` of a run a backlog starts. Set by the backlog (and inherited by child
    /// runs), never from the body.
    #[serde(skip)]
    pub backlog_item: Option<String>,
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
    /// File attachments of chat messages and answers (docs/design/file-attachments.md).
    attachments: Arc<crate::attachments::AttachmentStore>,
    store: Store,
    library: Arc<FileLibrary>,
    /// The Forge-wide shared pipeline scope.
    shared: Arc<crate::shared_library::SharedLibrary>,
    runtimes: Arc<RwLock<HashMap<String, Arc<dyn AgentRuntime>>>>,
    registry: Arc<RunRegistry>,
    worktrees: crate::worktrees::WorktreeManager,
    run_questions: Arc<RunQuestions>,
    sessions: Arc<ExecSessions>,
    agent_slots: Arc<Semaphore>,
    task_slots: Arc<Semaphore>,
    projects: Arc<ProjectStore>,
    global: broadcast::Sender<GlobalEvent>,
    questions: Arc<QuestionStore>,
    knowledge: Arc<crate::knowledge::Knowledge>,
    pins: Arc<crate::pins::Pins>,
    events: Arc<crate::events::Events>,
    improvements: Arc<crate::insights::ReportStore>,
    /// The model advisor and its history (replaceable: tests and the server's `--model-advisor` option).
    advisor: RwLock<Arc<crate::advisor::Advisor>>,
    /// Excerpts handed out per run (the analysis agent's limit).
    excerpts: Mutex<HashMap<String, u32>>,
    /// Human reviews (docs/design/human-review.md).
    reviews: Arc<ReviewHost>,
    /// The Forge-wide usage hold (docs/design/usage-limits.md).
    usage_hold: Arc<crate::usage_hold::UsageHold>,
    /// Takes screenshots (docs/screenshots.md); replaceable (tests, `--browser`).
    capturer: RwLock<Arc<dyn crate::screenshot::Capturer>>,
    /// Stored screenshots of runs, project chats and the overseer.
    shots: crate::screenshot::store::ShotStore,
    /// Throwaway app instances of projects.
    apps: Arc<crate::app_instances::AppInstances>,
    /// Access grants (docs/design/access-grants.md).
    grants: Arc<crate::grants::GrantStore>,
    /// Local speech-to-text (docs/design/page-speech-local.md); created on first use, nothing loads at start.
    speech: Mutex<Option<Arc<crate::speech::SpeechService>>>,
}

/// Pipelines shipped inside the binary, `(name, yaml)`: the knowledge pipelines and the
/// worker loops. The library only gets this list; it doesn't know what is in it.
/// The role the `self-improve` pipeline's analysis runs as (the built-in type of that name).
pub const OPTIMIZER_ROLE: &str = "optimizer";

pub const BUILTIN_PIPELINES: &[(&str, &str)] = &[
    (crate::knowledge::INVESTIGATE_PIPELINE_NAME, crate::knowledge::INVESTIGATE_PIPELINE),
    (crate::knowledge::CONSOLIDATE_PIPELINE_NAME, crate::knowledge::CONSOLIDATE_PIPELINE),
    ("dev-loop", include_str!("../pipelines/dev-loop.yaml")),
    ("design-loop", include_str!("../pipelines/design-loop.yaml")),
    ("feature", include_str!("../pipelines/feature.yaml")),
    (crate::insights::scope::SELF_IMPROVE_PIPELINE, include_str!("../pipelines/self-improve.yaml")),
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
                runtimes.insert(crate::runtime::DEFAULT_RUNTIME.into(), Arc::new(ClaudeCodeRuntime::new(bin, config.strip_api_key)));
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
        let reviews = ReviewHost::new(
            crate::reviews::ReviewStore::new(projects.clone(), &config.data_dir),
            questions.clone(),
            registry.clone(),
            projects.clone(),
            events.clone(),
            config.data_dir.clone(),
        );
        let pins = crate::pins::Pins::new(projects.clone(), events.clone(), config.data_dir.clone());
        let improvements = Arc::new(crate::insights::ReportStore::new(projects.clone(), config.data_dir.clone()));
        let advisor = Arc::new(crate::advisor::Advisor::new(Arc::new(crate::advisor::RulesAdvisor), None, crate::advisor::DecisionLog::new(config.data_dir.clone())));
        advisor.seed(&projects.list().into_iter().map(|p| p.id).collect::<Vec<_>>());
        let shared = Arc::new(crate::shared_library::SharedLibrary::new(&config.data_dir));
        let usage_hold = crate::usage_hold::UsageHold::open(&config.data_dir, crate::usage_hold::DEFAULT_BACKOFF);
        let grants = crate::grants::GrantStore::open(&config.data_dir, crate::grants::GrantsConfig::new(crate::grants::reference_from_env(&config.data_dir)));
        // One attachment store for chats and answers: the question store's.
        let attachments = questions.attachments().clone();
        attachments.sweep_all_unsent();
        let shots = crate::screenshot::store::ShotStore::new(&config.data_dir);
        let leftovers = shots.cleanup();
        if leftovers > 0 {
            tracing::info!("removed {leftovers} screenshot browser profile(s) left by a crash");
        }
        let apps = crate::app_instances::AppInstances::new(&config.data_dir);
        let stale = apps.cleanup();
        if stale > 0 {
            tracing::info!("removed {stale} app instance folder(s) of an earlier run");
        }
        {
            let ev = events.clone();
            apps.set_event_hook(Arc::new(move |project, ty, data| {
                let source = crate::events::EventSource::new(crate::events::EventSourceKind::System, Some("app".into()));
                ev.emit(crate::events::ForgeEvent::new(project, source, ty, data));
            }));
        }
        let inner = Arc::new(Inner {
            speech: Mutex::new(None),
            attachments,
            apps,
            grants,
            reviews,
            usage_hold,
            capturer: RwLock::new(Arc::new(crate::screenshot::BrowserCapturer::new(crate::screenshot::CaptureConfig::default()))),
            shots,
            advisor: RwLock::new(advisor),
            improvements,
            excerpts: Mutex::new(HashMap::new()),
            pins,
            events,
            knowledge,
            projects,
            global,
            questions,
            agent_slots: Arc::new(Semaphore::new(config.max_parallel_agents.max(1))),
            task_slots: Arc::new(Semaphore::new(config.max_parallel_tasks.max(1))),
            config,
            shared,
            store,
            library,
            runtimes: Arc::new(RwLock::new(runtimes)),
            worktrees,
            registry,
            run_questions,
            sessions: Arc::new(ExecSessions::default()),
        });
        let engine = Engine { inner };
        engine.install_improvement_observer();
        engine.load_existing_runs();
        engine.cancel_orphan_reviews();
        engine.watch_usage_hold();
        engine.install_grants();
        Ok(engine)
    }

    /// The local speech service (docs/design/page-speech-local.md), created on first use.
    pub fn speech(&self) -> Arc<crate::speech::SpeechService> {
        let mut slot = self.inner.speech.lock().unwrap();
        slot.get_or_insert_with(|| crate::speech::SpeechService::open(&self.inner.config.data_dir)).clone()
    }

    /// Replace the speech service (server tests register one with a fake transcriber).
    pub fn set_speech(&self, service: Arc<crate::speech::SpeechService>) {
        *self.inner.speech.lock().unwrap() = Some(service);
    }

    /// The Forge-wide usage hold: agent sessions wait while a Claude usage limit is in force
    /// (docs/design/usage-limits.md).
    pub fn usage_hold(&self) -> &Arc<crate::usage_hold::UsageHold> {
        &self.inner.usage_hold
    }

    /// `RunSummary.usage_held` depends on the clock: when the hold changes and when it lapses,
    /// re-send the summaries of runs with waiting nodes (docs/design/usage-limits.md section 6.5).
    /// Needs a Tokio runtime; without one (some tests) nothing is watched.
    fn watch_usage_hold(&self) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        let weak = Arc::downgrade(&self.inner);
        let mut rx = self.inner.usage_hold.subscribe();
        rt.spawn(async move {
            // What the summaries depend on: the hold's end and whether a probe is out.
            let key = |v: &crate::usage_hold::HoldView| (v.hold.as_ref().map(|h| h.until), v.probing);
            let mut last = key(&rx.borrow());
            loop {
                let lapse = {
                    let v = rx.borrow_and_update();
                    v.hold.as_ref().filter(|h| !v.probing && h.until > Utc::now()).map(|h| h.until)
                };
                let sleep = async {
                    match lapse {
                        Some(t) => tokio::time::sleep((t - Utc::now()).to_std().unwrap_or_default()).await,
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    r = rx.changed() => {
                        if r.is_err() {
                            break;
                        }
                        let now = key(&rx.borrow());
                        if now == last {
                            continue; // only the waiting counts changed
                        }
                        last = now;
                    }
                    _ = sleep => {}
                }
                let Some(inner) = weak.upgrade() else { break };
                for h in inner.registry.handles() {
                    let waits = {
                        let st = h.state.lock().unwrap();
                        st.status == RunStatus::Running && st.executions.values().any(|e| e.usage_wait.is_some() || e.subrun.as_ref().is_some_and(|s| s.usage_held))
                    };
                    if waits {
                        h.update_run(|_| {});
                    }
                }
            }
        });
    }

    // -- human reviews (docs/design/human-review.md) -------------------------

    /// The reviews store.
    pub fn reviews(&self) -> &Arc<crate::reviews::ReviewStore> {
        &self.inner.reviews.reviews
    }

    /// This Forge's instance id (the marker written into a checkout under review).
    pub fn instance_id(&self) -> &str {
        &self.inner.reviews.instance_id
    }

    /// Install what the engine asks the backlog about policies (the backlog manager does).
    pub fn set_review_policy_hooks(&self, hooks: Arc<dyn ReviewPolicyHooks>) {
        self.inner.reviews.set_hooks(hooks);
    }

    /// Decide an open review: the single entry point for REST, questions and VS Code.
    pub fn decide_review(&self, scope: &str, id: &str, decision: crate::reviews::Decision, message: Option<String>, actor: &str, via: &str) -> Result<crate::reviews::Review, crate::reviews::ReviewError> {
        self.inner.reviews.decide(scope, id, decision, message, actor, via)
    }

    /// The options a review offers (the labels of its question).
    pub fn review_options(&self, review: &crate::reviews::Review) -> Vec<String> {
        self.inner.reviews.options(review)
    }

    /// The changed files of a change review (empty for a document).
    pub fn review_files(&self, review: &crate::reviews::Review) -> Result<Vec<crate::reviews::ChangedFile>, crate::reviews::ReviewError> {
        self.inner.reviews.files_of(review)
    }

    /// The policy a review step of this run would get now (its `human_review` argument as the input).
    pub fn review_policy(&self, run_id: &str) -> Result<crate::types::review::ResolvedPolicy, EngineError> {
        let h = self.inner.registry.handle(run_id)?;
        let input = h.state.lock().unwrap().arguments.get("human_review").and_then(Value::as_str).map(String::from);
        Ok(self.inner.reviews.resolve_policy(run_id, input.as_deref()))
    }

    /// Set (`None`: clear) the human review policy of a run family, on its root run.
    pub fn set_run_review_policy(&self, run_id: &str, policy: Option<crate::types::review::ReviewPolicy>, actor: &str) -> Result<RunSummary, EngineError> {
        let root = self.inner.reviews.set_run_policy(run_id, policy, actor)?;
        Ok(self.inner.registry.handle(&root)?.state.lock().unwrap().summary())
    }

    /// The root of a run's family (the top-most ancestor).
    pub fn root_run(&self, run_id: &str) -> String {
        self.inner.reviews.root_run(run_id)
    }

    /// Does the run's pipeline (or one it runs as a sub-pipeline) have a `human_review` node?
    pub fn has_review_step(&self, run: &Run) -> bool {
        let library: FileLibrary = match run.project_id.as_deref() {
            Some(p) => self.project_library(p),
            None => self.library(),
        };
        fn walk(spec: &ComponentSpec, lib: &FileLibrary, depth: usize) -> bool {
            let Ok((nodes, _)) = spec.as_graph() else { return false };
            nodes.values().any(|n| {
                n.human_review.is_some()
                    || n.component.as_deref().and_then(|c| lib.get(c)).is_some_and(|c| c.body.human_review.is_some())
                    || (depth < forge_pipeline::validate::MAX_PIPELINE_DEPTH && n.pipeline.as_deref().and_then(|p| lib.get(p)).is_some_and(|p| walk(&p, lib, depth + 1)))
            })
        }
        walk(&run.spec, &library, 0)
    }

    /// After loading the runs: open reviews of runs that are gone or not running are cancelled.
    fn cancel_orphan_reviews(&self) {
        let mut scopes: Vec<String> = self.inner.projects.list().into_iter().map(|p| p.id).collect();
        for h in self.inner.registry.handles() {
            if h.project_id.is_none() {
                scopes.push(crate::reviews::ReviewStore::scope_of(None, &h.id));
            }
        }
        self.inner.reviews.cancel_orphans(&scopes);
    }

    // -- ask a human -------------------------------------------------------

    /// What an agent receives for an event: the header, the text and the data, plus the files a
    /// page event carries (paths, excerpts, framed as untrusted data like chat attachments).
    pub fn event_text(&self, ev: &crate::events::ForgeEvent, text: &str) -> String {
        let mut s = ev.agent_text(text);
        s.push_str(&self.inner.attachments.render_for_agent(&ev.project, &ev.files));
        s
    }

    /// File attachments of chat messages and answers.
    pub fn attachments(&self) -> &Arc<crate::attachments::AttachmentStore> {
        &self.inner.attachments
    }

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

    /// Name, status and worker of an execution, without cloning the run (for pins).
    pub fn exec_facts(&self, run_id: &str, exec_id: &str) -> Result<crate::run_registry::ExecFacts, EngineError> {
        self.inner.registry.exec_facts(run_id, exec_id)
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

    /// The pinned resources (see docs/design/pins.md).
    pub fn pins(&self) -> &Arc<crate::pins::Pins> {
        &self.inner.pins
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
            if run.status == RunStatus::Running && run.parked.is_some() {
                // Parked: it only waited for a human; `resume_parked_runs` picks it up again.
                for e in run.executions.values_mut().filter(|e| e.awaiting_human && !e.status.is_terminal()) {
                    e.human_since = Some(Utc::now());
                }
                // Agent nodes that waited for the usage hold have no live process.
                for e in run.executions.values_mut().filter(|e| e.usage_wait.is_some() && !e.status.is_terminal()) {
                    if let Some(a) = e.agent.as_mut() {
                        a.pid = None;
                        a.accepts_input = false;
                    }
                }
            } else if run.status == RunStatus::Running {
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
            let handle = RunHandle::new(run, self.inner.registry.persister(), self.inner.global.clone());
            self.inner.registry.insert(handle);
        }
    }

    /// Agent slots nobody holds right now (`--max-agents` minus the running agent nodes): a read-only
    /// look for callers that want to leave room for interactive work (a backlog's `yield_to_interactive`).
    pub fn free_agent_slots(&self) -> usize {
        self.inner.agent_slots.available_permits()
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

    /// The neutral view (no project): the shared scope at the latest versions, the library
    /// (the configured `--pipelines` / `--components` directories) and the built-in pipelines,
    /// read afresh.
    pub fn library(&self) -> FileLibrary {
        self.inner.library.as_ref().clone().with_shared(SharedView { root: self.inner.shared.root().to_path_buf(), pins: IndexMap::new() })
    }

    /// Only the built-in pipelines.
    pub fn builtin_library(&self) -> FileLibrary {
        FileLibrary::new(vec![], vec![], BUILTIN_PIPELINES)
    }

    /// The Forge-wide shared pipeline store.
    pub fn shared_library(&self) -> &Arc<crate::shared_library::SharedLibrary> {
        &self.inner.shared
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

    /// The library as seen from a project: its own pipelines first, then the shared scope (at
    /// the project's pins, else the latest versions), the library directories and the built-ins.
    pub fn project_library(&self, project: &str) -> FileLibrary {
        let mut pipeline_dirs = vec![self.inner.projects.pipelines_dir(project)];
        pipeline_dirs.extend(self.inner.config.pipeline_dirs.iter().cloned());
        let pins = self.inner.projects.get(project).map(|p| p.library.pins).unwrap_or_default();
        FileLibrary::new(pipeline_dirs, self.inner.config.component_dirs.clone(), BUILTIN_PIPELINES)
            .with_project_dirs(1)
            .with_shared(SharedView { root: self.inner.shared.root().to_path_buf(), pins })
    }

    /// Only the project's own pipelines.
    pub fn project_pipelines(&self, project: &str) -> FileLibrary {
        FileLibrary::new(vec![self.inner.projects.pipelines_dir(project)], self.inner.config.component_dirs.clone(), &[]).with_project_dirs(1)
    }

    /// Validate pipeline text as it would be validated inside `project`.
    pub fn validate_in_project(&self, project: Option<&str>, text: &str) -> ValidationResult {
        let library = match project {
            Some(p) => Arc::new(self.project_library(p)),
            None => Arc::new(self.library()),
        };
        match parse_component(text) {
            Ok(spec) => {
                // In a project the text is checked as the copy it would become once saved.
                let root = project.and(spec.name.as_deref()).map(|n| format!("project/{n}"));
                let diagnostics = validate_component_as(&spec, library.as_ref(), root.as_deref());
                ValidationResult { graph: forge_pipeline::view::graph_view(&spec, library.as_ref()).ok(), spec: Some(spec), diagnostics, error: None }
            }
            Err(e) => ValidationResult { spec: None, graph: None, diagnostics: vec![], error: Some(e) },
        }
    }

    pub fn agent_runtime_description(&self) -> Option<String> {
        self.inner.runtimes.read().unwrap().get(crate::runtime::DEFAULT_RUNTIME).map(|r| r.describe())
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

    /// The runs of a project that are still running.
    pub fn active_runs_of_project(&self, project: &str) -> Vec<RunSummary> {
        self.inner.registry.active_for_project(project)
    }

    /// Archiving needs the project idle: no active runs and no Prime turn (`prime_busy`; the
    /// engine doesn't know the chats).
    pub fn check_can_archive(&self, project: &str, prime_busy: bool) -> Result<(), ProjectError> {
        if !self.active_runs_of_project(project).is_empty() {
            return Err(ProjectError::Conflict("the project has active runs; wait for them or cancel them first".into()));
        }
        if prime_busy {
            return Err(ProjectError::Conflict("Prime is working; stop it first".into()));
        }
        Ok(())
    }

    /// Archive or restore a project (archiving is refused while it is busy, see
    /// [`Self::check_can_archive`]).
    pub fn archive_project(&self, project: &str, archive: bool, prime_busy: bool) -> Result<Project, ProjectError> {
        if archive {
            self.check_can_archive(project, prime_busy)?;
        }
        self.inner.projects.update(project, |p| p.archived_at = archive.then(chrono::Utc::now)).map_err(|e| ProjectError::Invalid(format!("{e:#}")))
    }

    /// Change a project's settings (see [`ProjectPatch`]) after checking them: the archive guard,
    /// the worktree env, the cleanup templates and the worktrees folder, then what
    /// [`ProjectStore::apply_patch`] checks. One update changes it all.
    pub fn patch_project(&self, project: &str, mut patch: ProjectPatch, prime_busy: bool) -> Result<Project, ProjectError> {
        let current = self.inner.projects.get(project).ok_or_else(|| ProjectError::NotFound(format!("project `{project}` not found")))?;
        if patch.archived == Some(true) && current.archived_at.is_none() {
            self.check_can_archive(project, prime_busy)?;
        }
        if let Some(env) = &patch.worktree_env {
            crate::worktrees::validate_worktree_env(env).map_err(ProjectError::Invalid)?;
        }
        if let Some(v) = &patch.library {
            self.check_library_patch(&current, v)?;
        }
        if let Some(list) = &patch.worktree_seed {
            let has_target = patch.worktree_env.as_ref().unwrap_or(&current.worktree_env).contains_key("CARGO_TARGET_DIR");
            self.inner.worktrees.validate_worktree_seed(project, list, has_target).map_err(ProjectError::Invalid)?;
        }
        if let Some(list) = &patch.pin_roots {
            let data_dir = self.cleanup_protected(&current).first().cloned();
            patch.pin_roots = Some(crate::pin_roots::validate_pin_roots(data_dir.as_deref(), list).map_err(ProjectError::Invalid)?);
        }
        if let Some(list) = &patch.worktree_cleanup {
            self.validate_worktree_cleanup(project, list).map_err(ProjectError::Invalid)?;
        }
        let worktrees_dir = match &patch.worktrees_dir {
            Some(d) => Some(self.validate_worktrees_dir(project, d).map_err(ProjectError::Invalid)?),
            None => None,
        };
        self.inner.projects.apply_patch(project, patch, worktrees_dir)
    }

    /// Create a project: the workspace (default: the configured one) must be a folder; a session
    /// file to resume is installed into it first, so a bad one creates nothing. Returns the project
    /// and the installed session id (the caller hands it to the chat). Errors are messages.
    pub fn create_project(&self, new: NewProject) -> Result<(Project, Option<String>), String> {
        let workspace = new.workspace.unwrap_or_else(|| self.inner.config.default_workspace.clone());
        if !workspace.is_dir() {
            return Err(format!("workspace `{}` is not a directory", workspace.display()));
        }
        let canonical = std::fs::canonicalize(&workspace).map_err(|e| e.to_string())?.to_string_lossy().to_string();
        let workspace = PathBuf::from(crate::util::paths::strip_verbatim(&canonical));
        let resumed = match &new.resume_file {
            Some((file, expected)) => Some(crate::sessions::install_session_file(&workspace, file, expected.as_deref()).map_err(|e| format!("{e:#}"))?),
            None => None,
        };
        let project = self.inner.projects.create(&new.name, new.description, &workspace, Some(new.created_by)).map_err(|e| format!("{e:#}"))?;
        Ok((project, resumed))
    }

    /// The status of a run, if it exists.
    pub fn run_status(&self, run_id: &str) -> Option<RunStatus> {
        self.inner.registry.run_status(run_id)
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

    /// The direct child runs (sub-runs) of a run, oldest first.
    pub fn child_runs(&self, run_id: &str) -> Vec<RunSummary> {
        self.inner.registry.child_summaries(run_id)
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
        self.finish_placement(&mut plan)?;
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
        // The pipeline: its base name (what by-name checks and the UI use), its canonical id
        // (`project/x`, `shared/x@3`, ...) and the spec.
        let (pipeline_name, pipeline_source, spec) = match (&req.pipeline, &req.yaml) {
            // A child run: its parent's snapshot, still named, so the by-name checks below apply.
            (Some(name), None) if req.resolved.is_some() => {
                let source = req.resolved_source.clone().or_else(|| library.canonical_pipeline(name).ok());
                (base_name(name).to_string(), source, req.resolved.clone().unwrap())
            }
            (Some(name), None) => {
                let detail = match library.pipeline(name) {
                    Some(d) => d,
                    None => {
                        let why = library.resolve_error(name).unwrap_or_else(|| format!("pipeline `{name}` not found"));
                        return Err(if why.ends_with("not found") { EngineError::NotFound(why) } else { invalid(why) });
                    }
                };
                let spec = detail.spec.ok_or_else(|| EngineError::Invalid {
                    message: format!("pipeline `{name}` failed to parse"),
                    diagnostics: detail.diagnostics.clone(),
                })?;
                (base_name(name).to_string(), Some(detail.canonical), spec)
            }
            (None, Some(text)) => {
                let spec = parse_component(text).map_err(invalid)?;
                (spec.name.clone().unwrap_or_else(|| "inline".into()), None, spec)
            }
            _ => return Err(invalid("give exactly one of `pipeline` or `yaml`")),
        };
        if req.parent.is_some() && req.pipeline.is_none() {
            return Err(invalid("a sub-run starts a pipeline by name"));
        }
        if let Some(parent) = &req.parent {
            // Never the requested spelling: `project/x` and plain `x` are one pipeline.
            let id = pipeline_source.clone().unwrap_or_else(|| pipeline_name.clone());
            check_child_nesting(parent, &id).map_err(invalid)?;
        }

        let diagnostics = validate_component_as(&spec, library.as_ref(), pipeline_source.as_deref());
        if diagnostics.iter().any(is_blocking) {
            return Err(EngineError::Invalid { message: "pipeline is invalid".into(), diagnostics });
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
        // `scope: all` stays a run of its own: never a sub-run, whoever started the parent.
        let insights_scope = crate::insights::scope::resolve_scope(&pipeline_name, req.yaml.is_some(), &arguments, project.as_ref(), req.insights_all && req.parent.is_none()).map_err(invalid)?;
        // The all-projects analysis runs without a project and has its analyst built in (see `run_agent`).
        if project.is_none() && insights_scope != Some(crate::model::InsightsScope::All) && uses_workers(&spec, library.as_ref()) {
            return Err(invalid("`role:` agent nodes only work in a project run (pass `project`)"));
        }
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
            pipeline_source,
            spec,
            arguments,
            worktree,
            workspace,
            label: req.label.clone().filter(|l| !l.trim().is_empty()),
            created_by: req.created_by.clone(),
            origin: req.origin.clone().unwrap_or(if req.parent.is_some() { RunOrigin::Subpipeline } else { RunOrigin::User }),
            trigger: req.trigger.clone(),
            insights_scope,
            parent: req.parent.clone(),
            toolchain: None,
            backlog_item: req.backlog_item.clone().filter(|b| !b.trim().is_empty()),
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
        let RunPlan { project, library, pipeline_name, pipeline_source, spec, arguments, worktree, workspace, label, created_by, origin, trigger, insights_scope, parent, toolchain, backlog_item } = plan;
        // A child run belongs to its parent's backlog item and shares its base commit.
        let parent_run = parent.as_ref().and_then(|p| self.inner.registry.find(&p.run_id)).map(|h| {
            let st = h.state.lock().unwrap();
            (st.backlog_item.clone(), st.base_commit.clone())
        });
        let (backlog_item, base_commit) = match parent_run {
            Some((item, base)) => (item.or(backlog_item), base),
            None => (backlog_item, crate::reviews::git::head_commit(&workspace)),
        };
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
            pipeline_source,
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
            // A sub-run started while its parent is paused starts paused.
            paused: parent.as_ref().and_then(|p| self.inner.registry.find(&p.run_id)).is_some_and(|h| *h.paused_tx.borrow()),
            created_at: Utc::now(),
            ended_at: None,
            error: None,
            outputs: Value::Null,
            executions,
            insights_scope,
            review_policy: None,
            backlog_item,
            base_commit,
            parked: None,
            parent,
        };
        let handle = RunHandle::new(run.clone(), self.inner.registry.persister(), self.inner.global.clone());
        handle.persist_snapshot();
        let _ = self.inner.global.send(GlobalEvent::Run(run.summary()));
        self.inner.registry.insert(handle.clone());

        let all_projects: Vec<String> = if insights_scope == Some(crate::model::InsightsScope::All) { self.inner.projects.list().into_iter().filter(|p| p.archived_at.is_none()).map(|p| p.id).collect() } else { vec![] };
        let insights_projects = crate::insights::scope::projects_env(insights_scope, project.as_ref().map(|p| p.id.as_str()), &all_projects);
        // FORGE_CMD_* and toolchain.env first, so the worktree env (more specific) wins.
        let mut extra_env = toolchain.as_ref().map(|t| t.run_env()).unwrap_or_default();
        extra_env.extend(worktree.map(|(_, env)| env).unwrap_or_default());
        let ctx = self.run_ctx(handle, workspace, library, extra_env, insights_projects);
        if let Some(tc) = &toolchain {
            // Once per run, on the root execution: which commands its nodes get, and from where.
            ctx.sink(ROOT_EXECUTION_ID).system(tc.log_line());
        }
        let inner = self.inner.clone();
        let run_id = id.clone();
        tokio::spawn(async move {
            drive_run(ctx, spec, Value::Object(arguments)).await;
            // The analysis agent's excerpt count of a finished run is not needed any more.
            inner.excerpts.lock().unwrap().remove(&run_id);
        });
        run
    }

    /// What a run's nodes work with.
    fn run_ctx(&self, handle: Arc<RunHandle>, workspace: PathBuf, library: Arc<FileLibrary>, extra_env: Vec<(String, String)>, insights_projects: String) -> Arc<RunCtx> {
        let worktree = handle.state.lock().unwrap().worktree.clone().unwrap_or_default();
        Arc::new(RunCtx {
            run: handle,
            worktree,
            sessions: self.inner.sessions.clone(),
            slots: Slots { agent: self.inner.agent_slots.clone(), task: self.inner.task_slots.clone() },
            projects: self.inner.projects.clone(),
            knowledge: self.inner.knowledge.clone(),
            questions: self.inner.questions.clone(),
            store: self.inner.store.clone(),
            events: self.inner.events.clone(),
            runtimes: self.inner.runtimes.clone(),
            workspace,
            library,
            extra_env,
            insights_projects,
            advisor: self.inner.advisor.read().unwrap().clone(),
            children: Arc::new(EngineChildren(Arc::downgrade(&self.inner))),
            reviews: self.inner.reviews.clone(),
            park_check: Arc::new(tokio::sync::Notify::new()),
            usage_hold: self.inner.usage_hold.clone(),
            apps: self.inner.apps.clone(),
            usage_changed: tokio::sync::watch::channel(0).0,
        })
    }

    /// Resume the runs that were parked (only waiting for a human) when Forge stopped
    /// (docs/design/human-review.md section 6). Call once at startup, inside a Tokio runtime,
    /// after the backlogs are loaded. Returns how many runs were resumed.
    pub fn resume_parked_runs(&self) -> usize {
        let mut n = 0;
        for handle in self.inner.registry.handles() {
            let run = {
                let st = handle.state.lock().unwrap();
                if st.status != RunStatus::Running || st.parked.is_none() {
                    continue;
                }
                st.clone()
            };
            let cp = run.parked.clone().unwrap();
            let project = run.project_id.as_deref().and_then(|p| self.inner.projects.get(p));
            let library: Arc<FileLibrary> = match &project {
                Some(p) => Arc::new(self.project_library(&p.id)),
                None => Arc::new(self.library()),
            };
            // As at launch: FORGE_CMD_* and toolchain.env first, then the worktree env.
            let workspace = PathBuf::from(&run.workspace);
            let wt = match (&project, run.worktree.as_deref()) {
                (Some(p), Some(id)) => p.worktrees.get(id).cloned(),
                _ => None,
            };
            let mut extra_env = project
                .as_ref()
                .and_then(|p| crate::toolchain::effective(&p.toolchain, &workspace, &toolchain::scope(wt.as_ref(), &workspace)).ok())
                .map(|t| t.run_env())
                .unwrap_or_default();
            if let (Some(p), Some(w)) = (&project, &wt) {
                extra_env.extend(crate::worktrees::run_env(p, w).unwrap_or_default());
            }
            let insights_projects = crate::insights::scope::projects_env(run.insights_scope, project.as_ref().map(|p| p.id.as_str()), &[]);
            let ctx = self.run_ctx(handle, workspace, library, extra_env, insights_projects);
            tokio::spawn(resume_run(ctx, run.spec, run.arguments, cp));
            n += 1;
        }
        if n > 0 {
            tracing::info!("resumed {n} parked run(s) waiting for a human review or the usage limit");
        }
        n
    }
}

/// What `Engine::create_project` needs.
pub struct NewProject {
    pub name: String,
    pub description: Option<String>,
    /// The workspace folder; `None`: the configured default.
    pub workspace: Option<PathBuf>,
    /// A Claude Code session file to resume in the new project (path and the session id it
    /// must have), already looked up by the caller.
    pub resume_file: Option<(PathBuf, Option<String>)>,
    pub created_by: String,
}

/// A run that passed every check and is ready to [`Engine::launch`].
pub struct RunPlan {
    project: Option<Project>,
    library: Arc<FileLibrary>,
    pipeline_name: String,
    /// The canonical id of the pipeline (`None` for inline pipelines).
    pipeline_source: Option<String>,
    spec: ComponentSpec,
    arguments: Map<String, Value>,
    worktree: Option<(Worktree, Vec<(String, String)>)>,
    workspace: PathBuf,
    label: Option<String>,
    created_by: Option<String>,
    origin: RunOrigin,
    trigger: Option<crate::events::TriggerCause>,
    insights_scope: Option<crate::model::InsightsScope>,
    parent: Option<RunParent>,
    /// The project's effective toolchain at the final placement ([`Engine::finish_placement`]); `None`
    /// for project-less runs and plans that only `plan_run` made.
    toolchain: Option<crate::toolchain::EffectiveToolchain>,
    backlog_item: Option<String>,
}

fn dunce_canonicalize(p: &Path) -> PathBuf {
    // Strip the `\\?\` verbatim prefix Windows adds; tools choke on it.
    crate::util::paths::clean_verbatim(std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))
}

/// The runtime guard for a sub-run of the pipeline with canonical id `child_id`: no pipeline may
/// reach itself and nesting stays within the validated depth. Validation alone isn't enough: a
/// parent snapshots only the pipelines it references directly, and a project copy can change
/// before a grandchild starts. Chain entries written before canonical ids (no `/`) are compared
/// by base name, so a run in flight across an upgrade stays guarded.
pub(crate) fn check_child_nesting(parent: &RunParent, child_id: &str) -> std::result::Result<(), String> {
    let trail = || parent.chain.iter().map(String::as_str).chain(std::iter::once(child_id)).collect::<Vec<_>>().join(" → ");
    let same = |n: &String| if n.contains('/') { n == child_id } else { n.as_str() == base_name(child_id) };
    if parent.chain.iter().any(same) {
        return Err(format!("pipeline cycle: {}", trail()));
    }
    if parent.depth as usize > forge_pipeline::validate::MAX_PIPELINE_DEPTH {
        return Err(format!("pipelines nest deeper than {} levels: {}", forge_pipeline::validate::MAX_PIPELINE_DEPTH, trail()));
    }
    Ok(())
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

/// True if any agent node (inline or in a referenced component) uses `role:` (or its alias `worker:`).
fn uses_workers(spec: &ComponentSpec, library: &FileLibrary) -> bool {
    let Ok((nodes, _)) = spec.as_graph() else { return false };
    nodes.values().any(|n| match &n.component {
        Some(c) => library.get(c).is_some_and(|c| c.body.agent.as_ref().is_some_and(|a| a.worker.is_some())),
        None => n.agent.as_ref().is_some_and(|a| a.worker.is_some()),
    })
}

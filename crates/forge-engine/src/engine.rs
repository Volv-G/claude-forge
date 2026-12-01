//! The engine: owns runs, executes their graphs, and exposes control/observe APIs.

use crate::library::FileLibrary;
use crate::projects::{ProjectStore, WorkerDefaults};
use crate::model::*;
use crate::process;
use crate::runtime::claude_code::ClaudeCodeRuntime;
use crate::runtime::{AgentError, AgentIo, AgentRequest, AgentRuntime, AgentSink};
use crate::store::Store;
use anyhow::{anyhow, Result};
use chrono::Utc;
use forge_core::expr::truthy;
use forge_core::graph::{resolve_node, InputDef, InputSource, NodeImpl, ResolvedNode};
use forge_core::template::render_str;
use forge_core::validate::{is_blocking, validate_component, ComponentLibrary, Diagnostic};
use forge_core::wire::{parse_wire, resolve_path, WireRef, PIPELINE};
use forge_core::{parse_component, AgentImpl, ComponentSpec, NodeKind, OutputSpec, TaskImpl, ValueType};
use futures::future::BoxFuture;
use futures::FutureExt;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc, watch, Semaphore};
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
    /// Who started the run. Set by the server from the authenticated user,
    /// never taken from the request body.
    #[serde(skip)]
    pub created_by: Option<String>,
    /// `user` (default) or `prime`. Set by the server, never from the body.
    #[serde(skip)]
    pub origin: Option<String>,
}

/// Engine-wide event feed (all runs), for project chats and dashboards.
#[derive(Debug, Clone)]
pub enum GlobalEvent {
    Run(RunSummary),
    Execution { run_id: String, project_id: Option<String>, origin: Option<String>, execution: Box<Execution> },
}

#[derive(Debug)]
pub enum EngineError {
    NotFound(String),
    Invalid { message: String, diagnostics: Vec<Diagnostic> },
    Conflict(String),
    Internal(anyhow::Error),
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EngineError::NotFound(m) | EngineError::Conflict(m) => write!(f, "{m}"),
            EngineError::Invalid { message, .. } => write!(f, "{message}"),
            EngineError::Internal(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for EngineError {}

impl From<anyhow::Error> for EngineError {
    fn from(e: anyhow::Error) -> Self {
        EngineError::Internal(e)
    }
}

fn invalid(message: impl Into<String>) -> EngineError {
    EngineError::Invalid { message: message.into(), diagnostics: vec![] }
}

#[derive(Debug, Clone, Serialize)]
pub struct ValidationResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spec: Option<ComponentSpec>,
    /// Resolved nodes/ports/wires for rendering (absent if a node can't be resolved).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graph: Option<forge_core::view::GraphView>,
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
    runtimes: HashMap<String, Arc<dyn AgentRuntime>>,
    runs: RwLock<IndexMap<String, Arc<RunHandle>>>,
    agent_slots: Arc<Semaphore>,
    task_slots: Arc<Semaphore>,
    projects: Arc<ProjectStore>,
    global: broadcast::Sender<GlobalEvent>,
}

impl Engine {
    pub fn new(config: EngineConfig) -> Result<Self> {
        let store = Store::new(&config.data_dir)?;
        let library = Arc::new(FileLibrary {
            pipeline_dirs: config.pipeline_dirs.clone(),
            component_dirs: config.component_dirs.clone(),
        });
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
        let inner = Arc::new(Inner {
            projects,
            global,
            agent_slots: Arc::new(Semaphore::new(config.max_parallel_agents.max(1))),
            task_slots: Arc::new(Semaphore::new(config.max_parallel_tasks.max(1))),
            config,
            store,
            library,
            runtimes,
            runs: RwLock::new(IndexMap::new()),
        });
        let engine = Engine { inner };
        engine.load_existing_runs();
        Ok(engine)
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
                        if let Some(a) = e.agent.as_mut() {
                            a.accepts_input = false;
                            a.pid = None;
                        }
                    }
                }
                let _ = self.inner.store.save_run(&run);
            }
            let handle = RunHandle::new(run, self.inner.store.clone(), self.inner.global.clone());
            self.inner.runs.write().unwrap().insert(handle.id.clone(), handle);
        }
    }

    pub fn config(&self) -> &EngineConfig {
        &self.inner.config
    }

    pub fn library(&self) -> &FileLibrary {
        &self.inner.library
    }

    pub fn projects(&self) -> &Arc<ProjectStore> {
        &self.inner.projects
    }

    /// Feed of run/execution updates across all runs.
    pub fn subscribe_global(&self) -> broadcast::Receiver<GlobalEvent> {
        self.inner.global.subscribe()
    }

    pub fn agent_runtime(&self, name: &str) -> Option<Arc<dyn AgentRuntime>> {
        self.inner.runtimes.get(name).cloned()
    }

    /// The library as seen from a project: its own pipelines first.
    pub fn project_library(&self, project: &str) -> FileLibrary {
        let mut pipeline_dirs = vec![self.inner.projects.pipelines_dir(project)];
        pipeline_dirs.extend(self.inner.config.pipeline_dirs.iter().cloned());
        FileLibrary { pipeline_dirs, component_dirs: self.inner.config.component_dirs.clone() }
    }

    /// Only the project's own pipelines.
    pub fn project_pipelines(&self, project: &str) -> FileLibrary {
        FileLibrary { pipeline_dirs: vec![self.inner.projects.pipelines_dir(project)], component_dirs: self.inner.config.component_dirs.clone() }
    }

    /// Validate pipeline text as it would be validated inside `project`.
    pub fn validate_in_project(&self, project: Option<&str>, text: &str) -> ValidationResult {
        let library = match project {
            Some(p) => Arc::new(self.project_library(p)),
            None => self.inner.library.clone(),
        };
        match parse_component(text) {
            Ok(spec) => {
                let diagnostics = validate_component(&spec, library.as_ref());
                ValidationResult { graph: forge_core::view::graph_view(&spec, library.as_ref()).ok(), spec: Some(spec), diagnostics, error: None }
            }
            Err(e) => ValidationResult { spec: None, graph: None, diagnostics: vec![], error: Some(e) },
        }
    }

    pub fn agent_runtime_description(&self) -> Option<String> {
        self.inner.runtimes.get("claude-code").map(|r| r.describe())
    }

    pub fn validate_text(&self, text: &str) -> ValidationResult {
        match parse_component(text) {
            Ok(spec) => {
                let diagnostics = validate_component(&spec, self.inner.library.as_ref());
                ValidationResult { graph: forge_core::view::graph_view(&spec, self.inner.library.as_ref()).ok(), spec: Some(spec), diagnostics, error: None }
            }
            Err(e) => ValidationResult { spec: None, graph: None, diagnostics: vec![], error: Some(e) },
        }
    }

    pub fn list_runs(&self) -> Vec<RunSummary> {
        let runs = self.inner.runs.read().unwrap();
        runs.values().rev().map(|h| h.state.lock().unwrap().summary()).collect()
    }

    fn handle(&self, run_id: &str) -> Result<Arc<RunHandle>, EngineError> {
        self.inner
            .runs
            .read()
            .unwrap()
            .get(run_id)
            .cloned()
            .ok_or_else(|| EngineError::NotFound(format!("run `{run_id}` not found")))
    }

    pub fn get_run(&self, run_id: &str) -> Result<Run, EngineError> {
        Ok(self.handle(run_id)?.state.lock().unwrap().clone())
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
        Ok(self.inner.store.read_log(run_id, exec_id))
    }

    pub fn cancel_run(&self, run_id: &str, actor: &str) -> Result<RunSummary, EngineError> {
        let h = self.handle(run_id)?;
        if h.state.lock().unwrap().status.is_terminal() {
            return Err(EngineError::Conflict("run has already finished".into()));
        }
        h.log(ROOT_EXECUTION_ID, LogBody::System { text: format!("run cancelled by {actor}") });
        h.cancel.cancel();
        // Wake a paused scheduler so it can observe the cancellation.
        let _ = h.paused_tx.send_replace(false);
        let summary = h.state.lock().unwrap().summary();
        Ok(summary)
    }

    pub fn set_paused(&self, run_id: &str, paused: bool, actor: &str) -> Result<RunSummary, EngineError> {
        let h = self.handle(run_id)?;
        if h.state.lock().unwrap().status.is_terminal() {
            return Err(EngineError::Conflict("run has already finished".into()));
        }
        h.log(ROOT_EXECUTION_ID, LogBody::System { text: format!("run {} by {actor}", if paused { "paused" } else { "resumed" }) });
        let _ = h.paused_tx.send_replace(paused);
        h.update_run(|r| r.paused = paused);
        let summary = h.state.lock().unwrap().summary();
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
        tx.send(text).map_err(|_| EngineError::Conflict("agent session no longer accepts input".into()))
    }

    pub fn start_run(&self, req: StartRunRequest) -> Result<Run, EngineError> {
        let project = match req.project.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => Some(self.inner.projects.get(id).ok_or_else(|| EngineError::NotFound(format!("project `{id}` not found")))?),
            None => None,
        };
        if let Some(p) = project.as_ref().filter(|p| p.archived_at.is_some()) {
            return Err(EngineError::Conflict(format!("project `{}` is archived; restore it to start runs", p.id)));
        }
        let library: Arc<FileLibrary> = match &project {
            Some(p) => Arc::new(self.project_library(&p.id)),
            None => self.inner.library.clone(),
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

        let workspace = match req.workspace.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(w) => PathBuf::from(w),
            None => match &project {
                Some(p) => PathBuf::from(&p.workspace),
                None => self.inner.config.default_workspace.clone(),
            },
        };
        if !workspace.is_dir() {
            return Err(invalid(format!("workspace `{}` is not a directory", workspace.display())));
        }
        let workspace = dunce_canonicalize(&workspace);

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
            label: req.label.clone().filter(|l| !l.trim().is_empty()),
            created_by: req.created_by.clone(),
            project_id: project.as_ref().map(|p| p.id.clone()),
            origin: Some(req.origin.clone().unwrap_or_else(|| "user".into())),
            spec: spec.clone(),
            graph: forge_core::view::graph_view(&spec, library.as_ref()).ok(),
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
        self.inner.runs.write().unwrap().insert(id.clone(), handle.clone());

        let ctx = Arc::new(RunCtx { inner: self.inner.clone(), run: handle.clone(), workspace, library });
        tokio::spawn(drive_run(ctx, spec, Value::Object(arguments)));
        Ok(run)
    }
}

fn dunce_canonicalize(p: &Path) -> PathBuf {
    let c = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    // Strip the `\\?\` verbatim prefix Windows adds; tools choke on it.
    let s = c.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => c,
    }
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

// ---------------------------------------------------------------------------
// Run handle: state + events + persistence
// ---------------------------------------------------------------------------

struct ExecControl {
    cancel: CancellationToken,
    input: Option<mpsc::UnboundedSender<String>>,
}

enum Persist {
    Snapshot,
    Log(String, LogEntry),
    Raw(String, String),
}

pub struct RunHandle {
    pub id: String,
    project_id: Option<String>,
    origin: Option<String>,
    global: broadcast::Sender<GlobalEvent>,
    state: Mutex<Run>,
    seq: AtomicU64,
    events: broadcast::Sender<EventEnvelope>,
    cancel: CancellationToken,
    paused_tx: watch::Sender<bool>,
    controls: Mutex<HashMap<String, ExecControl>>,
    persist: std::sync::mpsc::Sender<Persist>,
}

impl RunHandle {
    fn new(run: Run, store: Store, global: broadcast::Sender<GlobalEvent>) -> Arc<Self> {
        let (events, _) = broadcast::channel(8192);
        let (paused_tx, _) = watch::channel(run.paused);
        let (ptx, prx) = std::sync::mpsc::channel::<Persist>();
        let handle = Arc::new(RunHandle {
            id: run.id.clone(),
            project_id: run.project_id.clone(),
            origin: run.origin.clone(),
            global,
            state: Mutex::new(run),
            seq: AtomicU64::new(0),
            events,
            cancel: CancellationToken::new(),
            paused_tx,
            controls: Mutex::new(HashMap::new()),
            persist: ptx,
        });
        // Persistence thread: appends logs in order, coalesces snapshots.
        let weak = Arc::downgrade(&handle);
        let run_id = handle.id.clone();
        std::thread::Builder::new()
            .name(format!("persist-{run_id}"))
            .spawn(move || {
                while let Ok(first) = prx.recv() {
                    let mut snapshot = false;
                    let mut batch = vec![first];
                    while let Ok(more) = prx.try_recv() {
                        batch.push(more);
                    }
                    for m in batch {
                        match m {
                            Persist::Snapshot => snapshot = true,
                            Persist::Log(exec, entry) => {
                                if let Err(e) = store.append_log(&run_id, &exec, &entry) {
                                    tracing::warn!("log write failed: {e}");
                                }
                            }
                            Persist::Raw(exec, line) => {
                                let _ = store.append_raw(&run_id, &exec, &line);
                            }
                        }
                    }
                    if snapshot {
                        let Some(h) = weak.upgrade() else { break };
                        let run = h.state.lock().unwrap().clone();
                        drop(h);
                        if let Err(e) = store.save_run(&run) {
                            tracing::warn!("snapshot write failed: {e}");
                        }
                    }
                }
            })
            .expect("spawn persistence thread");
        handle
    }

    fn emit_locked(&self, event: RunEvent) {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.events.send(EventEnvelope { seq, run_id: self.id.clone(), event });
    }

    fn persist_snapshot(&self) {
        let _ = self.persist.send(Persist::Snapshot);
    }

    fn update_run(&self, f: impl FnOnce(&mut Run)) {
        let mut st = self.state.lock().unwrap();
        f(&mut st);
        let summary = st.summary();
        self.emit_locked(RunEvent::Run { run: summary.clone() });
        drop(st);
        self.persist_snapshot();
        let _ = self.global.send(GlobalEvent::Run(summary));
    }

    fn insert_exec(&self, exec: Execution) {
        let mut st = self.state.lock().unwrap();
        st.executions.insert(exec.id.clone(), exec.clone());
        self.emit_locked(RunEvent::Execution { execution: exec.clone() });
        drop(st);
        self.persist_snapshot();
        self.emit_global_exec(exec);
    }

    fn update_exec(&self, exec_id: &str, f: impl FnOnce(&mut Execution)) {
        let mut st = self.state.lock().unwrap();
        let Some(e) = st.executions.get_mut(exec_id) else { return };
        f(e);
        let snapshot = e.clone();
        self.emit_locked(RunEvent::Execution { execution: snapshot.clone() });
        drop(st);
        self.persist_snapshot();
        self.emit_global_exec(snapshot);
    }

    fn emit_global_exec(&self, execution: Execution) {
        if self.global.receiver_count() > 0 {
            let _ = self.global.send(GlobalEvent::Execution {
                run_id: self.id.clone(),
                project_id: self.project_id.clone(),
                origin: self.origin.clone(),
                execution: Box::new(execution),
            });
        }
    }

    fn log(&self, exec_id: &str, body: LogBody) {
        let st = self.state.lock().unwrap();
        let entry = LogEntry { seq: self.seq.load(Ordering::SeqCst) + 1, ts: Utc::now(), body };
        self.emit_locked(RunEvent::Log { execution_id: exec_id.to_string(), entry: entry.clone() });
        drop(st);
        let _ = self.persist.send(Persist::Log(exec_id.to_string(), entry));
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
    /// An `any` node's current outputs are all skipped.
    out_skipped: bool,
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
    Run { inputs: Map<String, Value>, stamp: Stamp, consumed: HashMap<String, u64> },
    Fire { source: String, value: Value, stamp: Stamp, consumed: HashMap<String, u64> },
    Exhaust { stamp: Stamp, consumed: HashMap<String, u64> },
}

struct Sched {
    nodes: IndexMap<String, NodeRt>,
    vals: HashMap<(String, String), Val>,
    seq: u64,
    /// Output values of the pipeline: name -> wire (or literal).
    output_values: IndexMap<String, Value>,
}

impl Sched {
    fn build(ctx: &RunCtx, spec: &ComponentSpec, arguments: &Value) -> Result<Sched, String> {
        let (nodes, output_values) = spec.as_graph()?;
        let mut rts: IndexMap<String, NodeRt> = IndexMap::new();
        for (id, node) in &nodes {
            let rn = resolve_node(node, ctx.library.as_ref()).map_err(|e| format!("node `{id}`: {e}"))?;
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
                    out_skipped: false,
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
        Ok(Sched { nodes: rts, vals, seq: 1, output_values })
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

    /// Decide what (if anything) a node should do now.
    fn plan(&self, id: &str, paused: bool) -> Step {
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
        let mut skip: Option<String> = None;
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
                        return Step::Idle;
                    }
                    inputs.insert(def.name.clone(), default);
                }
                Src::Skipped(seq, st) => {
                    fresh |= seq > n.consumed.get(&def.name).copied().unwrap_or(0);
                    consumed.insert(def.name.clone(), seq);
                    stamps.push(st);
                    if def.required {
                        skip.get_or_insert_with(|| format!("input `{}` is wired to a skipped output", def.name));
                    } else {
                        inputs.insert(def.name.clone(), default);
                    }
                }
                Src::Value(v, seq, st) => {
                    fresh |= seq > n.consumed.get(&def.name).copied().unwrap_or(0);
                    consumed.insert(def.name.clone(), seq);
                    stamps.push(st);
                    if def.name == "enabled" && !is_truthy(Some(&v)) {
                        skip.get_or_insert_with(|| "`enabled` is false".into());
                    }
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
        if n.upstream.iter().any(|u| self.nodes.get(u).is_some_and(|x| x.running)) {
            return Step::Idle;
        }
        // Waves: every input that descends from an `any` node must carry the same
        // count for it, and never an older one than already consumed.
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
            if c < n.consumed_stamp.get(k).copied().unwrap_or(0) {
                return Step::Idle;
            }
            stamp.insert(k.clone(), c);
        }
        if let Some(reason) = skip {
            return Step::Skip { reason, stamp, consumed };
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
        let mut consumed: HashMap<String, u64> = HashMap::new();
        let mut best: Option<(u64, String, Value, Stamp)> = None;
        let mut skipped_arrival = false;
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
                    if seq > done {
                        consumed.insert(def.name.clone(), seq);
                        skipped_arrival = true;
                        merge_stamp(&mut skipped_stamp, &st);
                    }
                }
                Src::Value(v, seq, st) => {
                    all_skipped = false;
                    if seq > done && best.as_ref().is_none_or(|b| seq < b.0) {
                        best = Some((seq, def.name.clone(), v, st));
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
        if skipped_arrival {
            if all_skipped && any_wire && !n.out_skipped {
                return Step::Skip { reason: "every input was skipped".into(), stamp: skipped_stamp, consumed };
            }
            return Step::Consume { consumed };
        }
        Step::Idle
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

async fn drive_run(ctx: Arc<RunCtx>, spec: ComponentSpec, arguments: Value) {
    let cancel = ctx.run.cancel.clone();
    let mut sched = match Sched::build(&ctx, &spec, &arguments) {
        Ok(s) => s,
        Err(e) => {
            ctx.sink(ROOT_EXECUTION_ID).system(format!("invalid graph: {e}"));
            return finish_run(&ctx, ExecStatus::Failed, Value::Null, Some(e));
        }
    };
    let ids: Vec<String> = sched.nodes.keys().cloned().collect();
    let mut joinset: JoinSet<(String, Outcome)> = JoinSet::new();
    let mut paused_rx = ctx.run.paused_tx.subscribe();
    let (mut failed, mut cancelled) = (false, false);
    let mut guard_error: Option<String> = None;

    loop {
        let paused = *paused_rx.borrow_and_update();
        let mut held = false;
        let mut progressed = true;
        while progressed && !cancel.is_cancelled() {
            progressed = false;
            held = false;
            for id in &ids {
                match sched.plan(id, paused) {
                    Step::Idle => {}
                    Step::Held => held = true,
                    Step::Consume { consumed } => {
                        sched.nodes.get_mut(id).unwrap().consumed.extend(consumed);
                        progressed = true;
                    }
                    Step::Skip { reason, stamp, consumed } => {
                        sched.skip(&ctx, id, Some(reason), stamp, consumed);
                        progressed = true;
                    }
                    step @ (Step::Fire { .. } | Step::Exhaust { .. }) => {
                        if let Some(e) = sched.fire(&ctx, id, step) {
                            failed = true;
                            guard_error.get_or_insert(e);
                        }
                        progressed = true;
                    }
                    Step::Run { inputs, stamp, consumed } => {
                        sched.take(id, consumed, &stamp);
                        let n = sched.nodes.get_mut(id).unwrap();
                        n.activations += 1;
                        n.running = true;
                        n.run_stamp = stamp;
                        let (activation, rn) = (n.activations, n.rn.clone());
                        let exec = sched.new_exec(id, activation);
                        let exec_id = exec.id.clone();
                        ctx.run.insert_exec(exec);
                        let fut = exec_node(ctx.clone(), exec_id, rn, inputs, cancel.child_token());
                        let id2 = id.clone();
                        joinset.spawn(async move {
                            let out = AssertUnwindSafe(fut)
                                .catch_unwind()
                                .await
                                .unwrap_or_else(|_| Outcome::failed(Value::Null, "internal error: executor panicked"));
                            (id2, out)
                        });
                        progressed = true;
                    }
                }
            }
        }

        if joinset.is_empty() {
            if cancel.is_cancelled() || !held {
                break;
            }
            // Paused with work waiting: wait for resume (or cancel).
            tokio::select! {
                _ = paused_rx.changed() => {}
                _ = cancel.cancelled() => {}
            }
            continue;
        }

        tokio::select! {
            Some(res) = joinset.join_next() => {
                if let Ok((id, outcome)) = res {
                    match outcome.status {
                        ExecStatus::Failed => failed = true,
                        ExecStatus::Cancelled => cancelled = true,
                        _ => {}
                    }
                    sched.complete(&id, &outcome);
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
    for (name, path) in &output_paths {
        cmd.env(format!("FORGE_OUTPUT_{}", env_key(name)), path.as_str().unwrap_or_default());
    }
    if let Some(inputs) = scope.get("inputs").and_then(Value::as_object) {
        for (k, v) in inputs {
            cmd.env(format!("FORGE_INPUT_{}", env_key(k)), forge_core::expr::to_display(v));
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

async fn run_agent(ctx: &RunCtx, exec_id: &str, a: &AgentImpl, declared: &[OutputSpec], scope: Value, cancel: CancellationToken) -> Outcome {
    let sink = ctx.sink(exec_id);
    let runtime_name = a.runtime.clone().unwrap_or_else(|| "claude-code".into());
    let Some(runtime) = ctx.inner.runtimes.get(&runtime_name).cloned() else {
        return Outcome::failed(Value::Null, format!("agent runtime `{runtime_name}` is not available (is the Claude Code CLI installed?)"));
    };
    let render = |s: &str| render_str(s, &scope).map_err(|e| e.to_string());
    let render_opt = |s: &Option<String>| -> Result<Option<String>, String> {
        Ok(s.as_deref().map(render).transpose()?.filter(|v| !v.trim().is_empty()))
    };
    let req = (|| -> Result<AgentRequest, String> {
        let mut env = IndexMap::new();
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
            max_turns: a.max_turns,
            max_budget_usd: a.max_budget_usd,
            env,
            extra_args: a.extra_args.clone(),
            output_schema: output_schema(declared),
            session_name: Some(format!("forge {} {}", ctx.run.id, exec_id)),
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
        let defaults = WorkerDefaults {
            role: a.system_prompt.clone().unwrap_or_default(),
            model: a.model.clone(),
            permission_mode: a.permission_mode.clone(),
            allowed_tools: a.allowed_tools.clone(),
            disallowed_tools: a.disallowed_tools.clone(),
        };
        if let Err(e) = projects.ensure_worker(&project, name, defaults) {
            return Outcome::failed(Value::Null, format!("worker `{name}`: {e:#}"));
        }
        let lock = projects.worker_lock(&project, name);
        let guard = match lock.clone().try_lock_owned() {
            Ok(g) => g,
            Err(_) => {
                sink.system(format!("waiting for worker `{name}` (busy in another node)"));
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
        if !w.role.trim().is_empty() {
            req.system_prompt = Some(match req.system_prompt.take() {
                Some(extra) if extra.trim() != w.role.trim() => format!("{}\n\n{}", w.role, extra),
                _ => w.role.clone(),
            });
        }
        req.model = req.model.take().or(w.model.clone());
        req.permission_mode = req.permission_mode.take().or(w.permission_mode.clone());
        if req.allowed_tools.is_empty() {
            req.allowed_tools = w.allowed_tools.clone();
        }
        if req.disallowed_tools.is_empty() {
            req.disallowed_tools = w.disallowed_tools.clone();
        }
        if req.resume.is_none() {
            resumed_worker_session = w.session_id.is_some();
            req.resume = w.session_id.clone();
        }
        // Sessions are stored per directory: a worker always runs where it started.
        match &w.cwd {
            Some(cwd) => req.cwd = PathBuf::from(cwd),
            None => {
                let cwd = req.cwd.display().to_string();
                let _ = projects.update_worker(&project, name, |w| w.cwd = Some(cwd));
            }
        }
        req.session_name = Some(format!("forge worker {project}/{name}"));
        projects.set_worker_busy(&project, name, true);
        worker_guard = Some((guard, project, name.clone()));
    }
    let release_worker = |session: Option<String>| {
        if let Some((_, project, name)) = &worker_guard {
            let projects = &ctx.inner.projects;
            let _ = projects.update_worker(project, name, |w| {
                if session.is_some() {
                    w.session_id = session.clone();
                }
                w.last_used_at = Some(Utc::now());
            });
            projects.set_worker_busy(project, name, false);
        }
    };

    if !req.cwd.is_dir() {
        release_worker(None);
        return Outcome::failed(Value::Null, format!("agent cwd `{}` is not a directory", req.cwd.display()));
    }

    let _permit = acquire(&ctx.inner.agent_slots, &sink, "agent").await;
    if cancel.is_cancelled() {
        release_worker(None);
        return Outcome::cancelled();
    }

    sink.update_agent(|info| {
        info.runtime = runtime_name.clone();
        info.num_turns = 0;
        info.cost_usd = 0.0;
        info.worker = worker.clone();
    });
    let has_schema = req.output_schema.is_some();
    let mut attempt_req = req.clone();
    let result = loop {
        let (tx, rx) = mpsc::unbounded_channel();
        if let Some(c) = ctx.run.controls.lock().unwrap().get_mut(exec_id) {
            c.input = Some(tx);
        }
        let result = runtime.run(attempt_req.clone(), AgentIo { sink: Arc::new(sink.clone()), input: rx, cancel: cancel.clone() }).await;
        if let Some(c) = ctx.run.controls.lock().unwrap().get_mut(exec_id) {
            c.input = None;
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
            _ => break result,
        }
    };
    release_worker(result.as_ref().ok().and_then(|r| r.session_id.clone()));
    drop(worker_guard);

    match result {
        Err(AgentError::Cancelled) => Outcome::cancelled(),
        Err(AgentError::Failed(msg)) => Outcome::failed(Value::Null, msg),
        Ok(r) => {
            let mut outputs = Map::new();
            outputs.insert("result".into(), r.result.clone().map(Value::String).unwrap_or(Value::Null));
            outputs.insert("session_id".into(), r.session_id.clone().map(Value::String).unwrap_or(Value::Null));
            outputs.insert("cost_usd".into(), json!(r.cost_usd));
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

pub fn anyhow_not_found(what: &str) -> anyhow::Error {
    anyhow!("{what} not found")
}

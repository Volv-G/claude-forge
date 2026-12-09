//! Run-time state. These types are also the wire format of the HTTP API.

use chrono::{DateTime, Utc};
use forge_pipeline::ComponentSpec;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

crate::util::wire::string_enum! {
    /// The level of a chat notice.
    pub enum NoticeLevel {
        Info = "info",
        Success = "success",
        Warning = "warning",
        Error = "error",
    }
}

crate::util::wire::string_enum! {
    /// Who started a run.
    pub enum RunOrigin {
        /// The UI, the API or the CLI.
        User = "user",
        /// A project's Prime agent.
        Prime = "prime",
        Trigger = "trigger",
        Event = "event",
        /// A backlog item (docs/design/backlog.md).
        Backlog = "backlog",
        /// A sub-pipeline node of another run (docs/design/subpipelines.md).
        Subpipeline = "subpipeline",
    }
}

/// Whose runs a `self-improve` run analyses (resolved by the engine, never taken from a request).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InsightsScope {
    /// The run's own project.
    Project,
    /// Every project (a run without a project, started by an authorised caller).
    All,
}

pub const ROOT_EXECUTION_ID: &str = "root";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl RunStatus {
    pub fn is_terminal(self) -> bool {
        !matches!(self, RunStatus::Running)
    }

    /// The wire name (`running`, `succeeded`, `failed`, `cancelled`).
    pub fn as_str(self) -> &'static str {
        match self {
            RunStatus::Running => "running",
            RunStatus::Succeeded => "succeeded",
            RunStatus::Failed => "failed",
            RunStatus::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecStatus {
    /// Created, waiting for upstream nodes (or for the run to be resumed).
    Pending,
    Running,
    Succeeded,
    Failed,
    Skipped,
    Cancelled,
    /// Cancelled because an `any` node fired again: its inputs belong to an older
    /// round (see docs/graph-model.md). Its outputs are discarded.
    Superseded,
}

impl ExecStatus {
    pub fn is_terminal(self) -> bool {
        !matches!(self, ExecStatus::Pending | ExecStatus::Running)
    }

    /// The wire name (`pending`, `running`, `succeeded`, ...).
    pub fn as_str(self) -> &'static str {
        match self {
            ExecStatus::Pending => "pending",
            ExecStatus::Running => "running",
            ExecStatus::Succeeded => "succeeded",
            ExecStatus::Failed => "failed",
            ExecStatus::Skipped => "skipped",
            ExecStatus::Cancelled => "cancelled",
            ExecStatus::Superseded => "superseded",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecKind {
    /// The pipeline itself (`root`).
    Pipeline,
    Task,
    Agent,
    If,
    Any,
    /// A sub-pipeline node: runs another pipeline as a child run.
    Subpipeline,
    /// A human review step (waits for a person's decision).
    HumanReview,
    /// Executions recorded by the pre-v2 graph model (graph/loop/iteration).
    #[serde(other)]
    Legacy,
}

impl From<forge_pipeline::NodeKind> for ExecKind {
    fn from(k: forge_pipeline::NodeKind) -> Self {
        match k {
            forge_pipeline::NodeKind::Task => ExecKind::Task,
            forge_pipeline::NodeKind::Agent => ExecKind::Agent,
            forge_pipeline::NodeKind::If => ExecKind::If,
            forge_pipeline::NodeKind::Any => ExecKind::Any,
            forge_pipeline::NodeKind::Pipeline => ExecKind::Subpipeline,
            forge_pipeline::NodeKind::HumanReview => ExecKind::HumanReview,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentInfo {
    pub runtime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Effort the turn ran with (`--effort`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// An effort was configured but dropped: the model doesn't support it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub effort_dropped: bool,
    /// Which level chose the model (node, worker, project default, type, default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_source: Option<crate::types::models::ModelSource>,
    /// The decision of the model advisor behind this turn's model (`projects/<id>/model_decisions.jsonl`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advice_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub num_turns: u32,
    #[serde(default)]
    pub cost_usd: f64,
    /// True while the session is live and accepts follow-up messages.
    #[serde(default)]
    pub accepts_input: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Project worker this session belongs to (permanent session).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    /// How the agent's turn ended (see docs/turns.md).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn: Option<crate::types::turn::TurnStatus>,
    /// Tool calls the permissions denied during the execution, as `Tool: message` (docs/turns.md).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub denied_tools: Vec<String>,
    /// Suggested allow rules for `denied_tools` (deduplicated; see `allow_rules::suggest_rules`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub denied_rules: Vec<String>,
    /// Warnings about the result, e.g. `no files changed`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskInfo {
    pub command_line: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Execution {
    /// `<node>#<activation>` (e.g. `code#3`); the pipeline itself is `root`.
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Key of the node in the graph.
    pub node_id: String,
    /// Which activation of the node this is (from 1; 0 for `root`).
    #[serde(default)]
    pub activation: u32,
    pub name: String,
    pub kind: ExecKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub status: ExecStatus,
    /// Node ids this node has wires from (graph edges).
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub inputs: Value,
    #[serde(default)]
    pub outputs: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<String>,
    #[serde(default)]
    pub attempt: u32,
    #[serde(default)]
    pub max_attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskInfo>,
    /// The node is blocked on a question it asked the user (`ask_human`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub awaiting_human: bool,
    /// Time spent waiting for something other than work (worker lock, slots, the user).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waits: Vec<Wait>,
    /// Runtime only: when the current `ask_human` wait began.
    #[serde(default, skip)]
    pub human_since: Option<DateTime<Utc>>,
    /// A sub-pipeline execution: the child run of this activation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subrun: Option<SubRunInfo>,
    /// A human review step: the review it opened (`R<n>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
    /// An agent node waits for the Forge-wide usage hold (docs/design/usage-limits.md section 6.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_wait: Option<UsageWait>,
}

/// An agent node waiting for the usage hold: before its worker lease, before its first attempt, or
/// after an attempt the limit interrupted (then `session_id` is the session to resume).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageWait {
    pub since: DateTime<Utc>,
    /// The hold's `until` as last seen.
    pub until: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default)]
    pub cumulative_cost_usd: f64,
}

/// The child run of a sub-pipeline execution, mirrored on the parent's execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubRunInfo {
    pub run_id: String,
    /// The pipeline the child runs.
    pub pipeline: String,
    pub status: RunStatus,
    /// Names of the child's running nodes (at most a few), e.g. `["review#2", "tests#2"]`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active: Vec<String>,
    /// An execution of the child waits for a human.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub awaiting_human: bool,
    /// The child is parked: it only waits for a human (docs/design/human-review.md section 6).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub parked: bool,
    /// The child waits for the usage limit (its `RunSummary.usage_held`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub usage_held: bool,
    #[serde(default)]
    pub cost_usd: f64,
    /// Child run ids of earlier attempts (retries), oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attempts: Vec<String>,
}

/// Where a child run (started by a sub-pipeline node) comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunParent {
    pub run_id: String,
    /// The parent's sub-pipeline execution (`<node>#<activation>`).
    pub exec_id: String,
    /// How deep the child nests: 1 for a child of a top-level run.
    pub depth: u8,
    /// Canonical ids (`project/x`, `shared/x@3`, `builtin/x`; see docs/design/pipeline-library.md)
    /// of the ancestors' pipelines, outermost first (the parent's own pipeline last). Chains
    /// written before canonical ids hold bare names (no `/`).
    #[serde(default)]
    pub chain: Vec<String>,
}

/// What an execution waited for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitKind {
    /// Another node held the worker.
    WorkerLock,
    AgentSlot,
    TaskSlot,
    /// A question to the user.
    Human,
    /// The Claude usage limit (docs/design/usage-limits.md).
    UsageLimit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wait {
    pub kind: WaitKind,
    pub ms: u64,
}

impl Execution {
    /// Record a wait (zero waits are not recorded).
    pub fn add_wait(&mut self, kind: WaitKind, ms: u64) {
        if ms > 0 {
            self.waits.push(Wait { kind, ms });
        }
    }
}

impl Execution {
    pub fn new(id: String, parent: Option<String>, node_id: String, name: String, kind: ExecKind) -> Self {
        Execution {
            id,
            parent,
            node_id,
            activation: 0,
            name,
            kind,
            component: None,
            description: None,
            status: ExecStatus::Pending,
            depends_on: vec![],
            inputs: Value::Null,
            outputs: Value::Null,
            error: None,
            skip_reason: None,
            attempt: 0,
            max_attempts: 1,
            started_at: None,
            ended_at: None,
            agent: None,
            task: None,
            awaiting_human: false,
            waits: vec![],
            human_since: None,
            subrun: None,
            review: None,
            usage_wait: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    /// The pipeline's base name (`dev-loop`, whatever scope it came from).
    pub pipeline_name: String,
    /// The canonical id of the pipeline that ran (`project/dev-loop`, `shared/dev-loop@3`,
    /// `library/x`, `builtin/dev-loop`); absent for inline pipelines and older runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    /// Project the run belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// Who started it: `user` (UI/API/CLI) or `prime` (a project's Prime agent), ...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<RunOrigin>,
    /// Worktree (`<worker>/<name>`) the run works in; its path is the run's workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    /// The trigger that started this run (loop guard; see docs/triggers.md).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<crate::types::events::TriggerCause>,
    #[serde(deserialize_with = "forge_pipeline::lenient_spec")]
    pub spec: ComponentSpec,
    /// The resolved graph (nodes with ports, wires) for rendering; absent for
    /// runs recorded before graph model v2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<forge_pipeline::view::GraphView>,
    pub arguments: Value,
    pub workspace: String,
    pub status: RunStatus,
    /// When paused, running nodes continue but no new node starts.
    #[serde(default)]
    pub paused: bool,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub outputs: Value,
    pub executions: IndexMap<String, Execution>,
    /// `self-improve` runs: whose data they analyse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insights_scope: Option<InsightsScope>,
    /// The human review policy of the run family (only meaningful on a root run): set by
    /// "approve going forward", the run view or Prime (docs/design/human-review.md section 7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_policy: Option<crate::types::review::ReviewPolicy>,
    /// `<backlog>/<item>` of a run a backlog started (child runs inherit it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backlog_item: Option<String>,
    /// `HEAD` of the run's checkout when it started (child runs inherit it): the base of a
    /// main-workspace change under review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_commit: Option<String>,
    /// Set while the run only waits for a human: its scheduler state, so it survives a
    /// restart (docs/design/human-review.md section 6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parked: Option<Checkpoint>,
    /// A child run: the run and sub-pipeline execution that started it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<RunParent>,
}

/// The scheduler state of a parked run (written only while nothing but human waits is live).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub at: DateTime<Utc>,
    pub seq: u64,
    pub vals: Vec<CheckpointVal>,
    pub nodes: IndexMap<String, NodeCheckpoint>,
}

/// The latest value of one output (`value: None` = skipped).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckpointVal {
    pub node: String,
    pub output: String,
    #[serde(default)]
    pub value: Option<Value>,
    #[serde(default)]
    pub stamp: std::collections::BTreeMap<String, u32>,
    pub seq: u64,
}

/// The scheduler's counters and marks of one node.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NodeCheckpoint {
    pub activations: u32,
    pub firings: u32,
    #[serde(default)]
    pub exempt_firings: u32,
    #[serde(default)]
    pub rounds_since_exempt: u32,
    #[serde(default)]
    pub consumed: std::collections::BTreeMap<String, u64>,
    #[serde(default)]
    pub consumed_stamp: std::collections::BTreeMap<String, u32>,
    #[serde(default)]
    pub last_skip: Option<std::collections::BTreeMap<String, u32>>,
    #[serde(default)]
    pub out_skipped: bool,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub run_stamp: std::collections::BTreeMap<String, u32>,
    #[serde(default)]
    pub run_exec: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunSummary {
    pub id: String,
    pub pipeline_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<RunOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    pub status: RunStatus,
    pub paused: bool,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub workspace: String,
    /// Number of executions per status.
    pub counts: IndexMap<String, usize>,
    pub cost_usd: f64,
    /// The nodes running now (node ids in execution order, without repeats); left out when none is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active: Vec<String>,
    /// A child run: the run and sub-pipeline execution that started it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<RunParent>,
    /// The run only waits for a human (a parked run survives restarts and doesn't block deploys).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub parked: bool,
    /// An agent node of the run (or of a child run) waits for a usage hold in force
    /// (docs/design/usage-limits.md section 6.3).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub usage_held: bool,
}

impl Run {
    /// Some live agent node (or child run) waits for a usage hold that is still in force. A wait
    /// whose `until` has passed (its node is about to start or probe) doesn't count.
    pub fn usage_held(&self) -> bool {
        let now = Utc::now();
        self.executions.values().filter(|e| !e.status.is_terminal()).any(|e| e.usage_wait.as_ref().is_some_and(|w| w.until > now) || e.subrun.as_ref().is_some_and(|s| s.usage_held))
    }

    pub fn summary(&self) -> RunSummary {
        let mut counts: IndexMap<String, usize> = IndexMap::new();
        let mut cost = 0.0;
        let mut active: Vec<String> = Vec::new();
        for e in self.executions.values() {
            if matches!(e.kind, ExecKind::Task | ExecKind::Agent | ExecKind::If) {
                let key = serde_json::to_value(e.status).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
                *counts.entry(key).or_default() += 1;
                if e.status == ExecStatus::Running && !active.contains(&e.node_id) {
                    active.push(e.node_id.clone());
                }
            }
            if let Some(a) = &e.agent {
                cost += a.cost_usd;
            }
        }
        RunSummary {
            id: self.id.clone(),
            pipeline_name: self.pipeline_name.clone(),
            label: self.label.clone(),
            created_by: self.created_by.clone(),
            project_id: self.project_id.clone(),
            origin: self.origin.clone(),
            worktree: self.worktree.clone(),
            status: self.status,
            paused: self.paused,
            created_at: self.created_at,
            ended_at: self.ended_at,
            error: self.error.clone(),
            workspace: self.workspace.clone(),
            counts,
            cost_usd: cost,
            active,
            parent: self.parent.clone(),
            parked: self.parked.is_some(),
            usage_held: self.usage_held(),
        }
    }
}

/// One line of an execution's log: process output, engine messages, or a
/// normalized agent transcript event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogEntry {
    pub seq: u64,
    pub ts: DateTime<Utc>,
    #[serde(flatten)]
    pub body: LogBody,
}

/// An image attached to a chat message. Stored as
/// `<project>/images/<file>`; `file` is `<uuid>.<png|jpg|gif|webp>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatImage {
    /// `image-1`, `image-2`, ...: how the message text refers to it (`[image-1]`).
    pub label: String,
    pub file: String,
    pub media_type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LogBody {
    Stdout { text: String },
    Stderr { text: String },
    System { text: String },
    AgentInit {
        session_id: String,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        cwd: Option<String>,
    },
    AgentText { text: String },
    AgentThinking { text: String },
    ToolUse { id: String, name: String, input: Value },
    ToolResult { tool_use_id: String, content: String, is_error: bool },
    /// A message sent into the session (initial prompt or a follow-up).
    UserMessage {
        text: String,
        /// Who wrote it (chat), when known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        author: Option<String>,
        /// Images pasted into a chat message; the text refers to them as `[label]`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<ChatImage>,
        /// Files attached to a chat message (`crate::attachments`); the text refers to them as
        /// `[file-1]`. The agent got their paths and excerpts appended to the text.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<crate::types::attachments::ChatFile>,
        /// The code the message is about (a question from the VS Code extension); `text` is
        /// the question as typed, Prime got it rendered with this context.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context: Option<crate::types::code_context::CodeContext>,
        /// Delivered into a turn that was already running (chat steer).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        steer: bool,
    },
    /// Forge's own progress/status line (project chats).
    Notice {
        text: String,
        level: NoticeLevel,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<String>,
        /// Reports a Forge message that was steered into Prime's running turn (delivered mid-turn).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        steer: bool,
    },
    /// A run started by a project's Prime agent (project chats).
    RunStarted {
        run_id: String,
        pipeline: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
    /// A question an agent asked the user, resolved (project chats): the record.
    Question {
        id: String,
        /// `prime` or the asking node (`run/exec`, with the worker when it is one).
        asker: String,
        question: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        options: Vec<String>,
        /// `answered`, `dismissed` or `cancelled`.
        status: String,
        /// The answer, or the dismissal's explanation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answer: Option<String>,
        /// The answer's images (served as the chat's images).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<ChatImage>,
        /// The answer's files (served as the project's attachments).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<crate::types::attachments::ChatFile>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<String>,
    },
    /// A screenshot an agent took (run logs and chat transcripts, docs/screenshots.md); `url` is
    /// the image below the API (`api/runs/<id>/screenshots/<shot>.png`, …).
    Screenshot { shot: crate::screenshot::store::ShotMeta, url: String },
    AgentResult {
        subtype: String,
        is_error: bool,
        num_turns: u32,
        /// Cost of this turn.
        cost_usd: f64,
        /// The session's running total at the end of the turn; absent in logs from before the
        /// per-turn delta (then `cost_usd` is the running total itself).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cumulative_cost_usd: Option<f64>,
        #[serde(default)]
        result: Option<String>,
        #[serde(default)]
        structured_output: Option<Value>,
        /// How the turn ended (project chats; see docs/turns.md).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<crate::types::turn::TurnStatus>,
        /// Token usage of the turn (from the runtime's result event); absent in older logs and for runtimes that don't report it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<crate::types::usage::Usage>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunEvent {
    Run { run: RunSummary },
    Execution { execution: Execution },
    Log { execution_id: String, entry: LogEntry },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub seq: u64,
    pub run_id: String,
    #[serde(flatten)]
    pub event: RunEvent,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_result_usage_is_additive() {
        // A log line from before `usage` existed still parses; one with usage round-trips.
        let old = r#"{"kind":"agent_result","subtype":"success","is_error":false,"num_turns":2,"cost_usd":0.1,"result":null,"structured_output":null}"#;
        let b: LogBody = serde_json::from_str(old).unwrap();
        assert!(matches!(&b, LogBody::AgentResult { usage: None, .. }));
        assert!(!serde_json::to_string(&b).unwrap().contains("usage"));
        let ev = serde_json::json!({"usage": {"input_tokens": 4, "output_tokens": 5, "cache_read_input_tokens": 6, "cache_creation_input_tokens": 7}});
        let with = LogBody::AgentResult {
            subtype: "success".into(),
            is_error: false,
            num_turns: 1,
            cost_usd: 0.0,
            cumulative_cost_usd: None,
            result: None,
            structured_output: None,
            turn: None,
            usage: crate::types::usage::Usage::from_result_event(&ev, None),
        };
        let back: LogBody = serde_json::from_str(&serde_json::to_string(&with).unwrap()).unwrap();
        assert_eq!(back, with);
    }

    #[test]
    fn summary_lists_the_running_nodes_once() {
        let mut run: Run = serde_json::from_value(serde_json::json!({
            "id": "r", "pipeline_name": "p", "spec": {}, "arguments": {}, "workspace": ".", "status": "running",
            "created_at": "2026-01-01T00:00:00Z", "executions": {},
        }))
        .unwrap();
        assert!(run.summary().active.is_empty());
        assert!(!serde_json::to_string(&run.summary()).unwrap().contains("active"));
        let exec = |id: &str, node: &str, kind: ExecKind, status: ExecStatus| {
            let mut e = Execution::new(id.into(), None, node.into(), node.into(), kind);
            e.status = status;
            e
        };
        for e in [
            exec("root", "root", ExecKind::Pipeline, ExecStatus::Running),
            exec("code#1", "code", ExecKind::Agent, ExecStatus::Succeeded),
            exec("review#1", "review", ExecKind::Agent, ExecStatus::Running),
            exec("tests#1", "tests", ExecKind::Task, ExecStatus::Running),
            exec("review#2", "review", ExecKind::Agent, ExecStatus::Running),
        ] {
            run.executions.insert(e.id.clone(), e);
        }
        assert_eq!(run.summary().active, vec!["review".to_string(), "tests".to_string()]);
    }

    #[test]
    fn sub_run_fields_are_additive_on_the_wire() {
        let base = serde_json::json!({
            "id": "r", "pipeline_name": "p", "spec": {}, "arguments": {}, "workspace": ".", "status": "running",
            "created_at": "2026-01-01T00:00:00Z", "executions": {"n#1": {"id": "n#1", "node_id": "n", "name": "n", "kind": "subpipeline", "status": "running"}},
        });
        // Runs recorded before sub-pipelines parse; the new fields stay out of the JSON when unset.
        let mut run: Run = serde_json::from_value(base).unwrap();
        assert!(run.parent.is_none() && run.executions["n#1"].subrun.is_none());
        let text = serde_json::to_string(&run).unwrap();
        assert!(!text.contains("parent") && !text.contains("subrun"), "{text}");
        assert!(!serde_json::to_string(&run.summary()).unwrap().contains("parent"));
        // Set, they round-trip, and the summary carries the parent.
        run.origin = Some(RunOrigin::Subpipeline);
        run.parent = Some(RunParent { run_id: "top".into(), exec_id: "dev#1".into(), depth: 1, chain: vec!["feature".into()] });
        run.executions.get_mut("n#1").unwrap().subrun = Some(SubRunInfo {
            run_id: "child".into(),
            pipeline: "dev-loop".into(),
            status: RunStatus::Running,
            active: vec!["review#2".into()],
            awaiting_human: true,
            parked: true,
            usage_held: false,
            cost_usd: 0.5,
            attempts: vec!["child-0".into()],
        });
        let back: Run = serde_json::from_str(&serde_json::to_string(&run).unwrap()).unwrap();
        assert_eq!(back, run);
        assert_eq!(serde_json::to_value(&run).unwrap()["origin"], "subpipeline");
        assert_eq!(run.summary().parent, run.parent);
    }

    #[test]
    fn waits_are_recorded_and_zero_waits_are_not() {
        let mut e = Execution::new("n#1".into(), None, "n".into(), "n".into(), ExecKind::Task);
        e.add_wait(WaitKind::WorkerLock, 0);
        assert!(e.waits.is_empty());
        e.add_wait(WaitKind::AgentSlot, 1500);
        e.add_wait(WaitKind::Human, 20);
        let back: Execution = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
        assert_eq!(back.waits, vec![Wait { kind: WaitKind::AgentSlot, ms: 1500 }, Wait { kind: WaitKind::Human, ms: 20 }]);
        assert!(serde_json::to_string(&e).unwrap().contains(r#""kind":"agent_slot""#));
        // an older run.json without `waits` parses
        let mut v = serde_json::to_value(&e).unwrap();
        v.as_object_mut().unwrap().remove("waits");
        assert!(serde_json::from_value::<Execution>(v).unwrap().waits.is_empty());
    }
}

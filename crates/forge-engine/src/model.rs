//! Run-time state. These types are also the wire format of the HTTP API.

use chrono::{DateTime, Utc};
use forge_core::ComponentSpec;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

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
}

impl ExecStatus {
    pub fn is_terminal(self) -> bool {
        !matches!(self, ExecStatus::Pending | ExecStatus::Running)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecKind {
    /// The pipeline's top-level graph.
    Pipeline,
    Task,
    Agent,
    Graph,
    Loop,
    /// One pass through a loop body.
    Iteration,
}

impl From<forge_core::NodeKind> for ExecKind {
    fn from(k: forge_core::NodeKind) -> Self {
        match k {
            forge_core::NodeKind::Task => ExecKind::Task,
            forge_core::NodeKind::Agent => ExecKind::Agent,
            forge_core::NodeKind::Graph => ExecKind::Graph,
            forge_core::NodeKind::Loop => ExecKind::Loop,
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

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LoopInfo {
    pub iteration: u32,
    pub max_iterations: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    #[serde(default)]
    pub converged: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Execution {
    /// Path-like id: `plan`, `build`, `build/2`, `build/2/fix`. The pipeline
    /// itself is `root`.
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Key of the node in its graph (or the iteration number for iterations).
    pub node_id: String,
    pub name: String,
    pub kind: ExecKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub status: ExecStatus,
    /// Sibling execution ids this one waits for (graph edges).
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "loop")]
    pub loop_info: Option<LoopInfo>,
}

impl Execution {
    pub fn new(id: String, parent: Option<String>, node_id: String, name: String, kind: ExecKind) -> Self {
        Execution {
            id,
            parent,
            node_id,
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
            when: None,
            attempt: 0,
            max_attempts: 1,
            started_at: None,
            ended_at: None,
            agent: None,
            task: None,
            loop_info: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub pipeline_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    /// Project the run belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// Who started it: `user` (UI/API/CLI) or `prime` (a project's Prime agent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    pub spec: ComponentSpec,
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
    pub origin: Option<String>,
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
}

impl Run {
    pub fn summary(&self) -> RunSummary {
        let mut counts: IndexMap<String, usize> = IndexMap::new();
        let mut cost = 0.0;
        for e in self.executions.values() {
            if matches!(e.kind, ExecKind::Task | ExecKind::Agent) {
                let key = serde_json::to_value(e.status).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
                *counts.entry(key).or_default() += 1;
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
            status: self.status,
            paused: self.paused,
            created_at: self.created_at,
            ended_at: self.ended_at,
            error: self.error.clone(),
            workspace: self.workspace.clone(),
            counts,
            cost_usd: cost,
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
    },
    /// Forge's own progress/status line (project chats).
    Notice {
        text: String,
        /// `info`, `success`, `warning` or `error`.
        level: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<String>,
    },
    /// A run started by a project's Prime agent (project chats).
    RunStarted {
        run_id: String,
        pipeline: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
    AgentResult {
        subtype: String,
        is_error: bool,
        num_turns: u32,
        cost_usd: f64,
        #[serde(default)]
        result: Option<String>,
        #[serde(default)]
        structured_output: Option<Value>,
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

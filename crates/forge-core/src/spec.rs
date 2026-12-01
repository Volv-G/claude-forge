//! Pipeline and component specifications.
//!
//! The model follows TangleML/Cloud Pipelines: a *component* declares typed
//! inputs and outputs plus an implementation; a *graph* wires component
//! instances (*nodes*) together by referencing upstream outputs. On top of that
//! Claude Forge adds:
//!
//! * `agent` implementations — a node that runs an agent session (Claude Code by
//!   default) and returns typed outputs via structured output;
//! * `loop` implementations — a sub-graph that repeats until a condition holds,
//!   which is what makes "implement → test → fix" style agentic loops possible
//!   while every individual iteration stays an acyclic graph.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ValueType {
    #[default]
    Any,
    String,
    Number,
    Integer,
    Boolean,
    Object,
    Array,
}

impl ValueType {
    /// JSON Schema fragment for this type (used to build agent output schemas).
    pub fn json_schema(&self) -> Value {
        match self {
            ValueType::Any => serde_json::json!({}),
            ValueType::String => serde_json::json!({"type": "string"}),
            ValueType::Number => serde_json::json!({"type": "number"}),
            ValueType::Integer => serde_json::json!({"type": "integer"}),
            ValueType::Boolean => serde_json::json!({"type": "boolean"}),
            ValueType::Object => serde_json::json!({"type": "object"}),
            ValueType::Array => serde_json::json!({"type": "array"}),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputSpec {
    pub name: String,
    #[serde(rename = "type", default)]
    pub ty: ValueType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub optional: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputSpec {
    pub name: String,
    #[serde(rename = "type", default)]
    pub ty: ValueType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub optional: bool,
}

/// A deterministic node: runs a program and collects its outputs.
///
/// Outputs are collected from files the program writes to
/// `{{ outputs.<name> }}` (a path under the execution's work dir; also exported
/// as `FORGE_OUTPUT_<NAME>`), parsed as JSON when possible. `stdout`, `stderr`
/// and `exit_code` are always available as outputs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskImpl {
    /// argv form: `["cargo", "test", "--", "{{ inputs.filter }}"]`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    /// Script form, run with `shell` (default: `sh` on Unix, `powershell` on Windows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// `bash`, `sh`, `powershell`, `pwsh`, `cmd`, `python`, or a full argv prefix like `["node", "-e"]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub env: IndexMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdin: Option<String>,
    /// When true a non-zero exit code does not fail the node; the code is still
    /// reported as the `exit_code` output (useful for test steps inside loops).
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_failure: bool,
}

/// An agentic node: runs (or resumes) an agent session.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentImpl {
    /// Agent runtime; only `claude-code` exists today.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
    pub prompt: String,
    /// Appended to the runtime's default system prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// `default`, `acceptEdits`, `auto`, `bypassPermissions`, `dontAsk`, `plan`, ...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disallowed_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Session to continue (template). Empty/null starts a new session. Use
    /// e.g. `{{ loop.previous.nodes.fix.outputs.session_id }}` to keep one
    /// conversation across loop iterations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
    /// With `resume`: branch into a new session instead of appending.
    #[serde(default, skip_serializing_if = "is_false")]
    pub fork: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_budget_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub env: IndexMap<String, String>,
    /// Extra raw CLI arguments for the runtime.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_args: Vec<String>,
    /// Run as a permanent project worker: the worker's session is resumed (it
    /// remembers earlier tasks) and its role/model/tools are the defaults for
    /// this node. Only valid in runs that belong to a project; an undefined
    /// worker is created on first use from this node's settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GraphImpl {
    pub nodes: IndexMap<String, NodeSpec>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub output_values: IndexMap<String, Value>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnExhausted {
    #[default]
    Fail,
    Succeed,
}

/// Repeats `nodes` until `until` is true (evaluated after each iteration) or
/// `max_iterations` is reached.
///
/// Inside the body: `loop.iteration` (1-based), `loop.previous` (the previous
/// iteration's scope, e.g. `loop.previous.nodes.test.outputs.stderr`; null on
/// the first iteration). Loop outputs are `output_values` evaluated against the
/// last iteration, plus `iterations` and `converged`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoopImpl {
    pub nodes: IndexMap<String, NodeSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    #[serde(default = "default_max_iterations")]
    pub max_iterations: u32,
    #[serde(default)]
    pub on_exhausted: OnExhausted,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub output_values: IndexMap<String, Value>,
}

fn default_max_iterations() -> u32 {
    10
}

/// Fields shared by library components and inline nodes. Exactly one
/// implementation must be given: `task`, `agent`, `graph`, `loop`, or the graph
/// shorthand (`nodes` + `output_values` directly on the body).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ComponentBody {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<InputSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<OutputSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskImpl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentImpl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<GraphImpl>,
    #[serde(rename = "loop", default, skip_serializing_if = "Option::is_none")]
    pub loop_: Option<LoopImpl>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub nodes: IndexMap<String, NodeSpec>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub output_values: IndexMap<String, Value>,
}

/// A reusable component, or a whole pipeline (a component with a graph body).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ComponentSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(flatten)]
    pub body: ComponentBody,
}

/// A node inside a graph: an inline component body or a reference to a library
/// component, plus wiring.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NodeSpec {
    /// Name of a library component. Mutually exclusive with an inline body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    #[serde(flatten)]
    pub body: ComponentBody,
    /// Input values (templates over the enclosing graph's scope).
    #[serde(default, alias = "with", skip_serializing_if = "IndexMap::is_empty")]
    pub arguments: IndexMap<String, Value>,
    /// Run only when this expression is truthy; otherwise the node is skipped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// Extra ordering edges in addition to the ones implied by references.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub retries: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// The resolved implementation of a component body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Task,
    Agent,
    Graph,
    Loop,
}

pub enum ImplRef<'a> {
    Task(&'a TaskImpl),
    Agent(&'a AgentImpl),
    Graph {
        nodes: &'a IndexMap<String, NodeSpec>,
        output_values: &'a IndexMap<String, Value>,
    },
    Loop(&'a LoopImpl),
}

impl ImplRef<'_> {
    pub fn kind(&self) -> NodeKind {
        match self {
            ImplRef::Task(_) => NodeKind::Task,
            ImplRef::Agent(_) => NodeKind::Agent,
            ImplRef::Graph { .. } => NodeKind::Graph,
            ImplRef::Loop(_) => NodeKind::Loop,
        }
    }
}

impl ComponentBody {
    pub fn implementation(&self) -> Result<ImplRef<'_>, String> {
        let mut found: Vec<ImplRef<'_>> = Vec::new();
        if let Some(t) = &self.task {
            found.push(ImplRef::Task(t));
        }
        if let Some(a) = &self.agent {
            found.push(ImplRef::Agent(a));
        }
        if let Some(g) = &self.graph {
            found.push(ImplRef::Graph {
                nodes: &g.nodes,
                output_values: &g.output_values,
            });
        }
        if let Some(l) = &self.loop_ {
            found.push(ImplRef::Loop(l));
        }
        if !self.nodes.is_empty() {
            found.push(ImplRef::Graph {
                nodes: &self.nodes,
                output_values: &self.output_values,
            });
        }
        match found.len() {
            0 => Err("no implementation: give one of `task`, `agent`, `graph`, `loop` or `nodes`".into()),
            1 => Ok(found.pop().unwrap()),
            _ => Err("more than one implementation given; use exactly one of `task`, `agent`, `graph`, `loop`, `nodes`".into()),
        }
    }

    /// Declared outputs plus the ones every implementation of this kind provides.
    pub fn effective_outputs(&self) -> Vec<OutputSpec> {
        let mut outs = self.outputs.clone();
        let builtin: &[(&str, ValueType)] = match self.implementation().map(|i| i.kind()) {
            Ok(NodeKind::Task) => &[("stdout", ValueType::String), ("stderr", ValueType::String), ("exit_code", ValueType::Integer)],
            Ok(NodeKind::Agent) => &[("result", ValueType::String), ("session_id", ValueType::String), ("cost_usd", ValueType::Number)],
            Ok(NodeKind::Loop) => &[("iterations", ValueType::Integer), ("converged", ValueType::Boolean)],
            _ => &[],
        };
        let graph_outputs: Vec<String> = match self.implementation() {
            Ok(ImplRef::Graph { output_values, .. }) => output_values.keys().cloned().collect(),
            Ok(ImplRef::Loop(l)) => l.output_values.keys().cloned().collect(),
            _ => vec![],
        };
        for name in graph_outputs {
            if !outs.iter().any(|o| o.name == name) {
                outs.push(OutputSpec { name, ty: ValueType::Any, description: None, optional: false });
            }
        }
        for (name, ty) in builtin {
            if !outs.iter().any(|o| o.name == *name) {
                outs.push(OutputSpec { name: name.to_string(), ty: *ty, description: None, optional: false });
            }
        }
        outs
    }

    /// Outputs the user declared (excluding builtins), i.e. the ones an agent
    /// must produce through structured output.
    pub fn declared_outputs(&self) -> &[OutputSpec] {
        &self.outputs
    }
}

/// Parse a component or pipeline from YAML or JSON text.
pub fn parse_component(text: &str) -> Result<ComponentSpec, String> {
    // Go through serde_json::Value so YAML and JSON share one deserializer and
    // externally-tagged shapes behave identically.
    let value: Value = if text.trim_start().starts_with('{') {
        serde_json::from_str(text).map_err(|e| format!("invalid JSON: {e}"))?
    } else {
        serde_yaml::from_str(text).map_err(|e| format!("invalid YAML: {e}"))?
    };
    serde_json::from_value(value).map_err(|e| format!("invalid component spec: {e}"))
}

pub fn is_valid_node_id(id: &str) -> bool {
    !id.is_empty()
        && id.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn is_false(b: &bool) -> bool {
    !*b
}
fn is_zero(n: &u32) -> bool {
    *n == 0
}

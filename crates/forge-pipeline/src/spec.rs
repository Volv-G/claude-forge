//! Pipeline and component specifications (graph model v2, see
//! `docs/graph-model.md`).
//!
//! A pipeline is a graph of *nodes*. Every node has named inputs and outputs;
//! data moves only along *wires* (`<node>.<output>` plus an optional JSON path,
//! or `pipeline.<input>`). Node kinds: `task`, `agent`, `component`, `if` (a
//! script with a primary/negative output), `any` (fires each time one of its
//! inputs receives a value; the only way to close a cycle, i.e. a loop),
//! `pipeline` (a sub-pipeline: runs another pipeline by name as a child run) and
//! `human_review` (waits for a person to approve the change or a document, or to
//! request changes; see `docs/design/human-review.md`).

use indexmap::IndexMap;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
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
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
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
    /// reported as the `exit_code` output.
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_failure: bool,
}

/// An agentic node: runs (or resumes) an agent session.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
    /// Session to continue (template over the node's inputs). Empty/null starts
    /// a new session. Wire another agent's `session_id` into an input and use
    /// `{{ inputs.session }}` here.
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
    /// Run as the worker of a project role (YAML key `role:`; `worker:` is an alias): the
    /// worker's session in the run's place is resumed (it remembers earlier tasks) and the
    /// role's instructions/model/tools are the defaults for this node. Only valid in runs that
    /// belong to a project; an undefined role is created on first use from this node's settings.
    #[serde(default, rename = "role", alias = "worker", skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
}

/// Configuration of an `any` node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnyImpl {
    /// How many times the node may fire (>= 1). With `exempt`: the non-exempt firings since
    /// the last exempt one (an exempt firing starts a fresh budget).
    pub max_activations: u32,
    /// Inputs whose firings start a fresh `max_activations` budget (a human's feedback).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exempt: Vec<String>,
    /// How many exempt firings the node allows over the whole run (default 20 with `exempt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_exempt: Option<u32>,
}

/// Default of `max_exempt` when an `any` node has `exempt` inputs.
pub const DEFAULT_MAX_EXEMPT: u32 = 20;

impl AnyImpl {
    pub fn is_exempt(&self, input: &str) -> bool {
        self.exempt.iter().any(|e| e == input)
    }
    /// The cap on exempt firings (only meaningful with `exempt`).
    pub fn max_exempt(&self) -> u32 {
        self.max_exempt.unwrap_or(DEFAULT_MAX_EXEMPT)
    }
}

/// What a `human_review` node puts in front of the person.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewSubjectKind {
    /// The run's workspace (or worktree) against its base.
    #[default]
    Change,
    /// A document: `document` (a path in the workspace) or `content` (the text itself).
    Document,
}

/// A human review step: the run waits until a person approves, approves going forward,
/// requests changes or gives up. Never times out.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HumanReviewImpl {
    #[serde(default)]
    pub subject: ReviewSubjectKind,
    /// Template; the first line is shown in notifications.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Template; Markdown shown with the request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// `subject: document`: path of the document in the workspace (template).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<String>,
    /// `subject: document` without a file: the text under review (template).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

/// The reserved input of a `human_review` node: the review policy (`""` = inherit).
pub const REVIEW_POLICY_INPUT: &str = "policy";

/// An input binding: a wire, a literal, or the long form
/// `{ from: <wire>, required: bool, default: <value> }` /
/// `{ value: <literal> }`.
#[derive(Debug, Clone, PartialEq)]
pub struct InputWire {
    /// `<node>.<output>[path]` or `pipeline.<input>[path]`.
    pub from: Option<String>,
    /// A literal value (instead of `from`).
    pub value: Option<Value>,
    /// Required inputs skip the node when their source is skipped (default true).
    pub required: bool,
    /// Used by optional inputs when the source is missing or skipped.
    pub default: Option<Value>,
}

impl InputWire {
    pub fn wire(from: impl Into<String>) -> Self {
        InputWire { from: Some(from.into()), value: None, required: true, default: None }
    }
}

impl<'de> Deserialize<'de> for InputWire {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        match v {
            Value::String(s) => Ok(InputWire::wire(s)),
            Value::Object(m) if m.contains_key("from") || m.contains_key("value") => {
                if let Some(k) = m.keys().find(|k| !matches!(k.as_str(), "from" | "value" | "required" | "default")) {
                    return Err(D::Error::custom(format!("unknown field `{k}` in input wire (expected `from`, `value`, `required`, `default`)")));
                }
                if m.contains_key("from") && m.contains_key("value") {
                    return Err(D::Error::custom("an input takes `from` or `value`, not both"));
                }
                let from = match m.get("from") {
                    None => None,
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(_) => return Err(D::Error::custom("`from` must be a wire string like `node.output`")),
                };
                let required = match m.get("required") {
                    None => true,
                    Some(Value::Bool(b)) => *b,
                    Some(_) => return Err(D::Error::custom("`required` must be true or false")),
                };
                Ok(InputWire { from, value: m.get("value").cloned(), required, default: m.get("default").cloned() })
            }
            other => Ok(InputWire { from: None, value: Some(other), required: true, default: None }),
        }
    }
}

impl Serialize for InputWire {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let plain = self.required && self.default.is_none();
        match (&self.from, &self.value) {
            (Some(f), _) if plain => s.serialize_str(f),
            (None, Some(v)) if plain && !v.is_string() && !is_long_form(v) => v.serialize(s),
            _ => {
                let mut m = serde_json::Map::new();
                if let Some(f) = &self.from {
                    m.insert("from".into(), Value::String(f.clone()));
                }
                if let Some(v) = &self.value {
                    m.insert("value".into(), v.clone());
                }
                if !self.required {
                    m.insert("required".into(), Value::Bool(false));
                }
                if let Some(d) = &self.default {
                    m.insert("default".into(), d.clone());
                }
                Value::Object(m).serialize(s)
            }
        }
    }
}

fn is_long_form(v: &Value) -> bool {
    v.as_object().is_some_and(|m| m.contains_key("from") || m.contains_key("value"))
}

/// Fields shared by library components and pipelines. Exactly one
/// implementation must be given: `task`, `agent`, `if`, `any`, or a graph
/// (`nodes` + `output_values`).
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
    #[serde(rename = "if", default, skip_serializing_if = "Option::is_none")]
    pub if_: Option<TaskImpl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub any: Option<AnyImpl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human_review: Option<HumanReviewImpl>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub nodes: IndexMap<String, NodeSpec>,
    /// Pipeline outputs: `name: node.output.path` (wires), or literal values.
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

/// A node inside a graph: an inline implementation or a reference to a library
/// component, plus wiring.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeSpec {
    /// Name of a library component. Mutually exclusive with an inline implementation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    /// Name of a pipeline to run as a sub-pipeline (a child run per activation).
    /// Mutually exclusive with `component` and an inline implementation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskImpl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentImpl>,
    #[serde(rename = "if", default, skip_serializing_if = "Option::is_none")]
    pub if_: Option<TaskImpl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub any: Option<AnyImpl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human_review: Option<HumanReviewImpl>,
    /// Input name -> wire (or literal). `enabled` is the special skip input.
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub inputs: IndexMap<String, InputWire>,
    /// Component and pipeline nodes: the inner inputs (same as `inputs`).
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub arguments: IndexMap<String, InputWire>,
    /// Declared outputs (task/agent/if nodes).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<OutputSpec>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub retries: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// The implementation a graph node names (see [`NodeSpec::implementation`]).
pub enum NodeImplRef<'a> {
    Component(&'a str),
    Pipeline(&'a str),
    Task(&'a TaskImpl),
    Agent(&'a AgentImpl),
    If(&'a TaskImpl),
    Any(&'a AnyImpl),
    HumanReview(&'a HumanReviewImpl),
}

impl NodeSpec {
    /// The one implementation of this node: a library component, a pipeline, or
    /// exactly one inline `task`/`agent`/`if`/`any`. The error says what is wrong.
    pub fn implementation(&self) -> Result<NodeImplRef<'_>, String> {
        let mut inline: Vec<NodeImplRef<'_>> = Vec::new();
        if let Some(t) = &self.task {
            inline.push(NodeImplRef::Task(t));
        }
        if let Some(a) = &self.agent {
            inline.push(NodeImplRef::Agent(a));
        }
        if let Some(t) = &self.if_ {
            inline.push(NodeImplRef::If(t));
        }
        if let Some(a) = &self.any {
            inline.push(NodeImplRef::Any(a));
        }
        if let Some(h) = &self.human_review {
            inline.push(NodeImplRef::HumanReview(h));
        }
        match (&self.component, &self.pipeline) {
            (Some(_), Some(_)) => Err("a node takes either `component` or `pipeline`, not both".into()),
            (Some(name), None) => {
                if !inline.is_empty() {
                    return Err("a node takes either `component` or an inline implementation, not both".into());
                }
                Ok(NodeImplRef::Component(name))
            }
            (None, Some(name)) => {
                if !inline.is_empty() {
                    return Err("a node takes either `pipeline` or an inline implementation, not both".into());
                }
                Ok(NodeImplRef::Pipeline(name))
            }
            (None, None) => match inline.len() {
                0 => Err("no implementation: give one of `task`, `agent`, `if`, `any`, `human_review`, `component` or `pipeline`".into()),
                1 => Ok(inline.pop().unwrap()),
                _ => Err("more than one implementation given; use exactly one of `task`, `agent`, `if`, `any`, `human_review`, `component`, `pipeline`".into()),
            },
        }
    }
}

/// The kind of a node (a component resolves to the kind of its implementation).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Task,
    Agent,
    If,
    Any,
    /// A sub-pipeline: runs another pipeline by name, as a child run per activation.
    Pipeline,
    /// A human review step: waits for a person's decision.
    HumanReview,
}

/// Outputs of a sub-pipeline node that an inner pipeline can't use as output names.
pub const SUBPIPELINE_RESERVED_OUTPUTS: &[&str] = &["run_id", "status", "cost_usd", "enabled"];

pub enum ImplRef<'a> {
    Task(&'a TaskImpl),
    Agent(&'a AgentImpl),
    If(&'a TaskImpl),
    Any(&'a AnyImpl),
    HumanReview(&'a HumanReviewImpl),
    Graph {
        nodes: &'a IndexMap<String, NodeSpec>,
        output_values: &'a IndexMap<String, Value>,
    },
}

/// Outputs every node of this kind provides besides the declared ones.
pub fn builtin_outputs(kind: NodeKind) -> &'static [(&'static str, ValueType)] {
    match kind {
        NodeKind::Task => &[("stdout", ValueType::String), ("stderr", ValueType::String), ("exit_code", ValueType::Integer), ("enabled", ValueType::Boolean)],
        NodeKind::Agent => &[("result", ValueType::String), ("session_id", ValueType::String), ("cost_usd", ValueType::Number), ("enabled", ValueType::Boolean)],
        NodeKind::If => &[
            ("negative", ValueType::Boolean),
            ("stdout", ValueType::String),
            ("stderr", ValueType::String),
            ("exit_code", ValueType::Integer),
            ("enabled", ValueType::Boolean),
        ],
        NodeKind::Any => &[("value", ValueType::Any), ("source", ValueType::String), ("count", ValueType::Integer), ("exhausted", ValueType::Boolean), ("enabled", ValueType::Boolean)],
        // The child run of this activation, its final status and its total agent cost.
        NodeKind::Pipeline => &[("run_id", ValueType::String), ("status", ValueType::String), ("cost_usd", ValueType::Number), ("enabled", ValueType::Boolean)],
        // `approved`, `feedback` and `given_up` are present only for their decision (skipped otherwise).
        NodeKind::HumanReview => &[
            ("approved", ValueType::Boolean),
            ("feedback", ValueType::String),
            ("given_up", ValueType::Boolean),
            ("decision", ValueType::String),
            ("comments", ValueType::String),
            ("review_id", ValueType::String),
            ("enabled", ValueType::Boolean),
        ],
    }
}

/// Outputs of a `human_review` node that are skipped unless the decision produced them.
pub const REVIEW_BRANCH_OUTPUTS: &[&str] = &["approved", "feedback", "given_up"];

impl ComponentBody {
    pub fn implementation(&self) -> Result<ImplRef<'_>, String> {
        let mut found: Vec<ImplRef<'_>> = Vec::new();
        if let Some(t) = &self.task {
            found.push(ImplRef::Task(t));
        }
        if let Some(a) = &self.agent {
            found.push(ImplRef::Agent(a));
        }
        if let Some(t) = &self.if_ {
            found.push(ImplRef::If(t));
        }
        if let Some(a) = &self.any {
            found.push(ImplRef::Any(a));
        }
        if let Some(h) = &self.human_review {
            found.push(ImplRef::HumanReview(h));
        }
        if !self.nodes.is_empty() {
            found.push(ImplRef::Graph { nodes: &self.nodes, output_values: &self.output_values });
        }
        match found.len() {
            0 => Err("no implementation: give one of `task`, `agent`, `if`, `any`, `human_review` or `nodes`".into()),
            1 => Ok(found.pop().unwrap()),
            _ => Err("more than one implementation given; use exactly one of `task`, `agent`, `if`, `any`, `human_review`, `nodes`".into()),
        }
    }

    pub fn kind(&self) -> Option<NodeKind> {
        match self.implementation() {
            Ok(ImplRef::Task(_)) => Some(NodeKind::Task),
            Ok(ImplRef::Agent(_)) => Some(NodeKind::Agent),
            Ok(ImplRef::If(_)) => Some(NodeKind::If),
            Ok(ImplRef::Any(_)) => Some(NodeKind::Any),
            Ok(ImplRef::HumanReview(_)) => Some(NodeKind::HumanReview),
            _ => None,
        }
    }

    /// Declared outputs plus the ones every implementation of this kind provides.
    /// For a graph: its `output_values` names.
    pub fn effective_outputs(&self) -> Vec<OutputSpec> {
        let mut outs = self.outputs.clone();
        let add = |name: &str, ty: ValueType, outs: &mut Vec<OutputSpec>| {
            if !outs.iter().any(|o| o.name == name) {
                outs.push(OutputSpec { name: name.to_string(), ty, description: None, optional: false });
            }
        };
        match self.implementation() {
            Ok(ImplRef::Graph { output_values, .. }) => {
                for name in output_values.keys() {
                    add(name, ValueType::Any, &mut outs);
                }
            }
            Ok(_) => {
                if let Some(kind) = self.kind() {
                    for (name, ty) in builtin_outputs(kind) {
                        add(name, *ty, &mut outs);
                    }
                }
            }
            Err(_) => {}
        }
        outs
    }

    /// Outputs the user declared (excluding builtins), i.e. the ones an agent
    /// must produce through structured output.
    pub fn declared_outputs(&self) -> &[OutputSpec] {
        &self.outputs
    }
}

impl ComponentSpec {
    /// The pipeline as a graph. A pipeline that is a single task/agent/if/any
    /// becomes one node `main` with every pipeline input wired in.
    pub fn as_graph(&self) -> Result<(IndexMap<String, NodeSpec>, IndexMap<String, Value>), String> {
        match self.body.implementation()? {
            ImplRef::Graph { nodes, output_values } => Ok((nodes.clone(), output_values.clone())),
            _ => {
                let b = &self.body;
                let node = NodeSpec {
                    task: b.task.clone(),
                    agent: b.agent.clone(),
                    if_: b.if_.clone(),
                    any: b.any.clone(),
                    human_review: b.human_review.clone(),
                    inputs: b.inputs.iter().map(|i| (i.name.clone(), InputWire::wire(format!("pipeline.{}", i.name)))).collect(),
                    outputs: b.outputs.clone(),
                    ..Default::default()
                };
                let mut nodes = IndexMap::new();
                nodes.insert("main".to_string(), node);
                let outputs = b.effective_outputs().into_iter().map(|o| (o.name.clone(), Value::String(format!("main.{}", o.name)))).collect();
                Ok((nodes, outputs))
            }
        }
    }
}

const COMPONENT_KEYS: &[&str] = &["name", "description", "inputs", "outputs", "task", "agent", "if", "any", "human_review", "nodes", "output_values"];

/// Parse a component or pipeline from YAML or JSON text.
pub fn parse_component(text: &str) -> Result<ComponentSpec, String> {
    // Go through serde_json::Value so YAML and JSON share one deserializer and
    // externally-tagged shapes behave identically.
    let value: Value = if text.trim_start().starts_with('{') {
        serde_json::from_str(text).map_err(|e| format!("invalid JSON: {e}"))?
    } else {
        serde_yaml::from_str(text).map_err(|e| format!("invalid YAML: {e}"))?
    };
    if let Some(m) = value.as_object() {
        for k in m.keys() {
            if !COMPONENT_KEYS.contains(&k.as_str()) {
                let hint = match k.as_str() {
                    "loop" | "graph" => " (graph model v2 has no loop/graph containers: loops are cycles through an `any` node, see docs/graph-model.md)",
                    _ => "",
                };
                return Err(format!("invalid component spec: unknown field `{k}`, expected one of {}{hint}", COMPONENT_KEYS.join(", ")));
            }
        }
    }
    serde_json::from_value(value).map_err(|e| format!("invalid component spec: {e}"))
}

/// Deserialize a `ComponentSpec`, falling back to an empty one (runs recorded
/// with the old graph model can no longer be parsed but should still load).
pub fn lenient_spec<'de, D: Deserializer<'de>>(d: D) -> Result<ComponentSpec, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(serde_json::from_value(v).unwrap_or_default())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_wire_forms() {
        let n: NodeSpec = serde_json::from_value(serde_json::json!({
            "task": {"script": "x"},
            "inputs": {
                "a": "x.y",
                "b": {"from": "x.z", "required": false, "default": ""},
                "c": 5,
                "d": {"value": "text"},
                "e": [1, 2]
            }
        }))
        .unwrap();
        assert_eq!(n.inputs["a"], InputWire::wire("x.y"));
        assert!(!n.inputs["b"].required);
        assert_eq!(n.inputs["c"].value, Some(serde_json::json!(5)));
        assert_eq!(n.inputs["d"].value, Some(serde_json::json!("text")));
        assert_eq!(n.inputs["e"].value, Some(serde_json::json!([1, 2])));
        // Round trip.
        let again: NodeSpec = serde_json::from_value(serde_json::to_value(&n).unwrap()).unwrap();
        assert_eq!(again, n);
    }

    #[test]
    fn agent_role_key_and_worker_alias() {
        let agent = |key: &str| parse_component(&format!("nodes:
  a:
    agent:
      {key}: coder
      prompt: hi
")).unwrap();
        for key in ["role", "worker"] {
            let c = agent(key);
            assert_eq!(c.body.nodes["a"].agent.as_ref().unwrap().worker.as_deref(), Some("coder"), "{key}");
        }
        // Both keys at once are a duplicate field; the key serializes as `role`.
        assert!(parse_component("nodes:
  a:
    agent:
      role: a
      worker: b
      prompt: hi
").is_err());
        assert!(serde_json::to_string(&agent("worker")).unwrap().contains("\"role\":\"coder\""));
    }

    #[test]
    fn old_syntax_is_rejected() {
        assert!(parse_component("nodes:\n  a: { task: { script: x }, depends_on: [b] }\n").is_err());
        assert!(parse_component("nodes:\n  a: { task: { script: x }, when: x }\n").is_err());
        assert!(parse_component("nodes:\n  a: { loop: { nodes: {} } }\n").is_err());
        assert!(parse_component("loop: {}\n").unwrap_err().contains("any"));
    }
}

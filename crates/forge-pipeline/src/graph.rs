//! Resolving nodes: which implementation, which inputs (and where they come
//! from), which outputs. Shared by validation and the engine.

use crate::spec::{builtin_outputs, AgentImpl, AnyImpl, ImplRef, InputWire, NodeKind, NodeSpec, OutputSpec, TaskImpl, ValueType};
use crate::validate::ComponentLibrary;
use crate::wire::{parse_wire, WireRef};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum InputSource {
    Wire(WireRef),
    Literal(Value),
    /// Nothing is wired: the default (or `null`), or `true` for `enabled`.
    Unwired,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InputDef {
    pub name: String,
    pub source: InputSource,
    pub required: bool,
    pub default: Option<Value>,
    pub ty: ValueType,
}

#[derive(Debug, Clone)]
pub enum NodeImpl {
    Task(TaskImpl),
    Agent(AgentImpl),
    If(TaskImpl),
    Any(AnyImpl),
}

#[derive(Debug, Clone)]
pub struct ResolvedNode {
    pub kind: NodeKind,
    pub imp: NodeImpl,
    pub component: Option<String>,
    pub inputs: Vec<InputDef>,
    /// Outputs the user declared (files / structured output).
    pub declared_outputs: Vec<OutputSpec>,
    /// Every output name this node has, builtins and `enabled` included.
    pub outputs: Vec<OutputSpec>,
    pub retries: u32,
    pub timeout_secs: Option<u64>,
    pub display_name: Option<String>,
    pub description: Option<String>,
}

impl ResolvedNode {
    pub fn has_output(&self, name: &str) -> bool {
        self.outputs.iter().any(|o| o.name == name)
    }
    pub fn input(&self, name: &str) -> Option<&InputDef> {
        self.inputs.iter().find(|i| i.name == name)
    }
    /// Names templates may use as `inputs.<name>`.
    pub fn input_names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.inputs.iter().map(|i| i.name.clone()).collect();
        if !v.iter().any(|n| n == "enabled") {
            v.push("enabled".into());
        }
        v
    }
}

fn source_of(w: &InputWire) -> Result<InputSource, String> {
    match (&w.from, &w.value) {
        (Some(f), _) => Ok(InputSource::Wire(parse_wire(f)?)),
        (None, Some(v)) => Ok(InputSource::Literal(v.clone())),
        (None, None) => Err("input has neither `from` nor `value`".into()),
    }
}

fn def_from(name: &str, w: &InputWire, ty: ValueType) -> Result<InputDef, String> {
    let source = source_of(w).map_err(|e| format!("input `{name}`: {e}"))?;
    Ok(InputDef { name: name.to_string(), source, required: w.required, default: w.default.clone(), ty })
}

/// Resolve a node of a graph (inline implementation or library component).
pub fn resolve_node(node: &NodeSpec, lib: &dyn ComponentLibrary) -> Result<ResolvedNode, String> {
    let inline = [node.task.is_some(), node.agent.is_some(), node.if_.is_some(), node.any.is_some()].iter().filter(|b| **b).count();
    let (kind, imp, declared, comp_inputs): (NodeKind, NodeImpl, Vec<OutputSpec>, Option<Vec<crate::spec::InputSpec>>) = match &node.component {
        Some(name) => {
            if inline > 0 {
                return Err("a node takes either `component` or an inline implementation, not both".into());
            }
            if !node.outputs.is_empty() {
                return Err("a component node takes its outputs from the component; remove `outputs`".into());
            }
            let c = lib.get(name).ok_or_else(|| format!("unknown component `{name}`"))?;
            let (kind, imp) = match c.body.implementation()? {
                ImplRef::Task(t) => (NodeKind::Task, NodeImpl::Task(t.clone())),
                ImplRef::Agent(a) => (NodeKind::Agent, NodeImpl::Agent(a.clone())),
                ImplRef::If(t) => (NodeKind::If, NodeImpl::If(t.clone())),
                ImplRef::Any(a) => (NodeKind::Any, NodeImpl::Any(a.clone())),
                ImplRef::Graph { .. } => return Err(format!("component `{name}` is a graph; only task/agent/if/any components can be used as nodes")),
            };
            (kind, imp, c.body.outputs.clone(), Some(c.body.inputs.clone()))
        }
        None => {
            if inline == 0 {
                return Err("no implementation: give one of `task`, `agent`, `if`, `any` or `component`".into());
            }
            if inline > 1 {
                return Err("more than one implementation given; use exactly one of `task`, `agent`, `if`, `any`, `component`".into());
            }
            if !node.arguments.is_empty() {
                return Err("`arguments` is only for component nodes; use `inputs`".into());
            }
            let (kind, imp) = if let Some(t) = &node.task {
                (NodeKind::Task, NodeImpl::Task(t.clone()))
            } else if let Some(a) = &node.agent {
                (NodeKind::Agent, NodeImpl::Agent(a.clone()))
            } else if let Some(t) = &node.if_ {
                (NodeKind::If, NodeImpl::If(t.clone()))
            } else {
                (NodeKind::Any, NodeImpl::Any(node.any.clone().unwrap()))
            };
            (kind, imp, node.outputs.clone(), None)
        }
    };

    // Inputs.
    let mut wires: Vec<(&String, &InputWire)> = node.inputs.iter().collect();
    wires.extend(node.arguments.iter());
    let mut inputs: Vec<InputDef> = Vec::new();
    match &comp_inputs {
        Some(spec_inputs) => {
            for (name, w) in &wires {
                if name.as_str() != "enabled" && !spec_inputs.iter().any(|i| &i.name == *name) {
                    return Err(format!("component has no input `{name}`"));
                }
                if inputs.iter().any(|i| &i.name == *name) {
                    return Err(format!("input `{name}` is given twice (in `inputs` and `arguments`)"));
                }
                let ty = spec_inputs.iter().find(|i| &i.name == *name).map(|i| i.ty).unwrap_or_default();
                let mut d = def_from(name, w, ty)?;
                if let Some(spec) = spec_inputs.iter().find(|i| &i.name == *name) {
                    if d.default.is_none() {
                        d.default = spec.default.clone();
                    }
                    d.required = w.required && !spec.optional && spec.default.is_none();
                }
                inputs.push(d);
            }
            for spec in spec_inputs {
                if inputs.iter().any(|i| i.name == spec.name) {
                    continue;
                }
                if spec.default.is_none() && !spec.optional {
                    return Err(format!("missing required input `{}`", spec.name));
                }
                inputs.push(InputDef {
                    name: spec.name.clone(),
                    source: InputSource::Unwired,
                    required: false,
                    default: spec.default.clone(),
                    ty: spec.ty,
                });
            }
        }
        None => {
            for (name, w) in &wires {
                inputs.push(def_from(name, w, ValueType::Any)?);
            }
        }
    }

    // Outputs.
    let mut names = std::collections::BTreeSet::new();
    for o in &declared {
        if !names.insert(o.name.clone()) {
            return Err(format!("duplicate output `{}`", o.name));
        }
    }
    match kind {
        NodeKind::Any => {
            if !declared.is_empty() {
                return Err("an `any` node has fixed outputs (`value`, `source`, `count`, `exhausted`); remove `outputs`".into());
            }
        }
        NodeKind::If => {
            if declared.is_empty() {
                return Err("an `if` node needs at least one declared output: the first one is the primary (condition) output".into());
            }
        }
        _ => {}
    }
    for o in &declared {
        let reserved: &[&str] = match kind {
            NodeKind::Agent => &["result", "session_id", "cost_usd", "enabled"],
            NodeKind::If => &["negative", "enabled"],
            _ => &["enabled"],
        };
        if reserved.contains(&o.name.as_str()) {
            return Err(format!("output `{}` is reserved for {}", o.name, if o.name == "enabled" { "all nodes" } else { "this kind of node" }));
        }
    }
    let mut outputs = declared.clone();
    for (name, ty) in builtin_outputs(kind) {
        if !outputs.iter().any(|o| o.name == *name) {
            outputs.push(OutputSpec { name: name.to_string(), ty: *ty, description: None, optional: false });
        }
    }
    Ok(ResolvedNode {
        kind,
        imp,
        component: node.component.clone(),
        inputs,
        declared_outputs: declared,
        outputs,
        retries: node.retries,
        timeout_secs: node.timeout_secs,
        display_name: node.display_name.clone(),
        description: node.description.clone(),
    })
}

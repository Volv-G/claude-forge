//! A resolved, UI-friendly view of a pipeline graph: nodes with their ports,
//! and the wires between ports. Built from the spec (components resolved), so
//! clients don't re-implement node resolution.

use crate::graph::{resolve_node, InputSource, NodeImpl, ResolvedNode};
use crate::spec::{ComponentSpec, InputSpec, NodeKind, ValueType};
use crate::library::ComponentLibrary;
use crate::wire::{parse_wire, render_path};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One input or output port of a node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphPort {
    pub name: String,
    #[serde(rename = "type", default)]
    pub ty: ValueType,
    /// Inputs: the wire (`node.output.path`) it is bound to, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Inputs: a literal value instead of a wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub literal: Option<Value>,
    /// Inputs: required inputs skip the node when their source is skipped.
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    /// The special `enabled` port.
    #[serde(default)]
    pub special: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphNode {
    pub id: String,
    pub kind: NodeKind,
    /// Display name.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    /// Sub-pipeline nodes: the referenced pipeline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub inputs: Vec<GraphPort>,
    /// Declared outputs first, then the builtins, then `enabled`.
    pub outputs: Vec<GraphPort>,
    /// The implementation's configuration (prompt, script, worker, ...).
    pub config: Value,
    /// `any` nodes: how often they may fire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_activations: Option<u32>,
    #[serde(default)]
    pub retries: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

/// A wire from one exact output to one exact input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphWire {
    pub id: String,
    /// Source node id, or `pipeline` for a pipeline input.
    pub from_node: String,
    pub from_output: String,
    /// JSON path applied to the value (`.items[0]`), empty if none.
    pub path: String,
    pub to_node: String,
    pub to_input: String,
    pub required: bool,
}

/// A pipeline output (`output_values` entry): a wire into the pipeline's result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphOutput {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_output: Option<String>,
    pub path: String,
    /// A literal output value (not a wire).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub literal: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphView {
    pub nodes: Vec<GraphNode>,
    pub wires: Vec<GraphWire>,
    pub pipeline_inputs: Vec<InputSpec>,
    pub outputs: Vec<GraphOutput>,
}

fn node_view(id: &str, rn: &ResolvedNode) -> GraphNode {
    let mut inputs: Vec<GraphPort> = Vec::new();
    for i in &rn.inputs {
        let (from, literal) = match &i.source {
            InputSource::Wire(w) => (Some(format!("{}.{}{}", w.node, w.output, render_path(&w.path))), None),
            InputSource::Literal(v) => (None, Some(v.clone())),
            InputSource::Unwired => (None, None),
        };
        inputs.push(GraphPort { name: i.name.clone(), ty: i.ty, from, literal, required: i.required, default: i.default.clone(), special: i.name == "enabled" });
    }
    if !inputs.iter().any(|p| p.name == "enabled") {
        inputs.push(GraphPort { name: "enabled".into(), ty: ValueType::Boolean, from: None, literal: None, required: true, default: None, special: true });
    }
    // `enabled` last.
    inputs.sort_by_key(|p| p.special);
    let mut outputs: Vec<GraphPort> = rn
        .outputs
        .iter()
        .map(|o| GraphPort { name: o.name.clone(), ty: o.ty, from: None, literal: None, required: false, default: None, special: o.name == "enabled" })
        .collect();
    outputs.sort_by_key(|p| p.special);
    let (config, max_activations) = match &rn.imp {
        NodeImpl::Task(t) | NodeImpl::If(t) => (serde_json::to_value(t).unwrap_or(Value::Null), None),
        NodeImpl::Agent(a) => (serde_json::to_value(a).unwrap_or(Value::Null), None),
        NodeImpl::Any(a) => (serde_json::to_value(a).unwrap_or(Value::Null), Some(a.max_activations)),
        NodeImpl::HumanReview(h) => (serde_json::to_value(h).unwrap_or(Value::Null), None),
        // The inner pipeline's description and interface.
        NodeImpl::Pipeline { spec, .. } => (
            serde_json::json!({ "description": spec.description, "inputs": spec.body.inputs, "outputs": rn.declared_outputs }),
            None,
        ),
    };
    GraphNode {
        id: id.to_string(),
        kind: rn.kind,
        name: rn.display_name.clone().unwrap_or_else(|| id.to_string()),
        component: rn.component.clone(),
        pipeline: rn.pipeline().map(|(name, _)| name.to_string()),
        description: rn.description.clone(),
        inputs,
        outputs,
        config,
        max_activations,
        retries: rn.retries,
        timeout_secs: rn.timeout_secs,
    }
}

/// Build the view of a pipeline. Fails when a node can't be resolved (the
/// validation diagnostics say why).
pub fn graph_view(spec: &ComponentSpec, lib: &dyn ComponentLibrary) -> Result<GraphView, String> {
    let (nodes, output_values) = spec.as_graph()?;
    let mut views = Vec::new();
    let mut wires = Vec::new();
    for (id, node) in &nodes {
        let rn = resolve_node(node, lib).map_err(|e| format!("node `{id}`: {e}"))?;
        for i in &rn.inputs {
            if let InputSource::Wire(w) = &i.source {
                wires.push(GraphWire {
                    id: format!("{}.{}->{}.{}", w.node, w.output, id, i.name),
                    from_node: w.node.clone(),
                    from_output: w.output.clone(),
                    path: render_path(&w.path),
                    to_node: id.clone(),
                    to_input: i.name.clone(),
                    required: i.required,
                });
            }
        }
        views.push(node_view(id, &rn));
    }
    let outputs = output_values
        .iter()
        .map(|(name, v)| match v.as_str().and_then(|s| parse_wire(s).ok()) {
            Some(w) => GraphOutput { name: name.clone(), from_node: Some(w.node), from_output: Some(w.output), path: render_path(&w.path), literal: None },
            None => GraphOutput { name: name.clone(), from_node: None, from_output: None, path: String::new(), literal: Some(v.clone()) },
        })
        .collect();
    Ok(GraphView { nodes: views, wires, pipeline_inputs: spec.body.inputs.clone(), outputs })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::parse_component;
    use crate::validate::EmptyLibrary;

    #[test]
    fn builds_ports_and_wires() {
        let spec = parse_component(
            r#"
inputs: [{ name: task }]
nodes:
  work: { any: { max_activations: 3 }, inputs: { start: pipeline.task, again: fix.stdout } }
  fix: { task: { script: x }, inputs: { n: work.count, item: "work.value.items[0]" } }
  check:
    if: { script: x }
    inputs: { enabled: fix.enabled }
    outputs: [{ name: ok, type: boolean }]
output_values: { last: check.ok, lit: 5 }
"#,
        )
        .unwrap();
        let g = graph_view(&spec, &EmptyLibrary).unwrap();
        assert_eq!(g.nodes.len(), 3);
        let work = &g.nodes[0];
        assert_eq!(work.max_activations, Some(3));
        assert_eq!(work.outputs.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(), ["value", "source", "count", "exhausted", "enabled"]);
        assert_eq!(work.inputs.last().unwrap().name, "enabled");
        let w = g.wires.iter().find(|w| w.to_input == "item").unwrap();
        assert_eq!((w.from_node.as_str(), w.from_output.as_str(), w.path.as_str()), ("work", "value", ".items[0]"));
        assert!(g.wires.iter().any(|w| w.from_node == "pipeline" && w.from_output == "task" && w.to_node == "work"));
        assert!(g.wires.iter().any(|w| w.to_node == "check" && w.to_input == "enabled" && w.from_output == "enabled"));
        let check = &g.nodes[2];
        assert_eq!(check.outputs[0].name, "ok");
        assert!(check.outputs.iter().any(|o| o.name == "negative"));
        assert_eq!(g.outputs[0].from_node.as_deref(), Some("check"));
        assert_eq!(g.outputs[1].literal, Some(serde_json::json!(5)));
        assert_eq!(g.pipeline_inputs.len(), 1);
    }

    #[test]
    fn unresolvable_node_is_an_error() {
        let spec = parse_component("nodes:\n  a: { component: nope }\n").unwrap();
        assert!(graph_view(&spec, &EmptyLibrary).unwrap_err().contains("unknown component"));
    }

    #[test]
    fn pipeline_node_names_the_inner_pipeline() {
        let mut lib: std::collections::HashMap<String, ComponentSpec> = std::collections::HashMap::new();
        lib.insert(
            "inner".into(),
            parse_component("description: the inner one\ninputs: [{ name: task, type: string }]\nnodes:\n  a: { task: { script: x } }\noutput_values: { done: a.exit_code }\n").unwrap(),
        );
        let spec = parse_component("nodes:\n  dev: { pipeline: inner, inputs: { task: pipeline.t } }\n").unwrap();
        let g = graph_view(&spec, &lib).unwrap();
        let dev = &g.nodes[0];
        assert_eq!((dev.kind, dev.pipeline.as_deref()), (NodeKind::Pipeline, Some("inner")));
        assert_eq!(dev.config["description"], "the inner one");
        assert_eq!(dev.config["inputs"][0]["name"], "task");
        assert_eq!(dev.config["outputs"][0]["name"], "done");
        assert_eq!(dev.outputs.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(), ["done", "run_id", "status", "cost_usd", "enabled"]);
        let json = serde_json::to_value(dev).unwrap();
        assert_eq!((json["kind"].as_str(), json["pipeline"].as_str()), (Some("pipeline"), Some("inner")));
    }
}

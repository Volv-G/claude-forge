//! Resolving nodes: which implementation, which inputs (and where they come
//! from), which outputs. Shared by validation and the engine.

use crate::library::{ComponentLibrary, PipelineRef, ORIGIN_SHARED};
use crate::spec::{
    builtin_outputs, AgentImpl, AnyImpl, ComponentSpec, HumanReviewImpl, ImplRef, InputSpec, InputWire, NodeImplRef, NodeKind, NodeSpec, OutputSpec, TaskImpl,
    ValueType, SUBPIPELINE_RESERVED_OUTPUTS,
};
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
    HumanReview(HumanReviewImpl),
    /// A sub-pipeline. `spec` is the referenced pipeline as resolved when the
    /// node was resolved: a run keeps this one snapshot for its whole life. The
    /// snapshot's own `pipeline:` nodes are resolved again by each child run.
    Pipeline { name: String, spec: Box<ComponentSpec> },
}

#[derive(Debug, Clone)]
pub struct ResolvedNode {
    pub kind: NodeKind,
    pub imp: NodeImpl,
    pub component: Option<String>,
    pub inputs: Vec<InputDef>,
    /// Outputs the user declared (files / structured output); for a sub-pipeline,
    /// the inner pipeline's outputs.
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
    /// The referenced pipeline of a sub-pipeline node.
    pub fn pipeline(&self) -> Option<(&str, &ComponentSpec)> {
        match &self.imp {
            NodeImpl::Pipeline { name, spec } => Some((name, spec)),
            _ => None,
        }
    }
}

/// "pipeline `dev-loop` (project copy)": a referenced pipeline named with the
/// copy the library resolves it to, for diagnostics ("(shared v3)" for a shared one).
pub fn pipeline_label(name: &str, lib: &dyn ComponentLibrary) -> String {
    match lib.origin(name) {
        Some(ORIGIN_SHARED) => match lib.canonical(name).as_deref().and_then(|c| c.rsplit_once('@')) {
            Some((_, v)) => format!("pipeline `{name}` ({ORIGIN_SHARED} v{v})"),
            None => format!("pipeline `{name}` ({ORIGIN_SHARED})"),
        },
        Some(origin) => format!("pipeline `{name}` ({origin})"),
        None => format!("pipeline `{name}`"),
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

/// The outputs a sub-pipeline node gets from its pipeline: the `output_values`
/// names, typed by the pipeline's `outputs:` list where it declares them.
fn subpipeline_outputs(p: &ComponentSpec, output_values: &indexmap::IndexMap<String, Value>, label: &str) -> Result<Vec<OutputSpec>, String> {
    let mut out = Vec::new();
    for name in output_values.keys() {
        if SUBPIPELINE_RESERVED_OUTPUTS.contains(&name.as_str()) {
            return Err(format!("{label} has an output `{name}`, but `{name}` is reserved for sub-pipeline nodes ({})", SUBPIPELINE_RESERVED_OUTPUTS.join(", ")));
        }
        let typed = p.body.outputs.iter().find(|o| &o.name == name);
        out.push(OutputSpec {
            name: name.clone(),
            ty: typed.map(|o| o.ty).unwrap_or_default(),
            description: typed.and_then(|o| o.description.clone()),
            // The child run decides success; a skipped inner output arrives as `null`.
            optional: true,
        });
    }
    Ok(out)
}

/// Resolve a node of a graph (inline implementation, library component or sub-pipeline).
pub fn resolve_node(node: &NodeSpec, lib: &dyn ComponentLibrary) -> Result<ResolvedNode, String> {
    // `owner` names the thing whose inputs are checked, in errors.
    let (kind, imp, declared, inner_inputs, owner): (NodeKind, NodeImpl, Vec<OutputSpec>, Option<Vec<InputSpec>>, String) = match node.implementation()? {
        NodeImplRef::Component(name) => {
            if !node.outputs.is_empty() {
                return Err("a component node takes its outputs from the component; remove `outputs`".into());
            }
            PipelineRef::parse(name)?;
            let c = lib.get(name).ok_or_else(|| format!("unknown component `{name}`"))?;
            let (kind, imp) = match c.body.implementation()? {
                ImplRef::Task(t) => (NodeKind::Task, NodeImpl::Task(t.clone())),
                ImplRef::Agent(a) => (NodeKind::Agent, NodeImpl::Agent(a.clone())),
                ImplRef::If(t) => (NodeKind::If, NodeImpl::If(t.clone())),
                ImplRef::Any(a) => (NodeKind::Any, NodeImpl::Any(a.clone())),
                ImplRef::HumanReview(h) => (NodeKind::HumanReview, NodeImpl::HumanReview(h.clone())),
                ImplRef::Graph { .. } => return Err(format!("`{name}` is a pipeline: use `pipeline: {name}`")),
            };
            (kind, imp, c.body.outputs.clone(), Some(c.body.inputs.clone()), "component".to_string())
        }
        NodeImplRef::Pipeline(name) => {
            if !node.outputs.is_empty() {
                return Err("a pipeline node takes its outputs from the pipeline; remove `outputs`".into());
            }
            PipelineRef::parse(name)?;
            let p = lib.get(name).ok_or_else(|| format!("unknown pipeline `{name}`"))?;
            let label = pipeline_label(name, lib);
            let declared = match p.body.implementation().map_err(|e| format!("{label} is invalid: {e}"))? {
                ImplRef::Graph { output_values, .. } => subpipeline_outputs(&p, output_values, &label)?,
                _ => return Err(format!("`{name}` is a component, not a pipeline (it has no `nodes`): use `component: {name}`")),
            };
            let inputs = p.body.inputs.clone();
            (NodeKind::Pipeline, NodeImpl::Pipeline { name: name.to_string(), spec: Box::new(p) }, declared, Some(inputs), label)
        }
        inline => {
            if !node.arguments.is_empty() {
                return Err("`arguments` is only for component and pipeline nodes; use `inputs`".into());
            }
            let (kind, imp) = match inline {
                NodeImplRef::Task(t) => (NodeKind::Task, NodeImpl::Task(t.clone())),
                NodeImplRef::Agent(a) => (NodeKind::Agent, NodeImpl::Agent(a.clone())),
                NodeImplRef::If(t) => (NodeKind::If, NodeImpl::If(t.clone())),
                NodeImplRef::Any(a) => (NodeKind::Any, NodeImpl::Any(a.clone())),
                NodeImplRef::HumanReview(h) => (NodeKind::HumanReview, NodeImpl::HumanReview(h.clone())),
                NodeImplRef::Component(_) | NodeImplRef::Pipeline(_) => unreachable!(),
            };
            (kind, imp, node.outputs.clone(), None, String::new())
        }
    };

    // Inputs.
    let mut wires: Vec<(&String, &InputWire)> = node.inputs.iter().collect();
    wires.extend(node.arguments.iter());
    let mut inputs: Vec<InputDef> = Vec::new();
    match &inner_inputs {
        Some(spec_inputs) => {
            for (name, w) in &wires {
                if name.as_str() != "enabled" && !spec_inputs.iter().any(|i| &i.name == *name) {
                    return Err(format!("{owner} has no input `{name}`"));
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
                    return Err(if kind == NodeKind::Pipeline {
                        format!("missing required input `{}` of {owner}", spec.name)
                    } else {
                        format!("missing required input `{}`", spec.name)
                    });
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
        NodeKind::HumanReview => {
            if !declared.is_empty() {
                return Err("a `human_review` node has fixed outputs (`approved`, `feedback`, `given_up`, `decision`, `comments`, `review_id`); remove `outputs`".into());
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
            // Already refused above, with the pipeline named.
            NodeKind::Pipeline => SUBPIPELINE_RESERVED_OUTPUTS,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::parse_component;
    use std::collections::HashMap;

    /// A library whose entries all report the same origin.
    struct Lib(HashMap<String, ComponentSpec>, Option<&'static str>);
    impl ComponentLibrary for Lib {
        fn get(&self, name: &str) -> Option<ComponentSpec> {
            self.0.get(name).cloned()
        }
        fn origin(&self, name: &str) -> Option<&'static str> {
            self.0.contains_key(name).then_some(self.1).flatten()
        }
    }

    const INNER: &str = r#"
name: inner
inputs:
  - { name: task, type: string }
  - { name: test_command, type: string, default: "cargo test" }
  - { name: note, type: string, optional: true }
outputs:
  - { name: done, type: boolean }
nodes:
  a: { task: { script: x }, inputs: { t: pipeline.task } }
output_values:
  done: a.exit_code
  log: a.stdout
"#;

    fn lib(origin: Option<&'static str>) -> Lib {
        let mut m = HashMap::new();
        m.insert("inner".to_string(), parse_component(INNER).unwrap());
        m.insert("comp".to_string(), parse_component("inputs: [{ name: x }]\ntask: { script: x }\n").unwrap());
        m.insert("bad".to_string(), parse_component("nodes:\n  a: { task: { script: x } }\noutput_values: { status: a.stdout }\n").unwrap());
        Lib(m, origin)
    }

    fn node(yaml: &str) -> NodeSpec {
        serde_yaml::from_str(yaml).unwrap()
    }

    #[test]
    fn pipeline_node_resolves_inputs_and_outputs() {
        let rn = resolve_node(&node("pipeline: inner\ninputs: { task: x.y, enabled: g.value }\n"), &lib(None)).unwrap();
        assert_eq!(rn.kind, NodeKind::Pipeline);
        let (name, spec) = rn.pipeline().unwrap();
        assert_eq!((name, spec.name.as_deref()), ("inner", Some("inner")));
        // Inputs: the wired one typed from the inner spec, the defaulted and optional ones unwired.
        let task = rn.input("task").unwrap();
        assert_eq!((task.ty, task.required), (ValueType::String, true));
        let tc = rn.input("test_command").unwrap();
        assert_eq!((&tc.source, tc.default.clone()), (&InputSource::Unwired, Some(serde_json::json!("cargo test"))));
        assert!(rn.input("note").is_some());
        // Outputs: `output_values` names (typed by `outputs:`), then the builtins.
        let outs: Vec<(&str, ValueType)> = rn.outputs.iter().map(|o| (o.name.as_str(), o.ty)).collect();
        assert_eq!(
            outs,
            [
                ("done", ValueType::Boolean),
                ("log", ValueType::Any),
                ("run_id", ValueType::String),
                ("status", ValueType::String),
                ("cost_usd", ValueType::Number),
                ("enabled", ValueType::Boolean)
            ]
        );
        assert!(rn.declared_outputs.iter().all(|o| o.optional));
        // `arguments:` is an alias of `inputs:`.
        assert!(resolve_node(&node("pipeline: inner\narguments: { task: x.y }\n"), &lib(None)).is_ok());
    }

    #[test]
    fn pipeline_node_errors() {
        let cases: &[(&str, Option<&'static str>, &str)] = &[
            ("pipeline: nope\n", None, "unknown pipeline `nope`"),
            ("pipeline: inner\n", None, "missing required input `task` of pipeline `inner`"),
            ("pipeline: inner\n", Some("project copy"), "missing required input `task` of pipeline `inner` (project copy)"),
            ("pipeline: inner\ninputs: { task: a.b, build_command: x }\n", Some("project copy"), "pipeline `inner` (project copy) has no input `build_command`"),
            ("pipeline: inner\ninputs: { task: a.b }\noutputs: [{ name: o }]\n", None, "takes its outputs from the pipeline"),
            ("pipeline: inner\ncomponent: comp\n", None, "either `component` or `pipeline`"),
            ("pipeline: inner\ntask: { script: x }\n", None, "either `pipeline` or an inline implementation"),
            ("pipeline: comp\ninputs: { x: 1 }\n", None, "`comp` is a component, not a pipeline"),
            ("pipeline: bad\n", Some("built-in"), "pipeline `bad` (built-in) has an output `status`, but `status` is reserved"),
            ("component: inner\n", None, "`inner` is a pipeline: use `pipeline: inner`"),
            ("task: { script: x }\narguments: { a: 1 }\n", None, "only for component and pipeline nodes"),
        ];
        for (yaml, origin, want) in cases {
            let err = resolve_node(&node(yaml), &lib(*origin)).unwrap_err();
            assert!(err.contains(want), "{yaml}: {err}");
        }
    }
}

//! Static validation of pipelines (graph model v2).

use crate::expr::PathSeg;
use crate::graph::{resolve_node, InputSource, NodeImpl, ResolvedNode};
use crate::spec::{is_valid_node_id, ComponentSpec, ImplRef, InputSpec, NodeKind};
use crate::template::Template;
use crate::wire::{parse_wire, PIPELINE};
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

/// Resolves `component: <name>` references.
pub trait ComponentLibrary: Send + Sync {
    fn get(&self, name: &str) -> Option<ComponentSpec>;
}

/// A library with no components.
pub struct EmptyLibrary;
impl ComponentLibrary for EmptyLibrary {
    fn get(&self, _: &str) -> Option<ComponentSpec> {
        None
    }
}

impl ComponentLibrary for HashMap<String, ComponentSpec> {
    fn get(&self, name: &str) -> Option<ComponentSpec> {
        HashMap::get(self, name).cloned()
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Diagnostic {
    /// Slash-separated location, e.g. `nodes/review`.
    pub path: String,
    pub message: String,
}

fn push(diags: &mut Vec<Diagnostic>, path: &str, message: impl Into<String>) {
    diags.push(Diagnostic { path: if path.is_empty() { "/".into() } else { path.to_string() }, message: message.into() });
}

/// All diagnostics block running.
pub fn is_blocking(_: &Diagnostic) -> bool {
    true
}

pub fn validate_component(spec: &ComponentSpec, lib: &dyn ComponentLibrary) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    let mut seen = BTreeSet::new();
    for i in &spec.body.inputs {
        if !seen.insert(&i.name) {
            push(&mut diags, "", format!("duplicate input `{}`", i.name));
        }
    }
    let mut seen = BTreeSet::new();
    for o in &spec.body.outputs {
        if !seen.insert(&o.name) {
            push(&mut diags, "", format!("duplicate output `{}`", o.name));
        }
    }
    match spec.body.implementation() {
        Err(e) => push(&mut diags, "", e),
        Ok(ImplRef::Graph { nodes, output_values }) => validate_graph(nodes, output_values, &spec.body.inputs, lib, &mut diags),
        Ok(_) => match spec.as_graph() {
            Ok((nodes, output_values)) => validate_graph(&nodes, &output_values, &spec.body.inputs, lib, &mut diags),
            Err(e) => push(&mut diags, "", e),
        },
    }
    diags
}

/// Template strings of a node implementation, with a label for diagnostics.
fn impl_templates(imp: &NodeImpl) -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = Vec::new();
    match imp {
        NodeImpl::Task(t) | NodeImpl::If(t) => {
            for (i, c) in t.command.iter().flatten().enumerate() {
                out.push((if i == 0 { "command" } else { "command argument" }, c.clone()));
            }
            out.extend(t.script.clone().map(|s| ("script", s)));
            out.extend(t.cwd.clone().map(|s| ("cwd", s)));
            out.extend(t.stdin.clone().map(|s| ("stdin", s)));
            out.extend(t.env.values().cloned().map(|s| ("env", s)));
        }
        NodeImpl::Agent(a) => {
            out.push(("prompt", a.prompt.clone()));
            out.extend(a.system_prompt.clone().map(|s| ("system_prompt", s)));
            out.extend(a.cwd.clone().map(|s| ("cwd", s)));
            out.extend(a.resume.clone().map(|s| ("resume", s)));
            out.extend(a.model.clone().map(|s| ("model", s)));
            out.extend(a.worker.clone().map(|s| ("worker", s)));
            out.extend(a.env.values().cloned().map(|s| ("env", s)));
        }
        NodeImpl::Any(_) => {}
    }
    out
}

fn check_path(diags: &mut Vec<Diagnostic>, path: &str, what: &str, p: &[PathSeg], inputs: &[String], allow_outputs: bool) {
    let Some(PathSeg::Key(root)) = p.first() else { return };
    match root.as_str() {
        "inputs" => {
            if let Some(PathSeg::Key(name)) = p.get(1) {
                if !inputs.contains(name) {
                    push(diags, path, format!("{what}: unknown input `{name}` (this node has: {})", if inputs.is_empty() { "none".into() } else { inputs.join(", ") }));
                }
            }
        }
        "run" | "node" => {}
        "outputs" if allow_outputs => {}
        "nodes" => push(
            diags,
            path,
            format!("{what}: templates can only reference this node's own inputs; `nodes.*` is gone. Wire the value into an input (`inputs: {{ x: <node>.<output> }}`) and use `{{{{ inputs.x }}}}`"),
        ),
        "loop" => push(diags, path, format!("{what}: `loop.*` is gone; loops are cycles through an `any` node (use its `count` output as the iteration number)")),
        other => push(diags, path, format!("{what}: unknown template variable `{other}`; templates can only use `inputs.<name>` (and `run`, `node`, `outputs` for tasks)")),
    }
}

fn check_templates(diags: &mut Vec<Diagnostic>, path: &str, rn: &ResolvedNode, input_names: &[String]) {
    let allow_outputs = matches!(rn.kind, NodeKind::Task | NodeKind::If);
    for (what, src) in impl_templates(&rn.imp) {
        match Template::parse(&src) {
            Err(e) => push(diags, path, format!("{what}: {e}")),
            Ok(t) => {
                for p in t.paths() {
                    check_path(diags, path, what, &p, input_names, allow_outputs);
                }
            }
        }
    }
}

fn check_impl(diags: &mut Vec<Diagnostic>, path: &str, rn: &ResolvedNode) {
    match &rn.imp {
        NodeImpl::Task(t) | NodeImpl::If(t) => match (&t.command, &t.script) {
            (None, None) => push(diags, path, "task needs `command` or `script`"),
            (Some(_), Some(_)) => push(diags, path, "task takes `command` or `script`, not both"),
            (Some(c), None) if c.is_empty() => push(diags, path, "task `command` is empty"),
            _ => {}
        },
        NodeImpl::Agent(a) => {
            if a.prompt.trim().is_empty() {
                push(diags, path, "agent `prompt` is empty");
            }
            if let Some(rt) = &a.runtime {
                if rt != "claude-code" {
                    push(diags, path, format!("unknown agent runtime `{rt}` (supported: claude-code)"));
                }
            }
        }
        NodeImpl::Any(a) => {
            if a.max_activations == 0 {
                push(diags, path, "`max_activations` must be at least 1");
            }
        }
    }
}

fn validate_graph(
    nodes: &IndexMap<String, crate::spec::NodeSpec>,
    output_values: &IndexMap<String, Value>,
    pipeline_inputs: &[InputSpec],
    lib: &dyn ComponentLibrary,
    diags: &mut Vec<Diagnostic>,
) {
    if nodes.is_empty() {
        push(diags, "", "graph has no nodes");
    }
    let mut resolved: IndexMap<&str, ResolvedNode> = IndexMap::new();
    for (id, node) in nodes {
        let npath = format!("nodes/{id}");
        if !is_valid_node_id(id) {
            push(diags, &npath, "node ids must start with a letter and contain only letters, digits, `_` and `-`");
        }
        if id == PIPELINE {
            push(diags, &npath, "`pipeline` is reserved (it names the pipeline inputs in wires)");
        }
        match resolve_node(node, lib) {
            Err(e) => push(diags, &npath, e),
            Ok(rn) => {
                check_impl(diags, &npath, &rn);
                match &node.component {
                    // Component bodies are checked against the component's own inputs.
                    Some(name) => {
                        if let Some(c) = lib.get(name) {
                            let names: Vec<String> = c.body.inputs.iter().map(|i| i.name.clone()).chain(std::iter::once("enabled".to_string())).collect();
                            check_templates(diags, &format!("{npath}<{name}>"), &rn, &names);
                        }
                    }
                    None => check_templates(diags, &npath, &rn, &rn.input_names()),
                }
                resolved.insert(id.as_str(), rn);
            }
        }
    }

    // Wires: source nodes, outputs, JSON paths.
    let mut edges: IndexMap<String, BTreeSet<String>> = IndexMap::new(); // consumer -> producers
    for (id, rn) in &resolved {
        let npath = format!("nodes/{id}");
        for input in &rn.inputs {
            let InputSource::Wire(w) = &input.source else { continue };
            let ipath = format!("{npath}/inputs/{}", input.name);
            if w.is_pipeline() {
                if !pipeline_inputs.iter().any(|i| i.name == w.output) {
                    push(diags, &ipath, format!("unknown pipeline input `{}` (pipeline inputs: {})", w.output, names_or_none(pipeline_inputs.iter().map(|i| i.name.as_str()))));
                }
                continue;
            }
            match resolved.get(w.node.as_str()) {
                None if nodes.contains_key(&w.node) => {} // that node is itself broken; reported there
                None => push(diags, &ipath, format!("unknown node `{}` in wire `{}.{}`", w.node, w.node, w.output)),
                Some(src) => {
                    if !src.has_output(&w.output) {
                        let outs: Vec<&str> = src.outputs.iter().map(|o| o.name.as_str()).collect();
                        push(diags, &ipath, format!("node `{}` has no output `{}` (outputs: {})", w.node, w.output, outs.join(", ")));
                    }
                    edges.entry(id.to_string()).or_default().insert(w.node.clone());
                }
            }
        }
    }
    for (name, v) in output_values {
        let path = format!("output_values/{name}");
        let Value::String(s) = v else { continue };
        match parse_wire(s) {
            Err(e) => push(diags, &path, e),
            Ok(w) if w.is_pipeline() => {
                if !pipeline_inputs.iter().any(|i| i.name == w.output) {
                    push(diags, &path, format!("unknown pipeline input `{}`", w.output));
                }
            }
            Ok(w) => match resolved.get(w.node.as_str()) {
                None if nodes.contains_key(&w.node) => {}
                None => push(diags, &path, format!("unknown node `{}`", w.node)),
                Some(src) if !src.has_output(&w.output) => {
                    push(diags, &path, format!("node `{}` has no output `{}`", w.node, w.output));
                }
                _ => {}
            },
        }
    }

    // Every cycle must pass through an `any` node: the non-`any` nodes alone
    // must be acyclic.
    let plain: Vec<String> = resolved.iter().filter(|(_, rn)| rn.kind != NodeKind::Any).map(|(id, _)| id.to_string()).collect();
    if let Some(cycle) = find_cycle(&plain, &edges) {
        push(
            diags,
            "",
            format!("cycle without an `any` node: {} (a loop must rejoin through an `any` node; see docs/graph-model.md)", cycle.join(" -> ")),
        );
    }
}

fn names_or_none<'a>(it: impl Iterator<Item = &'a str>) -> String {
    let v: Vec<&str> = it.collect();
    if v.is_empty() {
        "none".into()
    } else {
        v.join(", ")
    }
}

/// A cycle among `plain` nodes (edges from consumer to producers), if any.
fn find_cycle(plain: &[String], edges: &IndexMap<String, BTreeSet<String>>) -> Option<Vec<String>> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        Unseen,
        Open,
        Done,
    }
    fn visit(id: &str, edges: &IndexMap<String, BTreeSet<String>>, marks: &mut HashMap<String, Mark>, stack: &mut Vec<String>) -> Option<Vec<String>> {
        marks.insert(id.to_string(), Mark::Open);
        stack.push(id.to_string());
        for next in edges.get(id).into_iter().flatten() {
            match marks.get(next).copied() {
                None => {} // an `any` node: the cycle is allowed
                Some(Mark::Open) => {
                    let start = stack.iter().position(|s| s == next).unwrap_or(0);
                    let mut cycle: Vec<String> = stack[start..].to_vec();
                    cycle.push(next.clone());
                    return Some(cycle);
                }
                Some(Mark::Unseen) => {
                    if let Some(c) = visit(next, edges, marks, stack) {
                        return Some(c);
                    }
                }
                Some(Mark::Done) => {}
            }
        }
        stack.pop();
        marks.insert(id.to_string(), Mark::Done);
        None
    }
    let mut marks: HashMap<String, Mark> = plain.iter().map(|id| (id.clone(), Mark::Unseen)).collect();
    for id in plain {
        if marks[id] == Mark::Unseen {
            let mut stack = Vec::new();
            if let Some(c) = visit(id, edges, &mut marks, &mut stack) {
                return Some(c);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::parse_component;

    fn diags(src: &str) -> Vec<String> {
        let spec = parse_component(src).unwrap();
        validate_component(&spec, &EmptyLibrary).into_iter().map(|d| format!("{}: {}", d.path, d.message)).collect()
    }

    const OK: &str = r#"
name: demo
inputs:
  - { name: task, type: string }
nodes:
  work:
    any: { max_activations: 3 }
    inputs:
      first: pipeline.task
      again: fix.result
  fix:
    agent: { prompt: "Fix {{ inputs.what }}" }
    inputs:
      what: work.value
  check:
    if: { shell: bash, script: "echo {{ inputs.n }} > \"$FORGE_OUTPUT_OK\"" }
    inputs:
      n: work.count
    outputs:
      - { name: ok, type: boolean }
output_values:
  last: check.ok
"#;

    #[test]
    fn valid_cycle_through_any() {
        assert!(diags(OK).is_empty(), "{:?}", diags(OK));
    }

    #[test]
    fn cycle_without_any_is_an_error() {
        let d = diags(
            r#"
nodes:
  a: { task: { script: x }, inputs: { v: b.stdout } }
  b: { task: { script: x }, inputs: { v: a.stdout } }
"#,
        );
        assert!(d.iter().any(|m| m.contains("cycle without an `any` node")), "{d:?}");
    }

    #[test]
    fn unknown_node_output_and_pipeline_input() {
        let d = diags(
            r#"
inputs: [{ name: x }]
nodes:
  a: { task: { script: x }, inputs: { v: zzz.out, w: pipeline.nope } }
  b: { task: { script: x }, inputs: { v: a.nothing } }
output_values: { o: a.stdout, p: q.r }
"#,
        );
        assert!(d.iter().any(|m| m.contains("unknown node `zzz`")), "{d:?}");
        assert!(d.iter().any(|m| m.contains("unknown pipeline input `nope`")), "{d:?}");
        assert!(d.iter().any(|m| m.contains("node `a` has no output `nothing`")), "{d:?}");
        assert!(d.iter().any(|m| m.contains("unknown node `q`")), "{d:?}");
    }

    #[test]
    fn templates_only_see_own_inputs() {
        let d = diags(
            r#"
nodes:
  a: { task: { script: x } }
  b: { task: { script: "echo {{ nodes.a.outputs.stdout }} {{ inputs.zip }} {{ loop.iteration }}" }, inputs: { v: a.stdout } }
"#,
        );
        assert!(d.iter().any(|m| m.contains("`nodes.*` is gone")), "{d:?}");
        assert!(d.iter().any(|m| m.contains("unknown input `zip`")), "{d:?}");
        assert!(d.iter().any(|m| m.contains("`loop.*` is gone")), "{d:?}");
    }

    #[test]
    fn bad_wire_syntax_and_kinds() {
        let d = diags(
            r#"
nodes:
  a: { task: { script: x }, inputs: { v: "nodot", w: "a.b[" } }
  c: { any: { max_activations: 0 }, inputs: { x: a.stdout } }
  d: { if: { script: x } }
  e: { any: { max_activations: 1 }, inputs: { x: a.stdout }, outputs: [{ name: o }] }
"#,
        );
        assert!(d.iter().any(|m| m.contains("bad wire `nodot`")), "{d:?}");
        assert!(d.iter().any(|m| m.contains("at least 1")), "{d:?}");
        assert!(d.iter().any(|m| m.contains("needs at least one declared output")), "{d:?}");
        assert!(d.iter().any(|m| m.contains("fixed outputs")), "{d:?}");
    }

    #[test]
    fn components_check_inputs() {
        let mut lib: HashMap<String, ComponentSpec> = HashMap::new();
        lib.insert(
            "run".into(),
            parse_component("inputs: [{ name: command }, { name: cwd, optional: true }]\noutputs: [{ name: passed }]\ntask: { script: \"{{ inputs.command }}\" }\n").unwrap(),
        );
        let spec = parse_component("nodes:\n  a: { component: run }\n  b: { component: run, arguments: { command: x.y, bogus: 1 } }\n  c: { component: run, arguments: { command: { value: ls } } }\n").unwrap();
        let d: Vec<String> = validate_component(&spec, &lib).into_iter().map(|d| d.message).collect();
        assert!(d.iter().any(|m| m.contains("missing required input `command`")), "{d:?}");
        assert!(d.iter().any(|m| m.contains("no input `bogus`")), "{d:?}");
        assert!(!d.iter().any(|m| m.contains("nodes/c")), "{d:?}");
    }
}

//! Static validation of pipelines (graph model v2).

use crate::expr::PathSeg;
use crate::graph::{pipeline_label, resolve_node, InputSource, NodeImpl, ResolvedNode};
use crate::spec::{is_valid_node_id, ComponentSpec, ImplRef, InputSpec, NodeKind};
use crate::template::Template;
use crate::wire::{parse_wire, PIPELINE};
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

pub use crate::library::{ComponentLibrary, EmptyLibrary};
use crate::library::base_name;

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

/// How deep pipelines may nest through `pipeline:` nodes (a child run has depth 1).
pub const MAX_PIPELINE_DEPTH: usize = 4;

/// Where validation is in a chain of sub-pipelines.
struct Nesting {
    /// Canonical ids of the pipelines ([`ComponentLibrary::canonical`]), outermost
    /// first (the root only when it has an id or a name).
    chain: Vec<String>,
    /// Nesting level of the graph being validated (the root is 0).
    depth: usize,
}

pub fn validate_component(spec: &ComponentSpec, lib: &dyn ComponentLibrary) -> Vec<Diagnostic> {
    validate_component_as(spec, lib, None)
}

/// [`validate_component`] for a pipeline whose canonical id is `root_id` (e.g.
/// `project/dev-loop`, `shared/x@3`): sub-pipeline cycles are found by canonical id,
/// so `project/dev-loop` -> plain `dev-loop` (resolving to itself) is a cycle and
/// `project/dev-loop` -> `builtin/dev-loop` is not. `None` seeds the chain with the
/// YAML `name:`.
pub fn validate_component_as(spec: &ComponentSpec, lib: &dyn ComponentLibrary, root_id: Option<&str>) -> Vec<Diagnostic> {
    let chain = match root_id {
        Some(id) => vec![id.to_string()],
        None => spec.name.iter().cloned().collect(),
    };
    let mut nesting = Nesting { chain, depth: 0 };
    validate_nested(spec, lib, &mut nesting)
}

fn validate_nested(spec: &ComponentSpec, lib: &dyn ComponentLibrary, nesting: &mut Nesting) -> Vec<Diagnostic> {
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
        Ok(ImplRef::Graph { nodes, output_values }) => validate_graph(nodes, output_values, &spec.body.inputs, lib, nesting, &mut diags),
        Ok(_) => match spec.as_graph() {
            Ok((nodes, output_values)) => validate_graph(&nodes, &output_values, &spec.body.inputs, lib, nesting, &mut diags),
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
            out.extend(a.worker.clone().map(|s| ("role", s)));
            out.extend(a.env.values().cloned().map(|s| ("env", s)));
        }
        NodeImpl::HumanReview(h) => {
            out.extend(h.title.clone().map(|s| ("title", s)));
            out.extend(h.summary.clone().map(|s| ("summary", s)));
            out.extend(h.document.clone().map(|s| ("document", s)));
            out.extend(h.content.clone().map(|s| ("content", s)));
        }
        // Sub-pipeline inputs are wires or literals, never templates.
        NodeImpl::Any(_) | NodeImpl::Pipeline { .. } => {}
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
            for name in &a.exempt {
                if name == "enabled" || rn.input(name).is_none() {
                    push(diags, path, format!("`exempt` names `{name}`, which is not an input of this node"));
                }
            }
            if a.max_exempt == Some(0) {
                push(diags, path, "`max_exempt` must be at least 1");
            }
            if a.max_exempt.is_some() && a.exempt.is_empty() {
                push(diags, path, "`max_exempt` needs `exempt` inputs");
            }
        }
        NodeImpl::HumanReview(h) => {
            if rn.retries > 0 {
                push(diags, path, "a `human_review` node waits for a person: `retries` is not allowed");
            }
            if rn.timeout_secs.is_some() {
                push(diags, path, "a `human_review` node never times out: remove `timeout_secs`");
            }
            let set = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.trim().is_empty());
            if h.subject == crate::spec::ReviewSubjectKind::Document && !set(&h.document) && !set(&h.content) {
                push(diags, path, "`subject: document` needs `document` (a path) or `content` (the text)");
            }
        }
        NodeImpl::Pipeline { .. } => {} // checked by `check_subpipeline`
    }
}

/// Sub-pipeline nodes: no cycles, bounded depth, refused targets, and the
/// referenced pipeline must itself be valid.
fn check_subpipeline(diags: &mut Vec<Diagnostic>, path: &str, id: &str, rn: &ResolvedNode, lib: &dyn ComponentLibrary, nesting: &mut Nesting) {
    let Some((name, spec)) = rn.pipeline() else { return };
    // Cycles are found by canonical id: two spellings of one entry are the same pipeline.
    let cid = lib.canonical(name).unwrap_or_else(|| name.to_string());
    let trail = |nesting: &Nesting| nesting.chain.iter().map(String::as_str).chain(std::iter::once(cid.as_str())).collect::<Vec<_>>().join(" → ");
    if nesting.chain.iter().any(|n| *n == cid) {
        push(diags, path, format!("pipeline cycle: {}", trail(nesting)));
        return;
    }
    if nesting.depth + 1 > MAX_PIPELINE_DEPTH {
        push(diags, path, format!("pipelines nest deeper than {MAX_PIPELINE_DEPTH} levels: {}", trail(nesting)));
        return;
    }
    if let (true, Some(input)) = (base_name(name) == "self-improve", rn.input("scope")) {
        // `scope: all` must stay a project-less run that the overseer or a prime-role user starts.
        // Unset (unwired or `null`) means the inner default.
        let scope = match &input.source {
            InputSource::Literal(Value::Null) | InputSource::Unwired => input.default.clone(),
            InputSource::Literal(v) => Some(v.clone()),
            InputSource::Wire(_) => None,
        };
        if scope.as_ref().and_then(Value::as_str) != Some("project") {
            push(diags, path, "`self-improve` can only run as a sub-pipeline with `scope` set to the literal `project` (`scope: all` must stay a run of its own)");
        }
    }
    let label = pipeline_label(name, lib);
    nesting.chain.push(cid.clone());
    nesting.depth += 1;
    let inner = validate_nested(spec, lib, nesting);
    nesting.depth -= 1;
    nesting.chain.pop();
    for d in inner.iter().filter(|d| is_blocking(d)) {
        let at = if d.path == "/" { String::new() } else { format!("{}: ", d.path) };
        push(diags, path, format!("{label} (node `{id}`) is invalid: {at}{}", d.message));
    }
}

/// The error for a wire that reads an output its source node doesn't have.
fn missing_output(src_id: &str, src: &ResolvedNode, output: &str, reader: &str, lib: &dyn ComponentLibrary) -> String {
    match src.pipeline() {
        // Name the copy, so the user knows whether to fix their project copy or the built-in.
        Some((name, _)) => format!("output `{output}` of {} doesn't exist (read by {reader})", pipeline_label(name, lib)),
        None => {
            let outs: Vec<&str> = src.outputs.iter().map(|o| o.name.as_str()).collect();
            format!("node `{src_id}` has no output `{output}` (outputs: {})", outs.join(", "))
        }
    }
}

fn validate_graph(
    nodes: &IndexMap<String, crate::spec::NodeSpec>,
    output_values: &IndexMap<String, Value>,
    pipeline_inputs: &[InputSpec],
    lib: &dyn ComponentLibrary,
    nesting: &mut Nesting,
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
                check_subpipeline(diags, &npath, id, &rn, lib, nesting);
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
                        let reader = format!("`nodes.{id}.inputs.{}`", input.name);
                        push(diags, &ipath, missing_output(&w.node, src, &w.output, &reader, lib));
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
                    let msg = match src.pipeline() {
                        Some(_) => missing_output(&w.node, src, &w.output, &format!("`output_values.{name}`"), lib),
                        None => format!("node `{}` has no output `{}`", w.node, w.output),
                    };
                    push(diags, &path, msg);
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
    fn human_review_nodes() {
        let ok = r#"
inputs: [{ name: task, type: string }, { name: human_review, type: string, default: "" }]
nodes:
  work:
    any: { max_activations: 3, exempt: [human], max_exempt: 5 }
    inputs: { start: pipeline.task, human: human.feedback }
  code: { agent: { prompt: "do {{ inputs.t }}" }, inputs: { t: work.value } }
  human:
    human_review: { subject: change, title: "{{ inputs.task }}", summary: "{{ inputs.summary }}" }
    inputs:
      enabled: code.result
      policy: { from: pipeline.human_review, required: false, default: "" }
      task: pipeline.task
      summary: code.result
output_values: { decision: human.decision, ok: human.approved }
"#;
        assert!(diags(ok).is_empty(), "{:?}", diags(ok));
        let d = diags(
            r#"
nodes:
  a: { task: { script: x } }
  r1: { human_review: { title: "{{ inputs.nope }}" }, inputs: { v: a.stdout }, retries: 2, timeout_secs: 5 }
  r2: { human_review: { subject: document }, inputs: { v: a.stdout } }
  r3: { human_review: {}, inputs: { v: a.stdout }, outputs: [{ name: o }] }
  w: { any: { max_activations: 2, exempt: [zzz], max_exempt: 0 }, inputs: { x: a.stdout } }
  v: { any: { max_activations: 2, max_exempt: 3 }, inputs: { x: a.stdout } }
"#,
        );
        for want in [
            "nodes/r1: a `human_review` node waits for a person: `retries`",
            "nodes/r1: a `human_review` node never times out",
            "nodes/r1: title: unknown input `nope`",
            "nodes/r2: `subject: document` needs `document`",
            "nodes/r3: a `human_review` node has fixed outputs",
            "nodes/w: `exempt` names `zzz`",
            "nodes/w: `max_exempt` must be at least 1",
            "nodes/v: `max_exempt` needs `exempt` inputs",
        ] {
            assert!(d.iter().any(|m| m.contains(want)), "{want}: {d:?}");
        }
        // A single-node component can be a review step.
        let spec = parse_component("inputs: [{ name: t }]\nhuman_review: { title: \"{{ inputs.t }}\" }\n").unwrap();
        assert_eq!(spec.body.kind(), Some(NodeKind::HumanReview));
        assert!(validate_component(&spec, &EmptyLibrary).is_empty());
        let outs: Vec<String> = spec.body.effective_outputs().into_iter().map(|o| o.name).collect();
        assert_eq!(outs, ["approved", "feedback", "given_up", "decision", "comments", "review_id", "enabled"]);
        let view = crate::view::graph_view(&spec, &EmptyLibrary).unwrap();
        assert_eq!(serde_json::to_value(&view.nodes[0]).unwrap()["kind"], "human_review");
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

    /// A library of pipelines that all report the same copy.
    struct Lib(HashMap<String, ComponentSpec>, &'static str);
    impl ComponentLibrary for Lib {
        fn get(&self, name: &str) -> Option<ComponentSpec> {
            self.0.get(name).cloned()
        }
        fn origin(&self, name: &str) -> Option<&'static str> {
            self.0.contains_key(name).then_some(self.1)
        }
    }

    fn lib(origin: &'static str, entries: &[(&str, &str)]) -> Lib {
        Lib(entries.iter().map(|(n, y)| (n.to_string(), parse_component(y).unwrap())).collect(), origin)
    }

    fn messages(spec: &str, lib: &Lib) -> Vec<String> {
        validate_component(&parse_component(spec).unwrap(), lib).into_iter().map(|d| format!("{}: {}", d.path, d.message)).collect()
    }

    const DEV: &str = r#"
name: dev
inputs:
  - { name: task, type: string }
  - { name: test_command, type: string, default: "cargo test" }
outputs:
  - { name: done, type: boolean }
nodes:
  work: { task: { script: x }, inputs: { t: pipeline.task } }
output_values:
  done: work.exit_code
  rounds: work.stdout
"#;

    #[test]
    fn pipeline_nodes() {
        let broken_inner = "name: broken\nnodes:\n  a: { task: { script: x }, inputs: { v: zzz.out } }\noutput_values: { o: a.stdout }\n";
        let self_improve = "name: self-improve\ninputs: [{ name: scope, type: string, default: project }]\nnodes:\n  a: { task: { script: x } }\noutput_values: { o: a.stdout }\n";
        let entries = [("dev", DEV), ("broken", broken_inner), ("self-improve", self_improve)];
        // (outer pipeline, origin, expected diagnostic or "" for valid)
        let cases: &[(&str, &str, &str)] = &[
            (
                "inputs: [{ name: t }, { name: tc, optional: true }]\nnodes:\n  d: { pipeline: dev, inputs: { task: pipeline.t, test_command: { from: pipeline.tc, required: false } } }\noutput_values: { done: d.done, rounds: d.rounds, run: d.run_id, cost: d.cost_usd }\n",
                "built-in",
                "",
            ),
            ("nodes:\n  d: { pipeline: dev, inputs: { task: { value: x }, build_command: y } }\n", "project copy", "nodes/d: pipeline `dev` (project copy) has no input `build_command`"),
            ("nodes:\n  d: { pipeline: dev }\n", "built-in", "nodes/d: missing required input `task` of pipeline `dev` (built-in)"),
            (
                "nodes:\n  d: { pipeline: dev, inputs: { task: { value: x } } }\noutput_values: { r: d.reviews }\n",
                "built-in",
                "output_values/r: output `reviews` of pipeline `dev` (built-in) doesn't exist (read by `output_values.r`)",
            ),
            (
                "nodes:\n  d: { pipeline: dev, inputs: { task: { value: x } } }\n  e: { task: { script: x }, inputs: { v: d.nope } }\n",
                "library",
                "nodes/e/inputs/v: output `nope` of pipeline `dev` (library) doesn't exist (read by `nodes.e.inputs.v`)",
            ),
            ("nodes:\n  d: { pipeline: broken }\n", "built-in", "nodes/d: pipeline `broken` (built-in) (node `d`) is invalid: nodes/a/inputs/v: unknown node `zzz`"),
            ("nodes:\n  d: { pipeline: nope }\n", "built-in", "nodes/d: unknown pipeline `nope`"),
            ("nodes:\n  s: { pipeline: self-improve }\n", "built-in", ""),
            ("nodes:\n  s: { pipeline: self-improve, inputs: { scope: { value: project } } }\n", "built-in", ""),
            ("nodes:\n  s: { pipeline: self-improve, inputs: { scope: { value: all } } }\n", "built-in", "nodes/s: `self-improve` can only run as a sub-pipeline with `scope` set to the literal `project`"),
            ("inputs: [{ name: s }]\nnodes:\n  s: { pipeline: self-improve, inputs: { scope: pipeline.s } }\n", "built-in", "nodes/s: `self-improve` can only run"),
        ];
        for (spec, origin, want) in cases {
            let d = messages(spec, &lib(origin, &entries));
            if want.is_empty() {
                assert!(d.is_empty(), "{spec}: {d:?}");
            } else {
                assert!(d.iter().any(|m| m.starts_with(want)), "{spec}: want {want:?}, got {d:?}");
            }
        }
    }

    #[test]
    fn pipeline_cycles_and_depth() {
        let refers = |name: &str, to: &str| format!("name: {name}\nnodes:\n  n: {{ pipeline: {to} }}\noutput_values: {{ r: n.run_id }}\n");
        // a -> b -> a: reported with the path where it closes, and on the outer node.
        let (a, b) = (refers("a", "b"), refers("b", "a"));
        let l = lib("built-in", &[("a", &a), ("b", &b)]);
        let d = messages(&a, &l);
        assert!(d.iter().any(|m| m.contains("pipeline cycle: a → b → a")), "{d:?}");
        // A pipeline referring to itself.
        let selfref = refers("me", "me");
        let d = messages(&selfref, &lib("built-in", &[("me", &selfref)]));
        assert_eq!(d, ["nodes/n: pipeline cycle: me → me"]);
        // Depth: p0 -> p1 -> ... -> p4 is fine (4 levels); p0 -> ... -> p5 is not.
        let leaf = "nodes:\n  a: { task: { script: x } }\noutput_values: { o: a.stdout }\n";
        let chain = |n: usize| {
            let mut entries: Vec<(String, String)> = (0..n).map(|i| (format!("p{i}"), refers(&format!("p{i}"), &format!("p{}", i + 1)))).collect();
            entries.push((format!("p{n}"), leaf.to_string()));
            let refs: Vec<(&str, &str)> = entries.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
            messages(&entries[0].1, &lib("built-in", &refs))
        };
        assert!(chain(4).is_empty(), "{:?}", chain(4));
        let d = chain(5);
        assert!(d.iter().any(|m| m.contains("pipelines nest deeper than 4 levels: p0 → p1 → p2 → p3 → p4 → p5")), "{d:?}");
    }

    /// A library resolving references to entries by canonical id: `(ref, canonical id, origin, yaml)`.
    struct Scoped(Vec<(String, String, &'static str, ComponentSpec)>);
    impl Scoped {
        fn new(entries: &[(&str, &str, &'static str, &str)]) -> Self {
            Scoped(entries.iter().map(|(r, c, o, y)| (r.to_string(), c.to_string(), *o, parse_component(y).unwrap())).collect())
        }
        fn find(&self, name: &str) -> Option<&(String, String, &'static str, ComponentSpec)> {
            self.0.iter().find(|(r, ..)| r == name)
        }
    }
    impl ComponentLibrary for Scoped {
        fn get(&self, name: &str) -> Option<ComponentSpec> {
            self.find(name).map(|e| e.3.clone())
        }
        fn origin(&self, name: &str) -> Option<&'static str> {
            self.find(name).map(|e| e.2)
        }
        fn canonical(&self, name: &str) -> Option<String> {
            self.find(name).map(|e| e.1.clone())
        }
    }

    fn scoped_messages(spec: &str, lib: &Scoped, root: &str) -> Vec<String> {
        validate_component_as(&parse_component(spec).unwrap(), lib, Some(root)).into_iter().map(|d| format!("{}: {}", d.path, d.message)).collect()
    }

    #[test]
    fn cycles_compare_canonical_ids() {
        let refers = |to: &str| format!("name: dev-loop\nnodes:\n  n: {{ pipeline: {to} }}\noutput_values: {{ r: n.run_id }}\n");
        let leaf = "name: dev-loop\nnodes:\n  a: { task: { script: x } }\noutput_values: { o: a.stdout }\n";
        // A project copy that embeds plain `dev-loop`, which resolves to itself: a cycle at the first level.
        let copy = refers("dev-loop");
        let lib = Scoped::new(&[("dev-loop", "project/dev-loop", ORIGIN_PROJECT, &copy), ("builtin/dev-loop", "builtin/dev-loop", ORIGIN_BUILTIN, leaf)]);
        assert_eq!(scoped_messages(&copy, &lib, "project/dev-loop"), ["nodes/n: pipeline cycle: project/dev-loop → project/dev-loop"]);
        // A project copy that wraps the built-in: no cycle.
        let wrapper = refers("builtin/dev-loop");
        let lib = Scoped::new(&[("dev-loop", "project/dev-loop", ORIGIN_PROJECT, &wrapper), ("builtin/dev-loop", "builtin/dev-loop", ORIGIN_BUILTIN, leaf)]);
        assert!(scoped_messages(&wrapper, &lib, "project/dev-loop").is_empty());
        // x -> shared/x -> x: a cycle through two spellings.
        let (x, sx) = (refers("shared/x"), refers("x"));
        let lib = Scoped::new(&[("x", "project/x", ORIGIN_PROJECT, &x), ("shared/x", "shared/x@1", ORIGIN_SHARED, &sx)]);
        let d = scoped_messages(&x, &lib, "project/x");
        assert!(d.iter().any(|m| m.contains("pipeline cycle: project/x → shared/x@1 → project/x")), "{d:?}");
    }

    use crate::library::{ORIGIN_BUILTIN, ORIGIN_PROJECT, ORIGIN_SHARED};

    #[test]
    fn shared_label_and_scoped_guards() {
        let lib = Scoped::new(&[
            ("dev", "shared/dev@3", ORIGIN_SHARED, DEV),
            ("builtin/self-improve", "builtin/self-improve", ORIGIN_BUILTIN, "name: self-improve\ninputs: [{ name: scope, default: project }]\nnodes:\n  a: { task: { script: x } }\n"),
            ("self-improve@1", "shared/self-improve@1", ORIGIN_SHARED, "name: self-improve\ninputs: [{ name: scope, default: project }]\nnodes:\n  a: { task: { script: x } }\n"),
        ]);
        let d = scoped_messages("nodes:\n  d: { pipeline: dev, inputs: { task: { value: x }, build_command: y } }\n", &lib, "project/p");
        assert!(d.iter().any(|m| m.starts_with("nodes/d: pipeline `dev` (shared v3) has no input `build_command`")), "{d:?}");
        for r in ["builtin/self-improve", "self-improve@1"] {
            let d = scoped_messages(&format!("nodes:\n  s: {{ pipeline: {r}, inputs: {{ scope: {{ value: all }} }} }}\n"), &lib, "project/p");
            assert!(d.iter().any(|m| m.contains("`self-improve` can only run as a sub-pipeline")), "{r}: {d:?}");
        }
        let d = scoped_messages("nodes:\n  s: { pipeline: bogus/x }\n  t: { component: builtin/x@2 }\n", &lib, "project/p");
        assert!(d.iter().any(|m| m.starts_with("nodes/s: unknown scope `bogus`")), "{d:?}");
        assert!(d.iter().any(|m| m.starts_with("nodes/t: `builtin/x@2`: only shared")), "{d:?}");
    }
}

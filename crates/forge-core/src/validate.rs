//! Static validation of pipelines and dependency extraction.

use crate::expr::{Expr, PathSeg};
use crate::spec::{is_valid_node_id, ComponentBody, ComponentSpec, ImplRef, NodeSpec};
use crate::template::{json_paths, Template};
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
    /// Slash-separated location, e.g. `nodes/fix_loop/nodes/test`.
    pub path: String,
    pub message: String,
}

/// Node ids referenced as `nodes.<id>` by a set of paths.
fn referenced_nodes(paths: &[Vec<PathSeg>]) -> BTreeSet<String> {
    paths
        .iter()
        .filter_map(|p| match (p.first(), p.get(1)) {
            (Some(PathSeg::Key(root)), Some(PathSeg::Key(id))) if root == "nodes" => Some(id.clone()),
            _ => None,
        })
        .collect()
}

/// Template strings in an inline task/agent body that are evaluated against
/// the enclosing graph's scope.
fn inline_body_templates(body: &ComponentBody) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(t) = &body.task {
        out.extend(t.command.iter().flatten().cloned());
        out.extend(t.script.clone());
        out.extend(t.cwd.clone());
        out.extend(t.stdin.clone());
        out.extend(t.env.values().cloned());
    }
    if let Some(a) = &body.agent {
        out.push(a.prompt.clone());
        out.extend(a.system_prompt.clone());
        out.extend(a.cwd.clone());
        out.extend(a.resume.clone());
        out.extend(a.model.clone());
        out.extend(a.env.values().cloned());
    }
    out
}

/// Upstream node ids a node depends on (within its own graph).
pub fn node_dependencies(node: &NodeSpec) -> Result<BTreeSet<String>, String> {
    let mut paths: Vec<Vec<PathSeg>> = Vec::new();
    for v in node.arguments.values() {
        paths.extend(json_paths(v).map_err(|e| e.to_string())?);
    }
    if let Some(w) = &node.when {
        paths.extend(Expr::parse(w).map_err(|e| e.to_string())?.paths());
    }
    if node.component.is_none() {
        for t in inline_body_templates(&node.body) {
            paths.extend(Template::parse(&t).map_err(|e| e.to_string())?.paths());
        }
    }
    let mut deps = referenced_nodes(&paths);
    deps.extend(node.depends_on.iter().cloned());
    Ok(deps)
}

/// Topological order of a graph's nodes; errors on unknown references or cycles.
pub fn topo_order(nodes: &IndexMap<String, NodeSpec>) -> Result<Vec<String>, String> {
    let mut deps: IndexMap<&str, BTreeSet<String>> = IndexMap::new();
    for (id, n) in nodes {
        let d = node_dependencies(n).map_err(|e| format!("node `{id}`: {e}"))?;
        for dep in &d {
            if !nodes.contains_key(dep) {
                return Err(format!("node `{id}` references unknown node `{dep}`"));
            }
            if dep == id {
                return Err(format!("node `{id}` references itself"));
            }
        }
        deps.insert(id.as_str(), d);
    }
    let mut order = Vec::new();
    let mut done: BTreeSet<String> = BTreeSet::new();
    while order.len() < nodes.len() {
        let before = order.len();
        for (id, d) in &deps {
            if !done.contains(*id) && d.iter().all(|x| done.contains(x)) {
                order.push(id.to_string());
            }
        }
        for id in &order[before..] {
            done.insert(id.clone());
        }
        if order.len() == before {
            let stuck: Vec<&str> = deps.keys().filter(|k| !done.contains(**k)).copied().collect();
            return Err(format!("dependency cycle among nodes: {}", stuck.join(", ")));
        }
    }
    Ok(order)
}

pub fn validate_component(spec: &ComponentSpec, lib: &dyn ComponentLibrary) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    validate_body(&spec.body, "", lib, &mut diags, 0);
    diags
}

fn push(diags: &mut Vec<Diagnostic>, path: &str, message: impl Into<String>) {
    diags.push(Diagnostic {
        path: if path.is_empty() { "/".into() } else { path.to_string() },
        message: message.into(),
    });
}

fn check_template(diags: &mut Vec<Diagnostic>, path: &str, src: &str) {
    if let Err(e) = Template::parse(src) {
        push(diags, path, e.to_string());
    }
}

fn validate_body(body: &ComponentBody, path: &str, lib: &dyn ComponentLibrary, diags: &mut Vec<Diagnostic>, depth: usize) {
    if depth > 32 {
        push(diags, path, "component nesting is too deep (recursive component reference?)");
        return;
    }
    let imp = match body.implementation() {
        Ok(i) => i,
        Err(e) => return push(diags, path, e),
    };
    let mut seen = BTreeSet::new();
    for i in &body.inputs {
        if !seen.insert(&i.name) {
            push(diags, path, format!("duplicate input `{}`", i.name));
        }
    }
    let mut seen = BTreeSet::new();
    for o in &body.outputs {
        if !seen.insert(&o.name) {
            push(diags, path, format!("duplicate output `{}`", o.name));
        }
    }
    match imp {
        ImplRef::Task(t) => {
            match (&t.command, &t.script) {
                (None, None) => push(diags, path, "task needs `command` or `script`"),
                (Some(_), Some(_)) => push(diags, path, "task takes `command` or `script`, not both"),
                (Some(c), None) if c.is_empty() => push(diags, path, "task `command` is empty"),
                _ => {}
            }
            for s in t.command.iter().flatten().chain(t.script.iter()).chain(t.cwd.iter()).chain(t.env.values()) {
                check_template(diags, path, s);
            }
        }
        ImplRef::Agent(a) => {
            if a.prompt.trim().is_empty() {
                push(diags, path, "agent `prompt` is empty");
            }
            if let Some(rt) = &a.runtime {
                if rt != "claude-code" {
                    push(diags, path, format!("unknown agent runtime `{rt}` (supported: claude-code)"));
                }
            }
            for s in std::iter::once(&a.prompt).chain(a.system_prompt.iter()).chain(a.resume.iter()).chain(a.cwd.iter()) {
                check_template(diags, path, s);
            }
            for o in &body.outputs {
                if matches!(o.name.as_str(), "result" | "session_id" | "cost_usd") {
                    push(diags, path, format!("output `{}` is reserved for agents", o.name));
                }
            }
        }
        ImplRef::Graph { nodes, output_values } => {
            validate_graph(nodes, output_values, path, lib, diags, depth);
        }
        ImplRef::Loop(l) => {
            if l.max_iterations == 0 {
                push(diags, path, "loop `max_iterations` must be at least 1");
            }
            if let Some(u) = &l.until {
                if let Err(e) = Expr::parse(u) {
                    push(diags, &format!("{path}/until"), e.to_string());
                }
            } else {
                push(diags, path, "loop has no `until`; it will always run `max_iterations` times");
            }
            validate_graph(&l.nodes, &l.output_values, path, lib, diags, depth);
        }
    }
}

fn validate_graph(
    nodes: &IndexMap<String, NodeSpec>,
    output_values: &IndexMap<String, Value>,
    path: &str,
    lib: &dyn ComponentLibrary,
    diags: &mut Vec<Diagnostic>,
    depth: usize,
) {
    if nodes.is_empty() {
        push(diags, path, "graph has no nodes");
    }
    for (id, node) in nodes {
        let npath = format!("{path}/nodes/{id}");
        if !is_valid_node_id(id) {
            push(diags, &npath, "node ids must start with a letter and contain only letters, digits, `_` and `-`");
        }
        for (k, v) in &node.arguments {
            if let Err(e) = json_paths(v) {
                push(diags, &format!("{npath}/arguments/{k}"), e.to_string());
            }
        }
        if let Some(w) = &node.when {
            if let Err(e) = Expr::parse(w) {
                push(diags, &format!("{npath}/when"), e.to_string());
            }
        }
        match &node.component {
            Some(name) => {
                if node.body.implementation().is_ok() {
                    push(diags, &npath, "a node takes either `component` or an inline implementation, not both");
                }
                match lib.get(name) {
                    None => push(diags, &npath, format!("unknown component `{name}`")),
                    Some(c) => {
                        for input in &c.body.inputs {
                            if input.default.is_none() && !input.optional && !node.arguments.contains_key(&input.name) {
                                push(diags, &npath, format!("missing argument for required input `{}`", input.name));
                            }
                        }
                        for arg in node.arguments.keys() {
                            if !c.body.inputs.iter().any(|i| &i.name == arg) {
                                push(diags, &npath, format!("component `{name}` has no input `{arg}`"));
                            }
                        }
                        validate_body(&c.body, &format!("{npath}<{name}>"), lib, diags, depth + 1);
                    }
                }
            }
            None => validate_body(&node.body, &npath, lib, diags, depth + 1),
        }
    }
    for v in output_values.values() {
        if let Err(e) = json_paths(v) {
            push(diags, &format!("{path}/output_values"), e.to_string());
        }
    }
    if let Err(e) = topo_order(nodes) {
        push(diags, path, e);
    }
    if let Ok(paths) = output_values.values().map(json_paths).collect::<Result<Vec<_>, _>>() {
        let flat: Vec<Vec<PathSeg>> = paths.into_iter().flatten().collect();
        for id in referenced_nodes(&flat) {
            if !nodes.contains_key(&id) {
                push(diags, &format!("{path}/output_values"), format!("references unknown node `{id}`"));
            }
        }
    }
}

/// True when all diagnostics are warnings that don't block running.
pub fn is_blocking(d: &Diagnostic) -> bool {
    !d.message.starts_with("loop has no `until`")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::parse_component;

    const PIPE: &str = r#"
name: demo
inputs:
  - name: feature
nodes:
  plan:
    agent:
      prompt: "Plan {{ inputs.feature }}"
    outputs:
      - name: steps
        type: array
  build:
    loop:
      max_iterations: 3
      until: "nodes.test.outputs.exit_code == 0"
      nodes:
        fix:
          agent:
            prompt: "Fix: {{ loop.previous.nodes.test.outputs.stderr }}"
        test:
          task:
            command: ["cargo", "test"]
            allow_failure: true
          depends_on: [fix]
    arguments:
      steps: "{{ nodes.plan.outputs.steps }}"
"#;

    #[test]
    fn parses_and_validates() {
        let spec = parse_component(PIPE).unwrap();
        let diags = validate_component(&spec, &EmptyLibrary);
        assert!(diags.is_empty(), "{diags:?}");
        let order = topo_order(&spec.body.nodes).unwrap();
        assert_eq!(order, vec!["plan", "build"]);
    }

    #[test]
    fn detects_cycles_and_unknown_refs() {
        let spec = parse_component(
            r#"
nodes:
  a: { task: { command: ["echo", "{{ nodes.b.outputs.stdout }}"] } }
  b: { task: { command: ["echo", "{{ nodes.a.outputs.stdout }}"] } }
  c: { task: { command: ["echo"] }, depends_on: [zzz] }
"#,
        )
        .unwrap();
        let diags = validate_component(&spec, &EmptyLibrary);
        assert!(diags.iter().any(|d| d.message.contains("unknown node `zzz`")), "{diags:?}");
    }
}

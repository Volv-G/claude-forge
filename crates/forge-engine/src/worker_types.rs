//! Built-in worker types: templates (role text, model, permissions, tools, kind) a project's
//! workers can be linked to with `type`. See docs/design/builtin-workers.md.
//!
//! A typed worker is *linked*, not copied: the template is read from the binary on every
//! turn, and the worker's own fields are project-level overrides on top of it ([resolve]).

use crate::types::knowledge::KIND_INVESTIGATOR;
use crate::projects::{Project, Worker};
use serde::Serialize;

pub struct WorkerType {
    /// `coder`; also the default worker name.
    pub id: &'static str,
    pub display_name: &'static str,
    /// One line, for the picker, Prime's prompt and `list_workers`.
    pub summary: &'static str,
    pub role: &'static str,
    pub model: Option<&'static str>,
    pub permission_mode: Option<&'static str>,
    pub allowed_tools: &'static [&'static str],
    pub disallowed_tools: &'static [&'static str],
    pub kind: Option<&'static str>,
}

const READ_ONLY_TOOLS: &[&str] = &["Read", "Glob", "Grep", "Bash"];
const NO_WRITE: &[&str] = &["Edit", "Write", "NotebookEdit"];

pub static WORKER_TYPES: &[WorkerType] = &[
    WorkerType {
        id: "coder",
        display_name: "Coder",
        summary: "implements tasks and addresses review/test feedback",
        role: include_str!("worker_types/coder.md"),
        model: Some("sonnet"),
        permission_mode: Some("acceptEdits"),
        allowed_tools: &["Read", "Edit", "Write", "Glob", "Grep", "Bash"],
        disallowed_tools: &[],
        kind: None,
    },
    WorkerType {
        id: "reviewer",
        display_name: "Reviewer",
        summary: "reviews uncommitted changes against the task, read-only",
        role: include_str!("worker_types/reviewer.md"),
        model: Some("sonnet"),
        permission_mode: None,
        allowed_tools: READ_ONLY_TOOLS,
        disallowed_tools: NO_WRITE,
        kind: None,
    },
    WorkerType {
        id: "investigator",
        display_name: "Investigator",
        summary: "finds things out and records them in the knowledge base (the only kind that writes it)",
        role: include_str!("worker_types/investigator.md"),
        model: Some("sonnet"),
        permission_mode: None,
        allowed_tools: &["Read", "Glob", "Grep", "Bash", "WebSearch", "WebFetch"],
        disallowed_tools: NO_WRITE,
        kind: Some(KIND_INVESTIGATOR),
    },
    WorkerType {
        id: "designer",
        display_name: "Designer",
        summary: "writes design documents (and interactive pages when asked)",
        role: include_str!("worker_types/designer.md"),
        model: Some("opus"),
        permission_mode: Some("acceptEdits"),
        allowed_tools: &[
            "Read",
            "Glob",
            "Grep",
            "Bash",
            "Write",
            "Edit",
            "WebSearch",
            "WebFetch",
            "mcp__forge-human__create_page",
            "mcp__forge-human__update_page_source",
            "mcp__forge-human__patch_page_state",
            "mcp__forge-human__get_page",
            "mcp__forge-human__list_pages",
        ],
        disallowed_tools: &[],
        kind: None,
    },
    WorkerType {
        id: "design-reviewer",
        display_name: "Design reviewer",
        summary: "reviews designs against the request and the code, read-only",
        role: include_str!("worker_types/design-reviewer.md"),
        model: Some("opus"),
        permission_mode: None,
        allowed_tools: READ_ONLY_TOOLS,
        disallowed_tools: NO_WRITE,
        kind: None,
    },
    WorkerType {
        id: "auditor",
        display_name: "Auditor",
        summary: "audits one area in depth and reports findings, read-only (one worker per area)",
        role: include_str!("worker_types/auditor.md"),
        model: Some("opus"),
        permission_mode: None,
        allowed_tools: READ_ONLY_TOOLS,
        disallowed_tools: NO_WRITE,
        kind: None,
    },
];

pub fn worker_type(id: &str) -> Option<&'static WorkerType> {
    WORKER_TYPES.iter().find(|t| t.id == id)
}

/// `coder, reviewer, …` for error messages.
pub fn type_ids() -> String {
    WORKER_TYPES.iter().map(|t| t.id).collect::<Vec<_>>().join(", ")
}

/// Error for a type id Forge doesn't know.
pub fn unknown_type_error(id: &str) -> String {
    format!("unknown worker type \"{id}\" (built-in types: {})", type_ids())
}

/// A worker's effective definition: template plus the worker's overrides plus the
/// project's `worker_context`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResolvedWorker {
    pub role: String,
    pub model: Option<String>,
    pub permission_mode: Option<String>,
    pub allowed_tools: Vec<String>,
    pub disallowed_tools: Vec<String>,
}

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// Resolve `w` against its template (if any) and the project. A type this Forge doesn't
/// know is treated as a custom worker (no template text).
pub fn resolve(w: &Worker, p: &Project) -> ResolvedWorker {
    let t = w.worker_type.as_deref().and_then(|id| {
        let t = worker_type(id);
        if t.is_none() {
            tracing::warn!("worker `{}` has unknown type `{id}`: treating it as a custom worker", w.name);
        }
        t
    });
    let mut parts: Vec<String> = Vec::new();
    if let Some(t) = t {
        parts.push(t.role.trim().to_string());
    }
    if let Some(ctx) = p.worker_context.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        parts.push(format!("## This project\n{ctx}"));
    }
    let own = w.role.trim();
    if !own.is_empty() {
        parts.push(if t.is_some() { format!("## Your assignment\n{own}") } else { own.to_string() });
    }
    let or_tpl = |own: &Option<String>, tpl: Option<&'static str>| own.clone().or(tpl.map(str::to_string));
    ResolvedWorker {
        role: parts.join("\n\n"),
        model: or_tpl(&w.model, t.and_then(|t| t.model)),
        permission_mode: or_tpl(&w.permission_mode, t.and_then(|t| t.permission_mode)),
        allowed_tools: if w.allowed_tools.is_empty() { t.map(|t| strs(t.allowed_tools)).unwrap_or_default() } else { w.allowed_tools.clone() },
        disallowed_tools: if w.disallowed_tools.is_empty() { t.map(|t| strs(t.disallowed_tools)).unwrap_or_default() } else { w.disallowed_tools.clone() },
    }
}

/// A worker serialized for the REST API, plus `resolved` (its effective definition).
pub fn worker_json(w: &Worker, p: &Project) -> serde_json::Value {
    let mut v = serde_json::to_value(w).unwrap_or_default();
    if let Some(o) = v.as_object_mut() {
        o.insert("resolved".into(), serde_json::to_value(resolve(w, p)).unwrap_or_default());
    }
    v
}

/// A project serialized for the REST API: every worker gets `resolved`.
pub fn project_json(p: &Project) -> serde_json::Value {
    let mut v = serde_json::to_value(p).unwrap_or_default();
    if let Some(ws) = v.get_mut("workers").and_then(|w| w.as_object_mut()) {
        for (name, wj) in ws.iter_mut() {
            if let (Some(w), Some(o)) = (p.workers.get(name), wj.as_object_mut()) {
                o.insert("resolved".into(), serde_json::to_value(resolve(w, p)).unwrap_or_default());
            }
        }
    }
    v
}

/// JSON for `GET /api/worker-types`.
pub fn types_json() -> serde_json::Value {
    WORKER_TYPES
        .iter()
        .map(|t| {
            serde_json::json!({
                "id": t.id, "display_name": t.display_name, "summary": t.summary, "role": t.role,
                "model": t.model, "permission_mode": t.permission_mode,
                "allowed_tools": t.allowed_tools, "disallowed_tools": t.disallowed_tools, "kind": t.kind,
            })
        })
        .collect()
}

/// One line about a worker for Prime's prompt: a typed worker shows its type's summary and
/// the first line of its extras; a custom worker the first line of its role.
pub fn summary_line(w: &Worker) -> String {
    let first = |s: &str| s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string();
    match w.worker_type.as_deref() {
        Some(id) => match worker_type(id) {
            Some(t) => {
                let extras = first(&w.role);
                if extras.is_empty() {
                    format!("{id}: {}", t.summary)
                } else {
                    format!("{id}: {} — {extras}", t.summary)
                }
            }
            None => format!("{id} (unknown type)"),
        },
        None => first(&w.role),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(ctx: Option<&str>) -> Project {
        let mut p: Project = serde_json::from_value(serde_json::json!({"id": "demo", "name": "demo", "workspace": "/w", "created_at": "2026-01-01T00:00:00Z"})).unwrap();
        p.worker_context = ctx.map(str::to_string);
        p
    }

    fn worker(_project: &Project, def: crate::projects::WorkerDefaults) -> Worker {
        let mut w = Worker::blank("w");
        w.role = def.role;
        w.worker_type = def.worker_type;
        w.model = def.model;
        w.permission_mode = def.permission_mode;
        w.allowed_tools = def.allowed_tools;
        w.disallowed_tools = def.disallowed_tools;
        w
    }

    #[test]
    fn registry_is_consistent() {
        let mut ids: Vec<_> = WORKER_TYPES.iter().map(|t| t.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 6);
        for t in WORKER_TYPES {
            assert!(!t.role.trim().is_empty() && !t.summary.is_empty(), "{}", t.id);
            assert!(!t.role.contains("forge-") && !t.role.contains("7300"), "{} must be project-agnostic", t.id);
        }
        assert_eq!(worker_type("investigator").unwrap().kind, Some(KIND_INVESTIGATOR));
        assert!(worker_type("nope").is_none());
        let coder = worker_type("coder").unwrap().role;
        assert!(coder.contains("image name") && coder.contains("HARD RULES"));
    }

    #[test]
    fn typed_worker_inherits_template_and_overrides_win() {
        let p = project(None);
        let w = worker(&p, crate::projects::WorkerDefaults { worker_type: Some("coder".into()), ..Default::default() });
        let r = resolve(&w, &p);
        assert_eq!(r.role, worker_type("coder").unwrap().role.trim());
        assert_eq!(r.model.as_deref(), Some("sonnet"));
        assert_eq!(r.permission_mode.as_deref(), Some("acceptEdits"));
        assert_eq!(r.allowed_tools, strs(worker_type("coder").unwrap().allowed_tools));
        // Overrides: set fields win, empty lists inherit.
        let w = worker(
            &p,
            crate::projects::WorkerDefaults {
                worker_type: Some("coder".into()),
                model: Some("opus".into()),
                permission_mode: Some("bypassPermissions".into()),
                allowed_tools: vec!["Read".into()],
                role: "extra".into(),
                ..Default::default()
            },
        );
        let r = resolve(&w, &p);
        assert_eq!(r.model.as_deref(), Some("opus"));
        assert_eq!(r.permission_mode.as_deref(), Some("bypassPermissions"));
        assert_eq!(r.allowed_tools, vec!["Read"]);
        assert!(r.disallowed_tools.is_empty());
        assert!(r.role.ends_with("## Your assignment\nextra"));
    }

    #[test]
    fn worker_context_layer_and_custom_workers() {
        let p = project(Some("  never touch port 1  "));
        let typed = worker(&p, crate::projects::WorkerDefaults { worker_type: Some("reviewer".into()), role: "area".into(), ..Default::default() });
        let r = resolve(&typed, &p).role;
        let (a, b, c) = (r.find("You are a code reviewer").unwrap(), r.find("## This project\nnever touch port 1").unwrap(), r.find("## Your assignment\narea").unwrap());
        assert!(a < b && b < c, "{r}");
        // Custom: whole role, no assignment heading; the context still applies.
        let custom = worker(&p, crate::projects::WorkerDefaults { role: "my role".into(), ..Default::default() });
        let r = resolve(&custom, &p);
        assert_eq!(r.role, "## This project\nnever touch port 1\n\nmy role");
        assert_eq!(r.model, None);
        // No context, custom: exactly today's role.
        let p0 = project(None);
        assert_eq!(resolve(&custom, &p0).role, "my role");
    }

    #[test]
    fn unknown_type_is_a_custom_worker() {
        let p = project(None);
        let w = worker(&p, crate::projects::WorkerDefaults { worker_type: Some("gone".into()), role: "mine".into(), model: Some("haiku".into()), ..Default::default() });
        let r = resolve(&w, &p);
        assert_eq!(r.role, "mine");
        assert_eq!(r.model.as_deref(), Some("haiku"));
        assert_eq!(summary_line(&w), "gone (unknown type)");
    }

    #[test]
    fn summary_lines() {
        let p = project(None);
        let w = worker(&p, crate::projects::WorkerDefaults { worker_type: Some("auditor".into()), ..Default::default() });
        assert_eq!(summary_line(&w), format!("auditor: {}", worker_type("auditor").unwrap().summary));
        let w = worker(&p, crate::projects::WorkerDefaults { worker_type: Some("auditor".into()), role: "\nYour area: ui/\nmore".into(), ..Default::default() });
        assert!(summary_line(&w).ends_with(" — Your area: ui/"));
        let w = worker(&p, crate::projects::WorkerDefaults { role: "first line\nsecond".into(), ..Default::default() });
        assert_eq!(summary_line(&w), "first line");
    }
}

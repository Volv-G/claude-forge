//! Resolving a worker against its built-in type: what a typed worker looks like with the
//! template read from the binary and its own fields on top, and the JSON/prompt forms of it.

use super::{worker_type, WORKER_TYPES};
use crate::projects::{Project, Worker};
use serde::Serialize;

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

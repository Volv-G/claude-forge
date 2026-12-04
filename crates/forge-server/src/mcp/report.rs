//! Shapes of what the tools report: workers, runs and log lines.

use super::*;

pub(super) fn worker_json(w: &forge_engine::projects::Worker, p: &forge_engine::projects::Project) -> Value {
    json!({
        "name": w.name, "role": w.role, "kind": w.kind, "type": w.worker_type, "resolved": forge_engine::worker_types::resolve(w, p), "model": w.model, "effort": w.effort, "permission_mode": w.permission_mode,
        "allowed_tools": w.allowed_tools, "disallowed_tools": w.disallowed_tools,
        "has_memory": w.has_memory(), "busy": w.busy, "last_used_at": w.last_used_at(),
        "workers": w.instances.iter().map(|(k, i)| json!({
            "worktree": if k.is_empty() { "main" } else { k.as_str() },
            "labels": i.labels, "has_memory": i.session_id.is_some(), "busy": i.busy, "last_used_at": i.last_used_at,
        })).collect::<Vec<_>>(),
    })
}

pub(super) fn instance_id(w: Option<&str>) -> String {
    match w.map(str::trim) {
        None | Some("") | Some("main") => String::new(),
        Some(id) => id.to_string(),
    }
}

pub(super) fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… [{} more bytes]", &s[..end], s.len() - end)
}

pub(super) fn clip_value(v: &Value, max: usize) -> Value {
    let s = v.to_string();
    if s.len() <= max {
        v.clone()
    } else {
        Value::String(clip(&s, max))
    }
}

/// Compact run state for the model.
pub(super) fn run_report(run: &Run) -> Value {
    let nodes: Vec<Value> = run
        .executions
        .values()
        .filter(|e| e.kind != ExecKind::Pipeline)
        .map(|e| {
            let mut n = json!({"id": e.id, "kind": e.kind, "status": e.status});
            if e.attempt > 1 {
                n["attempt"] = json!(e.attempt);
            }
            if let Some(err) = &e.error {
                n["error"] = json!(clip(err, 600));
            }
            if !e.outputs.is_null() && e.outputs != json!({}) {
                n["outputs"] = clip_value(&e.outputs, 1500);
            }
            if let Some(w) = e.agent.as_ref().and_then(|a| a.worker.clone()) {
                n["worker"] = json!(w);
            }
            n
        })
        .collect();
    json!({
        "run_id": run.id,
        "pipeline": run.pipeline_name,
        "label": run.label,
        "status": run.status,
        "error": run.error,
        "created_at": run.created_at,
        "ended_at": run.ended_at,
        "outputs": clip_value(&run.outputs, 4000),
        "nodes": nodes,
    })
}

pub(super) fn log_line(b: &LogBody) -> Option<String> {
    Some(match b {
        LogBody::Stdout { text } => text.clone(),
        LogBody::Stderr { text } => format!("[stderr] {text}"),
        LogBody::System { text } => format!("[forge] {text}"),
        LogBody::AgentText { text } => format!("[agent] {}", clip(text, 2000)),
        LogBody::ToolUse { name, input, .. } => format!("[tool] {name} {}", clip(&input.to_string(), 300)),
        LogBody::ToolResult { content, is_error, .. } => {
            format!("[tool {}] {}", if *is_error { "error" } else { "result" }, clip(content, 600))
        }
        LogBody::UserMessage { text, .. } => format!("[prompt] {}", clip(text, 1000)),
        LogBody::AgentResult { subtype, is_error, num_turns, cost_usd, structured_output, .. } => format!(
            "[result] {subtype}{} turns={num_turns} cost=${cost_usd:.4}{}",
            if *is_error { " (error)" } else { "" },
            structured_output.as_ref().map(|s| format!(" output={}", clip(&s.to_string(), 1500))).unwrap_or_default()
        ),
        LogBody::AgentThinking { .. } | LogBody::AgentInit { .. } | LogBody::Notice { .. } | LogBody::RunStarted { .. } | LogBody::Question { .. } => return None,
    })
}

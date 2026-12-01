//! Forge's MCP server for Prime agents: `POST /mcp/{project}` (Streamable HTTP
//! transport, JSON responses, no server-initiated stream).
//!
//! Only reachable directly on the loopback interface (requests that came
//! through a reverse proxy are refused) and only with the project's bearer
//! token, which Forge writes into Prime's MCP config. Every tool is scoped to
//! the project in the URL.

use crate::AppState;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use forge_engine::projects::{valid_name, WorkerDefaults};
use forge_engine::{ExecKind, LogBody, Run, RunStatus, StartRunRequest};
use forge_core::validate::is_blocking;
use serde_json::{json, Map, Value};
use std::time::{Duration, Instant};

const PROTOCOL_FALLBACK: &str = "2025-06-18";

pub(crate) async fn mcp_get() -> Response {
    // No server-initiated SSE stream.
    StatusCode::METHOD_NOT_ALLOWED.into_response()
}

pub(crate) async fn mcp_post(State(s): State<AppState>, Path(project): Path<String>, headers: HeaderMap, body: Bytes) -> Response {
    if crate::auth::came_through_proxy(&headers) {
        return (StatusCode::FORBIDDEN, "the MCP endpoint is only available locally").into_response();
    }
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if s.engine.projects().get(&project).is_none() || !s.chat.verify_token(&project, token) {
        return (StatusCode::UNAUTHORIZED, "invalid MCP token").into_response();
    }
    let msg: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return rpc_json(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("parse error: {e}")}})),
    };
    let ctx = Ctx { s, project };
    match msg {
        Value::Array(items) => {
            let mut out = Vec::new();
            for m in items {
                if let Some(r) = ctx.handle(m).await {
                    out.push(r);
                }
            }
            if out.is_empty() {
                StatusCode::ACCEPTED.into_response()
            } else {
                rpc_json(Value::Array(out))
            }
        }
        m => match ctx.handle(m).await {
            Some(r) => rpc_json(r),
            None => StatusCode::ACCEPTED.into_response(),
        },
    }
}

fn rpc_json(v: Value) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], v.to_string()).into_response()
}

struct Ctx {
    s: AppState,
    project: String,
}

/// A tool's result: text for the model, and whether it is an error.
type ToolOut = Result<Value, String>;

impl Ctx {
    async fn handle(&self, msg: Value) -> Option<Value> {
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let id = id?; // notifications get no response
        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL_FALLBACK),
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "forge", "version": env!("CARGO_PKG_VERSION")},
                "instructions": "Claude Forge: design, save and run pipelines for this project; inspect runs; manage workers.",
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tool_list()})),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                let out = self.call(name, &args).await;
                let (text, is_error) = match out {
                    Ok(Value::String(s)) => (s, false),
                    Ok(v) => (serde_json::to_string_pretty(&v).unwrap_or_default(), false),
                    Err(e) => (e, true),
                };
                Ok(json!({"content": [{"type": "text", "text": text}], "isError": is_error}))
            }
            other => Err((-32601, format!("method not found: {other}"))),
        };
        Some(match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err((code, message)) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}),
        })
    }

    async fn call(&self, name: &str, a: &Value) -> ToolOut {
        match name {
            "list_pipelines" => self.list_pipelines(),
            "get_pipeline" => self.get_pipeline(req_str(a, "name")?),
            "validate_pipeline" => self.validate(req_str(a, "yaml")?),
            "save_pipeline" => self.save_pipeline(opt_str(a, "name"), req_str(a, "yaml")?),
            "delete_pipeline" => self.delete_pipeline(req_str(a, "name")?),
            "list_workers" => self.list_workers(),
            "define_worker" => self.define_worker(a),
            "label_worker" => self.label_worker(a),
            "reset_worker" => self.reset_worker(req_str(a, "name")?),
            "start_run" => self.start_run(a),
            "list_runs" => self.list_runs(a.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize),
            "get_run" => self.get_run(req_str(a, "run_id")?),
            "wait_for_run" => self.wait_for_run(req_str(a, "run_id")?, a.get("timeout_secs").and_then(Value::as_u64).unwrap_or(120)).await,
            "get_logs" => self.get_logs(req_str(a, "run_id")?, req_str(a, "node_id")?, a.get("tail").and_then(Value::as_u64).unwrap_or(60) as usize),
            "cancel_run" => self.cancel_run(req_str(a, "run_id")?),
            "send_to_agent" => self.send_to_agent(req_str(a, "run_id")?, req_str(a, "node_id")?, req_str(a, "text")?),
            other => Err(format!("unknown tool `{other}`")),
        }
    }

    fn run(&self, run_id: &str) -> Result<Run, String> {
        let run = self.s.engine.get_run(run_id).map_err(|e| e.to_string())?;
        if run.project_id.as_deref() != Some(&self.project) {
            return Err(format!("run `{run_id}` does not belong to this project"));
        }
        Ok(run)
    }

    fn list_pipelines(&self) -> ToolOut {
        let entry = |p: forge_engine::library::PipelineEntry| {
            json!({
                "name": p.name,
                "description": p.description,
                "inputs": p.inputs,
                "problems": p.diagnostics.iter().map(|d| format!("{}: {}", d.path, d.message)).collect::<Vec<_>>(),
            })
        };
        let project: Vec<Value> = self.s.engine.project_pipelines(&self.project).list_pipelines().into_iter().map(entry).collect();
        let library: Vec<Value> = self.s.engine.library().list_pipelines().into_iter().map(entry).collect();
        Ok(json!({"project": project, "library": library}))
    }

    fn get_pipeline(&self, name: &str) -> ToolOut {
        let d = self.s.engine.project_library(&self.project).pipeline(name).ok_or_else(|| format!("pipeline `{name}` not found"))?;
        Ok(json!({"name": d.name, "yaml": d.yaml, "problems": d.diagnostics}))
    }

    fn validate(&self, yaml: &str) -> ToolOut {
        let v = self.s.engine.validate_in_project(Some(&self.project), yaml);
        if let Some(e) = v.error {
            return Err(format!("parse error: {e}"));
        }
        let blocking = v.diagnostics.iter().any(is_blocking);
        let out = json!({"valid": !blocking, "diagnostics": v.diagnostics});
        if blocking {
            Err(serde_json::to_string_pretty(&out).unwrap_or_default())
        } else {
            Ok(out)
        }
    }

    fn save_pipeline(&self, name: Option<&str>, yaml: &str) -> ToolOut {
        let v = self.s.engine.validate_in_project(Some(&self.project), yaml);
        if let Some(e) = v.error {
            return Err(format!("not saved — parse error: {e}"));
        }
        let spec_name = v.spec.as_ref().and_then(|s| s.name.clone());
        let name = match (name, spec_name.as_deref()) {
            (Some(n), Some(sn)) if n != sn => return Err(format!("not saved — `name` ({n}) differs from the YAML's name ({sn})")),
            (Some(n), _) => n.to_string(),
            (None, Some(sn)) => sn.to_string(),
            (None, None) => return Err("not saved — give a `name` (or set `name:` in the YAML)".into()),
        };
        if !valid_name(&name) {
            return Err("not saved — pipeline names use lowercase letters, digits, `-` and `_`".into());
        }
        if v.diagnostics.iter().any(is_blocking) {
            return Err(format!(
                "not saved — fix these problems:\n{}",
                v.diagnostics.iter().map(|d| format!("- {}: {}", d.path, d.message)).collect::<Vec<_>>().join("\n")
            ));
        }
        self.s.engine.projects().save_pipeline(&self.project, &name, yaml).map_err(|e| format!("{e:#}"))?;
        self.s.chat.notice(&self.project, format!("Prime saved pipeline `{name}`"), "info", None);
        Ok(json!({"saved": name, "warnings": v.diagnostics}))
    }

    fn delete_pipeline(&self, name: &str) -> ToolOut {
        match self.s.engine.projects().delete_pipeline(&self.project, name) {
            Ok(true) => Ok(json!({"deleted": name})),
            Ok(false) => Err(format!("pipeline `{name}` not found in this project")),
            Err(e) => Err(format!("{e:#}")),
        }
    }

    fn list_workers(&self) -> ToolOut {
        let p = self.s.engine.projects().get(&self.project).ok_or("project not found")?;
        let workers: Vec<Value> = p
            .workers
            .values()
            .map(worker_json)
            .collect();
        Ok(json!({"workers": workers}))
    }

    fn define_worker(&self, a: &Value) -> ToolOut {
        let name = req_str(a, "name")?;
        let list = |k: &str| -> Vec<String> {
            a.get(k).and_then(Value::as_array).map(|v| v.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
        };
        let def = WorkerDefaults {
            role: opt_str(a, "role").unwrap_or("").to_string(),
            model: opt_str(a, "model").map(String::from),
            permission_mode: opt_str(a, "permission_mode").map(String::from),
            allowed_tools: list("allowed_tools"),
            disallowed_tools: list("disallowed_tools"),
            // Absent: keep the worker's labels; [] clears them.
            labels: a.get("labels").is_some().then(|| list("labels")),
        };
        let w = self.s.engine.projects().define_worker(&self.project, def, name).map_err(|e| format!("{e:#}"))?;
        self.s.chat.notice(&self.project, format!("Prime defined worker `{name}`"), "info", None);
        Ok(json!({"worker": w.name, "has_memory": w.session_id.is_some(), "labels": w.labels}))
    }

    /// Set the labels of an existing worker without touching its role.
    fn label_worker(&self, a: &Value) -> ToolOut {
        let name = req_str(a, "name")?;
        let labels: Vec<String> = a
            .get("labels")
            .and_then(Value::as_array)
            .ok_or("missing labels (an array of strings; [] clears them)")?
            .iter()
            .filter_map(|x| x.as_str().map(String::from))
            .collect();
        let w = self.s.engine.projects().set_worker_labels(&self.project, name, &labels).map_err(|e| format!("{e:#}"))?;
        Ok(json!({"worker": w.name, "labels": w.labels}))
    }

    fn reset_worker(&self, name: &str) -> ToolOut {
        let projects = self.s.engine.projects();
        if projects.is_worker_busy(&self.project, name) {
            return Err(format!("worker `{name}` is busy"));
        }
        projects
            .update_worker(&self.project, name, |w| {
                w.session_id = None;
                w.cwd = None;
            })
            .map_err(|e| format!("{e:#}"))?;
        self.s.chat.notice(&self.project, format!("Prime reset worker `{name}`"), "info", None);
        Ok(json!({"reset": name}))
    }

    fn start_run(&self, a: &Value) -> ToolOut {
        let arguments: Map<String, Value> = a.get("arguments").and_then(Value::as_object).cloned().unwrap_or_default();
        let req = StartRunRequest {
            pipeline: opt_str(a, "pipeline").map(String::from),
            yaml: opt_str(a, "yaml").map(String::from),
            arguments,
            workspace: None,
            label: opt_str(a, "label").map(String::from),
            project: Some(self.project.clone()),
            created_by: Some("Prime".into()),
            origin: Some("prime".into()),
        };
        let run = self.s.engine.start_run(req).map_err(|e| match e {
            forge_engine::EngineError::Invalid { message, diagnostics } if !diagnostics.is_empty() => format!(
                "{message}:\n{}",
                diagnostics.iter().map(|d| format!("- {}: {}", d.path, d.message)).collect::<Vec<_>>().join("\n")
            ),
            other => other.to_string(),
        })?;
        self.s.chat.log_run_started(&self.project, &run.id, &run.pipeline_name, run.label.clone());
        tracing::info!("Prime ({}) started run {} ({})", self.project, run.id, run.pipeline_name);
        Ok(json!({
            "run_id": run.id,
            "pipeline": run.pipeline_name,
            "status": "running",
            "note": "Progress is posted to the chat; you'll get a [forge] message when it finishes.",
        }))
    }

    fn list_runs(&self, limit: usize) -> ToolOut {
        let runs: Vec<Value> = self
            .s
            .engine
            .list_runs()
            .into_iter()
            .filter(|r| r.project_id.as_deref() == Some(&self.project))
            .take(limit.clamp(1, 100))
            .map(|r| {
                json!({"run_id": r.id, "pipeline": r.pipeline_name, "label": r.label, "status": r.status,
                       "origin": r.origin, "created_at": r.created_at, "ended_at": r.ended_at, "error": r.error})
            })
            .collect();
        Ok(json!({"runs": runs}))
    }

    fn get_run(&self, run_id: &str) -> ToolOut {
        Ok(run_report(&self.run(run_id)?))
    }

    async fn wait_for_run(&self, run_id: &str, timeout_secs: u64) -> ToolOut {
        let deadline = Instant::now() + Duration::from_secs(timeout_secs.clamp(1, 600));
        loop {
            let run = self.run(run_id)?;
            if run.status != RunStatus::Running || Instant::now() >= deadline {
                let mut report = run_report(&run);
                if run.status == RunStatus::Running {
                    report["note"] = json!("still running (wait timed out)");
                }
                return Ok(report);
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    fn get_logs(&self, run_id: &str, node_id: &str, tail: usize) -> ToolOut {
        let run = self.run(run_id)?;
        if !run.executions.contains_key(node_id) {
            let ids: Vec<&String> = run.executions.keys().collect();
            return Err(format!("no node `{node_id}` in run `{run_id}`; nodes: {ids:?}"));
        }
        let entries = self.s.engine.read_log(run_id, node_id).map_err(|e| e.to_string())?;
        let lines: Vec<String> = entries.iter().filter_map(|e| log_line(&e.body)).collect();
        let start = lines.len().saturating_sub(tail.clamp(1, 500));
        Ok(Value::String(if lines.is_empty() { "(no log entries)".into() } else { lines[start..].join("\n") }))
    }

    fn cancel_run(&self, run_id: &str) -> ToolOut {
        self.run(run_id)?;
        let s = self.s.engine.cancel_run(run_id, "Prime").map_err(|e| e.to_string())?;
        Ok(json!({"run_id": run_id, "status": s.status}))
    }

    fn send_to_agent(&self, run_id: &str, node_id: &str, text: &str) -> ToolOut {
        self.run(run_id)?;
        self.s.engine.send_message(run_id, node_id, text.to_string(), "Prime").map_err(|e| e.to_string())?;
        Ok(json!({"sent": true}))
    }
}

fn worker_json(w: &forge_engine::projects::Worker) -> Value {
    json!({
        "name": w.name, "role": w.role, "labels": w.labels, "model": w.model, "permission_mode": w.permission_mode,
        "allowed_tools": w.allowed_tools, "disallowed_tools": w.disallowed_tools,
        "has_memory": w.session_id.is_some(), "busy": w.busy, "last_used_at": w.last_used_at,
    })
}

fn req_str<'a>(a: &'a Value, k: &str) -> Result<&'a str, String> {
    a.get(k).and_then(Value::as_str).filter(|s| !s.trim().is_empty()).ok_or_else(|| format!("missing `{k}`"))
}

fn opt_str<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(Value::as_str).filter(|s| !s.trim().is_empty())
}

fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… [{} more bytes]", &s[..end], s.len() - end)
}

fn clip_value(v: &Value, max: usize) -> Value {
    let s = v.to_string();
    if s.len() <= max {
        v.clone()
    } else {
        Value::String(clip(&s, max))
    }
}

/// Compact run state for the model.
fn run_report(run: &Run) -> Value {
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

fn log_line(b: &LogBody) -> Option<String> {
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
        LogBody::AgentThinking { .. } | LogBody::AgentInit { .. } | LogBody::Notice { .. } | LogBody::RunStarted { .. } => return None,
    })
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {"type": "object", "properties": properties, "required": required},
    })
}

fn tool_list() -> Vec<Value> {
    let s = |d: &str| json!({"type": "string", "description": d});
    vec![
        tool("list_pipelines", "List this project's pipelines and the shared library pipelines (name, description, inputs, problems).", json!({}), &[]),
        tool("get_pipeline", "Get a pipeline's YAML (project pipelines first, then the library).", json!({"name": s("pipeline name")}), &["name"]),
        tool("validate_pipeline", "Validate pipeline YAML without saving it.", json!({"yaml": s("pipeline YAML")}), &["yaml"]),
        tool(
            "save_pipeline",
            "Validate and save a pipeline into this project (creates or replaces it). Not saved if it has errors.",
            json!({"yaml": s("pipeline YAML (its `name:` is the pipeline name)"), "name": s("optional; must match the YAML name if both are set")}),
            &["yaml"],
        ),
        tool("delete_pipeline", "Delete one of this project's pipelines.", json!({"name": s("pipeline name")}), &["name"]),
        tool("list_workers", "List this project's permanent workers.", json!({}), &[]),
        tool(
            "define_worker",
            "Create or redefine a permanent worker (keeps its memory). Agent nodes use it with `worker: <name>`.",
            json!({
                "name": s("lowercase name, e.g. coder"),
                "role": s("standing instructions (system prompt) for the worker"),
                "model": s("e.g. sonnet, opus, haiku (optional)"),
                "permission_mode": s("default | acceptEdits | plan | bypassPermissions (optional)"),
                "allowed_tools": {"type": "array", "items": {"type": "string"}, "description": "e.g. [Read, Edit, Write, Glob, Grep, Bash]"},
                "disallowed_tools": {"type": "array", "items": {"type": "string"}},
                "labels": {"type": "array", "items": {"type": "string"}, "description": "short tags saying what the worker is dedicated to, e.g. [team-b, steering, ui]. Max 12, 40 chars each. Omit to keep the current labels; [] clears them"},
            }),
            &["name", "role"],
        ),
        tool(
            "label_worker",
            "Set the labels of an existing worker (what it is dedicated to) without redefining its role.",
            json!({
                "name": s("worker name"),
                "labels": {"type": "array", "items": {"type": "string"}, "description": "replaces the worker's labels; [] clears them"},
            }),
            &["name", "labels"],
        ),
        tool("reset_worker", "Forget a worker's memory (its next use starts a fresh session).", json!({"name": s("worker name")}), &["name"]),
        tool(
            "start_run",
            "Start a run in this project from a saved pipeline (`pipeline`) or inline `yaml`. Returns the run id immediately.",
            json!({
                "pipeline": s("saved pipeline name"),
                "yaml": s("inline pipeline YAML (instead of `pipeline`)"),
                "arguments": {"type": "object", "description": "pipeline inputs"},
                "label": s("short human label for the run"),
            }),
            &[],
        ),
        tool("list_runs", "List this project's recent runs.", json!({"limit": {"type": "integer"}}), &[]),
        tool("get_run", "Status, outputs and per-node results of a run.", json!({"run_id": s("run id")}), &["run_id"]),
        tool(
            "wait_for_run",
            "Wait until a run finishes (or the timeout passes) and return its state. Use only for short runs.",
            json!({"run_id": s("run id"), "timeout_secs": {"type": "integer", "description": "default 120, max 600"}}),
            &["run_id"],
        ),
        tool(
            "get_logs",
            "Transcript/output of one node of a run (node ids like `develop/2/review`).",
            json!({"run_id": s("run id"), "node_id": s("execution id from get_run"), "tail": {"type": "integer", "description": "last N lines (default 60)"}}),
            &["run_id", "node_id"],
        ),
        tool("cancel_run", "Cancel a running run.", json!({"run_id": s("run id")}), &["run_id"]),
        tool(
            "send_to_agent",
            "Send a follow-up message to a live agent node of a running run.",
            json!({"run_id": s("run id"), "node_id": s("agent execution id"), "text": s("message")}),
            &["run_id", "node_id", "text"],
        ),
    ]
}

#[cfg(test)]
mod label_tests {
    use super::*;

    #[test]
    fn define_worker_and_label_worker_tools_document_labels() {
        let defs = tool_list();
        let find = |n: &str| defs.iter().find(|t| t["name"] == n).unwrap_or_else(|| panic!("tool {n}")).clone();
        assert!(find("define_worker")["inputSchema"]["properties"]["labels"]["description"].as_str().unwrap().contains("dedicated"));
        assert_eq!(find("label_worker")["inputSchema"]["required"], json!(["name", "labels"]));
    }

    #[test]
    fn list_workers_shape_includes_labels() {
        let dir = std::env::temp_dir().join(format!("forge-mcp-labels-{}", rand::random::<u32>()));
        let store = forge_engine::projects::ProjectStore::open(&dir).unwrap();
        store.create("Demo", None, &dir, None).unwrap();
        let def = forge_engine::projects::WorkerDefaults { role: "r".into(), labels: Some(vec!["ui".into(), "UI".into()]), ..Default::default() };
        let w = store.define_worker("demo", def, "coder").unwrap();
        assert_eq!(worker_json(&w)["labels"], json!(["ui"]));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

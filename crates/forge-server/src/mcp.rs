//! Forge's MCP server for Prime agents: `POST /mcp/{project}` (Streamable HTTP
//! transport, JSON responses, no server-initiated stream).
//!
//! Only reachable directly on the loopback interface (requests that came
//! through a reverse proxy are refused) and only with the project's bearer
//! token, which Forge writes into Prime's MCP config. Every tool is scoped to
//! the project in the URL.

use crate::{pages_api, AppState};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use forge_engine::projects::{valid_name, WorkerDefaults};
use forge_engine::{ExecKind, LogBody, Run, RunStatus, StartRunRequest};
use forge_pipeline::validate::is_blocking;
use serde_json::{json, Map, Value};
use std::time::{Duration, Instant};

pub(crate) const PROTOCOL_FALLBACK: &str = "2025-06-18";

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

pub(crate) fn rpc_json(v: Value) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], v.to_string()).into_response()
}

pub(crate) struct Ctx {
    pub(crate) s: AppState,
    pub(crate) project: String,
}

/// A tool's result: text for the model, and whether it is an error.
pub(crate) type ToolOut = Result<Value, String>;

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
            "tools/list" => Ok(json!({"tools": tool_list(self.s.opts.self_deploy)})),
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

    pub(crate) async fn call(&self, name: &str, a: &Value) -> ToolOut {
        match name {
            "list_pipelines" => self.list_pipelines(),
            "get_pipeline" => self.get_pipeline(req_str(a, "name")?),
            "validate_pipeline" => self.validate(req_str(a, "yaml")?),
            "save_pipeline" => self.save_pipeline(opt_str(a, "name"), req_str(a, "yaml")?),
            "delete_pipeline" => self.delete_pipeline(req_str(a, "name")?),
            "list_workers" => self.list_workers(),
            "delete_worker" => self.delete_worker(req_str(a, "name")?),
            "update_project" => self.update_project(a),
            "deploy_forge" => self.deploy_forge(a).await,
            "define_worker" => self.define_worker(a),
            "label_worker" => self.label_worker(a),
            "reset_worker" => self.reset_worker(req_str(a, "name")?, a.get("worktree")),
            "create_worktree" => self.create_worktree(a).await,
            "list_worktrees" => self.list_worktrees(opt_str(a, "worker")).await,
            "merge_worktree" => self.merge_worktree(req_str(a, "id")?, a.get("keep").and_then(Value::as_bool).unwrap_or(false)).await,
            "remove_worktree" | "abandon_worktree" => {
                self.remove_worktree(
                    req_str(a, "id")?,
                    a.get("delete_branch").and_then(Value::as_bool).unwrap_or(true),
                    a.get("force").and_then(Value::as_bool).unwrap_or(false),
                )
                .await
            }
            "start_run" => self.start_run(a),
            "run_worker" => self.run_worker(a),
            "consolidate_now" => self.consolidate_now(a),
            "list_runs" => self.list_runs(a.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize),
            "get_run" => self.get_run(req_str(a, "run_id")?),
            "wait_for_run" => self.wait_for_run(req_str(a, "run_id")?, a.get("timeout_secs").and_then(Value::as_u64).unwrap_or(120)).await,
            "get_logs" => self.get_logs(req_str(a, "run_id")?, req_str(a, "node_id")?, a.get("tail").and_then(Value::as_u64).unwrap_or(60) as usize),
            "cancel_run" => self.cancel_run(req_str(a, "run_id")?),
            "send_to_agent" => self.send_to_agent(req_str(a, "run_id")?, req_str(a, "node_id")?, req_str(a, "text")?),
            "ask_human" => ask_human(&self.s, Asking::Prime(&self.project), a).await,
            "end_turn" => end_turn_prime(&self.s, &self.project, a),
            "cancel_question" => cancel_question(&self.s, Asking::Prime(&self.project), req_str(a, "qid")?),
            "set_status" => self.set_status(a),
            "list_sessions" => crate::overseer_api::list_sessions_call(&self.s, a).await,
            "list_events" => self.list_events(a),
            "emit_event" => self.emit_event(a),
            "fire_trigger" => crate::triggers_api::mcp_fire(&self.s, &self.project, a).await,
            other if crate::knowledge_api::READ_TOOLS.contains(&other) || crate::knowledge_api::WRITE_TOOLS.contains(&other) => {
                crate::knowledge_api::mcp_call(&self.s, Some(&self.project), crate::knowledge_api::Who::Prime, other, a).await.unwrap_or_else(|| Err(format!("unknown tool `{other}`")))
            }
            other => pages_api::call(&self.s, &self.project, "prime", other, a)
                .or_else(|| crate::triggers_api::mcp_call(&self.s, &self.project, other, a))
                .unwrap_or_else(|| Err(format!("unknown tool `{other}`"))),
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
            .map(|w| worker_json(w, &p))
            .collect();
        Ok(json!({"workers": workers}))
    }

    fn define_worker(&self, a: &Value) -> ToolOut {
        let name = req_str(a, "name")?;
        let list = |k: &str| -> Vec<String> {
            a.get(k).and_then(Value::as_array).map(|v| v.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
        };
        if a.get("labels").is_some() {
            return Err("define_worker no longer takes `labels`: labels belong to worker instances. Use label_worker(name, labels, worktree?) or create_worktree(..., labels)".into());
        }
        // `kind` and `type` distinguish "omitted" from "" (none / detach).
        let given = |k: &str| match a.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.trim().to_string())),
            Some(_) => Err(format!("`{k}` must be a string")),
        };
        let kind = given("kind")?;
        let wtype = given("type")?;
        if let Some(k) = &kind {
            forge_engine::projects::normalize_kind(Some(k))?;
        }
        let role = opt_str(a, "role").unwrap_or("").to_string();
        let projects = self.s.engine.projects();
        let before = projects.get(&self.project).and_then(|p| p.workers.get(name).cloned());
        let typed_after = match wtype.as_deref() {
            Some("") => false,
            Some(_) => true,
            None => before.as_ref().is_some_and(|w| w.worker_type.is_some()),
        };
        if !typed_after && role.trim().is_empty() {
            return Err("`role` is required for a worker without a type (give `type` to use a built-in type; then `role` is optional extra instructions)".into());
        }
        let def = WorkerDefaults {
            role,
            kind,
            worker_type: wtype,
            model: opt_str(a, "model").map(String::from),
            permission_mode: opt_str(a, "permission_mode").map(String::from),
            allowed_tools: list("allowed_tools"),
            disallowed_tools: list("disallowed_tools"),
        };
        let kind_given = def.kind.is_some();
        let w = projects.define_worker(&self.project, def, name).map_err(|e| format!("{e:#}"))?;
        let mut out = json!({"worker": w.name, "type": w.worker_type, "kind": w.kind, "has_memory": w.has_memory()});
        let mut text = format!("Prime defined worker `{name}`");
        if let Some(t) = &w.worker_type {
            text.push_str(&format!(" (type `{t}`)"));
        }
        // Linking a custom investigator to another type without `kind` clears the kind
        // (docs/design/builtin-workers.md 3.3): say so.
        let lost = !kind_given && before.as_ref().is_some_and(|b| b.kind.as_deref() == Some(forge_engine::knowledge::KIND_INVESTIGATOR)) && w.kind.is_none();
        if lost {
            let warn = format!(
                "`{name}` was an investigator and is no longer one: its kind was cleared because `kind` was not given and the type `{}` has none. Pass kind: \"investigator\" to keep it (investigate/consolidate need an investigator).",
                w.worker_type.as_deref().unwrap_or("")
            );
            out["warning"] = json!(warn);
            self.s.chat.notice(&self.project, format!("{text}. Warning: {warn}"), "warning", None);
        } else {
            self.s.chat.notice(&self.project, text, "info", None);
        }
        Ok(out)
    }

    /// Set the labels of one instance of a worker (a worktree, or the main workspace).
    fn label_worker(&self, a: &Value) -> ToolOut {
        let name = req_str(a, "name")?;
        let labels = strict_string_list(a.get("labels").ok_or("missing labels (an array of strings; [] clears them)")?)?;
        let wt = instance_id(opt_str(a, "worktree"));
        let projects = self.s.engine.projects();
        let p = projects.get(&self.project).ok_or("project not found")?;
        if !p.workers.contains_key(name) {
            return Err(format!("worker `{name}` not found"));
        }
        if !wt.is_empty() && !p.worktrees.contains_key(&wt) {
            return Err(format!("worktree `{wt}` not found"));
        }
        let w = projects.set_instance_labels(&self.project, name, &wt, &labels).map_err(|e| format!("{e:#}"))?;
        Ok(json!({"worker": w.name, "worktree": if wt.is_empty() { "main" } else { wt.as_str() }, "labels": w.instances.get(&wt).map(|i| i.labels.clone()).unwrap_or_default()}))
    }

    /// Same rules as the REST delete: refused while the worker is busy or owns worktrees.
    fn delete_worker(&self, name: &str) -> ToolOut {
        self.s.engine.projects().remove_worker(&self.project, name).map_err(|e| format!("{e:#}"))?;
        self.s.chat.notice(&self.project, format!("Prime deleted worker `{name}`"), "info", None);
        Ok(json!({"deleted": name}))
    }

    /// Same fields and validation as PATCH /api/projects/{id} (the ones Prime may touch).
    fn update_project(&self, a: &Value) -> ToolOut {
        let model = match a.get("prime_model") {
            None | Some(Value::Null) => None,
            Some(Value::String(m)) => Some(m.trim().to_string()),
            Some(_) => return Err("`prime_model` must be a string (empty = default model)".into()),
        };
        let description = match a.get("description") {
            None | Some(Value::Null) => None,
            Some(Value::String(d)) => Some(d.clone()),
            Some(_) => return Err("`description` must be a string".into()),
        };
        let env = match a.get("worktree_env") {
            None | Some(Value::Null) => None,
            Some(Value::Object(o)) => {
                let mut map = indexmap::IndexMap::new();
                for (k, v) in o {
                    map.insert(k.clone(), v.as_str().ok_or_else(|| format!("worktree_env value for `{k}` must be a string"))?.to_string());
                }
                forge_engine::worktrees::validate_worktree_env(&map)?;
                Some(map)
            }
            Some(_) => return Err("`worktree_env` must be an object of strings (replaces the whole map; {} clears it)".into()),
        };
        let cleanup = match a.get("worktree_cleanup") {
            None | Some(Value::Null) => None,
            Some(Value::Array(list)) => {
                let mut v = Vec::new();
                for t in list {
                    v.push(t.as_str().ok_or("worktree_cleanup entries must be strings (path templates)")?.to_string());
                }
                self.s.engine.validate_worktree_cleanup(&self.project, &v)?;
                Some(v)
            }
            Some(_) => return Err("`worktree_cleanup` must be an array of path templates ([] turns the default off)".into()),
        };
        let worktrees_dir = match a.get("worktrees_dir") {
            None | Some(Value::Null) => None,
            Some(Value::String(d)) => Some(self.s.engine.validate_worktrees_dir(&self.project, d)?),
            Some(_) => return Err("`worktrees_dir` must be a string (absolute folder; empty = default under the data folder)".into()),
        };
        let git_identity = match a.get("git_identity") {
            None | Some(Value::Null) => None,
            Some(v) => Some(forge_engine::projects::GitIdentity::from_json(v)?),
        };
        let knowledge = match a.get("knowledge") {
            None | Some(Value::Null) => None,
            Some(v) => Some(crate::projects_api::knowledge_from_json(v)?),
        };
        let worker_context = match a.get("worker_context") {
            None | Some(Value::Null) => None,
            Some(Value::String(c)) => Some(forge_engine::projects::normalize_worker_context(c)?),
            Some(_) => return Err("`worker_context` must be a string".into()),
        };
        if model.is_none() && description.is_none() && env.is_none() && cleanup.is_none() && worktrees_dir.is_none() && git_identity.is_none() && knowledge.is_none() && worker_context.is_none() {
            return Err("give at least one of prime_model, worktree_env, worktree_cleanup, worktrees_dir, description, git_identity, knowledge, worker_context".into());
        }
        let project = self
            .s
            .engine
            .projects()
            .update(&self.project, |p| {
                if let Some(m) = model {
                    p.prime.model = Some(m).filter(|m| !m.is_empty());
                }
                if let Some(d) = description {
                    p.description = Some(d).filter(|d| !d.trim().is_empty());
                }
                if let Some(e) = env {
                    p.worktree_env = e;
                }
                if let Some(c) = cleanup {
                    p.worktree_cleanup = Some(c);
                }
                if let Some(d) = worktrees_dir {
                    p.worktrees_dir = d;
                }
                if let Some(g) = git_identity {
                    p.git_identity = g;
                }
                if let Some(c) = worker_context {
                    p.worker_context = c;
                }
                if let Some((a, k)) = knowledge {
                    if let Some(a) = a {
                        p.knowledge.auto_recall = a;
                    }
                    if let Some(k) = k {
                        p.knowledge.k = k;
                    }
                }
            })
            .map_err(|e| format!("{e:#}"))?;
        self.s.chat.notice(&self.project, "Prime updated the project settings", "info", None);
        Ok(json!({"prime_model": project.prime.model, "description": project.description, "worktree_env": project.worktree_env, "worktree_cleanup": forge_engine::worktree_cleanup::effective_templates(&project), "worktrees_dir": project.worktrees_dir, "git_identity": project.git_identity, "worker_context": project.worker_context}))
    }

    /// Build the requested ref in a clean checkout, stage it and trigger the privileged
    /// apply task (see docs/self-deploy.md). The run is cut off by the restart.
    async fn deploy_forge(&self, a: &Value) -> ToolOut {
        if !self.s.opts.self_deploy {
            return Err("self-deploy is not enabled on this server (it must run with --self-deploy; see docs/self-deploy.md)".into());
        }
        let git_ref = opt_str(a, "ref").unwrap_or("main");
        if !crate::deploy::valid_ref(git_ref) {
            return Err(format!("`{git_ref}` is not a valid git ref"));
        }
        let force = a.get("force").and_then(Value::as_bool).unwrap_or(false);
        let projects = self.s.engine.projects().list();
        let primes: Vec<(String, bool)> =
            projects.iter().filter(|p| p.archived_at.is_none()).map(|p| (p.id.clone(), self.s.chat.status(&p.id).busy)).collect();
        crate::deploy::check_allowed(&self.s.engine.list_runs(), &primes, &self.project, force)?;
        let project = projects.iter().find(|p| p.id == self.project).ok_or("project not found")?;
        let data_dir = self.s.engine.config().data_dir.clone();
        let src = crate::deploy::deploy_dir(&data_dir).join("src");
        let staging = crate::deploy::staging_dir(&data_dir, self.s.opts.staging_dir.as_deref());
        let forge_exe = std::env::current_exe().map_err(|e| format!("cannot locate forge.exe: {e}"))?;
        let mut arguments = Map::new();
        for (k, v) in [
            ("ref", git_ref.to_string()),
            ("repo", crate::deploy::safe_path_arg(std::path::Path::new(&project.workspace))?),
            ("src", crate::deploy::safe_path_arg(&src)?),
            ("forge_exe", crate::deploy::safe_path_arg(&forge_exe)?),
            ("staging", crate::deploy::safe_path_arg(&staging)?),
            ("project", self.project.clone()),
            ("target_dir", crate::deploy::safe_path_arg(&crate::deploy::deploy_target_dir(self.s.opts.deploy_target_dir.as_deref()))?),
        ] {
            arguments.insert(k.into(), Value::String(v));
        }
        let req = StartRunRequest {
            pipeline: None,
            yaml: Some(crate::deploy::DEPLOY_PIPELINE.to_string()),
            arguments,
            workspace: None,
            label: Some(format!("deploy Forge ({git_ref})")),
            project: Some(self.project.clone()),
            worktree: None,
            created_by: Some("Prime".into()),
            origin: Some("prime".into()),
            trigger: self.s.triggers.prime_cause(&self.project),
        };
        let run = self.s.engine.start_run(req).map_err(|e| e.to_string())?;
        self.s.chat.log_run_started(&self.project, &run.id, &run.pipeline_name, run.label.clone());
        self.s.chat.notice(&self.project, format!("Prime started a Forge deploy of `{git_ref}`; Forge will restart when the build is done"), "warning", Some(run.id.clone()));
        tracing::warn!("Prime ({}) started a Forge deploy of {git_ref} (run {}, force={force})", self.project, run.id);
        Ok(json!({
            "run_id": run.id,
            "ref": git_ref,
            "status": "running",
            "note": "Building (several minutes), then staging; the server restarts ~10 s after the build finishes and this run is cut off by that. After the restart you get a [forge] message with the outcome (deployed / rolled back / failed). Tell the user now that Forge is about to restart.",
        }))
    }

    /// `worktree` absent: forget all the worker's sessions; a worktree id or `"main"`: just that one.
    fn reset_worker(&self, name: &str, worktree: Option<&Value>) -> ToolOut {
        let instance = match worktree {
            None | Some(Value::Null) => None,
            Some(Value::String(w)) => Some(if w == "main" { "" } else { w.as_str() }),
            Some(_) => return Err("`worktree` must be a worktree id or \"main\"".into()),
        };
        self.s.engine.projects().reset_worker(&self.project, name, instance).map_err(|e| format!("{e:#}"))?;
        self.s.chat.notice(&self.project, format!("Prime reset worker `{name}`"), "info", None);
        Ok(json!({"reset": name, "instance": instance.map(|i| if i.is_empty() { "main" } else { i })}))
    }

    async fn blocking<T: Send + 'static>(&self, f: impl FnOnce(forge_engine::Engine) -> T + Send + 'static) -> Result<T, String> {
        let e = self.s.engine.clone();
        tokio::task::spawn_blocking(move || f(e)).await.map_err(|e| e.to_string())
    }

    async fn create_worktree(&self, a: &Value) -> ToolOut {
        let (worker, name) = (req_str(a, "worker")?.to_string(), req_str(a, "name")?.to_string());
        let base = opt_str(a, "base").map(String::from);
        let project = self.project.clone();
        let labels = a.get("labels").map(strict_string_list).transpose()?.unwrap_or_default();
        let info = self.blocking(move |e| e.create_worktree_labeled(&project, &worker, &name, base.as_deref(), &labels)).await?.map_err(|e| e.to_string())?;
        self.s.chat.notice(&self.project, format!("Prime created worktree `{}` (branch `{}` from `{}`)", info.id, info.branch, info.base), "info", None);
        Ok(serde_json::to_value(info).unwrap_or_default())
    }

    async fn list_worktrees(&self, worker: Option<&str>) -> ToolOut {
        let (project, worker) = (self.project.clone(), worker.map(String::from));
        let list = self.blocking(move |e| e.list_worktrees(&project, worker.as_deref())).await?.map_err(|e| e.to_string())?;
        Ok(json!({"worktrees": list}))
    }

    async fn merge_worktree(&self, id: &str, keep: bool) -> ToolOut {
        let (project, wid) = (self.project.clone(), id.to_string());
        let rep = self.blocking(move |e| e.merge_worktree(&project, &wid, keep)).await?.map_err(|e| e.to_string())?;
        self.s.chat.notice(
            &self.project,
            format!("Prime merged worktree `{}` into `{}` ({} commit(s)){}", rep.id, rep.base, rep.commits, if rep.kept { "" } else { "; worktree and branch removed" }) + &crate::projects_api::note(rep.removed.cleanup_note()),
            "info",
            None,
        );
        Ok(serde_json::to_value(rep).unwrap_or_default())
    }

    async fn remove_worktree(&self, id: &str, delete_branch: bool, force: bool) -> ToolOut {
        let (project, wid) = (self.project.clone(), id.to_string());
        let rem = self.blocking(move |e| e.remove_worktree(&project, &wid, delete_branch, force)).await?.map_err(|e| e.to_string())?;
        self.s.chat.notice(&self.project, format!("Prime removed worktree `{id}`{}", crate::projects_api::note(rem.cleanup_note())), "info", None);
        Ok(serde_json::to_value(rem).unwrap_or_default())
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
            worktree: opt_str(a, "worktree").map(String::from),
            created_by: Some("Prime".into()),
            origin: Some("prime".into()),
            trigger: self.s.triggers.prime_cause(&self.project),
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

    /// `run_worker`: a one-node run of a worker with `prompt` (see
    /// `ChatManager::start_worker_run_with_outputs`). A busy worker's run waits for it.
    fn run_worker(&self, a: &Value) -> ToolOut {
        let (worker, prompt) = (req_str(a, "worker")?.trim(), req_str(a, "prompt")?);
        if prompt.trim().is_empty() {
            return Err("`prompt` is empty".into());
        }
        let worktree = match opt_str(a, "worktree") {
            None | Some("") | Some("main") => None,
            Some(w) => Some(w),
        };
        let outputs: Vec<forge_pipeline::OutputSpec> = match a.get("outputs") {
            None | Some(Value::Null) => Vec::new(),
            Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("`outputs` must be a list of {{name, type, description?, optional?}}: {e}"))?,
        };
        let busy = self.s.engine.projects().is_instance_busy(&self.project, worker, worktree.unwrap_or(""));
        let label = format!("worker {worker}: {}", prompt.trim().lines().next().unwrap_or("").chars().take(60).collect::<String>());
        let run = self
            .s
            .chat
            .start_worker_run_with_outputs(&self.project, worker, worktree, prompt.to_string(), Some(label), None, Some("Prime".into()), outputs, Some("prime"), true)
            .map_err(|e| format!("{e:#}"))?;
        tracing::info!("Prime ({}) started worker run {} ({worker})", self.project, run.id);
        Ok(json!({
            "run_id": run.id,
            "worker": worker,
            "worktree": worktree,
            "status": if busy { "queued" } else { "running" },
            "note": if busy {
                "The worker is busy in another run: this one waits for it and starts when it is free. You'll get a [forge] message when it finishes."
            } else {
                "You'll get a [forge] message when it finishes; get_run shows the worker's result and outputs."
            },
        }))
    }

    /// `consolidate_now`: start the embedded `consolidate` pipeline.
    fn consolidate_now(&self, a: &Value) -> ToolOut {
        let scope = match opt_str(a, "scope") {
            None | Some("project") => "project",
            Some("global") => "global",
            Some(_) => return Err("`scope` must be project or global".into()),
        };
        let mut arguments = Map::new();
        arguments.insert("scope".into(), json!(scope));
        if let Some(w) = opt_str(a, "worker") {
            arguments.insert("worker".into(), json!(w));
        }
        self.start_run(&json!({"pipeline": forge_engine::knowledge::CONSOLIDATE_PIPELINE_NAME, "arguments": arguments, "label": format!("consolidate knowledge ({scope})")}))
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
                json!({"run_id": r.id, "pipeline": r.pipeline_name, "label": r.label, "status": r.status, "worktree": r.worktree,
                       "origin": r.origin, "created_at": r.created_at, "ended_at": r.ended_at, "error": r.error})
            })
            .collect();
        Ok(json!({"runs": runs}))
    }

    fn list_events(&self, a: &Value) -> ToolOut {
        let limit = a.get("limit").and_then(Value::as_u64).unwrap_or(20).clamp(1, 100) as usize;
        let filter = forge_engine::events::EventFilter { type_prefix: opt_str(a, "type_prefix").map(String::from), source: None };
        let events = self.s.engine.events().recent(&self.project, limit, &filter);
        Ok(json!({"events": events}))
    }

    fn emit_event(&self, a: &Value) -> ToolOut {
        use forge_engine::events::{Actor, ActorKind, EventSource, EventSourceKind, ForgeEvent, Target};
        let ty = req_str(a, "type")?;
        let targets: Vec<Target> = match a.get("targets") {
            None | Some(Value::Null) => vec![],
            Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("invalid `targets`: {e}"))?,
        };
        let data = a.get("data").cloned().unwrap_or(Value::Null);
        let ev = ForgeEvent::new(&self.project, EventSource::new(EventSourceKind::Manual, None), ty, data)
            .with_actor(Actor::new(ActorKind::Agent, "prime"))
            .with_cause(self.s.triggers.prime_cause(&self.project))
            .with_targets(targets);
        let stored = self.s.engine.events().publish(ev).map_err(|e| format!("{e:#}"))?;
        Ok(json!({"event": stored}))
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

    fn set_status(&self, a: &Value) -> ToolOut {
        let text = a.get("text").and_then(Value::as_str).ok_or("missing `text`")?;
        let p = self.s.engine.projects().set_status(&self.project, text).map_err(|e| format!("{e:#}"))?;
        Ok(json!({"status": p.status}))
    }

    fn send_to_agent(&self, run_id: &str, node_id: &str, text: &str) -> ToolOut {
        self.run(run_id)?;
        self.s.engine.send_message(run_id, node_id, text.to_string(), "Prime").map_err(|e| e.to_string())?;
        Ok(json!({"sent": true}))
    }
}

// ---------------------------------------------------------------------------
// ask_human
// ---------------------------------------------------------------------------

/// Who is asking.
pub(crate) enum Asking<'a> {
    Prime(&'a str),
    Exec(&'a str, &'a str),
    Overseer,
}

pub(crate) fn cancel_question_def() -> Value {
    tool(
        "cancel_question",
        "Withdraw one of your own open questions (e.g. it became moot): it disappears from the user's dialog. Only questions you asked can be withdrawn.",
        json!({"qid": {"type": "string", "description": "the question id, e.g. Q3"}}),
        &["qid"],
    )
}

/// Withdraw an open question the caller asked itself.
pub(crate) fn cancel_question(s: &AppState, who: Asking<'_>, qid: &str) -> ToolOut {
    let (scope, exec) = match who {
        Asking::Prime(p) => (p.to_string(), None),
        Asking::Overseer => (forge_engine::questions::OVERSEER_SCOPE.to_string(), None),
        Asking::Exec(r, e) => (s.engine.run_question_scope(r).map_err(|e| e.to_string())?, Some(e.to_string())),
    };
    let q = s.engine.questions().get(&scope, qid).ok_or_else(|| format!("question `{qid}` not found"))?;
    let mine = match &exec {
        Some(e) => q.asker.exec_id.as_deref() == Some(e.as_str()),
        None => q.asker.is_prime(),
    };
    if !mine {
        return Err(format!("question `{qid}` was not asked by you"));
    }
    s.engine.questions().cancel(&scope, qid).map_err(|e| e.to_string())?;
    Ok(Value::String(format!("Question {qid} withdrawn.")))
}

pub(crate) fn end_turn_def() -> Value {
    tool(
        "end_turn",
        forge_engine::turn::END_TURN_DESCRIPTION,
        json!({
            "status": {"type": "string", "enum": ["done", "waiting_for_run", "waiting_for_human", "blocked"]},
            "summary": {"type": "string", "description": "one or two sentences: what you did / what you wait for"},
            "question_id": {"type": "string", "description": "waiting_for_human: id of your open question (optional if you have exactly one)"},
            "run_ids": {"type": "array", "items": {"type": "string"}, "description": "waiting_for_run: the runs you wait for"},
            "reason": {"type": "string", "description": "blocked: why you can't continue"}
        }),
        &["status", "summary"],
    )
}

pub(crate) fn end_turn_ack(t: forge_engine::turn::TurnStatus) -> Value {
    json!(format!("Turn recorded as {}. End your turn now.", serde_json::to_value(t.status).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default()))
}

pub(crate) fn end_turn_prime(s: &AppState, project: &str, a: &Value) -> ToolOut {
    s.chat.end_turn(project, a).map(end_turn_ack)
}

pub(crate) fn ask_human_def() -> Value {
    tool(
        "ask_human",
        "Ask the human user a question and get their answer. Use it only when the decision is genuinely theirs (a preference, an approval, missing information only they have); don't ask what you can decide or find out yourself. Prefer `options` over open questions. The user sees a dialog and answers with a choice, several choices, free text, or dismisses the question with an explanation (you then get the explanation).",
        json!({
            "question": {"type": "string", "description": "the question (markdown)"},
            "options": {"type": "array", "items": {"type": "string"}, "description": "choices to offer"},
            "multiple": {"type": "boolean", "description": "let the user pick several options (default false: exactly one)"},
            "allow_free_text": {"type": "boolean", "description": "also offer an `Other…` free-text answer (default true)"},
            "context": {"type": "string", "description": "why you are asking / what depends on it (markdown)"},
            "direct": {"type": "boolean", "description": "true: the question goes straight to the user and is never answered or filtered by the overseer. Use it for approvals and for manual steps with outcome options like Done (default false: the overseer may answer it first)"},
            "wait": {"type": "boolean", "description": "true: this call blocks until the user answers and returns the answer. false: returns at once and the answer arrives later as a message `[human answer to Q<n>] …`. Default: false for Prime, true for pipeline agents"},
        }),
        &["question"],
    )
}

fn event_tool_defs() -> Vec<Value> {
    vec![
        tool(
            "list_events",
            "List this project's recent events (run.finished, run.failed, question.answered, page.*, webhook.received, …), oldest first. See docs/events.md.",
            json!({
                "limit": {"type": "integer", "description": "how many (default 20, max 100)"},
                "type_prefix": {"type": "string", "description": "only types starting with this, e.g. `run.` or `page.click`"},
            }),
            &[],
        ),
        tool(
            "emit_event",
            "Publish an event on this project's event bus (actor: you, source: manual). Events with `targets` are delivered to them; a target `prime` sends you the event as a message.",
            json!({
                "type": {"type": "string", "description": "dotted lowercase name, e.g. `deploy.done` (^[a-z][a-z0-9_]*(\\.[a-z0-9_]+)+$, max 64 chars)"},
                "data": {"description": "any JSON payload"},
                "targets": {"type": "array", "items": {"type": "string"}, "description": "optional recipients: `prime`, `worker:<name>` or `worker:<name>@<worktree>`"},
            }),
            &["type"],
        ),
    ]
}

fn new_question(a: &Value, default_wait: bool) -> Result<forge_engine::questions::NewQuestion, String> {
    let options = match a.get("options") {
        None | Some(Value::Null) => vec![],
        Some(v) => v
            .as_array()
            .ok_or("`options` must be an array of strings")?
            .iter()
            .map(|x| x.as_str().map(String::from).ok_or_else(|| format!("`options` must all be strings, got {x}")))
            .collect::<Result<Vec<_>, _>>()?,
    };
    let flag = |k: &str, default: bool| -> Result<bool, String> {
        match a.get(k) {
            None | Some(Value::Null) => Ok(default),
            Some(Value::Bool(b)) => Ok(*b),
            Some(_) => Err(format!("`{k}` must be true or false")),
        }
    };
    Ok(forge_engine::questions::NewQuestion {
        question: req_str(a, "question")?.to_string(),
        options,
        multiple: flag("multiple", false)?,
        allow_free_text: flag("allow_free_text", true)?,
        context: opt_str(a, "context").map(String::from),
        wait: flag("wait", default_wait)?,
        direct: flag("direct", false)?,
    })
}

pub(crate) async fn ask_human(s: &AppState, who: Asking<'_>, a: &Value) -> ToolOut {
    let n = new_question(a, matches!(who, Asking::Exec(..)))?;
    let asked = match who {
        Asking::Overseer => s.engine.ask_human_overseer(&n),
        Asking::Prime(p) => s.engine.ask_human_prime(p, &n),
        Asking::Exec(r, e) => s.engine.ask_human_exec(r, e, &n),
    };
    let (q, pending) = asked.map_err(|e| e.to_string())?;
    match pending {
        // Dropping this future (the call was abandoned) cancels the question.
        Some(p) => forge_engine::questions::tool_result(&p.wait().await).map(Value::String),
        None => Ok(Value::String(format!(
            "Question {id} posted to the user. The answer will arrive as a message `[human answer to {id}] …` (or `[human dismissed {id}] …`); carry on meanwhile.",
            id = q.id
        ))),
    }
}

/// `POST /mcp-human`: the per-execution endpoint of pipeline agent nodes. Loopback
/// only; the bearer token identifies the execution, and the only tool is `ask_human`.
pub(crate) async fn mcp_human_post(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if crate::auth::came_through_proxy(&headers) {
        return (StatusCode::FORBIDDEN, "the MCP endpoint is only available locally").into_response();
    }
    let token = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("");
    let Some((run_id, exec_id)) = s.engine.resolve_exec_token(token) else {
        return (StatusCode::UNAUTHORIZED, "invalid MCP token").into_response();
    };
    let msg: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return rpc_json(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("parse error: {e}")}})),
    };
    let items = match msg {
        Value::Array(items) => items,
        m => vec![m],
    };
    let batch = items.len() != 1;
    let mut out = Vec::new();
    for m in items {
        if let Some(r) = human_rpc(&s, &run_id, &exec_id, m).await {
            out.push(r);
        }
    }
    match (out.len(), batch) {
        (0, _) => StatusCode::ACCEPTED.into_response(),
        (1, false) => rpc_json(out.remove(0)),
        _ => rpc_json(Value::Array(out)),
    }
}

async fn human_rpc(s: &AppState, run_id: &str, exec_id: &str, msg: Value) -> Option<Value> {
    let id = msg.get("id").cloned()?;
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL_FALLBACK),
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": "forge-human", "version": env!("CARGO_PKG_VERSION")},
            "instructions": "Ask the human user a question when you are blocked on a decision only they can make; create and update interactive pages (create_page, patch_page_state, …) of this run's project.",
        })),
        "ping" => Ok(json!({})),
        "tools/list" => {
            let mut tools = vec![ask_human_def(), cancel_question_def(), end_turn_def()];
            tools.extend(pages_api::tool_defs());
            let investigator = s.engine.exec_identity(run_id, exec_id).ok().is_some_and(|i| i.project.as_deref().is_some_and(|p| s.engine.knowledge().is_investigator(p, i.worker.as_deref())));
            tools.extend(crate::knowledge_api::tool_defs(investigator));
            Ok(json!({"tools": tools}))
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let project = s.engine.exec_identity(run_id, exec_id).ok().and_then(|i| i.project);
            let out = if name == "ask_human" {
                ask_human(s, Asking::Exec(run_id, exec_id), &args).await
            } else if name == "cancel_question" {
                req_str(&args, "qid").and_then(|q| cancel_question(s, Asking::Exec(run_id, exec_id), q))
            } else if name == "end_turn" {
                s.engine.end_turn_exec(run_id, exec_id, &args).map(end_turn_ack).map_err(|e| e.to_string())
            } else if let Some(r) = crate::knowledge_api::mcp_call(s, project.as_deref(), crate::knowledge_api::Who::Exec { run_id, exec_id }, name, &args).await {
                r
            } else {
                // Page tools are scoped to the project of the run.
                match s.engine.get_run(run_id).ok().and_then(|r| r.project_id) {
                    Some(project) => pages_api::call(s, &project, "agent", name, &args).unwrap_or_else(|| Err(format!("unknown tool `{name}`"))),
                    None if pages_api::TOOL_NAMES.contains(&name) => Err("page tools need a run that belongs to a project".to_string()),
                    None => Err(format!("unknown tool `{name}`")),
                }
            };
            let (text, is_error) = match out {
                Ok(Value::String(t)) => (t, false),
                Ok(v) => (v.to_string(), false),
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

fn worker_json(w: &forge_engine::projects::Worker, p: &forge_engine::projects::Project) -> Value {
    json!({
        "name": w.name, "role": w.role, "kind": w.kind, "type": w.worker_type, "resolved": forge_engine::worker_types::resolve(w, p), "model": w.model, "permission_mode": w.permission_mode,
        "allowed_tools": w.allowed_tools, "disallowed_tools": w.disallowed_tools,
        "has_memory": w.has_memory(), "busy": w.busy, "last_used_at": w.last_used_at(),
        "memory": w.instances.iter().map(|(k, i)| json!({
            "worktree": if k.is_empty() { "main" } else { k.as_str() },
            "labels": i.labels, "has_memory": i.session_id.is_some(), "busy": i.busy, "last_used_at": i.last_used_at,
        })).collect::<Vec<_>>(),
    })
}

/// Instance id from a `worktree` argument: omitted, `""` or `main` is the main workspace.
fn worker_type_enum() -> Vec<&'static str> {
    forge_engine::worker_types::WORKER_TYPES.iter().map(|t| t.id).collect()
}

fn worker_type_description() -> String {
    let list = forge_engine::worker_types::WORKER_TYPES.iter().map(|t| format!("{}: {}", t.id, t.summary)).collect::<Vec<_>>().join("; ");
    format!("optional built-in worker type to link the worker to ({list}). Omitted = keep the current type; \"\" = detach (custom worker, `role` is the full role)")
}

fn instance_id(w: Option<&str>) -> String {
    match w.map(str::trim) {
        None | Some("") | Some("main") => String::new(),
        Some(id) => id.to_string(),
    }
}

/// An array of strings, or an error (no silent dropping of bad items).
fn strict_string_list(v: &Value) -> Result<Vec<String>, String> {
    let arr = v.as_array().ok_or("labels must be an array of strings ([] clears them)")?;
    arr.iter().map(|x| x.as_str().map(String::from).ok_or_else(|| format!("labels must all be strings, got {x}"))).collect()
}

pub(crate) fn req_str<'a>(a: &'a Value, k: &str) -> Result<&'a str, String> {
    a.get(k).and_then(Value::as_str).filter(|s| !s.trim().is_empty()).ok_or_else(|| format!("missing `{k}`"))
}

pub(crate) fn opt_str<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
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
        LogBody::AgentThinking { .. } | LogBody::AgentInit { .. } | LogBody::Notice { .. } | LogBody::RunStarted { .. } | LogBody::Question { .. } => return None,
    })
}

pub(crate) fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {"type": "object", "properties": properties, "required": required},
    })
}

pub(crate) fn tool_list(self_deploy: bool) -> Vec<Value> {
    let s = |d: &str| json!({"type": "string", "description": d});
    let mut tools = vec![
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
            "delete_worker",
            "Delete a permanent worker (and its memory). Refused while it is busy or still owns worktrees (remove or merge those first).",
            json!({"name": s("worker name")}),
            &["name"],
        ),
        tool(
            "update_project",
            "Change this project's settings: Prime's model, the env vars for runs in worktrees, the description. Only the given fields change.",
            json!({
                "prime_model": s("model for Prime (e.g. opus, sonnet); empty string = default; applies from its next session"),
                "worktree_env": {"type": "object", "additionalProperties": {"type": "string"}, "description": "env var templates for runs in a worktree (values may use {{ worktree.id|name|worker|slug|path }}); REPLACES the whole map, {} clears it"},
                "worktrees_dir": {"type": "string", "description": "absolute folder where NEW worktrees are created (<dir>/<project>/<worker>/<name>), e.g. on another drive; \"\" = default under the data folder. Existing worktrees stay where they are. Refused: relative paths, inside the workspace, or a parent of the data folder/workspace/user profile"},
                "worktree_cleanup": {"type": "array", "items": {"type": "string"}, "description": "folders (absolute path templates containing {{ worktree.slug }}, e.g. the worktree's CARGO_TARGET_DIR) that Forge deletes when a worktree is merged or removed; REPLACES the list, [] turns it off. Default when unset: the CARGO_TARGET_DIR template of worktree_env. Paths that are, or contain, the worktree, the data folder, the workspace or the user profile are refused"},
                "git_identity": {"type": "object", "properties": {"name": {"type": "string"}, "email": {"type": "string"}}, "description": "committer identity {name, email} for commits Forge makes (rebase in merge_worktree); {} clears it. Default: the repo's git config, then the branch tip author, then Claude Forge <forge@localhost>"},
                "description": s("project description (empty clears it)"),
                "worker_context": s("deployment/operational rules added to EVERY worker's prompt (max 4000 chars; empty clears it). Readable by every user of this Forge and part of the run logs: never put keys, tokens or passwords here"),
                "knowledge": {"type": "object", "properties": {"auto_recall": {"type": "boolean"}, "k": {"type": "integer"}}, "description": "knowledge base settings: auto_recall (default true: relevant notes are added to every agent prompt and Prime turn) and k (notes per prompt, 1-10, default 3)"},
            }),
            &[],
        ),
        tool(
            "define_worker",
            "Create or redefine a permanent worker (keeps its memory). Agent nodes use it with `worker: <name>`. Prefer define_worker(name, type) with a built-in type: role, model, permissions and tools come from the type and `role` is only extra instructions. Redefining replaces every field (extras and overrides) but keeps the type unless `type` is given; `type: \"\"` detaches (then `role` is the full role: copy resolved.role from list_workers).",
            json!({
                "name": s("lowercase name, e.g. coder"),
                "type": {"type": "string", "enum": worker_type_enum(), "description": worker_type_description()},
                "kind": s("optional role marker: `investigator` = the worker that records knowledge (remember/promote) and is used by the `investigate` pipeline. Omitted = the type's kind (typed worker) or unchanged (type: \"\" detach); \"\" = none. Linking an existing investigator to a type without that kind clears it unless you pass kind: \"investigator\""),
                "role": s("standing instructions (system prompt) for the worker. Required without a type; with a type it is only EXTRA instructions appended to the template role (e.g. an auditor's \"Your area: ...\")"),
                "model": s("e.g. sonnet, opus, haiku (optional)"),
                "permission_mode": s("default | acceptEdits | plan | bypassPermissions (optional)"),
                "allowed_tools": {"type": "array", "items": {"type": "string"}, "description": "e.g. [Read, Edit, Write, Glob, Grep, Bash]"},
                "disallowed_tools": {"type": "array", "items": {"type": "string"}},
            }),
            &["name"],
        ),
        tool(
            "label_worker",
            "Set the labels of one INSTANCE of a worker: the main workspace or one of its worktrees. Labels say what that instance is dedicated to (e.g. coder@coder/triggers -> [trigger system]); roles don't have labels.",
            json!({
                "name": s("worker name"),
                "labels": {"type": "array", "items": {"type": "string"}, "description": "short tags, e.g. [trigger system]. Max 12, 40 chars each. Replaces the instance's labels; [] clears them"},
                "worktree": s("optional: a worktree id (<worker>/<name>); omitted or \"main\" = the main workspace"),
            }),
            &["name", "labels"],
        ),
        tool(
            "reset_worker",
            "Forget a worker's memory (its next use starts a fresh session). A worker has one memory per place it works: the main workspace and each of its worktrees. Without `worktree` all of them are forgotten.",
            json!({"name": s("worker name"), "worktree": s("optional: a worktree id (<worker>/<name>) or \"main\" to reset only that one")}),
            &["name"],
        ),
        tool(
            "create_worktree",
            "Create a git worktree owned by a worker (typically a coder) so it can work in parallel with others without touching the main workspace. Needs the project workspace to be a git repo. Branch `<worker>/<name>` is created from `base` (default: the branch checked out in the workspace) under Forge's data folder. Run pipelines in it with start_run's `worktree`. Only the owner should edit in it; other workers (reviewers, testers) may work there too.",
            json!({"worker": s("owning worker"), "name": s("worktree name, e.g. feature-x (lowercase letters, digits, - _)"), "base": s("optional base branch"), "labels": {"type": "array", "items": {"type": "string"}, "description": "1-3 short labels describing what the worker's instance in this worktree is for (e.g. [trigger system])"}}),
            &["worker", "name"],
        ),
        tool(
            "list_worktrees",
            "List worktrees (id, worker, name, branch, base, path, ahead/behind vs base, dirty file count, active runs). Also cleans up stale state (missing directories, merged leftovers); unmerged work is only reported, never deleted.",
            json!({"worker": s("optional: only this worker's worktrees")}),
            &[],
        ),
        tool(
            "merge_worktree",
            "Merge a worktree: rebase its branch onto its base and fast-forward the base branch. On success the worktree directory, its branch and the workers' sessions in it are removed (pass keep: true to keep them). On rebase conflicts the rebase is aborted, nothing changes and the conflicting files are reported. Refused if runs are active, the worktree has uncommitted changes, or the base is checked out in the workspace with uncommitted changes to the affected files.",
            json!({"id": s("worktree id <worker>/<name>"), "keep": {"type": "boolean", "description": "keep the worktree and branch after merging (default false)"}}),
            &["id"],
        ),
        tool(
            "remove_worktree",
            "Remove (abandon) a worktree: deletes its directory, its branch and the workers' sessions in it. Refused while runs are active, or if there are uncommitted changes or commits not in the base (the reply says how many would be lost) unless force: true. Use merge_worktree instead to keep the work. `abandon_worktree` is an alias.",
            json!({"id": s("worktree id <worker>/<name>"), "delete_branch": {"type": "boolean", "description": "default true"}, "force": {"type": "boolean", "description": "discard uncommitted changes and unmerged commits"}}),
            &["id"],
        ),
        tool(
            "abandon_worktree",
            "Alias of remove_worktree: throw a worktree away (directory, branch, worker sessions). Needs force: true when work would be lost.",
            json!({"id": s("worktree id <worker>/<name>"), "delete_branch": {"type": "boolean"}, "force": {"type": "boolean"}}),
            &["id"],
        ),
        tool(
            "start_run",
            "Start a run in this project from a saved pipeline (`pipeline`) or inline `yaml`. Returns the run id immediately.",
            json!({
                "pipeline": s("saved pipeline name"),
                "yaml": s("inline pipeline YAML (instead of `pipeline`)"),
                "arguments": {"type": "object", "description": "pipeline inputs"},
                "label": s("short human label for the run"),
                "worktree": s("optional worktree id (<worker>/<name>): the run's workspace (every node's working directory) becomes that worktree"),
            }),
            &[],
        ),
        tool(
            "run_worker",
            "Delegate one task to a worker without writing a pipeline: starts a one-node run in which `worker` (with its memory for that place) handles `prompt`. Returns the run id immediately; the result arrives as a [forge] message and via get_run. Use it for investigations, file sweeps, analyses, edits and other one-off work instead of doing them yourself. `worker` may be a built-in type name (e.g. coder, reviewer) that isn't defined yet: it is created from the type. If the worker is busy the run waits for it.",
            json!({
                "worker": s("worker name (or built-in type name)"),
                "prompt": s("the task, self-contained: the worker doesn't see this chat"),
                "worktree": s("optional worktree id (<worker>/<name>) or \"main\": where the worker works; default the main workspace"),
                "outputs": {"type": "array", "items": {"type": "object", "properties": {"name": {"type": "string"}, "type": {"type": "string", "enum": ["any", "string", "number", "integer", "boolean", "object", "array"]}, "description": {"type": "string"}, "optional": {"type": "boolean"}}, "required": ["name"]}, "description": "optional structured outputs the worker must return (shown in get_run outputs)"},
            }),
            &["worker", "prompt"],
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
    ];
    tools.push(ask_human_def());
    tools.push(cancel_question_def());
    tools.push(end_turn_def());
    tools.push(tool(
        "set_status",
        "Set this project's one-line status (at most 140 characters): what the project is focused on or waiting for right now. Shown on the overseer's project cards and in the project panel. Update it at the end of a turn when the focus changed; an empty text clears it.",
        json!({"text": {"type": "string", "description": "e.g. `Fixing flaky login tests; waiting for CI`"}}),
        &["text"],
    ));
    tools.push(crate::overseer_api::list_sessions_def());
    tools.extend(event_tool_defs());
    tools.extend(crate::knowledge_api::tool_defs(false));
    tools.push(tool(
        "consolidate_now",
        "Start the knowledge consolidation (\"dreaming\") now: the `consolidate` pipeline run by the investigator worker over one scope merges near-duplicate notes, re-verifies stale or wrong-rated ones and maintains the topic wiki pages. Global changes are proposed to the user in one batched question. Needs a worker of kind investigator. To run it on a schedule, create a trigger with a schedule source and the `consolidate` pipeline as run target (inputs: scope).",
        json!({"scope": {"type": "string", "enum": ["project", "global"], "description": "default project"}, "worker": s("investigator worker (default `investigator`)")}),
        &[],
    ));
    tools.extend(pages_api::tool_defs());
    tools.extend(crate::triggers_api::mcp_tool_defs());
    if self_deploy {
        tools.push(tool(
            "deploy_forge",
            "Redeploy Claude Forge itself from a git ref of this project's repo (default main): builds it in a clean checkout, stages it and triggers the privileged apply task. Forge RESTARTS about 10 s after the build finishes, which kills every running run and Prime turn, so only call it when the user asked for or approved a deploy and the change is merged and tested. Refused (unless force) while other runs are active or another project's Prime is busy; the reply lists what would be interrupted. The outcome arrives as a [forge] message after the restart.",
            json!({
                "ref": s("branch, tag or commit of this project's repo (default main)"),
                "force": {"type": "boolean", "description": "deploy even though other runs / Primes are busy (they will be interrupted)"},
            }),
            &[],
        ));
    }
    tools
}

#[cfg(test)]
mod label_tests {
    use super::*;

    #[test]
    fn define_worker_and_label_worker_tools_document_labels() {
        let defs = tool_list(false);
        let find = |n: &str| defs.iter().find(|t| t["name"] == n).unwrap_or_else(|| panic!("tool {n}")).clone();
        assert!(find("define_worker")["inputSchema"]["properties"].get("labels").is_none());
        assert_eq!(find("label_worker")["inputSchema"]["required"], json!(["name", "labels"]));
        assert!(find("label_worker")["inputSchema"]["properties"].get("worktree").is_some());
        assert!(find("create_worktree")["inputSchema"]["properties"].get("labels").is_some());
    }

    #[test]
    fn instance_ids() {
        assert_eq!(instance_id(None), "");
        assert_eq!(instance_id(Some("main")), "");
        assert_eq!(instance_id(Some(" ")), "");
        assert_eq!(instance_id(Some("coder/x")), "coder/x");
    }

    #[test]
    fn labels_must_be_an_array_of_strings() {
        assert_eq!(strict_string_list(&json!(["a", "b"])).unwrap(), ["a", "b"]);
        assert!(strict_string_list(&json!([])).unwrap().is_empty());
        for bad in [json!("ui"), json!(null), json!({"a": 1}), json!(["ok", 3]), json!([["x"]])] {
            assert!(strict_string_list(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn worktree_tools_are_listed() {
        let defs = tool_list(false);
        for n in ["create_worktree", "list_worktrees", "merge_worktree", "remove_worktree", "abandon_worktree"] {
            assert!(defs.iter().any(|t| t["name"] == n), "{n}");
        }
        let start = defs.iter().find(|t| t["name"] == "start_run").unwrap();
        assert!(start["inputSchema"]["properties"].get("worktree").is_some());
    }

    #[test]
    fn list_workers_shape_includes_labels() {
        let dir = std::env::temp_dir().join(format!("forge-mcp-labels-{}", rand::random::<u32>()));
        let store = forge_engine::projects::ProjectStore::open(&dir).unwrap();
        store.create("Demo", None, &dir, None).unwrap();
        let def = forge_engine::projects::WorkerDefaults { role: "r".into(), ..Default::default() };
        store.define_worker("demo", def, "coder").unwrap();
        let w = store.set_instance_labels("demo", "coder", "", &["ui".to_string(), "UI".to_string()]).unwrap();
        let p = store.get("demo").unwrap();
        let j = worker_json(&w, &p);
        assert!(j.get("labels").is_none());
        assert_eq!(j["memory"][0]["labels"], json!(["ui"]));
        assert_eq!(j["memory"][0]["worktree"], "main");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod self_deploy_tests {
    use super::*;
    use forge_engine::{Engine, EngineConfig};
    use std::sync::Arc;

    fn ctx(self_deploy: bool) -> (Ctx, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("forge-mcp-deploy-{}", rand::random::<u32>()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let engine = Engine::new(EngineConfig {
            data_dir: dir.join("data"),
            pipeline_dirs: vec![],
            component_dirs: vec![],
            claude_bin: None,
            max_parallel_agents: 1,
            max_parallel_tasks: 2,
            strip_api_key: true,
            default_workspace: dir.clone(),
        })
        .unwrap();
        engine.projects().create("Demo", None, &dir, None).unwrap();
        let opts = crate::ServerOptions { self_deploy, staging_dir: Some(dir.join("staging")), ..Default::default() };
        let chat = forge_engine::chat::ChatManager::new(engine.clone());
        let overseer = forge_engine::overseer::Overseer::new(chat.clone());
        let s = AppState {
            overseer,
            triggers: forge_engine::triggers::Triggers::new(engine.clone(), chat.clone()),
            auth: crate::auth::Auth::new(&dir.join("data"), false, false),
            chat,
            pages: forge_engine::pages::Pages::new(engine.projects().clone(), engine.events().clone()),
            engine,
            opts: Arc::new(opts),
        };
        (Ctx { s, project: "demo".into() }, dir)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn embedded_deploy_pipeline_is_valid_in_a_project() {
        let (c, dir) = ctx(true);
        let v = c.s.engine.validate_in_project(Some("demo"), crate::deploy::DEPLOY_PIPELINE);
        assert!(v.error.is_none(), "{:?}", v.error);
        assert!(!v.diagnostics.iter().any(is_blocking), "{:?}", v.diagnostics);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn run_worker_starts_a_one_node_run_of_the_worker() {
        let (c, dir) = ctx(false);
        assert!(tool_list(false).iter().any(|t| t["name"] == "run_worker"));
        c.call("define_worker", &json!({"name": "scout", "role": "r"})).await.unwrap();
        let out = c
            .call("run_worker", &json!({"worker": "scout", "prompt": "look at {{ inputs.x }} please", "outputs": [{"name": "files", "type": "array"}]}))
            .await
            .unwrap();
        let run = c.s.engine.get_run(out["run_id"].as_str().unwrap()).unwrap();
        assert_eq!(out["worker"], "scout");
        assert_eq!(run.project_id.as_deref(), Some("demo"));
        assert_eq!(run.origin.as_deref(), Some("prime"));
        let node = &run.spec.body.nodes["turn"];
        assert_eq!(node.agent.as_ref().unwrap().worker.as_deref(), Some("scout"));
        // The prompt travels as an input (never parsed as a template) and the outputs are declared.
        assert_eq!(run.arguments["message"], "look at {{ inputs.x }} please");
        assert_eq!(node.outputs.len(), 1);
        assert!(run.spec.body.output_values.contains_key("files"));
        let _ = c.call("cancel_run", &json!({"run_id": run.id})).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn run_worker_accepts_builtin_type_names_and_rejects_other_unknown_workers() {
        let (c, dir) = ctx(false);
        let e = c.call("run_worker", &json!({"worker": "nobody", "prompt": "x"})).await.unwrap_err();
        assert!(e.contains("not found") && e.contains("built-in"), "{e}");
        assert!(c.call("run_worker", &json!({"worker": "coder", "prompt": "  "})).await.is_err());
        assert!(c.call("run_worker", &json!({"worker": "coder"})).await.is_err());
        assert!(c.call("run_worker", &json!({"worker": "coder", "prompt": "x", "worktree": "coder/none"})).await.is_err());
        assert!(c.call("run_worker", &json!({"worker": "coder", "prompt": "x", "outputs": "files"})).await.is_err());
        let out = c.call("run_worker", &json!({"worker": "coder", "prompt": "x"})).await.unwrap();
        assert_eq!(out["status"], "running");
        let _ = c.call("cancel_run", &json!({"run_id": out["run_id"]})).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn instance_labels_via_mcp() {
        let (c, dir) = ctx(false);
        let git = |args: &[&str]| {
            let o = std::process::Command::new("git").arg("-C").arg(&dir).args(args).output().expect("git");
            assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.name", "T"]);
        git(&["config", "user.email", "t@example.com"]);
        std::fs::write(dir.join("a.txt"), "1\n").unwrap();
        git(&["add", "a.txt"]);
        git(&["commit", "-q", "-m", "first"]);

        // define_worker no longer takes labels.
        let e = c.call("define_worker", &json!({"name": "coder", "role": "r", "labels": ["x"]})).await.unwrap_err();
        assert!(e.contains("label_worker"), "{e}");
        c.call("define_worker", &json!({"name": "coder", "role": "r"})).await.unwrap();

        // The main instance, without a session.
        let r = c.call("label_worker", &json!({"name": "coder", "labels": [" ui ", "UI", "docs"]})).await.unwrap();
        assert_eq!(r["worktree"], "main");
        assert_eq!(r["labels"], json!(["ui", "docs"]));
        let r = c.call("label_worker", &json!({"name": "coder", "labels": ["m"], "worktree": "main"})).await.unwrap();
        assert_eq!(r["labels"], json!(["m"]));
        // Unknown worktree / worker, bad labels.
        let e = c.call("label_worker", &json!({"name": "coder", "labels": ["x"], "worktree": "coder/nope"})).await.unwrap_err();
        assert!(e.contains("not found"), "{e}");
        assert!(c.call("label_worker", &json!({"name": "nobody", "labels": []})).await.is_err());
        assert!(c.call("label_worker", &json!({"name": "coder", "labels": "ui"})).await.is_err());

        // create_worktree sets the new instance's labels; label_worker changes them.
        let w = c.call("create_worktree", &json!({"worker": "coder", "name": "triggers", "labels": ["trigger system"]})).await.unwrap();
        assert_eq!(w["labels"], json!(["trigger system"]));
        let l = c.call("list_worktrees", &json!({})).await.unwrap();
        assert_eq!(l["worktrees"][0]["labels"], json!(["trigger system"]));
        let r = c.call("label_worker", &json!({"name": "coder", "labels": ["scheduler", "ui"], "worktree": "coder/triggers"})).await.unwrap();
        assert_eq!(r["labels"], json!(["scheduler", "ui"]));
        let ws = c.call("list_workers", &json!({})).await.unwrap();
        let mem = ws["workers"][0]["memory"].as_array().unwrap().clone();
        let by = |wt: &str| mem.iter().find(|m| m["worktree"] == wt).unwrap()["labels"].clone();
        assert_eq!(by("main"), json!(["m"]));
        assert_eq!(by("coder/triggers"), json!(["scheduler", "ui"]));
        // Invalid labels on create: nothing is created.
        let e = c.call("create_worktree", &json!({"worker": "coder", "name": "bad", "labels": ["x".repeat(41)]})).await.unwrap_err();
        assert!(e.contains("longer"), "{e}");
        assert!(c.s.engine.projects().get("demo").unwrap().worktrees.get("coder/bad").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deploy_tool_is_only_listed_with_self_deploy() {
        assert!(!tool_list(false).iter().any(|t| t["name"] == "deploy_forge"));
        let on = tool_list(true);
        let t = on.iter().find(|t| t["name"] == "deploy_forge").expect("listed");
        assert!(t["inputSchema"]["properties"].get("ref").is_some() && t["inputSchema"]["properties"].get("force").is_some());
        for n in ["delete_worker", "update_project"] {
            assert!(tool_list(false).iter().any(|t| t["name"] == n), "{n}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn deploy_forge_refused_without_self_deploy() {
        let (c, dir) = ctx(false);
        let e = c.call("deploy_forge", &json!({})).await.unwrap_err();
        assert!(e.contains("--self-deploy"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn deploy_forge_refuses_while_other_runs_are_active_and_bad_refs() {
        let (c, dir) = ctx(true);
        let e = c.call("deploy_forge", &json!({"ref": "--upload-pack=x"})).await.unwrap_err();
        assert!(e.contains("not a valid git ref"), "{e}");
        let yaml = "name: slow\nnodes:\n  wait:\n    task:\n      command: [\"powershell\", \"-NoProfile\", \"-Command\", \"Start-Sleep -Seconds 30\"]\n";
        let run = c
            .s
            .engine
            .start_run(StartRunRequest { yaml: Some(yaml.into()), project: Some("demo".into()), ..Default::default() })
            .unwrap();
        let e = c.call("deploy_forge", &json!({})).await.unwrap_err();
        assert!(e.contains("interrupt") && e.contains(&run.id) && e.contains("force"), "{e}");
        let _ = c.s.engine.cancel_run(&run.id, "test");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn event_tools_emit_and_list() {
        let (c, dir) = ctx(false);
        assert!(tool_list(false).iter().any(|t| t["name"] == "list_events") && tool_list(false).iter().any(|t| t["name"] == "emit_event"));
        let mut rx = c.s.engine.events().subscribe();
        let out = c.call("emit_event", &json!({"type": "deploy.done", "data": {"ok": true}, "targets": ["worker:coder@coder/x", {"worker": "tester"}]})).await.unwrap();
        let ev = &out["event"];
        assert_eq!(ev["type"], "deploy.done");
        assert_eq!(ev["actor"], json!({"kind": "agent", "name": "prime"}));
        assert_eq!(ev["source"], json!({"kind": "manual"}));
        assert_eq!(ev["targets"], json!([{"worker": "coder", "worktree": "coder/x"}, {"worker": "tester"}]));
        assert_eq!(rx.try_recv().unwrap().id, ev["id"].as_str().unwrap());
        c.call("emit_event", &json!({"type": "other.thing"})).await.unwrap();
        let listed = c.call("list_events", &json!({})).await.unwrap();
        assert_eq!(listed["events"].as_array().unwrap().len(), 2);
        let listed = c.call("list_events", &json!({"type_prefix": "deploy."})).await.unwrap();
        assert_eq!(listed["events"].as_array().unwrap().len(), 1);
        assert!(c.call("emit_event", &json!({"type": "Bad"})).await.unwrap_err().contains("invalid event type"));
        assert!(c.call("emit_event", &json!({"type": "a.b", "targets": ["nobody"]})).await.unwrap_err().contains("invalid `targets`"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn trigger_tools_crud() {
        let (c, dir) = ctx(false);
        for n in ["create_trigger", "update_trigger", "delete_trigger", "list_triggers", "fire_trigger", "trigger_history"] {
            assert!(tool_list(false).iter().any(|t| t["name"] == n), "{n}");
        }
        let out = c
            .call("create_trigger", &json!({"name": "Nightly", "source": {"kind": "schedule", "cron": "0 3 * * *", "timezone": "UTC"}, "target": {"kind": "prime", "message": "Nightly check: run the tests"}}))
            .await
            .unwrap();
        assert_eq!(out["trigger"]["id"], "nightly");
        assert_eq!(out["trigger"]["created_by"], "Prime");
        let listed = c.call("list_triggers", &json!({})).await.unwrap();
        assert_eq!(listed["triggers"].as_array().unwrap().len(), 1);
        assert!(listed["triggers"][0]["next_fire"].is_string(), "{listed}");
        let hook = c.call("create_trigger", &json!({"name": "Hook", "source": {"kind": "webhook"}, "target": {"kind": "prime", "message": "{{ body.msg }}"}})).await.unwrap();
        let secret = hook["trigger"]["source"]["secret"].as_str().unwrap();
        assert!(secret.len() >= 64 && hook["note"].as_str().unwrap().contains("/hooks/demo/hook"));
        let listed = c.call("list_triggers", &json!({})).await.unwrap();
        assert!(!listed.to_string().contains(secret), "list masks secrets");
        let upd = c.call("update_trigger", &json!({"id": "nightly", "enabled": false})).await.unwrap();
        assert_eq!(upd["trigger"]["enabled"], false);
        assert!(c.call("update_trigger", &json!({"enabled": false})).await.unwrap_err().contains("missing `id`"));
        assert!(c.call("create_trigger", &json!({"name": "Bad", "source": {"kind": "schedule", "cron": "x"}, "target": {"kind": "prime", "message": "m"}})).await.unwrap_err().contains("invalid cron"));
        let fired = c.call("fire_trigger", &json!({"id": "nightly", "payload": {"a": 1}})).await.unwrap();
        assert_eq!(fired["outcome"]["status"], "delivered");
        let hist = c.call("trigger_history", &json!({"id": "nightly"})).await.unwrap();
        assert_eq!(hist["history"].as_array().unwrap().len(), 1);
        assert_eq!(hist["history"][0]["source"]["kind"], "manual");
        assert_eq!(c.call("delete_trigger", &json!({"id": "nightly"})).await.unwrap()["deleted"], "nightly");
        assert!(c.call("delete_trigger", &json!({"id": "nightly"})).await.unwrap_err().contains("not found"));
        assert!(c.call("no_such_tool", &json!({})).await.unwrap_err().contains("unknown tool"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn delete_worker_rules() {
        let (c, dir) = ctx(false);
        let def = || WorkerDefaults { role: "r".into(), ..Default::default() };
        c.s.engine.projects().define_worker("demo", def(), "tester").unwrap();
        let out = c.call("delete_worker", &json!({"name": "tester"})).await.unwrap();
        assert_eq!(out["deleted"], "tester");
        assert!(c.call("delete_worker", &json!({"name": "tester"})).await.unwrap_err().contains("not found"));
        assert!(c.call("delete_worker", &json!({})).await.is_err());
        // busy workers can't be deleted
        c.s.engine.projects().define_worker("demo", def(), "coder").unwrap();
        c.s.engine.projects().set_worker_busy("demo", "coder", "", true);
        assert!(c.call("delete_worker", &json!({"name": "coder"})).await.unwrap_err().contains("busy"));
        c.s.engine.projects().set_worker_busy("demo", "coder", "", false);
        assert!(c.call("delete_worker", &json!({"name": "coder"})).await.is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn update_project_validates_like_patch() {
        let (c, dir) = ctx(false);
        let out = c
            .call("update_project", &json!({"prime_model": "opus", "description": "A demo", "worktree_env": {"PORT": "{{ worktree.slug }}"}}))
            .await
            .unwrap();
        assert_eq!(out["prime_model"], "opus");
        let p = c.s.engine.projects().get("demo").unwrap();
        assert_eq!(p.prime.model.as_deref(), Some("opus"));
        assert_eq!(p.description.as_deref(), Some("A demo"));
        assert_eq!(p.worktree_env.get("PORT").map(String::as_str), Some("{{ worktree.slug }}"));
        // absent fields are kept; empty model = default, {} clears the env
        c.call("update_project", &json!({"prime_model": "", "worktree_env": {}})).await.unwrap();
        let p = c.s.engine.projects().get("demo").unwrap();
        assert!(p.prime.model.is_none() && p.worktree_env.is_empty());
        assert_eq!(p.description.as_deref(), Some("A demo"));
        // validation
        assert!(c.call("update_project", &json!({})).await.is_err());
        assert!(c.call("update_project", &json!({"worktree_env": {"BAD NAME": "x"}})).await.is_err());
        assert!(c.call("update_project", &json!({"worktree_env": {"A": 1}})).await.is_err());
        // worktree_cleanup: validated, replaces the list, reported with the implicit default
        assert!(c.call("update_project", &json!({"worktree_cleanup": ["no-slug"]})).await.is_err());
        assert!(c.call("update_project", &json!({"worktree_cleanup": [1]})).await.is_err());
        let tpl = format!("{}/c-{{{{ worktree.slug }}}}", std::env::temp_dir().display()).replace('\\', "/");
        let out = c.call("update_project", &json!({"worktree_cleanup": [tpl.clone()]})).await.unwrap();
        assert_eq!(out["worktree_cleanup"], json!([tpl]));
        let out = c.call("update_project", &json!({"worktree_cleanup": []})).await.unwrap();
        assert_eq!(out["worktree_cleanup"], json!([]));
        assert!(c.call("update_project", &json!({"prime_model": 3})).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
#[path = "mcp_human_tests.rs"]
mod ask_human_tests;

#[cfg(test)]
#[path = "knowledge_tests.rs"]
mod knowledge_tests;

#[cfg(test)]
pub(crate) fn tool_names() -> Vec<String> {
    tool_list(false).iter().filter_map(|t| t["name"].as_str().map(String::from)).collect()
}

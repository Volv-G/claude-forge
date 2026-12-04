//! Running an agent node: the session, its structured output and the turn sink.

use super::*;

pub(super) fn output_schema(declared: &[OutputSpec]) -> Option<Value> {
    if declared.is_empty() {
        return None;
    }
    let mut props = Map::new();
    let mut required = Vec::new();
    for o in declared {
        let mut s = o.ty.json_schema();
        if let (Some(d), Some(m)) = (&o.description, s.as_object_mut()) {
            m.insert("description".into(), Value::String(d.clone()));
        }
        props.insert(o.name.clone(), s);
        if !o.optional {
            required.push(Value::String(o.name.clone()));
        }
    }
    Some(json!({"type": "object", "properties": props, "required": required, "additionalProperties": false}))
}

/// Text that marks a resumed session that no longer exists.
pub(super) fn is_missing_session_error(msg: &str) -> bool {
    let m = msg.to_ascii_lowercase();
    m.contains("no conversation found") || m.contains("session not found")
}

/// Counts the tool calls and keeps the last text of an agent session (for turn enforcement) while passing everything on.
pub(super) struct TurnSink {
    pub(super) inner: ExecSink,
    pub(super) calls: AtomicU64,
    pub(super) text: Mutex<String>,
}

pub(super) async fn run_agent(ctx: &RunCtx, exec_id: &str, a: &AgentImpl, declared: &[OutputSpec], scope: Value, cancel: CancellationToken) -> Outcome {
    let sink = ctx.sink(exec_id);
    let runtime_name = a.runtime.clone().unwrap_or_else(|| "claude-code".into());
    let Some(runtime) = ctx.inner.runtimes.read().unwrap().get(&runtime_name).cloned() else {
        return Outcome::failed(Value::Null, format!("agent runtime `{runtime_name}` is not available (is the Claude Code CLI installed?)"));
    };
    let render = |s: &str| render_str(s, &scope).map_err(|e| e.to_string());
    let render_opt = |s: &Option<String>| -> Result<Option<String>, String> {
        Ok(s.as_deref().map(render).transpose()?.filter(|v| !v.trim().is_empty()))
    };
    let req = (|| -> Result<AgentRequest, String> {
        let mut env = IndexMap::new();
        for (k, v) in &ctx.extra_env {
            env.insert(k.clone(), v.clone());
        }
        for (k, v) in &a.env {
            env.insert(k.clone(), render(v)?);
        }
        env.insert("FORGE_RUN_ID".into(), ctx.run.id.clone());
        env.insert("FORGE_EXECUTION_ID".into(), exec_id.to_string());
        Ok(AgentRequest {
            prompt: render(&a.prompt)?,
            system_prompt: render_opt(&a.system_prompt)?,
            model: render_opt(&a.model)?,
            effort: a.effort.clone(),
            permission_mode: a.permission_mode.clone(),
            allowed_tools: a.allowed_tools.clone(),
            disallowed_tools: a.disallowed_tools.clone(),
            cwd: resolve_dir(&ctx.workspace, render_opt(&a.cwd)?),
            resume: render_opt(&a.resume)?,
            fork: a.fork,
            prior_cost_usd: 0.0,
            max_turns: a.max_turns,
            max_budget_usd: a.max_budget_usd,
            env,
            extra_args: a.extra_args.clone(),
            output_schema: output_schema(declared),
            session_name: Some(format!("forge {} {}", ctx.run.id, exec_id)),
            images: vec![],
        })
    })();
    let mut req = match req {
        Ok(r) => r,
        Err(e) => return Outcome::failed(Value::Null, e),
    };
    let worker = match render_opt(&a.worker) {
        Ok(w) => w,
        Err(e) => return Outcome::failed(Value::Null, e),
    };

    // Permanent worker: its definition supplies defaults, its session is resumed,
    // and only one node can use it at a time.
    let mut worker_guard = None;
    let mut resumed_worker_session = false;
    if let Some(name) = &worker {
        let Some(project) = ctx.run.project_id.clone() else {
            return Outcome::failed(Value::Null, format!("node uses worker `{name}` but the run has no project"));
        };
        let projects = ctx.inner.projects.clone();
        // A missing worker named like a built-in type is created from it (linked, template defaults;
        // the node's own system_prompt, model and tools still apply to this node by the precedence below).
        let defaults = if crate::worker_types::worker_type(name).is_some() {
            WorkerDefaults { worker_type: Some(name.clone()), ..Default::default() }
        } else {
            WorkerDefaults {
                kind: None,
                worker_type: None,
                role: a.system_prompt.clone().unwrap_or_default(),
                model: a.model.clone(),
                permission_mode: a.permission_mode.clone(),
                allowed_tools: a.allowed_tools.clone(),
                disallowed_tools: a.disallowed_tools.clone(),
            }
        };
        let from_type = defaults.worker_type.is_some() && !projects.get(&project).is_some_and(|p| p.workers.contains_key(name));
        if let Err(e) = projects.ensure_worker(&project, name, defaults) {
            return Outcome::failed(Value::Null, format!("worker `{name}`: {e:#}"));
        }
        if from_type {
            sink.system(format!("created worker `{name}` from the built-in type"));
        }
        let instance = ctx.run.state.lock().unwrap().worktree.clone().unwrap_or_default();
        let lock = projects.worker_lock(&project, name, &instance);
        let guard = match lock.clone().try_lock_owned() {
            Ok(g) => g,
            Err(_) => {
                sink.system(format!("waiting for worker `{name}` (busy in another node{})", if instance.is_empty() { String::new() } else { format!(", worktree `{instance}`") }));
                tokio::select! {
                    g = lock.lock_owned() => g,
                    _ = cancel.cancelled() => return Outcome::cancelled(),
                }
            }
        };
        // Re-read after waiting: the previous user may have advanced the session.
        let Some(w) = projects.get(&project).and_then(|p| p.workers.get(name).cloned()) else {
            return Outcome::failed(Value::Null, format!("worker `{name}` was removed"));
        };
        let resolved = match projects.get(&project) {
            Some(p) => crate::worker_types::resolve(&w, &p),
            None => return Outcome::failed(Value::Null, format!("project `{project}` was removed")),
        };
        if !resolved.role.trim().is_empty() {
            req.system_prompt = Some(worker_system_prompt(&resolved.role, req.system_prompt.take()));
        }
        req.model = req.model.take().or(resolved.model);
        req.permission_mode = req.permission_mode.take().or(resolved.permission_mode);
        if req.allowed_tools.is_empty() {
            req.allowed_tools = resolved.allowed_tools;
        }
        if req.disallowed_tools.is_empty() {
            req.disallowed_tools = resolved.disallowed_tools;
        }
        let inst = w.instances.get(&instance).cloned().unwrap_or_default();
        // Messages that arrived while the worker was away (human answers to its questions).
        if !inst.pending_messages.is_empty() {
            let key = instance.clone();
            let _ = projects.update_worker(&project, name, |w| {
                if let Some(i) = w.instances.get_mut(&key) {
                    i.pending_messages.clear();
                }
            });
            req.prompt = format!("Messages that arrived for you while you were away:\n{}\n\n---\n\n{}", inst.pending_messages.join("\n"), req.prompt);
        }
        if req.resume.is_none() {
            resumed_worker_session = inst.session_id.is_some();
            req.resume = inst.session_id.clone();
            req.prior_cost_usd = inst.session_cost_usd;
        }
        // Sessions are stored per directory: an instance always runs where it started.
        match &inst.cwd {
            Some(cwd) => req.cwd = PathBuf::from(cwd),
            None => {
                let cwd = req.cwd.display().to_string();
                let key = instance.clone();
                let _ = projects.update_worker(&project, name, |w| w.instances.entry(key).or_default().cwd = Some(cwd));
            }
        }
        req.session_name = Some(format!("forge worker {project}/{name}"));
        projects.set_worker_busy(&project, name, &instance, true);
        worker_guard = Some((guard, project, name.clone(), instance));
    }
    let release_worker = |session: Option<String>, cumulative_cost: Option<f64>| {
        if let Some((_, project, name, instance)) = &worker_guard {
            let projects = &ctx.inner.projects;
            // The worktree may have been removed meanwhile: don't resurrect its instance.
            let alive = instance.is_empty() || projects.worktree(project, instance).is_some();
            if alive {
                let _ = projects.update_worker(project, name, |w| {
                    let i = w.instances.entry(instance.clone()).or_default();
                    if session.is_some() {
                        i.session_id = session.clone();
                        if let Some(c) = cumulative_cost {
                            i.session_cost_usd = c;
                        }
                    }
                    i.last_used_at = Some(Utc::now());
                });
            }
            projects.set_worker_busy(project, name, instance, false);
        }
    };

    if !req.cwd.is_dir() {
        release_worker(None, None);
        return Outcome::failed(Value::Null, format!("agent cwd `{}` is not a directory", req.cwd.display()));
    }

    let _permit = acquire(&ctx.inner.agent_slots, &sink, "agent").await;
    if cancel.is_cancelled() {
        release_worker(None, None);
        return Outcome::cancelled();
    }

    sink.update_agent(|info| {
        info.runtime = runtime_name.clone();
        info.num_turns = 0;
        info.cost_usd = 0.0;
        info.worker = worker.clone();
        info.last_turn = worker.is_some().then(|| TurnStatus::running(Utc::now(), false));
    });
    if let Some((_, project, name, instance)) = &worker_guard {
        let started = Utc::now();
        let key = instance.clone();
        let _ = ctx.inner.projects.update_worker(project, name, |w| w.instances.entry(key).or_default().last_turn = Some(TurnStatus::running(started, false)));
    }
    ctx.inner.sessions.begin(&ctx.run.id, exec_id);
    // Every agent node can ask the human: its own MCP endpoint (loopback, per-execution
    // token) that exposes only `ask_human`.
    let mut investigator = false;
    if let Some(project) = ctx.run.project_id.clone() {
        investigator = ctx.inner.knowledge.is_investigator(&project, worker.as_deref());
        // Auto-recall: relevant notes of the knowledge base go into the system prompt.
        let text = req.prompt.clone();
        if let Some(found) = ctx.inner.knowledge.run(move |k| k.auto_recall(&project, &text)).await {
            req.system_prompt = Some(match req.system_prompt.take() {
                Some(s) if !s.trim().is_empty() => format!("{s}\n\n{}", found.block),
                _ => found.block.clone(),
            });
            let ids: Vec<&str> = found.ids.iter().map(|i| i.get(..8).unwrap_or(i)).collect();
            sink.system(format!("recalled {} knowledge note(s): {}", ids.len(), ids.join(", ")));
        }
    }
    let human_mcp = register_human_mcp(ctx, exec_id, &mut req, investigator, worker.is_some());
    let has_schema = req.output_schema.is_some();
    let mut attempt_req = req.clone();
    // Workers are held to ending their turns with end_turn (see docs/turns.md).
    let enforce = worker.is_some();
    let turn_sink = Arc::new(TurnSink { inner: sink.clone(), calls: AtomicU64::new(0), text: Mutex::new(String::new()) });
    let mut turn_ctx = TurnCtx { started_at: Some(Utc::now()), ..Default::default() };
    let mut final_turn: Option<TurnStatus> = None;
    // Cost of all attempts (reprompts) of this execution.
    let mut attempts_cost = 0.0f64;
    let result = loop {
        let (tx, rx) = mpsc::unbounded_channel();
        if let Some(c) = ctx.run.controls.lock().unwrap().get_mut(exec_id) {
            c.input = Some(tx);
        }
        let result = runtime.run(attempt_req.clone(), AgentIo { sink: turn_sink.clone(), input: rx, cancel: cancel.clone() }).await;
        if let Some(c) = ctx.run.controls.lock().unwrap().get_mut(exec_id) {
            c.input = None;
        }
        if let Ok(r) = &result {
            attempts_cost += r.cost_usd;
        }
        match &result {
            Err(AgentError::Failed(msg)) if resumed_worker_session && is_missing_session_error(msg) => {
                // The worker's stored session is gone (e.g. Claude data cleared):
                // start it fresh rather than failing the node.
                sink.system("the worker's previous session no longer exists; starting a fresh session");
                resumed_worker_session = false;
                attempt_req.resume = None;
                continue;
            }
            Ok(r) if enforce && !r.is_error => {
                turn_ctx.end = ctx.inner.sessions.take_end(&ctx.run.id, exec_id);
                turn_ctx.tool_calls = turn_sink.calls.swap(0, Ordering::SeqCst) as u32;
                turn_ctx.last_text = std::mem::take(&mut *turn_sink.text.lock().unwrap());
                turn_ctx.structured_ok = has_schema
                    && matches!(r.structured_output.clone().or_else(|| r.result.as_deref().and_then(|t| serde_json::from_str::<Value>(t.trim()).ok())), Some(Value::Object(_)));
                match turn_ctx.decide() {
                    Verdict::Final(t) => {
                        final_turn = Some(t);
                        break result;
                    }
                    Verdict::Reprompt => {
                        turn_ctx.retries += 1;
                        sink.system(format!("the worker ended its turn without end_turn; reminding it ({}/{})", turn_ctx.retries, MAX_RETRIES));
                        // Same session, same node.
                        attempt_req.resume = r.session_id.clone().or(attempt_req.resume.clone());
                        attempt_req.prompt = crate::turn::REPROMPT.to_string();
                        attempt_req.images = Vec::new();
                        attempt_req.fork = false;
                        attempt_req.prior_cost_usd = r.cumulative_cost_usd;
                        resumed_worker_session = false;
                        continue;
                    }
                }
            }
            _ => break result,
        }
    };
    let final_turn = match (final_turn, &result) {
        (Some(t), _) => Some(t),
        (None, _) if enforce => {
            let why = match &result {
                Err(AgentError::Cancelled) => "stopped before it finished".to_string(),
                Err(AgentError::Failed(m)) => m.clone(),
                Ok(r) => format!("ended with `{}`", r.subtype),
            };
            Some(TurnStatus::finished(if matches!(result, Err(AgentError::Cancelled)) { TurnState::Interrupted } else { TurnState::Unfinished }, why, turn_ctx.started_at.unwrap_or_else(Utc::now), turn_ctx.retries, false))
        }
        _ => None,
    };
    if let Some(t) = &final_turn {
        sink.update_agent(|info| info.last_turn = Some(t.clone()));
        if let Some((_, project, name, instance)) = &worker_guard {
            let key = instance.clone();
            let t = t.clone();
            let _ = ctx.inner.projects.update_worker(project, name, |w| w.instances.entry(key).or_default().last_turn = Some(t));
        }
    }
    ctx.inner.sessions.end(&ctx.run.id, exec_id);
    release_worker(result.as_ref().ok().and_then(|r| r.session_id.clone()), result.as_ref().ok().map(|r| r.cumulative_cost_usd));
    drop(worker_guard);
    if let Some(path) = human_mcp {
        let _ = std::fs::remove_file(path);
    }
    // A blocked ask_human can't outlive the session that asked it.
    let scope = questions::scope_key(ctx.run.project_id.as_deref(), Some(&ctx.run.id));
    ctx.inner.questions.cancel_exec(&scope, exec_id);

    match result {
        Err(AgentError::Cancelled) => Outcome::cancelled(),
        Err(AgentError::Failed(msg)) => Outcome::failed(Value::Null, msg),
        Ok(r) => {
            let mut outputs = Map::new();
            outputs.insert("result".into(), r.result.clone().map(Value::String).unwrap_or(Value::Null));
            outputs.insert("session_id".into(), r.session_id.clone().map(Value::String).unwrap_or(Value::Null));
            outputs.insert("cost_usd".into(), json!(attempts_cost));
            let structured = r.structured_output.clone().or_else(|| {
                // Fall back to parsing the final text as JSON.
                has_schema.then(|| r.result.as_deref().and_then(|t| serde_json::from_str::<Value>(t.trim()).ok())).flatten()
            });
            if let Some(Value::Object(m)) = &structured {
                for o in declared {
                    if let Some(v) = m.get(&o.name) {
                        outputs.insert(o.name.clone(), v.clone());
                    }
                }
            }
            let outputs = Value::Object(outputs);
            if r.is_error {
                return Outcome::failed(outputs, format!("agent ended with `{}`: {}", r.subtype, r.result.unwrap_or_default()));
            }
            if has_schema && !matches!(structured, Some(Value::Object(_))) {
                return Outcome::failed(outputs, "agent did not return the structured output");
            }
            Outcome::ok(outputs)
        }
    }
}

impl AgentSink for TurnSink {
    fn log(&self, body: LogBody) {
        match &body {
            LogBody::ToolUse { name, .. } if !name.ends_with("end_turn") => {
                self.calls.fetch_add(1, Ordering::SeqCst);
            }
            LogBody::AgentText { text } => *self.text.lock().unwrap() = text.clone(),
            _ => {}
        }
        self.inner.log(body);
    }
    fn raw(&self, line: &str) {
        self.inner.raw(line)
    }
    fn update_agent_with(&self, f: &mut dyn FnMut(&mut AgentInfo)) {
        AgentSink::update_agent_with(&self.inner, f)
    }
}

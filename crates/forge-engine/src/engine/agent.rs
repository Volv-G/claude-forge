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

/// Counts the tool calls and keeps the last text of an agent session (for turn enforcement) while passing everything on.
pub(super) struct TurnSink {
    pub(super) inner: ExecSink,
    pub(super) calls: AtomicU64,
    pub(super) text: Mutex<String>,
    /// Denied tool calls and successful edits (the denial guard).
    pub(super) tracker: Mutex<crate::runtime::DenialTracker>,
}

/// A permanent worker held by one agent node: its lock, its busy flag and the place where its
/// session is kept. Dropping the lease records the session and cost (when set), clears the busy
/// flag and frees the lock, on every way out of the node.
pub(super) struct WorkerLease {
    projects: Arc<ProjectStore>,
    project: String,
    name: String,
    /// A worktree id or `""` for the main workspace.
    instance: String,
    /// Whether the node resumes the worker's stored session (which may no longer exist).
    pub(super) resumed: bool,
    /// The model and effort this node runs with and where they came from.
    pub(super) models: crate::types::models::ModelResolution,
    /// What to store when the lease ends: the session id and the cumulative cost of the session.
    session: Option<String>,
    cost: Option<f64>,
    /// Freed after the release below (fields drop after `drop`).
    lock: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl WorkerLease {
    /// Look the worker up (creating it from a built-in type of that name), wait for its lock,
    /// apply its defaults to `req`, resume its session and mark it busy. The error is the node's
    /// outcome when that is not possible.
    async fn acquire(ctx: &RunCtx, sink: &ExecSink, cancel: &CancellationToken, a: &AgentImpl, name: &str, req: &mut AgentRequest) -> Result<WorkerLease, Outcome> {
        let name = name.to_string();
        let Some(project) = ctx.run.project_id.clone() else {
            return Err(Outcome::failed(Value::Null, format!("node uses role `{name}` but the run has no project")));
        };
        let projects = ctx.projects.clone();
        // A missing worker named like a built-in type is created from it (linked, template defaults;
        // the node's own system_prompt, model and tools still apply to this node by the precedence below).
        let defaults = if crate::worker_types::worker_type(&name).is_some() {
            WorkerDefaults { worker_type: Some(name.clone()), ..Default::default() }
        } else {
            WorkerDefaults {
                kind: None,
                worker_type: None,
                role: a.system_prompt.clone().unwrap_or_default(),
                model: a.model.clone(),
                effort: a.effort.clone(),
                permission_mode: a.permission_mode.clone(),
                allowed_tools: a.allowed_tools.clone(),
                disallowed_tools: a.disallowed_tools.clone(),
            }
        };
        let from_type = defaults.worker_type.is_some() && !projects.get(&project).is_some_and(|p| p.workers.contains_key(&name));
        if let Err(e) = projects.ensure_worker(&project, &name, defaults) {
            return Err(Outcome::failed(Value::Null, format!("role `{name}`: {e:#}")));
        }
        if from_type {
            sink.system(format!("created role `{name}` from the built-in type"));
        }
        let instance = ctx.worktree.clone();
        let lock = projects.worker_lock(&project, &name, &instance);
        let guard = match lock.clone().try_lock_owned() {
            Ok(g) => g,
            Err(_) => {
                sink.system(format!("waiting for the worker of role `{name}` (busy in another node{})", if instance.is_empty() { String::new() } else { format!(", worktree `{instance}`") }));
                let since = std::time::Instant::now();
                let g = tokio::select! {
                    g = lock.lock_owned() => g,
                    _ = cancel.cancelled() => return Err(Outcome::cancelled()),
                };
                sink.add_wait(crate::model::WaitKind::WorkerLock, since);
                g
            }
        };
        // Re-read after waiting: the previous user may have advanced the session.
        let Some(w) = projects.get(&project).and_then(|p| p.workers.get(&name).cloned()) else {
            return Err(Outcome::failed(Value::Null, format!("role `{name}` was removed")));
        };
        let resolved = match projects.get(&project) {
            Some(p) => crate::worker_types::resolve(&w, &p),
            None => return Err(Outcome::failed(Value::Null, format!("project `{project}` was removed"))),
        };
        if !resolved.role.trim().is_empty() {
            req.system_prompt = Some(worker_system_prompt(&resolved.role, req.system_prompt.take()));
        }
        let models = match projects.get(&project) {
            Some(p) => crate::worker_types::model_of(&w, &p, req.model.as_deref(), req.effort.as_deref()),
            None => return Err(Outcome::failed(Value::Null, format!("project `{project}` was removed"))),
        };
        req.model = models.model.clone();
        req.effort = models.effort.clone();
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
            let _ = projects.update_worker(&project, &name, |w| {
                if let Some(i) = w.instances.get_mut(&key) {
                    i.pending_messages.clear();
                }
            });
            req.prompt = format!("Messages that arrived for you while you were away:\n{}\n\n---\n\n{}", inst.pending_messages.join("\n"), req.prompt);
        }
        let mut resumed = false;
        if req.resume.is_none() {
            resumed = inst.session_id.is_some();
            req.resume = inst.session_id.clone();
            req.prior_cost_usd = inst.session_cost_usd;
        }
        // Sessions are stored per directory: an instance always runs where it started.
        match &inst.cwd {
            Some(cwd) => req.cwd = PathBuf::from(cwd),
            None => {
                let cwd = req.cwd.display().to_string();
                let key = instance.clone();
                let _ = projects.update_worker(&project, &name, |w| w.instances.entry(key).or_default().cwd = Some(cwd));
            }
        }
        req.session_name = Some(format!("forge worker {project}/{name}"));
        projects.set_worker_busy(&project, &name, &instance, true);
        Ok(WorkerLease { projects, project, name, instance, resumed, models, session: None, cost: None, lock: Some(guard) })
    }

    /// Store the last turn of this execution on the worker's instance.
    fn record_turn(&self, turn: &TurnStatus) {
        let key = self.instance.clone();
        let t = turn.clone();
        let _ = self.projects.update_worker(&self.project, &self.name, |w| w.instances.entry(key).or_default().last_turn = Some(t));
    }
}

impl Drop for WorkerLease {
    fn drop(&mut self) {
        // The worktree may have been removed meanwhile: don't resurrect its instance.
        let alive = self.instance.is_empty() || self.projects.worktree(&self.project, &self.instance).is_some();
        if alive {
            let (session, cost, instance) = (self.session.clone(), self.cost, self.instance.clone());
            let _ = self.projects.update_worker(&self.project, &self.name, |w| {
                let i = w.instances.entry(instance).or_default();
                if session.is_some() {
                    i.session_id = session;
                    if let Some(c) = cost {
                        i.session_cost_usd = c;
                    }
                }
                i.last_used_at = Some(Utc::now());
            });
        }
        self.projects.set_worker_busy(&self.project, &self.name, &self.instance, false);
        self.lock.take();
    }
}

/// Give `req` the defaults of the built-in optimizer type (the node's own settings still win).
fn apply_builtin_optimizer(req: &mut AgentRequest) {
    let Some(t) = crate::worker_types::worker_type(crate::engine::OPTIMIZER_ROLE) else { return };
    req.system_prompt = Some(worker_system_prompt(t.role, req.system_prompt.take()));
    req.model = req.model.take().or(t.model.map(str::to_string));
    req.permission_mode = req.permission_mode.take().or(t.permission_mode.map(str::to_string));
    if req.allowed_tools.is_empty() {
        req.allowed_tools = t.allowed_tools.iter().map(|s| s.to_string()).collect();
    }
    if req.disallowed_tools.is_empty() {
        req.disallowed_tools = t.disallowed_tools.iter().map(|s| s.to_string()).collect();
    }
}

/// The running session of an agent node. Dropping it ends the session on every way out,
/// even a panic: the token is revoked and the recorded `end_turn` cleared, the worker lease (if
/// any) released, the MCP config file deleted and the questions the node still asks cancelled.
pub(super) struct AgentSession {
    sessions: Arc<ExecSessions>,
    questions: Arc<QuestionStore>,
    run_id: String,
    exec_id: String,
    project_id: Option<String>,
    lease: Option<WorkerLease>,
    mcp_config: Option<PathBuf>,
    apps: Arc<crate::app_instances::AppInstances>,
}

impl AgentSession {
    fn begin(ctx: &RunCtx, exec_id: &str, lease: Option<WorkerLease>) -> AgentSession {
        ctx.sessions.begin(&ctx.run.id, exec_id);
        AgentSession { sessions: ctx.sessions.clone(), questions: ctx.questions.clone(), run_id: ctx.run.id.clone(), exec_id: exec_id.to_string(), project_id: ctx.run.project_id.clone(), lease, mcp_config: None, apps: ctx.apps.clone() }
    }

    /// The session and cost to store on the worker when the session ends.
    fn record_result(&mut self, session: Option<String>, cost: Option<f64>) {
        if let Some(l) = &mut self.lease {
            l.session = session;
            l.cost = cost;
        }
    }
}

impl Drop for AgentSession {
    fn drop(&mut self) {
        self.sessions.end(&self.run_id, &self.exec_id);
        drop(self.lease.take());
        if let Some(path) = self.mcp_config.take() {
            let _ = std::fs::remove_file(path);
        }
        // A blocked ask_human can't outlive the session that asked it.
        let scope = questions::scope_key(self.project_id.as_deref(), Some(&self.run_id));
        self.questions.cancel_exec(&scope, &self.exec_id);
        // App instances the agent started end with its turn.
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let (apps, run, exec) = (self.apps.clone(), self.run_id.clone(), self.exec_id.clone());
            rt.spawn(async move {
                let mine = |o: &crate::app_instances::Owner| matches!(o, crate::app_instances::Owner::Exec { run_id, exec_id } if *run_id == run && *exec_id == exec);
                apps.stop_owned(mine, "the agent's turn ended").await;
            });
        }
    }
}

/// The request of an agent node from its spec and the template scope, and the worker it names.
fn build_request(ctx: &RunCtx, exec_id: &str, a: &AgentImpl, declared: &[OutputSpec], scope: &Value) -> Result<(AgentRequest, Option<String>), String> {
    let render = |s: &str| render_str(s, scope).map_err(|e| e.to_string());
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
            // The project's attachments folder, so files from answers can be opened (also later in the session).
            add_dirs: ctx.run.project_id.as_deref().and_then(|p| ctx.questions.attachments().ensure_dir(p)).into_iter().collect(),
        })
    })()?;
    let worker = render_opt(&a.worker)?;
    Ok((req, worker))
}

/// Auto-recall: relevant notes of the knowledge base go into the system prompt. Returns
/// whether the worker is an investigator (it gets the knowledge write tools).
async fn enrich_with_knowledge(ctx: &RunCtx, sink: &ExecSink, req: &mut AgentRequest, worker: Option<&str>) -> bool {
    let mut investigator = false;
    if let Some(project) = ctx.run.project_id.clone() {
        investigator = ctx.knowledge.is_investigator(&project, worker);
        let text = req.prompt.clone();
        if let Some(found) = ctx.knowledge.run(move |k| k.auto_recall(&project, &text)).await {
            req.system_prompt = Some(match req.system_prompt.take() {
                Some(s) if !s.trim().is_empty() => format!("{s}\n\n{}", found.block),
                _ => found.block.clone(),
            });
            let ids: Vec<&str> = found.ids.iter().map(|i| i.get(..8).unwrap_or(i)).collect();
            sink.system(format!("recalled {} knowledge note(s): {}", ids.len(), ids.join(", ")));
        }
    }
    investigator
}


/// Shows a wait for the usage hold on the execution: `usage_wait`, a log line, the park check and,
/// when it ends, a `UsageLimit` wait (docs/design/usage-limits.md section 6.1).
struct HoldWait<'a> {
    ctx: &'a RunCtx,
    sink: &'a ExecSink,
    /// When the wait began (an earlier one of a resumed execution keeps its start).
    since: Option<(std::time::Instant, chrono::DateTime<Utc>)>,
    earlier: Option<chrono::DateTime<Utc>>,
    /// The session to resume after the wait (an attempt the limit interrupted).
    session: Option<(String, f64)>,
}

impl<'a> HoldWait<'a> {
    /// `session`: the session to show; without one, a wait the execution already shows (a resumed
    /// execution) keeps its session, so a second restart still resumes it.
    fn new(ctx: &'a RunCtx, sink: &'a ExecSink, session: Option<(String, f64)>) -> Self {
        let existing = ctx.run.state.lock().unwrap().executions.get(sink.exec_id()).and_then(|e| e.usage_wait.clone());
        let earlier = existing.as_ref().map(|w| w.since);
        let session = session.or_else(|| existing.and_then(|w| w.session_id.map(|s| (s, w.cumulative_cost_usd))));
        HoldWait { ctx, sink, since: None, earlier, session }
    }

    fn on_wait(&mut self, h: &crate::usage_hold::Hold) {
        let first = self.since.is_none();
        let since = *self.since.get_or_insert_with(|| (std::time::Instant::now(), self.earlier.unwrap_or_else(Utc::now)));
        let wait = crate::model::UsageWait {
            since: since.1,
            until: h.until,
            session_id: self.session.as_ref().map(|s| s.0.clone()),
            cumulative_cost_usd: self.session.as_ref().map(|s| s.1).unwrap_or(0.0),
        };
        let changed = self
            .ctx
            .run
            .update_exec_with(self.sink.exec_id(), |e| {
                let changed = e.usage_wait.as_ref() != Some(&wait);
                e.usage_wait = Some(wait);
                changed
            })
            .unwrap_or(false);
        if first {
            self.sink.system(format!("waiting for the Claude usage limit to reset (until {})", h.until.format("%Y-%m-%d %H:%M UTC")));
        }
        if changed {
            usage_wait_changed(self.ctx);
        }
    }

    fn end(self) {
        if let Some((instant, _)) = self.since {
            self.sink.add_wait(crate::model::WaitKind::UsageLimit, instant);
            self.ctx.run.update_exec(self.sink.exec_id(), |e| e.usage_wait = None);
            usage_wait_changed(self.ctx);
        }
    }
}

/// An execution started or stopped waiting for the hold: the run may be parked (or not any more),
/// a timeout recomputes its deadline, and the summary's `usage_held` changes.
fn usage_wait_changed(ctx: &RunCtx) {
    ctx.park_check.notify_one();
    ctx.usage_changed.send_modify(|v| *v += 1);
    ctx.run.update_run(|_| {});
}

/// Wait while the hold is in force, before the node takes its worker lease or a slot. Err: cancelled.
async fn wait_not_held(ctx: &RunCtx, sink: &ExecSink, cancel: &CancellationToken) -> Result<(), ()> {
    let mut w = HoldWait::new(ctx, sink, None);
    let r = ctx.usage_hold.wait_not_held(crate::usage_hold::Waiter::AgentNode, cancel, |h| w.on_wait(h)).await;
    w.end();
    r.map_err(|_| ())
}
/// What the attempts of one agent execution amount to.
struct Attempts {
    /// Denied tool calls and successful edits over all attempts.
    tracker: crate::runtime::DenialTracker,
    result: Result<crate::runtime::AgentResult, AgentError>,
    /// How the turn ended, for workers (they are held to ending their turns with end_turn).
    final_turn: Option<TurnStatus>,
    /// Cost of all attempts (reprompts).
    cost: f64,
    /// The last session a usage limit interrupted, with its running total: kept on the worker
    /// even if the node then ends without a result (e.g. cancelled while it waits).
    limited_session: Option<(Option<String>, f64)>,
}

/// The worker side of the shared attempt loop ([`crate::turn::drive`]): the request of the next
/// attempt, the sink that counts tool calls, the cost of all attempts.
struct WorkerTurn<'a> {
    ctx: &'a RunCtx,
    exec_id: &'a str,
    sink: &'a ExecSink,
    runtime: &'a Arc<dyn AgentRuntime>,
    cancel: &'a CancellationToken,
    req: AgentRequest,
    enforce: bool,
    has_schema: bool,
    resumed_worker_session: bool,
    turn_sink: Arc<TurnSink>,
    turn_ctx: TurnCtx,
    /// Cost of all attempts (reprompts) of this execution.
    cost: f64,
    /// The last attempt's result.
    result: Option<Result<crate::runtime::AgentResult, AgentError>>,
    /// The session runs under the Claude account: it waits for the usage hold.
    gated: bool,
    /// The hold's gate kept for the next attempt (a probe handed back after `MissingSession`).
    gate: Option<crate::usage_hold::Gate>,
    /// The node's prompt (what a resumed session is reminded of).
    task_prompt: String,
    /// The prompt of the current step of the turn (the node's prompt, then a reminder): sent again
    /// when a limit stopped the session before it could answer.
    base_prompt: String,
    /// The last attempt was interrupted by a usage limit: the wait shows the session to resume.
    interrupted: bool,
    limited_session: Option<(Option<String>, f64)>,
}

impl WorkerTurn<'_> {
    fn hit_by(&self) -> crate::usage_hold::HitBy {
        crate::usage_hold::HitBy { project: self.ctx.run.project_id.clone(), run_id: Some(self.ctx.run.id.clone()), exec_id: Some(self.exec_id.to_string()), chat: None }
    }

    /// A usage limit stopped the session: resume it after the hold (same session, the resume
    /// prompt), without counting a reminder (docs/design/usage-limits.md section 6.1).
    fn on_usage_limit(&mut self, limit: &crate::types::usage_limit::UsageLimit, partial: Option<&crate::runtime::AgentResult>) {
        let calls = self.turn_sink.calls.swap(0, Ordering::SeqCst);
        let text = std::mem::take(&mut *self.turn_sink.text.lock().unwrap());
        let progressed = calls > 0 || !text.trim().is_empty();
        if let Some(p) = partial {
            self.cost += p.cost_usd;
            if p.session_id.is_some() {
                self.req.resume = p.session_id.clone();
            }
            self.req.prior_cost_usd = p.cumulative_cost_usd;
            self.limited_session = Some((p.session_id.clone(), p.cumulative_cost_usd));
        }
        self.sink.system(format!("{}; the node waits and then resumes its session", limit.log_line()));
        let original = if progressed { &self.task_prompt } else { &self.base_prompt };
        self.req.prompt = crate::turn::usage_resume_prompt(original, &[], progressed, Utc::now());
        if progressed {
            self.req.images = Vec::new();
        }
        self.req.fork = false;
        // A session that no longer exists falls back to a fresh one (the path below).
        self.resumed_worker_session = self.req.resume.is_some();
        self.interrupted = true;
    }
}

impl crate::turn::TurnHost for WorkerTurn<'_> {
    async fn attempt(&mut self) -> crate::turn::Step {
        use crate::turn::Step;
        let (ctx, exec_id) = (self.ctx, self.exec_id);
        if self.gated && self.gate.is_none() {
            // Right before the session, holding everything it needs: wait for the hold (and maybe probe).
            let session = if self.interrupted { self.req.resume.clone().map(|s| (s, self.req.prior_cost_usd)) } else { None };
            let mut w = HoldWait::new(ctx, self.sink, session);
            let gate = ctx.usage_hold.wait_clear(crate::usage_hold::Waiter::AgentNode, self.cancel, |h| w.on_wait(h)).await;
            w.end();
            match gate {
                Ok(g) => self.gate = Some(g),
                Err(_) => {
                    self.result = Some(Err(AgentError::Cancelled));
                    return Step::Stop;
                }
            }
        }
        self.interrupted = false;
        let (tx, rx) = mpsc::unbounded_channel();
        if let Some(c) = ctx.run.controls.lock().unwrap().get_mut(exec_id) {
            c.input = Some(tx);
        }
        let result = self.runtime.run(self.req.clone(), AgentIo { sink: self.turn_sink.clone(), input: rx, cancel: self.cancel.clone() }).await;
        if let Some(c) = ctx.run.controls.lock().unwrap().get_mut(exec_id) {
            c.input = None;
        }
        if let Some(gate) = self.gate.take() {
            self.gate = ctx.usage_hold.report(gate, &result, self.hit_by());
        }
        if let Ok(r) = &result {
            self.cost += r.cost_usd;
        }
        let step = match &result {
            Err(AgentError::UsageLimit { limit, partial }) if self.gated => {
                self.on_usage_limit(limit, partial.as_deref());
                Step::Restart
            }
            Err(AgentError::MissingSession(_)) if self.resumed_worker_session => {
                // The worker's stored session is gone (e.g. Claude data cleared):
                // start it fresh rather than failing the node.
                self.sink.system("the worker's previous session no longer exists; starting a fresh session");
                self.resumed_worker_session = false;
                self.req.resume = None;
                Step::Restart
            }
            Ok(r) if self.enforce && !r.is_error => {
                let turn_ctx = &mut self.turn_ctx;
                turn_ctx.end = ctx.sessions.take_end(&ctx.run.id, exec_id);
                turn_ctx.tool_calls = self.turn_sink.calls.swap(0, Ordering::SeqCst) as u32;
                turn_ctx.last_text = std::mem::take(&mut *self.turn_sink.text.lock().unwrap());
                turn_ctx.structured_ok = self.has_schema
                    && matches!(r.structured_output.clone().or_else(|| r.result.as_deref().and_then(|t| serde_json::from_str::<Value>(t.trim()).ok())), Some(Value::Object(_)));
                Step::Verdict(turn_ctx.decide())
            }
            _ => Step::Stop,
        };
        self.result = Some(result);
        step
    }

    fn reprompt(&mut self) {
        self.turn_ctx.retries += 1;
        self.sink.system(format!("the worker ended its turn without end_turn; reminding it ({}/{})", self.turn_ctx.retries, MAX_RETRIES));
        // Same session, same node.
        let (session_id, cumulative) = match &self.result {
            Some(Ok(r)) => (r.session_id.clone(), r.cumulative_cost_usd),
            _ => (None, 0.0),
        };
        self.req.resume = session_id.or(self.req.resume.clone());
        self.req.prompt = crate::turn::REPROMPT.to_string();
        self.base_prompt = crate::turn::REPROMPT.to_string();
        self.req.images = Vec::new();
        self.req.fork = false;
        self.req.prior_cost_usd = cumulative;
        self.resumed_worker_session = false;
    }
}

/// Run the agent; a worker that ends its turn without end_turn is reminded, up to the retry cap.
#[allow(clippy::too_many_arguments)]
async fn run_with_turn_enforcement(ctx: &RunCtx, exec_id: &str, sink: &ExecSink, runtime: &Arc<dyn AgentRuntime>, attempt_req: AgentRequest, cancel: &CancellationToken, enforce: bool, has_schema: bool, resumed_worker_session: bool, gated: bool, task_prompt: String, interrupted: bool) -> Attempts {
    let turn_sink = Arc::new(TurnSink { inner: sink.clone(), calls: AtomicU64::new(0), text: Mutex::new(String::new()), tracker: Mutex::new(Default::default()) });
    let base_prompt = attempt_req.prompt.clone();
    let mut host = WorkerTurn {
        ctx,
        exec_id,
        sink,
        runtime,
        cancel,
        req: attempt_req,
        enforce,
        has_schema,
        resumed_worker_session,
        turn_sink,
        turn_ctx: TurnCtx { started_at: Some(Utc::now()), ..Default::default() },
        cost: 0.0,
        result: None,
        gated,
        gate: None,
        task_prompt,
        base_prompt,
        interrupted,
        limited_session: None,
    };
    let final_turn = match crate::turn::drive(&mut host).await {
        crate::turn::Driven::Final(t) => Some(t),
        crate::turn::Driven::Stopped => None,
    };
    let WorkerTurn { turn_ctx, cost, result, limited_session, turn_sink, .. } = host;
    let tracker = std::mem::take(&mut *turn_sink.tracker.lock().unwrap());
    let result = result.expect("the driver ran at least one attempt");
    let final_turn = match (final_turn, &result) {
        (Some(t), _) => Some(t),
        (None, _) if enforce => {
            let why = match &result {
                Err(AgentError::Cancelled) => "stopped before it finished".to_string(),
                Err(e @ (AgentError::Failed(_) | AgentError::MissingSession(_) | AgentError::UsageLimit { .. })) => e.message(),
                Ok(r) => format!("ended with `{}`", r.subtype),
            };
            Some(TurnStatus::finished(if matches!(result, Err(AgentError::Cancelled)) { TurnState::Interrupted } else { TurnState::Unfinished }, why, turn_ctx.started_at.unwrap_or_else(Utc::now), turn_ctx.retries, false))
        }
        _ => None,
    };
    Attempts { result, final_turn, cost, limited_session, tracker }
}

/// The node's outcome from how its attempts ended.
fn map_result(result: Result<crate::runtime::AgentResult, AgentError>, attempts_cost: f64, has_schema: bool, declared: &[OutputSpec]) -> Outcome {
    match result {
        Err(AgentError::Cancelled) => Outcome::cancelled(),
        Err(e @ (AgentError::Failed(_) | AgentError::MissingSession(_) | AgentError::UsageLimit { .. })) => Outcome::failed(Value::Null, e.message()),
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

pub(super) async fn run_agent(ctx: &RunCtx, exec_id: &str, a: &AgentImpl, declared: &[OutputSpec], scope: Value, cancel: CancellationToken, resume: bool) -> Outcome {
    let sink = ctx.sink(exec_id);
    let runtime_name = a.runtime.clone().unwrap_or_else(|| crate::runtime::DEFAULT_RUNTIME.into());
    let Some(runtime) = ctx.runtimes.read().unwrap().get(&runtime_name).cloned() else {
        return Outcome::failed(Value::Null, format!("agent runtime `{runtime_name}` is not available (is the Claude Code CLI installed?)"));
    };
    let (mut req, worker) = match build_request(ctx, exec_id, a, declared, &scope) {
        Ok(r) => r,
        Err(e) => return Outcome::failed(Value::Null, e),
    };

    // Resumed after a restart while it waited for the hold (docs/design/usage-limits.md section 6.4):
    // with a session, it resumes the session the limit interrupted; without one, it is a plain re-run.
    let resumed_wait = if resume { ctx.run.state.lock().unwrap().executions.get(exec_id).and_then(|e| e.usage_wait.clone()) } else { None };
    let mut task_prompt = None;
    let interrupted = match resumed_wait.and_then(|w| w.session_id.clone().map(|s| (s, w.cumulative_cost_usd, w.since))) {
        Some((sid, total, since)) => {
            task_prompt = Some(req.prompt.clone());
            req.prompt = crate::turn::usage_resume_prompt(&req.prompt, &[], true, since);
            req.resume = Some(sid);
            req.prior_cost_usd = total;
            req.fork = false;
            true
        }
        None => false,
    };

    // Sessions under the Claude account wait for the usage hold (docs/design/usage-limits.md
    // section 6.1): the runtime key decides, not the runtime's name.
    let gated = runtime_name == crate::runtime::DEFAULT_RUNTIME;
    if gated && wait_not_held(ctx, &sink, &cancel).await.is_err() {
        return Outcome::cancelled();
    }

    // Permanent worker: its definition supplies defaults, its session is resumed,
    // and only one node can use it at a time.
    // The all-projects analysis has no project to keep a role in: its analyst is the built-in optimizer type, used
    // as it is, without a stored role or session.
    let all_analyst = worker.as_deref() == Some(crate::engine::OPTIMIZER_ROLE) && ctx.run.project_id.is_none() && ctx.run.state.lock().unwrap().insights_scope == Some(crate::model::InsightsScope::All);
    let lease = match &worker {
        Some(_) if all_analyst => {
            apply_builtin_optimizer(&mut req);
            None
        }
        Some(name) => match WorkerLease::acquire(ctx, &sink, &cancel, a, name, &mut req).await {
            Ok(l) => Some(l),
            Err(outcome) => return outcome,
        },
        None => None,
    };

    if !req.cwd.is_dir() {
        drop(lease);
        return Outcome::failed(Value::Null, format!("agent cwd `{}` is not a directory", req.cwd.display()));
    }

    let mut models = lease.as_ref().map(|l| l.models.clone()).unwrap_or_else(|| {
        let source = if req.model.is_some() { crate::types::models::ModelSource::Node } else { crate::types::models::ModelSource::Default };
        crate::types::models::ModelResolution { model: req.model.clone(), effort: req.effort.clone(), configured_effort: req.effort.clone(), source, effort_dropped: false, auto: req.model.as_deref() == Some(crate::types::models::AUTO_MODEL) }
    });
    // A model of `auto` asks the advisor (shadow mode never waits; `auto` mode waits up to its timeout).
    let mut advice: Option<(String, String)> = None;
    if models.auto {
        let (m, a) = super::advice::advise_model(ctx, exec_id, worker.as_deref(), &mut req, models, lease.as_ref().is_some_and(|l| l.resumed)).await;
        models = m;
        advice = a;
    }
    let _permit = acquire(&ctx.slots.agent, &sink, "agent").await;
    if cancel.is_cancelled() {
        drop(lease);
        return Outcome::cancelled();
    }

    sink.update_agent(|info| {
        info.effort = models.effort.clone();
        info.effort_dropped = models.effort_dropped;
        info.model_source = Some(models.source);
        info.advice_id = advice.as_ref().map(|(id, _)| id.clone());
        info.runtime = runtime_name.clone();
        if !resume {
            info.num_turns = 0;
            info.cost_usd = 0.0;
        }
        info.worker = worker.clone();
        info.last_turn = worker.is_some().then(|| TurnStatus::running(Utc::now(), false));
    });
    if let Some(l) = &lease {
        l.record_turn(&TurnStatus::running(Utc::now(), false));
    }
    let mut session = AgentSession::begin(ctx, exec_id, lease);
    // Every agent node can ask the human: its own MCP endpoint (loopback, per-execution
    // token) that exposes only `ask_human`.
    let investigator = enrich_with_knowledge(ctx, &sink, &mut req, worker.as_deref()).await;
    let optimizer = all_analyst || ctx.run.project_id.as_deref().zip(worker.as_deref()).is_some_and(|(p, w)| ctx.projects.get(p).is_some_and(|p| p.workers.get(w).is_some_and(|w| w.kind.as_deref() == Some(crate::types::knowledge::KIND_OPTIMIZER))));
    session.mcp_config = register_human_mcp(ctx, exec_id, &mut req, investigator, optimizer, worker.is_some());
    let has_schema = req.output_schema.is_some();
    // Workers are held to ending their turns with end_turn (see docs/turns.md).
    let enforce = worker.is_some();
    // A resumed session that no longer exists starts fresh.
    let resumed = session.lease.as_ref().is_some_and(|l| l.resumed) || interrupted;
    let task_prompt = task_prompt.unwrap_or_else(|| req.prompt.clone());
    let (guard_cwd, guard_prompt) = (req.cwd.clone(), task_prompt.clone());
    let guard_kind = guard_kind_of(ctx, worker.as_deref());
    let git_before = if guard_kind == GuardKind::Other { None } else { git_snapshot(&guard_cwd).await };
    let Attempts { result, final_turn, cost, limited_session, mut tracker } = run_with_turn_enforcement(ctx, exec_id, &sink, &runtime, req, &cancel, enforce, has_schema, resumed, gated, task_prompt, interrupted).await;
    if let Some((id, key)) = &advice {
        let retries = final_turn.as_ref().map(|t| t.retries).unwrap_or(0);
        ctx.advisor.outcome(key, id, result.as_ref().is_ok_and(|r| !r.is_error), retries, cost);
    }
    if let Some(t) = &final_turn {
        sink.update_agent(|info| info.last_turn = Some(t.clone()));
        if let Some(l) = &session.lease {
            l.record_turn(t);
        }
    }
    // The session to keep on the worker: the result's, else one a usage limit interrupted.
    let (sid, total) = match (&result, limited_session) {
        (Ok(r), _) => (r.session_id.clone(), Some(r.cumulative_cost_usd)),
        (Err(_), Some((sid, total))) => (sid, Some(total)),
        (Err(_), None) => (None, None),
    };
    session.record_result(sid, total);
    drop(session);
    let after = if guard_kind == GuardKind::Other { None } else { git_snapshot(&guard_cwd).await };
    if let Ok(r) = &result {
        tracker.add_reported(&r.permission_denials);
    }
    let guard = match &result {
        Ok(r) if !r.is_error => guard_verdict(&tracker, guard_kind, &git_before, &after, &guard_prompt),
        _ => Guard::default(),
    };
    if !tracker.denials.is_empty() || guard.warning.is_some() {
        let (denied, warning) = (tracker.denials.clone(), guard.warning.clone());
        let rules = tracker.rules.clone();
        sink.update_agent(|info| {
            info.denied_tools = denied.clone();
            info.denied_rules = rules.clone();
            info.warnings = warning.clone().into_iter().collect();
        });
        if let Some(w) = &guard.warning {
            sink.system(format!("warning: {w}"));
        }
        if !tracker.denials.is_empty() {
            sink.system(format!("{} tool call(s) were denied by permissions: {}", tracker.denials.len(), tracker.denials.join("; ")));
            if !rules.is_empty() {
                sink.system(format!("suggested allow rule(s): {} (add them to the role's allowed tools)", rules.join(", ")));
            }
        }
    }
    if let Some(why) = guard.failure {
        return Outcome::failed(Value::Null, why);
    }
    let mut outcome = map_result(result, cost, has_schema, declared);
    if let Some(w) = guard.warning {
        if let Some(o) = outcome.outputs.as_object_mut() {
            o.insert("warnings".into(), json!([w]));
        }
    }
    outcome
}

/// Which agent nodes the guard watches: a worker of the coder type (it changes files), a custom worker
/// (may change files), or any other (typed read-only roles, plain nodes: no guard).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum GuardKind {
    Coder,
    Custom,
    Other,
}

#[derive(Default, Debug, PartialEq)]
pub(super) struct Guard {
    pub failure: Option<String>,
    pub warning: Option<String>,
}

/// A hash of the state of a git folder (HEAD, status, diff): two equal snapshots mean nothing changed.
/// `None` when `dir` is no git folder or git fails. Runs git on a blocking thread.
pub(super) async fn git_snapshot(dir: &std::path::Path) -> Option<u64> {
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        use std::hash::{Hash, Hasher};
        let t = std::time::Duration::from_secs(20);
        let head = crate::git::run(&dir, &["rev-parse", "HEAD"], t).ok().map(|o| o.stdout).unwrap_or_default();
        let status = crate::git::ok(&dir, &["status", "--porcelain", "-z", "--untracked-files=all"], t).ok()?.stdout;
        let diff = crate::git::run(&dir, &["diff", "HEAD"], t).ok().map(|o| o.stdout).unwrap_or_default();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (head, status, diff).hash(&mut h);
        Some(h.finish())
    })
    .await
    .ok()
    .flatten()
}

fn read_only_task(prompt: &str) -> bool {
    let p = prompt.to_lowercase();
    p.contains("read-only") || p.contains("read only") || p.contains("do not change any file") || p.contains("don't change any file")
}

/// The denial guard (docs/turns.md): a turn with denied tool calls that changed nothing fails; a coder
/// that changed nothing gets the warning `no files changed`.
pub(super) fn guard_verdict(tracker: &crate::runtime::DenialTracker, kind: GuardKind, before: &Option<u64>, after: &Option<u64>, prompt: &str) -> Guard {
    if kind == GuardKind::Other || read_only_task(prompt) {
        return Guard::default();
    }
    let git_known = before.is_some() && after.is_some();
    let git_changed = git_known && before != after;
    if let Some(why) = tracker.verdict(git_changed) {
        return Guard { failure: Some(why), warning: None };
    }
    let nothing = tracker.edits == 0 && git_known && !git_changed;
    if kind == GuardKind::Coder && nothing {
        return Guard { failure: None, warning: Some("no files changed".into()) };
    }
    if !tracker.denials.is_empty() {
        return Guard { failure: None, warning: Some(format!("{} tool call(s) were denied by permissions", tracker.denials.len())) };
    }
    Guard::default()
}

#[cfg(test)]
mod guard_tests {
    use super::*;
    use crate::model::LogBody;
    use serde_json::json;

    fn tracker(events: &[(&str, &str, bool)]) -> crate::runtime::DenialTracker {
        let mut t = crate::runtime::DenialTracker::default();
        for (i, (name, text, err)) in events.iter().enumerate() {
            let id = i.to_string();
            t.observe(&LogBody::ToolUse { id: id.clone(), name: name.to_string(), input: json!({}) });
            t.observe(&LogBody::ToolResult { tool_use_id: id, content: text.to_string(), is_error: *err });
        }
        t
    }
    const DENIED: &str = "Permission to use Bash has been denied.";
    fn same() -> (Option<u64>, Option<u64>) {
        (Some(1), Some(1))
    }

    #[test]
    fn denials_and_no_change_fail_with_the_denial_text() {
        let t = tracker(&[("Bash", DENIED, true), ("Write", "Claude requested permissions to write to x, but you haven't granted it yet.", true)]);
        let (b, a) = same();
        let g = guard_verdict(&t, GuardKind::Coder, &b, &a, "implement x");
        let why = g.failure.unwrap();
        assert!(why.contains("Bash:") && why.contains("Write:") && why.contains("denied"), "{why}");
    }

    #[test]
    fn denials_with_a_successful_edit_succeed_with_a_warning() {
        let t = tracker(&[("Bash", DENIED, true), ("Edit", "ok", false)]);
        let (b, a) = same();
        let g = guard_verdict(&t, GuardKind::Coder, &b, &a, "implement x");
        assert!(g.failure.is_none());
        assert!(g.warning.unwrap().contains("denied"));
    }

    #[test]
    fn a_coder_that_changed_nothing_gets_a_warning_not_a_failure() {
        let t = tracker(&[("Read", "text", false)]);
        let (b, a) = same();
        let g = guard_verdict(&t, GuardKind::Coder, &b, &a, "implement x");
        assert_eq!(g, Guard { failure: None, warning: Some("no files changed".into()) });
        // a git change counts as a change
        let g = guard_verdict(&t, GuardKind::Coder, &Some(1), &Some(2), "implement x");
        assert_eq!(g, Guard::default());
    }

    #[test]
    fn a_read_only_task_or_role_gets_no_warning() {
        let t = tracker(&[("Read", "text", false)]);
        let (b, a) = same();
        assert_eq!(guard_verdict(&t, GuardKind::Coder, &b, &a, "Investigate this, read-only"), Guard::default());
        assert_eq!(guard_verdict(&t, GuardKind::Other, &b, &a, "review"), Guard::default());
        let denied = tracker(&[("Bash", DENIED, true)]);
        assert_eq!(guard_verdict(&denied, GuardKind::Other, &b, &a, "review"), Guard::default());
    }
}

impl AgentSink for TurnSink {
    fn log(&self, body: LogBody) {
        if matches!(body, LogBody::ToolUse { .. } | LogBody::ToolResult { .. }) {
            self.tracker.lock().unwrap().observe(&body);
        }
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

fn guard_kind_of(ctx: &RunCtx, worker: Option<&str>) -> GuardKind {
    let (Some(project), Some(worker)) = (ctx.run.project_id.as_deref(), worker) else { return GuardKind::Other };
    match ctx.projects.get(project).and_then(|p| p.workers.get(worker).map(|w| w.worker_type.clone())) {
        Some(Some(t)) if t == "coder" => GuardKind::Coder,
        Some(None) => GuardKind::Custom,
        _ => GuardKind::Other,
    }
}

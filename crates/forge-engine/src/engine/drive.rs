//! Driving a run: the scheduling loop, node execution and finishing.

use super::*;

/// Why a spawned node task ended without reporting an outcome.
pub(super) fn lost_activation(e: &tokio::task::JoinError) -> String {
    if e.is_panic() {
        "executor task panicked".into()
    } else {
        "executor task was aborted".into()
    }
}

pub(super) async fn drive_run(ctx: Arc<RunCtx>, spec: ComponentSpec, arguments: Value) {
    if !ctx.worktree.is_empty() {
        crate::worktree_seed::wait(&ctx.workspace).await;
    }
    match Sched::build(ctx.library.as_ref(), &spec, &arguments) {
        Ok(s) => drive(ctx, s, Vec::new()).await,
        Err(e) => {
            ctx.sink(ROOT_EXECUTION_ID).system(format!("invalid graph: {e}"));
            finish_run(&ctx, ExecStatus::Failed, Value::Null, Some(e))
        }
    }
}

/// Resume a parked run after a restart (docs/design/human-review.md section 6): the scheduler
/// is rebuilt from the spec, the checkpoint put back, and every node it marks running (a review
/// step in its wait, an agent node waiting for the usage hold, or a sub-pipeline node whose child
/// is parked) spawned again with its id.
pub(super) async fn resume_run(ctx: Arc<RunCtx>, spec: ComponentSpec, arguments: Value, cp: Checkpoint) {
    let mut sched = match Sched::build(ctx.library.as_ref(), &spec, &arguments) {
        Ok(s) => s,
        Err(e) => {
            ctx.sink(ROOT_EXECUTION_ID).system(format!("cannot resume: invalid graph: {e}"));
            return finish_run(&ctx, ExecStatus::Failed, Value::Null, Some(format!("cannot resume after a restart: {e}")));
        }
    };
    if let Err(e) = sched.restore(&cp) {
        ctx.sink(ROOT_EXECUTION_ID).system(format!("cannot resume: {e}"));
        return finish_run(&ctx, ExecStatus::Failed, Value::Null, Some(format!("cannot resume after a restart: {e}")));
    }
    let running: Vec<(String, String)> = sched.nodes.iter().filter(|(_, n)| n.running).map(|(id, n)| (id.clone(), n.run_exec.clone())).collect();
    let what = {
        let st = ctx.run.state.lock().unwrap();
        running
            .iter()
            .map(|(_, e)| match st.executions.get(e) {
                Some(x) if x.usage_wait.is_some() => format!("{e} waiting for the usage limit"),
                Some(x) if x.kind == ExecKind::Subpipeline => format!("{e} (parked sub-run)"),
                _ => format!("{e} waiting for a human"),
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    ctx.sink(ROOT_EXECUTION_ID).system(format!("resumed after a restart: {what}"));
    drive(ctx, sched, running).await
}

/// Does the run only wait for humans or the usage hold? Every running node is a review step in its
/// wait, an agent node waiting for the usage hold (docs/design/usage-limits.md section 6.4) or a
/// sub-pipeline node whose child is parked (and at least one node runs).
fn only_parkable_waits(ctx: &RunCtx, sched: &Sched) -> bool {
    let st = ctx.run.state.lock().unwrap();
    let mut any = false;
    for n in sched.nodes.values().filter(|n| n.running) {
        any = true;
        let Some(e) = st.executions.get(&n.run_exec) else { return false };
        let waiting = !n.superseded
            && e.status == ExecStatus::Running
            && match e.kind {
                ExecKind::HumanReview => e.awaiting_human,
                ExecKind::Agent => e.usage_wait.is_some(),
                ExecKind::Subpipeline => e.subrun.as_ref().is_some_and(|s| s.parked && s.status == RunStatus::Running),
                _ => false,
            };
        if !waiting {
            return false;
        }
    }
    any
}

type Spawned = (JoinSet<(String, Outcome)>, HashMap<tokio::task::Id, String>);

fn spawn_exec(tasks: &mut Spawned, ctx: &Arc<RunCtx>, id: &str, exec_id: String, rn: Arc<ResolvedNode>, inputs: Map<String, Value>, token: CancellationToken, opts: ExecOpts) {
    let fut = exec_node(ctx.clone(), exec_id, rn, inputs, token, opts);
    let id2 = id.to_string();
    let handle = tasks.0.spawn(async move {
        let out = AssertUnwindSafe(fut).catch_unwind().await.unwrap_or_else(|_| Outcome::lost("internal error: executor panicked"));
        (id2, out)
    });
    tasks.1.insert(handle.id(), id.to_string());
}

async fn drive(ctx: Arc<RunCtx>, mut sched: Sched, resume: Vec<(String, String)>) {
    let cancel = ctx.run.cancel.clone();
    let order = sched.order.clone();
    // The running activations, and which node each spawned task runs (so a lost task is attributed).
    let mut tasks: Spawned = (JoinSet::new(), HashMap::new());
    let mut paused_rx = ctx.run.paused_tx.subscribe();
    let (mut failed, mut cancelled, mut halted) = (false, false, false);
    let mut guard_error: Option<String> = None;
    for (id, exec_id) in resume {
        let token = cancel.child_token();
        sched.nodes.get_mut(&id).unwrap().run_cancel = Some(token.clone());
        let rn = sched.nodes[&id].rn.clone();
        let inputs = ctx.run.state.lock().unwrap().executions.get(&exec_id).and_then(|e| e.inputs.as_object().cloned()).unwrap_or_default();
        let opts = ExecOpts { room: sched.feedback_room(&id), resume: true };
        spawn_exec(&mut tasks, &ctx, &id, exec_id, rn, inputs, token, opts);
    }
    let mut parked = ctx.run.state.lock().unwrap().parked.is_some();

    loop {
        let paused = *paused_rx.borrow_and_update();
        let mut held = false;
        // Each round plans every node against the same snapshot, in a canonical
        // (topological, then by id) order independent of how the YAML is ordered,
        // then applies the steps in that order.
        while !cancel.is_cancelled() && !halted {
            let mut pending: HashSet<String> = HashSet::new();
            let mut steps: Vec<(String, Step)> = Vec::with_capacity(order.len());
            for id in &order {
                let step = sched.plan(id, paused, &pending);
                if !matches!(step, Step::Idle | Step::Consume { .. }) {
                    pending.insert(id.clone());
                }
                steps.push((id.clone(), step));
            }
            held = steps.iter().any(|(_, s)| matches!(s, Step::Held));
            let mut progressed = false;
            for (id, step) in steps {
                if halted {
                    break;
                }
                match step {
                    Step::Idle | Step::Held => {}
                    Step::Consume { consumed } => {
                        sched.nodes.get_mut(&id).unwrap().consumed.extend(consumed);
                        progressed = true;
                    }
                    Step::SkipAny { reason, stamp, consumed } => {
                        if sched.ancestors_busy(&id, &pending) {
                            continue;
                        }
                        apply_effects(&ctx.run, sched.skip(&id, Some(reason), stamp, consumed));
                        progressed = true;
                    }
                    Step::Skip { reason, stamp, consumed } => {
                        apply_effects(&ctx.run, sched.skip(&id, Some(reason), stamp, consumed));
                        progressed = true;
                    }
                    step @ (Step::Fire { .. } | Step::Exhaust { .. }) => {
                        let fired = matches!(step, Step::Fire { .. });
                        let (error, effects) = sched.fire(&id, step);
                        apply_effects(&ctx.run, effects);
                        if let Some(e) = error {
                            failed = true;
                            halted = true;
                            guard_error.get_or_insert(e);
                            // Stop scheduling: cancel what is in flight and fail promptly.
                            sched.cancel_all();
                        } else if fired {
                            let count = sched.nodes[&id].firings;
                            let reason = format!("was superseded by round {count}");
                            let victims = sched.supersede(&id, count, |exec| {
                                ctx.run.cancel_reasons.lock().unwrap().insert(exec.to_string(), reason.clone());
                            });
                            for victim in victims {
                                ctx.sink(ROOT_EXECUTION_ID).system(format!("{victim} superseded: `{id}` started round {count}"));
                            }
                        }
                        progressed = true;
                    }
                    Step::Run { inputs, stamp, consumed } => {
                        // Planned before an `any` fired earlier in this round: obsolete.
                        if sched.stale(&stamp) {
                            continue;
                        }
                        let token = cancel.child_token();
                        let opts = ExecOpts { room: sched.feedback_room(&id), resume: false };
                        let (exec_id, rn, effects) = sched.begin(&id, stamp, consumed, token.clone());
                        apply_effects(&ctx.run, effects);
                        spawn_exec(&mut tasks, &ctx, &id, exec_id, rn, inputs, token, opts);
                        progressed = true;
                    }
                }
            }
            if !progressed {
                break;
            }
        }

        if tasks.0.is_empty() {
            if cancel.is_cancelled() || halted {
                break;
            }
            if held {
                // Paused with work waiting: wait for resume (or cancel).
                tokio::select! {
                    _ = paused_rx.changed() => {}
                    _ = cancel.cancelled() => {}
                }
                continue;
            }
            // Nothing is ready or running: resolve nodes that can never run.
            let effects = sched.resolve_unarrived();
            let changed = !effects.is_empty();
            apply_effects(&ctx.run, effects);
            if changed {
                continue;
            }
            break;
        }

        // Parked: only human waits are live and nothing is ready. The checkpoint lets the run
        // survive a restart; it is dropped as soon as anything moves again.
        let now_parked = !held && !halted && !cancel.is_cancelled() && only_parkable_waits(&ctx, &sched);
        if now_parked != parked {
            parked = now_parked;
            let cp = now_parked.then(|| sched.checkpoint());
            ctx.run.update_run(|r| r.parked = cp);
        }

        tokio::select! {
            Some(res) = tasks.0.join_next_with_id() => {
                if parked {
                    parked = false;
                    ctx.run.update_run(|r| r.parked = None);
                }
                let (node, outcome) = match res {
                    Ok((tid, (node, outcome))) => {
                        tasks.1.remove(&tid);
                        (node, outcome)
                    }
                    // The task was aborted or panicked outside the executor's own guard:
                    // the activation is lost; mark it failed rather than leaving it running.
                    Err(e) => match tasks.1.remove(&e.id()) {
                        Some(node) => (node, Outcome::lost(lost_activation(&e))),
                        None => continue,
                    },
                };
                let (exec_id, superseded) = {
                    let n = &sched.nodes[&node];
                    (n.run_exec.clone(), n.superseded)
                };
                if superseded && !halted {
                    // Cancelled because a newer round started: not a failure, outputs discarded.
                    ctx.run.update_exec(&exec_id, |e| {
                        e.status = ExecStatus::Superseded;
                        e.error = None;
                        e.skip_reason = Some("superseded: a newer round started".into());
                        e.ended_at.get_or_insert_with(Utc::now);
                    });
                    sched.discard(&node);
                } else {
                    if outcome.lost {
                        // Make sure a lost activation shows its failure.
                        let err = outcome.error.clone();
                        ctx.run.update_exec(&exec_id, |e| {
                            if !e.status.is_terminal() {
                                e.status = ExecStatus::Failed;
                                e.error = err;
                                e.ended_at = Some(Utc::now());
                            }
                        });
                    }
                    match outcome.status {
                        ExecStatus::Failed => failed = true,
                        ExecStatus::Cancelled => cancelled = true,
                        _ => {}
                    }
                    sched.complete(&node, &outcome);
                }
            }
            _ = paused_rx.changed() => {}
            _ = cancel.cancelled(), if !cancel.is_cancelled() => {}
            _ = ctx.park_check.notified() => {}
        }
    }

    let (outputs, out_err) = sched.outputs();
    let status = if failed || out_err.is_some() {
        ExecStatus::Failed
    } else if cancelled || cancel.is_cancelled() {
        ExecStatus::Cancelled
    } else {
        ExecStatus::Succeeded
    };
    let error = out_err.or(guard_error);
    finish_run(&ctx, status, outputs, error);
}

pub(super) fn finish_run(ctx: &RunCtx, status: ExecStatus, outputs: Value, out_err: Option<String>) {
    // The safety net behind the per-session hook: no app instance outlives its run.
    if let Ok(rt) = tokio::runtime::Handle::try_current() {
        let (apps, run) = (ctx.apps.clone(), ctx.run.id.clone());
        rt.spawn(async move {
            apps.stop_owned(|o| matches!(o, crate::app_instances::Owner::Exec { run_id, .. } if *run_id == run), "the run finished").await;
        });
    }
    let now = Utc::now();
    ctx.run.update_exec(ROOT_EXECUTION_ID, |e| {
        e.status = status;
        e.outputs = outputs.clone();
        e.ended_at = Some(now);
        e.error = out_err.clone();
    });
    ctx.run.update_run(|r| {
        r.status = match status {
            ExecStatus::Succeeded => RunStatus::Succeeded,
            ExecStatus::Cancelled => RunStatus::Cancelled,
            _ => RunStatus::Failed,
        };
        r.outputs = outputs;
        r.ended_at = Some(now);
        r.paused = false;
        r.parked = None;
        if r.status == RunStatus::Failed {
            r.error = out_err.or_else(|| {
                let failed: Vec<String> = r
                    .executions
                    .values()
                    .filter(|e| {
                        e.status == ExecStatus::Failed
                            && matches!(e.kind, ExecKind::Task | ExecKind::Agent | ExecKind::If | ExecKind::Any | ExecKind::Subpipeline | ExecKind::HumanReview)
                    })
                    .map(|e| e.id.clone())
                    .collect();
                Some(if failed.is_empty() { "run failed".into() } else { format!("failed: {}", failed.join(", ")) })
            });
        }
    });
    let run = ctx.run.state.lock().unwrap().clone();
    // A sub-run's end reaches others through its parent, which emits its own (design 4.5).
    if run.parent.is_none() {
        emit_run_finished(&ctx.events, &run);
    }
}

/// `run.finished` / `run.failed` / `run.cancelled` for a run of a project.
pub(super) fn emit_run_finished(events: &Events, run: &crate::model::Run) {
    use crate::model::RunStatus;
    let Some(project) = run.project_id.as_deref() else { return };
    let (ty, status) = match run.status {
        RunStatus::Succeeded => ("run.finished", "succeeded"),
        RunStatus::Failed => ("run.failed", "failed"),
        RunStatus::Cancelled => ("run.cancelled", "cancelled"),
        RunStatus::Running => return,
    };
    let outputs = if run.outputs.is_null() {
        Value::Null
    } else {
        let s = run.outputs.to_string();
        if s.len() <= 2000 { run.outputs.clone() } else { Value::String(crate::events::clip(&s, 2000)) }
    };
    let data = json!({
        "run_id": run.id, "pipeline": run.pipeline_name, "label": run.label, "status": status,
        "outputs": outputs, "worktree": run.worktree, "origin": run.origin, "error": run.error,
    });
    events.emit(
        ForgeEvent::new(project, EventSource::new(EventSourceKind::Run, Some(run.id.clone())), ty, data)
            .with_actor(Actor::system())
            .with_cause(run.trigger.clone()),
    );
}

/// How an activation runs: the feedback budget of a review step, and whether it is resumed
/// after a restart (the execution exists and keeps its start time and attempt).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct ExecOpts {
    pub(super) room: FeedbackRoom,
    pub(super) resume: bool,
}

/// Execute one activation of a node (with retries and timeout) and record its result.
pub(super) async fn exec_node(ctx: Arc<RunCtx>, exec_id: String, rn: Arc<ResolvedNode>, inputs: Map<String, Value>, cancel: CancellationToken, opts: ExecOpts) -> Outcome {
    let sink = ctx.sink(&exec_id);
    let finish = |outcome: Outcome| {
        let now = Utc::now();
        ctx.run.update_exec(&exec_id, |e| {
            e.status = outcome.status;
            if !outcome.outputs.is_null() {
                let mut outs = outcome.outputs.clone();
                if let (Some(m), true) = (outs.as_object_mut(), outcome.status == ExecStatus::Succeeded) {
                    m.insert("enabled".into(), json!(true));
                    // An `if` node whose primary output is falsy: declared outputs are
                    // skipped and `negative` carries true.
                    if is_negative(&rn, m) {
                        for o in &rn.declared_outputs {
                            m.remove(&o.name);
                        }
                        m.insert("negative".into(), json!(true));
                    }
                }
                e.outputs = outs;
            }
            e.error = outcome.error.clone();
            e.ended_at = Some(now);
        });
        outcome
    };

    // Template scope: the node's own inputs only.
    let mut scope = json!({
        "run": {"id": ctx.run.id, "workspace": ctx.workspace.display().to_string()},
    });
    set_path(&mut scope, "inputs", Value::Object(inputs.clone()));
    set_path(&mut scope, "node", json!({"id": exec_id, "name": rn.display_name.clone().unwrap_or_else(|| exec_id.clone())}));

    let mut first = 1;
    if opts.resume {
        first = ctx.run.state.lock().unwrap().executions.get(&exec_id).map(|e| e.attempt).unwrap_or(1).max(1);
    } else {
        let started = Utc::now();
        ctx.run.update_exec(&exec_id, |e| {
            e.status = ExecStatus::Running;
            e.started_at = Some(started);
            e.inputs = Value::Object(inputs);
        });
    }

    let attempts = (rn.retries + 1).max(first);
    let mut outcome = Outcome::cancelled();
    for attempt in first..=attempts {
        if cancel.is_cancelled() {
            outcome = Outcome::cancelled();
            break;
        }
        ctx.run.update_exec(&exec_id, |e| {
            e.attempt = attempt;
            e.status = ExecStatus::Running;
            e.error = None;
        });
        let attempt_token = cancel.child_token();
        ctx.run.cancel_reasons.lock().unwrap().remove(&exec_id);
        {
            let mut controls = ctx.run.controls.lock().unwrap();
            controls.insert(exec_id.clone(), ExecControl { cancel: attempt_token.clone(), input: None });
        }
        let fut = run_impl(ctx.clone(), exec_id.clone(), rn.clone(), scope.clone(), attempt_token.clone(), ExecOpts { resume: opts.resume && attempt == first, ..opts });
        outcome = match rn.timeout_secs {
            Some(secs) => {
                // The deadline leaves out the time the node waits for the usage hold
                // (docs/design/usage-limits.md section 6.2).
                let started = Utc::now();
                let held_before = usage_held_time(&ctx, &exec_id).0;
                let mut changed = ctx.usage_changed.subscribe();
                let mut fut = fut;
                loop {
                    let (held, waiting) = usage_held_time(&ctx, &exec_id);
                    let deadline = started + chrono::Duration::seconds(secs as i64) + (held - held_before);
                    let left = (deadline - Utc::now()).to_std().unwrap_or_default();
                    tokio::select! {
                        r = &mut fut => break r,
                        r = changed.changed() => {
                            if r.is_err() {
                                break fut.await;
                            }
                        }
                        _ = tokio::time::sleep(left), if !waiting => {
                            // Re-check: a wait may have begun just now.
                            if usage_held_time(&ctx, &exec_id).1 {
                                continue;
                            }
                            ctx.run.cancel_reasons.lock().unwrap().insert(exec_id.clone(), format!("timed out after {secs}s"));
                            attempt_token.cancel();
                            let _ = fut.await;
                            break Outcome::failed(Value::Null, format!("timed out after {secs}s"));
                        }
                    }
                }
            }
            None => fut.await,
        };
        ctx.run.controls.lock().unwrap().remove(&exec_id);

        // An individually cancelled node (not the whole run) carries a reason.
        if outcome.status == ExecStatus::Cancelled && !cancel.is_cancelled() {
            outcome.error.get_or_insert_with(|| "cancelled by user".into());
        }
        if outcome.status == ExecStatus::Succeeded {
            let missing: Vec<&str> = rn
                .declared_outputs
                .iter()
                .filter(|o| !o.optional && outcome.outputs.get(&o.name).is_none_or(Value::is_null))
                .map(|o| o.name.as_str())
                .collect();
            if !missing.is_empty() {
                outcome = Outcome::failed(outcome.outputs, format!("missing output(s): {}", missing.join(", ")));
            }
        }
        if outcome.status != ExecStatus::Failed || attempt == attempts || cancel.is_cancelled() {
            break;
        }
        sink.system(format!("attempt {attempt}/{attempts} failed: {}; retrying", outcome.error.clone().unwrap_or_default()));
    }
    finish(outcome)
}

/// The time an execution spent waiting for the usage hold (finished waits plus the current one),
/// and whether it waits now.
fn usage_held_time(ctx: &RunCtx, exec_id: &str) -> (chrono::Duration, bool) {
    let st = ctx.run.state.lock().unwrap();
    let Some(e) = st.executions.get(exec_id) else { return (chrono::Duration::zero(), false) };
    let done: u64 = e.waits.iter().filter(|w| w.kind == crate::model::WaitKind::UsageLimit).map(|w| w.ms).sum();
    let current = e.usage_wait.as_ref().map(|w| Utc::now() - w.since).unwrap_or_else(chrono::Duration::zero);
    (chrono::Duration::milliseconds(done as i64) + current.max(chrono::Duration::zero()), e.usage_wait.is_some())
}

pub(super) fn run_impl(ctx: Arc<RunCtx>, exec_id: String, rn: Arc<ResolvedNode>, scope: Value, cancel: CancellationToken, opts: ExecOpts) -> BoxFuture<'static, Outcome> {
    async move {
        match &rn.imp {
            NodeImpl::Task(t) | NodeImpl::If(t) => run_task(&ctx, &exec_id, t, &rn.declared_outputs, scope, cancel).await,
            NodeImpl::Agent(a) => run_agent(&ctx, &exec_id, a, &rn.declared_outputs, scope, cancel, opts.resume).await,
            NodeImpl::Any(_) => Outcome::failed(Value::Null, "an `any` node has nothing to run"),
            NodeImpl::Pipeline { name, spec } => run_subpipeline(&ctx, &exec_id, &rn, name, spec, scope, cancel, opts.resume).await,
            NodeImpl::HumanReview(h) => run_human_review(&ctx, &exec_id, h, scope, cancel, opts.room).await,
        }
    }
    .boxed()
}

pub(super) async fn acquire(sem: &Arc<Semaphore>, sink: &ExecSink, what: &str) -> tokio::sync::OwnedSemaphorePermit {
    match sem.clone().try_acquire_owned() {
        Ok(p) => p,
        Err(_) => {
            sink.system(format!("waiting for a free {what} slot"));
            let since = std::time::Instant::now();
            let permit = sem.clone().acquire_owned().await.expect("semaphore closed");
            sink.add_wait(if what == "task" { crate::model::WaitKind::TaskSlot } else { crate::model::WaitKind::AgentSlot }, since);
            permit
        }
    }
}

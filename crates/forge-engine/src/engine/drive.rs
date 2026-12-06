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
    let cancel = ctx.run.cancel.clone();
    let mut sched = match Sched::build(ctx.library.as_ref(), &spec, &arguments) {
        Ok(s) => s,
        Err(e) => {
            ctx.sink(ROOT_EXECUTION_ID).system(format!("invalid graph: {e}"));
            return finish_run(&ctx, ExecStatus::Failed, Value::Null, Some(e));
        }
    };
    let order = sched.order.clone();
    let mut joinset: JoinSet<(String, Outcome)> = JoinSet::new();
    // Which node each spawned task runs, so a lost task (abort/panic) is attributed.
    let mut task_nodes: HashMap<tokio::task::Id, String> = HashMap::new();
    let mut paused_rx = ctx.run.paused_tx.subscribe();
    let (mut failed, mut cancelled, mut halted) = (false, false, false);
    let mut guard_error: Option<String> = None;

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
                        let room = sched.feedback_room(&id);
                        let (exec_id, rn, effects) = sched.begin(&id, stamp, consumed, token.clone());
                        apply_effects(&ctx.run, effects);
                        let fut = exec_node(ctx.clone(), exec_id, rn, inputs, token, room);
                        let id2 = id.clone();
                        let handle = joinset.spawn(async move {
                            let out = AssertUnwindSafe(fut)
                                .catch_unwind()
                                .await
                                .unwrap_or_else(|_| Outcome::lost("internal error: executor panicked"));
                            (id2, out)
                        });
                        task_nodes.insert(handle.id(), id.clone());
                        progressed = true;
                    }
                }
            }
            if !progressed {
                break;
            }
        }

        if joinset.is_empty() {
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

        tokio::select! {
            Some(res) = joinset.join_next_with_id() => {
                let (node, outcome) = match res {
                    Ok((tid, (node, outcome))) => {
                        task_nodes.remove(&tid);
                        (node, outcome)
                    }
                    // The task was aborted or panicked outside the executor's own guard:
                    // the activation is lost; mark it failed rather than leaving it running.
                    Err(e) => match task_nodes.remove(&e.id()) {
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

/// Execute one activation of a node (with retries and timeout) and record its result.
pub(super) async fn exec_node(ctx: Arc<RunCtx>, exec_id: String, rn: Arc<ResolvedNode>, inputs: Map<String, Value>, cancel: CancellationToken, room: FeedbackRoom) -> Outcome {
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

    let started = Utc::now();
    ctx.run.update_exec(&exec_id, |e| {
        e.status = ExecStatus::Running;
        e.started_at = Some(started);
        e.inputs = Value::Object(inputs);
    });

    let attempts = rn.retries + 1;
    let mut outcome = Outcome::cancelled();
    for attempt in 1..=attempts {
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
        let fut = run_impl(ctx.clone(), exec_id.clone(), rn.clone(), scope.clone(), attempt_token.clone(), room);
        outcome = match rn.timeout_secs {
            Some(secs) => {
                let mut fut = fut;
                tokio::select! {
                    r = &mut fut => r,
                    _ = tokio::time::sleep(std::time::Duration::from_secs(secs)) => {
                        ctx.run.cancel_reasons.lock().unwrap().insert(exec_id.clone(), format!("timed out after {secs}s"));
                        attempt_token.cancel();
                        let _ = fut.await;
                        Outcome::failed(Value::Null, format!("timed out after {secs}s"))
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

pub(super) fn run_impl(ctx: Arc<RunCtx>, exec_id: String, rn: Arc<ResolvedNode>, scope: Value, cancel: CancellationToken, room: FeedbackRoom) -> BoxFuture<'static, Outcome> {
    async move {
        match &rn.imp {
            NodeImpl::Task(t) | NodeImpl::If(t) => run_task(&ctx, &exec_id, t, &rn.declared_outputs, scope, cancel).await,
            NodeImpl::Agent(a) => run_agent(&ctx, &exec_id, a, &rn.declared_outputs, scope, cancel).await,
            NodeImpl::Any(_) => Outcome::failed(Value::Null, "an `any` node has nothing to run"),
            NodeImpl::HumanReview(h) => run_human_review(&ctx, &exec_id, h, scope, cancel, room).await,
            NodeImpl::Pipeline { name, spec } => run_subpipeline(&ctx, &exec_id, &rn, name, spec, scope, cancel).await,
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

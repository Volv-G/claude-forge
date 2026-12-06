//! Sub-pipeline nodes: each activation (each attempt) starts a child run of the referenced
//! pipeline and follows it to its end (docs/design/subpipelines.md section 4).

use super::*;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;

/// How often the parent execution mirrors a busy child at most.
const MIRROR_EVERY: Duration = Duration::from_secs(1);
/// How often the child's status is read from the registry even without events (a lost
/// terminal event can't hang the node).
const RECONCILE_EVERY: Duration = Duration::from_secs(30);
/// How long a cancelled node waits for its child to report its end.
const CANCEL_GRACE: Duration = Duration::from_secs(30);
/// At most this many running child executions are mirrored in `SubRunInfo.active`.
const MAX_ACTIVE: usize = 5;

/// What a sub-pipeline executor sees of a child run.
#[derive(Debug, Clone)]
pub(super) struct ChildState {
    pub(super) status: RunStatus,
    /// Running executions, e.g. `review#2` (at most [`MAX_ACTIVE`]).
    pub(super) active: Vec<String>,
    pub(super) awaiting_human: bool,
    /// The child only waits for a human (its checkpoint is written).
    pub(super) parked: bool,
    /// An agent node of the child waits for a usage hold in force.
    pub(super) usage_held: bool,
    pub(super) cost_usd: f64,
    pub(super) outputs: Value,
    pub(super) error: Option<String>,
}

impl ChildState {
    pub(super) fn of(run: &Run) -> Self {
        let execs = || run.executions.values().filter(|e| e.id != ROOT_EXECUTION_ID);
        ChildState {
            status: run.status,
            active: execs().filter(|e| e.status == ExecStatus::Running).map(|e| e.id.clone()).take(MAX_ACTIVE).collect(),
            awaiting_human: execs().any(|e| e.awaiting_human && !e.status.is_terminal()),
            parked: run.parked.is_some(),
            usage_held: run.usage_held(),
            cost_usd: run.summary().cost_usd,
            outputs: run.outputs.clone(),
            error: run.error.clone(),
        }
    }
}

/// How sub-pipeline nodes start and control child runs, without a reference from the
/// run back to the engine (the engine implements it over a weak reference).
pub(super) trait ChildRuns: Send + Sync {
    /// Every later run event of the engine (subscribe before starting, so a fast child can't end unseen).
    fn subscribe(&self) -> broadcast::Receiver<GlobalEvent>;
    fn start(&self, req: StartRunRequest) -> Result<Run, EngineError>;
    fn status(&self, run_id: &str) -> Option<ChildState>;
    /// Cancel a child, logging `reason` on its root.
    fn cancel(&self, run_id: &str, reason: &str);
    fn set_paused(&self, run_id: &str, paused: bool);
}

/// The engine's [`ChildRuns`].
pub(super) struct EngineChildren(pub(super) std::sync::Weak<Inner>);

impl EngineChildren {
    fn engine(&self) -> Option<Engine> {
        self.0.upgrade().map(|inner| Engine { inner })
    }
}

impl ChildRuns for EngineChildren {
    fn subscribe(&self) -> broadcast::Receiver<GlobalEvent> {
        match self.0.upgrade() {
            Some(inner) => inner.global.subscribe(),
            // The engine is gone: a receiver that is closed at once.
            None => broadcast::channel(1).1,
        }
    }
    fn start(&self, req: StartRunRequest) -> Result<Run, EngineError> {
        self.engine().ok_or_else(|| EngineError::Conflict("the engine is shutting down".into()))?.start_run(req)
    }
    fn status(&self, run_id: &str) -> Option<ChildState> {
        let inner = self.0.upgrade()?;
        let h = inner.registry.find(run_id)?;
        let st = h.state.lock().unwrap();
        Some(ChildState::of(&st))
    }
    fn cancel(&self, run_id: &str, reason: &str) {
        if let Some(inner) = self.0.upgrade() {
            let _ = inner.registry.cancel_run_because(run_id, reason.to_string());
        }
    }
    fn set_paused(&self, run_id: &str, paused: bool) {
        if let Some(inner) = self.0.upgrade() {
            let _ = inner.registry.set_paused(run_id, paused, "its parent run");
        }
    }
}

/// The child's arguments: the node's inputs minus the unset ones (design section 3.1). An
/// input is left out, so the inner pipeline's own default applies, when its value is `null`
/// (a literal `null`, a wired `null`, or an optional input without a node default whose source
/// was skipped or missing) or when the node doesn't wire it at all. `enabled` is the node's
/// own skip input, passed on only if the inner pipeline declares one.
pub(super) fn child_arguments(rn: &ResolvedNode, spec: &ComponentSpec, inputs: &Map<String, Value>) -> Map<String, Value> {
    rn.inputs
        .iter()
        .filter(|d| !matches!(d.source, InputSource::Unwired))
        .filter(|d| d.name != "enabled" || spec.body.inputs.iter().any(|i| i.name == "enabled"))
        .filter_map(|d| inputs.get(&d.name).filter(|v| !v.is_null()).map(|v| (d.name.clone(), v.clone())))
        .collect()
}

/// Run one attempt of a sub-pipeline node: start the child run and follow it to its end. With
/// `resume` (a parked run after a restart) the node re-attaches to the child it already started.
#[allow(clippy::too_many_arguments)]
pub(super) async fn run_subpipeline(ctx: &RunCtx, exec_id: &str, rn: &ResolvedNode, name: &str, spec: &ComponentSpec, scope: Value, cancel: CancellationToken, resume: bool) -> Outcome {
    let sink = ctx.sink(exec_id);
    let inputs = scope.get("inputs").and_then(Value::as_object).cloned().unwrap_or_default();
    let node_id = exec_id.split('#').next().unwrap_or(exec_id).to_string();
    let display = rn.display_name.clone().unwrap_or_else(|| node_id.clone());

    let (request, parent_pipeline, attempt) = {
        let run = ctx.run.state.lock().unwrap();
        let attempt = run.executions.get(exec_id).map(|e| e.attempt).unwrap_or(1).max(1);
        let base = run.label.clone().unwrap_or_else(|| run.pipeline_name.clone());
        let mut label = format!("{base} › {display}");
        if attempt > 1 {
            label.push_str(&format!(" (attempt {attempt})"));
        }
        let (depth, mut chain) = match &run.parent {
            Some(p) => (p.depth.saturating_add(1), p.chain.clone()),
            None => (1, Vec::new()),
        };
        // Canonical ids, so the cycle check sees through spellings (`project/x` vs `x`).
        chain.push(run.pipeline_source.clone().unwrap_or_else(|| run.pipeline_name.clone()));
        let req = StartRunRequest {
            pipeline: Some(name.to_string()),
            arguments: child_arguments(rn, spec, &inputs),
            project: run.project_id.clone(),
            worktree: run.worktree.clone(),
            // Project-less runs (and runs in the main workspace) keep the parent's folder.
            workspace: run.worktree.is_none().then(|| run.workspace.clone()),
            label: Some(label),
            created_by: run.created_by.clone(),
            origin: Some(RunOrigin::Subpipeline),
            trigger: run.trigger.clone(),
            resolved: Some(spec.clone()),
            // The parent's snapshot is what the node resolved at the parent's start; the id
            // names that entry (the same lookup, so the same scope and version).
            resolved_source: ctx.library.canonical_pipeline(name).ok(),
            parent: Some(RunParent { run_id: run.id.clone(), exec_id: exec_id.to_string(), depth, chain }),
            ..Default::default()
        };
        (req, run.pipeline_name.clone(), attempt)
    };

    // Subscribe before the start, so a very fast child can't end unseen.
    let mut rx = ctx.children.subscribe();
    let existing = match resume {
        true => ctx.run.state.lock().unwrap().executions.get(exec_id).and_then(|e| e.subrun.as_ref().map(|s| s.run_id.clone())),
        false => None,
    };
    let child_id = match existing.filter(|id| ctx.children.status(id).is_some()) {
        Some(id) => {
            sink.system(format!("re-attached to sub-run {id} after a restart"));
            id
        }
        None => {
            let child = match ctx.children.start(request) {
                Ok(run) => run,
                Err(e) => return Outcome::failed(Value::Null, format!("sub-pipeline `{name}` couldn't start: {e}")),
            };
            sink.system(format!("sub-run {} started (pipeline `{name}`{})", child.id, if attempt > 1 { format!(", attempt {attempt}") } else { String::new() }));
            ctx.run.update_exec(exec_id, |e| {
                // A retry: the earlier attempt's child moves to `attempts`.
                let attempts = e.subrun.take().map(|s| [s.attempts, vec![s.run_id]].concat()).unwrap_or_default();
                e.subrun = Some(SubRunInfo {
                    run_id: child.id.clone(),
                    pipeline: name.to_string(),
                    status: RunStatus::Running,
                    active: vec![],
                    awaiting_human: false,
                    parked: false,
                    usage_held: false,
                    cost_usd: 0.0,
                    attempts,
                });
            });
            // A child started while its parent is paused starts paused (`launch` sees most of these already).
            if *ctx.run.paused_tx.borrow() && !child.paused {
                ctx.children.set_paused(&child.id, true);
            }
            child.id
        }
    };

    let mirror = |s: &ChildState| {
        let (parked_changed, held_changed) = ctx
            .run
            .update_exec_with(exec_id, |e| {
                let mut changed = (false, false);
                if let Some(sub) = e.subrun.as_mut() {
                    sub.status = s.status;
                    sub.active = s.active.clone();
                    sub.awaiting_human = s.awaiting_human;
                    changed = (sub.parked != s.parked, sub.usage_held != s.usage_held);
                    sub.parked = s.parked;
                    sub.usage_held = s.usage_held;
                    sub.cost_usd = s.cost_usd;
                }
                e.awaiting_human = s.awaiting_human;
                changed
            })
            .unwrap_or((false, false));
        // The parent may be parked (or not any more) now.
        if parked_changed {
            ctx.park_check.notify_one();
        }
        // The parent's summary shows the child's usage wait.
        if held_changed {
            ctx.run.update_run(|_| {});
        }
    };
    let already = ctx.children.status(&child_id).filter(|s| s.status.is_terminal() || (resume && s.parked));
    if let Some(s) = &already {
        mirror(s);
    }
    let followed = match already.filter(|s| s.status.is_terminal()) {
        Some(s) => Followed::Ended(s),
        None => follow(ctx.children.as_ref(), &child_id, &mut rx, &cancel, &mirror).await,
    };
    let end = match followed {
        Followed::Ended(s) => s,
        Followed::Cancelled => {
            let reason = cancel_reason(ctx, exec_id);
            ctx.children.cancel(&child_id, &format!("cancelled: parent `{parent_pipeline}` node `{node_id}` {reason}"));
            sink.system(format!("sub-run {} cancelled: this node {reason}", child_id));
            let ended = match ctx.children.status(&child_id).filter(|s| s.status.is_terminal()) {
                Some(s) => Some(s),
                None => match tokio::time::timeout(CANCEL_GRACE, follow(ctx.children.as_ref(), &child_id, &mut rx, &CancellationToken::new(), &mirror)).await {
                    Ok(Followed::Ended(s)) => Some(s),
                    _ => None,
                },
            };
            if let Some(s) = &ended {
                mirror(s);
            } else {
                sink.system(format!("sub-run {} didn't report its end within {}s", child_id, CANCEL_GRACE.as_secs()));
            }
            return Outcome::cancelled();
        }
    };
    mirror(&end);
    match end.status {
        RunStatus::Succeeded => {
            let mut outputs = end.outputs.as_object().cloned().unwrap_or_default();
            outputs.insert("run_id".into(), json!(child_id));
            outputs.insert("status".into(), json!("succeeded"));
            outputs.insert("cost_usd".into(), json!(end.cost_usd));
            Outcome::ok(Value::Object(outputs))
        }
        RunStatus::Failed => Outcome::failed(Value::Null, format!("sub-pipeline `{name}` failed: {}", end.error.unwrap_or_else(|| "run failed".into()))),
        RunStatus::Cancelled | RunStatus::Running => Outcome { error: Some(format!("sub-run {} was cancelled", child_id)), ..Outcome::cancelled() },
    }
}


/// Why this attempt's token fired, as a predicate of "node `x` …".
fn cancel_reason(ctx: &RunCtx, exec_id: &str) -> String {
    let reasons = ctx.run.cancel_reasons.lock().unwrap();
    if let Some(r) = reasons.get(exec_id) {
        return r.clone();
    }
    match reasons.get(ROOT_EXECUTION_ID) {
        Some(r) => format!("was cancelled with its run ({r})"),
        None if ctx.run.cancel.is_cancelled() => "was cancelled with its run".into(),
        None => "was cancelled".into(),
    }
}

pub(super) enum Followed {
    Ended(ChildState),
    /// The parent's token fired first.
    Cancelled,
}

/// Follow a child run until it ends (or `cancel` fires): events mark it changed, the mirror
/// runs at most once per [`MIRROR_EVERY`], and the registry is read again on a lagged
/// receiver and every [`RECONCILE_EVERY`], so a lost terminal event can't hang the node.
pub(super) async fn follow(children: &dyn ChildRuns, child: &str, rx: &mut broadcast::Receiver<GlobalEvent>, cancel: &CancellationToken, mirror: &(dyn Fn(&ChildState) + Sync)) -> Followed {
    let mut closed = false;
    let mut dirty = false;
    let now = tokio::time::Instant::now();
    let mut last_mirror = now.checked_sub(MIRROR_EVERY).unwrap_or(now);
    let mut reconcile = tokio::time::interval_at(now + RECONCILE_EVERY, RECONCILE_EVERY);
    reconcile.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        // A state read: on a terminal event, after a lag, on the reconcile tick and when a mirror is due.
        let mut check = false;
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Followed::Cancelled,
            ev = rx.recv(), if !closed => match ev {
                Ok(GlobalEvent::Run(s)) if s.id == child => {
                    dirty = true;
                    check = s.status.is_terminal();
                }
                Ok(GlobalEvent::Execution { run_id, .. }) if run_id == child => dirty = true,
                Ok(_) => {}
                Err(RecvError::Lagged(_)) => {
                    dirty = true;
                    check = true;
                }
                Err(RecvError::Closed) => closed = true,
            },
            _ = reconcile.tick() => check = true,
            _ = tokio::time::sleep_until(last_mirror + MIRROR_EVERY), if dirty => check = true,
        }
        if !check {
            continue;
        }
        let Some(state) = children.status(child) else {
            return Followed::Ended(ChildState {
                status: RunStatus::Failed,
                active: vec![],
                awaiting_human: false,
                parked: false,
                usage_held: false,
                cost_usd: 0.0,
                outputs: Value::Null,
                error: Some(format!("sub-run {child} disappeared")),
            });
        };
        if state.status.is_terminal() {
            return Followed::Ended(state);
        }
        if dirty {
            mirror(&state);
            dirty = false;
            last_mirror = tokio::time::Instant::now();
        }
    }
}

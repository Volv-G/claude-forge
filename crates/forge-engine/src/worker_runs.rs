//! Worker turns outside a pipeline: a RUN of an embedded one-node pipeline.
//!
//! Used by triggers (target `worker`), event delivery to a worker target and Prime's
//! `run_worker` tool. Engine-side: the functions take the [`Engine`]; whoever wants the run
//! shown in a chat passes `on_started`, called with the run and its label right after it started.

use crate::engine::Engine;
use crate::deliveries::DeliveryHow;
use crate::events::{DeliveryOutcome, ForgeEvent, Target};
use crate::model::Run;
use crate::runtime::AgentMessage;
use anyhow::{Context, Result};
use serde_json::{json, Value};

/// Called with the started run and its label.
pub type OnStarted<'a> = &'a dyn Fn(&Run, &str);

/// What [`start_worker_run_with_outputs`] needs.
pub struct WorkerRunSpec<'a> {
    pub project: &'a str,
    pub worker: &'a str,
    /// A worktree of the project; `None`: the main workspace.
    pub worktree: Option<&'a str>,
    pub prompt: String,
    pub label: Option<String>,
    /// The trigger behind the run (loop guard).
    pub cause: Option<crate::events::TriggerCause>,
    pub created_by: Option<String>,
    /// Declared structured outputs (the node's outputs, also the run's outputs).
    pub outputs: Vec<forge_pipeline::OutputSpec>,
    /// Origin for the run list (default: `trigger` / `event`).
    pub origin: Option<crate::model::RunOrigin>,
    /// Accept a worker that doesn't exist yet when it is named like a built-in worker type:
    /// the node creates it from the type (any other unknown name is refused).
    pub create_from_type: bool,
}

/// Deliver an event to a worker outside a run: a run of a one-node
/// pipeline (see [`start_worker_run`]). `Queued` when the
/// worker is busy (the node waits for its lock), else `Started`.
pub fn deliver_to_worker(engine: &Engine, project: &str, worker: &str, worktree: Option<&str>, message: AgentMessage, from: &ForgeEvent, on_started: OnStarted) -> Result<DeliveryOutcome> {
    let busy = engine.projects().is_instance_busy(project, worker, worktree.unwrap_or(""));
    let run = start_worker_run(engine, project, worker, worktree, from.agent_text(&message.text), None, from.cause.clone(), None, on_started)?;
    let target = Target::Worker { name: worker.into(), worktree: worktree.map(String::from) };
    engine.events().deliveries().delivered(project, &from.id, &target, if busy { DeliveryHow::Queued } else { DeliveryHow::Started }, !busy, Some(run.id));
    Ok(if busy { DeliveryOutcome::Queued } else { DeliveryOutcome::Started })
}

/// Run a worker turn outside a pipeline as a RUN of an embedded one-node
/// pipeline (an agent node with `worker: <name>` and `prompt` as its message),
/// in `worktree` or the main workspace. It shows up in the runs list with
/// logs and cost, uses the worker's memory for that place and waits for the
/// worker's lock when it is busy. `cause` is the trigger behind it (loop guard).
#[allow(clippy::too_many_arguments)]
pub fn start_worker_run(
    engine: &Engine,
    project: &str,
    worker: &str,
    worktree: Option<&str>,
    prompt: String,
    label: Option<String>,
    cause: Option<crate::events::TriggerCause>,
    created_by: Option<String>,
    on_started: OnStarted,
) -> Result<Run> {
    start_worker_run_with_outputs(
        engine,
        WorkerRunSpec { project, worker, worktree, prompt, label, cause, created_by, outputs: Vec::new(), origin: None, create_from_type: false },
        on_started,
    )
}

/// [`start_worker_run`] with declared structured `outputs`, an `origin` and `create_from_type`
/// (see [`WorkerRunSpec`]).
pub fn start_worker_run_with_outputs(engine: &Engine, spec: WorkerRunSpec, on_started: OnStarted) -> Result<Run> {
    let WorkerRunSpec { project, worker, worktree, prompt, label, cause, created_by, outputs, origin, create_from_type } = spec;
    let p = engine.projects().get(project).with_context(|| format!("project `{project}` not found"))?;
    anyhow::ensure!(
        p.workers.contains_key(worker) || (create_from_type && crate::worker_types::worker_type(worker).is_some()),
        "worker `{worker}` not found in project `{project}` (define it with define_worker, or use a built-in type name: {})",
        crate::worker_types::type_ids()
    );
    if let Some(w) = worktree {
        anyhow::ensure!(p.worktrees.contains_key(w), "worktree `{w}` not found in project `{project}`");
    }
    anyhow::ensure!(crate::projects::valid_name(worker), "invalid worker name `{worker}`");
    // The message travels as a pipeline input so its text is never parsed as a template.
    let mut spec = json!({
        "name": "worker-turn",
        "description": format!("One turn of worker `{worker}`"),
        "inputs": [{"name": "message", "type": "string"}],
        "nodes": {"turn": {"agent": {"worker": worker, "prompt": "{{ inputs.message }}"}, "inputs": {"message": "pipeline.message"}}},
    });
    if !outputs.is_empty() {
        let wires: serde_json::Map<String, Value> = outputs.iter().map(|o| (o.name.clone(), Value::String(format!("turn.{}", o.name)))).collect();
        spec["nodes"]["turn"]["outputs"] = serde_json::to_value(&outputs)?;
        spec["output_values"] = Value::Object(wires);
    }
    let mut arguments = serde_json::Map::new();
    arguments.insert("message".into(), Value::String(prompt));
    let label = label.unwrap_or_else(|| format!("worker {worker}"));
    let run = engine
        .start_run(crate::StartRunRequest {
            yaml: Some(spec.to_string()),
            arguments,
            label: Some(label.clone()),
            project: Some(project.to_string()),
            worktree: worktree.map(String::from),
            created_by,
            origin: Some(origin.unwrap_or(if cause.is_some() { crate::model::RunOrigin::Trigger } else { crate::model::RunOrigin::Event })),
            trigger: cause,
            ..Default::default()
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    on_started(&run, &label);
    Ok(run)
}

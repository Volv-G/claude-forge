use super::*;

pub(super) enum Pending {
    User { text: String, author: String, images: Vec<ChatImage> },
    Forge { text: String },
    /// A [`ForgeEvent`] delivered to Prime (text already carries the event header).
    Event { text: String, images: Vec<PromptImage> },
}

/// A message on its way into a chat, for [`route`].
pub(super) enum Incoming<'a> {
    /// Typed by a user (or the overseer); `loaded` are its images, read for the prompt.
    User { text: &'a str, author: &'a str, images: &'a [ChatImage], loaded: Vec<PromptImage> },
    /// Written by Forge (a human answer, a notice); `event` marks a [`ForgeEvent`] message,
    /// which can carry images.
    Forge { text: String, images: Vec<PromptImage>, event: Option<String> },
}

/// Route a message under the state lock: into the running turn if there
/// is one that still accepts input, otherwise onto the queue. A failed send
/// (the runtime closed its input: turn finishing) drops the dead sender and
/// queues, so the message is delivered exactly once, in the next turn.
pub(super) fn route(st: &mut ChatState, msg: Incoming) -> Delivery {
    if st.busy {
        if let Some(tx) = &st.steer {
            let (wire, tracked) = match &msg {
                Incoming::User { text, author, images, loaded } => (
                    AgentMessage { text: steer_line(author, text), images: loaded.clone() },
                    SteerMsg { text: text.to_string(), author: author.to_string(), images: images.to_vec(), forge: false, event: None },
                ),
                Incoming::Forge { text, images, event } => (
                    AgentMessage { text: format!("{text}\n(delivered while you were working)"), images: images.clone() },
                    SteerMsg { text: text.clone(), author: "forge".into(), images: vec![], forge: true, event: event.clone() },
                ),
            };
            if tx.send(wire).is_ok() {
                st.track.sent.push_back(tracked);
                if let Incoming::User { author, .. } = &msg {
                    st.overseer_steered |= *author == "overseer";
                }
                return Delivery::Steered;
            }
            st.steer = None;
        }
    }
    st.queue.push_back(match msg {
        Incoming::User { text, author, images, .. } => Pending::User { text: text.to_string(), author: author.to_string(), images: images.to_vec() },
        Incoming::Forge { text, images, event } => {
            if event.is_some() {
                Pending::Event { text, images }
            } else {
                Pending::Forge { text }
            }
        }
    });
    if st.busy { Delivery::Queued } else { Delivery::Started }
}

impl ChatManager {
    /// A message from the human's reply to Prime: starts a turn when Prime is idle;
    /// steered into the running turn when possible, else queued for the next turn.
    pub(super) fn deliver_to_prime(self: &Arc<Self>, chat: &Arc<ProjectChat>, text: String) {
        let first = text.lines().next().unwrap_or("").chars().take(120).collect::<String>();
        if self.deliver_prime(chat, text, vec![], None) == DeliveryOutcome::Steered {
            chat.steered_notice(format!("Delivered to {} mid-turn: {first}", ChatKind::of(&chat.project_id).who_inline()));
        }
    }

    /// The one delivery path to Prime for Forge-originated messages. Idle: the
    /// message starts a turn; busy with a live session: steered into it; busy
    /// otherwise: queued. `event` marks a [`ForgeEvent`] message (which can
    /// carry images; if the turn ends before answering a steered one, it is
    /// queued again as text only).
    pub(super) fn deliver_prime(self: &Arc<Self>, chat: &Arc<ProjectChat>, text: String, images: Vec<PromptImage>, event: Option<&ForgeEvent>) -> DeliveryOutcome {
        let outcome = {
            let mut st = chat.state.lock().unwrap();
            let outcome = match route(&mut st, Incoming::Forge { text, images, event: event.map(|e| e.id.clone()) }) {
                Delivery::Started => DeliveryOutcome::Started,
                Delivery::Steered => DeliveryOutcome::Steered,
                Delivery::Queued => DeliveryOutcome::Queued,
            };
            // Under the state lock, so a turn can't take the queue between delivery and tracking.
            if let Some(ev) = event {
                let how = match outcome {
                    DeliveryOutcome::Started => "started",
                    DeliveryOutcome::Steered => "steered",
                    _ => "queued",
                };
                self.engine.events().deliveries().delivered(&ev.project, &ev.id, &Target::Prime, how, outcome != DeliveryOutcome::Queued, None);
            }
            outcome
        };
        self.kick(chat);
        outcome
    }

    // -- event delivery ------------------------------------------------------------

    /// Deliver an event to one target (see docs/events.md). `message.text` is
    /// extra text for the agent; the event header and its `data` are added.
    ///
    /// EXTENSION POINT: to support a new kind of target, add a [`Target`]
    /// variant and a match arm here that returns the matching
    /// [`DeliveryOutcome`]. Worker targets are filled in by the trigger system
    /// in [`ChatManager::deliver_to_worker`].
    pub fn deliver(self: &Arc<Self>, project: &str, target: &Target, message: AgentMessage, from: &ForgeEvent) -> Result<DeliveryOutcome> {
        let chat = self.chat(project)?;
        match target {
            Target::Prime => {
                anyhow::ensure!(
                    self.projects().get(project).is_none_or(|p| p.archived_at.is_none()),
                    "the project is archived; restore it to deliver events to Prime"
                );
                Ok(self.deliver_prime(&chat, from.agent_text(&message.text), message.images, Some(from)))
            }
            Target::Worker { name, worktree } => self.deliver_to_worker(project, name, worktree.as_deref(), message, from),
        }
    }

    /// Deliver an event to a worker outside a run: a run of a one-node
    /// pipeline (see [`ChatManager::start_worker_run`]). `Queued` when the
    /// worker is busy (the node waits for its lock), else `Started`.
    pub(super) fn deliver_to_worker(&self, project: &str, worker: &str, worktree: Option<&str>, message: AgentMessage, from: &ForgeEvent) -> Result<DeliveryOutcome> {
        let busy = self.engine.projects().is_instance_busy(project, worker, worktree.unwrap_or(""));
        let run = self.start_worker_run(project, worker, worktree, from.agent_text(&message.text), None, from.cause.clone(), None)?;
        let target = Target::Worker { name: worker.into(), worktree: worktree.map(String::from) };
        self.engine.events().deliveries().delivered(project, &from.id, &target, if busy { "queued" } else { "started" }, !busy, Some(run.id));
        Ok(if busy { DeliveryOutcome::Queued } else { DeliveryOutcome::Started })
    }

    /// Run a worker turn outside a pipeline as a RUN of an embedded one-node
    /// pipeline (an agent node with `worker: <name>` and `prompt` as its message),
    /// in `worktree` or the main workspace. It shows up in the runs list with
    /// logs and cost, uses the worker's memory for that place and waits for the
    /// worker's lock when it is busy. `cause` is the trigger behind it (loop guard).
    #[allow(clippy::too_many_arguments)]
    pub fn start_worker_run(
        &self,
        project: &str,
        worker: &str,
        worktree: Option<&str>,
        prompt: String,
        label: Option<String>,
        cause: Option<crate::events::TriggerCause>,
        created_by: Option<String>,
    ) -> Result<crate::model::Run> {
        self.start_worker_run_with_outputs(project, worker, worktree, prompt, label, cause, created_by, Vec::new(), None, false)
    }

    /// [`ChatManager::start_worker_run`] with declared structured `outputs` (the
    /// node's outputs, also the run's outputs) and an `origin` for the run list
    /// (default: `trigger` / `event`). With `create_from_type`, a worker that doesn't exist yet is
    /// accepted when it is named like a built-in worker type: the node creates
    /// it from the type (any other unknown name is refused).
    #[allow(clippy::too_many_arguments)]
    pub fn start_worker_run_with_outputs(
        &self,
        project: &str,
        worker: &str,
        worktree: Option<&str>,
        prompt: String,
        label: Option<String>,
        cause: Option<crate::events::TriggerCause>,
        created_by: Option<String>,
        outputs: Vec<forge_pipeline::OutputSpec>,
        origin: Option<&str>,
        create_from_type: bool,
    ) -> Result<crate::model::Run> {
        let p = self.engine.projects().get(project).with_context(|| format!("project `{project}` not found"))?;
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
        let run = self
            .engine
            .start_run(crate::StartRunRequest {
                yaml: Some(spec.to_string()),
                arguments,
                label: Some(label.clone()),
                project: Some(project.to_string()),
                worktree: worktree.map(String::from),
                created_by,
                origin: Some(origin.unwrap_or(if cause.is_some() { "trigger" } else { "event" }).into()),
                trigger: cause,
                ..Default::default()
            })
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        self.log_run_started(project, &run.id, &run.pipeline_name, Some(label));
        Ok(run)
    }
}

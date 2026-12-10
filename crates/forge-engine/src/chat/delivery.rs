use super::*;
use crate::deliveries::DeliveryHow;

pub(super) enum Pending {
    User { text: String, author: String, images: Vec<ChatImage> },
    Forge { text: String },
    /// A [`ForgeEvent`] delivered to Prime (text already carries the event header), or another
    /// Forge message with images (a human answer with images).
    Event { text: String, images: Vec<PromptImage> },
}

/// A message on its way into a chat, for [`route`].
pub(super) enum Incoming<'a> {
    /// Typed by a user (or the overseer); `loaded` are its images, read for the prompt.
    User { text: &'a str, author: &'a str, images: &'a [ChatImage], loaded: Vec<PromptImage> },
    /// Written by Forge (a human answer, a notice); `event` marks a [`ForgeEvent`] message.
    /// Events and human answers can carry images.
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
            // An event, or a message with images (a human answer with images): kept with its images.
            if event.is_some() || !images.is_empty() {
                Pending::Event { text, images }
            } else {
                Pending::Forge { text }
            }
        }
    });
    if st.busy { Delivery::Queued } else { Delivery::Started }
}

impl ChatManager {
    /// A message from the human's reply to Prime (with the images of an answer): starts a turn
    /// when Prime is idle; steered into the running turn when possible, else queued for the next turn.
    pub(super) fn deliver_to_prime(self: &Arc<Self>, chat: &Arc<ProjectChat>, text: String, images: Vec<PromptImage>) {
        let first = text.lines().next().unwrap_or("").chars().take(120).collect::<String>();
        if self.deliver_prime(chat, text, images, None) == DeliveryOutcome::Steered {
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
                    DeliveryOutcome::Started => DeliveryHow::Started,
                    DeliveryOutcome::Steered => DeliveryHow::Steered,
                    _ => DeliveryHow::Queued,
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
    /// in [`crate::worker_runs::deliver_to_worker`].
    pub fn deliver(self: &Arc<Self>, project: &str, target: &Target, message: AgentMessage, from: &ForgeEvent) -> Result<DeliveryOutcome> {
        let chat = self.chat(project)?;
        match target {
            Target::Prime => {
                anyhow::ensure!(
                    self.projects().get(project).is_none_or(|p| p.archived_at.is_none()),
                    "the project is archived; restore it to deliver events to Prime"
                );
                Ok(self.deliver_prime(&chat, self.engine.event_text(from, &message.text), message.images, Some(from)))
            }
            Target::Worker { name, worktree } => self.deliver_to_worker(project, name, worktree.as_deref(), message, from),
        }
    }

    /// A callback for [`crate::worker_runs`]: show a worker run in the project's chat (the
    /// `run started` entry).
    pub fn run_logger<'a>(&'a self, project: &'a str) -> impl Fn(&crate::model::Run, &str) + 'a {
        move |run, label| self.log_run_started(project, &run.id, &run.pipeline_name, Some(label.to_string()))
    }

    /// [`crate::worker_runs::deliver_to_worker`], shown in the chat.
    pub(super) fn deliver_to_worker(&self, project: &str, worker: &str, worktree: Option<&str>, message: AgentMessage, from: &ForgeEvent) -> Result<DeliveryOutcome> {
        crate::worker_runs::deliver_to_worker(&self.engine, project, worker, worktree, message, from, &self.run_logger(project))
    }

    /// [`crate::worker_runs::start_worker_run`], shown in the chat.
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
        crate::worker_runs::start_worker_run(&self.engine, project, worker, worktree, prompt, label, cause, created_by, &self.run_logger(project))
    }

    /// [`crate::worker_runs::start_worker_run_with_outputs`], shown in the chat.
    pub fn start_worker_run_with_outputs(&self, spec: crate::worker_runs::WorkerRunSpec) -> Result<crate::model::Run> {
        let project = spec.project;
        crate::worker_runs::start_worker_run_with_outputs(&self.engine, spec, &self.run_logger(project))
    }
}

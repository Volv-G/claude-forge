//! Forge events: the shared interface between event producers (runs, questions,
//! schedules, webhooks, pages, agents) and consumers (triggers, pages, UIs, Prime).
//! See docs/events.md for the contract.

use crate::projects::ProjectStore;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

/// Longest event type name.
pub const MAX_TYPE_LEN: usize = 64;
/// The events file is rotated to `events.1.jsonl` beyond this size.
pub const ROTATE_BYTES: u64 = 10 * 1024 * 1024;
/// Largest `data` rendered into an agent message.
pub const MAX_DATA_IN_MESSAGE: usize = 4 * 1024;
/// Events larger than this (serialized) are refused.
pub const MAX_EVENT_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventSourceKind {
    Schedule,
    Webhook,
    Run,
    Page,
    Question,
    Manual,
    System,
}

impl EventSourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Schedule => "schedule",
            Self::Webhook => "webhook",
            Self::Run => "run",
            Self::Page => "page",
            Self::Question => "question",
            Self::Manual => "manual",
            Self::System => "system",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        serde_json::from_value(Value::String(s.to_string())).ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventSource {
    pub kind: EventSourceKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

impl EventSource {
    pub fn new(kind: EventSourceKind, id: impl Into<Option<String>>) -> Self {
        EventSource { kind, id: id.into() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
    User,
    Guest,
    Agent,
    System,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Actor {
    pub kind: ActorKind,
    pub name: String,
}

impl Actor {
    pub fn new(kind: ActorKind, name: impl Into<String>) -> Self {
        Actor { kind, name: name.into() }
    }
    pub fn system() -> Self {
        Actor::new(ActorKind::System, "forge")
    }
}

/// A direct recipient of an event.
///
/// JSON: `"prime"` or `{"worker": "coder", "worktree": "coder/x"}` (`worktree`
/// optional). Parsing also accepts the strings `"prime"`, `"worker:coder"` and
/// `"worker:coder@coder/x"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Prime,
    Worker { name: String, worktree: Option<String> },
}

impl Target {
    /// Parse the string forms. Worker names and worktree ids must be non-empty.
    pub fn parse(s: &str) -> Result<Target> {
        let s = s.trim();
        if s == "prime" {
            return Ok(Target::Prime);
        }
        let rest = s.strip_prefix("worker:").with_context(|| format!("invalid target `{s}` (use `prime`, `worker:<name>` or `worker:<name>@<worktree>`)"))?;
        let (name, worktree) = match rest.split_once('@') {
            Some((n, w)) => (n, Some(w)),
            None => (rest, None),
        };
        anyhow::ensure!(!name.trim().is_empty(), "invalid target `{s}`: empty worker name");
        anyhow::ensure!(worktree.is_none_or(|w| !w.trim().is_empty()), "invalid target `{s}`: empty worktree");
        Ok(Target::Worker { name: name.trim().into(), worktree: worktree.map(|w| w.trim().to_string()) })
    }

    /// The string form (`prime`, `worker:coder`, `worker:coder@coder/x`).
    pub fn label(&self) -> String {
        match self {
            Target::Prime => "prime".into(),
            Target::Worker { name, worktree: None } => format!("worker:{name}"),
            Target::Worker { name, worktree: Some(w) } => format!("worker:{name}@{w}"),
        }
    }
}

impl Serialize for Target {
    fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        match self {
            Target::Prime => ser.serialize_str("prime"),
            Target::Worker { name, worktree: None } => json!({"worker": name}).serialize(ser),
            Target::Worker { name, worktree: Some(w) } => json!({"worker": name, "worktree": w}).serialize(ser),
        }
    }
}

impl<'de> Deserialize<'de> for Target {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        match Value::deserialize(de)? {
            Value::String(s) => Target::parse(&s).map_err(D::Error::custom),
            Value::Object(m) => {
                let name = m.get("worker").and_then(Value::as_str).filter(|n| !n.trim().is_empty()).ok_or_else(|| D::Error::custom("target object needs a `worker` name"))?;
                let worktree = match m.get("worktree") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(w)) if !w.trim().is_empty() => Some(w.clone()),
                    Some(_) => return Err(D::Error::custom("`worktree` must be a non-empty string")),
                };
                Ok(Target::Worker { name: name.to_string(), worktree })
            }
            _ => Err(D::Error::custom("a target is `\"prime\"`, a `worker:...` string or {\"worker\": name}")),
        }
    }
}

/// Which trigger caused an event or run (loop guard, see docs/triggers.md):
/// events produced by runs/turns a trigger started carry the trigger's id and
/// the length of the trigger chain so far.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerCause {
    pub trigger: String,
    pub depth: u32,
}

fn default_data() -> Value {
    Value::Null
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForgeEvent {
    /// UUID; assigned by `publish` when empty.
    #[serde(default)]
    pub id: String,
    pub project: String,
    /// Set by `publish` (to now) when the event comes without one.
    #[serde(default = "Utc::now")]
    pub ts: DateTime<Utc>,
    pub source: EventSource,
    /// Dotted name, `^[a-z][a-z0-9_]*(\.[a-z0-9_]+)+$`, at most 64 chars.
    pub r#type: String,
    #[serde(default = "default_data")]
    pub data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<Actor>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<Target>,
    /// Set when a trigger (transitively) caused this event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<TriggerCause>,
}

impl ForgeEvent {
    pub fn new(project: &str, source: EventSource, r#type: &str, data: Value) -> Self {
        ForgeEvent {
            id: uuid::Uuid::new_v4().to_string(),
            project: project.into(),
            ts: Utc::now(),
            source,
            r#type: r#type.into(),
            data,
            actor: None,
            targets: vec![],
            cause: None,
        }
    }

    pub fn with_cause(mut self, cause: Option<TriggerCause>) -> Self {
        self.cause = cause;
        self
    }

    pub fn with_actor(mut self, actor: Actor) -> Self {
        self.actor = Some(actor);
        self
    }

    pub fn with_targets(mut self, targets: Vec<Target>) -> Self {
        self.targets = targets;
        self
    }

    /// `[event <type> from <kind>/<id> by <actor>]`
    pub fn header(&self) -> String {
        let mut s = format!("[event {} from {}", self.r#type, self.source.kind.as_str());
        if let Some(id) = &self.source.id {
            s.push_str(&format!("/{id}"));
        }
        if let Some(a) = &self.actor {
            s.push_str(&format!(" by {} ({})", a.name, serde_json::to_value(a.kind).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default()));
        }
        s.push(']');
        s
    }

    /// The text an agent receives: header, the given text, and the compact data (clipped).
    pub fn agent_text(&self, text: &str) -> String {
        let mut s = self.header();
        let text = text.trim();
        if !text.is_empty() {
            s.push(' ');
            s.push_str(text);
        }
        if !self.data.is_null() {
            let data = self.data.to_string();
            s.push('\n');
            s.push_str(&clip(&data, MAX_DATA_IN_MESSAGE));
        }
        s
    }
}

fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… (truncated)", &s[..end])
}

/// `^[a-z][a-z0-9_]*(\.[a-z0-9_]+)+$`, at most [`MAX_TYPE_LEN`] characters.
pub fn valid_event_type(t: &str) -> bool {
    if t.is_empty() || t.len() > MAX_TYPE_LEN {
        return false;
    }
    let mut parts = t.split('.');
    let first = parts.next().unwrap_or("");
    let ok_first = first.chars().next().is_some_and(|c| c.is_ascii_lowercase()) && first.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    let mut rest = 0;
    for p in parts {
        rest += 1;
        if p.is_empty() || !p.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
            return false;
        }
    }
    ok_first && rest >= 1
}

/// What happened to an event delivered to a target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", content = "reason", rename_all = "snake_case")]
pub enum DeliveryOutcome {
    /// The agent was idle: the event started a new turn.
    Started,
    /// The agent was busy: the event went into the running turn.
    Steered,
    /// The agent was busy but couldn't take it: queued for the next turn.
    Queued,
    /// This kind of target cannot be delivered to (yet); the text says why.
    Unsupported(String),
}

impl DeliveryOutcome {
    pub fn describe(&self) -> String {
        match self {
            Self::Started => "started a turn".into(),
            Self::Steered => "steered into the running turn".into(),
            Self::Queued => "queued for the next turn".into(),
            Self::Unsupported(why) => format!("not delivered: {why}"),
        }
    }
}

/// Filter for [`Events::recent`].
#[derive(Debug, Clone, Default)]
pub struct EventFilter {
    /// Keep events whose type starts with this (e.g. `run.` or `run.finished`).
    pub type_prefix: Option<String>,
    pub source: Option<EventSourceKind>,
}

/// The event bus: validates, persists (per project) and broadcasts events.
pub struct Events {
    projects: Arc<ProjectStore>,
    tx: broadcast::Sender<ForgeEvent>,
    /// Serializes appends and rotation.
    write: Mutex<()>,
    rotate_at: u64,
    deliveries: crate::deliveries::Deliveries,
}

impl Events {
    pub fn new(projects: Arc<ProjectStore>) -> Arc<Self> {
        Self::with_rotation(projects, ROTATE_BYTES)
    }

    pub fn with_rotation(projects: Arc<ProjectStore>, rotate_at: u64) -> Arc<Self> {
        let (tx, _) = broadcast::channel(1024);
        Arc::new(Events { projects, tx, write: Mutex::new(()), rotate_at, deliveries: Default::default() })
    }

    fn path(&self, project: &str, n: u32) -> PathBuf {
        let dir = self.projects.dir(project);
        if n == 0 { dir.join("events.jsonl") } else { dir.join(format!("events.{n}.jsonl")) }
    }

    /// Validate, complete (id), persist and broadcast an event. Returns the stored event.
    pub fn publish(&self, mut ev: ForgeEvent) -> Result<ForgeEvent> {
        anyhow::ensure!(valid_event_type(&ev.r#type), "invalid event type `{}`: use dotted lowercase names like `page.click` (max {MAX_TYPE_LEN} chars)", ev.r#type);
        anyhow::ensure!(self.projects.get(&ev.project).is_some(), "project `{}` not found", ev.project);
        if ev.id.trim().is_empty() {
            ev.id = uuid::Uuid::new_v4().to_string();
        }
        let line = serde_json::to_string(&ev)?;
        anyhow::ensure!(line.len() <= MAX_EVENT_BYTES, "event is too large ({} bytes, max {MAX_EVENT_BYTES})", line.len());
        {
            let _g = self.write.lock().unwrap();
            let path = self.path(&ev.project, 0);
            if std::fs::metadata(&path).is_ok_and(|m| m.len() >= self.rotate_at) {
                let _ = std::fs::rename(&path, self.path(&ev.project, 1));
            }
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&path).context("can't write the events file")?;
            writeln!(f, "{line}")?;
        }
        // Recorded before the broadcast: the delivery watcher updates these records.
        if ev.source.kind == EventSourceKind::Page && !ev.targets.is_empty() {
            if let Some(page) = &ev.source.id {
                self.deliveries.sent(&ev.project, page, &ev.id, &ev.r#type, &ev.targets);
            }
        }
        let _ = self.tx.send(ev.clone());
        Ok(ev)
    }

    /// Delivery status of page events (see [`crate::deliveries`]).
    pub fn deliveries(&self) -> &crate::deliveries::Deliveries {
        &self.deliveries
    }

    /// Like `publish`, but only logs failures (for producers that can't act on them).
    pub fn emit(&self, ev: ForgeEvent) {
        if let Err(e) = self.publish(ev) {
            tracing::warn!("event not published: {e:#}");
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ForgeEvent> {
        self.tx.subscribe()
    }

    /// The newest `limit` events of a project matching the filter, oldest first.
    pub fn recent(&self, project: &str, limit: usize, filter: &EventFilter) -> Vec<ForgeEvent> {
        let mut out: Vec<ForgeEvent> = Vec::new();
        for n in [1u32, 0] {
            let Ok(text) = std::fs::read_to_string(self.path(project, n)) else { continue };
            for line in text.lines().filter(|l| !l.trim().is_empty()) {
                let Ok(ev) = serde_json::from_str::<ForgeEvent>(line) else { continue };
                if filter.type_prefix.as_deref().is_some_and(|p| !ev.r#type.starts_with(p)) || filter.source.is_some_and(|k| ev.source.kind != k) {
                    continue;
                }
                out.push(ev);
            }
        }
        let skip = out.len().saturating_sub(limit);
        out.drain(..skip);
        out
    }

    // -- events Forge itself produces ------------------------------------------

    /// `run.finished` / `run.failed` / `run.cancelled` for a run of a project.
    pub fn emit_run_finished(&self, run: &crate::model::Run) {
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
            if s.len() <= 2000 { run.outputs.clone() } else { Value::String(clip(&s, 2000)) }
        };
        let data = json!({
            "run_id": run.id, "pipeline": run.pipeline_name, "label": run.label, "status": status,
            "outputs": outputs, "worktree": run.worktree, "origin": run.origin, "error": run.error,
        });
        self.emit(
            ForgeEvent::new(project, EventSource::new(EventSourceKind::Run, Some(run.id.clone())), ty, data)
                .with_actor(Actor::system())
                .with_cause(run.trigger.clone()),
        );
    }

    /// `question.answered` / `question.dismissed` for a question of a project.
    pub fn emit_question(&self, q: &crate::questions::Question) {
        use crate::questions::QuestionStatus;
        let Some(project) = q.project.as_deref() else { return };
        let ty = match q.status {
            QuestionStatus::Answered => "question.answered",
            QuestionStatus::Dismissed => "question.dismissed",
            _ => return,
        };
        let answer = match q.status {
            QuestionStatus::Answered => q.answer.as_ref().map(|a| a.display()),
            _ => q.explanation.clone(),
        };
        let data = json!({
            "question_id": q.id, "question": q.question, "answer": answer, "run_id": q.run_id,
            "prime": q.asker.is_prime(), "worker": q.asker.worker,
        });
        let actor = q.resolved_by.as_deref().map(|n| Actor::new(ActorKind::User, n)).unwrap_or_else(Actor::system);
        self.emit(ForgeEvent::new(project, EventSource::new(EventSourceKind::Question, Some(q.id.clone())), ty, data).with_actor(actor));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(tag: &str) -> (Arc<ProjectStore>, String, PathBuf) {
        let root = std::env::temp_dir().join(format!("forge-events-{tag}-{}", rand::random::<u32>()));
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let ps = Arc::new(ProjectStore::open(&root.join("data")).unwrap());
        let p = ps.create("Demo", None, &ws, None).unwrap();
        (ps, p.id, root)
    }

    fn ev(project: &str, ty: &str) -> ForgeEvent {
        ForgeEvent::new(project, EventSource::new(EventSourceKind::Manual, None), ty, json!({"n": 1}))
    }

    #[test]
    fn target_serde_forms() {
        assert_eq!(serde_json::to_value(Target::Prime).unwrap(), json!("prime"));
        let w = Target::Worker { name: "coder".into(), worktree: Some("coder/x".into()) };
        assert_eq!(serde_json::to_value(&w).unwrap(), json!({"worker": "coder", "worktree": "coder/x"}));
        assert_eq!(serde_json::to_value(Target::Worker { name: "coder".into(), worktree: None }).unwrap(), json!({"worker": "coder"}));
        for (input, want) in [
            (json!("prime"), Target::Prime),
            (json!("worker:coder"), Target::Worker { name: "coder".into(), worktree: None }),
            (json!("worker:coder@coder/x"), w.clone()),
            (json!({"worker": "coder", "worktree": "coder/x"}), w.clone()),
            (json!({"worker": "coder", "worktree": null}), Target::Worker { name: "coder".into(), worktree: None }),
        ] {
            assert_eq!(serde_json::from_value::<Target>(input.clone()).unwrap(), want, "{input}");
            // round trip
            assert_eq!(serde_json::from_value::<Target>(serde_json::to_value(&want).unwrap()).unwrap(), want);
        }
        for bad in [json!("worker:"), json!("worker:@x"), json!("worker:a@"), json!("nobody"), json!({"worktree": "x"}), json!(5), json!({"worker": "a", "worktree": 3})] {
            assert!(serde_json::from_value::<Target>(bad.clone()).is_err(), "{bad}");
        }
        assert_eq!(w.label(), "worker:coder@coder/x");
        assert_eq!(Target::parse(&w.label()).unwrap(), w);
    }

    #[test]
    fn event_round_trip_and_defaults() {
        let e = ev("demo", "page.click").with_actor(Actor::new(ActorKind::Guest, "g")).with_targets(vec![Target::Prime]);
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["source"], json!({"kind": "manual"}));
        assert_eq!(v["actor"], json!({"kind": "guest", "name": "g"}));
        assert_eq!(v["targets"], json!(["prime"]));
        assert_eq!(serde_json::from_value::<ForgeEvent>(v).unwrap(), e);
        let min: ForgeEvent = serde_json::from_value(json!({"project": "p", "source": {"kind": "webhook", "id": "w1"}, "type": "webhook.received"})).unwrap();
        assert!(min.id.is_empty() && min.data.is_null() && min.targets.is_empty() && min.actor.is_none());
        assert!(serde_json::from_value::<ForgeEvent>(json!({"project": "p", "source": {"kind": "bogus"}, "type": "a.b"})).is_err());
    }

    #[test]
    fn event_type_validation() {
        for ok in ["run.finished", "page.click", "a.b", "webhook.received", "x1_y.z_2.w", "schedule.tick"] {
            assert!(valid_event_type(ok), "{ok}");
        }
        let long = format!("a.{}", "b".repeat(63));
        for bad in ["", "run", "Run.finished", "run.", ".run", "run..x", "1run.x", "_run.x", "run.Finished", "run.fin-ished", "run finished.x", &long] {
            assert!(!valid_event_type(bad), "{bad}");
        }
        assert!(valid_event_type(&format!("a.{}", "b".repeat(62))));
    }

    #[test]
    fn agent_text_format_and_clipping() {
        let e = ForgeEvent::new("p", EventSource::new(EventSourceKind::Page, Some("home".into())), "page.click", json!({"el": "ok"})).with_actor(Actor::new(ActorKind::User, "ann"));
        assert_eq!(e.agent_text("clicked"), "[event page.click from page/home by ann (user)] clicked\n{\"el\":\"ok\"}");
        let mut big = e.clone();
        big.data = json!({"x": "é".repeat(5000)});
        assert!(big.agent_text("").len() < MAX_DATA_IN_MESSAGE + 200);
        let bare = ev("p", "manual.ping");
        assert!(bare.header().starts_with("[event manual.ping from manual]"));
    }

    #[test]
    fn publish_persists_broadcasts_and_recent_filters() {
        let (ps, id, root) = store("pub");
        let bus = Events::new(ps);
        let mut rx = bus.subscribe();
        let mut e = ev(&id, "page.click");
        e.id.clear();
        let stored = bus.publish(e).unwrap();
        assert!(!stored.id.is_empty());
        assert_eq!(rx.try_recv().unwrap(), stored);
        bus.publish(ForgeEvent::new(&id, EventSource::new(EventSourceKind::Run, Some("r1".into())), "run.finished", json!({}))).unwrap();
        bus.publish(ev(&id, "page.submit")).unwrap();
        let all = bus.recent(&id, 10, &EventFilter::default());
        assert_eq!(all.len(), 3);
        assert_eq!(all[0], stored);
        let pages = bus.recent(&id, 10, &EventFilter { type_prefix: Some("page.".into()), source: None });
        assert_eq!(pages.len(), 2);
        let runs = bus.recent(&id, 10, &EventFilter { type_prefix: None, source: Some(EventSourceKind::Run) });
        assert_eq!(runs.len(), 1);
        let last = bus.recent(&id, 1, &EventFilter::default());
        assert_eq!(last[0].r#type, "page.submit");
        assert!(bus.publish(ev(&id, "bad")).is_err());
        assert!(bus.publish(ev("nope", "page.click")).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rotation_keeps_history_readable() {
        let (ps, id, root) = store("rot");
        let bus = Events::with_rotation(ps.clone(), 1000);
        for i in 0..12 {
            let mut e = ev(&id, "page.click");
            e.data = json!({"i": i, "pad": "x".repeat(40)});
            bus.publish(e).unwrap();
        }
        assert!(ps.dir(&id).join("events.1.jsonl").exists());
        let all = bus.recent(&id, 100, &EventFilter::default());
        assert!(all.len() >= 2 && all.len() <= 12, "{}", all.len());
        assert_eq!(all.last().unwrap().data["i"], 11);
        let _ = std::fs::remove_dir_all(&root);
    }
}

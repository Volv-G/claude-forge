//! Who sends events and who receives them: sources, actors, targets and trigger causes.

use anyhow::{Context, Result};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventSourceKind {
    Backlog,
    Schedule,
    Webhook,
    Run,
    Page,
    Question,
    Pin,
    Improvement,
    /// A human review (docs/design/human-review.md).
    Review,
    /// An access grant (docs/design/access-grants.md).
    Grant,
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
            Self::Pin => "pin",
            Self::Backlog => "backlog",
            Self::Improvement => "improvement",
            Self::Review => "review",
            Self::Grant => "grant",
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
        let rest = s.strip_prefix("worker:").with_context(|| format!("invalid target `{s}` (use `prime`, `worker:<role>` or `worker:<role>@<worktree>`)"))?;
        let (name, worktree) = match rest.split_once('@') {
            Some((n, w)) => (n, Some(w)),
            None => (rest, None),
        };
        anyhow::ensure!(!name.trim().is_empty(), "invalid target `{s}`: empty role name");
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

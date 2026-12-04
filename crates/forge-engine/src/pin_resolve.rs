//! Pins meet the live system (docs/design/pins.md sections 3.3 and 4): checking that a parsed
//! ref's target exists (and filling in a message's `ts`) when something is pinned, and the
//! `PinView` with live facts when pins are listed. Upper layer: it needs the chats and the run
//! registry, which the pins store may not import. It only reads; it never starts anything.
//!
//! The list view reads no file apart from `pins.json`: run and execution facts come from the run
//! registry's memory, and chat entries from the chats' in-memory transcripts. Excerpts (chat and
//! log text) are added only for a single pin (`detail`).

use crate::chat::{ChatKind, ChatManager};
use crate::engine::{Engine, EngineError};
use crate::model::{LogBody, LogEntry, RunSummary};
use crate::pins::parse::Parsed;
use crate::pins::{clip_chars, Pin, PinError, PinTarget, Scope};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// Longest excerpt in a [`PinView`].
pub const EXCERPT_CHARS: usize = 300;
/// Longest title made from an excerpt.
const TITLE_EXCERPT_CHARS: usize = 80;

/// A checked target, and a title better than the structural default when there is one.
#[derive(Debug, Clone, PartialEq)]
pub struct Prepared {
    pub target: PinTarget,
    pub title: Option<String>,
}

pub struct PinResolver {
    engine: Engine,
    chat: Arc<ChatManager>,
}

/// (kind, author, text) of a chat entry.
fn describe(chat_id: &str, e: &LogEntry) -> (&'static str, String, Option<String>) {
    match &e.body {
        LogBody::UserMessage { text, author, .. } => ("user", author.clone().unwrap_or_else(|| "user".into()), Some(text.clone())),
        LogBody::AgentText { text } => (
            match ChatKind::of(chat_id) {
                ChatKind::Prime => "prime",
                ChatKind::Overseer => "overseer",
            },
            match ChatKind::of(chat_id) {
                ChatKind::Prime => "prime".to_string(),
                ChatKind::Overseer => "overseer".to_string(),
            },
            Some(text.clone()),
        ),
        LogBody::Notice { text, .. } => ("notice", "forge".into(), Some(text.clone())),
        _ => ("entry", "forge".into(), None),
    }
}

/// The text of an execution log entry that is worth showing.
fn log_text(e: &LogEntry) -> Option<String> {
    match &e.body {
        LogBody::AgentText { text } | LogBody::UserMessage { text, .. } | LogBody::Stdout { text } | LogBody::Stderr { text } | LogBody::System { text } => Some(text.clone()),
        _ => None,
    }
}

fn excerpt(text: &str, max: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    clip_chars(&flat, max)
}

fn not_found(e: EngineError) -> PinError {
    PinError::NotFound(e.to_string())
}

impl PinResolver {
    pub fn new(chat: Arc<ChatManager>) -> Arc<Self> {
        Arc::new(PinResolver { engine: chat.engine().clone(), chat })
    }

    /// A run of a project scope must belong to the project; the overseer scope may point anywhere.
    fn run_in_scope(&self, scope: &Scope, run_id: &str) -> Result<crate::model::Run, PinError> {
        let run = self.engine.get_run(run_id).map_err(not_found)?;
        if let Scope::Project(p) = scope {
            if run.project_id.as_deref() != Some(p.as_str()) {
                return Err(PinError::NotFound(format!("run `{run_id}` not found in project `{p}`")));
            }
        }
        Ok(run)
    }

    /// Check what a ref parsed to against the live system. `Prepared::target` has the `ts` of
    /// messages and log entries filled in, and `chat:last` resolved to a seq.
    pub fn prepare(&self, scope: &Scope, parsed: Parsed) -> Result<Prepared, PinError> {
        let target = match parsed {
            Parsed::Target(t) => t,
            Parsed::ChatLast { chat, user_only } => {
                let c = self.chat.chat(&chat).map_err(|e| PinError::NotFound(format!("{e:#}")))?;
                let e = c.latest(user_only).ok_or_else(|| PinError::NotFound(format!("no {} message in this chat yet", if user_only { "user" } else { "agent" })))?;
                PinTarget::ChatMessage { chat, seq: e.seq, ts: None }
            }
        };
        match target {
            PinTarget::ChatMessage { chat, seq, .. } => {
                if let Scope::Project(p) = scope {
                    if &chat != p {
                        return Err(PinError::Invalid(format!("pins of project `{p}` can only point into its own chat")));
                    }
                } else if ChatKind::of(&chat) == ChatKind::Prime && !self.engine.projects().exists(&chat) {
                    return Err(PinError::NotFound(format!("project `{chat}` not found")));
                }
                let c = self.chat.chat(&chat).map_err(|e| PinError::NotFound(format!("{e:#}")))?;
                let e = c.entry(seq).ok_or_else(|| PinError::NotFound(format!("message #{seq} not found in this chat")))?;
                let (_, author, text) = describe(&chat, &e);
                let title = text.map(|t| format!("{author}: {}", excerpt(&t, TITLE_EXCERPT_CHARS)));
                Ok(Prepared { target: PinTarget::ChatMessage { chat, seq, ts: Some(e.ts) }, title })
            }
            PinTarget::Run { run_id } => {
                let run = self.run_in_scope(scope, &run_id)?;
                let title = Some(clip_chars(&match &run.label {
                    Some(l) => format!("{} · {l}", run.pipeline_name),
                    None => format!("{} · {}", run.pipeline_name, run.id),
                }, crate::pins::MAX_TITLE_CHARS));
                Ok(Prepared { target: PinTarget::Run { run_id }, title })
            }
            PinTarget::Execution { run_id, exec_id } => {
                let run = self.run_in_scope(scope, &run_id)?;
                let e = run.executions.get(&exec_id).ok_or_else(|| PinError::NotFound(format!("execution `{exec_id}` not found in run `{run_id}`")))?;
                let title = Some(clip_chars(&format!("{} · {}", run.pipeline_name, e.name), crate::pins::MAX_TITLE_CHARS));
                Ok(Prepared { target: PinTarget::Execution { run_id, exec_id }, title })
            }
            PinTarget::LogEntry { run_id, exec_id, seq, .. } => {
                let run = self.run_in_scope(scope, &run_id)?;
                let exec = run.executions.get(&exec_id).ok_or_else(|| PinError::NotFound(format!("execution `{exec_id}` not found in run `{run_id}`")))?;
                let log = self.engine.read_log(&run_id, &exec_id).map_err(not_found)?;
                let e = log.iter().find(|e| e.seq == seq).ok_or_else(|| PinError::NotFound(format!("entry #{seq} not found in the log of `{exec_id}`")))?;
                let title = Some(match log_text(e) {
                    Some(t) => format!("{}: {}", exec.name, excerpt(&t, TITLE_EXCERPT_CHARS)),
                    None => format!("{} #{seq}", exec.name),
                });
                Ok(Prepared { target: PinTarget::LogEntry { run_id, exec_id, seq, ts: Some(e.ts) }, title })
            }
            t @ (PinTarget::Github { .. } | PinTarget::Url { .. }) => Ok(Prepared { target: t, title: None }),
        }
    }

    /// The pins with live facts: `{...pin, href, missing, resolved}`. With `detail` (a single
    /// pin) chat and log entries also carry an excerpt.
    pub fn views(&self, pins: &[Pin], detail: bool) -> Vec<Value> {
        let runs: HashMap<String, RunSummary> = if pins.iter().any(|p| matches!(p.target, PinTarget::Run { .. } | PinTarget::Execution { .. } | PinTarget::LogEntry { .. })) {
            self.engine.list_runs().into_iter().map(|r| (r.id.clone(), r)).collect()
        } else {
            HashMap::new()
        };
        pins.iter().map(|p| self.view_with(p, detail, &runs)).collect()
    }

    pub fn view(&self, pin: &Pin, detail: bool) -> Value {
        self.views(std::slice::from_ref(pin), detail).pop().unwrap_or(Value::Null)
    }

    fn view_with(&self, pin: &Pin, detail: bool, runs: &HashMap<String, RunSummary>) -> Value {
        let (exists, resolved) = self.resolve(&pin.target, detail, runs);
        let mut v = serde_json::to_value(pin).unwrap_or(Value::Null);
        if let Some(o) = v.as_object_mut() {
            o.insert("href".into(), json!(pin.target.href()));
            o.insert("missing".into(), json!(!exists));
            o.insert("resolved".into(), Value::Object(resolved));
        }
        v
    }

    /// (does the target still exist, the resolved facts).
    fn resolve(&self, target: &PinTarget, detail: bool, runs: &HashMap<String, RunSummary>) -> (bool, Map<String, Value>) {
        let mut out = Map::new();
        let exists = match target {
            PinTarget::ChatMessage { chat, seq, ts } => match self.chat.chat(chat).ok().and_then(|c| c.entry(*seq)) {
                Some(e) if ts.is_none_or(|t| t == e.ts) => {
                    let (kind, author, text) = describe(chat, &e);
                    out.insert("kind".into(), json!(kind));
                    out.insert("author".into(), json!(author));
                    if detail {
                        if let Some(t) = text {
                            out.insert("excerpt".into(), json!(excerpt(&t, EXCERPT_CHARS)));
                        }
                    }
                    true
                }
                _ => false,
            },
            PinTarget::Run { run_id } => match runs.get(run_id) {
                Some(r) => {
                    out.insert("pipeline".into(), json!(r.pipeline_name));
                    out.insert("label".into(), json!(r.label));
                    out.insert("status".into(), json!(r.status));
                    out.insert("started_at".into(), json!(r.created_at));
                    out.insert("finished_at".into(), json!(r.ended_at));
                    out.insert("project".into(), json!(r.project_id));
                    true
                }
                None => false,
            },
            PinTarget::Execution { run_id, exec_id } | PinTarget::LogEntry { run_id, exec_id, .. } => {
                let exec = if runs.contains_key(run_id) { self.engine.get_run(run_id).ok().and_then(|r| r.executions.get(exec_id).cloned()) } else { None };
                match exec {
                    Some(e) => {
                        out.insert("node".into(), json!(e.name));
                        out.insert("status".into(), json!(e.status));
                        out.insert("worker".into(), json!(e.agent.as_ref().and_then(|a| a.worker.clone())));
                        match target {
                            PinTarget::LogEntry { seq, ts, .. } if detail => match self.engine.read_log(run_id, exec_id).ok().and_then(|l| l.into_iter().find(|x| x.seq == *seq)) {
                                Some(entry) if ts.is_none_or(|t| t == entry.ts) => {
                                    if let Some(t) = log_text(&entry) {
                                        out.insert("excerpt".into(), json!(excerpt(&t, EXCERPT_CHARS)));
                                    }
                                    true
                                }
                                _ => false,
                            },
                            _ => true,
                        }
                    }
                    None => false,
                }
            }
            PinTarget::Github { .. } | PinTarget::Url { .. } => true,
        };
        (exists, out)
    }
}


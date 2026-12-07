//! Project chats: the user talks to the project's **Prime** agent.
//!
//! Each user message (or Forge notification) becomes a Prime *turn*: a
//! `claude -p` invocation that resumes Prime's session, with Forge's MCP
//! server attached so Prime can design, save and run pipelines. Messages that
//! arrive while a turn is running *steer* it (written into the live session);
//! only if the turn is already finishing are they queued for the next turn.
//! Forge's own notifications (run finished, event deliveries, answers, deploy
//! outcomes...) take the same path, keeping their `[forge]` / `[event ...]`
//! prefixes; a steered one is shown as a `notice` entry with `steer: true`.
//! Steered messages the turn never answered are queued again (see [`SteerTrack`]).
//! The transcript is appended to `<project>/chat.jsonl` as [`LogEntry`]s.
//!
//! Runs that Prime starts are followed: node completions become
//! `notice` entries (intermediate results, no tokens spent), and when the run
//! finishes Prime receives a `[forge]` message so it can report the outcome.

use crate::engine::{Engine, GlobalEvent};
use crate::error::ChatError;
use crate::events::{DeliveryOutcome, ForgeEvent, Target};
use crate::model::{AgentInfo, ChatImage, NoticeLevel, ExecKind, ExecStatus, Execution, LogBody, LogEntry, RunStatus, RunSummary};
use crate::projects::{PrimeInfo, Project, ProjectStore};
use crate::turn::{self, TurnCtx, TurnState, TurnStatus, Verdict};
use crate::runtime::{CostFold, AgentError, AgentIo, AgentMessage, AgentRequest, AgentSink, PromptImage};
use anyhow::{Context, Result};
use chrono::Utc;
use indexmap::IndexMap;
use serde::Serialize;
use crate::text::{first_line, fmt_duration, truncate};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

/// Prime's standing instructions (appended to Claude Code's system prompt).
pub const PRIME_PROMPT: &str = include_str!("../prime_prompt.md");

/// Chat id of the overseer (see docs/overseer.md). Not a valid project id, so it never clashes.
pub const OVERSEER_ID: &str = "_overseer";

/// What differs between the two kinds of chat: Prime (one per project) and the overseer (one
/// for the whole server, id [`OVERSEER_ID`]). Everything that used to branch on the id asks
/// the profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatKind {
    Prime,
    Overseer,
}

impl ChatKind {
    pub fn of(chat_id: &str) -> ChatKind {
        if chat_id == OVERSEER_ID {
            ChatKind::Overseer
        } else {
            ChatKind::Prime
        }
    }

    /// The agent's name in notices ("Prime ended ...", "The overseer ended ...").
    fn who(self) -> &'static str {
        match self {
            ChatKind::Prime => "Prime",
            ChatKind::Overseer => "The overseer",
        }
    }

    /// [`Self::who`] inside a sentence.
    fn who_inline(self) -> &'static str {
        match self {
            ChatKind::Prime => "Prime",
            ChatKind::Overseer => "the overseer",
        }
    }

    /// The name of the MCP server in the agent's config.
    fn mcp_server(self) -> &'static str {
        match self {
            ChatKind::Prime => "forge",
            ChatKind::Overseer => "overseer",
        }
    }

    /// The last segment of the chat's MCP endpoint (`/mcp/<segment>`).
    fn mcp_segment(self, chat_id: &str) -> &str {
        match self {
            ChatKind::Prime => chat_id,
            ChatKind::Overseer => "overseer",
        }
    }

    /// The scope its questions are kept in.
    fn question_scope(self, chat_id: &str) -> &str {
        match self {
            ChatKind::Prime => chat_id,
            ChatKind::Overseer => crate::questions::OVERSEER_SCOPE,
        }
    }

    /// The name of the agent session in Claude Code.
    fn session_name(self, chat_id: &str) -> String {
        match self {
            ChatKind::Prime => format!("forge prime {chat_id}"),
            ChatKind::Overseer => "forge overseer".to_string(),
        }
    }

    /// Allowed tools and permission mode (Prime's depend on whether it may edit).
    fn tools(self, can_edit: bool) -> (Vec<String>, Option<String>) {
        match self {
            ChatKind::Prime => prime_access(can_edit),
            ChatKind::Overseer => (OVERSEER_TOOLS.iter().map(|s| s.to_string()).collect(), None),
        }
    }

    /// Whether the chat exists without a project behind it.
    fn is_standalone(self) -> bool {
        self == ChatKind::Overseer
    }

    /// The chat's transcript file inside its folder (Prime's is the project's own).
    fn log_file(self) -> Option<&'static str> {
        match self {
            ChatKind::Prime => None,
            ChatKind::Overseer => Some("overseer.jsonl"),
        }
    }
}

/// The overseer's standing instructions.
pub const OVERSEER_PROMPT: &str = include_str!("../overseer_prompt.md");

/// The overseer's tools: its own MCP server and read-only access to the default workspace.
const OVERSEER_TOOLS: &[&str] = &["mcp__overseer", "Read", "Glob", "Grep", "WebSearch", "WebFetch", "TodoWrite"];

/// Tools Prime may use without a prompt: Forge's MCP server and read-only
/// workspace access. Everything else is denied (headless).
const PRIME_TOOLS: &[&str] = &["mcp__forge", "Read", "Glob", "Grep", "WebSearch", "WebFetch", "TodoWrite"];
/// Added when the project lets Prime edit its workspace.
const PRIME_EDIT_TOOLS: &[&str] = &["Edit", "Write", "NotebookEdit", "Bash"];

/// Allowed tools and permission mode for a Prime turn.
///
/// Editing uses `bypassPermissions`, not `acceptEdits`: on the server the
/// workspace is typically inside another Windows user's profile, which Claude
/// Code treats as sensitive under `acceptEdits`, so every edit would be denied
/// (nobody can answer a prompt headless). The tool list still bounds what
/// Prime can use.
fn prime_access(can_edit: bool) -> (Vec<String>, Option<String>) {
    let mut tools: Vec<String> = PRIME_TOOLS.iter().map(|s| s.to_string()).collect();
    if can_edit {
        tools.extend(PRIME_EDIT_TOOLS.iter().map(|s| s.to_string()));
        (tools, Some("bypassPermissions".into()))
    } else {
        (tools, None)
    }
}

/// What a finished Prime turn reports to whoever is interested (the overseer).
#[derive(Debug, Clone)]
pub struct TurnEnd {
    /// Chat id: a project id, or [OVERSEER_ID].
    pub project: String,
    /// The turn handled a message written by the overseer.
    pub from_overseer: bool,
    /// The last thing the agent said.
    pub reply: String,
    pub ok: bool,
}

pub type TurnHook = Arc<dyn Fn(TurnEnd) + Send + Sync>;

/// Lines for the "This project" section of Prime's prompt, by project id (e.g. one line per open
/// backlog). Set by whoever owns the data; chat doesn't import it.
pub type ProjectContext = Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>;

/// Public, minimal activity of an event target (`working` / `idle`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TargetState {
    pub target: String,
    pub state: &'static str,
    pub queued: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ChatStatus {
    pub busy: bool,
    pub queued: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// The agent's own cost (all its turns).
    pub total_cost_usd: f64,
    /// Cost of all runs of the project (every worker and agent node, deleted or not);
    /// the project total is `total_cost_usd + runs_cost_usd`.
    pub runs_cost_usd: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// How the latest turn ended (see docs/turns.md).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_turn: Option<TurnStatus>,
    /// Approximate size of the agent's context (tokens): the input of the last
    /// model call of its latest turn. Unknown after a restart, a reset or a compaction.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u64>,
    /// A `/compact` turn is running.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub compacting: bool,
    /// The turn waits for the Claude usage limit to reset (docs/design/usage-limits.md section 7.2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held_until: Option<chrono::DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatEvent {
    Entry { entry: LogEntry },
    Status { status: ChatStatus },
    Run { run: RunSummary },
    /// The project's stored state changed (`workers` | `pipelines` | `settings`).
    Project { reason: String },
    /// A question asked of the user was opened, answered, dismissed or cancelled.
    Question { question: crate::questions::Question },
    /// A human review was opened, commented on, decided or cancelled.
    Review { review: crate::reviews::Review },
    /// An event was published on the project's event bus (JSON: `{"type": "forge_event", "event": {...}}`).
    ForgeEvent { event: ForgeEvent },
}

/// What happened to a user message sent to Prime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// Prime was idle: the message starts a new turn.
    Started,
    /// Prime was busy and the message went into the running turn.
    Steered,
    /// Prime was busy but the turn could not take it: queued for the next turn.
    Queued,
}

/// A user message for Prime with everything it can carry ([`ChatManager::send_user_with`]).
#[derive(Debug, Clone, Default)]
pub struct SendUser {
    /// The message as typed (stored as it is; Prime gets it rendered with `context`).
    pub text: String,
    pub author: String,
    pub images: Vec<ChatImage>,
    /// Files from the chat's attachments (`crate::attachments`), referred to as `[file-1]`.
    pub files: Vec<crate::types::attachments::ChatFile>,
    /// The code the message is about.
    pub context: Option<crate::types::code_context::CodeContext>,
    /// Where Prime finds that code (resolved by the caller, which knows the worktrees).
    pub place: Option<crate::types::code_context::PlaceInfo>,
}

/// What [`ChatManager::send_user_with`] did: the delivery and the transcript entry's `seq`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SentMessage {
    pub delivery: Delivery,
    pub seq: u64,
}

mod delivery;
mod manager;
mod prime_store;
mod progress;
mod project_chat;
mod recovery;
mod sink;
mod steer;
#[cfg(test)]
mod tests;
mod watchers;

pub use crate::util::images::{sniff_image, valid_image_file, valid_image_label, MAX_IMAGE_BYTES};
pub use manager::ChatManager;
pub use prime_store::PrimeStore;
pub use project_chat::ProjectChat;

use delivery::*;
use progress::*;
use project_chat::*;
use sink::*;
use steer::*;

//! Agent runtimes: the processes behind `agent` nodes.
//!
//! A runtime starts (or resumes) one agent session, streams its transcript to
//! the execution log, accepts follow-up user messages while the session is
//! live, and reports a final result. `claude-code` drives the Claude Code CLI
//! in headless stream-json mode; other harnesses can be added behind the same
//! trait.

pub mod claude_code;

use crate::model::{AgentInfo, LogBody};
use futures::future::BoxFuture;
use indexmap::IndexMap;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Default)]
pub struct AgentRequest {
    pub prompt: String,
    pub system_prompt: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub allowed_tools: Vec<String>,
    pub disallowed_tools: Vec<String>,
    pub cwd: PathBuf,
    /// Existing session to continue; `None` starts a new one.
    pub resume: Option<String>,
    pub fork: bool,
    pub max_turns: Option<u32>,
    pub max_budget_usd: Option<f64>,
    pub env: IndexMap<String, String>,
    pub extra_args: Vec<String>,
    /// JSON Schema the final answer must satisfy (structured output).
    pub output_schema: Option<Value>,
    /// Human-readable session name.
    pub session_name: Option<String>,
    /// Images sent with the prompt (each preceded by its label in the message).
    pub images: Vec<PromptImage>,
}

#[derive(Debug, Clone)]
pub struct PromptImage {
    /// How the prompt text refers to the image, e.g. `image-1`.
    pub label: String,
    /// `image/png`, `image/jpeg`, `image/gif` or `image/webp`.
    pub media_type: String,
    /// Base64 of the image bytes.
    pub data: String,
}

#[derive(Debug, Clone, Default)]
pub struct AgentResult {
    pub session_id: Option<String>,
    pub subtype: String,
    pub is_error: bool,
    pub result: Option<String>,
    pub structured_output: Option<Value>,
    pub cost_usd: f64,
    pub num_turns: u32,
    /// Input tokens of the last model call (an estimate of the context size), when reported.
    pub context_tokens: Option<u64>,
}

#[derive(Debug, Clone)]
pub enum AgentError {
    Cancelled,
    Failed(String),
}

/// Where a runtime reports a session: an execution of a run, or a project chat.
pub trait AgentSink: Send + Sync {
    fn log(&self, body: LogBody);
    /// Raw runtime output line (kept for debugging; may be ignored).
    fn raw(&self, _line: &str) {}
    fn update_agent_with(&self, f: &mut dyn FnMut(&mut AgentInfo));
}

impl<'s> dyn AgentSink + 's {
    pub fn update_agent(&self, f: impl FnOnce(&mut AgentInfo)) {
        let mut f = Some(f);
        self.update_agent_with(&mut |a| {
            if let Some(f) = f.take() {
                f(a)
            }
        });
    }
}

/// A follow-up user message for a live session.
#[derive(Debug, Clone, Default)]
pub struct AgentMessage {
    pub text: String,
    pub images: Vec<PromptImage>,
}

impl From<String> for AgentMessage {
    fn from(text: String) -> Self {
        AgentMessage { text, images: Vec::new() }
    }
}

pub struct AgentIo {
    pub sink: Arc<dyn AgentSink>,
    /// Follow-up user messages for the live session.
    pub input: mpsc::UnboundedReceiver<AgentMessage>,
    pub cancel: CancellationToken,
}

pub trait AgentRuntime: Send + Sync {
    fn name(&self) -> &'static str;
    /// Short description for diagnostics (e.g. the binary in use).
    fn describe(&self) -> String;
    fn run<'a>(&'a self, req: AgentRequest, io: AgentIo) -> BoxFuture<'a, Result<AgentResult, AgentError>>;
}

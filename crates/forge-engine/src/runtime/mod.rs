//! Agent runtimes: the processes behind `agent` nodes.
//!
//! A runtime starts (or resumes) one agent session, streams its transcript to
//! the execution log, accepts follow-up user messages while the session is
//! live, and reports a final result. `claude-code` drives the Claude Code CLI
//! in headless stream-json mode; other harnesses can be added behind the same
//! trait.

pub mod claude_code;
pub mod usage_limit;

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
    /// Cumulative cost of the session being resumed as last seen (Claude Code reports a
    /// session-wide running total, restored on resume); the turn's cost is the delta. 0 = unknown.
    pub prior_cost_usd: f64,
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
    /// Extra directories the agent may read (`--add-dir`): the attachments folder of its project
    /// (or the overseer's), so it can open the files users attach (docs/design/file-attachments.md).
    pub add_dirs: Vec<PathBuf>,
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
    /// Cost of this turn (delta of the session's running total).
    pub cost_usd: f64,
    /// The session's running total as reported (persist it as the next `prior_cost_usd`).
    pub cumulative_cost_usd: f64,
    pub num_turns: u32,
    /// Input tokens of the last model call (an estimate of the context size), when reported.
    pub context_tokens: Option<u64>,
    /// Token usage of the turn, when reported.
    pub usage: Option<crate::types::usage::Usage>,
}

#[derive(Debug, Clone)]
pub enum AgentError {
    Cancelled,
    Failed(String),
    /// The session to resume does not exist (any more); the message is what the runtime said.
    MissingSession(String),
    /// The account hit a usage limit. `partial` is the result of the session as far as it got (session id,
    /// costs, turns) when there was a `result` event, so the caller can resume it and count its cost.
    UsageLimit { limit: crate::types::usage_limit::UsageLimit, partial: Option<Box<AgentResult>> },
}

impl AgentError {
    /// The error as text, for callers that report any error the same way.
    pub fn message(&self) -> String {
        match self {
            AgentError::Cancelled => "cancelled".into(),
            AgentError::Failed(m) | AgentError::MissingSession(m) => m.clone(),
            AgentError::UsageLimit { limit, .. } => limit.failure_text(),
        }
    }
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

/// The agent runtime nodes use unless they name another.
pub const DEFAULT_RUNTIME: &str = "claude-code";

pub trait AgentRuntime: Send + Sync {
    fn name(&self) -> &'static str;
    /// Short description for diagnostics (e.g. the binary in use).
    fn describe(&self) -> String;
    fn run<'a>(&'a self, req: AgentRequest, io: AgentIo) -> BoxFuture<'a, Result<AgentResult, AgentError>>;
}

/// Cost of one turn given the session's running total `current` and the previous running
/// total `prior` of the same session. A lower total means a fresh counter: use it as is.
pub fn cost_delta(prior: f64, current: f64) -> f64 {
    if current >= prior { current - prior } else { current }
}

/// Tracks the cost of the results of one process (several `result` events can follow each
/// other): each is the delta to the previous running total, `total` their sum.
#[derive(Debug, Default)]
pub struct ResultCosts {
    last: Option<f64>,
    pub total: f64,
}

impl ResultCosts {
    /// Record a result carrying the session total `cumulative`; `prior` is the total of the
    /// session before this process (used for the first result). Returns this result's delta.
    pub fn record(&mut self, prior: f64, cumulative: f64) -> f64 {
        let d = cost_delta(self.last.unwrap_or(prior), cumulative);
        self.last = Some(cumulative);
        self.total += d;
        d
    }
}

/// Sums turn costs of a log written before logs carried the running total: those entries hold
/// the (rising) running total, so each counts as the delta to the previous one. Entries that
/// carry `cumulative_cost_usd` already hold the delta.
#[derive(Debug, Default)]
pub struct CostFold {
    legacy_prev: f64,
}

impl CostFold {
    /// The running total of the last pre-delta entry (0 if none).
    pub fn last_legacy(&self) -> f64 {
        self.legacy_prev
    }

    pub fn turn_cost(&mut self, cost_usd: f64, cumulative: Option<f64>) -> f64 {
        match cumulative {
            Some(_) => cost_usd,
            None if cost_usd == 0.0 => 0.0, // e.g. the interrupted marker: not a session result
            None => {
                let d = cost_delta(self.legacy_prev, cost_usd);
                self.legacy_prev = cost_usd;
                d
            }
        }
    }
}

#[cfg(test)]
mod cost_tests {
    use super::*;

    #[test]
    fn delta_resume_reset_restart() {
        assert_eq!(cost_delta(0.0, 0.5), 0.5); // fresh session
        assert!((cost_delta(0.5, 0.75) - 0.25).abs() < 1e-12); // resumed
        assert_eq!(cost_delta(5.0, 0.2), 0.2); // counter reset
        let persisted = 0.75; // after a Forge restart the persisted total is the prior
        assert!((cost_delta(persisted, 1.0) - 0.25).abs() < 1e-12);
    }

    #[test]
    fn several_results_in_one_process_sum() {
        let mut c = ResultCosts::default();
        assert!((c.record(10.0, 10.5) - 0.5).abs() < 1e-12);
        assert!((c.record(10.0, 11.0) - 0.5).abs() < 1e-12);
        assert!((c.total - 1.0).abs() < 1e-12);
    }

    #[test]
    fn legacy_log_sums_to_last_total() {
        let mut f = CostFold::default();
        let total: f64 = [1.0, 3.0, 6.0, 0.5, 1.5].iter().map(|c| f.turn_cost(*c, None)).sum();
        assert!((total - 7.5).abs() < 1e-12); // 6.0 then reset to 0.5, then +1.0
        assert_eq!(f.turn_cost(0.4, Some(1.9)), 0.4); // new-style entries are already deltas
    }
}

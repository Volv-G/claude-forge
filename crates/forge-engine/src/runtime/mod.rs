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
    /// Tool calls the runtime reports as denied by permissions (`permission_denials` of the result event), each as `Tool: detail`.
    pub permission_denials: Vec<String>,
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

/// Tools that change files by themselves (a successful call is a change).
const EDIT_TOOLS: &[&str] = &["Edit", "MultiEdit", "Write", "NotebookEdit"];

/// Whether a tool result's text says the call was refused by permissions (Claude Code: "Claude requested
/// permissions to write to X, but you haven't granted it yet", "Permission to use Bash has been denied", ...).
pub fn is_permission_denial(text: &str) -> bool {
    let t = text.to_lowercase();
    // Claude Code's own phrases; a shell's `Permission denied` or a network "was denied" is no denial.
    t.contains("requested permissions")
        || t.contains("haven't granted")
        || t.contains("hasn't been granted")
        || t.contains("doesn't want to proceed")
        || (t.contains("permission to use") && t.contains("has been denied"))
}

/// What the denial guard sees of one agent turn: denied tool calls and successful file edits
/// (docs/turns.md, "Denied tool calls").
#[derive(Debug, Default)]
pub struct DenialTracker {
    names: std::collections::HashMap<String, String>,
    /// The command of each Bash call (the tool result of a denial doesn't repeat it).
    commands: std::collections::HashMap<String, String>,
    /// Suggested allow rules of the denied calls (`allow_rules`), without duplicates.
    pub rules: Vec<String>,
    /// `Tool: message` per denied call.
    pub denials: Vec<String>,
    /// Successful calls of an editing tool.
    pub edits: u32,
}

impl DenialTracker {
    pub fn observe(&mut self, body: &crate::model::LogBody) {
        use crate::model::LogBody;
        match body {
            LogBody::ToolUse { id, name, input } => {
                self.names.insert(id.clone(), name.clone());
                if let Some(c) = input.get("command").and_then(|c| c.as_str()) {
                    self.commands.insert(id.clone(), c.to_string());
                }
            }
            LogBody::ToolResult {
                tool_use_id,
                content,
                is_error,
            } => {
                let name = self
                    .names
                    .get(tool_use_id)
                    .cloned()
                    .unwrap_or_else(|| "tool".into());
                if *is_error && is_permission_denial(content) {
                    let msg: String = content.trim().chars().take(200).collect();
                    self.denials.push(format!("{name}: {msg}"));
                    let detail = self.commands.get(tool_use_id).map(String::as_str).unwrap_or("");
                    if let Some(r) = crate::allow_rules::suggest_rule(&format!("{name}: {detail}")) {
                        if !self.rules.contains(&r) {
                            self.rules.push(r);
                        }
                    }
                } else if !*is_error && EDIT_TOOLS.contains(&name.as_str()) {
                    self.edits += 1;
                }
            }
            _ => {}
        }
    }
    /// Adds the denials a result event reported when the tool results showed none.
    pub fn add_reported(&mut self, reported: &[String]) {
        if self.denials.is_empty() {
            self.denials.extend(reported.iter().cloned());
            self.rules = crate::allow_rules::suggest_rules(reported);
        }
    }
    /// The failure text when the turn was denied and changed nothing.
    pub fn verdict(&self, git_changed: bool) -> Option<String> {
        if self.denials.is_empty() || self.edits > 0 || git_changed {
            return None;
        }
        Some(format!(
            "{} tool call(s) were denied by permissions and nothing was changed: {}",
            self.denials.len(),
            self.denials.join("; ")
        ))
    }
}

#[cfg(test)]
mod denial_tests {
    use super::*;
    use crate::model::LogBody;
    use serde_json::json;

    fn use_(id: &str, name: &str) -> LogBody {
        LogBody::ToolUse {
            id: id.into(),
            name: name.into(),
            input: json!({}),
        }
    }
    fn res(id: &str, content: &str, is_error: bool) -> LogBody {
        LogBody::ToolResult {
            tool_use_id: id.into(),
            content: content.into(),
            is_error,
        }
    }


    #[test]
    fn denials_record_suggested_allow_rules() {
        let mut t = DenialTracker::default();
        t.observe(&LogBody::ToolUse { id: "1".into(), name: "Bash".into(), input: json!({"command": "mkdir out && ls"}) });
        t.observe(&res("1", "Permission to use Bash has been denied.", true));
        t.observe(&LogBody::ToolUse { id: "2".into(), name: "Bash".into(), input: json!({"command": "mkdir other"}) });
        t.observe(&res("2", "Permission to use Bash has been denied.", true));
        t.observe(&use_("3", "mcp__forge-human__patch_page_state"));
        t.observe(&res("3", "Permission to use mcp__forge-human__patch_page_state has been denied.", true));
        assert_eq!(t.rules, ["Bash(mkdir:*)", "mcp__forge-human__patch_page_state"]);
        // Reported denials carry the command in their detail.
        let mut r = DenialTracker::default();
        r.add_reported(&["Bash: git push".to_string(), "Write: a.rs".to_string()]);
        assert_eq!(r.rules, ["Bash(git:*)", "Write"]);
    }
    #[test]
    fn recognises_recorded_denial_texts() {
        assert!(is_permission_denial(
            "Claude requested permissions to write to src/a.rs, but you haven't granted it yet."
        ));
        assert!(is_permission_denial(
            "Permission to use Bash has been denied."
        ));
        assert!(!is_permission_denial("error: file not found"));
        assert!(!is_permission_denial("bash: ./x: Permission denied"));
        assert!(!is_permission_denial("connection was denied by the proxy"));
        assert!(!is_permission_denial(
            "Exit code 1\nerror[E0308]: mismatched types"
        ));
    }

    #[test]
    fn denials_without_a_change_fail() {
        let mut t = DenialTracker::default();
        for b in [
            use_("1", "Bash"),
            res(
                "1",
                "Claude requested permissions to use Bash, but you haven't granted it yet.",
                true,
            ),
            use_("2", "Write"),
            res("2", "Permission to use Write has been denied.", true),
        ] {
            t.observe(&b);
        }
        let v = t.verdict(false).unwrap();
        assert!(
            v.contains("Bash:") && v.contains("Write:") && v.contains("denied"),
            "{v}"
        );
    }

    #[test]
    fn a_successful_edit_or_git_change_is_no_failure() {
        let mut t = DenialTracker::default();
        for b in [
            use_("1", "Bash"),
            res("1", "Permission to use Bash has been denied.", true),
            use_("2", "Edit"),
            res("2", "ok", false),
        ] {
            t.observe(&b);
        }
        assert_eq!(t.edits, 1);
        assert!(t.verdict(false).is_none());
        let mut t2 = DenialTracker::default();
        t2.observe(&use_("1", "Bash"));
        t2.observe(&res("1", "Permission to use Bash has been denied.", true));
        assert!(t2.verdict(true).is_none());
        assert!(t2.verdict(false).is_some());
    }

    #[test]
    fn no_denials_no_verdict_and_reported_ones_are_added() {
        let mut t = DenialTracker::default();
        assert!(t.verdict(false).is_none());
        t.add_reported(&["Bash: mkdir x".into()]);
        assert!(t.verdict(false).unwrap().contains("mkdir x"));
    }
}

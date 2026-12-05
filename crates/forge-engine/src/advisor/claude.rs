//! The Claude advisor: one `claude -p --model haiku --max-turns 1` call without tools, through the agent
//! runtime the engine already has (no new dependency). Its cost is recorded in the decision.

use super::{parse_advice, Advice, AdviceRequest, ModelAdvisor};
use crate::runtime::{AgentIo, AgentRequest, AgentRuntime, AgentSink};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const SYSTEM: &str = "You choose which model should run one turn of a coding agent. You get the task text, what kind of turn it is, how it has gone before and the models you may choose from (cheapest first). Reply with JSON only: {\"difficulty\": 1-5, \"model\": one of the allowed models, \"effort\": low|medium|high|xhigh|max or null, \"confidence\": 0-1, \"reason\": one short sentence}. Choose the cheapest model that will do the turn well; prefer a stronger one after failures or retries.";

/// Tools that must stay off: the advisor only answers.
const NO_TOOLS: &[&str] = &["Bash", "Edit", "Write", "NotebookEdit", "Read", "Glob", "Grep", "WebFetch", "WebSearch", "Task", "TodoWrite"];

pub struct ClaudeAdvisor {
    runtime: Arc<dyn AgentRuntime>,
    handle: tokio::runtime::Handle,
    model: String,
    cwd: std::path::PathBuf,
}

impl ClaudeAdvisor {
    /// Needs to be created inside a Tokio runtime (it drives the async runtime call from a blocking thread).
    pub fn new(runtime: Arc<dyn AgentRuntime>) -> ClaudeAdvisor {
        ClaudeAdvisor { runtime, handle: tokio::runtime::Handle::current(), model: "haiku".into(), cwd: std::env::temp_dir() }
    }

    /// The JSON Schema of the answer.
    pub fn schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "difficulty": {"type": "integer", "minimum": 1, "maximum": 5},
                "model": {"type": "string"},
                "effort": {"type": ["string", "null"]},
                "confidence": {"type": "number"},
                "reason": {"type": "string"}
            },
            "required": ["difficulty", "model", "confidence", "reason"],
            "additionalProperties": false
        })
    }

    fn request(&self, req: &AdviceRequest) -> AgentRequest {
        let ctx = json!({
            "task": req.task, "turn": req.kind, "role": req.role_summary, "attempt": req.attempt, "round": req.round,
            "session_model": req.session_model, "history": req.history, "allowed": req.allowed, "floor": req.floor,
        });
        AgentRequest {
            prompt: ctx.to_string(),
            system_prompt: Some(SYSTEM.to_string()),
            model: Some(self.model.clone()),
            disallowed_tools: NO_TOOLS.iter().map(|s| s.to_string()).collect(),
            cwd: self.cwd.clone(),
            max_turns: Some(1),
            output_schema: Some(Self::schema()),
            session_name: Some("forge model advisor".into()),
            ..Default::default()
        }
    }
}

struct Quiet;

impl AgentSink for Quiet {
    fn log(&self, _: crate::model::LogBody) {}
    fn update_agent_with(&self, f: &mut dyn FnMut(&mut crate::model::AgentInfo)) {
        f(&mut crate::model::AgentInfo::default());
    }
}

impl ModelAdvisor for ClaudeAdvisor {
    fn name(&self) -> &str {
        "claude"
    }

    fn advise(&self, req: &AdviceRequest) -> anyhow::Result<Advice> {
        let areq = self.request(req);
        let (_tx, rx) = mpsc::unbounded_channel();
        let io = AgentIo { sink: Arc::new(Quiet), input: rx, cancel: CancellationToken::new() };
        let result = self.handle.block_on(self.runtime.run(areq, io)).map_err(|e| anyhow::anyhow!("{e:?}"))?;
        if result.is_error {
            anyhow::bail!("the advisor turn failed: {}", result.result.unwrap_or_default());
        }
        let answer = result.structured_output.clone().or_else(|| result.result.as_deref().and_then(super::extract_json)).ok_or_else(|| anyhow::anyhow!("no structured answer"))?;
        let mut advice = parse_advice(&answer, req)?;
        advice.cost_usd = result.cost_usd;
        Ok(advice)
    }
}

//! What belongs to the lifetime of an agent execution's session: the per-execution MCP
//! bearer tokens, the loopback base URL they are used against, and the `end_turn` call
//! the agent recorded.

use crate::error::{invalid, EngineError};
use crate::questions::{self, QuestionStore};
use crate::run_registry::RunRegistry;
use crate::turn::{self, EndTurn, TurnStatus};
use chrono::Utc;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, RwLock};

type ExecKey = (String, String);

#[derive(Default)]
pub struct ExecSessions {
    /// Loopback base URL of Forge's MCP endpoints (set by the server); without it agent nodes get no Forge tools.
    mcp_base: RwLock<Option<String>>,
    /// Per-execution MCP bearer tokens -> (run id, execution id), for the lifetime of the agent session.
    tokens: Mutex<HashMap<String, ExecKey>>,
    /// `end_turn` calls of running executions (run id, execution id) -> what the agent recorded.
    ends: Mutex<HashMap<ExecKey, EndTurn>>,
}

fn key(run_id: &str, exec_id: &str) -> ExecKey {
    (run_id.to_string(), exec_id.to_string())
}

impl ExecSessions {
    pub fn set_mcp_base(&self, base: String) {
        *self.mcp_base.write().unwrap() = Some(base.trim_end_matches('/').to_string());
    }

    pub fn mcp_base(&self) -> Option<String> {
        self.mcp_base.read().unwrap().clone()
    }

    /// A new bearer token for an execution's `forge-human` MCP endpoint (valid until
    /// the session ends, see [`Self::end`]).
    pub fn issue_token(&self, run_id: &str, exec_id: &str) -> String {
        let token: String = (0..32).map(|_| format!("{:02x}", rand::random::<u8>())).collect();
        self.tokens.lock().unwrap().insert(token.clone(), key(run_id, exec_id));
        token
    }

    /// (run id, execution id) a per-execution MCP token belongs to.
    pub fn resolve_token(&self, presented: &str) -> Option<(String, String)> {
        let tokens = self.tokens.lock().unwrap();
        // Constant-time comparison per candidate (the map is small).
        let mut found = None;
        for (t, v) in tokens.iter() {
            let (a, b) = (t.as_bytes(), presented.as_bytes());
            if a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0 {
                found = Some(v.clone());
            }
        }
        found
    }

    /// An agent session starts: forget anything left over from an earlier session of the same execution.
    pub fn begin(&self, run_id: &str, exec_id: &str) {
        self.ends.lock().unwrap().remove(&key(run_id, exec_id));
    }

    /// The `end_turn` call the agent made (taken: a later turn starts clean).
    pub fn take_end(&self, run_id: &str, exec_id: &str) -> Option<EndTurn> {
        self.ends.lock().unwrap().remove(&key(run_id, exec_id))
    }

    /// How many tokens are valid (for tests).
    #[cfg(test)]
    pub(crate) fn token_count(&self) -> usize {
        self.tokens.lock().unwrap().len()
    }

    /// The agent session is over: drop its recorded `end_turn` and revoke its tokens.
    pub fn end(&self, run_id: &str, exec_id: &str) {
        self.ends.lock().unwrap().remove(&key(run_id, exec_id));
        self.tokens.lock().unwrap().retain(|_, v| !(v.0 == run_id && v.1 == exec_id));
    }

    /// The `end_turn` tool of an agent execution: validate and record what its turn
    /// amounts to (see docs/turns.md). The execution's session ends normally afterwards.
    pub fn end_turn(&self, registry: &RunRegistry, questions: &QuestionStore, run_id: &str, exec_id: &str, args: &Value) -> Result<TurnStatus, EngineError> {
        let h = registry.handle(run_id)?;
        let scope = questions::scope_key(h.project_id.as_deref(), Some(run_id));
        let end = turn::parse_end_turn(args, |given| {
            turn::find_open_question(questions, &scope, |q| q.asker.exec_id.as_deref() == Some(exec_id) && q.asker.run_id.as_deref() == Some(run_id), given)
        })
        .map_err(invalid)?;
        // One lock acquisition of the run: check the execution, record the call and make
        // it visible at once (the verdict of enforcement may replace it).
        let started = Utc::now();
        h.update_exec_with(exec_id, |e| {
            self.ends.lock().unwrap().insert(key(run_id, exec_id), end.clone());
            match e.agent.as_mut() {
                Some(a) => {
                    let started = a.last_turn.as_ref().map(|t| t.started_at).unwrap_or(started);
                    let status = TurnStatus::from_end(end.clone(), started, a.last_turn.as_ref().map(|t| t.retries).unwrap_or(0), false);
                    a.last_turn = Some(status.clone());
                    status
                }
                None => TurnStatus::from_end(end.clone(), started, 0, false),
            }
        })
        .ok_or_else(|| EngineError::NotFound(format!("execution `{exec_id}` not found")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::TurnState;

    fn an_end() -> EndTurn {
        EndTurn { status: TurnState::Done, summary: "ok".into(), question_id: None, run_ids: vec![], reason: None }
    }

    #[test]
    fn tokens_resolve_until_the_session_ends() {
        let s = ExecSessions::default();
        let a = s.issue_token("r1", "e1");
        let b = s.issue_token("r1", "e2");
        assert_eq!(s.resolve_token(&a), Some(("r1".into(), "e1".into())));
        assert_eq!(s.resolve_token(&b), Some(("r1".into(), "e2".into())));
        assert_eq!(s.resolve_token("nope"), None);
        s.end("r1", "e1");
        assert_eq!(s.resolve_token(&a), None, "ended session's token is revoked");
        assert_eq!(s.resolve_token(&b), Some(("r1".into(), "e2".into())), "other executions are untouched");
    }

    #[test]
    fn end_drops_the_recorded_end_turn_and_all_tokens_of_the_execution() {
        let s = ExecSessions::default();
        let t1 = s.issue_token("r1", "e1");
        let t2 = s.issue_token("r1", "e1");
        s.ends.lock().unwrap().insert(key("r1", "e1"), an_end());
        s.ends.lock().unwrap().insert(key("r1", "e2"), an_end());
        s.end("r1", "e1");
        assert!(s.resolve_token(&t1).is_none() && s.resolve_token(&t2).is_none());
        assert!(s.take_end("r1", "e1").is_none());
        assert!(s.take_end("r1", "e2").is_some(), "another execution's end_turn survives");
        assert!(s.take_end("r1", "e2").is_none(), "take_end takes");
    }

    #[test]
    fn begin_forgets_a_stale_end_turn() {
        let s = ExecSessions::default();
        s.ends.lock().unwrap().insert(key("r1", "e1"), an_end());
        s.begin("r1", "e1");
        assert!(s.take_end("r1", "e1").is_none());
    }

    #[test]
    fn mcp_base_is_stored_without_a_trailing_slash() {
        let s = ExecSessions::default();
        assert_eq!(s.mcp_base(), None);
        s.set_mcp_base("http://127.0.0.1:1/".into());
        assert_eq!(s.mcp_base().as_deref(), Some("http://127.0.0.1:1"));
    }
}

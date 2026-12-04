//! Turn status and keep-going enforcement (see docs/turns.md).

use crate::questions::{Question, QuestionStatus, QuestionStore};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Retries after a turn that ended without `end_turn`.
pub const MAX_RETRIES: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnState {
    Done,
    WaitingForRun,
    WaitingForHuman,
    Blocked,
    /// Forge-derived: ended without `end_turn` after the retries.
    Unfinished,
    /// Forge-derived: in progress when the server stopped or crashed.
    Interrupted,
    /// Forge-derived: in progress.
    Running,
}

impl TurnState {
    /// Parse a status an agent may set.
    pub fn parse_agent(s: &str) -> Result<TurnState, String> {
        match s {
            "done" => Ok(TurnState::Done),
            "waiting_for_run" => Ok(TurnState::WaitingForRun),
            "waiting_for_human" => Ok(TurnState::WaitingForHuman),
            "blocked" => Ok(TurnState::Blocked),
            "unfinished" | "interrupted" | "running" => Err(format!("status `{s}` is set by Forge, not by agents")),
            other => Err(format!("unknown status `{other}` (use done, waiting_for_run, waiting_for_human or blocked)")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnStatus {
    pub status: TurnState,
    #[serde(default)]
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub run_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub started_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub retries: u32,
    /// `done` was inferred (no `end_turn`, nothing pending).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub implicit: bool,
    /// A turn started by restart recovery.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recovery: bool,
}

impl TurnStatus {
    pub fn running(started_at: DateTime<Utc>, recovery: bool) -> Self {
        TurnStatus { status: TurnState::Running, summary: String::new(), question_id: None, run_ids: vec![], reason: None, started_at, ended_at: None, retries: 0, implicit: false, recovery }
    }

    /// The finished status of a turn from what the agent recorded.
    pub fn from_end(end: EndTurn, started_at: DateTime<Utc>, retries: u32, recovery: bool) -> Self {
        TurnStatus {
            status: end.status,
            summary: end.summary,
            question_id: end.question_id,
            run_ids: end.run_ids,
            reason: end.reason,
            started_at,
            ended_at: Some(Utc::now()),
            retries,
            implicit: false,
            recovery,
        }
    }

    pub fn finished(status: TurnState, summary: impl Into<String>, started_at: DateTime<Utc>, retries: u32, recovery: bool) -> Self {
        TurnStatus { status, summary: summary.into(), ended_at: Some(Utc::now()), retries, recovery, ..TurnStatus::running(started_at, recovery) }
    }
}

/// A validated `end_turn` call.
#[derive(Debug, Clone, PartialEq)]
pub struct EndTurn {
    pub status: TurnState,
    pub summary: String,
    pub question_id: Option<String>,
    pub run_ids: Vec<String>,
    pub reason: Option<String>,
}

fn opt_text(a: &Value, k: &str) -> Option<String> {
    a.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

/// Validate the arguments of `end_turn`. `find_question` resolves `waiting_for_human`:
/// given the explicit id (if any) it returns the id of an open question of the caller.
pub fn parse_end_turn(a: &Value, find_question: impl Fn(Option<&str>) -> Result<String, String>) -> Result<EndTurn, String> {
    let status = TurnState::parse_agent(a.get("status").and_then(Value::as_str).ok_or("`status` is required")?)?;
    let summary = opt_text(a, "summary").ok_or("`summary` is required (one or two sentences)")?;
    let mut end = EndTurn { status, summary, question_id: None, run_ids: vec![], reason: opt_text(a, "reason") };
    match status {
        TurnState::WaitingForRun => {
            end.run_ids = match a.get("run_ids") {
                Some(Value::Array(v)) => v.iter().filter_map(|x| x.as_str().map(|s| s.trim().to_string())).filter(|s| !s.is_empty()).collect(),
                Some(Value::String(s)) => s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(),
                _ => vec![],
            };
            if end.run_ids.is_empty() {
                return Err("`run_ids` is required for waiting_for_run".into());
            }
        }
        TurnState::WaitingForHuman => end.question_id = Some(find_question(opt_text(a, "question_id").as_deref())?),
        TurnState::Blocked => {
            if end.reason.is_none() {
                return Err("`reason` is required for blocked".into());
            }
        }
        _ => {}
    }
    Ok(end)
}

/// Resolve the question of `waiting_for_human` among `scope`'s questions: the
/// given id must be an open question of the caller (`mine`); without one, the
/// caller must have exactly one open question.
pub fn find_open_question(store: &QuestionStore, scope: &str, mine: impl Fn(&Question) -> bool, given: Option<&str>) -> Result<String, String> {
    match given {
        Some(id) => {
            let q = store.get(scope, id).ok_or_else(|| format!("question `{id}` not found"))?;
            if !mine(&q) {
                return Err(format!("question `{id}` was not asked by you"));
            }
            if q.status != QuestionStatus::Open {
                return Err(format!("question `{id}` is not open any more"));
            }
            Ok(q.id)
        }
        None => {
            let open: Vec<Question> = store.list(scope).into_iter().filter(|q| q.status == QuestionStatus::Open && mine(q)).collect();
            match open.as_slice() {
                [q] => Ok(q.id.clone()),
                [] => Err("you have no open question: ask one with ask_human first, or use another status".into()),
                _ => Err("you have several open questions: pass `question_id`".into()),
            }
        }
    }
}

/// Phrases that announce a next step wherever they occur in the last sentence.
const ACTION_PHRASES: &[&str] = &[
    "now i'll", "now i will", "now i'm going to", "next i'll", "next i will", "next, i'll", "next, i will", "i'll now", "i will now", "i'll start", "i'll run", "i'll commit", "i'll deploy",
    "going to run", "going to start", "going to commit", "going to deploy",
];

/// Bare verbs that announce a step only as the start of the last sentence
/// ("Running the tests now"), not as in "The server is running."
const ACTION_STARTS: &[&str] = &["starting", "committing", "deploying", "running"];

fn starts_with_word(s: &str, w: &str) -> bool {
    s.strip_prefix(w).is_some_and(|r| r.chars().next().is_none_or(|c| !c.is_alphanumeric()))
}

/// Does the final text of a turn that made no tool call announce an action it
/// then did not take ("Now I'll commit:", "Let me run the tests")? Plain
/// endings such as "Let me know if you need anything else." or "The server is
/// running." do not.
pub fn announces_pending_action(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return false;
    }
    if t.ends_with(':') {
        return true;
    }
    let t = t.replace('\u{2019}', "'").to_lowercase();
    // The last sentence: after the previous . ! ? or line break.
    let body = t.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '.' | '!' | '?' | '\u{2026}'));
    let start = body.rfind(['.', '!', '?', '\n']).map(|i| i + 1).unwrap_or(0);
    let sentence = body[start..].trim();
    if ACTION_PHRASES.iter().any(|p| sentence.contains(p)) {
        return true;
    }
    // "let me <verb>", but not "let me know".
    let mut rest = sentence;
    while let Some(i) = rest.find("let me") {
        let before_ok = rest[..i].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        let after = rest[i + 6..].trim_start();
        if before_ok && !starts_with_word(after, "know") && !after.is_empty() {
            return true;
        }
        rest = &rest[i + 6..];
    }
    let lead = ["now ", "next ", "next, ", "ok, ", "okay, "].iter().find_map(|p| sentence.strip_prefix(p)).unwrap_or(sentence);
    ACTION_STARTS.iter().any(|w| starts_with_word(lead, w))
}

pub const REPROMPT: &str = "[forge] Your turn ended without end_turn. If you are done, call end_turn(status=\"done\", summary=...). If you announced a step, do it now. If you are waiting, call end_turn with waiting_for_run / waiting_for_human / blocked.";

pub fn recovery_prompt(at: DateTime<Utc>, last_messages: &str) -> String {
    format!(
        "[forge] Your previous turn was interrupted at {} by a server restart or crash and did not finish. Its last messages were: {last_messages} Check the state (git, runs, deploys) and continue where you left off, then call end_turn.",
        at.format("%Y-%m-%d %H:%M:%S UTC")
    )
}

/// What the running turn did so far, for turn status and keep-going enforcement.
#[derive(Default, Debug)]
pub struct TurnCtx {
    pub started_at: Option<chrono::DateTime<Utc>>,
    /// The turn was started by restart recovery.
    pub recovery: bool,
    pub retries: u32,
    /// What the agent recorded with `end_turn` in the current attempt.
    pub end: Option<EndTurn>,
    pub tool_calls: u32,
    pub last_text: String,
    /// The attempt produced valid structured output for the node's schema: that is its end.
    pub structured_ok: bool,
    /// The sink's verdict on the attempt that just ended.
    pub verdict: Option<Verdict>,
}

#[derive(Debug)]
pub enum Verdict {
    Reprompt,
    Final(TurnStatus),
}

impl TurnCtx {
    pub fn begin_attempt(&mut self) {
        self.end = None;
        self.tool_calls = 0;
        self.last_text.clear();
        self.structured_ok = false;
        self.verdict = None;
    }

    /// What a finished attempt (that did not fail) amounts to.
    pub fn decide(&mut self) -> Verdict {
        let started = self.started_at.unwrap_or_else(Utc::now);
        if let Some(end) = self.end.take() {
            return Verdict::Final(TurnStatus::from_end(end, started, self.retries, self.recovery));
        }
        if self.structured_ok {
            let mut t = TurnStatus::finished(TurnState::Done, first_line(&self.last_text, 300), started, self.retries, self.recovery);
            t.implicit = true;
            return Verdict::Final(t);
        }
        if self.tool_calls == 0 && !announces_pending_action(&self.last_text) {
            let mut t = TurnStatus::finished(TurnState::Done, first_line(&self.last_text, 300), started, self.retries, self.recovery);
            t.implicit = true;
            return Verdict::Final(t);
        }
        if self.retries >= MAX_RETRIES {
            let summary = format!("ended its turn without end_turn, even after {} reminders", self.retries);
            return Verdict::Final(TurnStatus::finished(TurnState::Unfinished, summary, started, self.retries, self.recovery));
        }
        Verdict::Reprompt
    }
}

fn first_line(s: &str, max: usize) -> String {
    let l = s.trim().lines().next().unwrap_or("");
    l.chars().take(max).collect()
}

/// The `end_turn` tool description shared by all endpoints.
pub const END_TURN_DESCRIPTION: &str = "Record how this turn ended. Call it as the LAST thing of every turn, then end the turn normally. status: done (finished), waiting_for_run (run_ids: runs you wait for), waiting_for_human (question_id: your open ask_human question; optional when you have exactly one), blocked (reason required). Never end a turn right after announcing a step: do the step, or end_turn with blocked/waiting and why.";

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn heuristic_cases() {
        for t in [
            "I'll check the logs:",
            "Now I'll commit the change.",
            "Tests pass. Next I'll deploy it.",
            "Let me run the build.",
            "Starting the deploy",
            "Now I'll run the tests",
            "Running the tests now",
            "All good so far. Running the tests now",
            "Done with part one.\n\nNow I\u{2019}ll push.",
        ] {
            assert!(announces_pending_action(t), "{t}");
        }
        for t in ["Let me know if you need anything else.", "The server is running.", "Feel free to ask — let me know!", "Hello! How can I help?", "The answer is 42.", "", "   ", "I committed it earlier and everything is fine.", "Sure, that works because the let-binding is lazy."] {
            assert!(!announces_pending_action(t), "{t}");
        }
        // only the tail counts
        let long = format!("Let me explain. {} The end.", "x ".repeat(300));
        assert!(!announces_pending_action(&long));
    }

    fn none(_: Option<&str>) -> Result<String, String> {
        Err("no".into())
    }

    #[test]
    fn end_turn_validation() {
        assert_eq!(parse_end_turn(&json!({"status": "done", "summary": "ok"}), none).unwrap().status, TurnState::Done);
        assert!(parse_end_turn(&json!({"status": "done"}), none).is_err());
        assert!(parse_end_turn(&json!({"status": "bogus", "summary": "x"}), none).is_err());
        for s in ["unfinished", "interrupted", "running"] {
            assert!(parse_end_turn(&json!({"status": s, "summary": "x"}), none).unwrap_err().contains("set by Forge"));
        }
        assert!(parse_end_turn(&json!({"status": "blocked", "summary": "x"}), none).is_err());
        assert_eq!(parse_end_turn(&json!({"status": "blocked", "summary": "x", "reason": "no key"}), none).unwrap().reason.as_deref(), Some("no key"));
        assert!(parse_end_turn(&json!({"status": "waiting_for_run", "summary": "x"}), none).is_err());
        let e = parse_end_turn(&json!({"status": "waiting_for_run", "summary": "x", "run_ids": ["r1", "r2"]}), none).unwrap();
        assert_eq!(e.run_ids, ["r1", "r2"]);
        let q = |id: Option<&str>| Ok(id.unwrap_or("Q9").to_string());
        assert_eq!(parse_end_turn(&json!({"status": "waiting_for_human", "summary": "x"}), q).unwrap().question_id.as_deref(), Some("Q9"));
        assert_eq!(parse_end_turn(&json!({"status": "waiting_for_human", "summary": "x", "question_id": "Q2"}), q).unwrap().question_id.as_deref(), Some("Q2"));
        assert!(parse_end_turn(&json!({"status": "waiting_for_human", "summary": "x"}), none).is_err());
    }

    #[test]
    fn valid_structured_output_is_an_implicit_done_without_reminder() {
        // A tool-calling attempt that ends without end_turn is reminded ...
        let mut c = TurnCtx { tool_calls: 3, last_text: "verdict".into(), ..Default::default() };
        assert!(matches!(c.decide(), Verdict::Reprompt));
        // ... unless it produced valid structured output.
        c.structured_ok = true;
        match c.decide() {
            Verdict::Final(t) => assert_eq!((t.status, t.implicit, t.retries), (TurnState::Done, true, 0)),
            v => panic!("{v:?}"),
        }
        // an explicit end_turn still wins
        c.end = Some(EndTurn { status: TurnState::Blocked, summary: "s".into(), question_id: None, run_ids: vec![], reason: Some("r".into()) });
        match c.decide() {
            Verdict::Final(t) => assert_eq!(t.status, TurnState::Blocked),
            v => panic!("{v:?}"),
        }
        c.begin_attempt();
        assert!(!c.structured_ok);
    }

    #[test]
    fn serde_shape() {
        let s = TurnStatus::finished(TurnState::WaitingForRun, "s", Utc::now(), 1, false);
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["status"], "waiting_for_run");
        assert!(v.get("implicit").is_none() && v.get("run_ids").is_none());
        assert_eq!(serde_json::from_value::<TurnStatus>(v).unwrap(), s);
    }
}

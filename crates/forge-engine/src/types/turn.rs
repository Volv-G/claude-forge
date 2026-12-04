//! The status of an agent turn (see docs/turns.md).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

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

    pub fn finished(status: TurnState, summary: impl Into<String>, started_at: DateTime<Utc>, retries: u32, recovery: bool) -> Self {
        TurnStatus { status, summary: summary.into(), ended_at: Some(Utc::now()), retries, recovery, ..TurnStatus::running(started_at, recovery) }
    }
}

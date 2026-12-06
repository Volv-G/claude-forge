//! A Claude usage limit the agent runtime recognised (see docs/design/usage-limits.md, section 4).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Which limit of the account was reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitScope {
    FiveHour,
    Weekly,
    WeeklyOpus,
    WeeklySonnet,
    Other,
}

impl LimitScope {
    /// How the limit is named in notices and the UI ("5-hour", "weekly", ...).
    pub fn label(self) -> &'static str {
        match self {
            LimitScope::FiveHour => "5-hour",
            LimitScope::Weekly => "weekly",
            LimitScope::WeeklyOpus => "Opus weekly",
            LimitScope::WeeklySonnet => "Sonnet weekly",
            LimitScope::Other => "usage",
        }
    }

    /// The scope of a `rate_limit_event`'s `rateLimitType`.
    pub fn from_rate_limit_type(t: &str) -> LimitScope {
        match t {
            "five_hour" => LimitScope::FiveHour,
            "seven_day" => LimitScope::Weekly,
            "seven_day_opus" => LimitScope::WeeklyOpus,
            "seven_day_sonnet" => LimitScope::WeeklySonnet,
            _ => LimitScope::Other,
        }
    }
}

/// A usage limit the runtime recognised.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageLimit {
    pub scope: LimitScope,
    /// The reset as an absolute instant; `None` when it couldn't be read (the hold uses its backoff).
    pub resets_at: Option<DateTime<Utc>>,
    /// The IANA zone the CLI named (for display), if any.
    pub tz: Option<String>,
    /// The CLI's text, trimmed to 500 chars.
    pub message: String,
}

impl UsageLimit {
    /// The text of a failure caused by this limit, for callers that don't wait for the reset.
    pub fn failure_text(&self) -> String {
        format!("usage limit reached: {}", self.message)
    }

    /// One line for logs: "usage limit reached (5-hour); resets 2026-12-06 21:00 UTC".
    pub fn log_line(&self) -> String {
        let when = match self.resets_at {
            Some(t) => format!("resets {}", t.format("%Y-%m-%d %H:%M UTC")),
            None => "reset time unknown".to_string(),
        };
        format!("{LIMIT_LOG_PREFIX}{}); {when}", self.scope.label())
    }
}

/// How the runtime's log line about a limit starts ([`UsageLimit::log_line`]); it comes right
/// before the session's result, so a sink knows that result is no answer.
pub const LIMIT_LOG_PREFIX: &str = "usage limit reached (";

/// A Prime/overseer turn paused by a usage limit, kept so that a restart re-delivers it
/// (docs/design/usage-limits.md section 7.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeldTurn {
    /// The turn's merged prompt (the user's messages included).
    pub prompt: String,
    /// Messages steered into the session that were not answered (as sent to the agent).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steered: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default)]
    pub progressed: bool,
    pub paused_at: DateTime<Utc>,
}

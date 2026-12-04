//! The data model of triggers: what a trigger is, where it fires from, outcomes and errors.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Overlap {
    /// A firing while the previous run is still active is skipped.
    #[default]
    Skip,
    /// It waits (at most one pending firing is held).
    Queue,
    /// It starts anyway.
    Parallel,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Caps {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_firings_per_day: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cost_usd_per_day: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Filter {
    /// Path into the event's `data` (`a.b`, `items[0].name`).
    pub path: String,
    pub equals: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    Schedule {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cron: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        every: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timezone: Option<String>,
    },
    Webhook {
        #[serde(default)]
        secret: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        github_secret: Option<String>,
    },
    Event {
        /// Exact (`run.failed`) or prefix ending with `.` (`page.`).
        #[serde(rename = "type")]
        event_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_id: Option<String>,
        #[serde(default, rename = "where", skip_serializing_if = "Vec::is_empty")]
        filters: Vec<Filter>,
    },
    Manual,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TriggerTarget {
    Run {
        pipeline: String,
        #[serde(default)]
        arguments: Map<String, Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
    Prime {
        message: String,
    },
    Worker {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree: Option<String>,
        message: String,
    },
}

crate::util::wire::string_enum! {
    /// What a firing came to.
    pub enum OutcomeStatus {
        Started = "started",
        Delivered = "delivered",
        /// Held until the running run ends.
        Queued = "queued",
        Skipped = "skipped",
        Failed = "failed",
    }
}

/// What a firing did. `status`: `started` (run id), `delivered`, `queued`
/// (held until the running run ends), `skipped` (reason), `failed` (reason).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub status: OutcomeStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

pub(super) fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trigger {
    /// Slug; assigned from the name when empty.
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    pub source: Source,
    pub target: TriggerTarget,
    #[serde(default)]
    pub overlap: Overlap,
    #[serde(default)]
    pub caps: Caps,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    #[serde(default = "Utc::now")]
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_fired_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_result: Option<Outcome>,
    /// Scheduler bookkeeping: the last time a schedule was served (missed times are measured from here).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tick: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub at: DateTime<Utc>,
    /// Source details: `kind`, and for webhooks `method`, `content_type`, `body_size`, `verified`.
    pub source: Value,
    pub outcome: Outcome,
}

#[derive(Debug)]
pub enum TriggerError {
    NotFound(String),
    Invalid(String),
    Conflict(String),
}

pub(super) fn invalid<T>(m: impl Into<String>) -> Result<T, TriggerError> {
    Err(TriggerError::Invalid(m.into()))
}

impl Source {
    pub fn kind(&self) -> &'static str {
        match self {
            Source::Schedule { .. } => "schedule",
            Source::Webhook { .. } => "webhook",
            Source::Event { .. } => "event",
            Source::Manual => "manual",
        }
    }
}

impl Outcome {
    pub(super) fn new(status: &str, run_id: Option<String>, reason: Option<String>) -> Self {
        Outcome { status: status.into(), run_id, reason }
    }
    pub fn skipped(reason: impl Into<String>) -> Self {
        Self::new("skipped", None, Some(reason.into()))
    }
    pub fn failed(reason: impl Into<String>) -> Self {
        Self::new("failed", None, Some(reason.into()))
    }
    pub(super) fn fired(&self) -> bool {
        matches!(self.status.as_str(), "started" | "delivered")
    }
}

impl std::fmt::Display for TriggerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TriggerError::NotFound(m) | TriggerError::Invalid(m) | TriggerError::Conflict(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for TriggerError {}

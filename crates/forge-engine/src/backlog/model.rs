//! The data model of a backlog (docs/design/backlog.md, section 4). These types are also the
//! persisted format (`projects/<id>/backlogs/<backlog>.json`) and, later, the wire format.

use chrono::{DateTime, Utc};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// At most this many items per backlog, backlogs per project, bytes of brief.
pub const MAX_ITEMS: usize = 500;
pub const MAX_BACKLOGS_PER_PROJECT: usize = 20;
pub const MAX_BRIEF_BYTES: usize = 4096;
/// Summaries and ledger entries are clipped to this many bytes.
pub const MAX_SUMMARY_BYTES: usize = 1024;
/// The newest ledger entries kept in full; older ones keep only their titles.
pub const LEDGER_FULL: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BacklogState {
    Active,
    Paused,
    Stopped,
}

/// The state shown to users: the stored one plus `Idle` and `Done`, which are derived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DerivedState {
    Active,
    Paused,
    Stopped,
    Idle,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotifyLevel {
    All,
    Failures,
    None,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailurePolicy {
    Stop,
    Skip,
    Ask,
    Retry { max: u32, then: Box<FailurePolicy> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergePolicy {
    Never,
    OnSuccess,
    Ask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DepFail {
    /// Stay blocked until the dependency is retried and succeeds, or skipped by the user.
    #[default]
    Wait,
    Skip,
    Run,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BacklogSettings {
    pub max_concurrency: u32,
    /// Lane -> max running items in it (1 for lanes not listed).
    pub lanes: IndexMap<String, u32>,
    pub on_failure: FailurePolicy,
    pub merge: MergePolicy,
    pub base: Option<String>,
    pub budget_usd: Option<f64>,
    pub max_worktrees: u32,
    pub keep_open: bool,
    pub notify: NotifyLevel,
    pub yield_to_interactive: bool,
    /// When merging a worktree hits rebase conflicts, let the item's role resolve them once
    /// (a worker run in the worktree) before asking the user (docs/design/backlog.md, 6.3).
    pub auto_resolve_conflicts: bool,
    /// Human review policy of the items' runs (docs/design/human-review.md section 7); unset
    /// (`null`) inherits the project's.
    pub human_review: Option<crate::types::review::ReviewPolicy>,
}

impl Default for BacklogSettings {
    fn default() -> Self {
        BacklogSettings {
            max_concurrency: 2,
            lanes: IndexMap::new(),
            on_failure: FailurePolicy::Ask,
            merge: MergePolicy::Ask,
            base: None,
            budget_usd: None,
            max_worktrees: 4,
            keep_open: true,
            notify: NotifyLevel::All,
            yield_to_interactive: true,
            auto_resolve_conflicts: true,
            human_review: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Work {
    Pipeline {
        name: String,
        #[serde(default)]
        arguments: Map<String, Value>,
        /// The pipeline input that gets the context block prepended: `None` is the first required
        /// string input, `""` turns the injection off.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_input: Option<String>,
    },
    #[serde(rename = "role", alias = "worker")]
    Worker {
        #[serde(rename = "role", alias = "worker")]
        worker: String,
        prompt: String,
        /// Declared outputs; empty means one string output `summary`.
        #[serde(default)]
        outputs: Vec<forge_pipeline::OutputSpec>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    #[default]
    Main,
    NewWorktree {
        #[serde(rename = "role", alias = "worker")]
        worker: String,
        #[serde(default)]
        name: Option<String>,
    },
    Worktree {
        id: String,
    },
}

/// A dependency; in input it may be just the item id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "DepRepr")]
pub struct Dep {
    pub item: String,
    pub on_fail: DepFail,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum DepRepr {
    Id(String),
    Full {
        item: String,
        #[serde(default)]
        on_fail: DepFail,
    },
}

impl From<DepRepr> for Dep {
    fn from(r: DepRepr) -> Dep {
        match r {
            DepRepr::Id(item) => Dep { item, on_fail: DepFail::Wait },
            DepRepr::Full { item, on_fail } => Dep { item, on_fail },
        }
    }
}

impl Dep {
    pub fn wait(item: &str) -> Dep {
        Dep { item: item.into(), on_fail: DepFail::Wait }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    Queued,
    Blocked,
    Running,
    WaitingForHuman,
    Succeeded,
    Failed,
    Skipped,
    Cancelled,
    Merging,
    MergeConflict,
}

impl ItemStatus {
    /// The item will not change on its own any more.
    pub fn is_terminal(self) -> bool {
        matches!(self, ItemStatus::Succeeded | ItemStatus::Failed | ItemStatus::Skipped | ItemStatus::Cancelled)
    }

    /// The item occupies its checkout.
    pub fn occupies_checkout(self) -> bool {
        matches!(self, ItemStatus::Running | ItemStatus::Merging)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptStatus {
    Running,
    Succeeded,
    Failed,
    Cancelled,
    /// The run was cut short by a server restart; doesn't count against `max_attempts`.
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attempt {
    pub n: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    pub started_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
    pub status: AttemptStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub cost_usd: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub title: String,
    pub work: Work,
    #[serde(default)]
    pub place: Place,
    #[serde(default)]
    pub deps: Vec<Dep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub position: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_failure: Option<FailurePolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge: Option<MergePolicy>,
    /// Expression over `outputs` (e.g. `outputs.done`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub success_when: Option<String>,
    #[serde(default = "one")]
    pub max_attempts: u32,
    pub status: ItemStatus,
    /// Why a `Blocked` item waits (shown in the UI).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<String>,
    #[serde(default)]
    pub attempts: Vec<Attempt>,
    /// Automatic resolutions of merge conflicts (worker runs in the item's worktree); `n` is the
    /// attempt whose work was being merged. Their cost counts toward the budget.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolutions: Vec<Attempt>,
    /// The item's run is parked on a human review (its id, e.g. `R3`): the item keeps its
    /// checkout but doesn't count toward `max_concurrency` or its lane (docs/design/human-review.md 8.4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awaiting_review: Option<String>,
    #[serde(default)]
    pub outputs: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
}

fn one() -> u32 {
    1
}

impl Item {
    /// The latest attempt, if any.
    pub fn last_attempt(&self) -> Option<&Attempt> {
        self.attempts.last()
    }

    /// Attempts that count against `max_attempts` (interrupted ones don't).
    pub fn counted_attempts(&self) -> u32 {
        self.attempts.iter().filter(|a| a.status != AttemptStatus::Interrupted).count() as u32
    }

    /// The cost of the attempts and of the automatic conflict resolutions.
    pub fn cost_usd(&self) -> f64 {
        self.attempts.iter().chain(&self.resolutions).map(|a| a.cost_usd).sum::<f64>() + 0.0 // an empty sum is -0.0
    }

    /// The automatic conflict resolution that is running, if any.
    pub fn running_resolution(&self) -> Option<&Attempt> {
        self.resolutions.last().filter(|r| r.status == AttemptStatus::Running)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub item: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ItemStatus>,
    pub summary: String,
    pub at: DateTime<Utc>,
    /// A note a worker added with `backlog_note`, not a finished item.
    #[serde(default)]
    pub note: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Backlog {
    pub id: String,
    pub project: String,
    pub title: String,
    pub state: BacklogState,
    #[serde(default)]
    pub settings: BacklogSettings,
    #[serde(default)]
    pub brief: String,
    /// Insertion order; start order is `(priority, position)`.
    #[serde(default)]
    pub items: IndexMap<String, Item>,
    #[serde(default)]
    pub ledger: Vec<LedgerEntry>,
    #[serde(default)]
    pub rev: u64,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Backlog {
    pub fn new(project: &str, id: &str, title: &str, created_by: &str) -> Backlog {
        let now = Utc::now();
        Backlog {
            id: id.into(),
            project: project.into(),
            title: title.into(),
            state: BacklogState::Active,
            settings: BacklogSettings::default(),
            brief: String::new(),
            items: IndexMap::new(),
            ledger: Vec::new(),
            rev: 0,
            created_by: created_by.into(),
            created_at: now,
            updated_at: now,
        }
    }

    /// The sum of the attempts' costs.
    pub fn spent(&self) -> f64 {
        self.items.values().map(Item::cost_usd).sum::<f64>() + 0.0
    }

    /// Nothing queued, blocked, running or waiting.
    pub fn is_drained(&self) -> bool {
        self.items.values().all(|i| i.status.is_terminal())
    }

    pub fn derived_state(&self) -> DerivedState {
        match self.state {
            BacklogState::Paused => DerivedState::Paused,
            BacklogState::Stopped => DerivedState::Stopped,
            BacklogState::Active if self.is_drained() => {
                if self.settings.keep_open {
                    DerivedState::Idle
                } else {
                    DerivedState::Done
                }
            }
            BacklogState::Active => DerivedState::Active,
        }
    }

    /// Append to the ledger: the entry's summary is clipped, and entries beyond the newest
    /// [`LEDGER_FULL`] keep only their titles.
    pub fn push_ledger(&mut self, mut e: LedgerEntry) {
        e.summary = clip(&e.summary, MAX_SUMMARY_BYTES);
        self.ledger.push(e);
        let n = self.ledger.len();
        if n > LEDGER_FULL {
            for old in &mut self.ledger[..n - LEDGER_FULL] {
                old.summary.clear();
            }
        }
    }
}

/// `s` cut to at most `max` bytes on a character boundary, with an ellipsis when cut.
pub fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max.saturating_sub(3);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &s[..end])
}

/// One line of the audit log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogLine {
    pub rev: u64,
    pub ts: DateTime<Utc>,
    pub actor: String,
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

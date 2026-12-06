//! The data of a human review (docs/design/human-review.md section 5.1).

use crate::types::review::ResolvedPolicy;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Longest title (characters); the first line is what notifications show.
pub const MAX_TITLE_CHARS: usize = 200;
/// Longest summary (characters).
pub const MAX_SUMMARY_CHARS: usize = 20_000;
/// Longest comment or message (characters).
pub const MAX_COMMENT_CHARS: usize = 20_000;
/// Most comments one review takes.
pub const MAX_COMMENTS: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    Open,
    Approved,
    ApprovedForward,
    ChangesRequested,
    GivenUp,
    Cancelled,
}

impl ReviewStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            ReviewStatus::Open => "open",
            ReviewStatus::Approved => "approved",
            ReviewStatus::ApprovedForward => "approved_forward",
            ReviewStatus::ChangesRequested => "changes_requested",
            ReviewStatus::GivenUp => "given_up",
            ReviewStatus::Cancelled => "cancelled",
        }
    }
    /// A person decided (not open, not cancelled).
    pub fn is_decided(&self) -> bool {
        !matches!(self, ReviewStatus::Open | ReviewStatus::Cancelled)
    }
}

/// What the reviewer decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Approve,
    ApproveForward,
    RequestChanges,
    GiveUp,
}

impl Decision {
    pub fn status(&self) -> ReviewStatus {
        match self {
            Decision::Approve => ReviewStatus::Approved,
            Decision::ApproveForward => ReviewStatus::ApprovedForward,
            Decision::RequestChanges => ReviewStatus::ChangesRequested,
            Decision::GiveUp => ReviewStatus::GivenUp,
        }
    }
}

/// What is under review.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Subject {
    /// The checkout (main workspace or worktree) against `base_commit`.
    Change {
        /// The checkout's folder.
        workspace: String,
        /// The project worktree id (`<worker>/<name>`), when the run works in one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        base_commit: String,
        /// Fingerprint of the working tree when the review opened (a tree id).
        tree: String,
    },
    /// A document; its text is kept as a snapshot file per review.
    Document {
        workspace: String,
        /// Path in the workspace, when the document is a file.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        /// The snapshot's file name (`R<n>.md` in the scope's `reviews/` folder).
        snapshot: String,
    },
}

impl Subject {
    pub fn workspace(&self) -> &str {
        match self {
            Subject::Change { workspace, .. } | Subject::Document { workspace, .. } => workspace,
        }
    }
    pub fn is_change(&self) -> bool {
        matches!(self, Subject::Change { .. })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    #[default]
    Head,
    Base,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewComment {
    /// `C<n>` within the review.
    pub id: String,
    pub path: String,
    /// 1-based line.
    pub line: u32,
    #[serde(default)]
    pub side: Side,
    pub body: String,
    pub author: String,
    pub created_at: DateTime<Utc>,
    /// The review round the comment was made in.
    pub round: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Review {
    /// `R<n>`, unique within the project (or the run, for runs without a project).
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The run whose node asks.
    pub run_id: String,
    /// The step's execution, e.g. `human#2`.
    pub exec_id: String,
    /// The top-most ancestor run (the run family).
    pub root_run: String,
    /// `<backlog>/<item>` when the family came from a backlog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backlog_item: Option<String>,
    /// 1 + the earlier reviews of the same step (root run, run, node).
    pub round: u32,
    pub title: String,
    #[serde(default)]
    pub summary: String,
    pub subject: Subject,
    /// What required the review.
    pub policy: ResolvedPolicy,
    /// The loop can take another round of feedback.
    pub feedback_open: bool,
    /// Approving lets a backlog item merge.
    #[serde(default)]
    pub merges: bool,
    pub status: ReviewStatus,
    #[serde(default)]
    pub comments: Vec<ReviewComment>,
    /// The reviewer's overall message with the decision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// `tree_changed` when an approval became a request for changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converted: Option<String>,
    /// The linked Forge question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    /// `vscode`, `web` or `question`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_via: Option<String>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<DateTime<Utc>>,
}

impl Review {
    /// The node id of the step (`human` for `human#2`).
    pub fn node(&self) -> &str {
        self.exec_id.split('#').next().unwrap_or(&self.exec_id)
    }
    pub fn scope(&self) -> String {
        crate::questions::scope_key(self.project.as_deref(), Some(&self.run_id))
    }
    /// Same step of the same run family (all rounds of one review step).
    pub fn same_step(&self, other: &Review) -> bool {
        self.root_run == other.root_run && self.run_id == other.run_id && self.node() == other.node()
    }
}

/// What the review step supplies to open a review.
#[derive(Debug, Clone)]
pub struct NewReview {
    pub project: Option<String>,
    pub run_id: String,
    pub exec_id: String,
    pub root_run: String,
    pub backlog_item: Option<String>,
    pub title: String,
    pub summary: String,
    pub subject: Subject,
    pub policy: ResolvedPolicy,
    pub feedback_open: bool,
    pub merges: bool,
}

/// A comment as the reviewer writes it.
#[derive(Debug, Clone, Deserialize)]
pub struct NewComment {
    pub path: String,
    pub line: u32,
    #[serde(default)]
    pub side: Side,
    pub body: String,
}

/// A changed file of a change review.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    /// `A`, `M`, `D` or `R`.
    pub status: String,
    pub binary: bool,
    pub additions: u32,
    pub deletions: u32,
    pub symlink: bool,
}

/// Why a review operation was refused.
#[derive(Debug, Clone, PartialEq)]
pub enum ReviewError {
    NotFound(String),
    Invalid(String),
    /// Refused in the review's state; `code` is a stable reason for clients (`not_open`,
    /// `tree_changed_no_budget`, `not_offered`).
    Conflict { code: &'static str, message: String },
    Forbidden(String),
    /// Binary content.
    Unsupported(String),
    TooLarge(String),
    Internal(String),
}

impl ReviewError {
    pub fn message(&self) -> &str {
        match self {
            ReviewError::NotFound(m) | ReviewError::Invalid(m) | ReviewError::Forbidden(m) | ReviewError::Unsupported(m) | ReviewError::TooLarge(m) | ReviewError::Internal(m) => m,
            ReviewError::Conflict { message, .. } => message,
        }
    }
    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        ReviewError::Conflict { code, message: message.into() }
    }
}

impl std::fmt::Display for ReviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for ReviewError {}

impl From<anyhow::Error> for ReviewError {
    fn from(e: anyhow::Error) -> Self {
        ReviewError::Internal(format!("{e:#}"))
    }
}

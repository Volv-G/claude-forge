//! Data types of the knowledge base (see docs/knowledge.md).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Project,
    Global,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Project => "project",
            Scope::Global => "global",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Active,
    PendingApproval,
    Rejected,
    Archived,
    /// Replaced by a newer revision (`superseded_by`); kept as history.
    Superseded,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Active => "active",
            Status::PendingApproval => "pending_approval",
            Status::Rejected => "rejected",
            Status::Archived => "archived",
            Status::Superseded => "superseded",
        }
    }
    pub fn parse(s: &str) -> Option<Status> {
        Some(match s {
            "active" => Status::Active,
            "pending_approval" | "pending" => Status::PendingApproval,
            "rejected" => Status::Rejected,
            "archived" => Status::Archived,
            "superseded" => Status::Superseded,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Author {
    /// `agent` or `user`.
    pub kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
}

impl Author {
    pub fn user(name: &str) -> Self {
        Author { kind: "user".into(), name: name.to_string(), worker: None, worktree: None }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Source {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Refs {
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

/// The approval question of a pending global note (a question of `project`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Approval {
    pub project: String,
    pub question: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<Approval>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reject_reason: Option<String>,
    /// Id of the project note this one was promoted from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promoted_from: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub id: String,
    pub scope: Scope,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub author: Author,
    #[serde(default)]
    pub source: Source,
    #[serde(default)]
    pub refs: Refs,
    pub status: Status,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub recall_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_recalled_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub meta: Meta,
    /// The older revision this note replaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<String>,
    /// The newer revision that replaced this note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
}

/// A note as shown to readers: with freshness and age.
#[derive(Debug, Clone, Serialize)]
pub struct NoteView {
    #[serde(flatten)]
    pub note: Note,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stale: Option<bool>,
    pub age_days: i64,
}

/// A search result.
#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    pub id: String,
    pub scope: Scope,
    pub title: String,
    /// Matches of a full-text hit are wrapped in `⟦…⟧`.
    pub snippet: String,
    /// Fused relevance, 0..1.
    pub score: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cosine: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bm25: Option<f64>,
    pub tags: Vec<String>,
    pub author: Author,
    pub source: Source,
    pub refs: Refs,
    pub status: Status,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub age_days: i64,
    pub recall_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stale: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeSel {
    Project,
    Global,
    Both,
}

impl ScopeSel {
    pub fn parse(s: &str) -> Option<ScopeSel> {
        Some(match s {
            "project" => ScopeSel::Project,
            "global" => ScopeSel::Global,
            "both" | "" => ScopeSel::Both,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone)]
pub struct RecallOpts {
    pub scope: ScopeSel,
    pub k: usize,
    pub tags: Vec<String>,
    /// Count the returned notes as recalled.
    pub mark_recalled: bool,
}

impl Default for RecallOpts {
    fn default() -> Self {
        RecallOpts { scope: ScopeSel::Both, k: 5, tags: vec![], mark_recalled: true }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ListFilter {
    /// `None`: every status.
    pub status: Option<Status>,
    pub tags: Vec<String>,
    pub limit: usize,
    pub offset: usize,
}

/// Per-project settings (`Project::knowledge`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KnowledgeConfig {
    #[serde(default = "yes")]
    pub auto_recall: bool,
    #[serde(default = "three")]
    pub k: usize,
}

fn yes() -> bool {
    true
}
fn three() -> usize {
    3
}

impl Default for KnowledgeConfig {
    fn default() -> Self {
        KnowledgeConfig { auto_recall: true, k: 3 }
    }
}

pub const MAX_AUTO_K: usize = 10;

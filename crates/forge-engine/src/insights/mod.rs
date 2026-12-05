//! Insights: analysis of recorded runs and chats (docs/design/self-improvement.md).
//!
//! Plain, deterministic Rust beside the stores: it reads run files (`runs/<id>/…`) and chat
//! transcripts (`chat.jsonl`, parsed as [`crate::model::LogEntry`] lines) directly and imports
//! nothing from `engine`, `chat`, `overseer`, `triggers` or `worker_runs` (guarded by
//! `tests/layering.rs`).

pub mod aggregate;
pub mod apply;
pub mod digest;
pub mod excerpt;
pub mod findings;
pub mod measure;
pub mod reports;
pub mod scope;
pub mod selection;

pub use aggregate::{aggregate, parse_window, Options, Report};
pub use findings::{detect, findings, Finding, FindingKind, FindingsReport};
pub use reports::{Change, ImprovementReport, Proposal, ProposalStatus, ReportStore};

#[cfg(test)]
mod tests;

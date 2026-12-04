//! Insights: analysis of recorded runs and chats (docs/design/self-improvement.md).
//!
//! Plain, deterministic Rust beside the stores: it reads run files (`runs/<id>/…`) and chat
//! transcripts (`chat.jsonl`, parsed as [`crate::model::LogEntry`] lines) directly and imports
//! nothing from `engine`, `chat`, `overseer`, `triggers` or `worker_runs` (guarded by
//! `tests/layering.rs`).

pub mod aggregate;

pub use aggregate::{aggregate, parse_window, Options, Report};

#[cfg(test)]
mod tests;

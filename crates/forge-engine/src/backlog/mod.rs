//! Backlogs: a live, editable graph of work items driven by a long-lived driver
//! (docs/design/backlog.md). Every item runs as an ordinary run; the state is item-level
//! JSON, so a backlog survives restarts and self-deploys.
//!
//! - [`model`]: the persisted types. [`store`]: the JSON snapshot and the audit log.
//! - [`sched`]: the pure planner (`plan` -> effects).
//! - [`manager`]: [`BacklogManager`], the commands and the one-task-per-backlog [`driver`].

pub mod context;
pub mod model;
pub mod sched;
pub mod store;

mod driver;
mod manager;

pub use manager::{AddAt, BacklogEvent, BacklogManager, BacklogPatch, BacklogSummary, DepsPatch, ItemInput, ItemPatch, Op, Outcome};
pub use model::*;

/// Why a backlog operation was refused.
#[derive(Debug)]
pub enum BacklogError {
    NotFound(String),
    /// A validation failure (unknown item, cycle, bad id, limits of the input).
    Invalid(String),
    /// The state forbids it, or `expected_rev` doesn't match.
    Conflict(String),
    Internal(anyhow::Error),
}

impl std::fmt::Display for BacklogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BacklogError::NotFound(m) | BacklogError::Invalid(m) | BacklogError::Conflict(m) => write!(f, "{m}"),
            BacklogError::Internal(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for BacklogError {}

#[cfg(test)]
mod tests;

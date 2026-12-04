//! Backlogs: a live, editable graph of work items driven by a long-lived driver
//! (docs/design/backlog.md). Every item runs as an ordinary run; the state is item-level
//! JSON, so a backlog survives restarts and self-deploys.
//!
//! - [`model`]: the persisted types. [`store`]: the JSON snapshot and the audit log.
//! - [`sched`]: the pure planner (`plan` -> effects).

pub mod model;
pub mod sched;
pub mod store;

pub use model::*;

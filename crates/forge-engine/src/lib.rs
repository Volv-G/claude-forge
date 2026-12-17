//! Claude Forge engine: executes pipeline graphs (tasks, agent sessions, `if` and
//! `any` nodes connected by wires; see docs/graph-model.md); persists runs; streams events.

pub mod activity;
pub mod advisor;
pub mod attachments;
pub mod app_instances;
pub mod app_setting;
pub mod backlog;
pub mod chat;
pub mod deliveries;
pub mod engine;
pub mod error;
pub mod events;
pub mod exec_sessions;
pub mod git;
pub mod grants;
pub mod insights;
pub mod knowledge;
pub mod library;
pub mod model;
pub mod overseer;
pub mod pages;
pub mod pin_files;
pub mod pin_roots;
pub mod pin_resolve;
pub mod pins;
pub mod process;
pub mod projects;
pub mod questions;
pub mod reviews;
pub mod sessions;
pub mod run_questions;
pub mod run_registry;
pub mod runtime;
pub mod screenshot;
pub mod shared_library;
pub mod speech;
pub mod store;
pub mod text;
pub mod toolchain;
pub mod triggers;
pub mod turn;
pub mod types;
pub mod usage_hold;
pub mod util;
pub mod worker_types;
pub mod allow_rules;
#[cfg(test)]
mod turn_tests;
pub mod worker_runs;
pub mod worktree_cleanup;
pub mod worktree_seed;
pub mod worktrees;

pub use engine::{Engine, EngineConfig, EngineError, ExecIdentity, ExecSink, GlobalEvent, GrantAsker, RunPlan, StartRunRequest, ValidationResult};
pub use error::{ChatError, LibraryError, PageError, ProjectError};
pub use model::*;

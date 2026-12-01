//! Claude Forge engine: executes pipelines made of deterministic tasks, agent
//! sessions, sub-graphs and loops; persists runs; streams events.

pub mod chat;
pub mod engine;
pub mod library;
pub mod model;
pub mod process;
pub mod projects;
pub mod sessions;
pub mod runtime;
pub mod store;

pub use engine::{Engine, EngineConfig, EngineError, ExecSink, GlobalEvent, StartRunRequest, ValidationResult};
pub use model::*;

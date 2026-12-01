//! Core types for Claude Forge: pipeline/component specs, the `{{ }}` template
//! language, condition expressions, and static validation.

pub mod expr;
pub mod graph;
pub mod spec;
pub mod template;
pub mod validate;
pub mod view;
pub mod wire;

pub use spec::*;

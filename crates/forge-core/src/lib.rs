//! Core types for Claude Forge: pipeline/component specs, the `{{ }}` template
//! language, condition expressions, and static validation.

pub mod expr;
pub mod spec;
pub mod template;
pub mod validate;

pub use spec::*;

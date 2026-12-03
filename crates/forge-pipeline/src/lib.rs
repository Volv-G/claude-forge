//! The pipeline language of Claude Forge. Pure: no I/O.
//!
//! - [`spec`]: the YAML model (pipelines and components, nodes, inputs, outputs).
//! - [`wire`] and [`expr`]: wire references (`node.output`) and condition expressions.
//! - [`template`]: the `{{ }}` template language.
//! - [`library`]: resolving `component:` references.
//! - [`graph`]: resolving a node to its implementation, inputs and outputs.
//! - [`validate`]: static validation producing diagnostics.
//! - [`view`]: the graph view served to the UI.

pub mod expr;
pub mod graph;
pub mod library;
pub mod spec;
pub mod template;
pub mod validate;
pub mod view;
pub mod wire;

pub use spec::*;

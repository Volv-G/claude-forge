//! Plain data types of the engine that depend on nothing else in the crate, so the modules
//! that store them (projects, model, deliveries, ...) don't have to import the modules that
//! produce them. Each type is re-exported from the module it used to live in.

pub mod attachments;
pub mod cleanup;
pub mod code_context;
pub mod events;
pub mod knowledge;
pub mod models;
pub mod review;
pub mod turn;
pub mod usage;
pub mod usage_limit;

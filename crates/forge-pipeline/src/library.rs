//! Resolving `component: <name>` and `pipeline: <name>` references.

use crate::spec::ComponentSpec;
use std::collections::HashMap;

/// Where a library entry came from, as named in diagnostics.
pub const ORIGIN_PROJECT: &str = "project copy";
pub const ORIGIN_LIBRARY: &str = "library";
pub const ORIGIN_BUILTIN: &str = "built-in";

/// Resolves `component: <name>` and `pipeline: <name>` references.
pub trait ComponentLibrary: Send + Sync {
    fn get(&self, name: &str) -> Option<ComponentSpec>;
    /// Which copy `get(name)` returns: [`ORIGIN_PROJECT`], [`ORIGIN_LIBRARY`] or
    /// [`ORIGIN_BUILTIN`]; `None` when unknown. Diagnostics about a referenced
    /// pipeline name it, so the user knows which copy to fix.
    fn origin(&self, _name: &str) -> Option<&'static str> {
        None
    }
}

/// A library with no components.
pub struct EmptyLibrary;
impl ComponentLibrary for EmptyLibrary {
    fn get(&self, _: &str) -> Option<ComponentSpec> {
        None
    }
}

impl ComponentLibrary for HashMap<String, ComponentSpec> {
    fn get(&self, name: &str) -> Option<ComponentSpec> {
        HashMap::get(self, name).cloned()
    }
}

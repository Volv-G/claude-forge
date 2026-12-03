//! Resolving `component: <name>` references.

use crate::spec::ComponentSpec;
use std::collections::HashMap;

/// Resolves `component: <name>` references.
pub trait ComponentLibrary: Send + Sync {
    fn get(&self, name: &str) -> Option<ComponentSpec>;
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

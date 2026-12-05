//! Knowledge settings that the project model carries.

use serde::{Deserialize, Serialize};

/// `Worker::kind` of the only role that writes knowledge.
pub const KIND_INVESTIGATOR: &str = "investigator";
/// The kind of the worker that analyses usage and proposes improvements (docs/design/self-improvement.md).
pub const KIND_OPTIMIZER: &str = "optimizer";

/// Per-project settings (`Project::knowledge`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KnowledgeConfig {
    #[serde(default = "yes")]
    pub auto_recall: bool,
    #[serde(default = "three")]
    pub k: usize,
}

fn yes() -> bool {
    true
}
fn three() -> usize {
    3
}

impl Default for KnowledgeConfig {
    fn default() -> Self {
        KnowledgeConfig { auto_recall: true, k: 3 }
    }
}

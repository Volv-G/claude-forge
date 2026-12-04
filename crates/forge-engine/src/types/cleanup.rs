//! A leftover of a removed worktree that is still to be deleted.

/// A cleanup path of a removed worktree that is still to be deleted.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PendingCleanup {
    pub slug: String,
    pub worktree_path: String,
    pub path: String,
}

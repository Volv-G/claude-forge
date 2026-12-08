//! Git worktrees owned by workers (see `docs/worktrees.md`).
//!
//! A worktree lives at `<data>/projects/<project>/worktrees/<worker>/<name>` on
//! branch `<worker>/<name>`, created from the project workspace's repository.
//! Everything here is blocking (git subprocesses with timeouts): async callers
//! should use `spawn_blocking`.

use crate::error::EngineError;
use crate::git;
use crate::projects::{valid_name, Project, Worktree};
use chrono::Utc;
use serde::Serialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;

type Result<T> = std::result::Result<T, EngineError>;

fn invalid(m: impl Into<String>) -> EngineError {
    EngineError::Invalid { message: m.into(), diagnostics: vec![] }
}
fn conflict(m: impl Into<String>) -> EngineError {
    EngineError::Conflict(m.into())
}
/// The words of the error `merge_worktree` returns when the rebase hit conflicts.
const REBASE_CONFLICTS: &str = "hit conflicts in:";

/// The merge of a worktree was refused because rebasing its branch onto the base hit conflicts
/// (not for another reason such as a dirty checkout): the worker can resolve it in the worktree.
pub fn is_rebase_conflict(e: &EngineError) -> bool {
    matches!(e, EngineError::Conflict(m) if m.contains(REBASE_CONFLICTS))
}

fn internal(e: anyhow::Error) -> EngineError {
    EngineError::Invalid { message: format!("{e:#}"), diagnostics: vec![] }
}

#[derive(Debug, Clone, Serialize)]
pub struct WorktreeInfo {
    pub id: String,
    pub worker: String,
    pub name: String,
    pub branch: String,
    pub base: String,
    pub path: String,
    pub created_at: chrono::DateTime<Utc>,
    /// The directory exists on disk.
    pub exists: bool,
    /// Commits on the branch that are not in `base` (None: unknown).
    pub ahead: Option<usize>,
    /// Commits on `base` that are not in the branch.
    pub behind: Option<usize>,
    /// Files with uncommitted changes in the worktree.
    pub dirty: Option<usize>,
    /// Ids of running runs in this worktree.
    pub active_runs: Vec<String>,
    /// Committer identity merge_worktree would use for the rebase (and where it comes from).
    pub merge_identity: String,
    /// What the worker's instance in this worktree is dedicated to.
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MergeReport {
    pub id: String,
    pub base: String,
    pub branch: String,
    pub commits: usize,
    /// The base branch was checked out in the project workspace and fast-forwarded there.
    pub workspace_updated: bool,
    /// Cleanup done after the merge (empty with `keep`).
    pub removed: Removed,
    pub kept: bool,
    /// Committer identity used for the rebase.
    pub identity: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Removed {
    pub directory: bool,
    pub branch: bool,
    /// Worker sessions (instances) dropped.
    pub instances: usize,
    /// Commits that were on the branch but not in its base (lost when abandoned).
    pub lost_commits: usize,
    /// Build folders (`worktree_cleanup`) deleted with the worktree.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cleaned: Vec<String>,
    /// Bytes freed by deleting them.
    pub freed_bytes: u64,
    /// Cleanup paths that were refused or could not be deleted.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cleanup_errors: Vec<String>,
}

impl Removed {
    /// One line about the build-folder cleanup for notices (empty when there was none).
    pub fn cleanup_note(&self) -> String {
        let mut r = crate::worktree_cleanup::CleanupReport { deleted: self.cleaned.clone(), freed_bytes: self.freed_bytes, errors: self.cleanup_errors.clone(), leftovers: vec![] };
        let d = r.describe();
        r.deleted.clear();
        d
    }
}

/// What housekeeping found and fixed (`unmerged` is only reported).
#[derive(Debug, Clone, Default, Serialize)]
pub struct Housekeeping {
    pub dropped_worktrees: Vec<String>,
    pub deleted_branches: Vec<String>,
    pub dropped_instances: Vec<String>,
    pub unmerged: Vec<String>,
    /// Build folders of vanished worktrees that were deleted.
    pub cleaned: Vec<String>,
    pub freed_bytes: u64,
}

impl Housekeeping {
    pub fn is_empty(&self) -> bool {
        self.dropped_worktrees.is_empty() && self.deleted_branches.is_empty() && self.dropped_instances.is_empty() && self.unmerged.is_empty() && self.cleaned.is_empty()
    }
}

/// Committer identity for commits Forge makes, and where it came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommitIdentity {
    pub name: String,
    pub email: String,
    /// `project setting`, `repository config`, `branch tip author` or `fallback`.
    pub source: &'static str,
}

impl CommitIdentity {
    pub fn describe(&self) -> String {
        format!("{} <{}> ({})", self.name, self.email, self.source)
    }
    /// Committer env vars (never written to a git config).
    fn env(&self) -> Vec<(String, String)> {
        vec![("GIT_COMMITTER_NAME".into(), self.name.clone()), ("GIT_COMMITTER_EMAIL".into(), self.email.clone())]
    }
    /// Run `git -c user.name=.. -c user.email=.. <args>` in `dir` with the committer env.
    fn run(&self, dir: &Path, args: &[&str], timeout: Duration) -> anyhow::Result<git::GitOut> {
        let (n, e) = (format!("user.name={}", self.name), format!("user.email={}", self.email));
        let mut full = vec!["-c", n.as_str(), "-c", e.as_str()];
        full.extend_from_slice(args);
        git::run_env(dir, &full, timeout, &self.env())
    }
}

pub const FALLBACK_IDENTITY: (&str, &str) = ("Claude Forge", "forge@localhost");

/// Identity for commits in `project`: project setting, then the repository's own
/// `user.name`/`user.email`, then the branch tip's author, then `Claude Forge`.
pub fn resolve_identity(project: &Project, repo: &Path, branch: &str) -> CommitIdentity {
    if let Some(g) = &project.git_identity {
        return CommitIdentity { name: g.name.clone(), email: g.email.clone(), source: "project setting" };
    }
    if let (Some(name), Some(email)) = (git::config_get(repo, "user.name"), git::config_get(repo, "user.email")) {
        return CommitIdentity { name, email, source: "repository config" };
    }
    if let Some((name, email)) = git::tip_author(repo, branch) {
        return CommitIdentity { name, email, source: "branch tip author" };
    }
    CommitIdentity { name: FALLBACK_IDENTITY.0.into(), email: FALLBACK_IDENTITY.1.into(), source: "fallback" }
}

/// First lines of git's message, bounded.
fn trim_message(m: &str) -> String {
    let s = m.lines().map(str::trim).filter(|l| !l.is_empty()).take(5).collect::<Vec<_>>().join(" | ");
    if s.chars().count() > 500 {
        format!("{}…", s.chars().take(500).collect::<String>())
    } else {
        s
    }
}

fn clean_path(p: &Path) -> PathBuf {
    crate::util::paths::clean_verbatim(std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))
}

/// Check `worktree_env`: variable names and that the templates render.
pub fn validate_worktree_env(env: &indexmap::IndexMap<String, String>) -> std::result::Result<(), String> {
    let scope = json!({"worktree": {"id": "w/n", "name": "n", "worker": "w", "slug": "w-n", "path": "/p"}});
    for (k, v) in env {
        let ok = k.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !ok {
            return Err(format!("worktree_env: `{k}` is not a valid environment variable name"));
        }
        if k.starts_with("FORGE_") {
            return Err(format!("worktree_env: `{k}`: names starting with FORGE_ are reserved"));
        }
        forge_pipeline::template::render_str(v, &scope).map_err(|e| format!("worktree_env `{k}`: {e}"))?;
    }
    Ok(())
}

/// Env vars for runs in `wt`: `FORGE_WORKTREE`, `FORGE_WORKTREE_PATH` and the
/// project's `worktree_env` templates.
pub fn run_env(project: &Project, wt: &Worktree) -> std::result::Result<Vec<(String, String)>, String> {
    let id = wt.id();
    let scope = json!({"worktree": {
        "id": id, "name": wt.name, "worker": wt.worker, "slug": id.replace('/', "-"), "path": wt.path,
    }});
    // The identity Forge commits with (as merge_worktree), for pipeline steps that commit.
    let who = resolve_identity(project, Path::new(&project.workspace), &wt.branch);
    let mut env = vec![
        ("FORGE_WORKTREE".to_string(), id),
        ("FORGE_WORKTREE_PATH".to_string(), wt.path.clone()),
        ("FORGE_GIT_NAME".to_string(), who.name),
        ("FORGE_GIT_EMAIL".to_string(), who.email),
    ];
    for (k, tpl) in &project.worktree_env {
        let v = forge_pipeline::template::render_str(tpl, &scope).map_err(|e| format!("worktree_env `{k}`: {e}"))?;
        env.retain(|(ek, _)| ek != k);
        env.push((k.clone(), v));
    }
    Ok(env)
}

mod housekeeping;
mod manager;
pub mod resolve;
mod status_cache;

pub use manager::WorktreeManager;

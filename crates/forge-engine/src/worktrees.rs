//! Git worktrees owned by workers (see `docs/worktrees.md`).
//!
//! A worktree lives at `<data>/projects/<project>/worktrees/<worker>/<name>` on
//! branch `<worker>/<name>`, created from the project workspace's repository.
//! Everything here is blocking (git subprocesses with timeouts): async callers
//! should use `spawn_blocking`.

use crate::engine::{Engine, EngineError};
use crate::git;
use crate::model::RunStatus;
use crate::projects::{valid_name, Project, Worktree};
use chrono::Utc;
use serde::Serialize;
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, EngineError>;

fn invalid(m: impl Into<String>) -> EngineError {
    EngineError::Invalid { message: m.into(), diagnostics: vec![] }
}
fn conflict(m: impl Into<String>) -> EngineError {
    EngineError::Conflict(m.into())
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

#[derive(Clone)]
struct Status {
    exists: bool,
    ahead: Option<usize>,
    behind: Option<usize>,
    dirty: Option<usize>,
    identity: String,
}

fn cache() -> &'static Mutex<HashMap<String, (Instant, Status)>> {
    static C: OnceLock<Mutex<HashMap<String, (Instant, Status)>>> = OnceLock::new();
    C.get_or_init(Default::default)
}
const CACHE_TTL: Duration = Duration::from_secs(3);

/// Per-worktree lock: start_run (until the run is registered as active) and
/// remove/merge of the same worktree exclude each other.
pub(crate) fn wt_lock(project: &str, id: &str) -> Arc<Mutex<()>> {
    static L: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    L.get_or_init(Default::default).lock().unwrap().entry(format!("{project}\n{id}")).or_default().clone()
}

/// Minimum time between background sweeps of one project.
const SWEEP_EVERY: Duration = Duration::from_secs(600);

fn sweep_times() -> &'static Mutex<HashMap<String, Instant>> {
    static C: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

fn invalidate(path: &str) {
    cache().lock().unwrap().remove(path);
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
    let c = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    match c.to_string_lossy().strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => c,
    }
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
    let mut env = vec![("FORGE_WORKTREE".to_string(), id), ("FORGE_WORKTREE_PATH".to_string(), wt.path.clone())];
    for (k, tpl) in &project.worktree_env {
        let v = forge_pipeline::template::render_str(tpl, &scope).map_err(|e| format!("worktree_env `{k}`: {e}"))?;
        env.retain(|(ek, _)| ek != k);
        env.push((k.clone(), v));
    }
    Ok(env)
}

impl Engine {
    fn wt_project(&self, project: &str) -> Result<Project> {
        self.projects().get(project).ok_or_else(|| EngineError::NotFound(format!("project `{project}` not found")))
    }

    fn wt_record(&self, project: &str, id: &str) -> Result<Worktree> {
        self.projects().worktree(project, id).ok_or_else(|| EngineError::NotFound(format!("worktree `{id}` not found in project `{project}`")))
    }

    fn wt_active_runs(&self, project: &str, id: &str) -> Vec<String> {
        self.list_runs()
            .into_iter()
            .filter(|r| r.project_id.as_deref() == Some(project) && r.worktree.as_deref() == Some(id) && r.status == RunStatus::Running)
            .map(|r| r.id)
            .collect()
    }

    fn wt_status(&self, project: &Project, wt: &Worktree) -> Status {
        let workspace = Path::new(&project.workspace);
        if let Some((at, s)) = cache().lock().unwrap().get(&wt.path) {
            if at.elapsed() < CACHE_TTL {
                return s.clone();
            }
        }
        let exists = Path::new(&wt.path).is_dir();
        let st = if exists {
            let (ahead, behind) = git::ahead_behind(workspace, &wt.base, &wt.branch).map_or((None, None), |(a, b)| (Some(a), Some(b)));
            let dirty = git::dirty_paths(Path::new(&wt.path)).ok().map(|d| d.len());
            Status { exists, ahead, behind, dirty, identity: resolve_identity(project, workspace, &wt.branch).describe() }
        } else {
            Status { exists, ahead: None, behind: None, dirty: None, identity: String::new() }
        };
        cache().lock().unwrap().insert(wt.path.clone(), (Instant::now(), st.clone()));
        st
    }

    fn wt_info(&self, project: &Project, wt: &Worktree) -> WorktreeInfo {
        let st = self.wt_status(project, wt);
        WorktreeInfo {
            id: wt.id(),
            worker: wt.worker.clone(),
            name: wt.name.clone(),
            branch: wt.branch.clone(),
            base: wt.base.clone(),
            path: wt.path.clone(),
            created_at: wt.created_at,
            exists: st.exists,
            ahead: st.ahead,
            behind: st.behind,
            dirty: st.dirty,
            active_runs: self.wt_active_runs(&project.id, &wt.id()),
            merge_identity: st.identity,
            labels: project.workers.get(&wt.worker).and_then(|w| w.instances.get(&wt.id())).map(|i| i.labels.clone()).unwrap_or_default(),
        }
    }

    /// Worktrees of a project (optionally one worker's). A read: it only prunes
    /// stale git metadata (never work); deleting leftovers is [Self::worktree_housekeeping]'s job.
    pub fn list_worktrees(&self, project: &str, worker: Option<&str>) -> Result<Vec<WorktreeInfo>> {
        let p = self.wt_project(project)?;
        if p.worktrees.values().any(|w| !Path::new(&w.path).is_dir()) {
            let _ = git::run(Path::new(&p.workspace), &["worktree", "prune"], git::QUICK);
        }
        self.worktree_infos(project, worker)
    }

    /// Worktrees with their (briefly cached) git status, without housekeeping.
    pub fn worktree_infos(&self, project: &str, worker: Option<&str>) -> Result<Vec<WorktreeInfo>> {
        let p = self.wt_project(project)?;
        Ok(p.worktrees.values().filter(|w| worker.is_none_or(|n| w.worker == n)).map(|w| self.wt_info(&p, w)).collect())
    }

    pub fn create_worktree(&self, project: &str, worker: &str, name: &str, base: Option<&str>) -> Result<WorktreeInfo> {
        self.create_worktree_labeled(project, worker, name, base, &[])
    }

    /// Like [Self::create_worktree], and sets the labels of the worker's new instance there.
    pub fn create_worktree_labeled(&self, project: &str, worker: &str, name: &str, base: Option<&str>, labels: &[String]) -> Result<WorktreeInfo> {
        let labels = crate::projects::normalize_labels(labels).map_err(internal)?;
        let p = self.wt_project(project)?;
        if p.archived_at.is_some() {
            return Err(conflict(format!("project `{project}` is archived")));
        }
        if !p.workers.contains_key(worker) {
            return Err(EngineError::NotFound(format!("worker `{worker}` not found")));
        }
        if !valid_name(name) {
            return Err(invalid("worktree name must be lowercase letters, digits, `-` or `_` (max 64)"));
        }
        let id = format!("{worker}/{name}");
        if p.worktrees.contains_key(&id) {
            return Err(conflict(format!("worktree `{id}` already exists")));
        }
        let ws = Path::new(&p.workspace);
        git::toplevel(ws).map_err(internal)?;
        let base = match base.map(str::trim).filter(|b| !b.is_empty()) {
            Some(b) => b.to_string(),
            None => git::current_branch(ws)
                .map_err(internal)?
                .ok_or_else(|| invalid("the workspace has a detached HEAD: pass `base` (a local branch)"))?,
        };
        if !git::branch_exists(ws, &base).map_err(internal)? {
            return Err(invalid(format!("base `{base}` is not a local branch of the workspace repository")));
        }
        let branch = id.clone();
        if git::branch_exists(ws, &branch).map_err(internal)? {
            return Err(conflict(format!("branch `{branch}` already exists in the repository")));
        }
        let path = self.new_worktree_root(&p).join(worker).join(name);
        if path.exists() {
            return Err(conflict(format!("`{}` already exists", path.display())));
        }
        std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| internal(e.into()))?;
        let path_s = path.display().to_string();
        let o = git::run(ws, &["worktree", "add", "-b", &branch, &path_s, &base], git::SLOW).map_err(internal)?;
        if !o.ok {
            return Err(invalid(format!("git worktree add failed: {}", o.message())));
        }
        let wt = Worktree {
            worker: worker.to_string(),
            name: name.to_string(),
            branch: branch.clone(),
            base,
            path: clean_path(&path).display().to_string(),
            created_at: Utc::now(),
        };
        let _ = self.projects().set_created_branch(project, &branch, true);
        if let Err(e) = self.projects().add_worktree(project, wt.clone()) {
            let _ = self.projects().set_created_branch(project, &branch, false);
            let _ = git::run(ws, &["worktree", "remove", "--force", &path_s], git::SLOW);
            let _ = git::run(ws, &["branch", "-D", &branch], git::QUICK);
            return Err(internal(e));
        }
        if !labels.is_empty() {
            self.projects().set_instance_labels(project, worker, &wt.id(), &labels).map_err(internal)?;
        }
        let p = self.wt_project(project)?;
        Ok(self.wt_info(&p, &wt))
    }

    /// Rebase the worktree's branch onto its base, fast-forward the base, then
    /// (unless `keep`) remove the worktree, its branch and the workers' sessions in it.
    pub fn merge_worktree(&self, project: &str, id: &str, keep: bool) -> Result<MergeReport> {
        let lock = wt_lock(project, id);
        let out = {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            self.merge_worktree_locked(project, id, keep)
        };
        let _ = self.worktree_housekeeping(project);
        out
    }

    fn merge_worktree_locked(&self, project: &str, id: &str, keep: bool) -> Result<MergeReport> {
        let p = self.wt_project(project)?;
        let wt = self.wt_record(project, id)?;
        let ws = Path::new(&p.workspace);
        let wtp = Path::new(&wt.path);
        if !wtp.is_dir() {
            return Err(conflict(format!("the directory of worktree `{id}` is missing; the next housekeeping sweep cleans it up (or remove_worktree)")));
        }
        let active = self.wt_active_runs(project, id);
        if !active.is_empty() {
            return Err(conflict(format!("runs are active in worktree `{id}` ({}); wait for them or cancel them", active.join(", "))));
        }
        let dirty = git::dirty_paths(wtp).map_err(internal)?;
        if !dirty.is_empty() {
            return Err(conflict(format!("worktree `{id}` has uncommitted changes ({} files, e.g. {}); commit or discard them first", dirty.len(), dirty[0])));
        }
        let root = git::toplevel(ws).map_err(internal)?;
        if !git::branch_exists(&root, &wt.base).map_err(internal)? {
            return Err(invalid(format!("base branch `{}` no longer exists", wt.base)));
        }
        let (commits, _) = git::ahead_behind(&root, &wt.base, &wt.branch).ok_or_else(|| invalid("could not compare the branch with its base"))?;
        if commits == 0 {
            return Err(conflict(format!("nothing to merge: `{}` has no commits that are not already in `{}`", wt.branch, wt.base)));
        }
        // Refuse (before changing anything) if fast-forwarding would clobber local edits.
        let checked_out_here = git::current_branch(&root).map_err(internal)?.as_deref() == Some(wt.base.as_str());
        if checked_out_here {
            let affected = git::ok(&root, &["diff", "--name-only", &format!("{}...{}", wt.base, wt.branch)], git::QUICK).map_err(internal)?.lines();
            let local = git::dirty_paths(&root).map_err(internal)?;
            let clash: Vec<&String> = affected.iter().filter(|f| local.iter().any(|l| l == *f)).collect();
            if !clash.is_empty() {
                return Err(conflict(format!(
                    "`{}` is checked out in the project workspace with uncommitted changes to files this merge touches ({}); commit or stash them first. Nothing was changed.",
                    wt.base,
                    clash.iter().take(10).map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
                )));
            }
        }
        let who = resolve_identity(&p, &root, &wt.branch);
        let o = who.run(wtp, &["rebase", &wt.base], git::SLOW).map_err(internal)?;
        if !o.ok {
            // Real conflicts show as unmerged paths; anything else is a plain failure.
            let conflicts = git::run(wtp, &["diff", "--name-only", "--diff-filter=U"], git::QUICK).map(|c| c.lines()).unwrap_or_default();
            let _ = who.run(wtp, &["rebase", "--abort"], git::SLOW);
            invalidate(&wt.path);
            if conflicts.is_empty() {
                return Err(invalid(format!(
                    "rebase failed: {}. The rebase was aborted; nothing was changed.",
                    trim_message(&o.message())
                )));
            }
            return Err(conflict(format!(
                "rebasing `{}` onto `{}` hit conflicts in: {}. The rebase was aborted; nothing was changed. Have the worker rebase/merge `{}` in its worktree and resolve them, then merge again.",
                wt.branch,
                wt.base,
                conflicts.join(", "),
                wt.base
            )));
        }
        invalidate(&wt.path);
        let adv = if checked_out_here {
            git::run(&root, &["merge", "--ff-only", &wt.branch], git::SLOW)
        } else {
            git::run(&root, &["branch", "-f", &wt.base, &wt.branch], git::QUICK)
        }
        .map_err(internal)?;
        if !adv.ok {
            return Err(conflict(format!(
                "`{}` was rebased onto `{}` but `{}` could not be fast-forwarded: {}. The worktree and branch are kept.",
                wt.branch, wt.base, wt.base, adv.message()
            )));
        }
        let mut removed = Removed::default();
        if !keep {
            // Fully merged: nothing can be lost.
            removed = self.wt_cleanup(project, &p, &wt, true, true, 0)?;
        }
        Ok(MergeReport { id: id.to_string(), base: wt.base, branch: wt.branch, commits, workspace_updated: checked_out_here, removed, kept: keep, identity: who.describe() })
    }

    /// Abandon (or clean up) a worktree: delete its directory, its branch
    /// (unless `delete_branch` is false) and the workers' sessions in it.
    /// Needs `force` for uncommitted changes or commits not merged into the base.
    pub fn remove_worktree(&self, project: &str, id: &str, delete_branch: bool, force: bool) -> Result<Removed> {
        let lock = wt_lock(project, id);
        let out = {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            self.remove_worktree_locked(project, id, delete_branch, force)
        };
        let _ = self.worktree_housekeeping(project);
        out
    }

    fn remove_worktree_locked(&self, project: &str, id: &str, delete_branch: bool, force: bool) -> Result<Removed> {
        let p = self.wt_project(project)?;
        let wt = self.wt_record(project, id)?;
        let active = self.wt_active_runs(project, id);
        if !active.is_empty() {
            return Err(conflict(format!("runs are active in worktree `{id}` ({}); wait for them or cancel them", active.join(", "))));
        }
        let ws = Path::new(&p.workspace);
        let exists = Path::new(&wt.path).is_dir();
        if exists && !force {
            let dirty = git::dirty_paths(Path::new(&wt.path)).map_err(internal)?;
            if !dirty.is_empty() {
                return Err(conflict(format!(
                    "worktree `{id}` has uncommitted changes ({} files, e.g. {}) that would be lost; pass force: true to delete it anyway",
                    dirty.len(),
                    dirty[0]
                )));
            }
        }
        let mut lost = 0;
        if delete_branch && git::branch_exists(ws, &wt.branch).unwrap_or(false) {
            let against = if git::branch_exists(ws, &wt.base).unwrap_or(false) { wt.base.clone() } else { "HEAD".to_string() };
            lost = git::ahead_behind(ws, &against, &wt.branch).map_or(0, |(a, _)| a);
            if lost > 0 && !force {
                return Err(conflict(format!(
                    "branch `{}` has {lost} commit(s) that are not in `{}` and would be lost; merge it first (merge_worktree) or pass force: true to abandon them",
                    wt.branch, against
                )));
            }
        }
        self.wt_cleanup(project, &p, &wt, delete_branch, true, lost)
    }

    fn wt_cleanup(&self, project: &str, p: &Project, wt: &Worktree, delete_branch: bool, force_dir: bool, lost: usize) -> Result<Removed> {
        let ws = Path::new(&p.workspace);
        let mut removed = Removed { lost_commits: lost, ..Default::default() };
        if Path::new(&wt.path).is_dir() {
            let mut args = vec!["worktree", "remove"];
            if force_dir {
                args.push("--force");
            }
            args.push(&wt.path);
            let o = git::run(ws, &args, git::SLOW).map_err(internal)?;
            if !o.ok {
                return Err(conflict(format!("could not remove worktree `{}`: {}", wt.id(), o.message())));
            }
            removed.directory = true;
        } else {
            let _ = git::run(ws, &["worktree", "prune"], git::QUICK);
        }
        invalidate(&wt.path);
        if delete_branch && git::branch_exists(ws, &wt.branch).unwrap_or(false) {
            let o = git::run(ws, &["branch", "-D", &wt.branch], git::QUICK).map_err(internal)?;
            removed.branch = o.ok;
            if o.ok {
                let _ = self.projects().set_created_branch(project, &wt.branch, false);
            }
        }
        removed.instances = self.projects().remove_worktree_record(project, &wt.id()).map_err(internal)?;
        // The worktree is gone: delete its build folders (best effort, never fails the removal).
        let rep = crate::worktree_cleanup::cleanup_worktree(p, wt, &self.cleanup_protected(p));
        self.remember_leftovers(project, wt, &rep);
        removed.cleaned = rep.deleted;
        removed.freed_bytes = rep.freed_bytes;
        removed.cleanup_errors = rep.errors;
        Ok(removed)
    }

    /// Where NEW worktrees of `p` go (`<worker>/<name>` below it). Only used at creation:
    /// every other operation uses the path recorded in the registry.
    pub fn new_worktree_root(&self, p: &Project) -> PathBuf {
        match p.worktrees_dir.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
            Some(d) => Path::new(d).join(&p.id),
            None => self.projects().dir(&p.id).join("worktrees"),
        }
    }

    /// Validate a `worktrees_dir` value for `project`; `""` clears the setting (`Ok(None)`).
    /// The folder must be absolute, outside the workspace, not be (or contain) the data dir,
    /// workspace or profile root, and be creatable (it is created if missing).
    pub fn validate_worktrees_dir(&self, project: &str, dir: &str) -> std::result::Result<Option<String>, String> {
        let dir = dir.trim();
        if dir.is_empty() {
            return Ok(None);
        }
        let p = self.projects().get(project).ok_or_else(|| format!("project `{project}` not found"))?;
        let path = Path::new(dir);
        if !path.is_absolute() {
            return Err(format!("worktrees_dir `{dir}` is not an absolute path"));
        }
        if path.components().any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::CurDir)) {
            return Err(format!("worktrees_dir `{dir}` must not contain `.` or `..`"));
        }
        if !path.components().any(|c| matches!(c, std::path::Component::Normal(_))) {
            return Err(format!("worktrees_dir `{dir}` is a drive or filesystem root: pick a folder"));
        }
        let n = crate::worktree_cleanup::normalize(path);
        let ws = crate::worktree_cleanup::normalize(Path::new(&p.workspace));
        if n.starts_with(&ws) {
            return Err(format!("worktrees_dir `{dir}` is inside the project workspace"));
        }
        for prot in self.cleanup_protected(&p) {
            if crate::worktree_cleanup::normalize(&prot).starts_with(&n) {
                return Err(format!("worktrees_dir `{dir}` is, or is a parent of, `{}` (the data folder, the project workspace or your user profile)", prot.display()));
            }
        }
        std::fs::create_dir_all(path).map_err(|e| format!("worktrees_dir `{dir}` can't be created: {e}"))?;
        let probe = path.join(format!(".forge-write-test-{}", std::process::id()));
        std::fs::write(&probe, b"").map_err(|e| format!("worktrees_dir `{dir}` is not writable: {e}"))?;
        let _ = std::fs::remove_file(&probe);
        Ok(Some(dir.to_string()))
    }

    /// Folders a cleanup must never touch (see [crate::worktree_cleanup::protected_paths]).
    pub fn cleanup_protected(&self, p: &Project) -> Vec<PathBuf> {
        crate::worktree_cleanup::protected_paths(&self.config().data_dir, Path::new(&p.workspace))
    }

    /// Check `worktree_cleanup` templates of `project` against its data/workspace/profile folders.
    pub fn validate_worktree_cleanup(&self, project: &str, templates: &[String]) -> std::result::Result<(), String> {
        let p = self.projects().get(project).ok_or_else(|| format!("project `{project}` not found"))?;
        let sample = self.projects().dir(project).join("worktrees").join("wk9").join("nm9");
        crate::worktree_cleanup::validate_templates(templates, &self.cleanup_protected(&p), &sample)
    }

    /// Keep paths that could not be deleted completely for the next housekeeping.
    fn remember_leftovers(&self, project: &str, wt: &Worktree, rep: &crate::worktree_cleanup::CleanupReport) {
        if rep.leftovers.is_empty() {
            return;
        }
        let slug = wt.id().replace('/', "-");
        let entries: Vec<crate::worktree_cleanup::PendingCleanup> = rep
            .leftovers
            .iter()
            .map(|l| crate::worktree_cleanup::PendingCleanup { slug: slug.clone(), worktree_path: wt.path.clone(), path: l.display().to_string() })
            .collect();
        let _ = self.projects().update(project, |p| {
            for e in entries {
                if !p.cleanup_pending.contains(&e) {
                    p.cleanup_pending.push(e);
                }
            }
        });
    }

    /// Fix stale state; never deletes unmerged work (that is only reported).
    pub fn worktree_housekeeping(&self, project: &str) -> Result<Housekeeping> {
        let p = self.wt_project(project)?;
        let mut rep = Housekeeping::default();
        let ws = Path::new(&p.workspace);
        if git::toplevel(ws).is_err() {
            return Ok(rep);
        }
        // 1. Recorded worktrees whose directory is gone.
        let gone: Vec<Worktree> = p.worktrees.values().filter(|w| !Path::new(&w.path).is_dir()).cloned().collect();
        if !gone.is_empty() {
            let _ = git::run(ws, &["worktree", "prune"], git::QUICK);
        }
        let mut handled: Vec<String> = Vec::new();
        for wt in gone {
            let id = wt.id();
            handled.push(wt.branch.clone());
            if !self.wt_active_runs(project, &id).is_empty() {
                continue;
            }
            if git::branch_exists(ws, &wt.branch).unwrap_or(false) {
                let against = if git::branch_exists(ws, &wt.base).unwrap_or(false) { wt.base.clone() } else { "HEAD".to_string() };
                match git::ahead_behind(ws, &against, &wt.branch) {
                    Some((0, _)) => {
                        if git::run(ws, &["branch", "-D", &wt.branch], git::QUICK).is_ok_and(|o| o.ok) {
                            let _ = self.projects().set_created_branch(project, &wt.branch, false);
                            rep.deleted_branches.push(wt.branch.clone());
                        }
                    }
                    Some((n, _)) => rep.unmerged.push(format!("branch `{}` has {n} commit(s) not in `{against}` (its worktree directory is gone); kept", wt.branch)),
                    None => rep.unmerged.push(format!("branch `{}` could not be compared with `{against}`; kept", wt.branch)),
                }
            }
            if self.projects().remove_worktree_record(project, &id).is_ok() {
                rep.dropped_worktrees.push(id);
            }
            invalidate(&wt.path);
            // Its build folders go with it.
            let cl = crate::worktree_cleanup::cleanup_worktree(&p, &wt, &self.cleanup_protected(&p));
            self.remember_leftovers(project, &wt, &cl);
            rep.freed_bytes += cl.freed_bytes;
            rep.cleaned.extend(cl.deleted);
        }
        // 1b. Cleanup folders of removed worktrees that could not be deleted before.
        let cur = self.wt_project(project)?;
        // A slug that is in use again (a new worktree of the same name) is not pending any more.
        let live: Vec<String> = cur.worktrees.keys().map(|k| k.replace('/', "-")).collect();
        let pending: Vec<_> = cur.cleanup_pending.iter().filter(|c| !live.contains(&c.slug)).cloned().collect();
        if !cur.cleanup_pending.is_empty() {
            let (cl, left) = crate::worktree_cleanup::retry_pending(&pending, &self.cleanup_protected(&p));
            let _ = self.projects().update(project, |p| p.cleanup_pending = left);
            rep.freed_bytes += cl.freed_bytes;
            rep.cleaned.extend(cl.deleted);
        }
        // 2. Orphan `<worker>/<name>` branches (no record) that Forge created and that are fully merged into HEAD.
        //    Hand-made branches with such names are left alone.
        let p = self.wt_project(project)?;
        for w in p.workers.keys() {
            let prefix = format!("refs/heads/{w}/");
            let Ok(o) = git::run(ws, &["for-each-ref", "--format=%(refname:short)", &prefix], git::QUICK) else { continue };
            for branch in o.lines() {
                let Some(name) = branch.strip_prefix(&format!("{w}/")) else { continue };
                if !valid_name(name) || p.worktrees.contains_key(&branch) || handled.contains(&branch) || !p.created_branches.contains(&branch) {
                    continue;
                }
                // Still checked out somewhere (e.g. a worktree made by hand)? `branch -d` refuses; fine.
                match git::ahead_behind(ws, "HEAD", &branch) {
                    Some((0, _)) => {
                        if git::run(ws, &["branch", "-d", &branch], git::QUICK).is_ok_and(|o| o.ok) {
                            let _ = self.projects().set_created_branch(project, &branch, false);
                            rep.deleted_branches.push(branch.clone());
                        }
                    }
                    Some((n, _)) => rep.unmerged.push(format!("branch `{branch}` has {n} commit(s) not merged into the workspace branch and no worktree; kept")),
                    None => {}
                }
            }
        }
        // 3. Instances of worktrees that no longer exist.
        for (worker, wt) in self.projects().prune_instances(project) {
            rep.dropped_instances.push(format!("{worker} in {wt}"));
        }
        if !rep.is_empty() {
            tracing::info!("worktree housekeeping for project {project}: {rep:?}");
        }
        Ok(rep)
    }

    /// Housekeeping for one project unless it ran within the last 10 minutes (any caller).
    pub fn worktree_sweep(&self, project: &str) -> Option<Housekeeping> {
        {
            let mut t = sweep_times().lock().unwrap();
            if t.get(project).is_some_and(|at| at.elapsed() < SWEEP_EVERY) {
                return None;
            }
            t.insert(project.to_string(), Instant::now());
        }
        self.worktree_housekeeping(project).ok()
    }

    /// Rate-limited housekeeping for every project (the periodic background sweep).
    pub fn worktree_sweep_all(&self) {
        for p in self.projects().list() {
            if !p.worktrees.is_empty() || !p.workers.is_empty() {
                self.worktree_sweep(&p.id);
            }
        }
    }

    /// Housekeeping for every project (run at server start).
    pub fn worktree_housekeeping_all(&self) {
        for p in self.projects().list() {
            sweep_times().lock().unwrap().insert(p.id.clone(), Instant::now());
            if !p.worktrees.is_empty() || !p.workers.is_empty() {
                if let Err(e) = self.worktree_housekeeping(&p.id) {
                    tracing::warn!("worktree housekeeping for {}: {e}", p.id);
                }
            }
        }
    }
}

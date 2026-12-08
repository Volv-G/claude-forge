//! The worktree manager: git worktrees of workers (create, merge, remove) with the
//! per-worktree locks and the status cache it owns.

use super::status_cache::{Status, StatusCache};
use super::*;
use crate::run_registry::RunRegistry;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use crate::projects::ProjectStore;

pub struct WorktreeManager {
    pub(super) projects: Arc<ProjectStore>,
    pub(super) data_dir: PathBuf,
    pub(super) registry: Arc<RunRegistry>,
    /// Per-worktree locks: `start_run` (until the run is registered as active) and
    /// remove/merge of the same worktree exclude each other.
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    pub(super) cache: StatusCache,
    /// When each project was last swept (housekeeping), for the rate limit.
    pub(super) sweep_times: Mutex<HashMap<String, Instant>>,
}

impl WorktreeManager {
    pub fn new(projects: Arc<ProjectStore>, data_dir: PathBuf, registry: Arc<RunRegistry>) -> Self {
        WorktreeManager { projects, data_dir, registry, locks: Mutex::new(HashMap::new()), cache: StatusCache::default(), sweep_times: Mutex::new(HashMap::new()) }
    }

    /// The lock of one worktree (`id` is `<worker>/<name>`).
    pub(crate) fn lock(&self, project: &str, id: &str) -> Arc<Mutex<()>> {
        self.locks.lock().unwrap().entry(format!("{project}\n{id}")).or_default().clone()
    }

    /// Forget the lock of a worktree that is gone.
    pub(super) fn forget_lock(&self, project: &str, id: &str) {
        self.locks.lock().unwrap().remove(&format!("{project}\n{id}"));
    }

    pub(super) fn wt_project(&self, project: &str) -> Result<Project> {
        self.projects.get(project).ok_or_else(|| EngineError::NotFound(format!("project `{project}` not found")))
    }

    pub(super) fn wt_record(&self, project: &str, id: &str) -> Result<Worktree> {
        self.projects.worktree(project, id).ok_or_else(|| EngineError::NotFound(format!("worktree `{id}` not found in project `{project}`")))
    }

    pub(super) fn wt_active_runs(&self, project: &str, id: &str) -> Vec<String> {
        self.registry.active_runs(project, id)
    }

    pub(super) fn wt_status(&self, project: &Project, wt: &Worktree) -> Status {
        let workspace = Path::new(&project.workspace);
        if let Some(s) = self.cache.fresh(&wt.path) {
            return s;
        }
        let exists = Path::new(&wt.path).is_dir();
        let st = if exists {
            let (ahead, behind) = git::ahead_behind(workspace, &wt.base, &wt.branch).map_or((None, None), |(a, b)| (Some(a), Some(b)));
            let dirty = git::dirty_paths(Path::new(&wt.path)).ok().map(|d| d.len());
            Status { exists, ahead, behind, dirty, identity: resolve_identity(project, workspace, &wt.branch).describe() }
        } else {
            Status { exists, ahead: None, behind: None, dirty: None, identity: String::new() }
        };
        self.cache.put(&wt.path, st.clone());
        st
    }

    pub(super) fn wt_info(&self, project: &Project, wt: &Worktree) -> WorktreeInfo {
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
            return Err(EngineError::NotFound(format!("role `{worker}` not found")));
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
        let _ = self.projects.set_created_branch(project, &branch, true);
        if let Err(e) = self.projects.add_worktree(project, wt.clone()) {
            let _ = self.projects.set_created_branch(project, &branch, false);
            let _ = git::run(ws, &["worktree", "remove", "--force", &path_s], git::SLOW);
            let _ = git::run(ws, &["branch", "-D", &branch], git::QUICK);
            return Err(internal(e));
        }
        if !labels.is_empty() {
            self.projects.set_instance_labels(project, worker, &wt.id(), &labels).map_err(internal)?;
        }
        let p = self.wt_project(project)?;
        // Warm the build folder in the background; the first run in the worktree waits for it.
        crate::worktree_seed::spawn(&wt.path, crate::worktree_seed::plan(&p, &wt, &self.cleanup_protected(&p)));
        Ok(self.wt_info(&p, &wt))
    }

    /// Rebase the worktree's branch onto its base, fast-forward the base, then
    /// (unless `keep`) remove the worktree, its branch and the workers' sessions in it.
    pub fn merge_worktree(&self, project: &str, id: &str, keep: bool) -> Result<MergeReport> {
        let lock = self.lock(project, id);
        let out = {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            self.merge_worktree_locked(project, id, keep)
        };
        let _ = self.worktree_housekeeping(project);
        out
    }

    pub(super) fn merge_worktree_locked(&self, project: &str, id: &str, keep: bool) -> Result<MergeReport> {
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
            self.cache.invalidate(&wt.path);
            if conflicts.is_empty() {
                return Err(invalid(format!(
                    "rebase failed: {}. The rebase was aborted; nothing was changed.",
                    trim_message(&o.message())
                )));
            }
            return Err(conflict(format!(
                "rebasing `{}` onto `{}` {REBASE_CONFLICTS} {}. The rebase was aborted; nothing was changed. Have the worker rebase/merge `{}` in its worktree and resolve them, then merge again.",
                wt.branch,
                wt.base,
                conflicts.join(", "),
                wt.base
            )));
        }
        self.cache.invalidate(&wt.path);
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
        let lock = self.lock(project, id);
        let out = {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            self.remove_worktree_locked(project, id, delete_branch, force)
        };
        let _ = self.worktree_housekeeping(project);
        out
    }

    pub(super) fn remove_worktree_locked(&self, project: &str, id: &str, delete_branch: bool, force: bool) -> Result<Removed> {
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

    pub(super) fn wt_cleanup(&self, project: &str, p: &Project, wt: &Worktree, delete_branch: bool, force_dir: bool, lost: usize) -> Result<Removed> {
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
        self.cache.invalidate(&wt.path);
        if delete_branch && git::branch_exists(ws, &wt.branch).unwrap_or(false) {
            let o = git::run(ws, &["branch", "-D", &wt.branch], git::QUICK).map_err(internal)?;
            removed.branch = o.ok;
            if o.ok {
                let _ = self.projects.set_created_branch(project, &wt.branch, false);
            }
        }
        removed.instances = self.projects.remove_worktree_record(project, &wt.id()).map_err(internal)?;
        self.forget_lock(project, &wt.id());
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
            None => self.projects.dir(&p.id).join("worktrees"),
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
        let p = self.projects.get(project).ok_or_else(|| format!("project `{project}` not found"))?;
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
        crate::worktree_cleanup::protected_paths(&self.data_dir, Path::new(&p.workspace))
    }

    /// Check the `worktree_seed` entries of `project` (see [crate::worktree_seed::validate]).
    pub fn validate_worktree_seed(&self, project: &str, seeds: &[crate::projects::WorktreeSeed], has_target_template: bool) -> std::result::Result<(), String> {
        let p = self.projects.get(project).ok_or_else(|| format!("project `{project}` not found"))?;
        let sample = self.projects.dir(project).join("worktrees").join("wk9").join("nm9");
        crate::worktree_seed::validate(seeds, has_target_template, &self.cleanup_protected(&p), &sample)
    }

    /// Check `worktree_cleanup` templates of `project` against its data/workspace/profile folders.
    pub fn validate_worktree_cleanup(&self, project: &str, templates: &[String]) -> std::result::Result<(), String> {
        let p = self.projects.get(project).ok_or_else(|| format!("project `{project}` not found"))?;
        let sample = self.projects.dir(project).join("worktrees").join("wk9").join("nm9");
        crate::worktree_cleanup::validate_templates(templates, &self.cleanup_protected(&p), &sample)
    }

    /// Keep paths that could not be deleted completely for the next housekeeping.
    pub(super) fn remember_leftovers(&self, project: &str, wt: &Worktree, rep: &crate::worktree_cleanup::CleanupReport) {
        if rep.leftovers.is_empty() {
            return;
        }
        let slug = wt.id().replace('/', "-");
        let entries: Vec<crate::worktree_cleanup::PendingCleanup> = rep
            .leftovers
            .iter()
            .map(|l| crate::worktree_cleanup::PendingCleanup { slug: slug.clone(), worktree_path: wt.path.clone(), path: l.display().to_string() })
            .collect();
        let _ = self.projects.update(project, |p| {
            for e in entries {
                if !p.cleanup_pending.contains(&e) {
                    p.cleanup_pending.push(e);
                }
            }
        });
    }
}

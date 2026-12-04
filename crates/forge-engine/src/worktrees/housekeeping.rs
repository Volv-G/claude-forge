//! Housekeeping: fixing stale worktree state (never deleting unmerged work).

use super::manager::WorktreeManager;
use super::*;
use std::time::{Duration, Instant};

/// Minimum time between background sweeps of one project.
const SWEEP_EVERY: Duration = Duration::from_secs(600);

impl WorktreeManager {
    /// Delete a branch whose commits are all merged (`flag`: `-d` refuses unmerged work, `-D`
    /// forces) and forget that Forge created it; report it when git did delete it.
    fn delete_merged_branch(&self, project: &str, ws: &Path, branch: &str, flag: &str, rep: &mut Housekeeping) {
        if git::run(ws, &["branch", flag, branch], git::QUICK).is_ok_and(|o| o.ok) {
            let _ = self.projects.set_created_branch(project, branch, false);
            rep.deleted_branches.push(branch.to_string());
        }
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
                    Some((0, _)) => self.delete_merged_branch(project, ws, &wt.branch, "-D", &mut rep),
                    Some((n, _)) => rep.unmerged.push(format!("branch `{}` has {n} commit(s) not in `{against}` (its worktree directory is gone); kept", wt.branch)),
                    None => rep.unmerged.push(format!("branch `{}` could not be compared with `{against}`; kept", wt.branch)),
                }
            }
            if self.projects.remove_worktree_record(project, &id).is_ok() {
                self.forget_lock(project, &id);
                rep.dropped_worktrees.push(id);
            }
            self.cache.invalidate(&wt.path);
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
            let _ = self.projects.update(project, |p| p.cleanup_pending = left);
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
                    Some((0, _)) => self.delete_merged_branch(project, ws, &branch, "-d", &mut rep),
                    Some((n, _)) => rep.unmerged.push(format!("branch `{branch}` has {n} commit(s) not merged into the workspace branch and no worktree; kept")),
                    None => {}
                }
            }
        }
        // 3. Instances of worktrees that no longer exist.
        for (worker, wt) in self.projects.prune_instances(project) {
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
            let mut t = self.sweep_times.lock().unwrap();
            if t.get(project).is_some_and(|at| at.elapsed() < SWEEP_EVERY) {
                return None;
            }
            t.insert(project.to_string(), Instant::now());
        }
        self.worktree_housekeeping(project).ok()
    }

    /// Rate-limited housekeeping for every project (the periodic background sweep).
    pub fn worktree_sweep_all(&self) {
        for p in self.projects.list() {
            if !p.worktrees.is_empty() || !p.workers.is_empty() {
                self.worktree_sweep(&p.id);
            }
        }
    }

    /// Housekeeping for every project (run at server start).
    pub fn worktree_housekeeping_all(&self) {
        for p in self.projects.list() {
            self.sweep_times.lock().unwrap().insert(p.id.clone(), Instant::now());
            if !p.worktrees.is_empty() || !p.workers.is_empty() {
                if let Err(e) = self.worktree_housekeeping(&p.id) {
                    tracing::warn!("worktree housekeeping for {}: {e}", p.id);
                }
            }
        }
    }
}

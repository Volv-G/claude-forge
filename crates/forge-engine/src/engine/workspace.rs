//! Changing a project's workspace folder after creation (docs/projects.md, "Workspace folder"): the
//! checks, the plan (what the human must confirm) and the one atomic update that also forgets every
//! session that was started in the old folder.

use super::*;
use crate::pin_roots::{canonical, forbidden_for_roots, is_under, profile_root};
use crate::projects::WorkerInstance;
use crate::util::paths::is_absolute_str;

/// A worktree that belongs to the old workspace's repository.
#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceWorktree {
    pub id: String,
    /// What would be lost: commits not merged, uncommitted files, a run in it.
    pub detail: String,
}

/// What changing the workspace to `workspace` would do; nothing is changed yet.
#[derive(Debug, Clone, Serialize)]
pub struct WorkspacePlan {
    /// The canonical new folder.
    pub workspace: String,
    pub previous: String,
    /// Not blocking, but the human should know (not a git repository, a different repository).
    pub warnings: Vec<String>,
    /// Worktrees of the old repository: they must be merged or removed first, or abandoned explicitly.
    pub worktrees: Vec<WorkspaceWorktree>,
    /// Other projects that already use this folder (name and id): needs `allow_shared`.
    pub shared_with: Vec<String>,
}

/// What the human confirmed.
#[derive(Debug, Clone, Copy, Default)]
pub struct WorkspaceConfirm {
    /// Remove the project's worktrees (their folders and branches) instead of refusing.
    pub abandon_worktrees: bool,
    /// Allow a folder another project already uses.
    pub allow_shared: bool,
}

/// The git directory shared by every checkout of the repository `dir` belongs to (None: not a repository).
fn repo_id(dir: &Path) -> Option<PathBuf> {
    let o = crate::git::run(dir, &["rev-parse", "--git-common-dir"], crate::git::QUICK)
        .ok()
        .filter(|o| o.ok)?;
    let p = PathBuf::from(o.stdout.trim());
    let p = if p.is_absolute() { p } else { dir.join(p) };
    canonical(&p).ok()
}

/// Does the tool rule mention `folder` (either slash style, any case)?
fn names_folder(rule: &str, folder: &str) -> bool {
    let norm = |s: &str| s.replace('\\', "/").to_lowercase();
    let f = norm(folder);
    !f.is_empty() && norm(rule).contains(f.trim_end_matches('/'))
}

/// Check the folder: absolute, an existing readable folder, canonical, not a drive root, a user profile
/// root (or a parent of it), nor Forge's data or program folder or a system folder.
pub fn validate_workspace_folder(data_dir: &Path, entry: &str) -> Result<PathBuf, String> {
    let e = entry.trim();
    if e.is_empty() || e.chars().any(char::is_control) || e.chars().count() > 500 {
        return Err("the workspace folder is empty, has control characters or is longer than 500 characters".into());
    }
    if !is_absolute_str(e) {
        return Err(format!("`{e}` is not an absolute path"));
    }
    let md = std::fs::metadata(e).map_err(|_| format!("`{e}` does not exist"))?;
    if !md.is_dir() {
        return Err(format!("`{e}` is not a folder"));
    }
    // Canonical: `..`, `.` and symbolic links are resolved here, so what is stored is the real folder.
    let c = canonical(Path::new(e)).map_err(|err| format!("`{e}` can't be resolved: {err}"))?;
    if c.components()
        .filter(|x| matches!(x, std::path::Component::Normal(_)))
        .count()
        == 0
    {
        return Err(format!(
            "`{e}` is a drive or filesystem root; name a project folder below it"
        ));
    }
    if std::fs::read_dir(&c).is_err() {
        return Err(format!("`{e}` can't be read by the Forge service account"));
    }
    if let Some(p) = profile_root() {
        if is_under(&p, &c) {
            return Err(format!(
                "`{e}` is a user profile folder or one of its parents; name a folder below it"
            ));
        }
    }
    for (f, why) in forbidden_for_roots(Some(data_dir)) {
        if crate::pin_roots::overlaps(&c, &f) {
            return Err(format!(
                "`{e}` is, contains or lies inside {why} (`{}`)",
                f.display()
            ));
        }
    }
    Ok(c)
}

impl Engine {
    /// Plan a workspace change: hard problems are errors (bad folder, runs, Prime or a worker busy,
    /// archived project); the rest is reported in the plan.
    pub fn plan_workspace_change(
        &self,
        project: &str,
        entry: &str,
        prime_busy: bool,
    ) -> Result<WorkspacePlan, ProjectError> {
        let current = self
            .inner
            .projects
            .get(project)
            .ok_or_else(|| ProjectError::NotFound(format!("project `{project}` not found")))?;
        if current.archived_at.is_some() {
            return Err(ProjectError::Conflict(
                "the project is archived; restore it first".into(),
            ));
        }
        let new = validate_workspace_folder(&self.inner.config.data_dir, entry)
            .map_err(ProjectError::Invalid)?;
        let new_str = new.display().to_string();
        let old = PathBuf::from(&current.workspace);
        if canonical(&old).map(|o| o == new).unwrap_or(false) || current.workspace == new_str {
            return Err(ProjectError::Invalid(format!(
                "`{new_str}` is already this project's workspace"
            )));
        }
        self.check_workspace_idle(&current, prime_busy)?;

        let shared_with: Vec<String> = self
            .inner
            .projects
            .list()
            .into_iter()
            .filter(|o| o.id != project)
            .filter(|o| {
                canonical(Path::new(&o.workspace))
                    .map(|c| c == new)
                    .unwrap_or(o.workspace == new_str)
            })
            .map(|o| format!("{} ({})", o.name, o.id))
            .collect();

        let mut warnings = Vec::new();
        match repo_id(&new) {
            None => warnings.push(
                "the new folder is not a git repository: worktrees, merges and diffs need git"
                    .to_string(),
            ),
            Some(n) => {
                if let Some(o) = repo_id(&old) {
                    if o != n {
                        warnings.push("the new folder is a different git repository than before: branches, history and worktrees of the old one don't apply".to_string());
                    }
                }
            }
        }

        let infos = self.worktree_infos(project, None).unwrap_or_default();
        let worktrees = current
            .worktrees
            .keys()
            .map(|id| {
                let detail = match infos.iter().find(|i| &i.id == id) {
                    Some(i) => {
                        let mut parts = Vec::new();
                        if i.ahead.unwrap_or(0) > 0 {
                            parts.push(format!(
                                "{} commit(s) not merged into {}",
                                i.ahead.unwrap_or(0),
                                i.base
                            ));
                        }
                        if i.dirty.unwrap_or(0) > 0 {
                            parts.push(format!(
                                "{} file(s) with uncommitted changes",
                                i.dirty.unwrap_or(0)
                            ));
                        }
                        if !i.exists {
                            parts.push("folder missing".into());
                        }
                        if parts.is_empty() {
                            "no unmerged work found".to_string()
                        } else {
                            parts.join(", ")
                        }
                    }
                    None => "state unknown".to_string(),
                };
                WorkspaceWorktree {
                    id: id.clone(),
                    detail,
                }
            })
            .collect();
        Ok(WorkspacePlan {
            workspace: new_str,
            previous: current.workspace,
            warnings,
            worktrees,
            shared_with,
        })
    }

    fn check_workspace_idle(
        &self,
        current: &Project,
        prime_busy: bool,
    ) -> Result<(), ProjectError> {
        let project = &current.id;
        if !self.active_runs_of_project(project).is_empty() {
            return Err(ProjectError::Conflict(
                "the project has active runs; wait for them or cancel them first".into(),
            ));
        }
        if prime_busy {
            return Err(ProjectError::Conflict(
                "Prime is working; stop it first".into(),
            ));
        }
        if let Some(w) = current
            .workers
            .keys()
            .find(|w| self.inner.projects.is_worker_busy(project, w))
        {
            return Err(ProjectError::Conflict(format!(
                "a worker of role `{w}` is busy; wait for it or stop it first"
            )));
        }
        Ok(())
    }

    /// Apply a plan: abandon the worktrees if confirmed, then in one update set the folder and forget
    /// every worker session and Prime's session (they were started in the old folder).
    pub fn apply_workspace_change(
        &self,
        project: &str,
        plan: &WorkspacePlan,
        confirm: WorkspaceConfirm,
        prime_busy: bool,
    ) -> Result<Project, ProjectError> {
        if !plan.worktrees.is_empty() && !confirm.abandon_worktrees {
            return Err(ProjectError::Conflict(format!(
                "the project has worktrees of the old workspace: {}; merge or remove them first, or confirm abandoning them",
                plan.worktrees.iter().map(|w| w.id.as_str()).collect::<Vec<_>>().join(", ")
            )));
        }
        if !plan.shared_with.is_empty() && !confirm.allow_shared {
            return Err(ProjectError::Conflict(format!(
                "the folder is already the workspace of: {}",
                plan.shared_with.join(", ")
            )));
        }
        let current = self
            .inner
            .projects
            .get(project)
            .ok_or_else(|| ProjectError::NotFound(format!("project `{project}` not found")))?;
        self.check_workspace_idle(&current, prime_busy)?;
        for w in &plan.worktrees {
            self.remove_worktree(project, &w.id, true, true)
                .map_err(|e| {
                    ProjectError::Conflict(format!("could not remove worktree `{}`: {e}", w.id))
                })?;
        }
        let new = plan.workspace.clone();
        self.inner
            .projects
            .try_update(project, |p| {
                for name in p.workers.keys().cloned().collect::<Vec<_>>() {
                    if self.inner.projects.is_worker_busy(project, &name) {
                        return Err(ProjectError::Conflict(format!(
                            "a worker of role `{name}` is busy"
                        ))
                        .into());
                    }
                }
                let old = p.workspace.clone();
                p.workspace = new.clone();
                for w in p.workers.values_mut() {
                    // Tool rules that name a path in the old folder (`Edit(C:/old/**)`) don't apply any more.
                    w.allowed_tools.retain(|r| !names_folder(r, &old));
                    w.disallowed_tools.retain(|r| !names_folder(r, &old));
                    // Labels describe the place and survive; the sessions don't (they belong to a folder).
                    w.instances = std::mem::take(&mut w.instances)
                        .into_iter()
                        .filter(|(_, i)| !i.labels.is_empty())
                        .map(|(k, i)| {
                            (
                                k,
                                WorkerInstance {
                                    labels: i.labels,
                                    ..Default::default()
                                },
                            )
                        })
                        .collect();
                }
                p.prime.session_id = None;
                p.prime.fork_from = None;
                p.prime.resumed_from = None;
                p.prime.session_cost_usd = 0.0;
                Ok(())
            })
            .map(|(p, ())| p)
            .map_err(|e| match e.downcast::<ProjectError>() {
                Ok(typed) => typed,
                Err(e) => ProjectError::Internal(format!("{e:#}")),
            })
    }
}

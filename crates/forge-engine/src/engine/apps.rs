//! The engine's side of app instances (docs/screenshots.md, part B): where an instance runs, and
//! the hooks that stop it when its owner ends.

use super::{Engine, EngineError};
use crate::app_instances::{AppInstances, InstanceInfo, Owner};
use crate::app_setting::AppCwd;
use std::path::PathBuf;
use std::sync::Arc;

impl Engine {
    pub fn apps(&self) -> &Arc<AppInstances> {
        &self.inner.apps
    }

    /// The directory an instance of `project` runs in for `owner`: the workspace, or the owner's
    /// checkout (an execution's worktree; Prime and REST callers have only the workspace).
    pub fn app_cwd(&self, project: &str, owner: &Owner, cwd: AppCwd) -> Result<PathBuf, EngineError> {
        let p = self.projects().get(project).ok_or_else(|| EngineError::NotFound(format!("project `{project}` not found")))?;
        let workspace = PathBuf::from(&p.workspace);
        if cwd == AppCwd::Workspace {
            return Ok(workspace);
        }
        let Owner::Exec { run_id, exec_id } = owner else { return Ok(workspace) };
        let ident = self.exec_identity(run_id, exec_id)?;
        if !ident.worktree.is_empty() {
            if let Some(w) = self.inner.worktrees.list_worktrees(project, None).ok().and_then(|l| l.into_iter().find(|w| w.id == ident.worktree)) {
                return Ok(PathBuf::from(w.path));
            }
        }
        // A run in a worktree works in it; otherwise the run's workspace.
        Ok(self.get_run(run_id).map(|r| PathBuf::from(r.workspace)).unwrap_or(workspace))
    }

    /// Start an instance of `project`'s app for `owner` (`cwd`: the setting's default when `None`).
    pub fn app_start(&self, project: &str, owner: Owner, cwd: Option<AppCwd>, seed: bool) -> Result<InstanceInfo, EngineError> {
        let p = self.projects().get(project).ok_or_else(|| EngineError::NotFound(format!("project `{project}` not found")))?;
        let dir = self.app_cwd(project, &owner, cwd.unwrap_or(p.app.cwd))?;
        self.inner.apps.start(project, &p.app, owner, &dir, seed).map_err(EngineError::Conflict)
    }

    /// Stop the instances a chat turn started.
    pub fn stop_chat_apps(&self, chat_id: &str) {
        let apps = self.inner.apps.clone();
        let chat = chat_id.to_string();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                apps.stop_owned(|o| matches!(o, Owner::Chat { chat_id, .. } if *chat_id == chat), "the chat turn ended").await;
            });
        }
    }
}

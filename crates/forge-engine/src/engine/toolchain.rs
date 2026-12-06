//! A project's toolchain at run time: the effective commands at a run's final placement, and
//! what Prime, REST and the UI show (docs/design/pipeline-library.md, section 3.4).

use super::*;
use crate::toolchain::{Detected, EffectiveToolchain, Toolchain};

/// `GET /api/projects/{id}/toolchain`, MCP `get_toolchain`: for the main workspace.
#[derive(Debug, Clone, Serialize)]
pub struct ToolchainInfo {
    pub settings: Toolchain,
    pub detected: Detected,
    pub effective: EffectiveToolchain,
}

/// The `{{ worktree.* }}` scope of `toolchain.env`: the worktree's, or empty names and the
/// workspace path in the main workspace.
pub(super) fn scope(worktree: Option<&Worktree>, workspace: &Path) -> Value {
    match worktree {
        Some(wt) => {
            let id = wt.id();
            json!({"worktree": {"id": id, "name": wt.name, "worker": wt.worker, "slug": id.replace('/', "-"), "path": wt.path}})
        }
        None => json!({"worktree": {"id": "", "name": "", "worker": "", "slug": "", "path": workspace.display().to_string()}}),
    }
}

impl Engine {
    /// Compute the project's effective toolchain for the plan's final directory (the worktree or
    /// the workspace). `start_run` calls it after the last `resolve_placement`, right before
    /// `launch`; `plan_run` doesn't, so dry checks don't detect anything.
    pub fn finish_placement(&self, plan: &mut RunPlan) -> Result<(), EngineError> {
        plan.toolchain = match &plan.project {
            None => None,
            Some(p) => {
                let wt = plan.worktree.as_ref().map(|(w, _)| w);
                Some(crate::toolchain::effective(&p.toolchain, &plan.workspace, &scope(wt, &plan.workspace)).map_err(invalid)?)
            }
        };
        Ok(())
    }

    /// The project's toolchain settings, what detection finds and the effective commands, for
    /// the main workspace.
    pub fn toolchain_info(&self, project: &str) -> Result<ToolchainInfo, EngineError> {
        let p = self.inner.projects.get(project).ok_or_else(|| EngineError::NotFound(format!("project `{project}` not found")))?;
        let dir = PathBuf::from(&p.workspace);
        let effective = crate::toolchain::effective(&p.toolchain, &dir, &scope(None, &dir)).map_err(invalid)?;
        Ok(ToolchainInfo { detected: crate::toolchain::detect(&dir), settings: p.toolchain, effective })
    }
}

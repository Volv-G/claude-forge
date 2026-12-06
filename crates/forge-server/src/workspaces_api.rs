//! `GET /api/workspaces/resolve`: which project (and worktree) a client's folder belongs to,
//! for API clients such as the VS Code extension. Matching: `forge_engine::worktrees::resolve`.

use crate::{ApiResult, AppState};
use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use forge_engine::worktrees::resolve::{match_path, match_repo, normalize_remote, Root, WorktreeRef};
use forge_engine::Engine;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path;

#[derive(Deserialize)]
struct ResolveQuery {
    /// The client's folder (absolute; matched against workspace and worktree paths).
    #[serde(default)]
    path: Option<String>,
    /// The folder's git remote URL (any form; matched when no path matches).
    #[serde(default)]
    remote: Option<String>,
    /// The folder's checked-out branch.
    #[serde(default)]
    branch: Option<String>,
}

/// Every workspace and worktree of the non-archived projects (no git calls).
fn roots(engine: &Engine) -> Vec<Root> {
    let mut out = Vec::new();
    for p in engine.projects().list().into_iter().filter(|p| p.archived_at.is_none()) {
        out.push(Root { project: p.id.clone(), project_name: p.name.clone(), worktree: None, path: p.workspace.clone(), branch: None });
        for wt in p.worktrees.values() {
            out.push(Root {
                project: p.id.clone(),
                project_name: p.name.clone(),
                worktree: Some(WorktreeRef { id: wt.id(), branch: wt.branch.clone(), path: wt.path.replace('\\', "/") }),
                path: wt.path.clone(),
                branch: Some(wt.branch.clone()),
            });
        }
    }
    out
}

async fn resolve(State(s): State<AppState>, Query(q): Query<ResolveQuery>) -> ApiResult<Json<Value>> {
    let (engine, remotes) = (s.engine.clone(), s.remotes.clone());
    let matches = s
        .blocking(move || {
            let all = roots(&engine);
            if let Some(path) = q.path.as_deref().filter(|p| !p.trim().is_empty()) {
                let m = match_path(&all, path);
                if !m.is_empty() {
                    return m;
                }
            }
            let Some(remote) = q.remote.as_deref().and_then(normalize_remote) else { return vec![] };
            // Projects whose workspace is in the same repository (worktrees share it); the
            // workspaces' current branches are read only for those.
            let projects: Vec<String> = all
                .iter()
                .filter(|r| r.worktree.is_none() && remotes.get(&r.path).as_deref() == Some(remote.as_str()))
                .map(|r| r.project.clone())
                .collect();
            let mut same: Vec<Root> = all.into_iter().filter(|r| projects.contains(&r.project)).collect();
            for r in same.iter_mut().filter(|r| r.worktree.is_none()) {
                r.branch = forge_engine::git::current_branch(Path::new(&r.path)).ok().flatten();
            }
            match_repo(&same, q.branch.as_deref().map(str::trim).filter(|b| !b.is_empty()))
        })
        .await?;
    Ok(Json(json!({ "matches": matches })))
}

/// The `/api` routes of this module.
pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/workspaces/resolve", get(resolve))
}

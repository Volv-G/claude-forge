//! `forge insights aggregate`: the usage report of docs/design/self-improvement.md section 4.2.
//!
//! In a pipeline the project list comes only from `FORGE_INSIGHTS_PROJECTS` (set by the engine for
//! the run, never by pipeline inputs or templates), so a pipeline can't widen its own scope. Without
//! it the command refuses to run unless an admin running it by hand gives `--projects`.

use anyhow::{bail, Context, Result};
use chrono::Utc;
use forge_engine::insights::{aggregate, parse_window, Options};
use std::path::{Path, PathBuf};

pub const PROJECTS_ENV: &str = "FORGE_INSIGHTS_PROJECTS";

/// The projects to analyse: the environment variable (comma-separated ids) wins and can't be
/// combined with `--projects`; without it `--projects` is required.
pub fn resolve_projects(env: Option<&str>, flag: Option<&str>) -> Result<Vec<String>> {
    let split = |s: &str| -> Vec<String> { s.split(',').map(str::trim).filter(|p| !p.is_empty()).map(String::from).collect() };
    let list = match (env.filter(|e| !e.trim().is_empty()), flag) {
        (Some(_), Some(_)) => bail!("--projects can't be used when {PROJECTS_ENV} is set: the engine decides the scope of a pipeline run"),
        (Some(e), None) => split(e),
        (None, Some(f)) => split(f),
        (None, None) => bail!("{PROJECTS_ENV} is not set: `forge insights aggregate` takes its projects only from it in a pipeline (an admin can pass --projects by hand)"),
    };
    if list.is_empty() {
        bail!("no projects to analyse");
    }
    for p in &list {
        if !forge_engine::projects::valid_name(p) {
            bail!("`{p}` is not a project id");
        }
    }
    Ok(list)
}

pub fn aggregate_command(data_dir: &Path, since: &str, out: Option<PathBuf>, projects: Option<String>, include_overseer: bool) -> Result<()> {
    let projects = resolve_projects(std::env::var(PROJECTS_ENV).ok().as_deref(), projects.as_deref())?;
    let window = parse_window(since).map_err(anyhow::Error::msg)?;
    let until = Utc::now();
    let mut opts = Options::new(data_dir, projects, until - window, until);
    opts.include_overseer = include_overseer;
    let report = aggregate(&opts)?;
    let json = serde_json::to_vec_pretty(&report)?;
    match out {
        Some(path) => {
            let tmp = path.with_extension("tmp");
            std::fs::write(&tmp, &json).with_context(|| format!("writing {}", tmp.display()))?;
            std::fs::rename(&tmp, &path).with_context(|| format!("writing {}", path.display()))?;
        }
        None => println!("{}", String::from_utf8_lossy(&json)),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scope_comes_only_from_the_environment_in_a_pipeline() {
        assert_eq!(resolve_projects(Some("a, b"), None).unwrap(), ["a", "b"]);
        // the flag can't override or widen the engine's scope
        assert!(resolve_projects(Some("a"), Some("b")).unwrap_err().to_string().contains("--projects can't be used"));
        // no environment: refuse, unless an admin gives --projects
        assert!(resolve_projects(None, None).unwrap_err().to_string().contains(PROJECTS_ENV));
        assert!(resolve_projects(Some("  "), None).is_err());
        assert_eq!(resolve_projects(None, Some("x,y")).unwrap(), ["x", "y"]);
        assert!(resolve_projects(Some(",,"), None).is_err());
        assert!(resolve_projects(Some("../evil"), None).is_err());
    }
}

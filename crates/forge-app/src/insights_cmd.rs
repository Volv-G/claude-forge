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

/// Write `json` to `out` (atomically) or print it.
fn emit(json: &[u8], out: Option<PathBuf>) -> Result<()> {
    match out {
        Some(path) => {
            let tmp = path.with_extension("tmp");
            std::fs::write(&tmp, json).with_context(|| format!("writing {}", tmp.display()))?;
            std::fs::rename(&tmp, &path).with_context(|| format!("writing {}", path.display()))?;
        }
        None => println!("{}", String::from_utf8_lossy(json)),
    }
    Ok(())
}

/// `forge insights findings`: run the detectors over a report written by `aggregate`.
/// `digest_out` also gets the clipped report for the analysis agent (at most 30 KB); `max_findings` caps the list.
pub fn findings_command(report: &Path, out: Option<PathBuf>, digest_out: Option<PathBuf>, max_findings: usize, extra: Option<PathBuf>) -> Result<()> {
    let text = std::fs::read_to_string(report).with_context(|| format!("reading {}", report.display()))?;
    let report: forge_engine::insights::Report = serde_json::from_str(&text).with_context(|| format!("{} is not a usage report", report.display()))?;
    if let Some(path) = digest_out {
        emit(&serde_json::to_vec_pretty(&forge_engine::insights::digest::digest(&report, forge_engine::insights::digest::DIGEST_BYTES))?, Some(path))?;
    }
    let mut found = forge_engine::insights::findings(&report);
    // Findings of other steps (the measurement's "consider reverting"): they come first, as the user can act on them at once.
    if let Some(path) = extra {
        let more: Vec<forge_engine::insights::Finding> = serde_json::from_str(&std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?)?;
        found.findings.splice(0..0, more);
    }
    found.findings.truncate(max_findings);
    emit(&serde_json::to_vec_pretty(&found)?, out)
}

/// `forge insights measure`: measure the applied proposals of the projects (and, with `include_overseer`, of the
/// all-projects scope), store the results in their reports and write the "consider reverting" findings.
pub fn measure_command(data_dir: &Path, out: Option<PathBuf>, projects: Option<String>, include_overseer: bool) -> Result<()> {
    let projects = resolve_projects(std::env::var(PROJECTS_ENV).ok().as_deref(), projects.as_deref())?;
    let store = forge_engine::insights::ReportStore::new(std::sync::Arc::new(forge_engine::projects::ProjectStore::open(data_dir)?), data_dir);
    let now = Utc::now();
    let mut found = Vec::new();
    for p in &projects {
        found.extend(forge_engine::insights::measure::measure_scope(&store, data_dir, p, now));
    }
    if include_overseer {
        found.extend(forge_engine::insights::measure::measure_scope(&store, data_dir, forge_engine::insights::reports::SCOPE_ALL, now));
    }
    emit(&serde_json::to_vec_pretty(&found)?, out)
}

pub fn aggregate_command(data_dir: &Path, since: &str, out: Option<PathBuf>, projects: Option<String>, include_overseer: bool) -> Result<()> {
    let projects = resolve_projects(std::env::var(PROJECTS_ENV).ok().as_deref(), projects.as_deref())?;
    let window = parse_window(since).map_err(anyhow::Error::msg)?;
    let until = Utc::now();
    let mut opts = Options::new(data_dir, projects, until - window, until);
    opts.include_overseer = include_overseer;
    let report = aggregate(&opts)?;
    emit(&serde_json::to_vec_pretty(&report)?, out)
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

    #[test]
    fn findings_reads_a_report_file() {
        let dir = std::env::temp_dir().join(format!("forge-insights-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let until = Utc::now();
        let report = forge_engine::insights::aggregate(&Options::new(&dir, vec!["demo".into()], until - chrono::Duration::days(7), until)).unwrap();
        let (rp, fp) = (dir.join("report.json"), dir.join("findings.json"));
        std::fs::write(&rp, serde_json::to_vec(&report).unwrap()).unwrap();
        let dp = dir.join("digest.json");
        findings_command(&rp, Some(fp.clone()), Some(dp.clone()), 40, None).unwrap();
        assert!(std::fs::read_to_string(&dp).unwrap().contains("\"headline\""));
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&fp).unwrap()).unwrap();
        assert_eq!(v["findings"], serde_json::json!([]));
        std::fs::write(&rp, "{}").unwrap();
        assert!(findings_command(&rp, None, None, 40, None).unwrap_err().to_string().contains("not a usage report"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

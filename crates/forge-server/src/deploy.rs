//! Self-deploy: the pieces of "Prime redeploys Forge" that live in the server.
//!
//! The privileged part (swapping the binary) is `deploy/self-deploy/apply-staged.ps1`,
//! run by a Scheduled Task as SYSTEM. This module covers everything around it:
//!
//! * (the staging manifest, `staging\manifest.json`, is written by `forge deploy-stage`, see
//!   `forge-app/src/deploy_stage.rs`; the apply script re-checks it with the same rules),
//! * the built-in deploy pipeline ([`DEPLOY_PIPELINE`]): build -> stage -> trigger,
//! * the guard that stops a deploy from silently killing other work ([`check_allowed`]),
//! * reading the outcome (`data\deploy\last.json`) after the restart and telling
//!   the requesting project about it ([`report_last_deploy`]).

use anyhow::Result;
use forge_engine::chat::ChatManager;
use forge_engine::{Engine, RunStatus, RunSummary};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Name of the built-in pipeline (it is embedded, not a project pipeline).
pub const DEPLOY_PIPELINE_NAME: &str = "forge-deploy";

/// build -> stage -> trigger. Runs as the service account (`forge`), unprivileged.
/// The checkout is a dedicated clone under data\deploy\src, reset to the
/// requested ref; a dirty tree is refused. Inputs come from the server, never
/// from the model, except `ref` which is validated by [`valid_ref`]; everything
/// reaches the scripts through environment variables, not string splicing.
pub const DEPLOY_PIPELINE: &str = r#"
name: forge-deploy
description: Build Forge from a clean checkout, stage it and trigger the privileged apply task.
inputs:
  - { name: ref, type: string }
  - { name: repo, type: string }
  - { name: src, type: string }
  - { name: forge_exe, type: string }
  - { name: staging, type: string }
  - { name: project, type: string }
  - { name: target_dir, type: string }
nodes:
  checkout:
    task:
      shell: powershell
      env:
        DEPLOY_REF: "{{ inputs.ref }}"
        DEPLOY_REPO: "{{ inputs.repo }}"
        DEPLOY_SRC: "{{ inputs.src }}"
      script: |
        $ErrorActionPreference = 'Stop'
        function Run([string]$exe, [string[]]$a) { & $exe @a; if ($LASTEXITCODE -ne 0) { throw "$exe $($a -join ' ') failed (exit $LASTEXITCODE)" } }
        $src = $env:DEPLOY_SRC
        New-Item -ItemType Directory -Force -Path (Split-Path $src) | Out-Null
        if (-not (Test-Path (Join-Path $src '.git'))) { Run git @('init', '-q', $src) }
        # Fetch the ref from the project repo into the dedicated checkout and reset to it.
        Run git @('-C', $src, 'fetch', '--force', '--no-tags', $env:DEPLOY_REPO, $env:DEPLOY_REF)
        Run git @('-C', $src, 'checkout', '--force', '--detach', 'FETCH_HEAD')
        Run git @('-C', $src, 'clean', '-fd')
        $dirty = & git -C $src status --porcelain --untracked-files=no
        if ($dirty) { throw "the build checkout is not clean:`n$dirty" }
        Write-Output ("building " + (& git -C $src rev-parse --short HEAD))
    inputs: { ref: pipeline.ref, repo: pipeline.repo, src: pipeline.src }
  build_forge:
    task:
      shell: powershell
      env:
        DEPLOY_SRC: "{{ inputs.src }}"
        DEPLOY_TARGET_DIR: "{{ inputs.target_dir }}"
      script: |
        $ErrorActionPreference = 'Stop'
        function Run([string]$exe, [string[]]$a) { & $exe @a; if ($LASTEXITCODE -ne 0) { throw "$exe $($a -join ' ') failed (exit $LASTEXITCODE)" } }
        $env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
        $env:CARGO_TARGET_DIR = $env:DEPLOY_TARGET_DIR
        Set-Location $env:DEPLOY_SRC
        Run cargo @('build', '--release', '-p', 'forge-app')
    inputs: { src: pipeline.src, target_dir: pipeline.target_dir, enabled: checkout.enabled }
  build_ui:
    task:
      shell: powershell
      env:
        DEPLOY_SRC: "{{ inputs.src }}"
      script: |
        $ErrorActionPreference = 'Stop'
        function Run([string]$exe, [string[]]$a) { & $exe @a; if ($LASTEXITCODE -ne 0) { throw "$exe $($a -join ' ') failed (exit $LASTEXITCODE)" } }
        Set-Location (Join-Path $env:DEPLOY_SRC 'ui')
        Run npm @('ci', '--no-audit', '--no-fund')
        Run npm @('run', 'build')
    inputs: { src: pipeline.src, enabled: build_forge.enabled }
  build_vscode:
    task:
      shell: powershell
      env:
        DEPLOY_SRC: "{{ inputs.src }}"
      script: |
        $ErrorActionPreference = 'Stop'
        function Run([string]$exe, [string[]]$a) { & $exe @a; if ($LASTEXITCODE -ne 0) { throw "$exe $($a -join ' ') failed (exit $LASTEXITCODE)" } }
        # The VS Code extension (dist\forge-vscode.vsix): staged as ui\vscode\forge-vscode.vsix.
        Set-Location (Join-Path $env:DEPLOY_SRC 'extensions\vscode')
        Run npm @('ci', '--no-audit', '--no-fund')
        Run npm @('run', 'build')
    inputs: { src: pipeline.src, enabled: build_ui.enabled }
  stage:
    task:
      shell: powershell
      env:
        DEPLOY_SRC: "{{ inputs.src }}"
        DEPLOY_FORGE_EXE: "{{ inputs.forge_exe }}"
        DEPLOY_STAGING: "{{ inputs.staging }}"
        DEPLOY_PROJECT: "{{ inputs.project }}"
        DEPLOY_TARGET_DIR: "{{ inputs.target_dir }}"
      script: |
        $ErrorActionPreference = 'Stop'
        $built = Join-Path $env:DEPLOY_TARGET_DIR 'release\forge.exe'
        # Copies forge.exe + ui\dist + the .vsix into the staging folder and writes manifest.json (sha256s).
        & $env:DEPLOY_FORGE_EXE deploy-stage --src $env:DEPLOY_SRC --exe $built --staging $env:DEPLOY_STAGING --project $env:DEPLOY_PROJECT
        if ($LASTEXITCODE -ne 0) { throw "staging failed (exit $LASTEXITCODE)" }
    inputs: { src: pipeline.src, forge_exe: pipeline.forge_exe, staging: pipeline.staging, project: pipeline.project, target_dir: pipeline.target_dir, enabled: build_vscode.enabled }
  trigger:
    task:
      shell: powershell
      script: |
        $ErrorActionPreference = 'Stop'
        # The task runs as SYSTEM, waits ~8 s, then swaps the files and restarts the service.
        & schtasks.exe /run /tn "ClaudeForge Deploy"
        if ($LASTEXITCODE -ne 0) { throw "could not start the 'ClaudeForge Deploy' task (exit $LASTEXITCODE): was deploy\install-self-deploy.ps1 run?" }
        Write-Output "apply task triggered; Forge restarts in a few seconds"
    inputs: { enabled: stage.enabled }
"#;

/// The `CARGO_TARGET_DIR` of the deploy build: the `--deploy-target-dir` option, else
/// `<profile>\forge-target-deploy`. Empty option values count as unset.
pub fn deploy_target_dir(configured: Option<&Path>) -> PathBuf {
    if let Some(p) = configured.filter(|p| !p.as_os_str().is_empty()) {
        return p.to_path_buf();
    }
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default();
    home.join("forge-target-deploy")
}

/// A git ref the deploy may check out: branch/tag/sha, no option-like or exotic input.
pub fn valid_ref(r: &str) -> bool {
    !r.is_empty()
        && r.len() <= 200
        && !r.starts_with('-')
        && !r.contains("..")
        && r.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'))
}

/// Paths handed to scripts through the environment must not contain quoting
/// characters (they never do in practice; this just makes it certain).
pub fn safe_path_arg(p: &Path) -> Result<String, String> {
    let s = p.to_string_lossy().to_string();
    if s.contains(['"', '\'', '`', '$', '\n', '\r']) {
        return Err(format!("path `{s}` contains characters that are not allowed in deploy paths"));
    }
    Ok(s)
}

// ---------------------------------------------------------------------------
// Guard
// ---------------------------------------------------------------------------

/// Decide whether a deploy may start. `primes` lists (project id, Prime busy)
/// for all projects; `this_project` (the caller, whose Prime is of course busy
/// with this very turn) is ignored. A deploy already in flight always refuses;
/// other work refuses unless `force`. `backlogs` describes the active backlogs: they are named in the refusal (the
/// runs of their items are what refuses; a backlog between two items just carries on after the restart).
pub fn check_allowed(runs: &[RunSummary], primes: &[(String, bool)], this_project: &str, force: bool, backlogs: &[String]) -> Result<(), String> {
    // Parked runs only wait for a human review: they survive the restart (docs/design/human-review.md section 6).
    let active: Vec<&RunSummary> = runs.iter().filter(|r| r.status == RunStatus::Running && !r.parked).collect();
    if active.iter().any(|r| r.pipeline_name == DEPLOY_PIPELINE_NAME) {
        return Err("a deploy is already in progress".into());
    }
    if force {
        return Ok(());
    }
    let busy: Vec<&String> = primes.iter().filter(|(p, b)| *b && p != this_project).map(|(p, _)| p).collect();
    if active.is_empty() && busy.is_empty() {
        return Ok(());
    }
    let mut why = String::from("Deploying restarts Forge and would interrupt:");
    for r in &active {
        why.push_str(&format!(
            "\n- run `{}` ({}) in project {}",
            r.id,
            r.label.as_deref().unwrap_or(&r.pipeline_name),
            r.project_id.as_deref().unwrap_or("-")
        ));
    }
    for p in &busy {
        why.push_str(&format!("\n- the Prime of project `{p}` (working on a turn)"));
    }
    for b in backlogs {
        why.push_str(&format!("\n- {b}: pause it first (backlog_control with state pause); it carries on after the restart"));
    }
    if let Some(note) = parked_note(runs) {
        why.push_str(&format!("\n({note})"));
    }
    why.push_str("\nWait for them to finish (or cancel them), or call deploy_forge again with force: true if the user accepts losing that work.");
    Err(why)
}

/// "2 runs wait for a human review or the usage limit; they survive the restart", when any does.
pub fn parked_note(runs: &[RunSummary]) -> Option<String> {
    let n = runs.iter().filter(|r| r.status == RunStatus::Running && r.parked && r.parent.is_none()).count();
    match n {
        0 => None,
        1 => Some("1 run waits for a human review or the usage limit; it survives the restart".into()),
        n => Some(format!("{n} runs wait for a human review or the usage limit; they survive the restart")),
    }
}

// ---------------------------------------------------------------------------
// Outcome (data\deploy\last.json)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LastDeploy {
    /// `deployed`, `rolled_back` or `failed`.
    pub status: String,
    #[serde(default)]
    pub commit: String,
    #[serde(default)]
    pub previous_commit: Option<String>,
    #[serde(default)]
    pub requested_by_project: Option<String>,
    #[serde(default)]
    pub started_at: Option<String>,
    pub finished_at: String,
    #[serde(default)]
    pub error: Option<String>,
}

pub fn deploy_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("deploy")
}

/// The staging folder: `<data dir>/../staging` unless configured.
pub fn staging_dir(data_dir: &Path, configured: Option<&Path>) -> PathBuf {
    match configured {
        Some(p) => p.to_path_buf(),
        None => data_dir.parent().unwrap_or(data_dir).join("staging"),
    }
}

fn parse_time(s: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(s).ok().map(|t| t.with_timezone(&chrono::Utc))
}

/// Is `last` newer than what was already reported (`reported` = its finished_at)?
pub fn is_unreported(last: &LastDeploy, reported: Option<&str>) -> bool {
    match (parse_time(&last.finished_at), reported.and_then(parse_time)) {
        (Some(l), Some(r)) => l > r,
        (_, None) => true,
        (None, Some(_)) => false,
    }
}

/// (chat notice, notice level, message to Prime) for an outcome.
pub fn describe(last: &LastDeploy, running: &str) -> (String, &'static str, String) {
    let err = last.error.as_deref().unwrap_or("unknown error");
    let prev = last.previous_commit.as_deref().unwrap_or("unknown");
    match last.status.as_str() {
        "deployed" => (
            format!("Forge redeployed: {prev} -> {}", last.commit),
            "success",
            format!("[forge] Forge was redeployed: {prev} -> {} (the server now reports {running}). Tell the user the deploy succeeded.", last.commit),
        ),
        "rolled_back" => (
            format!("Deploy of {} failed and was rolled back: {err}", last.commit),
            "error",
            format!("[forge] The deploy of {} failed and was rolled back to {prev}: {err}\nTell the user; the previous version is running again.", last.commit),
        ),
        _ => (
            format!("Deploy of {} failed: {err}", last.commit),
            "error",
            format!("[forge] The deploy of {} failed before anything was changed (or could not be rolled back): {err}\nTell the user (running version: {running}).", last.commit),
        ),
    }
}

/// Should `last` be announced by the server that is running `running` and started
/// at `started`? apply-staged.ps1 writes last.json only after its health check, i.e.
/// after this server started, so a result found at startup is usually the previous
/// deploy's: only the result of the deploy that produced this server counts.
pub fn should_announce(
    last: &LastDeploy,
    running: &str,
    reported: Option<&str>,
    started: chrono::DateTime<chrono::Utc>,
) -> bool {
    if !is_unreported(last, reported) {
        return false;
    }
    match last.status.as_str() {
        "deployed" => last.commit == running,
        "rolled_back" | "failed" => {
            last.previous_commit.as_deref() == Some(running) && parse_time(&last.finished_at).is_some_and(|t| t > started)
        }
        _ => false,
    }
}

fn read_last(dir: &Path) -> Option<LastDeploy> {
    let text = std::fs::read_to_string(dir.join("last.json")).ok()?;
    serde_json::from_str::<LastDeploy>(text.trim_start_matches('\u{feff}')).ok()
}

/// One look at last.json: announce (and mark as reported) a matching result.
/// Returns whether something was announced.
fn try_report(engine: &Engine, chat: &Arc<ChatManager>, running: &str, started: chrono::DateTime<chrono::Utc>) -> bool {
    let dir = deploy_dir(&engine.config().data_dir);
    let Some(last) = read_last(&dir) else { return false };
    let marker = dir.join("reported.json");
    let reported = std::fs::read_to_string(&marker)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v["finished_at"].as_str().map(String::from));
    if !should_announce(&last, running, reported.as_deref(), started) {
        return false;
    }
    // Mark first: a crash loop must not repeat the announcement.
    let _ = std::fs::write(&marker, serde_json::json!({"finished_at": last.finished_at}).to_string());
    tracing::info!("deploy outcome: {} {} (was {:?})", last.status, last.commit, last.previous_commit);
    if let Some(project) = last.requested_by_project.as_deref().filter(|p| engine.projects().get(p).is_some()) {
        let (notice, level, prime_msg) = describe(&last, running);
        chat.notice(project, notice, level, None);
        chat.notify_prime(project, prime_msg);
    }
    true
}

/// On startup: watch last.json (every 2 s, up to 3 min) for the outcome of the deploy
/// that started this server, and tell the requesting project (chat notice + a `[forge]`
/// message to its Prime). Stays silent when nothing matching appears.
pub fn report_last_deploy(engine: &Engine, chat: &Arc<ChatManager>, running_commit: &str) {
    let (engine, chat, running) = (engine.clone(), chat.clone(), running_commit.to_string());
    let started = chrono::Utc::now();
    tokio::spawn(async move {
        for _ in 0..90 {
            if try_report(&engine, &chat, &running, started) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(id: &str, pipeline: &str, status: RunStatus) -> RunSummary {
        serde_json::from_value(serde_json::json!({
            "id": id, "pipeline_name": pipeline, "status": status, "paused": false,
            "created_at": "2026-01-01T00:00:00Z", "workspace": ".", "project_id": "demo", "counts": {}, "cost_usd": 0.0,
        }))
        .unwrap()
    }

    fn last(status: &str, commit: &str, prev: &str, finished: &str) -> LastDeploy {
        LastDeploy {
            status: status.into(),
            commit: commit.into(),
            previous_commit: Some(prev.into()),
            requested_by_project: None,
            started_at: None,
            finished_at: finished.into(),
            error: None,
        }
    }

    #[test]
    fn announcement_selection() {
        let started = parse_time("2026-01-01T12:00:00Z").unwrap();
        // stale result of the previous deploy (the observed bug)
        let stale = last("deployed", "6a1e89d", "53f35c8", "2026-01-01T11:00:00Z");
        assert!(!should_announce(&stale, "adf3784", None, started));
        // this deploy's result, written after the health check
        let ours = last("deployed", "adf3784", "6a1e89d", "2026-01-01T12:00:30Z");
        assert!(should_announce(&ours, "adf3784", None, started));
        assert!(should_announce(&ours, "adf3784", Some("2026-01-01T11:00:00Z"), started));
        // already reported
        assert!(!should_announce(&ours, "adf3784", Some("2026-01-01T12:00:30Z"), started));
        // rollback: previous version is running again, result is fresh
        let rb = last("rolled_back", "bbb", "adf3784", "2026-01-01T12:01:00Z");
        assert!(should_announce(&rb, "adf3784", None, started));
        // old rollback, or one for a different running commit
        let old_rb = last("rolled_back", "bbb", "adf3784", "2026-01-01T11:00:00Z");
        assert!(!should_announce(&old_rb, "adf3784", None, started));
        assert!(!should_announce(&rb, "other", None, started));
        assert!(should_announce(&last("failed", "bbb", "adf3784", "2026-01-01T12:01:00Z"), "adf3784", None, started));
    }

    #[test]
    fn refs_and_paths() {
        for ok in ["main", "master", "release/1.2", "v1.0.0", "abc1234"] {
            assert!(valid_ref(ok), "{ok}");
        }
        for bad in ["", "-x", "--upload-pack=evil", "a b", "a;b", "a..b", "$(x)", "a\"b"] {
            assert!(!valid_ref(bad), "{bad}");
        }
        assert!(safe_path_arg(Path::new("C:\\a b\\c")).is_ok());
        assert!(safe_path_arg(Path::new("C:\\a'b")).is_err());
    }

    #[test]
    fn guard() {
        let busy_run = run("r1", "dev-loop", RunStatus::Running);
        let done = run("r2", "dev-loop", RunStatus::Succeeded);
        assert!(check_allowed(&[done.clone()], &[("demo".into(), true)], "demo", false, &[]).is_ok());
        let e = check_allowed(&[busy_run.clone(), done.clone()], &[], "demo", false, &[]).unwrap_err();
        assert!(e.contains("r1") && e.contains("force: true") && !e.contains("r2"), "{e}");
        let e = check_allowed(&[], &[("demo".into(), true), ("other".into(), true)], "demo", false, &[]).unwrap_err();
        assert!(e.contains("`other`") && !e.contains("`demo`"), "{e}");
        assert!(check_allowed(&[busy_run.clone()], &[("other".into(), true)], "demo", true, &[]).is_ok());
        // a deploy in flight refuses even with force
        let dep = run("r3", DEPLOY_PIPELINE_NAME, RunStatus::Running);
        assert!(check_allowed(&[dep], &[], "demo", true, &[]).unwrap_err().contains("already"));
        // active backlogs are named, with what to do about them
        // A parked run doesn't refuse; it is named as surviving the restart.
        let mut parked = busy_run.clone();
        parked.parked = true;
        assert!(check_allowed(&[parked.clone(), done.clone()], &[], "demo", false, &[]).is_ok());
        assert_eq!(parked_note(&[parked.clone()]).as_deref(), Some("1 run waits for a human review or the usage limit; it survives the restart"));
        let e = check_allowed(&[busy_run.clone(), parked], &[], "demo", false, &[]).unwrap_err();
        assert!(e.contains("1 run waits for a human review"), "{e}");
        let e = check_allowed(&[busy_run.clone()], &[], "demo", false, &["backlog `main` of project `demo` (1 running, 2 queued)".to_string()]).unwrap_err();
        assert!(e.contains("backlog `main`") && e.contains("backlog_control") && e.contains("r1"), "{e}");
    }

    #[test]
    fn outcome_reporting() {
        let last = LastDeploy {
            status: "deployed".into(),
            commit: "bbb".into(),
            previous_commit: Some("aaa".into()),
            requested_by_project: Some("demo".into()),
            started_at: None,
            finished_at: "2026-01-02T00:00:00.1234567Z".into(),
            error: None,
        };
        assert!(is_unreported(&last, None));
        assert!(is_unreported(&last, Some("2026-01-01T00:00:00Z")));
        assert!(!is_unreported(&last, Some("2026-01-02T00:00:00.5Z")));
        assert!(!is_unreported(&last, Some("2026-01-03T00:00:00Z")));
        assert_eq!(describe(&last, "bbb").0, "Forge redeployed: aaa -> bbb");
        let rb = LastDeploy { status: "rolled_back".into(), error: Some("health check failed".into()), ..last.clone() };
        assert_eq!(describe(&rb, "aaa").0, "Deploy of bbb failed and was rolled back: health check failed");
        assert!(describe(&rb, "aaa").2.starts_with("[forge]"));
        let failed = LastDeploy { status: "failed".into(), ..rb };
        assert!(describe(&failed, "aaa").0.starts_with("Deploy of bbb failed:"));
    }

    #[test]
    fn staging_dir_defaults_next_to_data() {
        assert_eq!(staging_dir(Path::new("C:\\x\\data"), None), Path::new("C:\\x\\data").parent().unwrap().join("staging"));
        assert_eq!(staging_dir(Path::new("C:\\x\\data"), Some(Path::new("D:\\s"))), PathBuf::from("D:\\s"));
    }

    #[test]
    fn embedded_pipeline_parses() {
        let spec = forge_pipeline::spec::parse_component(DEPLOY_PIPELINE).expect("parses");
        assert_eq!(spec.name.as_deref(), Some(DEPLOY_PIPELINE_NAME));
    }
}

#[cfg(test)]
mod target_dir_tests {
    use super::*;

    #[test]
    fn deploy_target_dir_defaults_and_overrides() {
        let d = deploy_target_dir(None);
        assert!(d.ends_with("forge-target-deploy"), "{}", d.display());
        assert_eq!(deploy_target_dir(Some(Path::new(""))), d);
        assert_eq!(deploy_target_dir(Some(Path::new("/cache/t"))), PathBuf::from("/cache/t"));
    }

    #[test]
    fn pipeline_takes_the_target_dir_from_its_input() {
        assert!(DEPLOY_PIPELINE.contains("name: target_dir"));
        assert!(DEPLOY_PIPELINE.contains("$env:CARGO_TARGET_DIR = $env:DEPLOY_TARGET_DIR"));
        assert!(!DEPLOY_PIPELINE.contains("forge-target-deploy"));
    }
}

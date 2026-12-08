//! Warm worktrees: seed the build folder of a NEW worktree from a template folder (typically the main
//! checkout's build output), so the first build there is incremental instead of cold.
//!
//! The project setting `worktree_seed` is a list of `{from, to}`. `from` is an absolute path (a template over
//! `{{ worktree.id|name|worker|slug|path }}` too); `to` is a path template that must pass the same safety checks
//! as `worktree_cleanup` (absolute, contains the worktree slug, never the worktree, the data folder, the
//! workspace or the profile); an empty `to` means the `CARGO_TARGET_DIR` template of `worktree_env`.
//!
//! The copy runs in a background thread right after the worktree is created (`robocopy /MIR` on Windows,
//! `cp -a` elsewhere). It is skipped when the source is missing, when it is larger than [MAX_BYTES], when the
//! destination already holds files, and it is abandoned (partial copy deleted) after [MAX_SECS]. The first run
//! in the worktree waits for it ([wait]); a failed or skipped seed never fails anything.

use crate::projects::{Project, Worktree};
use crate::worktree_cleanup::{check_safe, scope_of};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A source larger than this is not copied.
pub const MAX_BYTES: u64 = 30 * 1024 * 1024 * 1024;
/// A copy running longer than this is abandoned.
pub const MAX_SECS: u64 = 900;
/// At most this many entries in the setting.
pub const MAX_ENTRIES: usize = 10;

/// Seed jobs still running, by worktree path.
static PENDING: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);

fn render(t: &str, scope: &serde_json::Value) -> Result<String, String> {
    forge_pipeline::template::render_str(t, scope)
        .map(|s| s.trim().to_string())
        .map_err(|e| e.to_string())
}

/// Check the setting (when it is changed): entry count, templates render, `from` absolute without `..`, `to`
/// safe for a sample worktree. `has_target_template`: the project's `worktree_env` sets `CARGO_TARGET_DIR`
/// (what an empty `to` stands for).
pub fn validate(
    seeds: &[crate::projects::WorktreeSeed],
    has_target_template: bool,
    protected: &[PathBuf],
    sample_wt_path: &Path,
) -> Result<(), String> {
    if seeds.len() > MAX_ENTRIES {
        return Err(format!("worktree_seed: at most {MAX_ENTRIES} entries"));
    }
    let scope = scope_of(
        "wk9/nm9",
        "nm9",
        "wk9",
        &sample_wt_path.display().to_string(),
    );
    for s in seeds {
        let from =
            render(&s.from, &scope).map_err(|e| format!("worktree_seed from `{}`: {e}", s.from))?;
        let from = Path::new(&from);
        if !from.is_absolute()
            || from
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(format!(
                "worktree_seed: from `{}` must be an absolute path without `..`",
                s.from
            ));
        }
        if s.to.trim().is_empty() {
            if !has_target_template {
                return Err("worktree_seed: an empty `to` means the CARGO_TARGET_DIR template of worktree_env, which is not set".into());
            }
            continue;
        }
        let to = render(&s.to, &scope).map_err(|e| format!("worktree_seed to `{}`: {e}", s.to))?;
        check_safe(Path::new(&to), "wk9-nm9", sample_wt_path, protected)
            .map_err(|e| format!("worktree_seed to `{}`: {e}", s.to))?;
    }
    Ok(())
}

/// The `(from, to)` folders to seed for `wt`; entries that don't render, fail the safety check or have no
/// destination are left out.
pub fn plan(p: &Project, wt: &Worktree, protected: &[PathBuf]) -> Vec<(PathBuf, PathBuf)> {
    let id = wt.id();
    let slug = id.replace('/', "-");
    let scope = scope_of(&id, &wt.name, &wt.worker, &wt.path);
    let mut out = Vec::new();
    for s in &p.worktree_seed {
        let to_t = if s.to.trim().is_empty() {
            p.worktree_env
                .get("CARGO_TARGET_DIR")
                .cloned()
                .unwrap_or_default()
        } else {
            s.to.clone()
        };
        let (Ok(from), Ok(to)) = (render(&s.from, &scope), render(&to_t, &scope)) else {
            continue;
        };
        if to.is_empty() || from.is_empty() {
            continue;
        }
        let (from, to) = (PathBuf::from(from), PathBuf::from(to));
        if !from.is_absolute() || check_safe(&to, &slug, Path::new(&wt.path), protected).is_err() {
            continue;
        }
        if crate::worktree_cleanup::normalize(&from) == crate::worktree_cleanup::normalize(&to) {
            continue;
        }
        out.push((from, to));
    }
    out
}

/// Seed `wt` in the background (returns at once); [wait] returns when it is over.
pub fn spawn(wt_path: &str, jobs: Vec<(PathBuf, PathBuf)>) {
    spawn_with(wt_path, jobs, MAX_BYTES, Duration::from_secs(MAX_SECS))
}

pub(crate) fn spawn_with(
    wt_path: &str,
    jobs: Vec<(PathBuf, PathBuf)>,
    max_bytes: u64,
    timeout: Duration,
) {
    if jobs.is_empty() {
        return;
    }
    let key = wt_path.to_string();
    *PENDING
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .entry(key.clone())
        .or_insert(0) += 1;
    std::thread::spawn(move || {
        for (from, to) in jobs {
            match seed_one(&from, &to, max_bytes, timeout) {
                Ok(Seeded::Copied(n)) => tracing::info!(
                    "worktree seed: copied {} to {} ({n} bytes)",
                    from.display(),
                    to.display()
                ),
                Ok(Seeded::Skipped(why)) => tracing::info!(
                    "worktree seed: skipped {} -> {}: {why}",
                    from.display(),
                    to.display()
                ),
                Err(e) => tracing::warn!(
                    "worktree seed: {} -> {} failed: {e}",
                    from.display(),
                    to.display()
                ),
            }
        }
        let mut g = PENDING.lock().unwrap();
        let m = g.get_or_insert_with(HashMap::new);
        if let Some(n) = m.get_mut(&key) {
            *n -= 1;
            if *n == 0 {
                m.remove(&key);
            }
        }
    });
}

/// Is a seed of the worktree at `wt_path` still running?
pub fn pending(wt_path: &str) -> bool {
    PENDING
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|m| m.contains_key(wt_path))
}

/// Wait until no seed of the worktree at `wt_path` is running (at once when none is).
pub async fn wait(wt_path: &Path) {
    let key = wt_path.display().to_string();
    while pending(&key) {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[derive(Debug, PartialEq)]
pub enum Seeded {
    /// Copied; the source size in bytes.
    Copied(u64),
    Skipped(&'static str),
}

/// The size of the files under `dir`, counting stops (returns `None`) once it exceeds `cap`.
fn size_capped(dir: &Path, cap: u64) -> Option<u64> {
    let mut total = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).ok()?.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                stack.push(e.path());
            } else if let Ok(md) = e.metadata() {
                total += md.len();
                if total > cap {
                    return None;
                }
            }
        }
    }
    Some(total)
}

fn is_empty_dir(p: &Path) -> bool {
    std::fs::read_dir(p)
        .map(|mut d| d.next().is_none())
        .unwrap_or(false)
}

/// Copy `from` into `to` (one entry of a seed), with the caps. Never touches an existing, non-empty `to`.
pub fn seed_one(
    from: &Path,
    to: &Path,
    max_bytes: u64,
    timeout: Duration,
) -> Result<Seeded, String> {
    if !from.is_dir() {
        return Ok(Seeded::Skipped("the source folder is missing"));
    }
    if to.exists() && !is_empty_dir(to) {
        return Ok(Seeded::Skipped("the destination already has content"));
    }
    let Some(bytes) = size_capped(from, max_bytes) else {
        return Ok(Seeded::Skipped("the source is larger than the size cap"));
    };
    std::fs::create_dir_all(to).map_err(|e| format!("creating the destination: {e}"))?;
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("robocopy");
        c.arg(from).arg(to).args([
            "/MIR", "/NFL", "/NDL", "/NJH", "/NJS", "/NP", "/NC", "/NS", "/R:1", "/W:1", "/MT:8",
        ]);
        c
    } else {
        let mut c = Command::new("cp");
        c.arg("-a").arg(format!("{}/.", from.display())).arg(to);
        c
    };
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("starting the copy: {e}"))?;
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = crate::worktree_cleanup::delete_path(to);
                return Err(format!(
                    "the copy took longer than {} s and was abandoned",
                    timeout.as_secs()
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(format!("waiting for the copy: {e}")),
        }
    };
    // robocopy: exit codes below 8 are success (bit flags for what it copied or skipped).
    let ok = if cfg!(windows) {
        status.code().is_some_and(|c| c < 8)
    } else {
        status.success()
    };
    if !ok {
        let _ = crate::worktree_cleanup::delete_path(to);
        return Err(format!("the copy failed ({status})"));
    }
    Ok(Seeded::Copied(bytes))
}

#[cfg(test)]
mod tests;

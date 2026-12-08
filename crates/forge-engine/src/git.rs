//! Thin blocking wrapper around the `git` CLI (with a timeout, so a slow or
//! locked repository can't hang a request).

use anyhow::{bail, Context, Result};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Default timeout for cheap queries (status, rev-list, ...).
pub const QUICK: Duration = Duration::from_secs(10);
/// Timeout for operations that touch the work tree (worktree add, rebase, ...).
pub const SLOW: Duration = Duration::from_secs(120);

#[derive(Debug, Clone)]
pub struct GitOut {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

impl GitOut {
    pub fn lines(&self) -> Vec<String> {
        self.stdout.lines().map(str::trim_end).filter(|l| !l.is_empty()).map(String::from).collect()
    }
    /// The most useful single message for an error.
    pub fn message(&self) -> String {
        let m = if self.stderr.trim().is_empty() { &self.stdout } else { &self.stderr };
        m.trim().to_string()
    }
}

/// Run `git -C <dir> <args>`; `Err` only if git can't run or times out
/// (a non-zero exit is reported in `GitOut::ok`).
pub fn run(dir: &Path, args: &[&str], timeout: Duration) -> Result<GitOut> {
    run_env(dir, args, timeout, &[])
}

/// A floor for every git timeout, from `FORGE_GIT_MIN_TIMEOUT_SECS` (unset: none). The repository's `.cargo/config.toml` sets it so
/// tests on a loaded machine don't fail with `timed out`; a real deployment does not set it.
fn min_timeout() -> Duration {
    std::env::var("FORGE_GIT_MIN_TIMEOUT_SECS").ok().and_then(|v| v.trim().parse::<u64>().ok()).map(Duration::from_secs).unwrap_or(Duration::ZERO)
}

/// [`run`] with extra environment variables for the git process.
pub fn run_env(dir: &Path, args: &[&str], timeout: Duration, envs: &[(String, String)]) -> Result<GitOut> {
    let timeout = timeout.max(min_timeout());
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    cmd.envs(envs.iter().map(|(k, v)| (k, v)));
    cmd.env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(crate::process::CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().context("could not run `git` (is it installed and on PATH?)")?;
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let t_out = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = out.read_to_end(&mut b);
        b
    });
    let t_err = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = err.read_to_end(&mut b);
        b
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("`git {}` timed out after {}s", args.first().copied().unwrap_or(""), timeout.as_secs());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    Ok(GitOut {
        ok: status.success(),
        stdout: String::from_utf8_lossy(&t_out.join().unwrap_or_default()).into_owned(),
        stderr: String::from_utf8_lossy(&t_err.join().unwrap_or_default()).into_owned(),
    })
}

/// Like [`run`] but a non-zero exit is an error carrying git's message.
pub fn ok(dir: &Path, args: &[&str], timeout: Duration) -> Result<GitOut> {
    let o = run(dir, args, timeout)?;
    if !o.ok {
        bail!("git {}: {}", args.first().copied().unwrap_or(""), o.message());
    }
    Ok(o)
}

/// The repository's top-level directory for `dir`, or an error saying it is not a repo.
pub fn toplevel(dir: &Path) -> Result<std::path::PathBuf> {
    let o = run(dir, &["rev-parse", "--show-toplevel"], QUICK)?;
    if !o.ok {
        bail!("`{}` is not inside a git repository (worktrees need the project's workspace to be one)", dir.display());
    }
    Ok(std::path::PathBuf::from(o.stdout.trim()))
}

/// Currently checked-out branch (`None` when HEAD is detached).
pub fn current_branch(dir: &Path) -> Result<Option<String>> {
    let o = run(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"], QUICK)?;
    Ok(o.ok.then(|| o.stdout.trim().to_string()).filter(|b| !b.is_empty()))
}

pub fn branch_exists(dir: &Path, branch: &str) -> Result<bool> {
    Ok(run(dir, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")], QUICK)?.ok)
}

/// `(ahead, behind)` of `branch` relative to `base` (commits only in `branch`, commits only in `base`).
pub fn ahead_behind(dir: &Path, base: &str, branch: &str) -> Option<(usize, usize)> {
    let o = run(dir, &["rev-list", "--left-right", "--count", &format!("{base}...{branch}")], QUICK).ok()?;
    if !o.ok {
        return None;
    }
    let mut it = o.stdout.split_whitespace().map(|n| n.parse::<usize>().ok());
    let behind = it.next()??;
    let ahead = it.next()??;
    Some((ahead, behind))
}

/// Paths with uncommitted changes (`status --porcelain -z`; renames list both paths).
pub fn dirty_paths(dir: &Path) -> Result<Vec<String>> {
    let o = ok(dir, &["status", "--porcelain", "-z", "--untracked-files=normal"], QUICK)?;
    let mut paths = Vec::new();
    let mut it = o.stdout.split('\0').filter(|e| !e.is_empty());
    while let Some(e) = it.next() {
        if e.len() < 4 {
            continue;
        }
        paths.push(e[3..].to_string());
        if e.starts_with('R') || e.starts_with('C') {
            if let Some(orig) = it.next() {
                paths.push(orig.to_string());
            }
        }
    }
    Ok(paths)
}

/// `git config <key>` as seen from `dir` (repo-local, then global/system); `None` if unset.
pub fn config_get(dir: &Path, key: &str) -> Option<String> {
    let o = run(dir, &["config", "--get", key], QUICK).ok()?;
    Some(o.stdout.trim().to_string()).filter(|_| o.ok).filter(|v| !v.is_empty())
}

/// `(name, email)` of the author of the tip commit of `rev`.
pub fn tip_author(dir: &Path, rev: &str) -> Option<(String, String)> {
    let o = run(dir, &["log", "-1", "--format=%an%x00%ae", rev], QUICK).ok()?;
    if !o.ok {
        return None;
    }
    let (n, e) = o.stdout.trim_end().split_once('\0')?;
    (!n.trim().is_empty() && !e.trim().is_empty()).then(|| (n.trim().to_string(), e.trim().to_string()))
}

//! Importing Claude Code sessions, so a project's Prime can continue one.
//!
//! Claude Code keeps each session as `<config>/projects/<cwd-dir>/<id>.jsonl`,
//! where `<config>` is `CLAUDE_CONFIG_DIR` or `~/.claude` of the account it runs
//! as, and `<cwd-dir>` is the working directory with every character other than
//! ASCII letters and digits replaced by `-`. `--resume <id>` looks the session up
//! under the current working directory, so an imported transcript is installed
//! under the project's workspace; Prime then resumes it with `--fork-session`,
//! which leaves the imported copy (and the original) untouched.

mod discovery;
pub use discovery::*;

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// The Claude Code config dir of the account this process runs as.
pub fn claude_config_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(d));
    }
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    Some(PathBuf::from(home).join(".claude"))
}

/// The folder name Claude Code uses for sessions started in `cwd`.
pub fn project_dir_name(cwd: &Path) -> String {
    cwd.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// A Claude Code session id (a UUID).
pub fn is_session_id(s: &str) -> bool {
    s.len() == 36
        && s.chars().enumerate().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() })
}

/// Where `find_session` looks: this account's `<config>/projects`, then `extra`.
pub fn search_dirs(extra: &[PathBuf]) -> Vec<PathBuf> {
    claude_config_dir().map(|c| c.join("projects")).into_iter().chain(extra.iter().cloned()).collect()
}

/// Find `<id>.jsonl` directly in, or one level below, each search dir.
pub fn find_session(id: &str, extra: &[PathBuf]) -> Option<PathBuf> {
    if !is_session_id(id) {
        return None;
    }
    let file = format!("{id}.jsonl");
    for dir in search_dirs(extra) {
        let direct = dir.join(&file);
        if direct.is_file() {
            return Some(direct);
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let candidate = e.path().join(&file);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Check that `text` is a Claude Code transcript and return its session id
/// (`expected` if given and present, else the first `sessionId` in it).
pub fn session_id_of(text: &str, expected: Option<&str>) -> Result<String> {
    let mut first: Option<String> = None;
    let mut lines = 0usize;
    for (n, line) in text.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()) {
        let v: serde_json::Value = serde_json::from_str(line).with_context(|| format!("line {} is not JSON: not a Claude Code session transcript", n + 1))?;
        lines += 1;
        if let Some(sid) = v.get("sessionId").and_then(|s| s.as_str()) {
            if Some(sid) == expected {
                return Ok(sid.to_string());
            }
            if first.is_none() && is_session_id(sid) {
                first = Some(sid.to_string());
            }
        }
    }
    anyhow::ensure!(lines > 0, "the session transcript is empty");
    first.context("no sessionId found: not a Claude Code session transcript")
}

/// Install a transcript where Claude Code finds it for `cwd` (this account's
/// config dir). Returns the session id. Leaves an existing identical file alone.
pub fn install_session(cwd: &Path, text: &str, expected: Option<&str>) -> Result<String> {
    let id = session_id_of(text, expected)?;
    let config = claude_config_dir().context("can't locate the Claude Code config directory (no USERPROFILE/HOME)")?;
    let dir = config.join("projects").join(project_dir_name(cwd));
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let target = dir.join(format!("{id}.jsonl"));
    // Only read the existing file when its size matches (avoids a second big copy in memory).
    if std::fs::metadata(&target).is_ok_and(|m| m.len() == text.len() as u64)
        && std::fs::read(&target).is_ok_and(|existing| existing == text.as_bytes())
    {
        return Ok(id);
    }
    let tmp = dir.join(format!("{id}.jsonl.forge-tmp"));
    std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, &target).with_context(|| format!("writing {}", target.display()))?;
    Ok(id)
}

/// Install the session at `source` (a file found by id or given as a path).
/// A source that already is the installed location is used as is.
pub fn install_session_file(cwd: &Path, source: &Path, expected: Option<&str>) -> Result<String> {
    if let (Some(id), Some(config)) = (expected, claude_config_dir()) {
        let target = config.join("projects").join(project_dir_name(cwd)).join(format!("{id}.jsonl"));
        let canon = |p: &Path| std::fs::canonicalize(p).ok();
        if canon(source).is_some() && canon(source) == canon(&target) {
            return Ok(id.to_string());
        }
    }
    let text = std::fs::read_to_string(source).with_context(|| format!("reading {}", source.display()))?;
    install_session(cwd, &text, expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_ids() {
        assert_eq!(project_dir_name(Path::new(r"C:\Users\alice\GitHub\claude-forge")), "C--Users-alice-GitHub-claude-forge");
        assert!(is_session_id("1bbabc3f-ff2b-41b0-98df-fd41a3a8163d"));
        assert!(!is_session_id("1bbabc3f-ff2b-41b0-98df-fd41a3a8163"));
        assert!(!is_session_id("../../etc/passwd-aaaaaaaaaaaaaaaaaaaaaaa"));
        let t = "{\"type\":\"summary\"}\n{\"type\":\"user\",\"sessionId\":\"1bbabc3f-ff2b-41b0-98df-fd41a3a8163d\"}\n";
        assert_eq!(session_id_of(t, None).unwrap(), "1bbabc3f-ff2b-41b0-98df-fd41a3a8163d");
        assert!(session_id_of("not json", None).is_err());
        assert!(session_id_of("{\"a\":1}", None).is_err());
    }
}

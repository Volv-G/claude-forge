//! The git commit a binary was built from. Shared by `build.rs` (which embeds
//! it as `FORGE_COMMIT`) and the `deploy-stage` command (which must report the
//! same string for the checkout it stages). Kept dependency-free.

use std::path::Path;
use std::process::Command;

/// `abbrev` (+ `+dirty` if tracked files differ from HEAD); `unknown` when git
/// is missing or `dir` is not in a repository.
pub fn compute(dir: &Path) -> String {
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    // Untracked files don't count: build outputs (ui/dist, node_modules) are
    // ignored anyway and stray files don't change the binary.
    from_git(git(&["rev-parse", "--short", "HEAD"]), git(&["status", "--porcelain", "--untracked-files=no"]))
}

/// Pure part of [`compute`]: `rev` is the output of `rev-parse --short HEAD`
/// (None if it failed), `status` the output of `status --porcelain`.
pub fn from_git(rev: Option<String>, status: Option<String>) -> String {
    match rev.filter(|r| !r.is_empty()) {
        None => "unknown".into(),
        Some(r) if status.is_some_and(|s| !s.is_empty()) => format!("{r}+dirty"),
        Some(r) => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_dirty_and_unknown() {
        assert_eq!(from_git(Some("abc1234".into()), Some(String::new())), "abc1234");
        assert_eq!(from_git(Some("abc1234".into()), Some(" M src/a.rs".into())), "abc1234+dirty");
        assert_eq!(from_git(None, None), "unknown");
        assert_eq!(from_git(Some(String::new()), Some(String::new())), "unknown");
        // status failing while rev works: treat as clean rather than lying about dirt.
        assert_eq!(from_git(Some("abc1234".into()), None), "abc1234");
    }

    #[test]
    fn not_a_repository_is_unknown() {
        let dir = std::env::temp_dir().join(format!("forge-commit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Only unknown if no enclosing repo (temp dir normally has none).
        let inside_repo = Command::new("git").arg("-C").arg(&dir).args(["rev-parse", "HEAD"]).output().map(|o| o.status.success()).unwrap_or(false);
        if !inside_repo {
            assert_eq!(compute(&dir), "unknown");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

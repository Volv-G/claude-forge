//! Freshness of notes that reference files: stale = a referenced file changed
//! since the note's commit (`git diff --name-only <commit>..HEAD -- <files>`).

use super::types::Refs;
use crate::git;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const HEAD_TTL: Duration = Duration::from_secs(5);
const MAX_CACHE: usize = 4000;

#[derive(Default)]
pub struct Freshness {
    heads: Mutex<HashMap<PathBuf, (Instant, Option<String>)>>,
    diffs: Mutex<HashMap<(PathBuf, String, String, String), Option<bool>>>,
}

impl Freshness {
    fn head(&self, ws: &Path) -> Option<String> {
        if let Some((at, h)) = self.heads.lock().unwrap().get(ws) {
            if at.elapsed() < HEAD_TTL {
                return h.clone();
            }
        }
        let head = git::run(ws, &["rev-parse", "HEAD"], git::QUICK).ok().filter(|o| o.ok).map(|o| o.stdout.trim().to_string()).filter(|h| !h.is_empty());
        self.heads.lock().unwrap().insert(ws.to_path_buf(), (Instant::now(), head.clone()));
        head
    }

    /// `Some(true)` if a referenced file changed since the note's commit,
    /// `Some(false)` if none did, `None` if it can't be told (no files, no commit,
    /// not a git repository, unknown commit).
    pub fn is_stale(&self, ws: &Path, refs: &Refs) -> Option<bool> {
        let commit = refs.commit.as_deref().filter(|c| !c.is_empty())?;
        if refs.files.is_empty() || !commit.chars().all(|c| c.is_ascii_alphanumeric()) {
            return None;
        }
        let head = self.head(ws)?;
        let key = (ws.to_path_buf(), commit.to_string(), head.clone(), refs.files.join("\n"));
        if let Some(v) = self.diffs.lock().unwrap().get(&key) {
            return *v;
        }
        let range = format!("{commit}..{head}");
        let mut args: Vec<&str> = vec!["diff", "--name-only", &range, "--"];
        args.extend(refs.files.iter().map(String::as_str));
        let res = match git::run(ws, &args, git::QUICK) {
            Ok(o) if o.ok => Some(!o.stdout.trim().is_empty()),
            _ => None,
        };
        let mut c = self.diffs.lock().unwrap();
        if c.len() >= MAX_CACHE {
            c.clear();
        }
        c.insert(key, res);
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git_ok(dir: &Path, args: &[&str]) -> String {
        let o = git::run(dir, args, git::QUICK).unwrap();
        assert!(o.ok, "{args:?}: {}", o.message());
        o.stdout.trim().to_string()
    }

    #[test]
    fn staleness_follows_file_changes() {
        let dir = std::env::temp_dir().join(format!("forge-fresh-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        git_ok(&dir, &["init", "-q"]);
        for a in [["config", "user.email", "t@t"], ["config", "user.name", "t"], ["config", "commit.gpgsign", "false"]] {
            git_ok(&dir, &a);
        }
        std::fs::write(dir.join("a.txt"), "1").unwrap();
        std::fs::write(dir.join("b.txt"), "1").unwrap();
        git_ok(&dir, &["add", "."]);
        git_ok(&dir, &["commit", "-qm", "one"]);
        let c1 = git_ok(&dir, &["rev-parse", "HEAD"]);
        let refs = Refs { files: vec!["a.txt".into()], commit: Some(c1.clone()) };
        let f = Freshness::default();
        assert_eq!(f.is_stale(&dir, &refs), Some(false));
        // An unrelated file changes: still fresh.
        std::fs::write(dir.join("b.txt"), "2").unwrap();
        git_ok(&dir, &["commit", "-qam", "two"]);
        let f = Freshness::default(); // new caches: HEAD moved
        assert_eq!(f.is_stale(&dir, &refs), Some(false));
        // The referenced file changes.
        std::fs::write(dir.join("a.txt"), "2").unwrap();
        git_ok(&dir, &["commit", "-qam", "three"]);
        let f = Freshness::default();
        assert_eq!(f.is_stale(&dir, &refs), Some(true));
        // Can't tell: no commit / no files / not a repository.
        assert_eq!(f.is_stale(&dir, &Refs { files: vec!["a.txt".into()], commit: None }), None);
        assert_eq!(f.is_stale(&dir, &Refs { files: vec![], commit: Some(c1.clone()) }), None);
        let plain = std::env::temp_dir().join(format!("forge-fresh-plain-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(Freshness::default().is_stale(&plain, &refs), None);
    }
}

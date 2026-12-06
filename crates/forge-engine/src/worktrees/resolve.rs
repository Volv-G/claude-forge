//! Which project (and worktree) a client's folder belongs to: `GET /api/workspaces/resolve`,
//! used by the VS Code extension. Matching by path when the client runs on the Forge machine,
//! else by repository (normalised remote URL) and branch. The matching is pure; the server
//! gathers the roots (and reads remotes and branches through [`RemoteCache`] and `git`).

use crate::git;
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A worktree as a match names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorktreeRef {
    pub id: String,
    pub branch: String,
    pub path: String,
}

/// A place a folder can belong to: a project's main workspace or one of its worktrees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    pub project: String,
    pub project_name: String,
    pub worktree: Option<WorktreeRef>,
    /// Absolute path on the Forge machine.
    pub path: String,
    /// The branch checked out there (a worktree's branch; the workspace's current branch), if known.
    pub branch: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchKind {
    /// The folder is the root or inside it.
    Path,
    /// Same repository, and the root has the folder's branch checked out.
    RepoBranch,
    /// Same repository only (the project's main workspace).
    Repo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Match {
    pub project: String,
    pub project_name: String,
    pub worktree: Option<WorktreeRef>,
    #[serde(rename = "match")]
    pub kind: MatchKind,
    /// The root's absolute path on the Forge machine (`/` separators).
    pub root: String,
    /// The folder's path below the root (`/` separators, empty at the root); path matches only.
    pub subdir: String,
}

impl Match {
    fn of(r: &Root, kind: MatchKind, subdir: String) -> Match {
        Match {
            project: r.project.clone(),
            project_name: r.project_name.clone(),
            worktree: r.worktree.clone(),
            kind,
            root: slashes(&r.path),
            subdir,
        }
    }
}

fn slashes(p: &str) -> String {
    let p = p.trim().replace('\\', "/");
    let p = p.strip_prefix("//?/").unwrap_or(&p).to_string();
    let trimmed = p.trim_end_matches('/');
    // Keep the root of a drive or of the file system.
    if trimmed.is_empty() || trimmed.ends_with(':') {
        p
    } else {
        trimmed.to_string()
    }
}

/// Comparison key of a path: `/` separators, no trailing slash, case-insensitive for Windows
/// paths (drive letter or UNC).
pub fn path_key(p: &str) -> String {
    let p = slashes(p);
    let b = p.as_bytes();
    let windows = (b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic()) || p.starts_with("//");
    if windows {
        p.to_lowercase()
    } else {
        p
    }
}

/// Roots that contain `path` (equal or above it); the longest wins, ties are all returned.
pub fn match_path(roots: &[Root], path: &str) -> Vec<Match> {
    let shown = slashes(path);
    let key = path_key(path);
    let mut best: Vec<(usize, Match)> = Vec::new();
    for r in roots {
        let rk = path_key(&r.path);
        let inside = key == rk || (key.starts_with(&rk) && (rk.ends_with('/') || key.as_bytes().get(rk.len()) == Some(&b'/')));
        if !inside {
            continue;
        }
        // The key and the shown path have the same length (only the case differs).
        let subdir = shown.get(rk.len()..).unwrap_or("").trim_start_matches('/').to_string();
        best.push((rk.len(), Match::of(r, MatchKind::Path, subdir)));
    }
    let Some(longest) = best.iter().map(|(n, _)| *n).max() else { return vec![] };
    best.into_iter().filter(|(n, _)| *n == longest).map(|(_, m)| m).collect()
}

/// Matches among the roots of projects in the same repository as the client: the roots with
/// `branch` checked out (`repo_branch`), else each project's main workspace (`repo`).
pub fn match_repo(same_repo: &[Root], branch: Option<&str>) -> Vec<Match> {
    let mut out = Vec::new();
    let mut projects: Vec<&str> = Vec::new();
    for r in same_repo {
        if !projects.contains(&r.project.as_str()) {
            projects.push(&r.project);
        }
    }
    for project in projects {
        let roots: Vec<&Root> = same_repo.iter().filter(|r| r.project == project).collect();
        let on_branch: Vec<&&Root> = roots.iter().filter(|r| branch.is_some() && r.branch.as_deref() == branch).collect();
        if on_branch.is_empty() {
            if let Some(main) = roots.iter().find(|r| r.worktree.is_none()) {
                out.push(Match::of(main, MatchKind::Repo, String::new()));
            }
        } else {
            out.extend(on_branch.into_iter().map(|r| Match::of(r, MatchKind::RepoBranch, String::new())));
        }
    }
    out
}

/// A remote URL as `host/org/repo`: scheme, credentials, port and `.git` dropped, lowercase.
/// Local paths are kept as paths. `None` for an empty value.
pub fn normalize_remote(url: &str) -> Option<String> {
    let u = url.trim().trim_end_matches('/');
    let u = u.strip_suffix(".git").unwrap_or(u);
    if u.is_empty() {
        return None;
    }
    let (host, path) = if let Some((_, rest)) = u.split_once("://") {
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let host = host.split(':').next().unwrap_or(host);
        (host.to_string(), path.to_string())
    } else if let Some((authority, path)) = u.split_once(':').filter(|(a, _)| !a.contains('/') && a.len() > 1) {
        // scp-like `git@host:org/repo` (a one-letter "host" is a Windows drive).
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        (host.to_string(), path.to_string())
    } else {
        return Some(path_key(u).to_lowercase());
    };
    let path = path.trim_matches('/');
    if host.is_empty() {
        return Some(path.to_lowercase());
    }
    Some(format!("{}/{}", host.to_lowercase(), path.to_lowercase()))
}

/// Normalised `remote.origin.url` of project workspaces, cached for a minute per folder.
#[derive(Default)]
pub struct RemoteCache {
    cache: Mutex<HashMap<String, (Instant, Option<String>)>>,
}

const REMOTE_TTL: Duration = Duration::from_secs(60);

impl RemoteCache {
    pub fn get(&self, dir: &str) -> Option<String> {
        if let Some((at, v)) = self.cache.lock().unwrap().get(dir) {
            if at.elapsed() < REMOTE_TTL {
                return v.clone();
            }
        }
        let v = git::config_get(Path::new(dir), "remote.origin.url").and_then(|u| normalize_remote(&u));
        self.cache.lock().unwrap().insert(dir.to_string(), (Instant::now(), v.clone()));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(project: &str, path: &str, wt: Option<&str>, branch: Option<&str>) -> Root {
        Root {
            project: project.into(),
            project_name: project.to_uppercase(),
            worktree: wt.map(|id| WorktreeRef { id: id.into(), branch: id.into(), path: path.into() }),
            path: path.into(),
            branch: branch.map(String::from),
        }
    }

    #[test]
    fn path_matches_prefer_the_longest_root() {
        let roots = vec![
            root("demo", r"C:\work\demo-app", None, Some("main")),
            root("demo", "C:/work/demo-app/.wt/coder/x", Some("coder/x"), Some("coder/x")),
            root("other", "C:/work/demo-app-2", None, None),
        ];
        let m = match_path(&roots, "c:/Work/Demo-App");
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].project.as_str(), m[0].kind, m[0].subdir.as_str()), ("demo", MatchKind::Path, ""));
        assert_eq!(m[0].root, "C:/work/demo-app");
        let m = match_path(&roots, r"C:\work\demo-app\crates\Core\");
        assert_eq!(m[0].subdir, "crates/Core", "subdir keeps the client's case");
        let m = match_path(&roots, "C:/work/demo-app/.wt/coder/x/src");
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].worktree.as_ref().unwrap().id, "coder/x");
        assert_eq!(m[0].subdir, "src");
        // A sibling with the same prefix is not inside.
        let m = match_path(&roots, "C:/work/demo-app-2/x");
        assert_eq!(m[0].project, "other");
        assert!(match_path(&roots, "D:/elsewhere").is_empty());
    }

    #[test]
    fn unix_paths_are_case_sensitive_and_ties_are_all_returned() {
        let roots = vec![root("a", "/srv/app/", None, None), root("b", "/srv/app", None, None)];
        assert_eq!(match_path(&roots, "/srv/app/x").len(), 2);
        assert!(match_path(&roots, "/srv/App").is_empty());
    }

    #[test]
    fn remote_urls_normalise_to_host_and_path() {
        let want = Some("github.com/org/repo".to_string());
        for u in [
            "https://github.com/Org/Repo.git",
            "https://user:secret@github.com/org/repo",
            "git@github.com:org/repo.git",
            "ssh://git@github.com:22/org/repo.git",
            "  https://GitHub.com/org/repo/  ",
        ] {
            assert_eq!(normalize_remote(u), want, "{u}");
        }
        assert_eq!(normalize_remote(""), None);
        assert_eq!(normalize_remote("C:/repos/app.git"), Some("c:/repos/app".into()));
        assert_eq!(normalize_remote("/srv/git/app.git"), Some("/srv/git/app".into()));
    }

    #[test]
    fn repo_matches_by_branch_else_the_project() {
        let roots = vec![
            root("demo", "C:/work/demo", None, Some("main")),
            root("demo", "C:/work/demo-wt/coder-x", Some("coder/x"), Some("coder/x")),
            root("fork", "C:/work/fork", None, Some("dev")),
        ];
        let m = match_repo(&roots, Some("coder/x"));
        assert_eq!(m.len(), 2);
        assert_eq!((m[0].kind, m[0].worktree.as_ref().map(|w| w.id.as_str())), (MatchKind::RepoBranch, Some("coder/x")));
        assert_eq!((m[1].project.as_str(), m[1].kind), ("fork", MatchKind::Repo));
        let m = match_repo(&roots, Some("main"));
        assert_eq!((m[0].kind, m[0].worktree.is_none()), (MatchKind::RepoBranch, true));
        let m = match_repo(&roots, None);
        assert!(m.iter().all(|m| m.kind == MatchKind::Repo && m.worktree.is_none()));
    }
}

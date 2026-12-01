//! merge_worktree with git seeing NO identity (like the service account), in TEMPORARY repos.
//! Separate test binary: it sets process-wide git env vars.

use forge_engine::projects::{GitIdentity, WorkerDefaults};
use forge_engine::worktrees::resolve_identity;
use forge_engine::{Engine, EngineConfig, EngineError};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Once;

fn isolate_git() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let empty = std::env::temp_dir().join(format!("forge-empty-gitconfig-{}", std::process::id()));
        std::fs::write(&empty, "").unwrap();
        std::env::set_var("GIT_CONFIG_GLOBAL", &empty);
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        for v in ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL", "EMAIL"] {
            std::env::remove_var(v);
        }
    });
}

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git").arg("-C").arg(dir).args(args).output().expect("git");
    assert!(o.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// Commit as `who` (author and committer) without any configured identity.
fn commit_as(dir: &Path, who: &str, file: &str, text: &str) {
    std::fs::write(dir.join(file), text).unwrap();
    git(dir, &["add", "-A"]);
    let (n, e) = (format!("user.name={who}"), format!("user.email={}@example.com", who.to_lowercase()));
    git(dir, &["-c", &n, "-c", &e, "commit", "-q", "-m", &format!("{who} edits {file}")]);
}

struct Fixture {
    engine: Engine,
    repo: PathBuf,
    root: PathBuf,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn fixture(tag: &str) -> Fixture {
    isolate_git();
    let root = std::env::temp_dir().join(format!("forge-wtid-{tag}-{}-{}", std::process::id(), rand::random::<u16>()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    let o = Command::new("git").arg("-C").arg(&repo).args(["config", "user.name"]).output().unwrap();
    assert!(o.stdout.is_empty(), "git must see no identity");
    commit_as(&repo, "Alice", "a.txt", "one\n");
    let engine = Engine::new(EngineConfig {
        data_dir: root.join("data"),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: None,
        max_parallel_agents: 1,
        max_parallel_tasks: 2,
        strip_api_key: true,
        default_workspace: repo.clone(),
    })
    .unwrap();
    let store = engine.projects();
    store.create("Demo", None, &repo, None).unwrap();
    store.define_worker("demo", WorkerDefaults { role: "r".into(), ..Default::default() }, "coder").unwrap();
    Fixture { engine, repo, root }
}

/// Worktree with a commit by Bob; main has moved on (Alice), so a merge must rebase.
fn behind(f: &Fixture) -> PathBuf {
    let wt = f.engine.create_worktree("demo", "coder", "feat", None).unwrap();
    let wtp = PathBuf::from(&wt.path);
    commit_as(&wtp, "Bob", "b.txt", "bob\n");
    commit_as(&f.repo, "Alice", "c.txt", "alice\n");
    wtp
}

fn who(dir: &Path, rev: &str) -> String {
    git(dir, &["log", "-1", "--format=%an <%ae> / %cn <%ce>", rev])
}

#[test]
fn rebase_without_any_identity_uses_the_tip_author_and_keeps_authors() {
    let f = fixture("noid");
    let wtp = behind(&f);
    let info = &f.engine.list_worktrees("demo", None).unwrap()[0];
    // (status is cached for a few seconds, so only the source is stable here)
    assert!(info.merge_identity.contains("branch tip author"), "{}", info.merge_identity);
    let rep = f.engine.merge_worktree("demo", "coder/feat", false).unwrap();
    assert!(rep.identity.contains("Bob"), "{}", rep.identity);
    assert_eq!(who(&f.repo, "main"), "Bob <bob@example.com> / Bob <bob@example.com>");
    assert_eq!(who(&f.repo, "main~1"), "Alice <alice@example.com> / Alice <alice@example.com>");
    assert!(!wtp.exists());
    // Nothing was written to any git config.
    let c = Command::new("git").arg("-C").arg(&f.repo).args(["config", "--local", "--list"]).output().unwrap();
    assert!(!String::from_utf8_lossy(&c.stdout).contains("user."));
}

#[test]
fn fallback_identity_when_nothing_else() {
    let f = fixture("fallback");
    let p = f.engine.projects().get("demo").unwrap();
    let id = resolve_identity(&p, &f.repo, "no-such-branch");
    assert_eq!((id.name.as_str(), id.email.as_str(), id.source), ("Claude Forge", "forge@localhost", "fallback"));
}

#[test]
fn repository_config_beats_tip_author() {
    let f = fixture("repocfg");
    behind(&f);
    git(&f.repo, &["config", "user.name", "Repo Person"]);
    git(&f.repo, &["config", "user.email", "repo@example.com"]);
    f.engine.merge_worktree("demo", "coder/feat", true).unwrap();
    assert_eq!(who(&f.repo, "main"), "Bob <bob@example.com> / Repo Person <repo@example.com>");
}

#[test]
fn project_git_identity_is_the_committer() {
    let f = fixture("project");
    behind(&f);
    git(&f.repo, &["config", "user.name", "Repo Person"]);
    git(&f.repo, &["config", "user.email", "repo@example.com"]);
    f.engine.projects().update("demo", |p| p.git_identity = Some(GitIdentity::new("Forge Bot", "bot@example.com").unwrap())).unwrap();
    let rep = f.engine.merge_worktree("demo", "coder/feat", false).unwrap();
    assert!(rep.identity.contains("project setting"));
    assert_eq!(who(&f.repo, "main"), "Bob <bob@example.com> / Forge Bot <bot@example.com>");
}

#[test]
fn identity_validation() {
    assert!(GitIdentity::new("A B", "a@b").is_ok());
    for (n, e) in [("", "a@b"), ("A", ""), ("A\nB", "a@b"), ("A <x>", "a@b"), ("A", "no-at"), ("A", "a@b>")] {
        assert!(GitIdentity::new(n, e).is_err(), "{n:?} {e:?}");
    }
}

#[test]
fn real_conflict_is_reported_with_files_and_changes_nothing() {
    let f = fixture("conflict");
    let wt = f.engine.create_worktree("demo", "coder", "feat", None).unwrap();
    let wtp = PathBuf::from(&wt.path);
    commit_as(&wtp, "Bob", "a.txt", "bob\n");
    commit_as(&f.repo, "Alice", "a.txt", "alice\n");
    let before = (git(&f.repo, &["rev-parse", "main"]), git(&wtp, &["rev-parse", "HEAD"]));
    let err = f.engine.merge_worktree("demo", "coder/feat", false).unwrap_err();
    assert!(matches!(err, EngineError::Conflict(_)), "{err}");
    let m = err.to_string();
    assert!(m.contains("conflicts in: a.txt") && m.contains("nothing was changed") && !m.contains("rebase failed"), "{m}");
    assert_eq!(before, (git(&f.repo, &["rev-parse", "main"]), git(&wtp, &["rev-parse", "HEAD"])));
    assert_eq!(git(&wtp, &["status", "--porcelain"]), "");
    assert_eq!(git(&wtp, &["rev-parse", "--abbrev-ref", "HEAD"]), "coder/feat");
}

#[test]
fn non_conflict_failure_is_reported_as_rebase_failed_and_changes_nothing() {
    let f = fixture("hookfail");
    let wtp = behind(&f);
    let hooks = f.repo.join(".git").join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::write(hooks.join("pre-rebase"), "#!/bin/sh\necho boom-refusing-to-rebase >&2\nexit 1\n").unwrap();
    let before = (git(&f.repo, &["rev-parse", "main"]), git(&wtp, &["rev-parse", "HEAD"]));
    let err = f.engine.merge_worktree("demo", "coder/feat", false).unwrap_err();
    let m = err.to_string();
    assert!(m.contains("rebase failed") && m.contains("boom") && !m.contains("conflict"), "{m}");
    assert!(!matches!(err, EngineError::Conflict(_)));
    assert_eq!(before, (git(&f.repo, &["rev-parse", "main"]), git(&wtp, &["rev-parse", "HEAD"])));
    assert_eq!(git(&wtp, &["status", "--porcelain"]), "");
    assert!(wtp.is_dir());
    assert_eq!(f.engine.projects().get("demo").unwrap().worktrees.len(), 1);
}

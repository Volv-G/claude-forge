//! Worktree tests. They only ever create worktrees in TEMPORARY git repos.

use forge_engine::projects::WorkerDefaults;
use forge_engine::{Engine, EngineConfig, EngineError, StartRunRequest};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git").arg("-C").arg(dir).args(args).output().expect("git");
    assert!(o.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn write(dir: &Path, file: &str, text: &str) {
    std::fs::write(dir.join(file), text).unwrap();
}

fn commit(dir: &Path, file: &str, text: &str, msg: &str) {
    write(dir, file, text);
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", msg]);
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

/// An engine, a temporary git repo (branch `main`, one commit) and project `demo`
/// with worker `coder`.
fn fixture(tag: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!("forge-wt-{tag}-{}-{}", std::process::id(), rand::random::<u16>()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    commit(&repo, "a.txt", "one\n", "first");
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
    for w in ["coder", "reviewer"] {
        store.define_worker("demo", WorkerDefaults { role: "r".into(), ..Default::default() }, w).unwrap();
    }
    Fixture { engine, repo, root }
}

fn session(f: &Fixture, worker: &str, instance: &str) {
    f.engine
        .projects()
        .update_worker("demo", worker, |w| w.instances.entry(instance.to_string()).or_default().session_id = Some("sess".into()))
        .unwrap();
}

#[test]
fn create_list_and_remove() {
    let f = fixture("crud");
    let e = &f.engine;
    let wt = e.create_worktree("demo", "coder", "feat", None).unwrap();
    assert_eq!((wt.id.as_str(), wt.branch.as_str(), wt.base.as_str()), ("coder/feat", "coder/feat", "main"));
    assert!(Path::new(&wt.path).join("a.txt").is_file());
    assert!(wt.path.contains("worktrees"));
    assert_eq!(git(&f.repo, &["branch", "--list", "coder/feat"]).trim_start_matches("+ ").trim(), "coder/feat");

    let list = e.list_worktrees("demo", None).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].ahead, list[0].behind, list[0].dirty), (Some(0), Some(0), Some(0)));
    assert!(e.list_worktrees("demo", Some("reviewer")).unwrap().is_empty());

    // Errors: duplicate, bad name, unknown worker / base.
    assert!(matches!(e.create_worktree("demo", "coder", "feat", None), Err(EngineError::Conflict(_))));
    assert!(matches!(e.create_worktree("demo", "coder", "Bad Name", None), Err(EngineError::Invalid { .. })));
    assert!(matches!(e.create_worktree("demo", "nobody", "x", None), Err(EngineError::NotFound(_))));
    assert!(matches!(e.create_worktree("demo", "coder", "y", Some("nope")), Err(EngineError::Invalid { .. })));

    // Uncommitted changes need force.
    write(Path::new(&wt.path), "scratch.txt", "x");
    assert_eq!(e.list_worktrees("demo", None).unwrap().len(), 1);
    let err = e.remove_worktree("demo", "coder/feat", true, false).unwrap_err();
    assert!(matches!(err, EngineError::Conflict(_)) && err.to_string().contains("uncommitted"), "{err}");
    assert!(Path::new(&wt.path).is_dir());
    let rem = e.remove_worktree("demo", "coder/feat", true, true).unwrap();
    assert!(rem.directory && rem.branch);
    assert!(!Path::new(&wt.path).exists());
    assert_eq!(git(&f.repo, &["branch", "--list", "coder/feat"]), "");
    assert!(e.projects().get("demo").unwrap().worktrees.is_empty());
}

#[test]
fn needs_a_git_repo() {
    let f = fixture("norepo");
    let plain = f.root.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    f.engine.projects().update("demo", |p| p.workspace = plain.display().to_string()).unwrap();
    let err = f.engine.create_worktree("demo", "coder", "x", None).unwrap_err();
    assert!(err.to_string().contains("git repository"), "{err}");
}

#[test]
fn merge_fast_forwards_cleans_up_and_drops_sessions() {
    let f = fixture("merge");
    let e = &f.engine;
    let wt = e.create_worktree("demo", "coder", "feat", None).unwrap();
    let wtp = PathBuf::from(&wt.path);
    session(&f, "coder", "coder/feat");
    session(&f, "coder", "");
    // main moves on, and the worktree commits: the merge must rebase.
    commit(&f.repo, "main-only.txt", "m\n", "main work");
    commit(&wtp, "feature.txt", "f\n", "feature work");
    assert_eq!(git(&f.repo, &["rev-list", "--left-right", "--count", "main...coder/feat"]), "1	1");

    let rep = e.merge_worktree("demo", "coder/feat", false).unwrap();
    assert_eq!((rep.commits, rep.workspace_updated, rep.kept), (1, true, false));
    assert!(rep.removed.directory && rep.removed.branch);
    assert_eq!(rep.removed.instances, 1);
    // The workspace checkout (main) has both files and a linear history.
    assert!(f.repo.join("feature.txt").is_file() && f.repo.join("main-only.txt").is_file());
    assert_eq!(git(&f.repo, &["rev-list", "--merges", "--count", "main"]), "0");
    assert_eq!(git(&f.repo, &["log", "-1", "--format=%s"]), "feature work");
    // Cleaned up: directory, branch, record; the main-workspace session stays.
    assert!(!wtp.exists());
    assert_eq!(git(&f.repo, &["branch", "--list", "coder/feat"]), "");
    let p = e.projects().get("demo").unwrap();
    assert!(p.worktrees.is_empty());
    let keys: Vec<&String> = p.workers["coder"].instances.keys().collect();
    assert_eq!(keys, [""]);
}

#[test]
fn merge_keep_leaves_everything() {
    let f = fixture("keep");
    let e = &f.engine;
    let wt = e.create_worktree("demo", "coder", "feat", None).unwrap();
    commit(Path::new(&wt.path), "feature.txt", "f\n", "feature work");
    let rep = e.merge_worktree("demo", "coder/feat", true).unwrap();
    assert!(rep.kept && !rep.removed.directory && !rep.removed.branch);
    assert!(Path::new(&wt.path).is_dir());
    assert_eq!(e.list_worktrees("demo", None).unwrap()[0].ahead, Some(0));
    // Nothing more to merge.
    assert!(matches!(e.merge_worktree("demo", "coder/feat", false), Err(EngineError::Conflict(_))));
}

#[test]
fn merge_conflict_changes_nothing() {
    let f = fixture("conflict");
    let e = &f.engine;
    let wt = e.create_worktree("demo", "coder", "feat", None).unwrap();
    let wtp = PathBuf::from(&wt.path);
    commit(&wtp, "a.txt", "from worktree\n", "wt edit");
    commit(&f.repo, "a.txt", "from main\n", "main edit");
    let (main_head, wt_head) = (git(&f.repo, &["rev-parse", "main"]), git(&wtp, &["rev-parse", "HEAD"]));

    let err = e.merge_worktree("demo", "coder/feat", false).unwrap_err();
    assert!(matches!(err, EngineError::Conflict(_)), "{err}");
    assert!(err.to_string().contains("a.txt") && err.to_string().contains("nothing was changed"), "{err}");
    assert_eq!(git(&f.repo, &["rev-parse", "main"]), main_head);
    assert_eq!(git(&wtp, &["rev-parse", "HEAD"]), wt_head);
    assert_eq!(git(&wtp, &["status", "--porcelain"]), "");
    assert!(!wtp.join(".git").is_dir()); // a linked worktree has a .git file, no rebase state
    assert_eq!(git(&wtp, &["rev-parse", "--abbrev-ref", "HEAD"]), "coder/feat");
    // Still there, still registered.
    assert!(wtp.is_dir());
    assert_eq!(e.projects().get("demo").unwrap().worktrees.len(), 1);
}

#[test]
fn merge_refused_when_workspace_has_local_edits_to_affected_files() {
    let f = fixture("dirtyws");
    let e = &f.engine;
    let wt = e.create_worktree("demo", "coder", "feat", None).unwrap();
    commit(Path::new(&wt.path), "a.txt", "worktree\n", "wt edit");
    write(&f.repo, "a.txt", "uncommitted local edit\n");
    let head = git(&f.repo, &["rev-parse", "main"]);
    let err = e.merge_worktree("demo", "coder/feat", false).unwrap_err();
    assert!(matches!(err, EngineError::Conflict(_)) && err.to_string().contains("a.txt"), "{err}");
    assert_eq!(git(&f.repo, &["rev-parse", "main"]), head);
    assert_eq!(std::fs::read_to_string(f.repo.join("a.txt")).unwrap(), "uncommitted local edit\n");
    // Unrelated local edits don't block the merge.
    git(&f.repo, &["checkout", "--", "a.txt"]);
    write(&f.repo, "unrelated.txt", "x");
    e.merge_worktree("demo", "coder/feat", false).unwrap();
    assert_eq!(std::fs::read_to_string(f.repo.join("unrelated.txt")).unwrap(), "x");
}

#[test]
fn merge_into_a_base_that_is_not_checked_out() {
    let f = fixture("otherbase");
    let e = &f.engine;
    git(&f.repo, &["branch", "release"]);
    let wt = e.create_worktree("demo", "coder", "fix", Some("release")).unwrap();
    commit(Path::new(&wt.path), "fix.txt", "x\n", "fix");
    let main_head = git(&f.repo, &["rev-parse", "main"]);
    let rep = e.merge_worktree("demo", "coder/fix", false).unwrap();
    assert!(!rep.workspace_updated);
    assert_eq!(git(&f.repo, &["log", "-1", "--format=%s", "release"]), "fix");
    assert_eq!(git(&f.repo, &["rev-parse", "main"]), main_head);
    assert!(!f.repo.join("fix.txt").exists());
}

#[test]
fn abandoning_unmerged_work_needs_force_and_says_how_much() {
    let f = fixture("abandon");
    let e = &f.engine;
    let wt = e.create_worktree("demo", "coder", "wip", None).unwrap();
    commit(Path::new(&wt.path), "w1.txt", "1", "one");
    commit(Path::new(&wt.path), "w2.txt", "2", "two");
    session(&f, "coder", "coder/wip");
    let err = e.remove_worktree("demo", "coder/wip", true, false).unwrap_err();
    assert!(matches!(err, EngineError::Conflict(_)) && err.to_string().contains("2 commit"), "{err}");
    assert!(Path::new(&wt.path).is_dir());
    // Keeping the branch is allowed without force (nothing is lost).
    let rem = e.remove_worktree("demo", "coder/wip", false, false).unwrap();
    assert!(rem.directory && !rem.branch && rem.instances == 1);
    assert_eq!(git(&f.repo, &["rev-list", "--count", "main..coder/wip"]), "2");
    // Recreate is blocked by the leftover branch; force-abandon a fresh one.
    let wt = e.create_worktree("demo", "coder", "wip2", None).unwrap();
    commit(Path::new(&wt.path), "w.txt", "1", "one");
    let rem = e.remove_worktree("demo", "coder/wip2", true, true).unwrap();
    assert!(rem.branch && rem.lost_commits == 1);
    assert_eq!(git(&f.repo, &["branch", "--list", "coder/wip2"]), "");
}

#[test]
fn worker_with_worktrees_cannot_be_removed() {
    let f = fixture("rmworker");
    let e = &f.engine;
    e.create_worktree("demo", "coder", "feat", None).unwrap();
    let err = e.projects().remove_worker("demo", "coder").unwrap_err();
    assert!(err.to_string().contains("coder/feat"), "{err}");
    e.remove_worktree("demo", "coder/feat", true, false).unwrap();
    e.projects().remove_worker("demo", "coder").unwrap();
    // A reviewer without worktrees is fine all along.
    e.projects().remove_worker("demo", "reviewer").unwrap();
}

#[test]
fn housekeeping_fixes_stale_state_but_never_deletes_unmerged_work() {
    let f = fixture("housekeeping");
    let e = &f.engine;
    // (a) directory gone, branch fully merged -> record, branch, sessions go.
    let a = e.create_worktree("demo", "coder", "gone-merged", None).unwrap();
    // (b) directory gone, unmerged commit -> record goes, branch kept and reported.
    let b = e.create_worktree("demo", "coder", "gone-unmerged", None).unwrap();
    commit(Path::new(&b.path), "b.txt", "b", "b work");
    session(&f, "coder", "coder/gone-merged");
    session(&f, "coder", "coder/gone-unmerged");
    // (c) a stale instance for a worktree that never existed.
    session(&f, "coder", "coder/ghost");
    // (d) orphan branches: one merged, one with unmerged work.
    git(&f.repo, &["branch", "coder/old-merged"]);
    e.projects().set_created_branch("demo", "coder/old-merged", true).unwrap();
    // A hand-made branch named like a worker branch is not Forge's to delete, even when merged.
    git(&f.repo, &["branch", "coder/hand-made"]);
    git(&f.repo, &["branch", "coder/old-unmerged"]);
    e.projects().set_created_branch("demo", "coder/old-unmerged", true).unwrap();
    git(&f.repo, &["checkout", "-q", "coder/old-unmerged"]);
    commit(&f.repo, "u.txt", "u", "unmerged");
    git(&f.repo, &["checkout", "-q", "main"]);
    // An unrelated branch is never touched.
    git(&f.repo, &["branch", "somebody/else"]);

    std::fs::remove_dir_all(&a.path).unwrap();
    std::fs::remove_dir_all(&b.path).unwrap();
    let rep = e.worktree_housekeeping("demo").unwrap();
    assert_eq!(rep.dropped_worktrees.len(), 2, "{rep:?}");
    assert!(rep.deleted_branches.contains(&"coder/gone-merged".to_string()), "{rep:?}");
    assert!(rep.deleted_branches.contains(&"coder/old-merged".to_string()), "{rep:?}");
    assert_eq!(rep.unmerged.len(), 2, "{rep:?}");
    assert!(rep.unmerged.iter().any(|m| m.contains("coder/gone-unmerged")));
    assert!(rep.unmerged.iter().any(|m| m.contains("coder/old-unmerged")));
    assert_eq!(rep.dropped_instances, ["coder in coder/ghost"]);

    let branches = git(&f.repo, &["branch", "--format=%(refname:short)"]);
    for kept in ["main", "coder/hand-made", "coder/gone-unmerged", "coder/old-unmerged", "somebody/else"] {
        assert!(branches.lines().any(|l| l == kept), "{kept} should remain: {branches}");
    }
    for gone in ["coder/gone-merged", "coder/old-merged"] {
        assert!(!branches.lines().any(|l| l == gone), "{gone} should be deleted: {branches}");
    }
    let p = e.projects().get("demo").unwrap();
    assert!(p.worktrees.is_empty());
    assert!(p.workers["coder"].instances.is_empty());
    // Idempotent apart from the report of unmerged branches.
    let again = e.worktree_housekeeping("demo").unwrap();
    assert!(again.dropped_worktrees.is_empty() && again.deleted_branches.is_empty() && again.dropped_instances.is_empty());
    assert!(e.list_worktrees("demo", None).unwrap().is_empty());
}

#[test]
fn listing_worktrees_never_deletes_anything() {
    let f = fixture("list-readonly");
    let e = &f.engine;
    let a = e.create_worktree("demo", "coder", "gone", None).unwrap();
    std::fs::remove_dir_all(&a.path).unwrap();
    let list = e.list_worktrees("demo", None).unwrap();
    assert_eq!(list.len(), 1);
    assert!(git(&f.repo, &["branch", "--format=%(refname:short)"]).lines().any(|l| l == "coder/gone"));
    // The explicit housekeeping (and the rate-limited sweep) does the cleanup.
    assert!(e.worktree_sweep("demo").is_some());
    assert!(e.worktree_sweep("demo").is_none(), "rate limited");
    assert!(e.projects().get("demo").unwrap().worktrees.is_empty());
}

const ENV_PIPE: &str = r#"
name: where
nodes:
  t:
    task: { shell: bash, script: "echo \"$FORGE_WORKTREE|$FORGE_WORKTREE_PATH|$MY_TARGET|$FIXED\"" }
output_values:
  out: t.stdout
"#;

#[tokio::test(flavor = "multi_thread")]
async fn run_in_a_worktree_gets_cwd_and_env() {
    let f = fixture("run");
    let e = &f.engine;
    let wt = e.create_worktree("demo", "coder", "feat", None).unwrap();
    e.projects()
        .update("demo", |p| {
            p.worktree_env.insert("MY_TARGET".into(), "tgt-{{ worktree.slug }}-{{ worktree.name }}-{{ worktree.worker }}-{{ worktree.id }}".into());
            p.worktree_env.insert("FIXED".into(), "yes".into());
        })
        .unwrap();
    let start = |worktree: Option<&str>, workspace: Option<&str>| {
        e.start_run(StartRunRequest {
            yaml: Some(ENV_PIPE.into()),
            project: Some("demo".into()),
            worktree: worktree.map(String::from),
            workspace: workspace.map(String::from),
            ..Default::default()
        })
    };
    assert!(matches!(start(Some("coder/nope"), None), Err(EngineError::NotFound(_))));
    assert!(matches!(start(Some("coder/feat"), Some("/tmp")), Err(EngineError::Invalid { .. })));
    let run = start(Some("coder/feat"), None).unwrap();
    assert_eq!(run.worktree.as_deref(), Some("coder/feat"));
    assert_eq!(run.workspace, wt.path);

    let (_, _, mut rx) = e.subscribe(&run.id).unwrap();
    tokio::time::timeout(Duration::from_secs(60), async {
        while !e.get_run(&run.id).unwrap().status.is_terminal() {
            let _ = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await;
        }
    })
    .await
    .expect("run timed out");
    let done = e.get_run(&run.id).unwrap();
    assert_eq!(done.status, forge_engine::RunStatus::Succeeded, "{:?}", done.error);
    let out = done.outputs["out"].as_str().unwrap().trim().to_string();
    assert_eq!(out, format!("coder/feat|{}|tgt-coder-feat-feat-coder-coder/feat|yes", wt.path), "{out}");
    let cwd = done.executions.values().find_map(|x| x.task.as_ref().and_then(|t| t.cwd.clone())).unwrap();
    assert_eq!(cwd, wt.path);
    assert!(e.list_runs().iter().any(|r| r.id == run.id && r.worktree.as_deref() == Some("coder/feat")));
    // A run in the worktree blocks merge/remove while it is active only; this one is done.
    e.remove_worktree("demo", "coder/feat", true, false).unwrap();
    // A bad template is rejected when the run starts.
    let wt = e.create_worktree("demo", "coder", "feat2", None).unwrap();
    e.projects().update("demo", |p| { p.worktree_env.insert("BAD".into(), "{{ ".into()); }).unwrap();
    assert!(matches!(start(Some(&wt.id), None), Err(EngineError::Invalid { .. })));
}

#[test]
fn create_worktree_with_labels() {
    let f = fixture("labels");
    let e = &f.engine;
    let s = |l: &[&str]| l.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    // Invalid labels: nothing is created.
    assert!(matches!(e.create_worktree_labeled("demo", "coder", "bad", None, &["x".repeat(41)]), Err(EngineError::Invalid { .. })));
    assert!(e.list_worktrees("demo", None).unwrap().is_empty());
    // The instance exists (without a session) and carries the labels.
    let wt = e.create_worktree_labeled("demo", "coder", "trig", None, &s(&[" trigger system ", "Trigger System", "cron"])).unwrap();
    assert_eq!(wt.labels, ["trigger system", "cron"]);
    let w = e.projects().get("demo").unwrap().workers["coder"].clone();
    assert_eq!(w.instances["coder/trig"].labels, ["trigger system", "cron"]);
    assert!(w.instances["coder/trig"].session_id.is_none());
    assert_eq!(e.list_worktrees("demo", None).unwrap()[0].labels, ["trigger system", "cron"]);
    // Unlabelled worktrees have no instance entry and no labels.
    let plain = e.create_worktree("demo", "coder", "plain", None).unwrap();
    assert!(plain.labels.is_empty());
    assert!(!e.projects().get("demo").unwrap().workers["coder"].instances.contains_key("coder/plain"));
    // Removing the worktree drops the instance with its labels.
    e.remove_worktree("demo", "coder/trig", true, false).unwrap();
    assert!(!e.projects().get("demo").unwrap().workers["coder"].instances.contains_key("coder/trig"));
}

fn fill(dir: &Path, bytes: usize) {
    std::fs::create_dir_all(dir.join("debug")).unwrap();
    write(&dir.join("debug"), "big.bin", &"x".repeat(bytes));
}

#[test]
fn removing_or_merging_a_worktree_deletes_its_build_folders() {
    let f = fixture("cleanup");
    let e = &f.engine;
    let tdir = |slug: &str| f.root.join("targets").join(format!("t-{slug}"));
    // Implicit: CARGO_TARGET_DIR of worktree_env is the cleanup path while worktree_cleanup is unset.
    e.projects()
        .update("demo", |p| {
            p.worktree_env.insert("CARGO_TARGET_DIR".into(), format!("{}/targets/t-{{{{ worktree.slug }}}}", f.root.display()));
        })
        .unwrap();
    let wt = e.create_worktree("demo", "coder", "feat", None).unwrap();
    let wt2 = e.create_worktree("demo", "coder", "other", None).unwrap();
    fill(&tdir("coder-feat"), 4000);
    fill(&tdir("coder-other"), 10);
    let rem = e.remove_worktree("demo", &wt.id, true, true).unwrap();
    assert!(rem.directory);
    assert_eq!((rem.cleaned.len(), rem.freed_bytes), (1, 4000), "{rem:?}");
    assert!(rem.cleanup_note().contains("freed"));
    assert!(!tdir("coder-feat").exists());
    assert!(tdir("coder-other").exists(), "another worktree's folder must stay");

    // Merge with removal: explicit list (two folders); the implicit default is not used.
    e.projects()
        .update("demo", |p| {
            p.worktree_cleanup = Some(vec![format!("{}/targets/t-{{{{ worktree.slug }}}}", f.root.display()), format!("{}/node/{{{{ worktree.worker }}}}-{{{{ worktree.name }}}}", f.root.display())]);
        })
        .unwrap();
    commit(Path::new(&wt2.path), "feature.txt", "f\n", "feature work");
    fill(&f.root.join("node").join("coder-other"), 500);
    let rep = e.merge_worktree("demo", &wt2.id, false).unwrap();
    assert_eq!((rep.removed.cleaned.len(), rep.removed.freed_bytes), (2, 510), "{:?}", rep.removed);
    assert!(!tdir("coder-other").exists() && !f.root.join("node").join("coder-other").exists());

    // `keep` leaves everything; an explicit empty list switches the default off.
    let wt3 = e.create_worktree("demo", "coder", "third", None).unwrap();
    fill(&tdir("coder-third"), 20);
    e.projects().update("demo", |p| p.worktree_cleanup = Some(vec![])).unwrap();
    let rem = e.remove_worktree("demo", &wt3.id, true, true).unwrap();
    assert!(rem.cleaned.is_empty() && rem.cleanup_errors.is_empty());
    assert!(tdir("coder-third").exists());
}

#[test]
fn dangerous_cleanup_templates_are_refused_at_removal_and_validation() {
    let f = fixture("cleanup-danger");
    let e = &f.engine;
    // PATCH-time validation
    assert!(e.validate_worktree_cleanup("demo", &[format!("{}/t-{{{{ worktree.slug }}}}", f.root.display())]).is_ok());
    for bad in ["relative/{{ worktree.slug }}", "{{ worktree.path }}", "C:/no-slug", "/no-slug"] {
        assert!(e.validate_worktree_cleanup("demo", &[bad.to_string()]).is_err(), "{bad}");
    }
    // A template that would be the workspace (a parent of the data dir) is refused when it is used.
    let ws = f.repo.display().to_string();
    e.projects().update("demo", |p| p.worktree_env.insert("CARGO_TARGET_DIR".into(), ws.clone()).map(|_| ()).unwrap_or(())).unwrap();
    let wt = e.create_worktree("demo", "coder", "feat", None).unwrap();
    let rem = e.remove_worktree("demo", &wt.id, true, true).unwrap();
    assert!(rem.cleaned.is_empty() && rem.cleanup_errors.len() == 1, "{rem:?}");
    assert!(rem.cleanup_errors[0].starts_with("refused:"), "{rem:?}");
    assert!(f.repo.join("a.txt").is_file(), "the workspace must be untouched");
}

#[test]
fn housekeeping_deletes_build_folders_of_worktrees_whose_directory_vanished() {
    let f = fixture("cleanup-hk");
    let e = &f.engine;
    e.projects()
        .update("demo", |p| p.worktree_cleanup = Some(vec![format!("{}/targets/t-{{{{ worktree.slug }}}}", f.root.display())]))
        .unwrap();
    let wt = e.create_worktree("demo", "coder", "gone", None).unwrap();
    let live = e.create_worktree("demo", "coder", "live", None).unwrap();
    let t = |s: &str| f.root.join("targets").join(format!("t-{s}"));
    fill(&t("coder-gone"), 700);
    fill(&t("coder-live"), 5);
    // An unrelated leftover that matches no known-removed slug must stay.
    fill(&t("coder-stranger"), 5);
    std::fs::remove_dir_all(&wt.path).unwrap();
    let rep = e.worktree_housekeeping("demo").unwrap();
    assert_eq!(rep.dropped_worktrees, vec!["coder/gone".to_string()]);
    assert_eq!((rep.cleaned.len(), rep.freed_bytes), (1, 700), "{rep:?}");
    assert!(!t("coder-gone").exists());
    assert!(t("coder-live").exists() && t("coder-stranger").exists());
    assert!(e.projects().worktree("demo", &live.id).is_some());
}

#[test]
fn worktrees_dir_validation() {
    let f = fixture("wtdir-validate");
    let e = &f.engine;
    let ok = f.root.join("elsewhere").join("wts");
    // Empty clears; a good folder is created and returned.
    assert_eq!(e.validate_worktrees_dir("demo", "  ").unwrap(), None);
    assert_eq!(e.validate_worktrees_dir("demo", &ok.display().to_string()).unwrap(), Some(ok.display().to_string()));
    assert!(ok.is_dir());
    let inside_ws = f.repo.join("wts").display().to_string();
    let data = f.root.join("data").display().to_string();
    let parent_of_ws = f.root.display().to_string(); // contains the workspace and the data dir
    let parent_of_data = f.root.join("data").display().to_string();
    let profile = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_default();
    let mut bad = vec![
        "relative/dir".to_string(),
        f.root.join("a").join("..").join("b").display().to_string(),
        inside_ws,
        f.repo.display().to_string(),
        parent_of_ws,
        parent_of_data,
        data,
    ];
    if !profile.is_empty() {
        bad.push(profile);
    }
    for b in &bad {
        assert!(e.validate_worktrees_dir("demo", b).is_err(), "{b} must be refused");
    }
    // A drive / filesystem root is refused.
    assert!(e.validate_worktrees_dir("demo", if cfg!(windows) { "D:\\" } else { "/" }).is_err());
    #[cfg(windows)]
    assert!(e.validate_worktrees_dir("demo", "C:\\").is_err());
    // Not creatable: below a regular file.
    let file = f.root.join("afile");
    std::fs::write(&file, "x").unwrap();
    assert!(e.validate_worktrees_dir("demo", &file.join("sub").display().to_string()).is_err());
    assert!(e.validate_worktrees_dir("nope", &ok.display().to_string()).is_err());
}

/// `a` lies under `b`, comparing canonical paths (CI temp dirs can be 8.3 short names
/// while the paths Forge records are long ones).
fn under(a: impl AsRef<std::path::Path>, b: impl AsRef<std::path::Path>) -> bool {
    let c = |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    c(a.as_ref()).starts_with(c(b.as_ref()))
}

#[test]
fn new_worktrees_go_to_the_configured_root_and_old_ones_stay_usable() {
    let f = fixture("wtdir-move");
    let e = &f.engine;
    // Created under the default location, before the setting exists.
    let old = e.create_worktree("demo", "coder", "old", None).unwrap();
    let old_gone = e.create_worktree("demo", "coder", "gone", None).unwrap();
    let old_path = PathBuf::from(&old.path);
    assert!(under(&old_path, f.root.join("data")), "{}", old.path);

    let root = f.root.join("d-drive").join("wts");
    let v = e.validate_worktrees_dir("demo", &root.display().to_string()).unwrap();
    e.projects().update("demo", |p| p.worktrees_dir = v).unwrap();

    let new = e.create_worktree("demo", "coder", "new", None).unwrap();
    let new_path = PathBuf::from(&new.path);
    assert!(under(&new_path, root.join("demo").join("coder")) && new_path.join("a.txt").is_file(), "{}", new.path);
    assert_eq!(e.list_worktrees("demo", None).unwrap().len(), 3);

    // The old worktree still resolves to its stored path: work in it, merge it.
    commit(&old_path, "feature.txt", "f\n", "old work");
    assert!(e.list_worktrees("demo", Some("coder")).unwrap().iter().any(|w| w.id == "coder/old" && w.path == old.path));
    let env = forge_engine::worktrees::run_env(&e.projects().get("demo").unwrap(), &e.projects().worktree("demo", &old.id).unwrap()).unwrap();
    assert!(env.iter().any(|(k, v)| k == "FORGE_WORKTREE_PATH" && v == &old.path), "{env:?}");
    let rep = e.merge_worktree("demo", &old.id, false).unwrap();
    assert!(rep.removed.directory && !old_path.exists());
    assert!(f.repo.join("feature.txt").is_file());

    // Housekeeping (vanished directory of an old-location worktree, plus a live new one).
    std::fs::remove_dir_all(&old_gone.path).unwrap();
    let hk = e.worktree_housekeeping("demo").unwrap();
    assert_eq!(hk.dropped_worktrees, vec!["coder/gone".to_string()], "{hk:?}");
    assert!(new_path.is_dir() && e.projects().worktree("demo", &new.id).is_some());

    // Removing the new one deletes exactly its folder; the configured root itself stays.
    let rem = e.remove_worktree("demo", &new.id, true, true).unwrap();
    assert!(rem.directory && !new_path.exists() && root.is_dir());

    // Clearing the setting goes back to the default location; an existing one is unaffected.
    let keep = e.create_worktree("demo", "coder", "keep", None).unwrap();
    e.projects().update("demo", |p| p.worktrees_dir = None).unwrap();
    let dflt = e.create_worktree("demo", "coder", "dflt", None).unwrap();
    assert!(under(&dflt.path, f.root.join("data")), "{}", dflt.path);
    assert!(under(&keep.path, &root), "{}", keep.path);
    assert!(e.remove_worktree("demo", &keep.id, true, true).unwrap().directory);
}

#[tokio::test]
async fn a_new_worktree_gets_its_build_folder_seeded_from_the_template() {
    use forge_engine::projects::{ProjectPatch, WorktreeSeed};
    let f = fixture("seed");
    let e = &f.engine;
    let template = f.root.join("template");
    fill(&template, 3000);
    let tdir = |slug: &str| f.root.join("targets").join(format!("t-{slug}"));
    let to_tpl = format!("{}/targets/t-{{{{ worktree.slug }}}}", f.root.display());
    let seed = |from: &Path, to: &str| WorktreeSeed { from: from.display().to_string(), to: to.to_string() };

    // Validated at PATCH time: an empty `to` needs CARGO_TARGET_DIR; a destination without the slug is refused.
    let bad = |s: WorktreeSeed| e.patch_project("demo", ProjectPatch { worktree_seed: Some(vec![s]), ..Default::default() }, false);
    assert!(bad(seed(&template, "")).is_err());
    assert!(bad(seed(&template, &format!("{}/shared", f.root.display()))).is_err());
    assert!(bad(seed(Path::new("relative"), &to_tpl)).is_err());
    let ok = ProjectPatch {
        worktree_env: Some([("CARGO_TARGET_DIR".to_string(), to_tpl.clone())].into_iter().collect()),
        worktree_seed: Some(vec![seed(&template, ""), seed(&f.root.join("missing"), &format!("{}/targets/m-{{{{ worktree.slug }}}}", f.root.display()))]),
        ..Default::default()
    };
    e.patch_project("demo", ok, false).unwrap();

    let wt = e.create_worktree("demo", "coder", "feat", None).unwrap();
    forge_engine::worktree_seed::wait(Path::new(&wt.path)).await;
    assert_eq!(std::fs::read(tdir("coder-feat").join("debug").join("big.bin")).unwrap().len(), 3000);
    assert!(template.join("debug").join("big.bin").is_file(), "the template stays");
    assert!(!f.root.join("targets").join("m-coder-feat").exists(), "a missing source is skipped");
    // Removing the worktree deletes the seeded folder like any build folder.
    let rem = e.remove_worktree("demo", &wt.id, true, true).unwrap();
    assert_eq!(rem.freed_bytes, 3000, "{rem:?}");

    // Seeding off: the next worktree starts cold.
    e.patch_project("demo", ProjectPatch { worktree_seed: Some(vec![]), ..Default::default() }, false).unwrap();
    let wt2 = e.create_worktree("demo", "coder", "two", None).unwrap();
    forge_engine::worktree_seed::wait(Path::new(&wt2.path)).await;
    assert!(!tdir("coder-two").exists());
}

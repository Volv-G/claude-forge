use super::git as rgit;
use super::*;
use crate::git::{ok as git_ok, QUICK};
use crate::types::review::{PolicySource, ResolvedPolicy, ReviewPolicy};

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("forge-reviews-{name}-{:08x}", rand::random::<u32>()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn store(dir: &Path) -> (Arc<ReviewStore>, Arc<ProjectStore>) {
    let projects = Arc::new(ProjectStore::open(dir).unwrap());
    if projects.get("demo").is_none() {
        projects.create("Demo", None, dir, None).unwrap();
    }
    (ReviewStore::new(projects.clone(), dir), projects)
}

fn new_review(run: &str, exec: &str) -> NewReview {
    NewReview {
        project: Some("demo".into()),
        run_id: run.into(),
        exec_id: exec.into(),
        root_run: run.into(),
        backlog_item: None,
        title: "Fix the parser\nsecond line".into(),
        summary: "summary".into(),
        subject: Subject::Document { workspace: "w".into(), path: None, snapshot: String::new() },
        policy: ResolvedPolicy { policy: ReviewPolicy::Always, source: PolicySource::Project },
        feedback_open: true,
        merges: false,
    }
}

#[test]
fn reviews_round_trip_last_line_wins_and_rounds_count_per_step() {
    let dir = temp("store");
    let (s, projects) = store(&dir);
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen2 = seen.clone();
    s.add_observer(Arc::new(move |r| seen2.lock().unwrap().push(format!("{}:{}", r.id, r.status.as_str()))));
    let r1 = s.create(new_review("run1", "human#1"));
    let r2 = s.create(new_review("run1", "human#2"));
    let other = s.create(new_review("run1", "design#1"));
    assert_eq!((r1.id.as_str(), r1.round, r1.title.as_str()), ("R1", 1, "Fix the parser"));
    assert_eq!((r2.id.as_str(), r2.round), ("R2", 2));
    assert_eq!((other.id.as_str(), other.round), ("R3", 1));
    let scope = r1.scope();
    assert_eq!(scope, "demo");
    s.set_decision(&scope, "R1", ReviewStatus::ChangesRequested, Some(" fix X ".into()), "alice", "web").unwrap();
    // Only open reviews can be decided.
    let err = s.set_decision(&scope, "R1", ReviewStatus::Approved, None, "alice", "web").unwrap_err();
    assert!(matches!(err, ReviewError::Conflict { code: "not_open", .. }), "{err:?}");
    assert_eq!(seen.lock().unwrap().clone(), ["R1:open", "R2:open", "R3:open", "R1:changes_requested"]);
    // A fresh store reads the same state from the file.
    let again = ReviewStore::new(projects, &dir);
    let r1 = again.get(&scope, "R1").unwrap();
    assert_eq!((r1.status, r1.message.as_deref(), r1.decided_via.as_deref()), (ReviewStatus::ChangesRequested, Some("fix X"), Some("web")));
    assert_eq!(again.list(&scope).len(), 3);
    // Lookup by step, in any status; the rounds of a step.
    assert_eq!(again.find_for_exec(&scope, "run1", "human#1").unwrap().id, "R1");
    assert!(again.find_for_exec(&scope, "run1", "human#9").is_none());
    let rounds: Vec<String> = again.rounds(&scope, &r1).into_iter().map(|r| r.id).collect();
    assert_eq!(rounds, ["R1", "R2"]);
    // Runs without a project have their own scope and numbering.
    let mut n = new_review("solo", "human#1");
    n.project = None;
    let solo = again.create(n);
    assert_eq!((solo.id.as_str(), solo.scope().as_str()), ("R1", "run:solo"));
    assert!(dir.join("runs").join("solo").join("reviews.jsonl").is_file());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn comments_are_the_authors_and_only_on_open_reviews() {
    let dir = temp("comments");
    let (s, _) = store(&dir);
    let r = s.create(new_review("run1", "human#1"));
    let scope = r.scope();
    let c = |path: &str, line: u32, body: &str| NewComment { path: path.into(), line, side: Side::Head, body: body.into() };
    assert!(s.add_comment(&scope, "R1", c("", 1, "x"), "bob").is_err());
    assert!(s.add_comment(&scope, "R1", c("a.rs", 0, "x"), "bob").is_err());
    assert!(s.add_comment(&scope, "R1", c("a.rs", 1, "  "), "bob").is_err());
    let c1 = s.add_comment(&scope, "R1", c("src\\a.rs", 3, "why?"), "bob").unwrap();
    assert_eq!((c1.id.as_str(), c1.path.as_str(), c1.round), ("C1", "src/a.rs", 1));
    assert!(matches!(s.edit_comment(&scope, "R1", "C1", "mine", "eve"), Err(ReviewError::Forbidden(_))));
    assert_eq!(s.edit_comment(&scope, "R1", "C1", "why not?", "bob").unwrap().body, "why not?");
    let c2 = s.add_comment(&scope, "R1", c("b.rs", 1, "nit"), "bob").unwrap();
    s.delete_comment(&scope, "R1", &c2.id, "bob").unwrap();
    assert_eq!(s.get(&scope, "R1").unwrap().comments.len(), 1);
    s.set_decision(&scope, "R1", ReviewStatus::Approved, None, "bob", "web").unwrap();
    assert!(matches!(s.add_comment(&scope, "R1", c("a.rs", 1, "late"), "bob"), Err(ReviewError::Conflict { .. })));
    // Snapshots.
    let name = s.write_snapshot(&scope, "R1", "# Design\n").unwrap();
    assert_eq!(name, "R1.md");
    assert_eq!(s.read_snapshot(&scope, "R1").unwrap(), "# Design\n");
    assert!(s.read_snapshot(&scope, "R9").is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn instance_id_is_stable() {
    let dir = temp("instance");
    let a = instance_id(&dir);
    assert_eq!(a.len(), 32);
    assert_eq!(instance_id(&dir), a);
    let _ = std::fs::remove_dir_all(&dir);
}

fn git(dir: &Path, args: &[&str]) -> String {
    git_ok(dir, args, QUICK).unwrap_or_else(|e| panic!("git {args:?}: {e:#}")).stdout.trim().to_string()
}

fn repo(name: &str) -> PathBuf {
    let dir = temp(name);
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "user.email", "t@example.com"]);
    git(&dir, &["config", "user.name", "T"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    dir
}

fn write(dir: &Path, path: &str, text: impl AsRef<[u8]>) {
    let p = dir.join(path);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

#[test]
fn files_content_and_patch_of_a_change() {
    let dir = repo("git");
    write(&dir, "mod.txt", "one\ntwo\n");
    write(&dir, "gone.txt", "bye\n");
    write(&dir, "old.txt", "a\nb\nc\nd\ne\nf\n");
    write(&dir, "bin.dat", b"\x00\x01\x02");
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "base"]);
    let base = rgit::base_commit(&dir, None, None).unwrap();
    write(&dir, "mod.txt", "one\nTWO\nthree\n");
    std::fs::remove_file(dir.join("gone.txt")).unwrap();
    git(&dir, &["mv", "old.txt", "new.txt"]);
    write(&dir, "bin.dat", b"\x00\x09");
    write(&dir, "fresh.txt", "new\nfile");
    let files = rgit::files(&dir, &base).unwrap();
    let by = |p: &str| files.iter().find(|f| f.path == p).unwrap_or_else(|| panic!("{p} in {files:?}")).clone();
    assert_eq!((by("mod.txt").status.as_str(), by("mod.txt").additions, by("mod.txt").deletions), ("M", 2, 1));
    assert_eq!(by("gone.txt").status, "D");
    let renamed = by("new.txt");
    assert_eq!((renamed.status.as_str(), renamed.old_path.as_deref()), ("R", Some("old.txt")));
    assert!(by("bin.dat").binary);
    assert_eq!((by("fresh.txt").status.as_str(), by("fresh.txt").additions), ("A", 2));
    // Content per side.
    assert_eq!(rgit::content(&dir, &base, &files, "mod.txt", Side::Base).unwrap(), "one\ntwo\n");
    assert_eq!(rgit::content(&dir, &base, &files, "mod.txt", Side::Head).unwrap(), "one\nTWO\nthree\n");
    assert_eq!(rgit::content(&dir, &base, &files, "gone.txt", Side::Head).unwrap(), "");
    assert_eq!(rgit::content(&dir, &base, &files, "fresh.txt", Side::Base).unwrap(), "");
    assert_eq!(rgit::content(&dir, &base, &files, "old.txt", Side::Base).unwrap(), "a\nb\nc\nd\ne\nf\n");
    assert!(matches!(rgit::content(&dir, &base, &files, "bin.dat", Side::Head), Err(ReviewError::Unsupported(_))));
    // Only changed files are served.
    write(&dir, "secret.txt", "x");
    git(&dir, &["add", "secret.txt"]);
    git(&dir, &["commit", "-q", "-m", "more"]);
    assert!(matches!(rgit::content(&dir, &base, &files, "secret.txt", Side::Head), Err(ReviewError::NotFound(_))));
    assert!(matches!(rgit::content(&dir, &base, &files, "../x", Side::Head), Err(ReviewError::NotFound(_))));
    let patch = rgit::patch(&dir, &base, &files).unwrap();
    assert!(patch.contains("+TWO"), "{patch}");
    assert!(patch.contains("+++ b/fresh.txt") && patch.contains("+new"), "{patch}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(windows)]
fn symlink_file(target: &Path, link: &Path) -> bool {
    std::os::windows::fs::symlink_file(target, link).is_ok()
}
#[cfg(windows)]
fn symlink_dir(target: &Path, link: &Path) -> bool {
    std::os::windows::fs::symlink_dir(target, link).is_ok()
}
#[cfg(unix)]
fn symlink_file(target: &Path, link: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}
#[cfg(unix)]
fn symlink_dir(target: &Path, link: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

#[test]
fn symlinks_are_link_text_and_nothing_outside_the_checkout_is_served() {
    let outside = temp("outside");
    write(&outside, "secret.txt", "top secret");
    let dir = repo("links");
    write(&dir, "a.txt", "a\n");
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "base"]);
    let base = rgit::base_commit(&dir, None, None).unwrap();
    if !symlink_file(&outside.join("secret.txt"), &dir.join("link.txt")) {
        eprintln!("skipped: cannot create symlinks here");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside);
        return;
    }
    let files = rgit::files(&dir, &base).unwrap();
    let link = files.iter().find(|f| f.path == "link.txt").expect("the untracked symlink is listed");
    assert!(link.symlink);
    let text = rgit::content(&dir, &base, &files, "link.txt", Side::Head).unwrap();
    assert!(!text.contains("top secret") && text.ends_with("secret.txt"), "{text}");
    // A path whose parent is a link out of the checkout resolves outside: 403.
    if symlink_dir(&outside, &dir.join("out")) {
        let fake = vec![ChangedFile { path: "out/secret.txt".into(), old_path: None, status: "A".into(), binary: false, additions: 1, deletions: 0, symlink: false }];
        assert!(matches!(rgit::content(&dir, &base, &fake, "out/secret.txt", Side::Head), Err(ReviewError::Forbidden(_))));
    }
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&outside);
}

#[test]
fn fingerprint_follows_edits_and_leaves_the_index_alone() {
    let dir = repo("tree");
    write(&dir, "a.txt", "a\n");
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "base"]);
    write(&dir, "a.txt", "changed\n");
    write(&dir, "new.txt", "n\n");
    let tmp = dir.join(".git").join("forge-tmp");
    let index = std::fs::read(dir.join(".git").join("index")).unwrap();
    let t1 = rgit::fingerprint(&dir, &tmp).unwrap();
    assert_eq!(t1.len(), 40);
    assert_eq!(rgit::fingerprint(&dir, &tmp).unwrap(), t1, "stable without edits");
    assert_eq!(std::fs::read(dir.join(".git").join("index")).unwrap(), index, "the real index is untouched");
    assert_eq!(git(&dir, &["status", "--porcelain"]).lines().count(), 2, "nothing got staged");
    assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 0, "the copy is deleted");
    write(&dir, "a.txt", "edited again\n");
    assert_ne!(rgit::fingerprint(&dir, &tmp).unwrap(), t1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn base_commit_keeps_a_committed_change_in_view_and_marks_the_checkout() {
    let dir = repo("base");
    write(&dir, "a.txt", "a\n");
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "base"]);
    // A main-workspace run records HEAD at start; its coder then commits.
    let run_base = rgit::head_commit(&dir).unwrap();
    write(&dir, "a.txt", "b\n");
    git(&dir, &["commit", "-q", "-am", "coder"]);
    let base = rgit::base_commit(&dir, None, Some(&run_base)).unwrap();
    assert_eq!(base, run_base);
    assert_eq!(rgit::files(&dir, &base).unwrap().len(), 1, "the diff is still the change");
    // A worktree: merge-base with its base branch.
    let wt = dir.with_extension("wt");
    git(&dir, &["worktree", "add", "-q", "-b", "feat", &wt.display().to_string(), "main"]);
    write(&wt, "w.txt", "w\n");
    git(&wt, &["add", "-A"]);
    git(&wt, &["commit", "-q", "-m", "feat"]);
    assert_eq!(rgit::base_commit(&wt, Some("main"), None).unwrap(), git(&dir, &["rev-parse", "main"]));
    // The marker goes into the checkout's own git directory.
    rgit::mark_checkout(&wt, "inst-1").unwrap();
    let gd = rgit::git_dir(&wt).unwrap();
    assert!(gd.ends_with(Path::new("worktrees").join(wt.file_name().unwrap())), "{}", gd.display());
    assert_eq!(std::fs::read_to_string(gd.join(rgit::MARKER_FILE)).unwrap(), "inst-1");
    rgit::mark_checkout(&dir, "inst-1").unwrap();
    assert!(dir.join(".git").join(rgit::MARKER_FILE).is_file());
    git(&dir, &["worktree", "remove", "--force", &wt.display().to_string()]);
    let _ = std::fs::remove_dir_all(&wt);
    let _ = std::fs::remove_dir_all(&dir);
}

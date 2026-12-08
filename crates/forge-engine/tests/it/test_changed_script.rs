//! `scripts/test-changed.sh`: which tests it selects for a change, checked with `--dry-run` on a small fixture
//! repository (a cargo workspace `a` <- `b` (depends on a), `c` (independent), plus `ui/`). Needs bash, git, cargo and
//! perl on the PATH (Git Bash on Windows).

use std::path::{Path, PathBuf};
use std::process::Command;

/// A unique folder of this test's own, removed on drop.
struct Repo(PathBuf);

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0); // our own unique folder
    }
}

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn fixture(tag: &str) -> Repo {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = Repo(std::env::temp_dir().join(format!(
        "forge-test-changed-{tag}-{}-{nanos}",
        std::process::id()
    )));
    let r = &root.0;
    write(
        r,
        "Cargo.toml",
        "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n",
    );
    for (name, dep) in [("a", ""), ("b", "a = { path = \"../a\" }\n"), ("c", "")] {
        write(r, &format!("crates/{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{dep}"));
        write(r, &format!("crates/{name}/src/lib.rs"), "pub fn f() {}\n");
    }
    write(
        r,
        "ui/package.json",
        "{\"scripts\": {\"test\": \"echo ok\"}}\n",
    );
    write(r, "ui/src/app.ts", "export {};\n");
    write(r, "docs/readme.md", "docs\n");
    git(r, &["init", "-q", "-b", "main"]);
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    git(r, &["checkout", "-q", "-b", "work"]);
    root
}

/// Git Bash on Windows (`bash` on the PATH may be WSL), `bash` elsewhere.
fn bash() -> String {
    if cfg!(windows) {
        for c in [r"C:\Program Files\Git\bin\bash.exe", r"C:\Program Files (x86)\Git\bin\bash.exe"] {
            if Path::new(c).is_file() {
                return c.to_string();
            }
        }
    }
    "bash".into()
}

/// The script's output (stdout) and exit code for a dry run in `repo`.
fn dry_run(repo: &Repo, base: Option<&str>) -> (String, i32) {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/test-changed.sh");
    let mut cmd = Command::new(bash());
    cmd.current_dir(&repo.0)
        .arg(script.to_string_lossy().replace(char::from(92), "/"))
        .arg("--dry-run")
        .env_remove("FORGE_BASE")
        .env_remove("FORGE_TEST_CHANGED_DRY");
    if let Some(b) = base {
        cmd.env("FORGE_BASE", b);
    }
    let out = cmd.output().expect("bash");
    (
        String::from_utf8_lossy(&out.stdout).replace('\r', ""),
        out.status.code().unwrap_or(-1),
    )
}

#[test]
fn a_changed_crate_selects_itself_and_its_dependents() {
    let repo = fixture("dependents");
    write(
        &repo.0,
        "crates/a/src/lib.rs",
        "pub fn f() { /* edited, uncommitted */ }\n",
    );
    let (out, code) = dry_run(&repo, None);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("would run: cargo test -p a -p b\n"), "{out}");
    assert!(!out.contains("-p c") && !out.contains("npm test)"), "{out}");
    assert!(out.contains("ui: skipped"), "{out}");
}

#[test]
fn a_leaf_crate_and_ui_changes_count_committed_and_untracked_files() {
    let repo = fixture("leaf");
    write(
        &repo.0,
        "crates/c/src/lib.rs",
        "pub fn f() { /* committed */ }\n",
    );
    git(&repo.0, &["commit", "-q", "-am", "edit c"]);
    write(&repo.0, "ui/src/new.ts", "export {};\n"); // untracked
    let (out, code) = dry_run(&repo, None);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("would run: cargo test -p c\n"), "{out}");
    assert!(out.contains("would run: (cd ui && npm test)"), "{out}");
}

#[test]
fn documentation_only_changes_run_nothing() {
    let repo = fixture("docs");
    write(&repo.0, "docs/readme.md", "more docs\n");
    let (out, code) = dry_run(&repo, None);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("nothing to test"), "{out}");
}

#[test]
fn shared_files_and_failed_detection_fall_back_to_the_whole_workspace() {
    let repo = fixture("full");
    write(&repo.0, "Cargo.lock", "# changed\n");
    let (out, _) = dry_run(&repo, None);
    assert!(
        out.contains("would run: cargo test --workspace\n") && out.contains("Cargo.lock changed"),
        "{out}"
    );

    let repo = fixture("manifest");
    write(&repo.0, "crates/b/Cargo.toml", "[package]\nname = \"b\"\nversion = \"0.2.0\"\nedition = \"2021\"\n\n[dependencies]\na = { path = \"../a\" }\n");
    let (out, _) = dry_run(&repo, None);
    assert!(out.contains("would run: cargo test --workspace\n"), "{out}");

    // An unknown base branch: no merge-base, so everything runs (ui included).
    let repo = fixture("nobase");
    let (out, _) = dry_run(&repo, Some("nope"));
    assert!(
        out.contains("would run: cargo test --workspace\n")
            && out.contains("would run: (cd ui && npm test)"),
        "{out}"
    );
    assert!(out.contains("no merge-base with `nope`"), "{out}");
}

#[test]
fn forge_base_names_the_base_branch() {
    let repo = fixture("base");
    git(&repo.0, &["branch", "release"]); // same commit as main
    write(
        &repo.0,
        "crates/c/src/lib.rs",
        "pub fn f() { /* edited */ }\n",
    );
    git(&repo.0, &["commit", "-q", "-am", "edit c"]);
    git(&repo.0, &["checkout", "-q", "release"]);
    git(&repo.0, &["merge", "-q", "--ff-only", "work"]);
    git(&repo.0, &["checkout", "-q", "-b", "next"]);
    write(
        &repo.0,
        "crates/a/src/lib.rs",
        "pub fn f() { /* edited */ }\n",
    );
    // Against main both edits count, against release only the uncommitted one.
    let (out, _) = dry_run(&repo, Some("main"));
    assert!(
        out.contains("would run: cargo test -p a -p b -p c\n"),
        "{out}"
    );
    let (out, _) = dry_run(&repo, Some("release"));
    assert!(out.contains("would run: cargo test -p a -p b\n"), "{out}");
}

/// The dry-run output of `scripts/build-changed.sh` in `repo`.
fn build_dry_run(repo: &Repo) -> (String, i32) {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/build-changed.sh");
    let out = Command::new(bash())
        .current_dir(&repo.0)
        .arg(script.to_string_lossy().replace(char::from(92), "/"))
        .arg("--dry-run")
        .env_remove("FORGE_BASE")
        .env_remove("FORGE_BUILD_CHANGED_DRY")
        .output()
        .expect("bash");
    (
        String::from_utf8_lossy(&out.stdout).replace('\r', ""),
        out.status.code().unwrap_or(-1),
    )
}

#[test]
fn build_changed_builds_the_ui_only_when_it_has_to() {
    let repo = fixture("build-ui");
    // ui/dist is missing: build it.
    let (out, code) = build_dry_run(&repo);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("would run: cargo build --workspace --tests"),
        "{out}"
    );
    assert!(
        out.contains("ui/dist is missing") && out.contains("npm install && npm run build"),
        "{out}"
    );

    // Built (ignored output) and only Rust changed: skip the UI.
    write(&repo.0, "ui/dist/index.html", "<html>");
    write(&repo.0, "crates/a/src/lib.rs", "pub fn f() { /* edited */ }\n");
    let (out, code) = build_dry_run(&repo);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("ui: skipped") && !out.contains("would run (in ui/)"),
        "{out}"
    );

    // A file under ui/ changed (untracked counts): build it.
    write(&repo.0, "ui/src/new.ts", "export {};\n");
    let (out, _) = build_dry_run(&repo);
    assert!(
        out.contains("1 file(s) under ui/ changed") && out.contains("would run (in ui/)"),
        "{out}"
    );
}

#[test]
fn build_changed_ignores_build_output_under_ui() {
    let repo = fixture("build-ui-dist");
    write(&repo.0, "ui/dist/index.html", "<html>");
    write(&repo.0, "ui/dist/assets/a.js", "x");
    let (out, _) = build_dry_run(&repo);
    assert!(out.contains("ui: skipped"), "{out}");
}

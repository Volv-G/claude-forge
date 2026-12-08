use super::*;
use crate::projects::WorktreeSeed;
use serde_json::json;

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "forge-seed-{tag}-{}-{}",
        std::process::id(),
        rand::random::<u32>()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn source(root: &Path) -> PathBuf {
    let src = root.join("template");
    std::fs::create_dir_all(src.join("debug").join("deps")).unwrap();
    std::fs::write(
        src.join("debug").join("deps").join("a.rlib"),
        vec![7u8; 1000],
    )
    .unwrap();
    std::fs::write(src.join("CACHEDIR.TAG"), "x").unwrap();
    src
}

fn project(root: &Path, seeds: Vec<WorktreeSeed>, target: Option<&str>) -> Project {
    let mut p: Project = serde_json::from_value(json!({"id": "demo", "name": "Demo", "workspace": root.join("ws").display().to_string(), "created_at": "2026-01-01T00:00:00Z"})).unwrap();
    p.worktree_seed = seeds;
    if let Some(t) = target {
        p.worktree_env.insert("CARGO_TARGET_DIR".into(), t.into());
    }
    p
}

fn wt(root: &Path) -> Worktree {
    Worktree {
        worker: "coder".into(),
        name: "feat".into(),
        branch: "coder/feat".into(),
        base: "main".into(),
        path: root
            .join("data")
            .join("worktrees")
            .join("coder")
            .join("feat")
            .display()
            .to_string(),
        created_at: chrono::Utc::now(),
    }
}

const LONG: Duration = Duration::from_secs(60);

#[test]
fn copies_the_template_and_keeps_its_layout() {
    let root = tmp("copy");
    let (src, dst) = (source(&root), root.join("target-coder-feat"));
    assert_eq!(
        seed_one(&src, &dst, MAX_BYTES, LONG),
        Ok(Seeded::Copied(1001))
    );
    assert_eq!(
        std::fs::read(dst.join("debug").join("deps").join("a.rlib"))
            .unwrap()
            .len(),
        1000
    );
    assert!(dst.join("CACHEDIR.TAG").is_file());
    // The template is untouched.
    assert!(src.join("CACHEDIR.TAG").is_file());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn skips_missing_sources_filled_destinations_and_big_sources() {
    let root = tmp("skip");
    let src = source(&root);
    assert_eq!(
        seed_one(&root.join("nope"), &root.join("d1"), MAX_BYTES, LONG),
        Ok(Seeded::Skipped("the source folder is missing"))
    );
    assert!(!root.join("d1").exists());

    let full = root.join("d2");
    std::fs::create_dir_all(&full).unwrap();
    std::fs::write(full.join("mine.txt"), "keep").unwrap();
    assert_eq!(
        seed_one(&src, &full, MAX_BYTES, LONG),
        Ok(Seeded::Skipped("the destination already has content"))
    );
    assert_eq!(
        std::fs::read_to_string(full.join("mine.txt")).unwrap(),
        "keep"
    );
    assert!(!full.join("CACHEDIR.TAG").exists());

    assert_eq!(
        seed_one(&src, &root.join("d3"), 500, LONG),
        Ok(Seeded::Skipped("the source is larger than the size cap"))
    );
    assert!(!root.join("d3").exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn plan_renders_templates_and_refuses_unsafe_destinations() {
    let root = tmp("plan");
    let prot = crate::worktree_cleanup::protected_paths(&root.join("data"), &root.join("ws"));
    let from = root.join("template").display().to_string();
    let tpl = format!(
        "{}/target-{{{{ worktree.slug }}}}",
        root.join("builds").display()
    );
    let w = wt(&root);

    // An explicit `to`, and an empty one that stands for CARGO_TARGET_DIR.
    let p = project(
        &root,
        vec![WorktreeSeed {
            from: from.clone(),
            to: tpl.clone(),
        }],
        None,
    );
    let jobs = plan(&p, &w, &prot);
    assert_eq!(jobs.len(), 1);
    assert!(jobs[0].1.ends_with("target-coder-feat"), "{:?}", jobs[0].1);
    let p = project(
        &root,
        vec![WorktreeSeed {
            from: from.clone(),
            to: String::new(),
        }],
        Some(&tpl),
    );
    assert_eq!(plan(&p, &w, &prot), jobs);
    // Empty `to` without CARGO_TARGET_DIR: nothing to do.
    let p = project(
        &root,
        vec![WorktreeSeed {
            from: from.clone(),
            to: String::new(),
        }],
        None,
    );
    assert!(plan(&p, &w, &prot).is_empty());
    // A destination without the slug (shared by all worktrees) or inside the worktree is refused.
    let shared = root.join("builds").join("shared").display().to_string();
    let p = project(
        &root,
        vec![WorktreeSeed {
            from: from.clone(),
            to: shared,
        }],
        None,
    );
    assert!(plan(&p, &w, &prot).is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn validate_checks_the_entries() {
    let root = tmp("validate");
    let prot = crate::worktree_cleanup::protected_paths(&root.join("data"), &root.join("ws"));
    let sample = root.join("data").join("worktrees").join("wk9").join("nm9");
    let from = root.join("template").display().to_string();
    let to = format!(
        "{}/target-{{{{ worktree.slug }}}}",
        root.join("builds").display()
    );
    let ok = |s: Vec<WorktreeSeed>, t: bool| validate(&s, t, &prot, &sample);
    assert!(ok(
        vec![WorktreeSeed {
            from: from.clone(),
            to: to.clone()
        }],
        false
    )
    .is_ok());
    assert!(ok(
        vec![WorktreeSeed {
            from: from.clone(),
            to: String::new()
        }],
        true
    )
    .is_ok());
    assert!(ok(
        vec![WorktreeSeed {
            from: from.clone(),
            to: String::new()
        }],
        false
    )
    .unwrap_err()
    .contains("CARGO_TARGET_DIR"));
    assert!(ok(
        vec![WorktreeSeed {
            from: "relative/dir".into(),
            to: to.clone()
        }],
        false
    )
    .unwrap_err()
    .contains("absolute"));
    assert!(ok(
        vec![WorktreeSeed {
            from: from.clone(),
            to: "relative".into()
        }],
        false
    )
    .is_err());
    assert!(ok(
        vec![WorktreeSeed {
            from: from.clone(),
            to: "{{ ".into()
        }],
        false
    )
    .is_err());
    assert!(ok(vec![WorktreeSeed { from, to }; MAX_ENTRIES + 1], false)
        .unwrap_err()
        .contains("at most"));
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn spawn_copies_in_the_background_and_wait_returns_when_done() {
    let root = tmp("spawn");
    let (src, dst) = (source(&root), root.join("target-coder-feat"));
    let wt_path = root.join("wt").display().to_string();
    spawn_with(
        &wt_path,
        vec![
            (src.clone(), dst.clone()),
            (root.join("missing"), root.join("other")),
        ],
        MAX_BYTES,
        LONG,
    );
    tokio::time::timeout(Duration::from_secs(60), wait(Path::new(&wt_path)))
        .await
        .unwrap();
    assert!(!pending(&wt_path));
    assert!(dst.join("CACHEDIR.TAG").is_file());
    assert!(!root.join("other").exists());
    // Nothing pending: returns at once.
    wait(Path::new(&wt_path)).await;
    let _ = std::fs::remove_dir_all(&root);
}

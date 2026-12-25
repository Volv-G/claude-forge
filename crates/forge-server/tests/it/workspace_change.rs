//! `PUT /api/projects/{id}/workspace`: validation, the confirmations, the reset of sessions and the roles.

use crate::common::*;
use axum::http::StatusCode;
use forge_engine::projects::{WorkerDefaults, WorkerInstance};
use forge_server::auth::Role;
use forge_server::ServerOptions;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let o = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git");
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
}

fn repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.name", "T"]);
    git(dir, &["config", "user.email", "t@example.com"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    std::fs::write(dir.join("a.txt"), "1\n").unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "first"]);
}

/// A folder next to (not inside) the test's data dir; removed first, and by the test at its end.
fn folder(c: &Ctx, name: &str) -> PathBuf {
    let d = c.data.with_file_name(format!(
        "{}-{name}",
        c.data.file_name().unwrap().to_string_lossy()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn ctx(tag: &str) -> (Ctx, String, String) {
    let opts = ServerOptions {
        require_auth: true,
        ..Default::default()
    };
    let c = setup(
        tag,
        &[("alice", Role::Admin), ("olga", Role::Operator)],
        opts,
    );
    (
        c,
        basic("alice", "alice-password"),
        basic("olga", "olga-password"),
    )
}

async fn put(c: &Ctx, who: &str, id: &str, body: Value) -> crate::common::Resp {
    call(
        &c.app,
        "PUT",
        &format!("/api/projects/{id}/workspace"),
        &[("authorization", who)],
        Some(body),
    )
    .await
}

fn ws(c: &Ctx, id: &str) -> String {
    c.engine.projects().get(id).unwrap().workspace
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_folders_are_refused() {
    let (c, admin, _) = ctx("wsc-invalid");
    let old = folder(&c, "old");
    c.engine.projects().create("App", None, &old, None).unwrap();
    let file = old.join("a-file.txt");
    std::fs::write(&file, "x").unwrap();
    let root = if cfg!(windows) {
        "C:\\".to_string()
    } else {
        "/".to_string()
    };
    let inside_data = c.data.join("projects");
    let cases: Vec<(String, &str)> = vec![
        ("relative/path".into(), "not an absolute"),
        (
            folder(&c, "gone").join("missing").display().to_string(),
            "does not exist",
        ),
        (file.display().to_string(), "not a folder"),
        (root, "root"),
        (c.data.display().to_string(), "data folder"),
        (inside_data.display().to_string(), "data folder"),
    ];
    std::fs::create_dir_all(&inside_data).unwrap();
    for (path, why) in cases {
        let r = put(&c, &admin, "app", json!({"workspace": path})).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{path}: {:?}", r.body);
        assert!(
            r.body["error"].as_str().unwrap().contains(why),
            "{path}: {:?}",
            r.body
        );
    }
    let missing = put(&c, &admin, "app", json!({})).await;
    assert_eq!(missing.status, StatusCode::BAD_REQUEST);
    let same = put(
        &c,
        &admin,
        "app",
        json!({"workspace": old.display().to_string()}),
    )
    .await;
    assert_eq!(same.status, StatusCode::BAD_REQUEST);
    assert!(
        same.body["error"].as_str().unwrap().contains("already"),
        "{:?}",
        same.body
    );
    let _ = std::fs::remove_dir_all(&old);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dotdot_is_resolved_and_another_projects_folder_needs_confirmation() {
    let (c, admin, _) = ctx("wsc-shared");
    let (a, b) = (folder(&c, "a"), folder(&c, "b"));
    c.engine.projects().create("App", None, &a, None).unwrap();
    c.engine.projects().create("Other", None, &b, None).unwrap();
    let via_dots = format!(
        "{}/../{}",
        a.display(),
        b.file_name().unwrap().to_string_lossy()
    );
    let r = put(
        &c,
        &admin,
        "app",
        json!({"workspace": via_dots, "dry_run": true}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let shown = r.body["plan"]["workspace"].as_str().unwrap().to_string();
    assert!(!shown.contains(".."), "{shown}");
    assert_eq!(r.body["plan"]["shared_with"].as_array().unwrap().len(), 1);
    assert_eq!(r.body["applied"], json!(false));
    let r = put(&c, &admin, "app", json!({"workspace": via_dots})).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{:?}", r.body);
    assert_eq!(r.body["code"], json!("shared"));
    let r = put(
        &c,
        &admin,
        "app",
        json!({"workspace": via_dots, "allow_shared": true}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(ws(&c, "app"), shown);
    let _ = (std::fs::remove_dir_all(&a), std::fs::remove_dir_all(&b));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn active_runs_refuse_the_change() {
    let (c, admin, _) = ctx("wsc-runs");
    let (a, b) = (folder(&c, "a"), folder(&c, "b"));
    c.engine.projects().create("App", None, &a, None).unwrap();
    let old = ws(&c, "app");
    let yaml = "name: slow\nnodes:\n  t: { task: { shell: bash, script: 'sleep 30' } }\n";
    let run = c
        .engine
        .start_run(forge_engine::StartRunRequest {
            yaml: Some(yaml.into()),
            project: Some("app".into()),
            ..Default::default()
        })
        .unwrap();
    let r = put(
        &c,
        &admin,
        "app",
        json!({"workspace": b.display().to_string()}),
    )
    .await;
    let _ = c.engine.cancel_run(&run.id, "test");
    assert_eq!(r.status, StatusCode::CONFLICT, "{:?}", r.body);
    assert!(
        r.body["error"].as_str().unwrap().contains("active runs"),
        "{:?}",
        r.body
    );
    assert_eq!(ws(&c, "app"), old);
    let _ = (std::fs::remove_dir_all(&a), std::fs::remove_dir_all(&b));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktrees_must_be_confirmed_and_are_removed() {
    let (c, admin, _) = ctx("wsc-wt");
    let (a, b) = (folder(&c, "a"), folder(&c, "b"));
    repo(&a);
    repo(&b);
    c.engine.projects().create("App", None, &a, None).unwrap();
    c.engine
        .projects()
        .define_worker(
            "app",
            WorkerDefaults {
                role: "r".into(),
                ..Default::default()
            },
            "coder",
        )
        .unwrap();
    let r = call(
        &c.app,
        "POST",
        "/api/projects/app/worktrees",
        &[("authorization", &admin)],
        Some(json!({"worker": "coder", "name": "feat"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    let old = ws(&c, "app");
    let r = put(
        &c,
        &admin,
        "app",
        json!({"workspace": b.display().to_string()}),
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{:?}", r.body);
    assert_eq!(r.body["code"], json!("worktrees"));
    assert_eq!(r.body["plan"]["worktrees"][0]["id"], json!("coder/feat"));
    assert_eq!(ws(&c, "app"), old);
    let r = put(
        &c,
        &admin,
        "app",
        json!({"workspace": b.display().to_string(), "abandon_worktrees": true}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let p = c.engine.projects().get("app").unwrap();
    assert!(p.worktrees.is_empty());
    assert_ne!(p.workspace, old);
    let _ = (std::fs::remove_dir_all(&a), std::fs::remove_dir_all(&b));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn success_resets_sessions_and_warns_when_not_git() {
    let (c, admin, _) = ctx("wsc-ok");
    let (a, b) = (folder(&c, "a"), folder(&c, "b"));
    repo(&a);
    c.engine.projects().create("App", None, &a, None).unwrap();
    c.engine
        .projects()
        .define_worker(
            "app",
            WorkerDefaults {
                role: "r".into(),
                ..Default::default()
            },
            "coder",
        )
        .unwrap();
    c.engine
        .projects()
        .update("app", |p| {
            let w = p.workers.get_mut("coder").unwrap();
            w.instances.insert(
                String::new(),
                WorkerInstance {
                    session_id: Some("s-1".into()),
                    ..Default::default()
                },
            );
            p.prime.session_id = Some("prime-1".into());
        })
        .unwrap();
    let r = put(
        &c,
        &admin,
        "app",
        json!({"workspace": b.display().to_string()}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["applied"], json!(true));
    let warnings = r.body["plan"]["warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().unwrap().contains("not a git repository")),
        "{warnings:?}"
    );
    let p = c.engine.projects().get("app").unwrap();
    assert_eq!(
        p.workspace,
        r.body["project"]["workspace"].as_str().unwrap()
    );
    assert_eq!(p.workspace, r.body["plan"]["workspace"].as_str().unwrap());
    assert!(p.workers["coder"]
        .instances
        .values()
        .all(|i| i.session_id.is_none()));
    assert!(p.prime.session_id.is_none());
    // The GET shows the new path.
    let g = call(
        &c.app,
        "GET",
        "/api/projects/app",
        &[("authorization", &admin)],
        None,
    )
    .await;
    assert_eq!(g.body["project"]["workspace"], json!(p.workspace));
    let _ = (std::fs::remove_dir_all(&a), std::fs::remove_dir_all(&b));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_different_repository_is_a_warning() {
    let (c, admin, _) = ctx("wsc-diff");
    let (a, b) = (folder(&c, "a"), folder(&c, "b"));
    repo(&a);
    repo(&b);
    c.engine.projects().create("App", None, &a, None).unwrap();
    let r = put(
        &c,
        &admin,
        "app",
        json!({"workspace": b.display().to_string(), "dry_run": true}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let warnings = r.body["plan"]["warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().unwrap().contains("different git repository")),
        "{warnings:?}"
    );
    let _ = (std::fs::remove_dir_all(&a), std::fs::remove_dir_all(&b));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn roles() {
    let (c, admin, operator) = ctx("wsc-roles");
    let (a, b) = (folder(&c, "a"), folder(&c, "b"));
    c.engine.projects().create("App", None, &a, None).unwrap();
    let body = json!({"workspace": b.display().to_string()});
    let anon = call(
        &c.app,
        "PUT",
        "/api/projects/app/workspace",
        &[],
        Some(body.clone()),
    )
    .await;
    assert_eq!(anon.status, StatusCode::UNAUTHORIZED);
    let r = put(&c, &operator, "app", body.clone()).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    let r = put(&c, &admin, "nope", body).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let _ = (std::fs::remove_dir_all(&a), std::fs::remove_dir_all(&b));
}

/// The first real use: a plain parent folder becomes the repository inside it. Every session of every place
/// and the rules that name the old folder go; new worktrees branch from the new repository's branch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_parent_folder_becomes_the_repository_inside_it() {
    let (c, admin, _) = ctx("wsc-parent");
    let parent = folder(&c, "parent");
    let inner = parent.join("Repo");
    repo(&inner);
    c.engine
        .projects()
        .create("App", None, &parent, None)
        .unwrap();
    c.engine
        .projects()
        .define_worker(
            "app",
            WorkerDefaults {
                role: "r".into(),
                ..Default::default()
            },
            "coder",
        )
        .unwrap();
    let old = ws(&c, "app");
    c.engine
        .projects()
        .update("app", |p| {
            let w = p.workers.get_mut("coder").unwrap();
            w.allowed_tools = vec![
                format!("Edit({}/**)", old.replace(std::path::MAIN_SEPARATOR, "/")),
                "Bash(git:*)".into(),
            ];
            w.disallowed_tools = vec![format!("Write({old}/secret)")];
            for place in ["", "coder/old-place"] {
                w.instances.insert(
                    place.into(),
                    WorkerInstance {
                        session_id: Some("s".into()),
                        cwd: Some(old.clone()),
                        ..Default::default()
                    },
                );
            }
            p.prime.session_id = Some("prime".into());
        })
        .unwrap();
    let r = put(
        &c,
        &admin,
        "app",
        json!({"workspace": inner.display().to_string()}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let p = c.engine.projects().get("app").unwrap();
    assert!(p.workers["coder"]
        .instances
        .values()
        .all(|i| i.session_id.is_none() && i.cwd.is_none()));
    assert_eq!(
        p.workers["coder"].allowed_tools,
        vec!["Bash(git:*)".to_string()]
    );
    assert!(p.workers["coder"].disallowed_tools.is_empty());
    assert!(p.prime.session_id.is_none());
    // Worktrees are created from the new repository.
    let w = call(
        &c.app,
        "POST",
        "/api/projects/app/worktrees",
        &[("authorization", &admin)],
        Some(json!({"worker": "coder", "name": "feat"})),
    )
    .await;
    assert_eq!(w.status, StatusCode::CREATED, "{:?}", w.body);
    assert_eq!(w.body["base"], json!("main"));
    assert!(Path::new(w.body["path"].as_str().unwrap())
        .join("a.txt")
        .exists());
    let _ = std::fs::remove_dir_all(&parent);
}

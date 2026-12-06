//! Worktree REST endpoints (temporary git repo only).

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use forge_engine::projects::WorkerDefaults;
use forge_engine::{Engine, EngineConfig};
use forge_server::auth::Auth;
use forge_server::{router, ServerOptions};
use serde_json::{json, Value};
use std::path::Path;
use std::process::Command;
use tower::ServiceExt;

fn git(dir: &Path, args: &[&str]) {
    let o = Command::new("git").arg("-C").arg(dir).args(args).output().expect("git");
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

async fn call(app: &Router, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path);
    let body = match body {
        Some(b) => {
            req = req.header(header::CONTENT_TYPE, "application/json");
            Body::from(b.to_string())
        }
        None => Body::empty(),
    };
    let res = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test(flavor = "multi_thread")]
async fn worktree_endpoints() {
    let root = std::env::temp_dir().join(format!("forge-wt-api-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "T"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join("a.txt"), "1\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);

    let data = root.join("data");
    let engine = Engine::new(EngineConfig {
        data_dir: data.clone(),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: None,
        max_parallel_agents: 1,
        max_parallel_tasks: 1,
        strip_api_key: true,
        default_workspace: repo.clone(),
    })
    .unwrap();
    engine.projects().create("Demo", None, &repo, None).unwrap();
    engine.projects().define_worker("demo", WorkerDefaults { role: "r".into(), ..Default::default() }, "coder").unwrap();
    let app = router(engine.clone(), Auth::new(&data, false, false), ServerOptions::default());

    let (st, body) = call(&app, "POST", "/api/projects/demo/worktrees", Some(json!({"worker": "coder", "name": "feat"}))).await;
    assert_eq!(st, StatusCode::CREATED, "{body}");
    assert_eq!(body["id"], "coder/feat");
    assert_eq!(body["base"], "main");
    let path = body["path"].as_str().unwrap().to_string();
    let (st, _) = call(&app, "POST", "/api/projects/demo/worktrees", Some(json!({"worker": "coder", "name": "feat"}))).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = call(&app, "POST", "/api/projects/demo/worktrees", Some(json!({"worker": "ghost", "name": "x"}))).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, body) = call(&app, "GET", "/api/projects/demo/worktrees", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["worktrees"][0]["id"], "coder/feat");
    assert_eq!(body["worktrees"][0]["ahead"], 0);
    // The project detail carries them (with git status) too.
    let (_, detail) = call(&app, "GET", "/api/projects/demo", None).await;
    assert_eq!(detail["worktrees"][0]["id"], "coder/feat");
    assert_eq!(detail["project"]["worktrees"]["coder/feat"]["branch"], "coder/feat");

    // The worker can't be deleted while it owns a worktree.
    let (st, body) = call(&app, "DELETE", "/api/projects/demo/workers/coder", None).await;
    assert_eq!(st, StatusCode::CONFLICT, "{body}");

    // Per-instance memory reset.
    engine
        .projects()
        .update_worker("demo", "coder", |w| {
            w.instances.entry("coder/feat".into()).or_default().session_id = Some("s".into());
            w.instances.entry(String::new()).or_default().session_id = Some("m".into());
        })
        .unwrap();
    let (st, w) = call(&app, "POST", "/api/projects/demo/workers/coder/reset?worktree=main", None).await;
    assert_eq!(st, StatusCode::OK, "{w}");
    assert!(w["instances"].get("").is_none() && w["instances"].get("coder/feat").is_some());
    let (st, w) = call(&app, "POST", "/api/projects/demo/workers/coder/reset", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(w["instances"], json!({}));

    // worktree_env validation.
    let (st, _) = call(&app, "PATCH", "/api/projects/demo", Some(json!({"worktree_env": {"FORGE_X": "1"}}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call(&app, "PATCH", "/api/projects/demo", Some(json!({"worktree_env": {"BAD NAME": "1"}}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call(&app, "PATCH", "/api/projects/demo", Some(json!({"worktree_env": {"T": "{{ "}}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, p) = call(&app, "PATCH", "/api/projects/demo", Some(json!({"worktree_env": {"CARGO_TARGET_DIR": "C:/t-{{ worktree.slug }}"}}))).await;
    assert_eq!(st, StatusCode::OK, "{p}");
    assert_eq!(p["worktree_env"]["CARGO_TARGET_DIR"], "C:/t-{{ worktree.slug }}");

    // worktree_cleanup: validated like the env templates, and dangerous paths are refused.
    for bad in ["relative-{{ worktree.slug }}", "C:/no-slug-here", "/no-slug-here", "{{ worktree.path }}", "{{ "] {
        let (st, p) = call(&app, "PATCH", "/api/projects/demo", Some(json!({"worktree_cleanup": [bad]}))).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {p}");
    }
    let tmp_root = std::env::temp_dir().display().to_string().replace('\\', "/");
    let (st, p) = call(&app, "PATCH", "/api/projects/demo", Some(json!({"worktree_cleanup": [format!("{tmp_root}/forge-cleanup-{{{{ worktree.slug }}}}")]}))).await;
    assert_eq!(st, StatusCode::OK, "{p}");
    assert_eq!(p["worktree_cleanup"].as_array().unwrap().len(), 1);
    let (_, p) = call(&app, "PATCH", "/api/projects/demo", Some(json!({"worktree_cleanup": []}))).await;
    assert!(p.get("worktree_cleanup").is_some_and(|v| v.as_array().is_some_and(|a| a.is_empty())), "{p}");

    // worktrees_dir: validated, settable, clearable.
    let (in_ws, root_s, data_s) = (repo.join("wts").display().to_string(), root.display().to_string(), data.display().to_string());
    for bad in ["relative/dir", in_ws.as_str(), root_s.as_str(), data_s.as_str()] {
        let (st, p) = call(&app, "PATCH", "/api/projects/demo", Some(json!({"worktrees_dir": bad}))).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {p}");
    }
    let wtroot = root.join("other-drive").join("wts");
    let (st, p) = call(&app, "PATCH", "/api/projects/demo", Some(json!({"worktrees_dir": wtroot.display().to_string()}))).await;
    assert_eq!(st, StatusCode::OK, "{p}");
    assert_eq!(p["worktrees_dir"], wtroot.display().to_string());
    let (st, b) = call(&app, "POST", "/api/projects/demo/worktrees", Some(json!({"worker": "coder", "name": "moved"}))).await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    // Canonical compare: CI temp dirs can be 8.3 short names while the recorded path is the long one.
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    assert!(canon(Path::new(b["path"].as_str().unwrap())).starts_with(canon(&wtroot.join("demo"))), "{b}");
    let (st, _) = call(&app, "DELETE", "/api/projects/demo/worktrees/coder/moved", None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, p) = call(&app, "PATCH", "/api/projects/demo", Some(json!({"worktrees_dir": ""}))).await;
    assert_eq!(st, StatusCode::OK, "{p}");
    assert!(p.get("worktrees_dir").is_none() || p["worktrees_dir"].is_null(), "{p}");

    // git_identity validation.
    for bad in [json!({"name": "", "email": "a@b"}), json!({"name": "A", "email": "nope"}), json!({"name": "A<x>", "email": "a@b"}), json!("str")] {
        let (st, _) = call(&app, "PATCH", "/api/projects/demo", Some(json!({"git_identity": bad}))).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, p) = call(&app, "PATCH", "/api/projects/demo", Some(json!({"git_identity": {"name": "Bot", "email": "bot@x.io"}}))).await;
    assert_eq!(st, StatusCode::OK, "{p}");
    assert_eq!(p["git_identity"], json!({"name": "Bot", "email": "bot@x.io"}));
    let (_, p) = call(&app, "PATCH", "/api/projects/demo", Some(json!({"git_identity": {}}))).await;
    assert!(p.get("git_identity").is_none());

    // Nothing to merge yet; commit, then merge cleans up.
    let (st, _) = call(&app, "POST", "/api/projects/demo/worktrees/coder/feat/merge", Some(json!({}))).await;
    assert_eq!(st, StatusCode::CONFLICT);
    std::fs::write(Path::new(&path).join("b.txt"), "2\n").unwrap();
    git(Path::new(&path), &["add", "-A"]);
    git(Path::new(&path), &["commit", "-q", "-m", "work"]);
    let (st, rep) = call(&app, "POST", "/api/projects/demo/worktrees/coder/feat/merge", Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK, "{rep}");
    assert_eq!(rep["commits"], 1);
    assert_eq!(rep["removed"]["directory"], true);
    assert_eq!(rep["removed"]["branch"], true);
    assert!(repo.join("b.txt").is_file());
    assert!(!Path::new(&path).exists());
    let (_, body) = call(&app, "GET", "/api/projects/demo/worktrees", None).await;
    assert_eq!(body["worktrees"], json!([]));

    // Abandon: needs force for unmerged commits.
    let (_, body) = call(&app, "POST", "/api/projects/demo/worktrees", Some(json!({"worker": "coder", "name": "wip"}))).await;
    let wip = body["path"].as_str().unwrap().to_string();
    std::fs::write(Path::new(&wip).join("c.txt"), "3\n").unwrap();
    git(Path::new(&wip), &["add", "-A"]);
    git(Path::new(&wip), &["commit", "-q", "-m", "wip"]);
    let (st, body) = call(&app, "DELETE", "/api/projects/demo/worktrees/coder/wip", None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(body["error"].as_str().unwrap().contains("1 commit"), "{body}");
    let (st, body) = call(&app, "DELETE", "/api/projects/demo/worktrees/coder/wip?force=true", None).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(!Path::new(&wip).exists());
    let (st, _) = call(&app, "DELETE", "/api/projects/demo/workers/coder", None).await;
    assert_eq!(st, StatusCode::OK);
    let _ = std::fs::remove_dir_all(&root);
}

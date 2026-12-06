//! `GET /api/workspaces/resolve` over two local git repositories (one with a worktree).

mod common;

use axum::http::StatusCode;
use common::*;
use forge_engine::projects::WorkerDefaults;
use forge_server::ServerOptions;
use serde_json::{json, Value};
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let o = Command::new("git").arg("-C").arg(dir).args(args).output().expect("git");
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

fn repo(dir: &Path, remote: &str) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.name", "T"]);
    git(dir, &["config", "user.email", "t@example.com"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    git(dir, &["remote", "add", "origin", remote]);
    std::fs::write(dir.join("a.txt"), "1\n").unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "first"]);
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

async fn resolve(c: &Ctx, query: &[(&str, &str)]) -> Vec<Value> {
    let q: Vec<String> = query.iter().map(|(k, v)| format!("{k}={}", enc(v))).collect();
    let r = call(&c.app, "GET", &format!("/api/workspaces/resolve?{}", q.join("&")), &[], None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    r.body["matches"].as_array().unwrap().clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resolve_by_path_and_by_repo() {
    let c = setup("resolve", &[], ServerOptions::default());
    let (a, b) = (c.data.join("ws-app"), c.data.join("ws-other"));
    repo(&a, "https://github.com/org/app.git");
    repo(&b, "git@github.com:org/other.git");
    c.engine.projects().create("App", None, &a, None).unwrap();
    c.engine.projects().create("Other", None, &b, None).unwrap();
    c.engine.projects().define_worker("app", WorkerDefaults { role: "r".into(), ..Default::default() }, "coder").unwrap();
    let r = call(&c.app, "POST", "/api/projects/app/worktrees", &[], Some(json!({"worker": "coder", "name": "feat"}))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    let wt_path = r.body["path"].as_str().unwrap().to_string();
    let a_s = a.display().to_string();

    // Path: the workspace, a subfolder, and a worktree (beats the workspace even if it lay inside it).
    let m = resolve(&c, &[("path", &a_s)]).await;
    assert_eq!(m.len(), 1, "{m:?}");
    assert_eq!((m[0]["project"].as_str(), m[0]["match"].as_str(), m[0]["subdir"].as_str()), (Some("app"), Some("path"), Some("")));
    assert!(m[0]["worktree"].is_null());
    assert_eq!(m[0]["root"], json!(a_s.replace('\\', "/")));
    let m = resolve(&c, &[("path", &format!("{a_s}/src/deep"))]).await;
    assert_eq!(m[0]["subdir"], json!("src/deep"));
    let m = resolve(&c, &[("path", &format!("{wt_path}/src"))]).await;
    assert_eq!(m.len(), 1, "{m:?}");
    assert_eq!(m[0]["worktree"]["id"], json!("coder/feat"));
    assert_eq!(m[0]["worktree"]["branch"], json!("coder/feat"));
    assert_eq!(m[0]["subdir"], json!("src"));

    // Repo + branch when the path is unknown (Forge on another machine).
    let elsewhere = "/home/someone/src/app";
    let m = resolve(&c, &[("path", elsewhere), ("remote", "git@github.com:Org/App"), ("branch", "coder/feat")]).await;
    assert_eq!(m.len(), 1, "{m:?}");
    assert_eq!((m[0]["match"].as_str(), m[0]["worktree"]["id"].as_str()), (Some("repo_branch"), Some("coder/feat")));
    let m = resolve(&c, &[("remote", "https://github.com/org/app"), ("branch", "main")]).await;
    assert_eq!((m[0]["match"].as_str(), m[0]["worktree"].is_null()), (Some("repo_branch"), true), "{m:?}");
    let m = resolve(&c, &[("remote", "https://github.com/org/app"), ("branch", "nobody-has-this")]).await;
    assert_eq!((m.len(), m[0]["match"].as_str(), m[0]["project"].as_str()), (1, Some("repo"), Some("app")));
    let m = resolve(&c, &[("remote", "https://github.com/org/other.git")]).await;
    assert_eq!((m[0]["project"].as_str(), m[0]["match"].as_str()), (Some("other"), Some("repo")));
    assert!(resolve(&c, &[("remote", "https://example.com/x/y")]).await.is_empty());
    assert!(resolve(&c, &[]).await.is_empty());

    // Archived projects are not offered.
    let r = call(&c.app, "PATCH", "/api/projects/other", &[], Some(json!({"archived": true}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert!(resolve(&c, &[("path", &b.display().to_string())]).await.is_empty());
    let _ = std::fs::remove_dir_all(&c.data);
}

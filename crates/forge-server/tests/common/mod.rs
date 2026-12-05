//! Shared helpers of the HTTP-level integration tests: a test server over a
//! throwaway data dir, and a one-shot request helper.
#![allow(dead_code)]

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use base64::Engine as _;
use forge_engine::chat::ChatManager;
use forge_engine::{Engine, EngineConfig};
use forge_server::auth::{Auth, Role};
use forge_server::{router_with, ServerOptions};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tower::ServiceExt;

pub fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

pub struct Ctx {
    pub engine: Engine,
    pub app: Router,
    pub auth: Arc<Auth>,
    pub chat: Arc<ChatManager>,
    pub data: PathBuf,
}

pub fn setup(tag: &str, users: &[(&str, Role)], opts: ServerOptions) -> Ctx {
    let data = std::env::temp_dir().join(format!("forge-acl-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let engine = Engine::new(EngineConfig {
        data_dir: data.clone(),
        pipeline_dirs: vec![repo().join("examples").join("pipelines")],
        component_dirs: vec![repo().join("examples").join("components")],
        claude_bin: None,
        max_parallel_agents: 1,
        max_parallel_tasks: 2,
        strip_api_key: true,
        default_workspace: std::env::temp_dir(),
    })
    .unwrap();
    let auth = Auth::new(&data, opts.require_auth, false);
    for (name, role) in users {
        auth.users.add(name, &format!("{name}-password"), *role).unwrap();
    }
    // Tests never call the real GitHub (and its login) through gh.
    engine.pins().set_gh(forge_engine::pins::github::Gh::disabled());
    let chat = ChatManager::new(engine.clone());
    Ctx { engine: engine.clone(), app: router_with(engine, auth.clone(), opts, chat.clone()), auth, chat, data }
}

pub struct Resp {
    pub status: StatusCode,
    pub cookie: Option<String>,
    pub body: Value,
}

pub async fn call(app: &Router, method: &str, path: &str, headers: &[(&str, &str)], body: Option<Value>) -> Resp {
    let mut req = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let req = match body {
        Some(b) => req.header(header::CONTENT_TYPE, "application/json").body(Body::from(b.to_string())),
        None => req.body(Body::empty()),
    }
    .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let cookie = res
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .map(|c| c.split(';').next().unwrap().to_string());
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
    Resp { status, cookie, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null) }
}

pub async fn login(app: &Router, user: &str) -> String {
    let r = call(app, "POST", "/api/auth/login", &[], Some(json!({"username": user, "password": format!("{user}-password")}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    r.cookie.expect("session cookie")
}

pub fn basic(user: &str, pw: &str) -> String {
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pw}")))
}

/// In project `demo` (created by the caller): a finished run whose `sub` node ran the project's `inner`
/// pipeline (a project copy). Returns (parent run id, child run id).
pub async fn finished_parent_with_sub_run(c: &Ctx) -> (String, String) {
    let inner = "name: inner\nnodes:\n  t: { task: { shell: bash, script: 'echo hi' } }\n";
    c.engine.projects().save_pipeline("demo", "inner", inner).unwrap();
    let outer = "name: outer\nnodes:\n  sub: { pipeline: inner }\n";
    let req = forge_engine::StartRunRequest { yaml: Some(outer.into()), project: Some("demo".into()), ..Default::default() };
    let run = c.engine.start_run(req).unwrap();
    for _ in 0..400 {
        let r = c.engine.get_run(&run.id).unwrap();
        if r.status != forge_engine::RunStatus::Running {
            assert_eq!(r.status, forge_engine::RunStatus::Succeeded, "{r:?}");
            let child = r.executions["sub#1"].subrun.as_ref().expect("subrun").run_id.clone();
            return (run.id, child);
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the parent run did not finish");
}

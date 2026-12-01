//! Project lifecycle over HTTP: create (optionally resuming a Claude Code
//! session), attach a session by upload, archive / restore, delete.
//!
//! Own test binary: it points `CLAUDE_CONFIG_DIR` at a temp folder.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use forge_engine::{Engine, EngineConfig};
use forge_server::auth::Auth;
use forge_server::{router, ServerOptions};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tower::ServiceExt;

async fn call(app: &Router, method: &str, path: &str, body: Option<Body>, json_body: bool) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path);
    if json_body {
        req = req.header(header::CONTENT_TYPE, "application/json");
    }
    let res = app.clone().oneshot(req.body(body.unwrap_or_else(Body::empty)).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn json_call(app: &Router, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
    let has = body.is_some();
    call(app, method, path, body.map(|b| Body::from(b.to_string())), has).await
}

fn transcript(sid: &str) -> String {
    format!(
        "{{\"type\":\"user\",\"sessionId\":\"{sid}\",\"message\":{{\"role\":\"user\",\"content\":\"hi\"}}}}\n{{\"type\":\"assistant\",\"sessionId\":\"{sid}\",\"message\":{{\"role\":\"assistant\",\"content\":\"hello\"}}}}\n"
    )
}

fn installed(cfg: &Path, ws: &Path, sid: &str) -> PathBuf {
    cfg.join("projects").join(forge_engine::sessions::project_dir_name(ws)).join(format!("{sid}.jsonl"))
}

#[tokio::test]
async fn project_lifecycle() {
    let root = std::env::temp_dir().join(format!("forge-projlife-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (data, ws, cfg) = (root.join("data"), root.join("ws"), root.join("claude-cfg"));
    std::fs::create_dir_all(&ws).unwrap();
    let ws = std::fs::canonicalize(&ws).unwrap();
    let ws = PathBuf::from(ws.to_string_lossy().trim_start_matches(r"\\?\"));
    std::env::set_var("CLAUDE_CONFIG_DIR", &cfg);

    // A session the server account already has (started in another folder).
    let sid = "11111111-2222-4333-8444-555555555555";
    let other = cfg.join("projects").join("C--somewhere-else");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join(format!("{sid}.jsonl")), transcript(sid)).unwrap();

    let engine = Engine::new(EngineConfig {
        data_dir: data.clone(),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: None,
        max_parallel_agents: 1,
        max_parallel_tasks: 1,
        strip_api_key: true,
        default_workspace: ws.clone(),
    })
    .unwrap();
    let app = router(engine, Auth::new(&data, false, false), ServerOptions::default());

    // Unknown session: refused, and no project is created.
    let (st, body) = json_call(&app, "POST", "/api/projects", Some(json!({"name": "X", "resume": "99999999-2222-4333-8444-555555555555"}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"].as_str().unwrap().contains("Upload"), "{body}");
    let (st, body) = json_call(&app, "POST", "/api/projects", Some(json!({"name": "X", "resume": "not-a-session"}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(json_call(&app, "GET", "/api/projects", None).await.1, json!([]));

    // Resume by id: installed under the workspace's folder, Prime forks it.
    let (st, p) = json_call(&app, "POST", "/api/projects", Some(json!({"name": "Demo", "resume": sid}))).await;
    assert_eq!(st, StatusCode::CREATED, "{p}");
    let id = p["id"].as_str().unwrap().to_string();
    assert_eq!(p["prime"]["fork_from"], json!(sid));
    assert_eq!(p["prime"]["resumed_from"], json!(sid));
    assert!(p["prime"]["session_id"].is_null());
    assert_eq!(std::fs::read_to_string(installed(&cfg, &ws, sid)).unwrap(), transcript(sid));

    // Attach another session by upload.
    let sid2 = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    let (st, body) = call(&app, "POST", &format!("/api/projects/{id}/prime/session"), Some(Body::from(transcript(sid2))), false).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["session_id"], json!(sid2));
    assert!(installed(&cfg, &ws, sid2).is_file());
    let (_, d) = json_call(&app, "GET", &format!("/api/projects/{id}"), None).await;
    assert_eq!(d["project"]["prime"]["fork_from"], json!(sid2));
    let (st, _) = call(&app, "POST", &format!("/api/projects/{id}/prime/session"), Some(Body::from("not a transcript")), false).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Prime can edit by default; toggle it off and on.
    assert_eq!(p["prime"]["can_edit"], json!(true));
    let (st, p) = json_call(&app, "PATCH", &format!("/api/projects/{id}"), Some(json!({"prime_can_edit": false}))).await;
    assert_eq!(st, StatusCode::OK, "{p}");
    assert_eq!(p["prime"]["can_edit"], json!(false));
    let (_, d) = json_call(&app, "GET", &format!("/api/projects/{id}"), None).await;
    assert_eq!(d["project"]["prime"]["can_edit"], json!(false));
    let (st, p) = json_call(&app, "PATCH", &format!("/api/projects/{id}"), Some(json!({"prime_can_edit": true}))).await;
    assert_eq!(st, StatusCode::OK, "{p}");
    assert_eq!(p["prime"]["can_edit"], json!(true));

    // Archive: read-only.
    let (st, p) = json_call(&app, "PATCH", &format!("/api/projects/{id}"), Some(json!({"archived": true}))).await;
    assert_eq!(st, StatusCode::OK, "{p}");
    assert!(p["archived_at"].is_string());
    let (_, list) = json_call(&app, "GET", "/api/projects", None).await;
    assert!(list[0]["archived_at"].is_string());
    let (st, body) = json_call(&app, "POST", &format!("/api/projects/{id}/chat"), Some(json!({"text": "hi"}))).await;
    assert_eq!(st, StatusCode::CONFLICT, "{body}");
    let yaml = "nodes:\n  a: { task: { shell: bash, script: echo hi } }\n";
    let (st, body) = json_call(&app, "POST", "/api/runs", Some(json!({"yaml": yaml, "project": id}))).await;
    assert_eq!(st, StatusCode::CONFLICT, "{body}");
    let (st, _) = call(&app, "POST", &format!("/api/projects/{id}/prime/session"), Some(Body::from(transcript(sid2))), false).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Restore.
    let (st, p) = json_call(&app, "PATCH", &format!("/api/projects/{id}"), Some(json!({"archived": false}))).await;
    assert_eq!(st, StatusCode::OK, "{p}");
    assert!(p["archived_at"].is_null());

    // Delete.
    let (st, body) = json_call(&app, "DELETE", &format!("/api/projects/{id}"), None).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(json_call(&app, "GET", "/api/projects", None).await.1, json!([]));
    assert_eq!(json_call(&app, "GET", &format!("/api/projects/{id}"), None).await.0, StatusCode::NOT_FOUND);

    let _ = std::fs::remove_dir_all(&root);
}

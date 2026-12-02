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
    let msg = body["error"].as_str().unwrap();
    assert!(msg.contains("upload") && msg.contains("grant-sessions.ps1") && msg.contains("claude-cfg"), "{body}");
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

async fn raw(app: &Router, method: &str, path: &str, body: Vec<u8>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let req = Request::builder().method(method).uri(path).body(Body::from(body)).unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let bytes = axum::body::to_bytes(res.into_body(), 16 << 20).await.unwrap();
    (status, headers, bytes.to_vec())
}

#[tokio::test]
async fn chat_images() {
    let root = std::env::temp_dir().join(format!("forge-chatimg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (data, ws) = (root.join("data"), root.join("ws"));
    std::fs::create_dir_all(&ws).unwrap();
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
    let (st, p) = json_call(&app, "POST", "/api/projects", Some(json!({"name": "Imgs"}))).await;
    assert_eq!(st, StatusCode::CREATED, "{p}");
    let id = p["id"].as_str().unwrap().to_string();

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend_from_slice(b"not really a picture, but it has the signature");

    // Upload: the type comes from the bytes; the URL is relative.
    let (st, _, body) = raw(&app, "POST", &format!("/api/projects/{id}/chat/images"), png.clone()).await;
    assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let up: Value = serde_json::from_slice(&body).unwrap();
    let file = up["file"].as_str().unwrap().to_string();
    assert!(file.ends_with(".png"), "{up}");
    assert_eq!(up["media_type"], json!("image/png"));
    assert_eq!(up["url"], json!(format!("api/projects/{id}/chat/images/{file}")));

    // GET returns the bytes with the right headers.
    let (st, h, got) = raw(&app, "GET", &format!("/api/projects/{id}/chat/images/{file}"), vec![]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(got, png);
    assert_eq!(h[header::CONTENT_TYPE], "image/png");
    assert_eq!(h[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert!(h[header::CACHE_CONTROL].to_str().unwrap().contains("immutable"));

    // Not an image (whatever the client says it is), empty, or too big.
    let (st, _, _) = raw(&app, "POST", &format!("/api/projects/{id}/chat/images"), b"<html>hi</html>".to_vec()).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = raw(&app, "POST", &format!("/api/projects/{id}/chat/images"), vec![]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let mut big = b"\x89PNG\r\n\x1a\n".to_vec();
    big.resize(5 * 1024 * 1024 + 10, 0);
    let (st, _, _) = raw(&app, "POST", &format!("/api/projects/{id}/chat/images"), big).await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
    let (st, _, _) = raw(&app, "POST", "/api/projects/nope/chat/images", png.clone()).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Only strict names are served: no traversal, no other extensions, nothing missing.
    for bad in [
        "..%2F..%2Fproject.json",
        "..%5C..%5Cproject.json",
        "project.json",
        "image.png",
        "11111111-2222-4333-8444-555555555555.exe",
        "11111111-2222-4333-8444-555555555555.png", // valid name, but no such file
    ] {
        let (st, _, _) = raw(&app, "GET", &format!("/api/projects/{id}/chat/images/{bad}"), vec![]).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{bad}");
    }

    // A chat message with the image stores it on the user_message entry.
    let (st, body) = json_call(
        &app,
        "POST",
        &format!("/api/projects/{id}/chat"),
        Some(json!({"text": "look at [image-1]", "images": [{"label": "image-1", "file": file}]})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let (_, chat) = json_call(&app, "GET", &format!("/api/projects/{id}/chat"), None).await;
    let entry = chat["entries"].as_array().unwrap().iter().find(|e| e["kind"] == "user_message").expect("user message");
    assert_eq!(entry["text"], json!("look at [image-1]"));
    assert_eq!(entry["images"], json!([{"label": "image-1", "file": file, "media_type": "image/png"}]));

    // Image-only messages are fine; unknown files, bad labels, bad names are rejected.
    let chat_path = format!("/api/projects/{id}/chat");
    let post = |images: Value| json_call(&app, "POST", &chat_path, Some(json!({"text": "", "images": images})));
    assert_eq!(post(json!([{"label": "image-2", "file": file}])).await.0, StatusCode::OK);
    let missing = "22222222-2222-4222-8222-222222222222.png";
    assert_eq!(post(json!([{"label": "image-1", "file": missing}])).await.0, StatusCode::CONFLICT);
    assert_eq!(post(json!([{"label": "pic", "file": file}])).await.0, StatusCode::CONFLICT);
    assert_eq!(post(json!([{"label": "image-1", "file": "../project.json"}])).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(post(json!([{"label": "image-1", "file": file}, {"label": "image-1", "file": file}])).await.0, StatusCode::CONFLICT);
    // No text and no images: still an empty message.
    assert_eq!(json_call(&app, "POST", &format!("/api/projects/{id}/chat"), Some(json!({"text": "  "}))).await.0, StatusCode::CONFLICT);

    // An archived project takes no uploads (once Prime has finished the turns above).
    for _ in 0..100 {
        let (_, c) = json_call(&app, "GET", &format!("/api/projects/{id}/chat"), None).await;
        if c["status"]["busy"] == json!(false) && c["status"]["queued"] == json!(0) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let (st, _) = json_call(&app, "PATCH", &format!("/api/projects/{id}"), Some(json!({"archived": true}))).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = raw(&app, "POST", &format!("/api/projects/{id}/chat/images"), png).await;
    assert_eq!(st, StatusCode::CONFLICT);

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn worker_labels() {
    let root = std::env::temp_dir().join(format!("forge-wlabels-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (data, ws) = (root.join("data"), root.join("ws"));
    std::fs::create_dir_all(&ws).unwrap();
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
    let projects = engine.projects().clone();
    let app = router(engine, Auth::new(&data, false, false), ServerOptions::default());
    let (st, p) = json_call(&app, "POST", "/api/projects", Some(json!({"name": "Demo"}))).await;
    assert_eq!(st, StatusCode::CREATED, "{p}");
    let id = p["id"].as_str().unwrap().to_string();
    projects.define_worker(&id, forge_engine::projects::WorkerDefaults { role: "r".into(), ..Default::default() }, "coder").unwrap();
    let mut changes = projects.subscribe_changes();

    let url = format!("/api/projects/{id}/workers/coder");
    // No worktree given: the main workspace's instance (no session needed).
    let (st, w) = json_call(&app, "PATCH", &url, Some(json!({"labels": [" team-b ", "Steering", "steering", ""]}))).await;
    assert_eq!(st, StatusCode::OK, "{w}");
    assert_eq!(w["instances"][""]["labels"], json!(["team-b", "Steering"]));
    assert!(w.get("labels").is_none());
    assert_eq!(changes.try_recv().unwrap().project, id, "open UIs are told about the change");
    // Visible in the project detail.
    let (_, detail) = json_call(&app, "GET", &format!("/api/projects/{id}"), None).await;
    assert_eq!(detail["project"]["workers"]["coder"]["instances"][""]["labels"], json!(["team-b", "Steering"]));
    // "main" means the same.
    let (st, w) = json_call(&app, "PATCH", &url, Some(json!({"labels": ["m"], "worktree": "main"}))).await;
    assert_eq!(st, StatusCode::OK, "{w}");
    assert_eq!(w["instances"][""]["labels"], json!(["m"]));

    // A worktree instance.
    projects
        .add_worktree(
            &id,
            forge_engine::projects::Worktree {
                worker: "coder".into(),
                name: "feat".into(),
                branch: "coder/feat".into(),
                base: "main".into(),
                path: "/nowhere".into(),
                created_at: chrono::Utc::now(),
            },
        )
        .unwrap();
    let (st, w) = json_call(&app, "PATCH", &url, Some(json!({"labels": ["trigger system"], "worktree": "coder/feat"}))).await;
    assert_eq!(st, StatusCode::OK, "{w}");
    assert_eq!(w["instances"]["coder/feat"]["labels"], json!(["trigger system"]));
    assert_eq!(w["instances"][""]["labels"], json!(["m"]));

    // Unknown worker / worktree; invalid labels (nothing changes); clearing.
    assert_eq!(json_call(&app, "PATCH", &format!("/api/projects/{id}/workers/nobody"), Some(json!({"labels": []}))).await.0, StatusCode::NOT_FOUND);
    assert_eq!(json_call(&app, "PATCH", &url, Some(json!({"labels": [], "worktree": "coder/nope"}))).await.0, StatusCode::NOT_FOUND);
    let (st, e) = json_call(&app, "PATCH", &url, Some(json!({"labels": ["x".repeat(41)]}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{e}");
    let (st, _) = json_call(&app, "PATCH", &url, Some(json!({"labels": (0..13).map(|i| format!("l{i}")).collect::<Vec<_>>()}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(projects.get(&id).unwrap().workers["coder"].instances[""].labels, ["m"]);
    let (st, w) = json_call(&app, "PATCH", &url, Some(json!({"labels": []}))).await;
    assert_eq!(st, StatusCode::OK);
    assert!(w["instances"].get("").is_none());
    assert_eq!(w["instances"]["coder/feat"]["labels"], json!(["trigger system"]));

    let _ = std::fs::remove_dir_all(&root);
}

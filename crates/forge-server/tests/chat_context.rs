//! Prime chat messages with a code context (questions from the VS Code extension).

mod common;

use axum::http::StatusCode;
use common::*;
use forge_server::ServerOptions;
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_message_with_code_context() {
    let c = setup("chatctx", &[], ServerOptions::default());
    let app = &c.app;
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    c.engine.projects().create("Demo", None, &ws, None).unwrap();
    let context = json!({
        "source": "vscode",
        "path": "src/retry.rs",
        "ranges": [{"start_line": 12, "end_line": 20, "code": "retry();"}],
        "language": "rust",
        "branch": "main",
        "commit": "1a2b3c4",
        "dirty": true,
        "worktree": "coder/gone",
    });

    // Invalid contexts are 400, before anything is stored.
    for bad in [
        json!({"source": "vscode", "path": "../x.rs"}),
        json!({"source": "vscode", "path": "a.rs", "ranges": [{"start_line": 0, "end_line": 1}]}),
        json!({"source": "vscode", "path": "a.rs", "language": "<b>"}),
    ] {
        let r = call(app, "POST", "/api/projects/demo/chat", &[], Some(json!({"text": "q", "context": bad}))).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {:?}", r.body);
    }
    let r = call(app, "POST", "/api/projects/demo/chat", &[], Some(json!({"text": "q", "context": {"source": "emacs", "path": "a"}}))).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);

    // A valid one (an unknown worktree is not an error): the entry keeps the question and the context.
    let r = call(app, "POST", "/api/projects/demo/chat", &[], Some(json!({"text": "Why twice?", "context": context}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let seq = r.body["seq"].as_u64().expect("seq");
    let chat = call(app, "GET", "/api/projects/demo/chat", &[], None).await;
    let entry = chat.body["entries"].as_array().unwrap().iter().find(|e| e["seq"] == json!(seq)).expect("entry").clone();
    assert_eq!(entry["kind"], json!("user_message"));
    assert_eq!(entry["text"], json!("Why twice?"));
    assert_eq!(entry["context"], context);
    // Plain messages carry no context and get a seq too.
    let r = call(app, "POST", "/api/projects/demo/chat", &[], Some(json!({"text": "plain"}))).await;
    assert!(r.body["seq"].as_u64().unwrap() > seq);
    let chat = call(app, "GET", "/api/projects/demo/chat", &[], None).await;
    let plain = chat.body["entries"].as_array().unwrap().iter().find(|e| e["text"] == json!("plain")).unwrap().clone();
    assert!(plain.get("context").is_none(), "{plain}");
    let _ = std::fs::remove_dir_all(&c.data);
}

//! Tests of the overseer's tools, the status line and cancel_question tools, and the API / MCP access rules.

use super::*;
use crate::auth::{Auth, Role};
use axum::body::Body;
use axum::http::Request;
use base64::Engine as _;
use forge_engine::{Engine, EngineConfig, LogBody};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

struct Env {
    app: axum::Router,
    s: AppState,
    dir: std::path::PathBuf,
}

fn env() -> Env {
    let dir = std::env::temp_dir().join(format!("forge-overseer-api-{}", rand::random::<u32>()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let engine = Engine::new(EngineConfig {
        data_dir: dir.join("data"),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        // turns start and fail at once
        claude_bin: Some(dir.join("no-such-claude")),
        max_parallel_agents: 1,
        max_parallel_tasks: 1,
        strip_api_key: true,
        default_workspace: dir.clone(),
    })
    .unwrap();
    engine.projects().create("Demo", None, &dir, None).unwrap();
    let chat = forge_engine::chat::ChatManager::new(engine.clone());
    chat.set_mcp_base("http://127.0.0.1:1".into());
    let auth = Auth::new(&dir.join("data"), true, false);
    auth.users.add("admin", "pw-admin-123", Role::Admin).unwrap();
    auth.users.add("op", "pw-operator-123", Role::Operator).unwrap();
    let opts = crate::ServerOptions { require_auth: true, ..Default::default() };
    let app = crate::router_with(engine.clone(), auth.clone(), opts.clone(), chat.clone());
    let s = AppState {
        triggers: forge_engine::triggers::Triggers::new(engine.clone(), chat.clone()),
        auth,
        overseer: forge_engine::overseer::Overseer::new(chat.clone()),
        chat,
        pages: forge_engine::pages::Pages::new(engine.projects().clone(), engine.events().clone()),
        engine,
        opts: Arc::new(opts),
    };
    Env { app, s, dir }
}

impl Env {
    fn finish(self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }

    async fn call(&self, name: &str, a: Value) -> Result<Value, String> {
        call(&self.s, name, &a).await
    }

    async fn http(&self, method: &str, path: &str, user: Option<(&str, &str)>, headers: &[(&str, &str)], body: Option<Value>) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json");
        if let Some((u, p)) = user {
            req = req.header(header::AUTHORIZATION, format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{u}:{p}"))));
            req = req.header("x-forge-csrf", "1");
        }
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let res = self.app.clone().oneshot(req.body(Body::from(body.map(|b| b.to_string()).unwrap_or_default())).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }
}

#[tokio::test]
async fn see_and_dispatch_tools() {
    let e = env();
    let names: Vec<String> = tool_defs().iter().filter_map(|t| t["name"].as_str().map(String::from)).collect();
    for n in [
        "list_projects", "project_status", "send_to_project", "stop_prime", "reset_prime", "set_prime", "attach_session", "pause_project", "resume_project",
        "cancel_run", "create_project", "archive_project", "unarchive_project", "recall", "list_questions", "answer_question", "escalate_question", "ask_human", "cancel_question",
    ] {
        assert!(names.iter().any(|x| x == n), "{n} missing");
    }
    e.s.engine.projects().set_status("demo", "idle for now").unwrap();
    let list = e.call("list_projects", json!({})).await.unwrap();
    let p = &list["projects"][0];
    assert_eq!((p["id"].as_str(), p["status"].as_str(), p["prime"]["state"].as_str(), p["prime"]["can_edit"].as_bool()), (Some("demo"), Some("idle for now"), Some("idle"), Some(true)));
    for k in ["name", "description", "workspace", "archived", "paused", "active_runs", "open_questions", "last_activity", "spend"] {
        assert!(p.get(k).is_some(), "{k}");
    }
    assert!(p["spend"]["today"].is_number() && p["spend"]["week"].is_number() && p["spend"]["total"].is_number());

    // send_to_project: a user message by `overseer` in the project's chat
    let out = e.call("send_to_project", json!({"id": "demo", "message": "run the tests"})).await.unwrap();
    assert!(out["sent"].as_bool().unwrap());
    let entries = e.s.chat.entries("demo").unwrap().1;
    assert!(entries.iter().any(|x| matches!(&x.body, LogBody::UserMessage { author: Some(a), text, .. } if a == "overseer" && text == "run the tests")));
    assert!(e.call("send_to_project", json!({"id": "nope", "message": "x"})).await.is_err());
    assert!(e.call("send_to_project", json!({"id": "demo", "message": "x", "images": ["../x.png"]})).await.is_err());

    let st = e.call("project_status", json!({"id": "demo", "recent": 5})).await.unwrap();
    assert!(st["recent"].as_array().unwrap().iter().any(|r| r["from"] == "overseer"));
    assert!(st.get("runs").is_some() && st.get("worktrees").is_some() && st.get("workers_detail").is_some());

    // set_prime
    e.call("set_prime", json!({"id": "demo", "model": "sonnet", "can_edit": false})).await.unwrap();
    let p = e.s.engine.projects().get("demo").unwrap();
    assert_eq!((p.prime.model.as_deref(), p.prime.can_edit), (Some("sonnet"), false));
    assert!(e.call("set_prime", json!({"id": "demo"})).await.is_err());
    e.call("set_prime", json!({"id": "demo", "model": ""})).await.unwrap();
    assert_eq!(e.s.engine.projects().get("demo").unwrap().prime.model, None);
    e.finish();
}

#[tokio::test]
async fn pause_blocks_turns_and_runs_and_projects_can_be_created_and_archived() {
    let e = env();
    // wait for the first (failing) turn to be over before pausing
    e.call("pause_project", json!({"id": "demo"})).await.unwrap();
    e.call("send_to_project", json!({"id": "demo", "message": "later"})).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let c = e.call("list_projects", json!({})).await.unwrap();
    assert_eq!((c["projects"][0]["paused"].as_bool(), c["projects"][0]["prime"]["state"].as_str()), (Some(true), Some("queued")));
    let err = e
        .s
        .engine
        .start_run(forge_engine::StartRunRequest { yaml: Some("name: x\nnodes:\n  a:\n    task:\n      command: [echo, hi]\n".into()), project: Some("demo".into()), ..Default::default() })
        .unwrap_err();
    assert!(err.to_string().contains("paused"));
    e.call("resume_project", json!({"id": "demo"})).await.unwrap();
    assert!(e.s.engine.projects().get("demo").unwrap().paused_at.is_none());

    // create / archive / unarchive
    let ws = e.dir.join("ws2");
    std::fs::create_dir_all(&ws).unwrap();
    let made = e.call("create_project", json!({"name": "Second", "description": "d", "workspace": ws.display().to_string()})).await.unwrap();
    assert_eq!(made["id"], "second");
    assert!(e.call("create_project", json!({"name": "Bad", "workspace": e.dir.join("missing").display().to_string()})).await.is_err());
    e.call("archive_project", json!({"id": "second"})).await.unwrap();
    let all = e.call("list_projects", json!({})).await.unwrap();
    assert!(all["projects"].as_array().unwrap().iter().all(|p| p["id"] != "second"), "archived hidden by default");
    let all = e.call("list_projects", json!({"include_archived": true})).await.unwrap();
    assert!(all["projects"].as_array().unwrap().iter().any(|p| p["id"] == "second" && p["archived"] == true));
    assert!(e.call("send_to_project", json!({"id": "second", "message": "x"})).await.is_err());
    e.call("unarchive_project", json!({"id": "second"})).await.unwrap();
    assert!(e.s.engine.projects().get("second").unwrap().archived_at.is_none());
    e.finish();
}

#[tokio::test]
async fn prime_status_line_and_cancel_question_tools() {
    let e = env();
    let ctx = crate::mcp::Ctx { s: e.s.clone(), project: "demo".into() };
    assert!(crate::mcp::tool_names().contains(&"set_status".to_string()) && crate::mcp::tool_names().contains(&"cancel_question".to_string()));
    ctx.call("set_status", &json!({"text": "  Fixing login tests; waiting for CI "})).await.unwrap();
    assert_eq!(e.s.engine.projects().get("demo").unwrap().status.as_deref(), Some("Fixing login tests; waiting for CI"));
    assert!(ctx.call("set_status", &json!({"text": "x".repeat(141)})).await.is_err());
    ctx.call("set_status", &json!({"text": ""})).await.unwrap();
    assert_eq!(e.s.engine.projects().get("demo").unwrap().status, None);

    // cancel_question: Prime withdraws its own open question; it can't withdraw others'
    let ask = ctx.call("ask_human", &json!({"question": "Which?", "options": ["a", "b"], "direct": true})).await.unwrap();
    assert!(ask.as_str().unwrap().contains("Q1"));
    assert!(e.s.engine.questions().get("demo", "Q1").unwrap().direct);
    ctx.call("cancel_question", &json!({"qid": "Q1"})).await.unwrap();
    assert_eq!(e.s.engine.questions().get("demo", "Q1").unwrap().status, forge_engine::questions::QuestionStatus::Cancelled);
    assert!(ctx.call("cancel_question", &json!({"qid": "Q1"})).await.is_err(), "already closed");
    assert!(ctx.call("cancel_question", &json!({"qid": "Q9"})).await.is_err());
    let (other, _) = e
        .s
        .engine
        .questions()
        .ask(Some("demo".into()), Some("r1".into()), forge_engine::questions::Asker { kind: "agent".into(), run_id: Some("r1".into()), exec_id: Some("n#1".into()), worker: None, instance: None }, &forge_engine::questions::NewQuestion { question: "x".into(), allow_free_text: true, ..Default::default() })
        .unwrap();
    assert!(ctx.call("cancel_question", &json!({"qid": other.id})).await.unwrap_err().contains("not asked by you"));
    // the overseer's own questions
    e.call("ask_human", json!({"question": "Deploy?", "options": ["yes", "no"]})).await.unwrap();
    assert!(e.s.engine.questions().get("_overseer", "Q1").is_some());
    e.call("cancel_question", json!({"qid": "Q1"})).await.unwrap();
    e.finish();
}

#[tokio::test]
async fn overseer_api_is_admin_only_and_mcp_is_local_with_a_token() {
    let e = env();
    let admin = Some(("admin", "pw-admin-123"));
    let op = Some(("op", "pw-operator-123"));
    // API: admin only (the prime role), even to read
    assert_eq!(e.http("GET", "/api/overseer", None, &[], None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(e.http("GET", "/api/overseer", op, &[], None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(e.http("POST", "/api/overseer/chat", op, &[], Some(json!({"text": "hi"}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(e.http("POST", "/api/overseer/chat/stop", op, &[], None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(e.http("POST", "/api/overseer/chat/reset", op, &[], None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(e.http("POST", "/api/projects/demo/pause", op, &[], None).await.0, StatusCode::FORBIDDEN);
    let (st, snap) = e.http("GET", "/api/overseer", admin, &[], None).await;
    assert_eq!(st, StatusCode::OK, "{snap}");
    for k in ["entries", "status", "projects", "questions"] {
        assert!(snap.get(k).is_some(), "{k}");
    }
    assert_eq!(snap["projects"][0]["id"], "demo");
    let (st, _) = e.http("POST", "/api/overseer/chat", admin, &[], Some(json!({"text": "hello overseer"}))).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = e.http("POST", "/api/projects/demo/pause", admin, &[], None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(e.s.engine.projects().get("demo").unwrap().paused_at.is_some());
    let (st, _) = e.http("POST", "/api/projects/demo/resume", admin, &[], None).await;
    assert_eq!(st, StatusCode::OK);

    // MCP endpoint: refused through a proxy, needs the token, then works
    let rpc = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    let token = e.s.chat.token(OVERSEER_ID);
    let bearer = format!("Bearer {token}");
    let (st, _) = e.http("POST", "/mcp/overseer", None, &[("x-forwarded-for", "1.2.3.4"), ("authorization", &bearer)], Some(rpc.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = e.http("POST", "/mcp/overseer", None, &[("authorization", "Bearer nope")], Some(rpc.clone())).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    // a project's token doesn't open the overseer's endpoint
    let project_token = e.s.chat.token("demo");
    let (st, _) = e.http("POST", "/mcp/overseer", None, &[("authorization", &format!("Bearer {project_token}"))], Some(rpc.clone())).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, v) = e.http("POST", "/mcp/overseer", None, &[("authorization", &bearer)], Some(rpc)).await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "send_to_project"));
    e.finish();
}

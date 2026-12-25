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
    let s = AppState::new(engine, auth, opts, chat);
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
    assert!(st.get("runs").is_some() && st.get("worktrees").is_some() && st.get("roles_detail").is_some());

    // set_prime
    e.call("set_prime", json!({"id": "demo", "model": "sonnet", "can_edit": false})).await.unwrap();
    let p = e.s.engine.projects().get("demo").unwrap();
    assert_eq!((p.prime.model.as_deref(), p.prime.can_edit), (Some("sonnet"), false));
    assert!(e.call("set_prime", json!({"id": "demo"})).await.is_err());
    e.call("set_prime", json!({"id": "demo", "model": ""})).await.unwrap();
    assert_eq!(e.s.engine.projects().get("demo").unwrap().prime.model, None);
    e.call("set_prime", json!({"id": "demo", "model": "opus", "effort": "high"})).await.unwrap();
    assert_eq!(e.s.engine.projects().get("demo").unwrap().prime.effort.as_deref(), Some("high"));
    assert!(e.call("set_prime", json!({"id": "demo", "model": "haiku"})).await.is_err());
    assert!(e.call("set_prime", json!({"id": "demo", "model": "auto"})).await.is_err());

    // the overseer's own model: tool and REST, same validation
    let out = e.call("set_overseer_model", json!({"model": "opus", "effort": "max"})).await.unwrap();
    assert_eq!((out["model"].as_str(), out["effort"].as_str()), (Some("opus"), Some("max")));
    let own = e.s.chat.primes().get(forge_engine::chat::OVERSEER_ID).unwrap();
    assert_eq!((own.model.as_deref(), own.effort.as_deref()), (Some("opus"), Some("max")));
    assert!(e.call("set_overseer_model", json!({})).await.is_err());
    assert!(e.call("set_overseer_model", json!({"model": "auto"})).await.is_err());
    assert!(e.call("set_overseer_model", json!({"model": "haiku"})).await.is_err());
    let admin = Some(("admin", "pw-admin-123"));
    let (st, v) = e.http("PATCH", "/api/overseer", admin, &[], Some(json!({"model": "sonnet", "effort": ""}))).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let own = e.s.chat.primes().get(forge_engine::chat::OVERSEER_ID).unwrap();
    assert_eq!((own.model.as_deref(), own.effort.as_deref()), (Some("sonnet"), None));
    assert_eq!(e.http("PATCH", "/api/overseer", admin, &[], Some(json!({}))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(e.http("PATCH", "/api/overseer", Some(("op", "pw-operator-123")), &[], Some(json!({"model": "opus"}))).await.0, StatusCode::FORBIDDEN);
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
        .ask(Some("demo".into()), Some("r1".into()), forge_engine::questions::Asker { kind: "agent".into(), run_id: Some("r1".into()), exec_id: Some("n#1".into()), worker: None, instance: None, backlog: None, review: None }, &forge_engine::questions::NewQuestion { question: "x".into(), allow_free_text: true, ..Default::default() })
        .unwrap();
    assert!(ctx.call("cancel_question", &json!({"qid": other.id})).await.unwrap_err().contains("not asked by you"));
    // the overseer's own questions
    e.call("ask_human", json!({"question": "Deploy?", "options": ["yes", "no"]})).await.unwrap();
    assert!(e.s.engine.questions().get("_overseer", "Q1").is_some());
    e.call("cancel_question", json!({"qid": "Q1"})).await.unwrap();
    e.finish();
}

#[tokio::test]
async fn activity_endpoint_is_authenticated_and_lists_nothing_when_idle() {
    let e = env();
    let op = Some(("op", "pw-operator-123"));
    assert_eq!(e.http("GET", "/api/activity", None, &[], None).await.0, StatusCode::UNAUTHORIZED);
    let (st, a) = e.http("GET", "/api/activity", op, &[], None).await;
    assert_eq!(st, StatusCode::OK, "{a}");
    for k in ["runs", "workers", "primes", "paused_projects", "archived_projects"] {
        assert_eq!(a[k].as_array().map(|v| v.len()), Some(0), "{k}");
    }
    assert_eq!(a["overseer"], false);
    // paused, then archived projects are listed by id (the UI's active-projects badge skips them)
    let admin = Some(("admin", "pw-admin-123"));
    assert_eq!(e.http("POST", "/api/projects/demo/pause", admin, &[], None).await.0, StatusCode::OK);
    let (_, a) = e.http("GET", "/api/activity", op, &[], None).await;
    assert_eq!((a["paused_projects"].clone(), a["archived_projects"].clone()), (json!(["demo"]), json!([])));
    let (st, r) = e.http("PATCH", "/api/projects/demo", admin, &[], Some(json!({"archived": true}))).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let (_, a) = e.http("GET", "/api/activity", op, &[], None).await;
    assert_eq!((a["paused_projects"].clone(), a["archived_projects"].clone()), (json!([]), json!(["demo"])));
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
    assert_eq!(e.http("POST", "/api/overseer/chat/compact", op, &[], None).await.0, StatusCode::FORBIDDEN);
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

#[tokio::test]
async fn list_sessions_finds_a_session_that_restores_through_every_path() {
    let mut e = env();
    // The server account's own store and a --sessions-dir, both temp dirs of this test.
    let cfg = e.dir.join("claude-cfg");
    let shared = e.dir.join("shared-sessions");
    let ws_src = e.dir.join("Demo App");
    std::fs::create_dir_all(&ws_src).unwrap();
    let folder = shared.join(forge_engine::sessions::project_dir_name(&ws_src));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::create_dir_all(cfg.join("projects")).unwrap();
    std::env::set_var("CLAUDE_CONFIG_DIR", &cfg);
    let mut o = (*e.s.opts).clone();
    o.session_dirs = vec![shared.clone()];
    e.s.opts = Arc::new(o);
    let app_opts = (*e.s.opts).clone();
    e.app = crate::router_with(e.s.engine.clone(), e.s.auth.clone(), app_opts, e.s.chat.clone());

    let sid = "3c1f0a52-7d44-4e0b-9a61-5b8e2f9d7c10";
    let cwd = ws_src.display().to_string().replace('\\', "\\\\");
    let lines = [
        r#"{"type":"file-history-snapshot","messageId":"m0","snapshot":{}}"#.to_string(),
        format!(r#"{{"parentUuid":null,"isSidechain":false,"type":"user","cwd":"{cwd}","sessionId":"{sid}","version":"2.0.1","message":{{"role":"user","content":"Add a recipe importer"}}}}"#),
        format!(r#"{{"type":"assistant","cwd":"{cwd}","sessionId":"{sid}","message":{{"role":"assistant","content":[{{"type":"text","text":"On it"}}]}}}}"#),
        format!(r#"{{"type":"ai-title","sessionId":"{sid}","aiTitle":"Recipe importer"}}"#),
    ];
    let transcript = lines.join("\n") + "\n";
    std::fs::write(folder.join(format!("{sid}.jsonl")), &transcript).unwrap();

    // overseer tool
    let found = e.call("list_sessions", json!({"query": "importer"})).await.unwrap();
    assert_eq!(found["total"], 1, "{found}");
    let hit = &found["sessions"][0];
    assert_eq!((hit["session_id"].as_str(), hit["title"].as_str(), hit["first_user_message"].as_str(), hit["message_count"].as_u64()), (Some(sid), Some("Recipe importer"), Some("Add a recipe importer"), Some(2)));
    assert_eq!(hit["workspace"].as_str().unwrap(), ws_src.display().to_string());
    // workspace prefix with spaces and mixed separators
    let by_ws = e.call("list_sessions", json!({"workspace": ws_src.display().to_string().replace('\\', "/").to_uppercase()})).await.unwrap();
    assert_eq!(by_ws["total"], 1);
    // Prime tool: same output
    let ctx = crate::mcp::Ctx { s: e.s.clone(), project: "demo".into() };
    assert!(crate::mcp::tool_names().contains(&"list_sessions".to_string()));
    let pr = ctx.call("list_sessions", &json!({"query": "importer"})).await.unwrap();
    assert_eq!(pr["sessions"][0]["session_id"], sid);
    // nothing found: says where it looked and how to grant access
    let none = e.call("list_sessions", json!({"query": "no-such-thing"})).await.unwrap();
    let note = none["note"].as_str().unwrap();
    assert!(note.contains("grant-sessions.ps1") && note.contains(&shared.display().to_string()), "{note}");
    // REST
    let (st, rest) = e.http("GET", "/api/sessions?q=importer&limit=5", Some(("admin", "pw-admin-123")), &[], None).await;
    assert_eq!((st, rest["sessions"][0]["session_id"].as_str()), (StatusCode::OK, Some(sid)), "{rest}");
    assert_eq!(e.http("GET", "/api/sessions", Some(("op", "pw-operator-123")), &[], None).await.0, StatusCode::FORBIDDEN);

    // overseer create_project with the found session: Prime forks it
    let made = e.call("create_project", json!({"name": "Restored", "workspace": ws_src.display().to_string(), "resume_session": sid})).await.unwrap();
    let p = e.s.engine.projects().get(made["id"].as_str().unwrap()).unwrap();
    assert_eq!((p.prime.fork_from.as_deref(), p.prime.resumed_from.as_deref()), (Some(sid), Some(sid)));
    // overseer attach_session onto another project (workspace differs from the source's)
    let ws2 = e.dir.join("ws-attach");
    std::fs::create_dir_all(&ws2).unwrap();
    let other = e.call("create_project", json!({"name": "Attach", "workspace": ws2.display().to_string()})).await.unwrap();
    let oid = other["id"].as_str().unwrap().to_string();
    assert!(e.s.engine.projects().get(&oid).unwrap().prime.fork_from.is_none());
    e.call("attach_session", json!({"id": oid, "session_id": sid})).await.unwrap();
    let p = e.s.engine.projects().get(&oid).unwrap();
    assert_eq!((p.prime.fork_from.as_deref(), p.prime.resumed_from.as_deref()), (Some(sid), Some(sid)));
    // REST create_project (the UI / Prime-side path)
    let (st, body) = e.http("POST", "/api/projects", Some(("admin", "pw-admin-123")), &[], Some(json!({"name": "ViaRest", "workspace": ws_src.display().to_string(), "resume": sid}))).await;
    assert_eq!(st, StatusCode::CREATED, "{body}");
    assert_eq!((body["prime"]["fork_from"].as_str(), body["prime"]["resumed_from"].as_str()), (Some(sid), Some(sid)));
    e.finish();
}

#[tokio::test]
async fn project_list_counts_the_open_questions_for_the_user() {
    let e = env();
    let count = |v: &Value| v[0]["open_questions"].as_u64();
    let admin = Some(("admin", "pw-admin-123"));
    let first = e.http("GET", "/api/projects", admin, &[], None).await.1;
    assert_eq!(count(&first), Some(0));
    // The fields the state badge needs: no busy workers, no runs yet.
    assert_eq!(first[0]["busy_workers"].as_u64(), Some(0));
    assert!(first[0]["last_run_status"].is_null());
    assert!(first[0]["last_run_at"].is_null());
    assert!(first[0].get("last_turn").is_some());
    let asker = forge_engine::questions::Asker { kind: "agent".into(), run_id: Some("r1".into()), exec_id: Some("n#1".into()), worker: None, instance: None, backlog: None, review: None };
    let new = forge_engine::questions::NewQuestion { question: "x".into(), allow_free_text: true, direct: true, ..Default::default() };
    let (q, _) = e.s.engine.questions().ask(Some("demo".into()), Some("r1".into()), asker, &new).unwrap();
    assert_eq!(count(&e.http("GET", "/api/projects", admin, &[], None).await.1), Some(1));
    e.s.engine.questions().cancel("demo", &q.id).unwrap();
    assert_eq!(count(&e.http("GET", "/api/projects", admin, &[], None).await.1), Some(0));
    e.finish();
}

#[tokio::test]
async fn set_workspace_resets_every_session_and_refuses_what_the_rest_of_the_api_refuses() {
    let e = env();
    let (old, new) = (e.dir.join("old-ws"), e.dir.join("new-ws"));
    std::fs::create_dir_all(&old).unwrap();
    std::fs::create_dir_all(&new).unwrap();
    e.call(
        "create_project",
        json!({"name": "Second", "workspace": old.display().to_string()}),
    )
    .await
    .unwrap();
    e.s.engine
        .projects()
        .define_worker(
            "second",
            forge_engine::projects::WorkerDefaults {
                role: "r".into(),
                ..Default::default()
            },
            "coder",
        )
        .unwrap();
    let old_s = old.display().to_string();
    e.s.engine
        .projects()
        .update("second", |p| {
            let w = p.workers.get_mut("coder").unwrap();
            w.allowed_tools = vec![
                format!("Edit({}/**)", old_s.replace(std::path::MAIN_SEPARATOR, "/")),
                "Bash(git:*)".into(),
            ];
            for place in ["", "coder/feat"] {
                w.instances.insert(
                    place.into(),
                    forge_engine::projects::WorkerInstance {
                        session_id: Some(format!("s-{place}")),
                        cwd: Some(old_s.clone()),
                        ..Default::default()
                    },
                );
            }
            p.prime.session_id = Some("prime-1".into());
        })
        .unwrap();
    // The same checks as the REST route.
    assert!(e
        .call(
            "set_workspace",
            json!({"project": "second", "path": "relative"})
        )
        .await
        .is_err());
    assert!(e
        .call(
            "set_workspace",
            json!({"project": "second", "path": e.dir.join("nope").display().to_string()})
        )
        .await
        .is_err());
    assert!(e
        .call(
            "set_workspace",
            json!({"project": "second", "path": e.dir.join("data").display().to_string()})
        )
        .await
        .is_err());
    assert!(e
        .call(
            "set_workspace",
            json!({"project": "nope", "path": new.display().to_string()})
        )
        .await
        .is_err());
    let r = e
        .call(
            "set_workspace",
            json!({"project": "second", "path": new.display().to_string()}),
        )
        .await
        .unwrap();
    assert_eq!(
        r["workspace"],
        json!(e.s.engine.projects().get("second").unwrap().workspace)
    );
    let p = e.s.engine.projects().get("second").unwrap();
    assert!(
        p.workers["coder"]
            .instances
            .values()
            .all(|i| i.session_id.is_none() && i.cwd.is_none()),
        "{:?}",
        p.workers["coder"].instances
    );
    assert_eq!(
        p.workers["coder"].allowed_tools,
        vec!["Bash(git:*)".to_string()]
    );
    assert!(p.prime.session_id.is_none());
    e.finish();
}

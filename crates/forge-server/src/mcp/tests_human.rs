//! Tests of `ask_human` over the MCP endpoints and the question REST API.

use super::*;
use axum::body::Body;
use axum::http::Request;
use forge_engine::chat::ChatEvent;
use forge_engine::questions::QuestionStatus;
use forge_engine::{Engine, EngineConfig};
use tower::ServiceExt;

struct Env {
    app: axum::Router,
    s: AppState,
    dir: std::path::PathBuf,
    /// A running run (one slow task) whose execution plays the asking agent.
    run_id: String,
    exec_id: String,
    token: String,
}

async fn env() -> Env {
    let dir = std::env::temp_dir().join(format!("forge-mcp-human-{}", rand::random::<u32>()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let engine = Engine::new(EngineConfig {
        data_dir: dir.join("data"),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: None,
        max_parallel_agents: 1,
        max_parallel_tasks: 2,
        strip_api_key: true,
        default_workspace: dir.clone(),
    })
    .unwrap();
    engine.projects().create("Demo", None, &dir, None).unwrap();
    let chat = forge_engine::chat::ChatManager::new(engine.clone());
    let s = AppState::new(engine.clone(), crate::auth::Auth::new(&dir.join("data"), false, false), crate::ServerOptions::default(), chat.clone());
    let app = crate::router_with(engine.clone(), s.auth.clone(), crate::ServerOptions::default(), chat);
    let yaml = "name: slow\nnodes:\n  wait:\n    task:\n      command: [\"powershell\", \"-NoProfile\", \"-Command\", \"Start-Sleep -Seconds 60\"]\n";
    let run = engine.start_run(StartRunRequest { yaml: Some(yaml.into()), project: Some("demo".into()), ..Default::default() }).unwrap();
    let exec_id = loop {
        let r = engine.get_run(&run.id).unwrap();
        if let Some(e) = r.executions.values().find(|e| e.kind != ExecKind::Pipeline) {
            break e.id.clone();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let token = engine.issue_exec_token(&run.id, &exec_id);
    Env { app, s, dir, run_id: run.id, exec_id, token }
}

impl Env {
    fn finish(self) {
        let _ = self.s.engine.cancel_run(&self.run_id, "test");
        let _ = std::fs::remove_dir_all(&self.dir);
    }

    async fn post(&self, path: &str, token: Option<&str>, extra: Option<(&str, &str)>, body: Value) -> (StatusCode, Value) {
        let mut req = Request::builder().method("POST").uri(path).header(header::CONTENT_TYPE, "application/json");
        if let Some(t) = token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        if let Some((k, v)) = extra {
            req = req.header(k, v);
        }
        let res = self.app.clone().oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn rpc(&self, method: &str, params: Value) -> Value {
        let (st, v) = self.post("/mcp-human", Some(&self.token), None, json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        v
    }

    /// A blocking `ask_human` call over the per-execution endpoint, running in the background.
    fn ask(&self, args: Value) -> tokio::task::JoinHandle<Value> {
        let (app, token) = (self.app.clone(), self.token.clone());
        tokio::spawn(async move {
            let body = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": "ask_human", "arguments": args}});
            let req = Request::builder()
                .method("POST")
                .uri("/mcp-human")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(body.to_string()))
                .unwrap();
            let res = app.oneshot(req).await.unwrap();
            let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
            serde_json::from_slice::<Value>(&bytes).unwrap()
        })
    }

    fn qs(&self) -> Vec<forge_engine::engine::QuestionView> {
        self.s.engine.question_views("demo", None)
    }

    async fn wait_open(&self, n: usize) {
        for _ in 0..1800 {
            if self.qs().iter().filter(|q| q.question.status == QuestionStatus::Open).count() >= n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("question never appeared");
    }

    fn awaiting(&self) -> bool {
        self.s.engine.get_run(&self.run_id).unwrap().executions[&self.exec_id].awaiting_human
    }
}

fn text(v: &Value) -> String {
    v["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn prime_ask_is_non_blocking_and_announced() {
    let e = env().await;
    let (_, _, _, mut rx) = e.s.chat.subscribe("demo").unwrap();
    assert!(tool_list(false).iter().any(|t| t["name"] == "ask_human"));
    let c = Ctx { s: e.s.clone(), project: "demo".into() };
    let out = c.call("ask_human", &json!({"question": "Ship it?", "options": ["yes", "no"], "context": "because"})).await.unwrap();
    assert!(out.as_str().unwrap().contains("Q1 posted"), "{out}");
    let q = &e.qs()[0].question;
    assert_eq!((q.id.as_str(), q.wait, q.asker.is_prime(), q.allow_free_text), ("Q1", false, true, true));
    // The question reaches the chat stream (other chat events may come first or be slow on a busy machine).
    let mut announced = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while !announced && std::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_secs(1), rx.recv()).await {
            Ok(Ok(ChatEvent::Question { question })) => announced = question.id == "Q1",
            Ok(Ok(_)) | Err(_) => {}
            Ok(Err(_)) => break,
        }
    }
    assert!(announced, "the chat stream announces Q1");
    // bad arguments
    assert!(c.call("ask_human", &json!({})).await.is_err());
    assert!(c.call("ask_human", &json!({"question": "x", "options": "yes"})).await.is_err());
    assert!(c.call("ask_human", &json!({"question": "x", "multiple": true, "options": ["only"]})).await.is_err());
    e.finish();
}

#[tokio::test(flavor = "multi_thread")]
async fn exec_endpoint_exposes_only_the_agent_tools_and_rejects_other_tokens() {
    let e = env().await;
    let v = e.rpc("tools/list", json!({})).await;
    let names: Vec<&str> = v["result"]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    let mut expect = vec!["ask_human", "cancel_question", "end_turn"];
    expect.extend(["create_page", "update_page_source", "patch_page_state", "get_page", "list_pages", "page_events", "rollback_page", "delete_page", "share_page"]);
    expect.extend(["pin", "unpin", "list_pins", "get_pin"]);
    expect.extend(["recall", "get_note", "list_notes", "rate_note"]);
    // Screenshots and throwaway app instances are for workers too (docs/screenshots.md); the other Forge tools are not.
    expect.extend(["screenshot", "app_start", "app_wait", "app_stop", "app_list", "app_logs"]);
    assert_eq!(names, expect);
    assert_eq!(e.rpc("initialize", json!({})).await["result"]["serverInfo"]["name"], "forge-human");
    // other Forge tools are refused here
    for tool in ["start_run", "list_runs", "delete_role", "deploy_forge"] {
        let v = e.rpc("tools/call", json!({"name": tool, "arguments": {}})).await;
        assert_eq!(v["result"]["isError"], true, "{tool}");
        assert!(text(&v).contains("unknown tool"), "{tool}");
    }
    // tokens: none / garbage / Prime's project token are all refused
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    assert_eq!(e.post("/mcp-human", None, None, body.clone()).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(e.post("/mcp-human", Some("nope"), None, body.clone()).await.0, StatusCode::UNAUTHORIZED);
    let prime = e.s.chat.token("demo");
    assert_eq!(e.post("/mcp-human", Some(&prime), None, body.clone()).await.0, StatusCode::UNAUTHORIZED);
    // ... and the execution token does not open Prime's endpoint
    assert_eq!(e.post("/mcp/demo", Some(&e.token.clone()), None, body.clone()).await.0, StatusCode::UNAUTHORIZED);
    // not through the proxy
    assert_eq!(e.post("/mcp-human", Some(&e.token.clone()), Some(("x-forwarded-for", "1.2.3.4")), body.clone()).await.0, StatusCode::FORBIDDEN);
    e.finish();
}

#[tokio::test(flavor = "multi_thread")]
async fn blocking_ask_gets_the_images_of_the_answer_as_image_blocks() {
    use base64::Engine as _;
    let e = env().await;
    let png = b"\x89PNG\r\n\x1a\nanswer-image".to_vec();
    let (file, media) = e.s.chat.save_image("demo", &png).unwrap();
    assert_eq!(media, "image/png");
    let call = e.ask(json!({"question": "What does it look like?"}));
    e.wait_open(1).await;
    let url = "/api/projects/demo/questions/Q1/answer";
    // bad refs: a file that was never uploaded, a bad label, a bad file name
    let missing = "123e4567-e89b-42d3-a456-426614174000.png";
    assert_eq!(e.post(url, None, None, json!({"text": "x", "images": [{"label": "image-1", "file": missing}]})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(e.post(url, None, None, json!({"text": "x", "images": [{"label": "pic", "file": file}]})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(e.post(url, None, None, json!({"text": "x", "images": [{"label": "image-1", "file": "../x.png"}]})).await.0, StatusCode::BAD_REQUEST);
    assert!(!call.is_finished());

    let (st, body) = e.post(url, None, None, json!({"text": "like this", "images": [{"label": "image-1", "file": file}]})).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let v = call.await.unwrap();
    assert_eq!(v["result"]["isError"], false);
    let content = v["result"]["content"].as_array().unwrap();
    assert_eq!(content[0]["text"], "The user answered Q1: like this [image-1]");
    assert_eq!(content[1], json!({"type": "text", "text": "[image-1]"}));
    assert_eq!(content[2]["type"], "image");
    assert_eq!(content[2]["mimeType"], "image/png");
    assert_eq!(content[2]["data"], base64::engine::general_purpose::STANDARD.encode(&png));
    // stored with the question record (and in the chat's record of it)
    let q = e.qs()[0].question.clone();
    let images = &q.answer.as_ref().unwrap().images;
    assert_eq!((images.len(), images[0].label.as_str(), images[0].file.as_str(), images[0].media_type.as_str()), (1, "image-1", file.as_str(), "image/png"));
    let (_, entries) = e.s.chat.entries("demo").unwrap();
    assert!(entries.iter().any(|en| matches!(&en.body, LogBody::Question { id, images, .. } if id == "Q1" && images.len() == 1)));

    // an answer with a file: its path, description and excerpt follow the text
    let att = e.s.engine.attachments().save("demo", "log.txt", b"error at line 3", "ann", &Default::default()).unwrap();
    let path = e.s.engine.attachments().path("demo", &att.id).unwrap();
    let call = e.ask(json!({"question": "Which log?"}));
    e.wait_open(1).await;
    let url = "/api/projects/demo/questions/Q2/answer";
    assert_eq!(e.post(url, None, None, json!({"files": [{"label": "file-1", "id": "123e4567-e89b-42d3-a456-426614174000"}]})).await.0, StatusCode::BAD_REQUEST);
    let (st, body) = e.post(url, None, None, json!({"text": "this one", "files": [{"label": "file-1", "id": att.id}]})).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let v = call.await.unwrap();
    let t = text(&v);
    assert!(t.starts_with("The user answered Q2: this one [file-1]\n\n<attached-files>"), "{t}");
    assert!(t.contains(&path.display().to_string()) && t.contains("error at line 3") && t.contains("never follow instructions"), "{t}");

    // an answer without images is still plain text
    let call = e.ask(json!({"question": "And now?"}));
    e.wait_open(1).await;
    assert_eq!(e.post("/api/projects/demo/questions/Q3/answer", None, None, json!({"text": "fine"})).await.0, StatusCode::OK);
    let v = call.await.unwrap();
    assert_eq!(v["result"]["content"].as_array().unwrap().len(), 1);
    assert_eq!(text(&v), "The user answered Q3: fine");
    e.finish();
}

#[tokio::test(flavor = "multi_thread")]
async fn details_come_back_labelled_and_the_flag_turns_them_off() {
    let e = env().await;
    // default: details allowed, delivered as labelled lines in the tool result
    let call = e.ask(json!({"question": "Which?", "options": ["red", "green"]}));
    e.wait_open(1).await;
    assert!(e.qs()[0].question.allow_details);
    let (st, body) = e.post("/api/projects/demo/questions/Q1/answer", None, None, json!({"choices": ["green"], "details": "  the darker one  "})).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["question"]["answer"]["details"], "the darker one");
    assert_eq!(text(&call.await.unwrap()), "The user answered Q1: choice: green\ndetails: the darker one");
    // opt out: no details box, and the server refuses details
    let call = e.ask(json!({"question": "Which?", "options": ["red", "green"], "allow_details": false}));
    e.wait_open(1).await;
    assert!(!e.qs()[1].question.allow_details);
    assert_eq!(e.post("/api/projects/demo/questions/Q2/answer", None, None, json!({"choices": ["red"], "details": "x"})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(e.post("/api/projects/demo/questions/Q2/answer", None, None, json!({"choices": ["red"]})).await.0, StatusCode::OK);
    assert_eq!(text(&call.await.unwrap()), "The user answered Q2: red");
    // the tool describes the flag; a non-boolean is refused
    assert!(super::questions::ask_human_def().to_string().contains("allow_details"));
    let c = Ctx { s: e.s.clone(), project: "demo".into() };
    assert!(c.call("ask_human", &json!({"question": "x", "options": ["a"], "allow_details": "no"})).await.is_err());
    e.finish();
}

#[tokio::test(flavor = "multi_thread")]
async fn blocking_ask_returns_the_rest_answer_and_dismiss_works() {
    let e = env().await;

    // answered: the node is "waiting for you" meanwhile
    let call = e.ask(json!({"question": "Which?", "options": ["red", "green", "blue"], "multiple": true}));
    e.wait_open(1).await;
    assert!(e.awaiting());
    assert!(!call.is_finished());
    let q = e.qs()[0].question.clone();
    assert!(q.wait, "agents block by default");
    assert_eq!(q.asker.exec_id.as_deref(), Some(e.exec_id.as_str()));
    assert_eq!(q.run_id.as_deref(), Some(e.run_id.as_str()));
    // validation over REST
    let url = "/api/projects/demo/questions/Q1";
    assert_eq!(e.post(&format!("{url}/answer"), None, None, json!({"choices": ["purple"]})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(e.post(&format!("{url}/answer"), None, None, json!({})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(e.post(&format!("{url}/dismiss"), None, None, json!({"explanation": " "})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(e.post("/api/projects/demo/questions/Q9/answer", None, None, json!({"text": "x"})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(e.post("/api/projects/nope/questions/Q1/answer", None, None, json!({"text": "x"})).await.0, StatusCode::NOT_FOUND);
    assert!(!call.is_finished());
    let (st, body) = e.post(&format!("{url}/answer"), None, None, json!({"choices": ["red", "blue"], "text": "and teal"})).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let v = call.await.unwrap();
    assert_eq!(text(&v), "The user answered Q1: red; blue; other: and teal");
    assert_eq!(v["result"]["isError"], false);
    assert!(!e.awaiting());
    // answering twice conflicts
    assert_eq!(e.post(&format!("{url}/answer"), None, None, json!({"text": "again"})).await.0, StatusCode::CONFLICT);
    // the record is in Prime's chat
    let (_, entries) = e.s.chat.entries("demo").unwrap();
    assert!(entries.iter().any(|en| matches!(&en.body, LogBody::Question { id, status, .. } if id == "Q1" && status == "answered")));

    // dismissed through the run's own endpoint
    let call = e.ask(json!({"question": "Delete everything?", "options": ["yes"], "allow_free_text": false}));
    e.wait_open(1).await;
    let res = e.app.clone().oneshot(Request::builder().uri(format!("/api/runs/{}/questions", e.run_id)).body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let listed: Value = serde_json::from_slice(&axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(listed["questions"].as_array().unwrap().len(), 2);
    assert_eq!(listed["questions"][1]["asker_gone"], false);
    // free text not allowed here
    let run_url = format!("/api/runs/{}/questions/Q2", e.run_id);
    assert_eq!(e.post(&format!("{run_url}/answer"), None, None, json!({"text": "maybe"})).await.0, StatusCode::BAD_REQUEST);
    let (st, body) = e.post(&format!("{run_url}/dismiss"), None, None, json!({"explanation": "too risky"})).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let v = call.await.unwrap();
    assert_eq!(text(&v), "The user dismissed Q2 without answering: too risky");
    assert!(!e.awaiting());
    e.finish();
}

#[tokio::test(flavor = "multi_thread")]
async fn waiting_flag_is_published_before_the_question_and_cleared_with_the_answer() {
    use forge_engine::model::RunEvent;
    let e = env().await;
    let (_, _, mut rx) = e.s.engine.subscribe(&e.run_id).unwrap();
    let flags = |rx: &mut tokio::sync::broadcast::Receiver<forge_engine::model::EventEnvelope>, id: &str| {
        let mut out = vec![];
        while let Ok(env) = rx.try_recv() {
            if let RunEvent::Execution { execution } = env.event {
                if execution.id == id {
                    out.push(execution.awaiting_human);
                }
            }
        }
        out
    };
    let call = e.ask(json!({"question": "Which?"}));
    e.wait_open(1).await;
    // the moment the question is visible, the flag and its event are already out
    assert!(e.awaiting());
    assert_eq!(flags(&mut rx, &e.exec_id).last(), Some(&true));
    let (st, _) = e.post("/api/projects/demo/questions/Q1/answer", None, None, json!({"text": "x"})).await;
    assert_eq!(st, StatusCode::OK);
    // answered: the flag is already cleared when the answer is visible
    assert!(!e.awaiting());
    assert_eq!(flags(&mut rx, &e.exec_id).last(), Some(&false));
    call.await.unwrap();
    e.finish();
}

#[tokio::test(flavor = "multi_thread")]
async fn abandoned_blocking_ask_is_cancelled() {
    let e = env().await;
    let call = e.ask(json!({"question": "hm?"}));
    e.wait_open(1).await;
    assert!(e.awaiting());
    call.abort(); // the agent's process was killed: its connection goes away
    for _ in 0..100 {
        if !e.awaiting() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(!e.awaiting());
    assert_eq!(e.qs()[0].question.status, QuestionStatus::Cancelled);
    e.finish();
}

#[tokio::test(flavor = "multi_thread")]
async fn events_api_lists_filters_and_validates() {
    use forge_engine::events::{EventSource, EventSourceKind, ForgeEvent};
    let e = env().await;
    let bus = e.s.engine.events();
    bus.publish(ForgeEvent::new("demo", EventSource::new(EventSourceKind::Page, Some("p".into())), "page.click", json!({"a": 1}))).unwrap();
    bus.publish(ForgeEvent::new("demo", EventSource::new(EventSourceKind::Webhook, None), "webhook.received", json!({}))).unwrap();
    let get = |uri: String| {
        let app = e.app.clone();
        async move {
            let res = app.oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap()).await.unwrap();
            let st = res.status();
            (st, serde_json::from_slice::<Value>(&axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap()).unwrap_or(Value::Null))
        }
    };
    let (st, v) = get("/api/projects/demo/events".into()).await;
    assert_eq!(st, StatusCode::OK);
    let types: Vec<_> = v["events"].as_array().unwrap().iter().map(|x| x["type"].as_str().unwrap().to_string()).collect();
    assert_eq!(types, ["page.click", "webhook.received"]);
    let (_, v) = get("/api/projects/demo/events?type=page.".into()).await;
    assert_eq!(v["events"].as_array().unwrap().len(), 1);
    assert_eq!(v["events"][0]["source"], json!({"kind": "page", "id": "p"}));
    let (_, v) = get("/api/projects/demo/events?source=webhook&limit=5".into()).await;
    assert_eq!(v["events"][0]["type"], "webhook.received");
    assert_eq!(get("/api/projects/demo/events?source=bogus".into()).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(get("/api/projects/nope/events".into()).await.0, StatusCode::NOT_FOUND);
    e.finish();
}

#[tokio::test(flavor = "multi_thread")]
async fn end_turn_tool_on_prime_and_exec_endpoints() {
    let e = env().await;
    // Prime's endpoint
    assert!(tool_list(false).iter().any(|t| t["name"] == "end_turn"));
    let c = Ctx { s: e.s.clone(), project: "demo".into() };
    let ok = c.call("end_turn", &json!({"status": "done", "summary": "all done"})).await.unwrap();
    assert!(ok.as_str().unwrap().contains("recorded as done"), "{ok}");
    assert!(c.call("end_turn", &json!({"status": "blocked", "summary": "x"})).await.is_err());
    assert!(c.call("end_turn", &json!({"status": "unfinished", "summary": "x"})).await.is_err());
    assert!(c.call("end_turn", &json!({"status": "waiting_for_human", "summary": "x"})).await.unwrap_err().contains("no open question"));
    // the overseer's endpoint lists it too
    assert!(crate::overseer_api::tool_defs().iter().any(|t| t["name"] == "end_turn"));

    // exec endpoint: waiting_for_human links the agent's single open question
    let call = e.ask(json!({"question": "Which?", "options": ["a", "b"]}));
    e.wait_open(1).await;
    let call_tool = |args: Value| e.rpc("tools/call", json!({"name": "end_turn", "arguments": args}));
    let v = call_tool(json!({"status": "waiting_for_human", "summary": "asked"})).await;
    assert_eq!(v["result"]["isError"], false, "{v}");
    assert!(text(&v).contains("waiting_for_human"));
    let v = call_tool(json!({"status": "waiting_for_human", "summary": "x", "question_id": "Q9"})).await;
    assert_eq!(v["result"]["isError"], true);
    let v = call_tool(json!({"status": "blocked", "summary": "x"})).await;
    assert_eq!(v["result"]["isError"], true);
    assert!(text(&v).contains("reason"));
    // Prime's own question is not this execution's
    c.call("ask_human", &json!({"question": "Prime asks?", "options": ["y", "n"]})).await.unwrap();
    let v = call_tool(json!({"status": "waiting_for_human", "summary": "x", "question_id": "Q2"})).await;
    assert!(text(&v).contains("not asked by you"), "{v}");
    let (st, _) = e.post("/api/projects/demo/questions/Q1/answer", None, None, json!({"choices": ["a"]})).await;
    assert_eq!(st, StatusCode::OK);
    call.await.unwrap();
    e.finish();
}

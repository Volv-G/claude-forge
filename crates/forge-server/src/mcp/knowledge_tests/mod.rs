//! Knowledge tools over MCP and the knowledge REST API.

use super::*;
use crate::knowledge_api::{call, mcp_call, Who};
use axum::body::Body;
use axum::http::Request;
use forge_engine::knowledge::{embed::HashEmbedder, Author, Refs, RememberReq, Scope, Source};
use forge_engine::{Engine, EngineConfig, ExecIdentity};
use std::sync::Arc;
use tower::ServiceExt;

struct Env {
    app: axum::Router,
    s: AppState,
    dir: std::path::PathBuf,
    run_id: String,
    exec_id: String,
    token: String,
}

fn engine_in(dir: &std::path::Path) -> Engine {
    Engine::new(EngineConfig {
        data_dir: dir.join("data"),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: None,
        max_parallel_agents: 1,
        max_parallel_tasks: 2,
        strip_api_key: true,
        default_workspace: dir.to_path_buf(),
    })
    .unwrap()
}

async fn env() -> Env {
    let dir = std::env::temp_dir().join(format!("forge-mcp-kb-{}", rand::random::<u32>()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let engine = engine_in(&dir);
    engine.projects().create("Demo", None, &dir, None).unwrap();
    engine.knowledge().set_embedder(Arc::new(HashEmbedder::new()));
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

    async fn http(&self, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json");
        if let Some(t) = token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        let body = body.map(|b| Body::from(b.to_string())).unwrap_or_else(Body::empty);
        let res = self.app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    fn seed(&self, scope: Scope, title: &str, body: &str) -> forge_engine::knowledge::Note {
        self.s
            .engine
            .knowledge()
            .remember(RememberReq {
                project: "demo".into(),
                scope,
                title: title.into(),
                body: body.into(),
                tags: vec!["ops".into()],
                refs: Refs::default(),
                update_id: None,
                author: Author::user("seed"),
                source: Source::default(),
            })
            .unwrap()
            .note
    }

    fn investigator(&self) -> ExecIdentity {
        self.s
            .engine
            .projects()
            .define_worker("demo", forge_engine::projects::WorkerDefaults { role: "r".into(), kind: Some("investigator".into()), ..Default::default() }, "investigator")
            .unwrap();
        ExecIdentity { project: Some("demo".into()), worker: Some("investigator".into()), worktree: String::new() }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn read_tools_work_for_prime_and_agents_and_writes_are_refused() {
    let e = env().await;
    let n = e.seed(Scope::Project, "How merge_worktree works", "It rebases the branch.");
    let r = mcp_call(&e.s, Some("demo"), Who::Prime, "recall", &json!({"query": "merge_worktree"})).await.unwrap().unwrap();
    assert_eq!(r["count"], 1);
    assert_eq!(r["notes"][0]["id"], n.id.as_str());
    let g = mcp_call(&e.s, Some("demo"), Who::Prime, "get_note", &json!({"id": &n.id[..8]})).await.unwrap().unwrap();
    assert_eq!(g["body"], "It rebases the branch.");
    let l = mcp_call(&e.s, Some("demo"), Who::Prime, "list_notes", &json!({"tags": ["ops"]})).await.unwrap().unwrap();
    assert_eq!(l["count"], 1);
    assert_eq!(e.s.engine.knowledge().find_note("demo", &n.id).unwrap().unwrap().note.recall_count, 1);
    for tool in ["remember", "promote", "update_note"] {
        let err = mcp_call(&e.s, Some("demo"), Who::Prime, tool, &json!({"title": "t", "body": "b"})).await.unwrap().unwrap_err();
        assert!(err.contains("only the investigator"), "{tool}: {err}");
        let err = mcp_call(&e.s, Some("demo"), Who::Exec { run_id: &e.run_id, exec_id: &e.exec_id }, tool, &json!({"title": "t", "body": "b"})).await.unwrap().unwrap_err();
        assert!(err.contains("ask it via the `investigate` pipeline"), "{tool}: {err}");
    }
    assert!(mcp_call(&e.s, Some("demo"), Who::Prime, "start_run", &json!({})).await.is_none());
    let prime = e.s.chat.token("demo");
    let (_, v) = e.http("POST", "/mcp/demo", Some(&prime), Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))).await;
    let names: Vec<&str> = v["result"]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(["recall", "get_note", "list_notes"].iter().all(|t| names.contains(t)));
    assert!(!names.contains(&"remember") && !names.contains(&"promote"));
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "remember", "arguments": {"title": "t", "body": "b"}}});
    let (_, v) = e.http("POST", "/mcp-human", Some(&e.token), Some(body)).await;
    assert_eq!(v["result"]["isError"], true);
    assert!(v["result"]["content"][0]["text"].as_str().unwrap().contains("only the investigator"));
    e.finish();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_investigator_remembers_and_global_notes_go_through_the_question_flow() {
    let e = env().await;
    let ident = e.investigator();
    let who = || Who::Exec { run_id: &e.run_id, exec_id: &e.exec_id };
    let a = call(&e.s, "demo".into(), who(), Some(ident.clone()), "remember", &json!({"title": "Deploys", "body": "Run deploy_forge.", "tags": ["Ops"], "refs": {"files": ["a.rs"], "commit": "abcdef1"}})).await.unwrap();
    assert_eq!(a["recorded"], true);
    assert_eq!(a["updated"], false);
    let b = call(&e.s, "demo".into(), who(), Some(ident.clone()), "remember", &json!({"title": "deploys", "body": "Run deploy_forge, then check health."})).await.unwrap();
    assert_eq!(b["updated"], true);
    assert_eq!(b["supersedes"], a["id"]);
    let err = call(&e.s, "demo".into(), who(), Some(ident.clone()), "remember", &json!({"title": "creds", "body": "password=hunter2hunter2"})).await.unwrap_err();
    assert!(err.contains("refused"), "{err}");
    let note = e.s.engine.knowledge().find_note("demo", b["id"].as_str().unwrap()).unwrap().unwrap().note;
    assert_eq!(note.author.worker.as_deref(), Some("investigator"));
    assert_eq!(note.source.run_id.as_deref(), Some(e.run_id.as_str()));

    // Global: pending + a question in the project chat.
    let g = call(&e.s, "demo".into(), who(), Some(ident.clone()), "remember", &json!({"scope": "global", "title": "Git on Windows", "body": "Use forward slashes in pathspecs."})).await.unwrap();
    assert_eq!(g["pending_approval"], true);
    let qid = g["question"].as_str().unwrap().to_string();
    let q = e.s.engine.question_views("demo", None).into_iter().find(|q| q.question.id == qid).unwrap().question;
    assert_eq!(q.question, "Approve global note \"Git on Windows\"?");
    assert_eq!(q.options, vec!["Approve", "Reject"]);
    assert!(q.context.unwrap().contains("forward slashes"));
    let recall = call(&e.s, "demo".into(), who(), Some(ident.clone()), "recall", &json!({"query": "pathspecs", "scope": "global"})).await.unwrap();
    assert_eq!(recall["count"], 0, "pending notes are not recalled");
    let (st, _) = e.http("POST", &format!("/api/projects/demo/questions/{qid}/answer"), None, Some(json!({"choices": ["Approve"]}))).await;
    assert_eq!(st, StatusCode::OK);
    let mut found = 0;
    for _ in 0..100 {
        found = call(&e.s, "demo".into(), who(), Some(ident.clone()), "recall", &json!({"query": "pathspecs", "scope": "global"})).await.unwrap()["count"].as_u64().unwrap();
        if found == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(found, 1, "approved -> active");

    // promote a project note -> pending; the user rejects it.
    let p = call(&e.s, "demo".into(), who(), Some(ident.clone()), "promote", &json!({"note_id": b["id"]})).await.unwrap();
    assert_eq!(p["pending_approval"], true);
    let qid = p["question"].as_str().unwrap().to_string();
    e.http("POST", &format!("/api/projects/demo/questions/{qid}/answer"), None, Some(json!({"choices": ["Reject"], "text": "not general"}))).await;
    let mut st = String::new();
    for _ in 0..100 {
        let (_, v) = e.http("GET", "/api/knowledge/global?status=rejected", None, None).await;
        if let Some(n) = v["notes"].as_array().and_then(|a| a.first()) {
            st = n["status"].as_str().unwrap().to_string();
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(st, "rejected");
    let u = call(&e.s, "demo".into(), who(), Some(ident.clone()), "update_note", &json!({"id": b["id"], "body": "Run deploy_forge twice."})).await.unwrap();
    assert_eq!(u["supersedes"], b["id"]);
    e.finish();
}

#[tokio::test(flavor = "multi_thread")]
async fn rest_api_lists_searches_edits_and_promotes() {
    let e = env().await;
    let n = e.seed(Scope::Project, "Windows paths", "Use forward slashes in git pathspecs.");
    e.seed(Scope::Project, "Other", "bananas");
    let (st, v) = e.http("GET", "/api/projects/demo/knowledge", None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["notes"].as_array().unwrap().len(), 2);
    let (_, v) = e.http("GET", "/api/projects/demo/knowledge?q=pathspecs&tags=ops", None, None).await;
    assert_eq!(v["notes"].as_array().unwrap().len(), 1);
    assert_eq!(v["notes"][0]["title"], "Windows paths");
    assert_eq!(e.http("GET", "/api/projects/nope/knowledge", None, None).await.0, StatusCode::NOT_FOUND);
    let (_, v) = e.http("GET", &format!("/api/projects/demo/knowledge/notes/{}", n.id), None, None).await;
    assert_eq!(v["note"]["body"], "Use forward slashes in git pathspecs.");
    let (st, v) = e.http("PATCH", &format!("/api/projects/demo/knowledge/notes/{}", n.id), None, Some(json!({"body": "Forward slashes work in pathspecs on Windows."}))).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let new_id = v["note"]["id"].as_str().unwrap().to_string();
    assert_ne!(new_id, n.id);
    let (_, v) = e.http("GET", &format!("/api/projects/demo/knowledge/notes/{new_id}"), None, None).await;
    assert_eq!(v["note"]["history"].as_array().unwrap().len(), 2);
    let (st, v) = e.http("POST", &format!("/api/projects/demo/knowledge/notes/{new_id}/promote"), None, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["note"]["status"], "active");
    let (_, v) = e.http("GET", "/api/knowledge/global?q=pathspecs", None, None).await;
    assert_eq!(v["notes"].as_array().unwrap().len(), 1);
    assert_eq!(e.http("POST", &format!("/api/projects/demo/knowledge/notes/{new_id}/promote"), None, None).await.0, StatusCode::CONFLICT);
    let (st, _) = e.http("PATCH", &format!("/api/projects/demo/knowledge/notes/{new_id}"), None, Some(json!({"status": "archived"}))).await;
    assert_eq!(st, StatusCode::OK);
    let (_, v) = e.http("GET", "/api/projects/demo/knowledge?q=pathspecs", None, None).await;
    assert!(v["notes"].as_array().unwrap().is_empty());
    let (_, v) = e.http("GET", "/api/projects/demo/knowledge?status=archived", None, None).await;
    assert_eq!(v["notes"].as_array().unwrap().len(), 1);
    assert_eq!(e.http("PATCH", &format!("/api/projects/demo/knowledge/notes/{new_id}"), None, Some(json!({"status": "bogus"}))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(e.http("DELETE", &format!("/api/projects/demo/knowledge/notes/{new_id}"), None, None).await.0, StatusCode::OK);
    assert_eq!(e.http("DELETE", &format!("/api/projects/demo/knowledge/notes/{new_id}"), None, None).await.0, StatusCode::NOT_FOUND);
    let (_, v) = e.http("GET", "/api/knowledge/status", None, None).await;
    assert_eq!(v["model"]["state"], "ready");
    assert!(v["global"]["active"].as_u64().unwrap() >= 1);
    e.finish();
}

#[tokio::test(flavor = "multi_thread")]
async fn model_unavailable_means_full_text_only() {
    let dir = std::env::temp_dir().join(format!("forge-kb-nomodel-{}", rand::random::<u32>()));
    std::fs::create_dir_all(&dir).unwrap();
    let engine = engine_in(&dir);
    engine.projects().create("Demo", None, &dir, None).unwrap();
    let k = engine.knowledge();
    k.remember(RememberReq { project: "demo".into(), scope: Scope::Project, title: "Alpha".into(), body: "widgets are made of gears".into(), tags: vec![], refs: Refs::default(), update_id: None, author: Author::user("u"), source: Source::default() }).unwrap();
    let st = k.status();
    assert_eq!(st["model"]["state"], "not_started");
    assert_eq!(st["model"]["search"], "full-text only");
    assert_eq!(k.search("demo", "gears", &Default::default()).unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn model_and_effort_settings() {
    let e = env().await;
    let c = Ctx { s: e.s.clone(), project: "demo".into() };
    let projects = e.s.engine.projects();
    // define_worker: effort stored, bad values and unsupported pairs refused
    c.call("define_worker", &json!({"name": "coder", "type": "coder", "model": "opus", "effort": "high"})).await.unwrap();
    let w = projects.get("demo").unwrap().workers["coder"].clone();
    assert_eq!((w.model.as_deref(), w.effort.as_deref()), (Some("opus"), Some("high")));
    let err = c.call("define_worker", &json!({"name": "coder", "type": "coder", "model": "haiku", "effort": "high"})).await.unwrap_err();
    assert!(err.contains("isn't supported by `haiku`"), "{err}");
    let err = c.call("define_worker", &json!({"name": "coder", "type": "coder", "effort": "turbo"})).await.unwrap_err();
    assert!(err.contains("low, medium, high, xhigh, max"), "{err}");
    assert!(c.call("define_worker", &json!({"name": "coder", "type": "coder", "model": "gpt-4"})).await.is_err());
    // update_project: prime_effort and models
    c.call("update_project", &json!({"prime_model": "opus", "prime_effort": "max"})).await.unwrap();
    let p = projects.get("demo").unwrap();
    assert_eq!((p.prime.model.as_deref(), p.prime.effort.as_deref()), (Some("opus"), Some("max")));
    assert!(c.call("update_project", &json!({"prime_model": "haiku"})).await.unwrap_err().contains("isn't supported"));
    assert!(c.call("update_project", &json!({"prime_model": "auto"})).await.is_err());
    let out = c.call("update_project", &json!({"models": {"type_defaults": {"coder": {"model": "opus", "effort": "high"}}, "selection": "advise", "allowed": ["sonnet", "opus"]}})).await.unwrap();
    assert_eq!(out["models"]["selection"], "advise");
    let p = projects.get("demo").unwrap();
    assert_eq!(p.models.type_defaults["coder"].model.as_deref(), Some("opus"));
    assert_eq!(p.models.allowed, vec!["sonnet", "opus"]);
    assert!(c.call("update_project", &json!({"models": {"type_defaults": {"nope": {"model": "opus"}}}})).await.is_err());
    assert!(c.call("update_project", &json!({"models": {"type_defaults": {"reviewer": {"model": "haiku", "effort": "low"}}}})).await.is_err());
    assert!(c.call("update_project", &json!({"models": {"selection": "maybe"}})).await.is_err());
    assert!(c.call("update_project", &json!({"models": {"allowed": []}})).await.is_err());
    c.call("update_project", &json!({"models": {"type_defaults": {"coder": null}}})).await.unwrap();
    assert!(projects.get("demo").unwrap().models.type_defaults.is_empty());
    // REST: worker model/effort, project prime_effort, GET /api/models
    let (st, v) = e.http("PATCH", "/api/projects/demo/workers/coder", None, Some(json!({"model": "sonnet", "effort": "low"}))).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["model"].as_str(), v["effort"].as_str()), (Some("sonnet"), Some("low")));
    assert_eq!(v["resolved"]["effort"], "low");
    assert_eq!(e.http("PATCH", "/api/projects/demo/workers/coder", None, Some(json!({"model": "haiku"}))).await.0, StatusCode::BAD_REQUEST);
    let (st, v) = e.http("PATCH", "/api/projects/demo/workers/coder", None, Some(json!({"model": "", "effort": ""}))).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let w = projects.get("demo").unwrap().workers["coder"].clone();
    assert!(w.model.is_none() && w.effort.is_none());
    let (st, _) = e.http("PATCH", "/api/projects/demo", None, Some(json!({"prime_effort": "high", "models": {"selection": "off"}}))).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(projects.get("demo").unwrap().prime.effort.as_deref(), Some("high"));
    assert_eq!(e.http("PATCH", "/api/projects/demo", None, Some(json!({"prime_effort": "turbo"}))).await.0, StatusCode::BAD_REQUEST);
    let (st, v) = e.http("GET", "/api/models", None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["aliases"], json!(["haiku", "sonnet", "opus"]));
    assert_eq!(v["efforts"], json!(["low", "medium", "high", "xhigh", "max"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn define_worker_kind_and_project_settings() {
    let e = env().await;
    let c = Ctx { s: e.s.clone(), project: "demo".into() };
    c.call("define_worker", &json!({"name": "investigator", "role": "r", "kind": "investigator"})).await.unwrap();
    assert_eq!(e.s.engine.projects().get("demo").unwrap().workers["investigator"].kind.as_deref(), Some("investigator"));
    assert!(c.call("define_worker", &json!({"name": "x", "role": "r", "kind": "boss"})).await.unwrap_err().contains("unknown worker kind"));
    c.call("update_project", &json!({"knowledge": {"auto_recall": false, "k": 5}})).await.unwrap();
    let p = e.s.engine.projects().get("demo").unwrap();
    assert!(!p.knowledge.auto_recall);
    assert_eq!(p.knowledge.k, 5);
    assert!(c.call("update_project", &json!({"knowledge": {"k": 99}})).await.is_err());
    let (st, _) = e.http("PATCH", "/api/projects/demo", None, Some(json!({"knowledge": {"auto_recall": true}}))).await;
    assert_eq!(st, StatusCode::OK);
    assert!(e.s.engine.projects().get("demo").unwrap().knowledge.auto_recall);
    assert_eq!(e.http("PATCH", "/api/projects/demo", None, Some(json!({"knowledge": {"k": 0}}))).await.0, StatusCode::BAD_REQUEST);
    let (st, v) = e.http("PATCH", "/api/projects/demo/workers/investigator", None, Some(json!({"kind": ""}))).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(e.s.engine.projects().get("demo").unwrap().workers["investigator"].kind.is_none());
    let err = e
        .s
        .engine
        .start_run(StartRunRequest { pipeline: Some("investigate".into()), project: Some("demo".into()), arguments: [("question".to_string(), json!("why?"))].into_iter().collect(), ..Default::default() })
        .unwrap_err();
    assert!(err.to_string().contains("define_worker"), "{err}");
    let lib = c.call("list_pipelines", &json!({})).await.unwrap();
    assert!(lib["library"].as_array().unwrap().iter().any(|p| p["name"] == "investigate" && p["problems"].as_array().unwrap().is_empty()));
    e.finish();
}

mod feedback_and_consolidation;

#[tokio::test(flavor = "multi_thread")]
async fn builtin_worker_types_over_mcp_and_rest() {
    let e = env().await;
    let c = Ctx { s: e.s.clone(), project: "demo".into() };
    let worker = |n: &str| e.s.engine.projects().get("demo").unwrap().workers[n].clone();
    // Schema: `type` enum is the registry, `role` is not required.
    let defs = crate::mcp::tool_list(false);
    let d = defs.iter().find(|t| t["name"] == "define_worker").unwrap();
    let ids: Vec<&str> = forge_engine::worker_types::WORKER_TYPES.iter().map(|t| t.id).collect();
    assert_eq!(d["inputSchema"]["properties"]["type"]["enum"], json!(ids));
    assert_eq!(d["inputSchema"]["required"], json!(["name"]));
    // Typed without role; role required without a type.
    let r = c.call("define_worker", &json!({"name": "coder", "type": "coder"})).await.unwrap();
    assert_eq!(r["type"], "coder");
    assert!(c.call("define_worker", &json!({"name": "x"})).await.unwrap_err().contains("`role` is required"));
    assert!(c.call("define_worker", &json!({"name": "x", "type": "nope"})).await.unwrap_err().contains("unknown worker type"));
    assert!(c.call("define_worker", &json!({"name": "coder", "type": "", "role": " "})).await.unwrap_err().contains("`role` is required"));
    // type omitted keeps the type.
    c.call("define_worker", &json!({"name": "coder", "permission_mode": "bypassPermissions"})).await.unwrap();
    assert_eq!(worker("coder").worker_type.as_deref(), Some("coder"));
    // list_workers shows type and resolved.
    let l = c.call("list_workers", &json!({})).await.unwrap();
    let w = &l["workers"][0];
    assert_eq!(w["type"], "coder");
    assert_eq!(w["resolved"]["permission_mode"], "bypassPermissions");
    assert_eq!(w["resolved"]["model"], "sonnet");
    // Typed investigator keeps its kind when re-defined without kind.
    c.call("define_worker", &json!({"name": "investigator", "type": "investigator"})).await.unwrap();
    c.call("define_worker", &json!({"name": "investigator", "permission_mode": "bypassPermissions"})).await.unwrap();
    assert_eq!(worker("investigator").kind.as_deref(), Some("investigator"));
    // A custom investigator linked to another type without kind loses it, and the response says so.
    c.call("define_worker", &json!({"name": "scout", "role": "r", "kind": "investigator"})).await.unwrap();
    let r = c.call("define_worker", &json!({"name": "scout", "type": "coder"})).await.unwrap();
    assert!(worker("scout").kind.is_none());
    assert!(r["warning"].as_str().unwrap().contains("no longer one"), "{r}");
    // worker_context via MCP and REST.
    c.call("update_project", &json!({"worker_context": "never touch port 1"})).await.unwrap();
    assert_eq!(e.s.engine.projects().get("demo").unwrap().worker_context.as_deref(), Some("never touch port 1"));
    let (st, v) = e.http("PATCH", "/api/projects/demo", None, Some(json!({"worker_context": "x".repeat(4001)}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let (st, v) = e.http("GET", "/api/projects/demo", None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["project"]["workers"]["coder"]["resolved"]["role"].as_str().unwrap().contains("## This project\nnever touch port 1"));
    // REST: types list, add from a type.
    let (st, v) = e.http("GET", "/api/worker-types", None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v.as_array().unwrap().len(), 6);
    assert!(v[0]["role"].as_str().unwrap().len() > 100 && v[0]["id"] == "coder");
    let (st, v) = e.http("POST", "/api/projects/demo/workers", None, Some(json!({"name": "audit-ui", "type": "auditor", "role": "Your area: ui/"}))).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["type"], "auditor");
    assert_eq!(v["resolved"]["model"], "opus");
    assert_eq!(e.http("POST", "/api/projects/demo/workers", None, Some(json!({"name": "audit-ui", "type": "auditor"}))).await.0, StatusCode::CONFLICT);
    assert_eq!(e.http("POST", "/api/projects/demo/workers", None, Some(json!({"name": "a", "type": "nope"}))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(e.http("POST", "/api/projects/demo/workers", None, Some(json!({"name": "Bad Name", "type": "coder"}))).await.0, StatusCode::BAD_REQUEST);
    e.finish();
}

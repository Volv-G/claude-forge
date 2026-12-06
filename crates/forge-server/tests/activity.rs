//! Agent activity endpoints: per-instance current/recent/totals for workers, and Prime's turns.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use forge_engine::projects::WorkerDefaults;
use forge_engine::store::Store;
use forge_engine::{AgentInfo, Engine, EngineConfig, ExecKind, ExecStatus, Execution, Run, RunStatus};
use forge_server::auth::Auth;
use forge_server::{router, ServerOptions};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn get(app: &Router, path: &str) -> (StatusCode, Value) {
    let res = app.clone().oneshot(Request::builder().uri(path).body(Body::empty()).unwrap()).await.unwrap();
    let st = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
    (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn exec(id: &str, worker: &str, status: ExecStatus, ago_min: i64, cost: f64, result: &str) -> Execution {
    let mut e = Execution::new(id.into(), Some("root".into()), id.split('#').next().unwrap().into(), id.into(), ExecKind::Agent);
    e.status = status;
    e.started_at = Some(Utc::now() - Duration::minutes(ago_min));
    e.agent = Some(AgentInfo { runtime: "claude-code".into(), worker: Some(worker.into()), cost_usd: cost, num_turns: 1, ..Default::default() });
    e.outputs = json!({ "result": result });
    e
}

fn run(id: &str, project: &str, worktree: Option<&str>, execs: Vec<Execution>) -> Run {
    Run {
        id: id.into(),
        pipeline_name: "build".into(),
        pipeline_source: None,
        label: Some(format!("label {id}")),
        created_by: None,
        project_id: Some(project.into()),
        origin: None,
        worktree: worktree.map(String::from),
        trigger: None,
        spec: Default::default(),
        graph: None,
        arguments: Value::Null,
        workspace: String::new(),
        status: RunStatus::Succeeded,
        paused: false,
        created_at: Utc::now(),
        ended_at: None,
        error: None,
        outputs: Value::Null,
        executions: execs.into_iter().map(|e| (e.id.clone(), e)).collect(),
        insights_scope: None,
        review_policy: None,
        backlog_item: None,
        base_commit: None,
        parked: None,
        parent: None,
    }
}

#[tokio::test]
async fn activity_endpoints() {
    let root = std::env::temp_dir().join(format!("forge-activity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (data, ws) = (root.join("data"), root.join("ws"));
    std::fs::create_dir_all(&ws).unwrap();

    // Run records exist before the engine starts (it loads them).
    let store = Store::new(&data).unwrap();
    store
        .save_run(&run("r1", "demo", None, vec![exec("code#1", "coder", ExecStatus::Succeeded, 300, 1.0, "first\nline two"), exec("rev#1", "reviewer", ExecStatus::Succeeded, 290, 5.0, "r")]))
        .unwrap();
    store.save_run(&run("r2", "demo", None, vec![exec("code#1", "coder", ExecStatus::Failed, 100, 0.5, "")])).unwrap();
    store.save_run(&run("r3", "demo", Some("coder/pages"), vec![exec("code#1", "coder", ExecStatus::Succeeded, 10, 0.25, "pages done")])).unwrap();
    store.save_run(&run("other", "other", None, vec![exec("code#1", "coder", ExecStatus::Succeeded, 10, 100.0, "not ours")])).unwrap();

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
    engine.projects().create("Demo", None, &ws, None).unwrap();
    engine.projects().define_worker("demo", WorkerDefaults { role: "builds things".into(), ..Default::default() }, "coder").unwrap();
    engine.projects().define_worker("demo", WorkerDefaults::default(), "idle").unwrap();
    engine
        .projects()
        .update_worker("demo", "coder", |w| w.instances.entry("coder/pages".into()).or_default().session_id = Some("sess-pages".into()))
        .unwrap();
    let app = router(engine, Auth::new(&data, false, false), ServerOptions::default());

    let (st, body) = get(&app, "/api/projects/demo/workers/coder/activity").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!((body["name"].as_str(), body["role"].as_str()), (Some("coder"), Some("builds things")));
    let inst = body["instances"].as_array().unwrap();
    assert_eq!(inst.len(), 2, "{body}");
    // Neither is busy: the more recently active instance (pages) comes first.
    assert_eq!(inst[0]["worktree"], "coder/pages");
    assert_eq!(inst[0]["session_id"], "sess-pages");
    assert_eq!(inst[0]["recent"][0]["summary"], "pages done");
    assert_eq!(inst[1]["worktree"], "");
    let main = &inst[1];
    assert!(main["current"].is_null());
    let ids: Vec<(&str, &str)> = main["recent"].as_array().unwrap().iter().map(|r| (r["run_id"].as_str().unwrap(), r["status"].as_str().unwrap())).collect();
    assert_eq!(ids, vec![("r2", "failed"), ("r1", "succeeded")], "newest first, only this project's runs");
    assert_eq!(main["recent"][1]["summary"], "first");
    assert_eq!(main["recent"][1]["run_label"], "label r1");
    assert_eq!(main["totals"]["executions"], 2);
    assert!((main["totals"]["cost_total_usd"].as_f64().unwrap() - 1.5).abs() < 1e-9);
    assert!((body["total_cost_usd"].as_f64().unwrap() - 1.75).abs() < 1e-9);

    // Limit.
    let (_, body) = get(&app, "/api/projects/demo/workers/coder/activity?limit=1").await;
    let main = body["instances"].as_array().unwrap().iter().find(|i| i["worktree"] == "").unwrap().clone();
    assert_eq!(main["recent"].as_array().unwrap().len(), 1);
    assert_eq!(main["totals"]["executions"], 2);

    // Worktree filter: one instance; `worktree=` and `main` are the main workspace.
    let (_, body) = get(&app, "/api/projects/demo/workers/coder/activity?worktree=coder/pages").await;
    assert_eq!(body["instances"].as_array().unwrap().len(), 1);
    assert_eq!(body["instances"][0]["worktree"], "coder/pages");
    for q in ["worktree=", "worktree=main"] {
        let (_, body) = get(&app, &format!("/api/projects/demo/workers/coder/activity?{q}")).await;
        assert_eq!(body["instances"].as_array().unwrap().len(), 1, "{q}");
        assert_eq!(body["instances"][0]["worktree"], "");
    }

    // A worker that never ran: the main instance, empty.
    let (st, body) = get(&app, "/api/projects/demo/workers/idle/activity").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["instances"][0]["totals"]["executions"], 0);

    // Unknown worker / project.
    assert_eq!(get(&app, "/api/projects/demo/workers/nobody/activity").await.0, StatusCode::NOT_FOUND);
    assert_eq!(get(&app, "/api/projects/nope/workers/coder/activity").await.0, StatusCode::NOT_FOUND);
    assert_eq!(get(&app, "/api/projects/nope/prime/activity").await.0, StatusCode::NOT_FOUND);

    // Prime: turns from the chat transcript.
    let now = Utc::now();
    let line = |seq: u64, mins: i64, body: Value| {
        let mut v = json!({"seq": seq, "ts": (now - Duration::minutes(mins)).to_rfc3339()});
        v.as_object_mut().unwrap().extend(body.as_object().unwrap().clone());
        v.to_string()
    };
    let chat = [
        line(1, 20, json!({"kind": "user_message", "text": "hi"})),
        line(2, 19, json!({"kind": "tool_use", "id": "t1", "name": "Bash", "input": {}})),
        line(3, 18, json!({"kind": "agent_result", "subtype": "success", "is_error": false, "num_turns": 2, "cost_usd": 0.4, "cumulative_cost_usd": 0.4, "result": "all good\nmore"})),
        line(4, 5, json!({"kind": "user_message", "text": "again"})),
        line(5, 4, json!({"kind": "agent_result", "subtype": "error_max_turns", "is_error": true, "num_turns": 9, "cost_usd": 0.6, "cumulative_cost_usd": 1.0, "result": null})),
    ]
    .join("\n");
    std::fs::write(data.join("projects").join("demo").join("chat.jsonl"), chat).unwrap();
    let (st, body) = get(&app, "/api/projects/demo/prime/activity").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["kind"], "prime");
    let p = &body["instances"][0];
    assert_eq!(p["busy"], false);
    assert!(p["current"].is_null());
    assert_eq!(p["recent"][0]["status"], "failed");
    assert_eq!(p["recent"][0]["summary"], "error_max_turns");
    assert_eq!((p["recent"][1]["steps"].as_u64(), p["recent"][1]["turns"].as_u64()), (Some(1), Some(2)));
    assert_eq!(p["recent"][1]["summary"], "all good");
    assert_eq!(p["totals"]["executions"], 2);
    assert!((body["total_cost_usd"].as_f64().unwrap() - 1.0).abs() < 1e-9);

    let _ = std::fs::remove_dir_all(&root);
}

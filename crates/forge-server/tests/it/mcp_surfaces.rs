//! The three MCP endpoints (Prime `/mcp/{project}`, overseer `/mcp/overseer`,
//! per-execution `/mcp-human`): the exact tool-name sets of `tools/list`, and
//! the response shape of a single request and of a one-element batch.
//!
//! Documents CURRENT behaviour. Notably the endpoints differ: Prime answers a
//! one-element batch with an array, the other two answer it with a single
//! object (they only keep an array for batches of other sizes).



use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use crate::common::*;
use forge_engine::{ExecKind, StartRunRequest};
use forge_server::ServerOptions;
use serde_json::{json, Value};
use std::time::Duration;
use tower::ServiceExt;

async fn post(c: &Ctx, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = c.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn list_req(id: u64) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/list"})
}

fn sorted_names(tools: &Value) -> Vec<String> {
    let mut names: Vec<String> = tools.as_array().expect("tools array").iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    names.sort();
    names
}

fn names(list: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = list.iter().map(|s| s.to_string()).collect();
    v.sort();
    v
}

/// The result of one `tools/list` response, checking the JSON-RPC envelope.
fn tools_of(resp: &Value, id: u64) -> Vec<String> {
    assert_eq!(resp["jsonrpc"], json!("2.0"), "{resp}");
    assert_eq!(resp["id"], json!(id), "{resp}");
    assert!(resp.get("error").is_none(), "{resp}");
    let tools = &resp["result"]["tools"];
    for t in tools.as_array().unwrap() {
        assert!(t["name"].is_string() && t["description"].is_string() && t["inputSchema"].is_object(), "{t}");
    }
    sorted_names(tools)
}

/// Check the single and one-element-batch shapes; `batch_is_array` says
/// whether the endpoint answers a one-element batch with an array.
async fn check_shapes(c: &Ctx, path: &str, token: &str, expected: &[String], batch_is_array: bool) {
    let (st, single) = post(c, path, token, list_req(7)).await;
    assert_eq!(st, StatusCode::OK);
    assert!(single.is_object(), "single request answers with an object: {single}");
    assert_eq!(tools_of(&single, 7), expected, "{path}");

    let (st, batch) = post(c, path, token, json!([list_req(8)])).await;
    assert_eq!(st, StatusCode::OK);
    if batch_is_array {
        let items = batch.as_array().unwrap_or_else(|| panic!("{path}: one-element batch answers with an array: {batch}"));
        assert_eq!(items.len(), 1);
        assert_eq!(tools_of(&items[0], 8), expected, "{path}");
    } else {
        assert!(batch.is_object(), "{path}: one-element batch answers with an object: {batch}");
        assert_eq!(tools_of(&batch, 8), expected, "{path}");
    }

    // A two-element batch is an array on every endpoint.
    let (st, two) = post(c, path, token, json!([list_req(1), list_req(2)])).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(two.as_array().map(Vec::len), Some(2), "{path}: {two}");

    // A notification (no id) gets 202 and no body.
    let (st, _) = post(c, path, token, json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{path}");

    // Bad token.
    let (st, _) = post(c, path, "not-the-token", list_req(1)).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{path}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prime_endpoint() {
    let c = setup("mcp-prime", &[], ServerOptions::default());
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    c.engine.projects().create("Demo", None, &ws, None).unwrap();
    let token = c.chat.token("demo");
    let expected = names(PRIME_TOOLS);
    check_shapes(&c, "/mcp/demo", &token, &expected, true).await;
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overseer_endpoint() {
    let c = setup("mcp-overseer", &[], ServerOptions::default());
    let token = c.chat.token(forge_engine::chat::OVERSEER_ID);
    let expected = names(OVERSEER_TOOLS);
    check_shapes(&c, "/mcp/overseer", &token, &expected, false).await;
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_human_endpoint() {
    let c = setup("mcp-human", &[], ServerOptions::default());
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    c.engine.projects().create("Demo", None, &ws, None).unwrap();
    // A running run (one slow task) whose execution plays the agent.
    let yaml = "name: slow\nnodes:\n  wait:\n    task:\n      command: [\"powershell\", \"-NoProfile\", \"-Command\", \"Start-Sleep -Seconds 60\"]\n";
    let run = c.engine.start_run(StartRunRequest { yaml: Some(yaml.into()), project: Some("demo".into()), ..Default::default() }).unwrap();
    let exec_id = loop {
        let r = c.engine.get_run(&run.id).unwrap();
        if let Some(e) = r.executions.values().find(|e| e.kind != ExecKind::Pipeline) {
            break e.id.clone();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let token = c.engine.issue_exec_token(&run.id, &exec_id);
    let expected = names(HUMAN_TOOLS);
    check_shapes(&c, "/mcp-human", &token, &expected, false).await;
    let _ = c.engine.cancel_run(&run.id, "test");
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_human_endpoint_of_a_backlog_item_has_backlog_note() {
    let c = setup("mcp-human-backlog", &[], ServerOptions::default());
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    c.engine.projects().create("Demo", None, &ws, None).unwrap();
    let yaml = "name: slow\nnodes:\n  wait:\n    task:\n      command: [\"powershell\", \"-NoProfile\", \"-Command\", \"Start-Sleep -Seconds 60\"]\n";
    let run = c
        .engine
        .start_run(StartRunRequest { yaml: Some(yaml.into()), project: Some("demo".into()), label: Some("main/a".into()), origin: Some(forge_engine::RunOrigin::Backlog), ..Default::default() })
        .unwrap();
    let exec_id = loop {
        let r = c.engine.get_run(&run.id).unwrap();
        if let Some(e) = r.executions.values().find(|e| e.kind != ExecKind::Pipeline) {
            break e.id.clone();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let token = c.engine.issue_exec_token(&run.id, &exec_id);
    let mut expected = names(HUMAN_TOOLS);
    expected.push("backlog_note".into());
    expected.sort();
    check_shapes(&c, "/mcp-human", &token, &expected, false).await;
    // The backlog this run names doesn't exist: the call is refused with a message, not a crash.
    let call = json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "backlog_note", "arguments": {"text": "hello"}}});
    let (st, resp) = post(&c, "/mcp-human", &token, call).await;
    assert_eq!(st, StatusCode::OK);
    assert!(resp.to_string().contains("not found"), "{resp}");
    let _ = c.engine.cancel_run(&run.id, "test");
    let _ = std::fs::remove_dir_all(&c.data);
}

const PRIME_TOOLS: &[&str] = &[
    "app_list",
    "app_logs",
    "app_start",
    "app_stop",
    "app_wait",
    "backlog_create",
    "backlog_get",
    "backlog_add",
    "backlog_edit",
    "backlog_item",
    "backlog_control",
    "get_improvement_report",
    "get_pin",
    "list_improvements",
    "list_pins",
    "pin",
    "unpin",
    "abandon_worktree",
    "ask_human",
    "cancel_question",
    "cancel_run",
    "consolidate_now",
    "create_page",
    "create_trigger",
    "create_worktree",
    "define_role",
    "delete_page",
    "delete_pipeline",
    "delete_shared_pipeline",
    "delete_trigger",
    "delete_role",
    "emit_event",
    "end_turn",
    "fire_trigger",
    "get_logs",
    "get_note",
    "get_page",
    "get_pipeline",
    "get_toolchain",
    "get_usage_hold",
    "get_run",
    "label_worker",
    "list_events",
    "list_notes",
    "list_pages",
    "list_pipelines",
    "list_runs",
    "list_sessions",
    "list_triggers",
    "list_roles",
    "list_worktrees",
    "merge_worktree",
    "page_events",
    "patch_page_state",
    "rate_note",
    "recall",
    "remove_worktree",
    "reset_role",
    "allow_role_tool",
    "rollback_page",
    "run_worker",
    "publish_pipeline",
    "save_pipeline",
    "screenshot",
    "send_to_agent",
    "set_review_policy",
    "set_status",
    "share_page",
    "start_run",
    "trigger_history",
    "update_page_source",
    "update_project",
    "update_trigger",
    "validate_pipeline",
    "wait_for_run",
];

const OVERSEER_TOOLS: &[&str] = &[
    "backlog_get",
    "backlog_control",
    "get_improvement_report",
    "get_pin",
    "list_improvements",
    "list_pins",
    "pin",
    "unpin",
    "answer_question",
    "archive_project",
    "ask_human",
    "attach_session",
    "cancel_question",
    "cancel_run",
    "create_project",
    "delete_shared_pipeline",
    "get_pipeline",
    "list_pipelines",
    "publish_pipeline",
    "end_turn",
    "escalate_question",
    "get_usage_hold",
    "list_projects",
    "list_questions",
    "list_sessions",
    "pause_project",
    "project_status",
    "recall",
    "reset_prime",
    "resume_project",
    "screenshot",
    "send_to_project",
    "set_overseer_model",
    "set_prime",
    "set_workspace",
    "stop_prime",
    "unarchive_project",
];

const HUMAN_TOOLS: &[&str] = &[
    "app_list",
    "app_logs",
    "app_start",
    "app_stop",
    "app_wait",
    "get_pin",
    "list_pins",
    "pin",
    "unpin",
    "ask_human",
    "cancel_question",
    "create_page",
    "delete_page",
    "end_turn",
    "get_note",
    "get_page",
    "list_notes",
    "list_pages",
    "page_events",
    "patch_page_state",
    "rate_note",
    "recall",
    "rollback_page",
    "screenshot",
    "share_page",
    "update_page_source",
];

/// Added to every surface once a grant helper is paired (docs/design/access-grants.md section 9.1).
const GRANT_TOOLS: &[&str] = &["request_access", "access_status", "release_access"];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grant_tools_appear_on_all_three_endpoints_once_a_helper_is_paired() {
    let c = setup("mcp-grants", &[], ServerOptions::default());
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    c.engine.projects().create("Demo", None, &ws, None).unwrap();
    let r = call(&c.app, "POST", "/api/grant-helper/pairing", &[("x-forge-request", "1")], None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let with = |base: &[&str]| names(&base.iter().chain(GRANT_TOOLS).copied().collect::<Vec<_>>());
    check_shapes(&c, "/mcp/demo", &c.chat.token("demo"), &with(PRIME_TOOLS), true).await;
    check_shapes(&c, "/mcp/overseer", &c.chat.token(forge_engine::chat::OVERSEER_ID), &with(OVERSEER_TOOLS), false).await;
    let yaml = "name: slow\nnodes:\n  wait:\n    task:\n      command: [\"powershell\", \"-NoProfile\", \"-Command\", \"Start-Sleep -Seconds 60\"]\n";
    let run = c.engine.start_run(StartRunRequest { yaml: Some(yaml.into()), project: Some("demo".into()), ..Default::default() }).unwrap();
    let exec_id = loop {
        let r = c.engine.get_run(&run.id).unwrap();
        if let Some(e) = r.executions.values().find(|e| e.kind != ExecKind::Pipeline) {
            break e.id.clone();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    check_shapes(&c, "/mcp-human", &c.engine.issue_exec_token(&run.id, &exec_id), &with(HUMAN_TOOLS), false).await;
    let _ = c.engine.cancel_run(&run.id, "test");
    let _ = std::fs::remove_dir_all(&c.data);
}

fn call_req(id: u64, name: &str, args: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": args}})
}

/// The text of a tool call's result, and whether it was an error.
async fn call_tool(c: &Ctx, token: &str, name: &str, args: Value) -> (Value, bool) {
    let (st, resp) = post(c, "/mcp/demo", token, json!([call_req(1, name, args)])).await;
    assert_eq!(st, StatusCode::OK);
    let r = &resp[0]["result"];
    let text = r["content"][0]["text"].as_str().unwrap_or_else(|| panic!("no result: {resp}"));
    (serde_json::from_str(text).unwrap_or(Value::String(text.to_string())), r["isError"] == json!(true))
}

/// Renamed tools and parameters: the old names are accepted but not listed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prime_accepts_old_tool_and_param_names() {
    let c = setup("mcp-aliases", &[], ServerOptions::default());
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    c.engine.projects().create("Demo", None, &ws, None).unwrap();
    let token = c.chat.token("demo");

    // None of the old names is listed.
    let (_, listing) = post(&c, "/mcp/demo", &token, list_req(1)).await;
    let listed = tools_of(&listing, 1);
    for old in ["define_worker", "list_workers", "delete_worker", "reset_worker"] {
        assert!(!listed.contains(&old.to_string()), "{old} must not be listed");
    }
    for new in ["define_role", "list_roles", "delete_role", "reset_role", "label_worker", "run_worker"] {
        assert!(listed.contains(&new.to_string()), "{new} must be listed");
    }

    // Old tool names.
    let (v, err) = call_tool(&c, &token, "define_worker", json!({"name": "scout", "role": "look around"})).await;
    assert!(!err, "{v}");
    assert_eq!(v["role"], "scout");
    let (v, err) = call_tool(&c, &token, "list_workers", json!({})).await;
    assert!(!err && v["roles"][0]["name"] == "scout", "{v}");
    let (v, err) = call_tool(&c, &token, "list_roles", json!({})).await;
    assert!(!err && v["roles"][0]["name"] == "scout", "{v}");

    // Old parameter names: label_worker `name`, create_worktree/list_worktrees `worker`.
    let (v, err) = call_tool(&c, &token, "label_worker", json!({"name": "scout", "labels": ["a"]})).await;
    assert!(!err && v["labels"] == json!(["a"]), "{v}");
    let (v, err) = call_tool(&c, &token, "label_worker", json!({"role": "scout", "labels": ["b"]})).await;
    assert!(!err && v["labels"] == json!(["b"]), "{v}");
    let (v, err) = call_tool(&c, &token, "run_worker", json!({"worker": "scout", "prompt": "  "})).await;
    assert!(err && v.as_str().unwrap().contains("prompt"), "{v}");
    let (v, err) = call_tool(&c, &token, "run_worker", json!({"role": "scout", "prompt": "  "})).await;
    assert!(err && v.as_str().unwrap().contains("prompt"), "{v}");
    let (v, err) = call_tool(&c, &token, "create_worktree", json!({"worker": "scout", "name": "x"})).await;
    assert!(err, "{v}");
    assert!(!v.as_str().unwrap().contains("missing"), "the old `worker` parameter must be read: {v}");
    let (v, err) = call_tool(&c, &token, "list_worktrees", json!({"worker": "scout"})).await;
    assert!(!err && v["worktrees"] == json!([]), "{v}");

    // reset_worker / reset_role, delete_worker / delete_role.
    let (v, err) = call_tool(&c, &token, "reset_worker", json!({"name": "scout"})).await;
    assert!(!err && v["reset"] == "scout", "{v}");
    let (v, err) = call_tool(&c, &token, "reset_role", json!({"name": "scout", "worktree": "main"})).await;
    assert!(!err && v["worktree"] == "main", "{v}");
    let (v, err) = call_tool(&c, &token, "delete_worker", json!({"name": "scout"})).await;
    assert!(!err && v["deleted"] == "scout", "{v}");
    let (v, err) = call_tool(&c, &token, "delete_role", json!({"name": "scout"})).await;
    assert!(err && v.as_str().unwrap().contains("not found"), "{v}");

    // allow_role_tool: merged into the role's allowed tools, broad rules refused.
    c.engine.projects().define_worker("demo", forge_engine::projects::WorkerDefaults { role: "r".into(), allowed_tools: vec!["Read".into()], ..Default::default() }, "scout2").unwrap();
    let (v, err) = call_tool(&c, &token, "allow_role_tool", json!({"name": "scout2", "rule": "Bash(mkdir:*)"})).await;
    assert!(!err && v["changed"] == true && v["allowed_tools"] == json!(["Read", "Bash(mkdir:*)"]), "{v}");
    let (v, err) = call_tool(&c, &token, "allow_role_tool", json!({"name": "scout2", "rule": "Bash(mkdir:*)"})).await;
    assert!(!err && v["changed"] == false, "{v}");
    for bad in ["Bash", "Bash(*)", "bypassPermissions"] {
        let (v, err) = call_tool(&c, &token, "allow_role_tool", json!({"name": "scout2", "rule": bad})).await;
        assert!(err, "{bad}: {v}");
    }
    let (_, err) = call_tool(&c, &token, "allow_role_tool", json!({"name": "nope", "rule": "Write"})).await;
    assert!(err);
    let _ = std::fs::remove_dir_all(&c.data);
}

/// `list_runs` hides sub-runs by default (`top_level: true`) and counts them on the parent;
/// `get_run` names the sub-run on its node and lists the run's sub-runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prime_run_tools_show_sub_runs() {
    let c = setup("mcp-subruns", &[], ServerOptions::default());
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    c.engine.projects().create("Demo", None, &ws, None).unwrap();
    let token = c.chat.token("demo");
    let (parent, child) = finished_parent_with_sub_run(&c).await;

    let (v, err) = call_tool(&c, &token, "list_runs", json!({})).await;
    assert!(!err, "{v}");
    let runs = v["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1, "{v}");
    assert_eq!(runs[0]["run_id"], json!(parent));
    assert_eq!(runs[0]["sub_runs"], json!("1 sub-run"));
    assert!(runs[0].get("parent").is_none(), "{v}");

    let (v, err) = call_tool(&c, &token, "list_runs", json!({"top_level": false})).await;
    assert!(!err, "{v}");
    let runs = v["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2, "{v}");
    let c_entry = runs.iter().find(|r| r["run_id"] == json!(child)).expect("child listed");
    assert_eq!(c_entry["parent"], json!({"run_id": parent, "node": "sub#1"}));
    assert_eq!(c_entry["origin"], json!("subpipeline"));

    let (v, err) = call_tool(&c, &token, "get_run", json!({"run_id": parent})).await;
    assert!(!err, "{v}");
    let node = v["nodes"].as_array().unwrap().iter().find(|n| n["id"] == json!("sub#1")).expect("sub node");
    assert_eq!(node["kind"], json!("subpipeline"));
    assert_eq!(node["sub_run"], json!(format!("sub → sub-run {child} (inner, succeeded)")));
    assert_eq!(v["sub_runs"][0]["run_id"], json!(child));
    assert_eq!(v["sub_runs"][0]["pipeline"], json!("inner"));
    assert_eq!(v["sub_runs"][0]["node"], json!("sub#1"));
    assert!(v.get("parent").is_none(), "{v}");

    let (v, err) = call_tool(&c, &token, "get_run", json!({"run_id": child})).await;
    assert!(!err, "{v}");
    assert_eq!(v["parent"], json!({"run_id": parent, "node": "sub#1", "depth": 1}));
    assert!(v.get("sub_runs").is_none(), "{v}");
    let _ = std::fs::remove_dir_all(&c.data);
}

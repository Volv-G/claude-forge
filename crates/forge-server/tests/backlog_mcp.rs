//! The backlog tools of Prime and the overseer, the line in Prime's prompt and the notices
//! (docs/design/backlog.md sections 8.2 and 9).

mod common;

use axum::body::Body;
use axum::http::{header, Request};
use common::*;
use forge_server::ServerOptions;
use serde_json::{json, Value};
use std::time::Duration;
use tower::ServiceExt;

async fn tool(c: &Ctx, path: &str, token: &str, name: &str, args: Value) -> Result<Value, String> {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let req = Request::builder().method("POST").uri(path).header(header::CONTENT_TYPE, "application/json").header(header::AUTHORIZATION, format!("Bearer {token}")).body(Body::from(body.to_string())).unwrap();
    let res = c.app.clone().oneshot(req).await.unwrap();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    let v = if v.is_array() { v[0].clone() } else { v };
    let text = v["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("no result text: {v}")).to_string();
    if v["result"]["isError"] == json!(true) {
        Err(text)
    } else {
        Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prime_drives_a_backlog_and_the_overseer_watches_it() {
    let c = setup("backlog-mcp", &[], ServerOptions::default());
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    c.engine.projects().create("Demo", None, &ws, None).unwrap();
    let token = c.chat.token("demo");
    let t = |name: &'static str, args: Value| {
        let (c, token) = (&c, token.clone());
        async move { tool(c, "/mcp/demo", &token, name, args).await }
    };

    let created = t("backlog_create", json!({"title": "Rework", "brief": "goal: ship", "settings": {"on_failure": "skip", "max_concurrency": 1}})).await.unwrap();
    assert_eq!(created["backlog"], "main");
    assert!(t("backlog_create", json!({"title": "Again"})).await.unwrap_err().contains("already exists"));

    // Items with the new terminology: `role`, and the old `worker` is accepted for it.
    let added = t("backlog_add", json!({"items": [
        {"id": "a", "title": "A", "pipeline": "no-such-pipeline"},
        {"id": "b", "title": "B", "pipeline": "hello-tasks", "deps": ["a"]},
        {"id": "c", "title": "C", "role": "nobody", "prompt": "do c", "place": {"new_worktree": {"role": "coder"}}},
        {"id": "d", "title": "D", "worker": "nobody", "prompt": "do d"},
    ]})).await.unwrap();
    assert_eq!(added["items"], json!(["a", "b", "c", "d"]));
    assert_eq!(added["results"].as_array().unwrap().len(), 4);
    assert!(added["rev"].as_u64().unwrap() >= 1);
    assert!(t("backlog_add", json!({"items": [{"title": "X", "pipeline": "p", "deps": ["zz"]}]})).await.unwrap_err().contains("unknown item"));
    assert!(t("backlog_add", json!({"items": [{"title": "X"}]})).await.unwrap_err().contains("pipeline"));
    // Position: top and after.
    t("backlog_add", json!({"items": [{"id": "top", "title": "Top", "pipeline": "p"}], "position": "top"})).await.unwrap();
    t("backlog_add", json!({"items": [{"id": "mid", "title": "Mid", "pipeline": "p"}], "position": "after:top"})).await.unwrap();
    let full = t("backlog_get", json!({"detail": "full"})).await.unwrap();
    let mut order: Vec<(u64, String)> = full["items"].as_object().unwrap().iter().map(|(id, i)| (i["position"].as_u64().unwrap(), id.clone())).collect();
    order.sort();
    assert_eq!(order.iter().map(|(_, id)| id.as_str()).take(3).collect::<Vec<_>>(), ["top", "mid", "a"]);
    assert!(t("backlog_add", json!({"items": [{"title": "X", "pipeline": "p"}], "position": "after:nope"})).await.unwrap_err().contains("not found"));

    // The compact view, once a has failed.
    let mut got = Value::Null;
    for _ in 0..200 {
        got = t("backlog_get", json!({})).await.unwrap();
        if got["counts"]["failed"].as_u64().unwrap_or(0) >= 1 && got["blocked"].as_array().is_some_and(|b| !b.is_empty()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(got["counts"]["failed"].as_u64().unwrap_or(0) >= 1, "{got}");
    assert!(got["blocked"][0].as_str().unwrap().starts_with("#b (B): blocked, waiting for #a failed"), "{got}");
    assert!(got.get("items").is_none(), "compact by default");
    assert_eq!(got["state"], "active");

    // Edit, act, control.
    let e = t("backlog_edit", json!({"item": "b", "deps": [], "priority": 3, "lane": "x"})).await.unwrap();
    assert_eq!(e["items"], json!(["b"]));
    assert!(t("backlog_edit", json!({"item": "b", "deps": ["b"]})).await.unwrap_err().contains("itself"));
    assert!(t("backlog_edit", json!({"item": "zz", "priority": 1})).await.unwrap_err().contains("not found"));
    let i = t("backlog_item", json!({"item": "a", "action": "retry"})).await.unwrap();
    assert!(i["results"][0].as_str().unwrap().starts_with("#a"), "{i}");
    assert!(t("backlog_item", json!({"item": "a", "action": "explode"})).await.unwrap_err().contains("unknown action"));
    assert!(t("backlog_item", json!({"item": "mid", "action": "merge"})).await.unwrap_err().contains("only an item"));
    let stale = t("backlog_control", json!({"state": "pause", "expected_rev": 0})).await.unwrap_err();
    assert!(stale.contains("changed"), "{stale}");
    let ctl = t("backlog_control", json!({"state": "pause", "brief": "new brief", "settings": {"max_concurrency": 2}})).await.unwrap();
    assert_eq!(ctl["state"], "paused");
    assert!(t("backlog_control", json!({})).await.unwrap_err().contains("nothing to do"));
    assert!(t("backlog_control", json!({"state": "dance"})).await.unwrap_err().contains("unknown state"));

    // Prime's prompt has a line per open backlog.
    let lines = c.chat.prime_system_prompt("demo").unwrap();
    assert!(lines.contains("- backlog `main`: paused"), "{lines}");
    assert!(lines.len() < 100_000);

    // The overseer: list everything, look at one, pause/resume with a project.
    let o = c.chat.token(forge_engine::chat::OVERSEER_ID);
    let ot = |name: &'static str, args: Value| {
        let (c, o) = (&c, o.clone());
        async move { tool(c, "/mcp/overseer", &o, name, args).await }
    };
    let all = ot("backlog_get", json!({})).await.unwrap();
    assert_eq!((all["backlogs"][0]["project"].as_str(), all["backlogs"][0]["id"].as_str(), all["backlogs"][0]["state"].as_str()), (Some("demo"), Some("main"), Some("paused")));
    assert_eq!(ot("backlog_get", json!({"project": "demo", "id": "main"})).await.unwrap()["id"], "main");
    assert_eq!(ot("backlog_get", json!({"project": "demo"})).await.unwrap()["id"], "main");
    assert!(ot("backlog_control", json!({"state": "resume"})).await.unwrap_err().contains("project"));
    assert_eq!(ot("backlog_control", json!({"project": "demo", "state": "resume"})).await.unwrap()["state"], "active");
    assert!(ot("backlog_add", json!({"items": []})).await.unwrap_err().contains("unknown tool"), "the overseer can't add");
    let _ = std::fs::remove_dir_all(&c.data);
}

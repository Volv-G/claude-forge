//! HTTP-level tests of the backlog API (docs/design/backlog.md section 8.1).

mod common;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use common::*;
use forge_server::auth::Role;
use forge_server::ServerOptions;
use futures::StreamExt;
use serde_json::{json, Value};
use std::time::Duration;
use tower::ServiceExt;

async fn wait_for(app: &axum::Router, auth: &str, path: &str, what: &str, f: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..400 {
        let r = call(app, "GET", path, &[("authorization", auth)], None).await;
        if r.status == StatusCode::OK && f(&r.body) {
            return r.body;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn backlog_rest_flow() {
    let c = setup("backlog-rest", &[("op", Role::Operator), ("view", Role::Viewer)], ServerOptions { require_auth: true, ..Default::default() });
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let id = c.engine.projects().create("Demo", None, &ws, None).unwrap().id;
    let (op, view) = (basic("op", "op-password"), basic("view", "view-password"));
    let as_op = |m: &'static str, path: String, body: Option<Value>| {
        let (app, op) = (c.app.clone(), op.clone());
        async move { call(&app, m, &path, &[("authorization", op.as_str())], body).await }
    };
    let base = format!("/api/projects/{id}/backlogs");
    let one = format!("{base}/main");

    // Viewers read, operators write.
    let r = call(&c.app, "POST", &base, &[("authorization", view.as_str())], Some(json!({"title": "Main"}))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = as_op("POST", base.clone(), Some(json!({"title": "Main", "brief": "goal", "settings": {"on_failure": "skip", "max_concurrency": 3}}))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    assert_eq!((r.body["id"].as_str(), r.body["settings"]["merge"].as_str(), r.body["derived_state"].as_str()), (Some("main"), Some("ask"), Some("idle")));
    assert!(r.body["warnings"][0].as_str().unwrap().contains("max_concurrency"), "{:?}", r.body["warnings"]);
    assert_eq!(as_op("POST", base.clone(), Some(json!({"title": "Again"}))).await.status, StatusCode::CONFLICT);
    assert_eq!(as_op("POST", base.clone(), Some(json!({"id": "Bad Id", "title": "x"}))).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(as_op("POST", base.clone(), Some(json!({"id": "x", "title": "x", "settings": {"nope": 1}}))).await.status, StatusCode::CREATED, "unknown settings keys are ignored on create");
    let list = call(&c.app, "GET", &base, &[("authorization", view.as_str())], None).await;
    assert_eq!(list.body.as_array().unwrap().len(), 2);

    // Items: a fails (no such pipeline), b waits for it, c is fine.
    let r = as_op("POST", format!("{one}/items"), Some(json!({"items": [
        {"id": "a", "title": "A", "pipeline": "no-such-pipeline"},
        {"id": "b", "title": "B", "pipeline": "hello-tasks", "deps": ["a"]},
        {"title": "C", "pipeline": "hello-tasks"},
    ]}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["items"], json!(["a", "b", "c"]));
    let body = wait_for(&c.app, &view, &one, "a to fail", |b| b["items"]["a"]["status"] == "failed" && b["items"]["b"]["status"] == "blocked").await;
    assert_eq!(body["items"]["b"]["ready"], false);
    assert!(body["items"]["a"]["attempts"][0]["error"].as_str().unwrap().contains("no-such-pipeline"));
    assert_eq!(body["items"]["b"]["blocked_by"], "waiting for #a failed");
    // Errors: bad deps 400, unknown item 404, stale revision 409, illegal state 409.
    assert_eq!(as_op("POST", format!("{one}/items"), Some(json!({"items": [{"title": "D", "pipeline": "p", "deps": ["zz"]}]}))).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(as_op("PATCH", format!("{one}/items/zz"), Some(json!({"priority": 1}))).await.status, StatusCode::NOT_FOUND);
    assert_eq!(as_op("POST", format!("{one}/items/c/retry"), Some(json!({}))).await.status, StatusCode::CONFLICT, "c is not failed");
    assert_eq!(as_op("POST", format!("{one}/items/c/retry"), None).await.status, StatusCode::CONFLICT, "the body of an action is optional");
    assert_eq!(as_op("POST", format!("{one}/items/a/explode"), Some(json!({}))).await.status, StatusCode::NOT_FOUND);
    let stale = as_op("PATCH", format!("{one}/items/c"), Some(json!({"priority": 1, "expected_rev": 0}))).await;
    assert_eq!(stale.status, StatusCode::CONFLICT, "{:?}", stale.body);
    // Dropping the dependency frees b; cancel/retry/skip/remove work on a.
    let r = as_op("PATCH", format!("{one}/items/b"), Some(json!({"deps": {"remove": ["a"]}}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    wait_for(&c.app, &view, &one, "b to succeed", |b| b["items"]["b"]["status"] == "succeeded" && b["items"]["c"]["status"] == "succeeded").await;
    assert_eq!(as_op("POST", format!("{one}/items/a/skip"), Some(json!({}))).await.status, StatusCode::OK);
    assert_eq!(as_op("DELETE", format!("{one}/items/a"), None).await.status, StatusCode::OK);
    assert_eq!(as_op("POST", format!("{one}/reorder"), Some(json!({"order": ["b"]}))).await.status, StatusCode::CONFLICT, "b has finished");

    // Control: pause, resume, unknown state; settings; the audit log.
    let r = as_op("PATCH", one.clone(), Some(json!({"state": "paused", "title": "Renamed", "settings": {"max_concurrency": 1}}))).await;
    assert_eq!((r.status, r.body["state"].as_str(), r.body["title"].as_str(), r.body["settings"]["max_concurrency"].as_u64()), (StatusCode::OK, Some("paused"), Some("Renamed"), Some(1)), "{:?}", r.body);
    assert_eq!(as_op("PATCH", one.clone(), Some(json!({"state": "bogus"}))).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(as_op("PATCH", one.clone(), Some(json!({"state": "active"}))).await.body["state"], "active");
    let log = call(&c.app, "GET", &format!("{one}/log?limit=500"), &[("authorization", view.as_str())], None).await;
    let ops: Vec<&str> = log.body.as_array().unwrap().iter().map(|l| l["op"].as_str().unwrap()).collect();
    for op in ["create", "add", "edit", "skip", "remove", "paused", "resumed"] {
        assert!(ops.contains(&op), "{op} in {ops:?}");
    }

    // The event stream starts with the snapshot.
    let req = Request::builder().method("GET").uri(&format!("{one}/events")).header(header::AUTHORIZATION, view.as_str()).body(Body::empty()).unwrap();
    let res = c.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let mut stream = res.into_body().into_data_stream();
    let first = tokio::time::timeout(Duration::from_secs(10), stream.next()).await.expect("a first chunk").unwrap().unwrap();
    let text = String::from_utf8_lossy(&first).to_string();
    assert!(text.contains("event: snapshot") && text.contains("\"derived_state\""), "{text}");
    // ...and a change follows.
    assert_eq!(as_op("PATCH", one.clone(), Some(json!({"title": "Again renamed"}))).await.status, StatusCode::OK);
    let next = tokio::time::timeout(Duration::from_secs(10), stream.next()).await.expect("a change").unwrap().unwrap();
    let text = String::from_utf8_lossy(&next).to_string();
    assert!(text.contains("event: event") && text.contains("Again renamed"), "{text}");
    drop(stream);

    // Delete: only when nothing is left to do; unknown ids are 404; archived projects refuse writes.
    assert_eq!(as_op("DELETE", one.clone(), None).await.status, StatusCode::OK);
    assert_eq!(call(&c.app, "GET", &one, &[("authorization", view.as_str())], None).await.status, StatusCode::NOT_FOUND);
    assert_eq!(call(&c.app, "GET", "/api/projects/nope/backlogs", &[("authorization", view.as_str())], None).await.status, StatusCode::NOT_FOUND);
    c.engine.archive_project(&id, true, false).unwrap();
    assert_eq!(as_op("POST", base.clone(), Some(json!({"id": "late", "title": "x"}))).await.status, StatusCode::CONFLICT);
    assert_eq!(call(&c.app, "GET", &base, &[("authorization", view.as_str())], None).await.status, StatusCode::OK, "reads still work");
    let _ = std::fs::remove_dir_all(&c.data);
}

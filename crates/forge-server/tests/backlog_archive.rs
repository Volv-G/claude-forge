//! Archiving a project is refused while a backlog of it has unfinished work (docs/design/backlog.md, section 10).

mod common;

use axum::http::StatusCode;
use common::*;
use forge_server::auth::Role;
use forge_server::ServerOptions;
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn a_drained_paused_backlog_does_not_block_archiving() {
    let c = setup("backlog-archive-drained", &[("boss", Role::Admin)], ServerOptions { require_auth: true, ..Default::default() });
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let id = c.engine.projects().create("Demo", None, &ws, None).unwrap().id;
    let boss = basic("boss", "boss-password");
    let hdr = [("authorization", boss.as_str())];
    let base = format!("/api/projects/{id}/backlogs");
    assert_eq!(call(&c.app, "POST", &base, &hdr, Some(json!({"title": "Main"}))).await.status, StatusCode::CREATED);
    assert_eq!(call(&c.app, "PATCH", &format!("{base}/main"), &hdr, Some(json!({"state": "paused"}))).await.status, StatusCode::OK);
    let r = call(&c.app, "PATCH", &format!("/api/projects/{id}"), &hdr, Some(json!({"archived": true}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread")]
async fn archiving_waits_for_unfinished_backlogs() {
    let c = setup("backlog-archive", &[("boss", Role::Admin)], ServerOptions { require_auth: true, ..Default::default() });
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let id = c.engine.projects().create("Demo", None, &ws, None).unwrap().id;
    let boss = basic("boss", "boss-password");
    let call_as = |m: &'static str, path: String, body: Option<serde_json::Value>| {
        let (app, boss) = (c.app.clone(), boss.clone());
        async move { call(&app, m, &path, &[("authorization", boss.as_str())], body).await }
    };
    let base = format!("/api/projects/{id}/backlogs");
    // A paused backlog with a queued item: unfinished.
    assert_eq!(call_as("POST", base.clone(), Some(json!({"title": "Main"}))).await.status, StatusCode::CREATED);
    assert_eq!(call_as("PATCH", format!("{base}/main"), Some(json!({"state": "paused"}))).await.status, StatusCode::OK);
    let r = call_as("POST", format!("{base}/main/items"), Some(json!({"items": [{"id": "a", "title": "A", "pipeline": "hello-tasks"}]}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let r = call_as("PATCH", format!("/api/projects/{id}"), Some(json!({"archived": true}))).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{:?}", r.body);
    assert!(r.body["error"].as_str().unwrap().contains("unfinished backlogs") && r.body["error"].as_str().unwrap().contains("`main`"), "{:?}", r.body);
    // Stopped: it can't run or be managed, and doesn't hold the project.
    assert_eq!(call_as("PATCH", format!("{base}/main"), Some(json!({"state": "stopped"}))).await.status, StatusCode::OK);
    let r = call_as("PATCH", format!("/api/projects/{id}"), Some(json!({"archived": true}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let _ = std::fs::remove_dir_all(&c.data);
}

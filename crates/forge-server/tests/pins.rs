//! HTTP-level tests of the pins API (docs/design/pins.md section 6).

mod common;

use axum::http::StatusCode;
use common::*;
use forge_engine::LogBody;
use forge_server::auth::Role;
use forge_server::ServerOptions;
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn project_pins_crud_dedup_and_guards() {
    let c = setup("pins-rest", &[("op", Role::Operator), ("view", Role::Viewer), ("boss", Role::Admin)], ServerOptions { require_auth: true, ..Default::default() });
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let id = c.engine.projects().create("Demo", None, &ws, None).unwrap().id;
    let op = basic("op", "op-password");
    let view = basic("view", "view-password");
    let h = |a: &str| vec![("authorization", a.to_string())];
    let call_as = |a: String, m: &'static str, path: String, body: Option<serde_json::Value>| {
        let app = c.app.clone();
        async move { call(&app, m, &path, &[("authorization", a.as_str())], body).await }
    };
    let _ = h;
    let base = format!("/api/projects/{id}/pins");

    // Create a GitHub pin: title is the structural default, 201.
    let r = call_as(op.clone(), "POST", base.clone(), Some(json!({"ref": "https://github.com/o/r/pull/12/files?diff=split", "note": "review this", "labels": ["pr"]}))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    assert_eq!(r.body["title"], "o/r#12");
    assert_eq!(r.body["target"]["entity"], "pr");
    assert_eq!(r.body["target"]["url"], "https://github.com/o/r/pull/12");
    assert_eq!(r.body["href"], "https://github.com/o/r/pull/12");
    assert_eq!(r.body["missing"], false);
    assert_eq!(r.body["pinned_by"], json!({"kind": "user", "name": "op"}));
    let pin = r.body["id"].as_str().unwrap().to_string();

    // The same target again: 200, same pin, note updated.
    let r = call_as(op.clone(), "POST", base.clone(), Some(json!({"ref": "https://github.com/o/r/pull/12", "note": "updated"}))).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!((r.body["id"].as_str().unwrap(), r.body["note"].as_str().unwrap()), (pin.as_str(), "updated"));

    // A chat message via its deep link gets the author and excerpt.
    let chat = c.chat.chat(&id).unwrap();
    let m = chat.append(LogBody::UserMessage { text: "decision: ship it".into(), author: Some("ann".into()), images: vec![], files: vec![], context: None, steer: false });
    let r = call_as(op.clone(), "POST", base.clone(), Some(json!({"ref": format!("https://forge.example/#/projects/{id}?msg={}", m.seq), "labels": ["decision", "x"]}))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    assert_eq!(r.body["title"], "ann: decision: ship it");
    assert_eq!(r.body["resolved"]["excerpt"], "decision: ship it");
    let msg_pin = r.body["id"].as_str().unwrap().to_string();

    // Listing: newest first, no excerpts; viewers may read; filters.
    let r = call_as(view.clone(), "GET", base.clone(), None).await;
    assert_eq!(r.status, StatusCode::OK);
    let ids: Vec<_> = r.body["pins"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap().to_string()).collect();
    assert_eq!(ids, vec![msg_pin.clone(), pin.clone()]);
    assert!(r.body["pins"][0]["resolved"].get("excerpt").is_none());
    assert_eq!(call_as(view.clone(), "GET", format!("{base}?label=PR"), None).await.body["pins"].as_array().unwrap().len(), 1);
    assert_eq!(call_as(view.clone(), "GET", format!("{base}?kind=chat_message"), None).await.body["pins"].as_array().unwrap().len(), 1);
    assert_eq!(call_as(view.clone(), "GET", format!("{base}/{msg_pin}"), None).await.body["resolved"]["excerpt"], "decision: ship it");

    // Viewers can't write.
    assert_eq!(call_as(view.clone(), "POST", base.clone(), Some(json!({"ref": "run:x"}))).await.status, StatusCode::FORBIDDEN);
    assert_eq!(call_as(view.clone(), "DELETE", format!("{base}/{pin}"), None).await.status, StatusCode::FORBIDDEN);

    // Bad input: 400 / 404.
    for (body, want) in [
        (json!({"ref": "https://example.com/?token=abc"}), StatusCode::BAD_REQUEST),
        (json!({"ref": "javascript:alert(1)"}), StatusCode::BAD_REQUEST),
        (json!({"ref": "chat:3"}), StatusCode::BAD_REQUEST),
        (json!({"ref": "run:nope"}), StatusCode::NOT_FOUND),
        (json!({"ref": format!("https://f/#/projects/{id}?msg=9999")}), StatusCode::NOT_FOUND),
        (json!({"ref": "https://example.com/x", "note": "x".repeat(1001)}), StatusCode::BAD_REQUEST),
        (json!({"nothing": 1}), StatusCode::BAD_REQUEST),
    ] {
        let r = call_as(op.clone(), "POST", base.clone(), Some(body.clone())).await;
        assert_eq!(r.status, want, "{body}: {:?}", r.body);
    }

    // Patch and move; unknown pin; delete.
    let r = call_as(op.clone(), "PATCH", format!("{base}/{pin}"), Some(json!({"title": "Login rework", "note": "", "position": 0}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["title"], "Login rework");
    assert!(r.body.get("note").is_none());
    let list = call_as(op.clone(), "GET", base.clone(), None).await;
    assert_eq!(list.body["pins"][0]["id"], pin.as_str());
    assert_eq!(call_as(op.clone(), "PATCH", format!("{base}/pin_nope"), Some(json!({}))).await.status, StatusCode::NOT_FOUND);
    assert_eq!(call_as(op.clone(), "DELETE", format!("{base}/{pin}"), None).await.body, json!({"ok": true}));
    assert_eq!(call_as(op.clone(), "GET", format!("{base}/{pin}"), None).await.status, StatusCode::NOT_FOUND);

    // Unknown project; archived project is read-only.
    assert_eq!(call_as(op.clone(), "GET", "/api/projects/nope/pins".into(), None).await.status, StatusCode::NOT_FOUND);
    c.engine.projects().update(&id, |p| p.archived_at = Some(chrono::Utc::now())).unwrap();
    assert_eq!(call_as(op.clone(), "GET", base.clone(), None).await.status, StatusCode::OK);
    assert_eq!(call_as(op.clone(), "POST", base.clone(), Some(json!({"ref": "https://example.com/y"}))).await.status, StatusCode::CONFLICT);
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread")]
async fn overseer_pins_need_the_prime_role() {
    let c = setup("pins-overseer", &[("op", Role::Operator), ("boss", Role::Admin)], ServerOptions { require_auth: true, ..Default::default() });
    let op = basic("op", "op-password");
    let boss = basic("boss", "boss-password");
    let r = call(&c.app, "POST", "/api/overseer/pins", &[("authorization", &op)], Some(json!({"ref": "https://github.com/o/r/issues/1"}))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(call(&c.app, "GET", "/api/overseer/pins", &[("authorization", &op)], None).await.status, StatusCode::FORBIDDEN);
    let r = call(&c.app, "POST", "/api/overseer/pins", &[("authorization", &boss)], Some(json!({"ref": "https://github.com/o/r/issues/1", "title": "Release tracker"}))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    let list = call(&c.app, "GET", "/api/overseer/pins", &[("authorization", &boss)], None).await;
    assert_eq!(list.body["pins"][0]["title"], "Release tracker");
    // Overseer-chat messages only resolve in this scope.
    let o = c.chat.chat(forge_engine::chat::OVERSEER_ID).unwrap();
    let m = o.append(LogBody::AgentText { text: "incident".into() });
    let r = call(&c.app, "POST", "/api/overseer/pins", &[("authorization", &boss)], Some(json!({"ref": format!("https://f/#/overseer?msg={}", m.seq)}))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    let id = r.body["id"].as_str().unwrap();
    assert_eq!(call(&c.app, "DELETE", &format!("/api/overseer/pins/{id}"), &[("authorization", &boss)], None).await.body, json!({"ok": true}));
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread")]
async fn github_pins_are_enriched_through_gh_and_refreshable() {
    use forge_engine::pins::github::Gh;
    use futures::future::BoxFuture;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let c = setup("pins-gh", &[("op", Role::Operator)], ServerOptions { require_auth: true, ..Default::default() });
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let id = c.engine.projects().create("Demo", None, &ws, None).unwrap().id;
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    c.engine.pins().set_gh(Gh::with_runner(Arc::new(move |args: Vec<String>| {
        counter.fetch_add(1, Ordering::SeqCst);
        let out = if args[0] == "auth" { Ok(String::new()) } else { Ok(r#"{"title":"Rework login","state":"open"}"#.to_string()) };
        Box::pin(async move { out }) as BoxFuture<'static, Result<String, String>>
    })));
    let op = basic("op", "op-password");
    let h = [("authorization", op.as_str())];
    let base = format!("/api/projects/{id}/pins");
    let r = call(&c.app, "POST", &base, &h, Some(json!({"ref": "https://github.com/o/r/pull/12"}))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    assert!(r.body.get("meta").is_none(), "the response doesn't wait for gh");
    let pin = r.body["id"].as_str().unwrap().to_string();
    // The metadata arrives in the background.
    let mut meta = json!(null);
    for _ in 0..100 {
        meta = call(&c.app, "GET", &format!("{base}/{pin}"), &h, None).await.body["meta"].clone();
        if !meta.is_null() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    assert_eq!((meta["title"].as_str(), meta["state"].as_str()), (Some("Rework login"), Some("open")), "{meta}");
    // Refresh within ten minutes is a no-op (no new gh call); other kinds of pins are left alone.
    let before = calls.load(Ordering::SeqCst);
    let r = call(&c.app, "POST", &format!("{base}/{pin}/refresh"), &h, Some(json!({}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["meta"]["title"], "Rework login");
    assert_eq!(calls.load(Ordering::SeqCst), before);
    let u = call(&c.app, "POST", &base, &h, Some(json!({"ref": "https://example.com/x"}))).await.body["id"].as_str().unwrap().to_string();
    assert!(call(&c.app, "POST", &format!("{base}/{u}/refresh"), &h, Some(json!({}))).await.body.get("meta").is_none());
    assert_eq!(call(&c.app, "POST", &format!("{base}/pin_nope/refresh"), &h, Some(json!({}))).await.status, StatusCode::NOT_FOUND);
    let _ = std::fs::remove_dir_all(&c.data);
}

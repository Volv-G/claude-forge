//! Personal API tokens over HTTP: create with a password or session, use as a bearer
//! token (no CSRF header), revoke, and the rules around them.

mod common;

use axum::http::StatusCode;
use common::*;
use forge_server::auth::Role;
use forge_server::ServerOptions;
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn api_tokens_lifecycle() {
    let c = setup("apitokens", &[("alice", Role::Admin), ("vic", Role::Viewer)], ServerOptions::default());
    let app = &c.app;
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    c.engine.projects().create("Demo", None, &ws, None).unwrap();
    let admin = basic("alice", "alice-password");

    // Create with Basic credentials.
    let r = call(app, "POST", "/api/auth/tokens", &[("authorization", &admin)], Some(json!({"name": "VS Code", "expires_days": 90}))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    let token = r.body["token"].as_str().unwrap().to_string();
    let id = r.body["info"]["id"].as_str().unwrap().to_string();
    assert!(token.starts_with("forge_pat_"));
    assert_eq!(r.body["info"]["name"], json!("VS Code"));
    assert!(r.body["info"].get("hash").is_none(), "{:?}", r.body);
    let bearer = format!("Bearer {token}");

    // Use it: reads, and state changes without the CSRF header.
    let r = call(app, "GET", "/api/projects", &[("authorization", &bearer)], None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body[0]["id"], json!("demo"));
    let me = call(app, "GET", "/api/auth/me", &[("authorization", &bearer)], None).await;
    assert_eq!(me.body["user"]["username"], json!("alice"));
    let r = call(app, "POST", "/api/projects/demo/chat", &[("authorization", &bearer)], Some(json!({"text": "hi"}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);

    // Listed (without the token), last use recorded.
    let r = call(app, "GET", "/api/auth/tokens", &[("authorization", &admin)], None).await;
    let tokens = r.body["tokens"].as_array().unwrap();
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0]["id"], json!(id));
    assert!(tokens[0]["last_used_at"].is_string());
    assert!(!r.body.to_string().contains(&token));

    // A token can't create tokens.
    let r = call(app, "POST", "/api/auth/tokens", &[("authorization", &bearer)], Some(json!({"name": "more"}))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // Bad input.
    let r = call(app, "POST", "/api/auth/tokens", &[("authorization", &admin)], Some(json!({"name": "x", "expires_days": 7}))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // A viewer creates their own (session + CSRF header); it carries the viewer role and is not alice's.
    let vic = login(app, "vic").await;
    let r = call(app, "POST", "/api/auth/tokens", &[("cookie", &vic), ("x-forge-request", "1")], Some(json!({"name": "script"}))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    assert!(r.body["info"]["expires_at"].is_null());
    let vic_bearer = format!("Bearer {}", r.body["token"].as_str().unwrap());
    let r = call(app, "POST", "/api/projects/demo/chat", &[("authorization", &vic_bearer)], Some(json!({"text": "hi"}))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "a viewer's token can't do what the viewer can't");
    let r = call(app, "DELETE", &format!("/api/auth/tokens/{id}"), &[("cookie", &vic), ("x-forge-request", "1")], None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "only the owner revokes");

    // Revoke: the token stops working.
    let r = call(app, "DELETE", &format!("/api/auth/tokens/{id}"), &[("authorization", &admin)], None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(call(app, "GET", "/api/projects", &[("authorization", &bearer)], None).await.status, StatusCode::UNAUTHORIZED);
    // An invalid bearer token is never treated as anything else.
    assert_eq!(call(app, "GET", "/api/projects", &[("authorization", "Bearer nope")], None).await.status, StatusCode::UNAUTHORIZED);

    // Removing a user revokes their tokens.
    let r = call(app, "DELETE", "/api/users/vic", &[("authorization", &admin)], None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(call(app, "GET", "/api/projects", &[("authorization", &vic_bearer)], None).await.status, StatusCode::UNAUTHORIZED);
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test]
async fn api_tokens_need_authentication_to_be_enabled() {
    let c = setup("apitokens-open", &[], ServerOptions::default());
    let r = call(&c.app, "POST", "/api/auth/tokens", &[], Some(json!({"name": "x"}))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let _ = std::fs::remove_dir_all(&c.data);
}

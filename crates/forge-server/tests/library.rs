//! The pipeline library over MCP (Prime and the overseer) and REST: owner and `shadow` rules,
//! pins, scoped references, project copies (docs/design/pipeline-library.md).

mod common;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use common::*;
use forge_server::auth::Role;
use forge_server::ServerOptions;
use serde_json::{json, Value};
use tower::ServiceExt;

/// Call one MCP tool: its parsed result text, and whether it was an error.
async fn tool(c: &Ctx, path: &str, token: &str, name: &str, args: Value) -> (Value, bool) {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = c.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 22).await.unwrap();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    let r = if v.is_array() { v[0]["result"].clone() } else { v["result"].clone() };
    let text = r["content"][0]["text"].as_str().unwrap_or_else(|| panic!("no result: {v}")).to_string();
    (serde_json::from_str(&text).unwrap_or(Value::String(text)), r["isError"] == json!(true))
}

fn leaf(name: &str) -> String {
    format!("name: {name}\ndescription: d\nnodes:\n  a: {{ task: {{ command: [echo, hi] }} }}\n")
}

fn ctx(tag: &str) -> Ctx {
    let c = setup(tag, &[("vera", Role::Viewer), ("alice", Role::Admin)], ServerOptions::default());
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    for p in ["Alpha", "Beta"] {
        c.engine.projects().create(p, None, &ws, None).unwrap();
    }
    c
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prime_and_overseer_follow_the_owner_and_shadow_rules() {
    let c = ctx("lib-mcp");
    let (alpha, beta, ov) = (c.chat.token("alpha"), c.chat.token("beta"), c.chat.token(forge_engine::chat::OVERSEER_ID));
    // Alpha's Prime publishes its own copy: alpha owns `tool-x`.
    c.engine.projects().save_pipeline("alpha", "tool-x", &leaf("tool-x")).unwrap();
    let (v, err) = tool(&c, "/mcp/alpha", &alpha, "publish_pipeline", json!({"name": "tool-x", "from_project": true, "notes": "first"})).await;
    assert!(!err, "{v}");
    assert_eq!((v["canonical"].as_str(), v["owner"].clone()), (Some("shared/tool-x@1"), json!({"project": "alpha"})));
    // Beta's Prime can't publish to it, nor delete it.
    let (v, err) = tool(&c, "/mcp/beta", &beta, "publish_pipeline", json!({"yaml": leaf("tool-x").replace("description: d", "description: e")})).await;
    assert!(err && v.as_str().unwrap().contains("owned by project `alpha`"), "{v}");
    let (v, err) = tool(&c, "/mcp/beta", &beta, "delete_shared_pipeline", json!({"name": "tool-x", "version": 1})).await;
    assert!(err && v.as_str().unwrap().contains("owned by project `alpha`"), "{v}");
    // Prime can't shadow a built-in, and has no `shadow` / `owner` arguments.
    let (v, err) = tool(&c, "/mcp/alpha", &alpha, "publish_pipeline", json!({"yaml": leaf("dev-loop")})).await;
    assert!(err && v.as_str().unwrap().contains("would hide the built-in `dev-loop`"), "{v}");
    let (v, err) = tool(&c, "/mcp/alpha", &alpha, "publish_pipeline", json!({"yaml": leaf("dev-loop"), "shadow": true})).await;
    assert!(err && v.as_str().unwrap().contains("admins and the overseer"), "{v}");
    // The overseer can publish to alpha's name, shadow a built-in and hand a name to forge.
    let (v, err) = tool(&c, "/mcp/overseer", &ov, "publish_pipeline", json!({"yaml": leaf("tool-x").replace("description: d", "description: e"), "owner": "forge"})).await;
    assert!(!err && v["version"] == 2 && v["owner"] == "forge", "{v}");
    let (v, err) = tool(&c, "/mcp/overseer", &ov, "publish_pipeline", json!({"yaml": leaf("dev-loop"), "shadow": true})).await;
    assert!(!err && v["canonical"] == "shared/dev-loop@1", "{v}");
    // Beta pins tool-x v1; Prime's list shows the pin and the shadowed built-in.
    let (v, err) = tool(&c, "/mcp/beta", &beta, "update_project", json!({"library": {"pins": {"tool-x": 1}}})).await;
    assert!(!err && v["library"]["pins"]["tool-x"] == 1, "{v}");
    let (v, err) = tool(&c, "/mcp/beta", &beta, "list_pipelines", json!({"scope": "shared"})).await;
    assert!(!err, "{v}");
    let x = v["pipelines"].as_array().unwrap().iter().find(|p| p["name"] == "tool-x").unwrap().clone();
    assert_eq!((x["version"].clone(), x["pinned"].clone(), x["latest"].clone()), (json!(1), json!(1), json!(2)));
    let (v, _) = tool(&c, "/mcp/beta", &beta, "list_pipelines", json!({"scope": "builtin"})).await;
    let dl = v["pipelines"].as_array().unwrap().iter().find(|p| p["name"] == "dev-loop").unwrap().clone();
    assert_eq!((dl["effective"].clone(), dl["shadowed_by"].clone()), (json!(false), json!("shared")));
    // get_pipeline accepts references.
    let (v, err) = tool(&c, "/mcp/beta", &beta, "get_pipeline", json!({"name": "tool-x"})).await;
    assert!(!err && v["canonical"] == "shared/tool-x@1" && v["versions"].as_array().unwrap().len() == 2, "{v}");
    let (v, err) = tool(&c, "/mcp/beta", &beta, "get_pipeline", json!({"name": "builtin/dev-loop"})).await;
    assert!(!err && v["scope"] == "builtin", "{v}");
    // The overseer can't delete a pinned version (no `force` on MCP).
    let (v, err) = tool(&c, "/mcp/overseer", &ov, "delete_shared_pipeline", json!({"name": "tool-x", "version": 1})).await;
    assert!(err && v.as_str().unwrap().contains("pinned by `beta`"), "{v}");
    let (v, err) = tool(&c, "/mcp/overseer", &ov, "list_pipelines", json!({"project": "beta", "scope": "shared"})).await;
    assert!(!err && v["pipelines"].as_array().unwrap().iter().any(|p| p["pinned"] == 1), "{v}");
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rest_publish_copy_and_delete() {
    let c = ctx("lib-rest");
    let admin = basic("alice", "alice-password");
    let viewer = basic("vera", "vera-password");
    let call_as = |method: &'static str, path: String, who: String, body: Option<Value>| {
        let app = c.app.clone();
        async move { call(&app, method, &path, &[("authorization", who.as_str())], body).await }
    };
    // Publish (admin; viewers are refused by the guard).
    let r = call_as("POST", "/api/library/shared/tool-y".into(), viewer.clone(), Some(json!({"yaml": leaf("tool-y")}))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = call_as("POST", "/api/library/shared/tool-y".into(), admin.clone(), Some(json!({"yaml": leaf("tool-y"), "notes": "n"}))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(r.body["owner"], "forge");
    let r = call_as("POST", "/api/library/shared/dev-loop".into(), admin.clone(), Some(json!({"yaml": leaf("dev-loop")}))).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    // Read the list, the meta and a version.
    let r = call_as("GET", "/api/library?project=alpha&scope=shared".into(), viewer.clone(), None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["pipelines"][0]["canonical"], "shared/tool-y@1");
    let r = call_as("GET", "/api/library/shared/tool-y".into(), viewer.clone(), None).await;
    assert_eq!((r.status, r.body["latest"].clone(), r.body["pinned_by"].clone()), (StatusCode::OK, json!(1), json!([])));
    let r = call_as("GET", "/api/library/shared/tool-y/1".into(), viewer.clone(), None).await;
    assert_eq!((r.status, r.body["canonical"].clone()), (StatusCode::OK, json!("shared/tool-y@1")));
    let r = call_as("GET", "/api/pipelines/shared%2Ftool-y%401".into(), viewer.clone(), None).await;
    assert_eq!((r.status, r.body["scope"].clone()), (StatusCode::OK, json!("shared")), "{}", r.body);
    // Copy to project (PUT), then the project copy wins over shared.
    let r = call_as("PUT", "/api/projects/alpha/pipelines/tool-y".into(), viewer.clone(), Some(json!({"yaml": leaf("tool-y")}))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = call_as("PUT", "/api/projects/alpha/pipelines/tool-y".into(), admin.clone(), Some(json!({"yaml": leaf("tool-y")}))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = call_as("GET", "/api/library?project=alpha&scope=shared".into(), viewer.clone(), None).await;
    assert_eq!(r.body["pipelines"][0]["shadowed_by"], "project");
    let r = call_as("GET", "/api/library?project=alpha&scope=project".into(), viewer.clone(), None).await;
    assert_eq!(r.body["pipelines"][0]["canonical"], "project/tool-y", "{}", r.body);
    let r = call_as("GET", "/api/projects/alpha/pipelines/builtin%2Fdev-loop".into(), viewer.clone(), None).await;
    assert_eq!((r.status, r.body["canonical"].clone()), (StatusCode::OK, json!("builtin/dev-loop")));
    // A project copy of a built-in is classified against it.
    let builtin = c.engine.builtin_library().pipeline("dev-loop").unwrap().yaml;
    let r = call_as("PUT", "/api/projects/alpha/pipelines/dev-loop".into(), admin.clone(), Some(json!({"yaml": builtin.replacen("default: \"\"", "default: \"cargo test\"", 1)}))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = call_as("GET", "/api/library?project=alpha&scope=project".into(), viewer.clone(), None).await;
    let dl = r.body["pipelines"].as_array().unwrap().iter().find(|p| p["name"] == "dev-loop").unwrap().clone();
    assert_eq!(dl["compared_to_builtin"]["status"], "defaults_only", "{dl}");
    // Delete the copy and the shared version.
    let r = call_as("DELETE", "/api/projects/alpha/pipelines/tool-y".into(), admin.clone(), None).await;
    assert_eq!(r.status, StatusCode::OK);
    let r = call_as("DELETE", "/api/library/shared/tool-y/1".into(), admin.clone(), None).await;
    assert_eq!((r.status, r.body["versions"].clone()), (StatusCode::OK, json!([1])));
    let r = call_as("DELETE", "/api/library/shared/tool-y?purge=true".into(), admin.clone(), None).await;
    assert_eq!((r.status, r.body["purged"].clone()), (StatusCode::OK, json!(true)), "{}", r.body);
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn toolchain_over_mcp_and_rest() {
    let c = ctx("lib-toolchain");
    std::fs::write(c.data.join("ws").join("go.mod"), "module x\n").unwrap();
    let alpha = c.chat.token("alpha");
    let (v, err) = tool(&c, "/mcp/alpha", &alpha, "get_toolchain", json!({})).await;
    assert!(!err && v["detected"]["ecosystem"] == "go", "{v}");
    let (v, err) = tool(&c, "/mcp/alpha", &alpha, "update_project", json!({"toolchain": {"commands": {"test": "go test -race ./..."}, "test_wrapper": "slot {{ command }}"}})).await;
    assert!(!err, "{v}");
    let test = v["effective_toolchain"]["commands"].as_array().unwrap().iter().find(|c| c["key"] == "test").unwrap().clone();
    assert_eq!((test["command"].clone(), test["source"].clone(), test["wrapped"].clone()), (json!("slot 'go test -race ./...'"), json!("setting"), json!(true)));
    let (v, err) = tool(&c, "/mcp/alpha", &alpha, "update_project", json!({"toolchain": {"commands": {"deploy": "x"}}})).await;
    assert!(err && v.as_str().unwrap().contains("unknown key `deploy`"), "{v}");
    let viewer = basic("vera", "vera-password");
    let r = call(&c.app, "GET", "/api/projects/alpha/toolchain", &[("authorization", viewer.as_str())], None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["settings"]["commands"]["test"], "go test -race ./...");
    let build = r.body["effective"]["commands"].as_array().unwrap().iter().find(|c| c["key"] == "build").unwrap().clone();
    assert_eq!((build["source"].clone(), build["command"].clone()), (json!("detected"), json!("slot 'go build ./...'")));
    let admin = basic("alice", "alice-password");
    let r = call(&c.app, "PATCH", "/api/projects/alpha", &[("authorization", admin.as_str())], Some(json!({"toolchain": {"commands": {"test": null}}}))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(c.engine.projects().get("alpha").unwrap().toolchain.commands.is_empty());
    let _ = std::fs::remove_dir_all(&c.data);
}

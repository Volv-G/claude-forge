//! Access grants over HTTP and MCP (docs/design/access-grants.md, section 9): pairing in both auth modes, the tools
//! appearing only once a helper is paired, "no grant helper connected", the MAC'd helper channel, decisions reaching a
//! blocking agent, and that nothing can approve except a helper report.

// (shared helpers: `crate::common`)

use crate::common::*;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use forge_engine::{ExecKind, StartRunRequest};
use forge_grants::channel;
use forge_server::auth::Role;
use forge_server::ServerOptions;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tower::ServiceExt;

static NONCE: AtomicU64 = AtomicU64::new(1);

fn nonce() -> String {
    format!(
        "{:032x}",
        NONCE.fetch_add(1, Ordering::SeqCst) + ((std::process::id() as u64) << 40)
    )
}

/// A helper request with valid MAC headers (or a given nonce); returns (status, body, response MAC valid).
async fn helper(
    c: &Ctx,
    key: &[u8],
    method: &str,
    path: &str,
    body: Option<Value>,
    fixed_nonce: Option<&str>,
) -> (StatusCode, Value, bool) {
    let n = fixed_nonce.map(String::from).unwrap_or_else(nonce);
    let bytes = body.map(|b| b.to_string()).unwrap_or_default().into_bytes();
    let time = chrono::Utc::now().timestamp();
    let mac = channel::request_mac(key, method, path, &n, time, &bytes);
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header(channel::NONCE_HEADER, &n)
        .header(channel::TIME_HEADER, time.to_string())
        .header(channel::MAC_HEADER, mac)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(bytes))
        .unwrap();
    let res = c.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let rmac = res
        .headers()
        .get(channel::MAC_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let out = axum::body::to_bytes(res.into_body(), 1 << 20)
        .await
        .unwrap();
    let valid =
        rmac.is_some_and(|m| channel::verify_response(key, &n, status.as_u16(), &out, &m).is_ok());
    (
        status,
        serde_json::from_slice(&out).unwrap_or(Value::Null),
        valid,
    )
}

async fn poll(c: &Ctx, key: &[u8]) -> Value {
    let (st, body, valid) = helper(c, key, "GET", "/api/grant-helper/pending", None, None).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(valid, "the response carries a valid MAC");
    body
}

async fn report(c: &Ctx, key: &[u8], id: &str, outcome: &str, extra: Value) -> (StatusCode, Value) {
    let digest = c.engine.grants().get(id).unwrap().request.digest();
    let mut body = json!({"id": id, "digest": digest, "outcome": outcome});
    for (k, v) in extra.as_object().unwrap() {
        body[k] = v.clone();
    }
    let (st, b, valid) = helper(c, key, "POST", "/api/grant-helper/report", Some(body), None).await;
    assert!(valid, "refusals are signed too: {b}");
    (st, b)
}

async fn mcp(c: &Ctx, path: &str, token: &str, method: &str, params: Value) -> Value {
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::from(
            json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string(),
        ))
        .unwrap();
    let res = c.app.clone().oneshot(req).await.unwrap();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
        .await
        .unwrap();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    if v.is_array() {
        v[0].clone()
    } else {
        v
    }
}

fn tools(resp: &Value) -> Vec<Value> {
    resp["result"]["tools"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn has(tools: &[Value], name: &str) -> bool {
    tools.iter().any(|t| t["name"] == name)
}

fn tool_text(resp: &Value) -> String {
    resp["result"]["content"][0]["text"]
        .as_str()
        .map(String::from)
        .unwrap_or_else(|| resp.to_string())
}

async fn call_tool(c: &Ctx, path: &str, token: &str, name: &str, args: Value) -> String {
    tool_text(
        &mcp(
            c,
            path,
            token,
            "tools/call",
            json!({"name": name, "arguments": args}),
        )
        .await,
    )
}

/// A running run (one slow task) whose execution plays the agent.
async fn running_exec(c: &Ctx) -> (String, String) {
    let yaml = "name: slow\nnodes:\n  wait:\n    task:\n      command: [\"powershell\", \"-NoProfile\", \"-Command\", \"Start-Sleep -Seconds 60\"]\n";
    let run = c
        .engine
        .start_run(StartRunRequest {
            yaml: Some(yaml.into()),
            project: Some("demo".into()),
            ..Default::default()
        })
        .unwrap();
    loop {
        let r = c.engine.get_run(&run.id).unwrap();
        if let Some(e) = r.executions.values().find(|e| e.kind != ExecKind::Pipeline) {
            return (run.id.clone(), e.id.clone());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn project(c: &Ctx) {
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    c.engine.projects().create("Demo", None, &ws, None).unwrap();
    c.engine
        .grants()
        .set_probe(std::sync::Arc::new(|_, _| false));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn open_mode_pairing_tools_and_the_helper_channel() {
    let c = setup("grants-flow", &[], ServerOptions::default());
    project(&c);
    let prime = c.chat.token("demo");
    let overseer = c.chat.token(forge_engine::chat::OVERSEER_ID);
    let (run_id, exec_id) = running_exec(&c).await;
    let exec = c.engine.issue_exec_token(&run_id, &exec_id);

    // Without pairing: no grant tools anywhere, and a call is refused.
    for (path, token) in [
        ("/mcp/demo", &prime),
        ("/mcp/overseer", &overseer),
        ("/mcp-human", &exec),
    ] {
        let t = tools(&mcp(&c, path, token, "tools/list", json!({})).await);
        assert!(
            !has(&t, "request_access") && !has(&t, "access_status") && !has(&t, "release_access"),
            "{path}"
        );
    }
    let text = call_tool(
        &c,
        "/mcp/demo",
        &prime,
        "request_access",
        json!({"path": r"D:\Media", "reason": "r"}),
    )
    .await;
    assert!(text.contains("no grant helper is paired"), "{text}");

    // Pairing in open mode needs the X-Forge-Request header.
    let r = call(&c.app, "POST", "/api/grant-helper/pairing", &[], None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    let r = call(
        &c.app,
        "POST",
        "/api/grant-helper/pairing",
        &[("x-forge-request", "1")],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let key = channel::parse_key(r.body["key"].as_str().unwrap()).unwrap();
    // Design 9.3: only the Forge account (plus SYSTEM and Administrators) can read the key file; no temp file is left.
    let key_file = c.data.join("grants").join("helper.key");
    assert_eq!(
        std::fs::read_to_string(&key_file).unwrap().trim(),
        r.body["key"].as_str().unwrap()
    );
    assert!(forge_engine::util::acl::other_readers(&key_file)
        .unwrap()
        .is_empty());
    assert!(!c.data.join("grants").join("helper.key.tmp").exists());
    let st = call(&c.app, "GET", "/api/grant-helper", &[], None)
        .await
        .body;
    assert_eq!(
        (st["paired"].clone(), st["connected"].clone()),
        (json!(true), json!(false))
    );

    // Paired: the three tools on every surface; `scope` only for the agent; never a decide tool.
    for (path, token, scope) in [
        ("/mcp/demo", &prime, false),
        ("/mcp/overseer", &overseer, false),
        ("/mcp-human", &exec, true),
    ] {
        let t = tools(&mcp(&c, path, token, "tools/list", json!({})).await);
        for n in ["request_access", "access_status", "release_access"] {
            assert!(has(&t, n), "{path}: {n}");
        }
        let req = t.iter().find(|x| x["name"] == "request_access").unwrap();
        assert_eq!(
            req["inputSchema"]["properties"].get("scope").is_some(),
            scope,
            "{path}"
        );
        assert!(
            !t.iter()
                .any(|x| x["name"].as_str().is_some_and(|n| n.contains("approve")
                    || n.contains("decide_access")
                    || n.contains("grant_access"))),
            "{path}"
        );
    }

    // Paired but the helper never polled: refused at once, nothing stored.
    let text = call_tool(
        &c,
        "/mcp/demo",
        &prime,
        "request_access",
        json!({"path": r"D:\Media", "reason": "r"}),
    )
    .await;
    assert_eq!(
        text,
        "No grant helper is connected; access requests can't be approved right now."
    );
    assert!(c.engine.grants().list().is_empty());

    // The helper channel: no MAC, a wrong key, a replayed nonce are refused.
    let r = call(&c.app, "GET", "/api/grant-helper/pending", &[], None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let (st, body, _) = helper(
        &c,
        &[9u8; 32],
        "GET",
        "/api/grant-helper/pending",
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], json!("stale_key"), "{body}");
    let status = call(&c.app, "GET", "/api/grant-helper", &[], None)
        .await
        .body;
    assert_eq!(
        status["last_rejected_reason"],
        json!("stale_key"),
        "{status}"
    );
    assert!(status["last_rejected_at"].is_string(), "{status}");
    let n = nonce();
    let (st, _, _) = helper(&c, &key, "GET", "/api/grant-helper/pending", None, Some(&n)).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = helper(&c, &key, "GET", "/api/grant-helper/pending", None, Some(&n)).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "replay");
    let first = poll(&c, &key).await;
    assert!(first["boot_id"].is_string() && first["pending"].as_array().unwrap().is_empty());
    let status = call(&c.app, "GET", "/api/grant-helper", &[], None)
        .await
        .body;
    assert_eq!(
        status["last_rejected_reason"],
        Value::Null,
        "a verified poll clears it"
    );
    assert_eq!(
        call(&c.app, "GET", "/api/grant-helper", &[], None)
            .await
            .body["connected"],
        json!(true)
    );

    // Prime asks (non-blocking); the helper sees it with the requester from the token.
    let text = call_tool(
        &c,
        "/mcp/demo",
        &prime,
        "request_access",
        json!({"path": r"D:\Media\Shows", "reason": "list the episodes", "minutes": 30}),
    )
    .await;
    assert!(text.starts_with("Request G1 is waiting"), "{text}");
    let p = poll(&c, &key).await;
    let item = &p["pending"][0];
    assert_eq!(
        (
            item["id"].clone(),
            item["requester"]["kind"].clone(),
            item["requester"]["project"].clone(),
            item["ttl_s"].clone()
        ),
        (json!("G1"), json!("prime"), json!("demo"), json!(1800))
    );
    assert_eq!(
        item["access"],
        json!({"kind": "fs_read", "path": r"D:\Media\Shows"})
    );
    // Prime can't ask for "this run only".
    let text = call_tool(
        &c,
        "/mcp/demo",
        &prime,
        "request_access",
        json!({"path": r"D:\x", "reason": "r", "scope": "run"}),
    )
    .await;
    assert!(text.contains("only for pipeline agents"), "{text}");
    // A forbidden path is refused with the reason, without reaching the helper.
    let text = call_tool(
        &c,
        "/mcp/demo",
        &prime,
        "request_access",
        json!({"path": r"C:\Users\someone", "reason": "r"}),
    )
    .await;
    assert!(
        text.starts_with(r"Refused: C:\Users\someone is a profile root"),
        "{text}"
    );

    // A report with a wrong digest is refused; the right one is recorded with the resolved path.
    let (st, b, _) = helper(
        &c,
        &key,
        "POST",
        "/api/grant-helper/report",
        Some(json!({"id": "G1", "digest": "00", "outcome": "approved"})),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{b}");
    let (st, b) = report(
        &c,
        &key,
        "G1",
        "approved",
        json!({"resolved_path": r"D:\Media\Shows", "duration_s": 1800}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    let (st, _) = report(&c, &key, "G1", "applied", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let g = c.engine.grants().get("G1").unwrap();
    assert_eq!(
        (g.status.as_str(), g.request.resolved_path.as_deref()),
        ("applied", Some(r"D:\Media\Shows"))
    );
    let text = call_tool(
        &c,
        "/mcp/demo",
        &prime,
        "access_status",
        json!({"grant_id": "G1"}),
    )
    .await;
    assert!(text.contains("applied"), "{text}");

    // An agent blocks until the decision (shown as waiting for the human).
    let (c2, exec2) = (c.app.clone(), exec.clone());
    let waiter = tokio::spawn(async move {
        let req = Request::builder()
            .method("POST")
            .uri("/mcp-human")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {exec2}"))
            .body(Body::from(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "request_access", "arguments": {"path": r"D:\Media\Out", "mode": "write", "reason": "save the list", "scope": "run"}}}).to_string()))
            .unwrap();
        let res = c2.oneshot(req).await.unwrap();
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        serde_json::from_slice::<Value>(&bytes).unwrap()
    });
    let id = loop {
        let p = poll(&c, &key).await;
        if let Some(i) = p["pending"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["requester"]["kind"] == "exec")
        {
            assert_eq!(i["scope"], json!("run"));
            assert_eq!(i["requester"]["exec_id"], json!(exec_id));
            break i["id"].as_str().unwrap().to_string();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let (st, _) = report(&c, &key, &id, "denied", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let resp = tokio::time::timeout(Duration::from_secs(10), waiter)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tool_text(&resp), format!("Denied by the user ({id})."));

    // Revoke from the UI reaches the helper; there is no approve route, also in open mode.
    let r = call(&c.app, "POST", "/api/grants/G1/revoke", &[], None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(
        poll(&c, &key).await["revoke"][0],
        json!({"id": "G1", "trigger": "user"})
    );
    for path in ["/api/grants/G1/approve", "/api/grants/G1/decide"] {
        let r = call(&c.app, "POST", path, &[], Some(json!({}))).await;
        assert!(
            matches!(r.status.as_u16(), 404 | 405),
            "{path}: {}",
            r.status
        );
    }
    let r = call(&c.app, "GET", "/api/grants?status=active", &[], None).await;
    assert_eq!(r.body["grants"].as_array().unwrap().len(), 1);
    let r = call(&c.app, "GET", "/api/grants/audit?project=demo", &[], None).await;
    assert!(r.body["records"].as_array().unwrap().len() >= 6);

    // Unpairing with an active grant: tools disappear, the helper may still poll to remove it.
    let r = call(&c.app, "DELETE", "/api/grant-helper/pairing", &[], None).await;
    assert_eq!(r.body["revoking"], json!(1));
    assert!(!has(
        &tools(&mcp(&c, "/mcp/demo", &prime, "tools/list", json!({})).await),
        "request_access"
    ));
    let p = poll(&c, &key).await;
    assert!(
        p["pending"].as_array().unwrap().is_empty() && p["revoke"].as_array().unwrap().len() == 1
    );
    let (st, _) = report(&c, &key, "G1", "revoked", json!({"trigger": "user"})).await;
    assert_eq!(st, StatusCode::OK);
    // Once nothing is active the key is gone.
    let (st, _, _) = helper(&c, &key, "GET", "/api/grant-helper/pending", None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let _ = c.engine.cancel_run(&run_id, "test");
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pairing_with_users_needs_an_admin_browser_session() {
    let c = setup(
        "grants-pairing",
        &[("opie", Role::Operator), ("alice", Role::Admin)],
        ServerOptions::default(),
    );
    let admin = basic("alice", "alice-password");
    // Basic (and API tokens) are refused, even for an admin.
    let r = call(
        &c.app,
        "POST",
        "/api/grant-helper/pairing",
        &[("authorization", &admin), ("x-forge-request", "1")],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // An operator's session: not an admin.
    let op = login(&c.app, "opie").await;
    let r = call(
        &c.app,
        "POST",
        "/api/grant-helper/pairing",
        &[("cookie", &op), ("x-forge-request", "1")],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // An admin's session without the CSRF header: refused; with it: the key.
    let s = login(&c.app, "alice").await;
    let r = call(
        &c.app,
        "POST",
        "/api/grant-helper/pairing",
        &[("cookie", &s)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = call(
        &c.app,
        "POST",
        "/api/grant-helper/pairing",
        &[("cookie", &s), ("x-forge-request", "1")],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["key"].as_str().unwrap().len(), 64);
    // Operators see grants (decided choice 6) but can't deny.
    let r = call(&c.app, "GET", "/api/grants", &[("cookie", &op)], None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["helper"]["paired"], json!(true));
    let r = call(
        &c.app,
        "POST",
        "/api/grants/G1/deny",
        &[("cookie", &op), ("x-forge-request", "1")],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let _ = std::fs::remove_dir_all(&c.data);
}

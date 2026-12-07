//! Screenshots through the server (docs/screenshots.md) without a browser: a fake capturer records
//! each capture request and returns a fixed PNG. Covers the capture token (role, read-only, expiry,
//! revocation, the marker), the REST routes, quotas and the MCP result shape.

mod common;

use common::*;
use forge_engine::screenshot::{CaptureConfig, CaptureError, CaptureRequest, CaptureResult, Capturer, Partial, Phase};
use forge_server::auth::{CaptureGrant, Role};
use forge_server::ServerOptions;
use futures::future::BoxFuture;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;

/// A PNG-looking blob with a valid IHDR.
fn png(w: u32, h: u32) -> Vec<u8> {
    let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
    v.extend_from_slice(&13u32.to_be_bytes());
    v.extend_from_slice(b"IHDR");
    v.extend_from_slice(&w.to_be_bytes());
    v.extend_from_slice(&h.to_be_bytes());
    v.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    v
}

#[derive(Clone, Copy)]
enum Mode {
    Ok,
    Busy,
    Timeout,
}

/// Records the request and the grant its token stood for while the capture ran.
struct FakeCapturer {
    auth: Arc<forge_server::auth::Auth>,
    mode: Mutex<Mode>,
    seen: Mutex<Vec<(CaptureRequest, Option<CaptureGrant>)>>,
}

impl Capturer for FakeCapturer {
    fn capture(&self, req: CaptureRequest) -> BoxFuture<'_, Result<CaptureResult, CaptureError>> {
        Box::pin(async move {
            let token = req.origin_headers.iter().find(|(k, _)| k == "Authorization").map(|(_, v)| v.trim_start_matches("Bearer ").to_string());
            let grant = token.and_then(|t| self.auth.captures.lookup(&t));
            self.seen.lock().unwrap().push((req, grant));
            match *self.mode.lock().unwrap() {
                Mode::Ok => Ok(CaptureResult {
                    png: png(1280, 1600),
                    width: 1280,
                    height: 1600,
                    scale_used: 1.0,
                    agent_png: Some(png(800, 1000)),
                    agent_size: Some((800, 1000)),
                    blocked: vec!["https://example.com/x.js".into()],
                    closed_targets: vec![],
                    final_url: "http://127.0.0.1:7399/#/".into(),
                    console_errors: vec![],
                }),
                Mode::Busy => Err(CaptureError::Busy),
                Mode::Timeout => Err(CaptureError::Timeout {
                    phase: Phase::Navigate,
                    partial: Partial { blocked: vec!["https://cdn.example/a.js".into()], ..Default::default() },
                }),
            }
        })
    }
    fn config(&self) -> CaptureConfig {
        CaptureConfig::default()
    }
}

fn fake(c: &Ctx) -> Arc<FakeCapturer> {
    let f = Arc::new(FakeCapturer { auth: c.auth.clone(), mode: Mutex::new(Mode::Ok), seen: Mutex::new(vec![]) });
    c.engine.set_capturer(f.clone());
    c.engine.set_mcp_base("http://127.0.0.1:7399".into());
    f
}

fn project(c: &Ctx, tag: &str) -> String {
    let ws = c.data.join(format!("ws-{tag}"));
    std::fs::create_dir_all(&ws).unwrap();
    let p = c.engine.projects().create(&format!("Demo {tag}"), None, &ws, None).unwrap();
    p.id
}

fn grant(user: &str, role: Role, nonce: &str) -> CaptureGrant {
    CaptureGrant { username: user.into(), role, nonce: nonce.into() }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn capture_tokens_are_read_only_and_bound_to_their_marker() {
    let c = setup("cap-token", &[("alice", Role::Admin), ("vera", Role::Viewer)], ServerOptions::default());
    let token = c.auth.captures.issue(grant("vera", Role::Viewer, "n1"), Duration::from_secs(60));
    let bearer = format!("Bearer {token}");
    let ua = "Mozilla/5.0 Chrome/131.0.0.0 ForgeCapture/n1";
    let h = [("authorization", bearer.as_str()), ("user-agent", ua)];
    // Reads as the granted user and role.
    let r = call(&c.app, "GET", "/api/runs", &h, None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let me = call(&c.app, "GET", "/api/auth/me", &h, None).await;
    assert_eq!(me.body["user"]["username"], "vera", "{:?}", me.body);
    // Never writes, also where no role is checked.
    assert_eq!(call(&c.app, "POST", "/api/runs", &h, Some(json!({}))).await.status, StatusCode::FORBIDDEN);
    assert_eq!(call(&c.app, "POST", "/api/auth/logout", &h, None).await.status, StatusCode::FORBIDDEN);
    // The marker: no token, or a token of another capture → 403, before any route.
    for path in ["/api/runs", "/", "/p/some-page", "/api/health"] {
        assert_eq!(call(&c.app, "GET", path, &[("user-agent", ua)], None).await.status, StatusCode::FORBIDDEN, "{path} without a token");
    }
    let other = format!("Bearer {}", c.auth.captures.issue(grant("vera", Role::Viewer, "n2"), Duration::from_secs(60)));
    assert_eq!(call(&c.app, "GET", "/api/runs", &[("authorization", &other), ("user-agent", ua)], None).await.status, StatusCode::FORBIDDEN);
    // The MCP endpoints don't take capture tokens.
    assert_eq!(
        call(&c.app, "POST", "/mcp-human", &[("authorization", &bearer)], Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))).await.status,
        StatusCode::UNAUTHORIZED
    );
    let p = project(&c, "mcp");
    assert_eq!(
        call(&c.app, "POST", &format!("/mcp/{p}"), &[("authorization", &bearer)], Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    // Revoked → refused, never open mode.
    c.auth.captures.revoke(&token);
    assert_eq!(call(&c.app, "GET", "/api/runs", &[("authorization", &bearer)], None).await.status, StatusCode::UNAUTHORIZED);
    // Expired.
    let short = c.auth.captures.issue(grant("vera", Role::Viewer, "n3"), Duration::from_millis(50));
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(call(&c.app, "GET", "/api/runs", &[("authorization", &format!("Bearer {short}"))], None).await.status, StatusCode::UNAUTHORIZED);
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_mode_capture_tokens_are_read_only_and_markers_need_them() {
    let c = setup("cap-open", &[], ServerOptions::default());
    let token = c.auth.captures.issue(grant("local", Role::Admin, "n1"), Duration::from_secs(60));
    let bearer = format!("Bearer {token}");
    assert_eq!(call(&c.app, "GET", "/api/runs", &[("authorization", &bearer)], None).await.status, StatusCode::OK);
    assert_eq!(call(&c.app, "POST", "/api/runs", &[("authorization", &bearer)], Some(json!({}))).await.status, StatusCode::FORBIDDEN);
    // A forged capture token is refused, not served as `local`.
    assert_eq!(call(&c.app, "GET", "/api/runs", &[("authorization", "Bearer forge_cap_nope")], None).await.status, StatusCode::UNAUTHORIZED);
    // Without a token, a request from a capture browser gets 403 even in open mode.
    assert_eq!(call(&c.app, "GET", "/api/runs", &[("user-agent", "X ForgeCapture/n1")], None).await.status, StatusCode::FORBIDDEN);
    assert_eq!(call(&c.app, "GET", "/api/runs", &[("authorization", &bearer), ("user-agent", "X ForgeCapture/n1")], None).await.status, StatusCode::OK);
    // Plain requests are unaffected.
    assert_eq!(call(&c.app, "GET", "/api/runs", &[], None).await.status, StatusCode::OK);
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rest_captures_use_the_callers_own_identity_and_are_stored() {
    let c = setup("cap-rest", &[("alice", Role::Admin), ("opie", Role::Operator), ("vera", Role::Viewer)], ServerOptions::default());
    let f = fake(&c);
    let p = project(&c, "rest");
    let op = basic("opie", "opie-password");
    let r = call(
        &c.app,
        "POST",
        &format!("/api/projects/{p}/screenshots"),
        &[("authorization", &op)],
        Some(json!({"route": "#/runs", "crop": ".x", "title": "Runs"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    let id = r.body["shot"]["id"].as_str().unwrap().to_string();
    assert_eq!(r.body["shot"]["by"], "opie");
    assert_eq!(r.body["blocked"], json!(["https://example.com/x.js"]));
    {
        let seen = f.seen.lock().unwrap();
        let (req, g) = seen.last().unwrap();
        assert_eq!(req.url, "http://127.0.0.1:7399/#/runs");
        assert_eq!(req.allowed_origin.to_string(), "http://127.0.0.1:7399");
        assert!(!req.agent_copy, "REST callers get the stored image only");
        assert_eq!(req.options.max_height, 4000);
        let g = g.as_ref().expect("the token was live during the capture");
        assert_eq!((g.username.as_str(), g.role, g.nonce.as_str()), ("opie", Role::Operator, req.marker_nonce.as_str()));
        // Revoked afterwards.
        let t = req.origin_headers[0].1.trim_start_matches("Bearer ");
        assert!(c.auth.captures.lookup(t).is_none());
    }
    // Viewers can't take screenshots (a POST), but can see them.
    let viewer = basic("vera", "vera-password");
    assert_eq!(
        call(&c.app, "POST", &format!("/api/projects/{p}/screenshots"), &[("authorization", &viewer)], Some(json!({"route": "#/"}))).await.status,
        StatusCode::FORBIDDEN
    );
    let list = call(&c.app, "GET", &format!("/api/projects/{p}/screenshots"), &[("authorization", &viewer)], None).await;
    assert_eq!(list.body["screenshots"][0]["shot"]["id"], json!(id));
    assert_eq!(list.body["screenshots"][0]["url"], json!(format!("api/projects/{p}/screenshots/{id}.png")));
    // Pinnable: `screenshot:<scope>/<id>` (and the short form in a project); the href is the image.
    let r = call(&c.app, "POST", &format!("/api/projects/{p}/pins"), &[("authorization", &op)], Some(json!({"ref": format!("screenshot:{p}/{id}")}))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    assert_eq!(r.body["target"]["kind"], "screenshot");
    assert_eq!(r.body["title"], "Runs");
    assert_eq!(r.body["href"], json!(format!("api/projects/{p}/screenshots/{id}.png")));
    assert_eq!(r.body["missing"], false);
    let r = call(&c.app, "POST", &format!("/api/projects/{p}/pins"), &[("authorization", &op)], Some(json!({"ref": format!("screenshot:{id}")}))).await;
    assert_eq!(r.status, StatusCode::OK, "the same target: {:?}", r.body);
    let r = call(
        &c.app,
        "POST",
        &format!("/api/projects/{p}/pins"),
        &[("authorization", &op)],
        Some(json!({"ref": "screenshot:123e4567-e89b-12d3-a456-426614174000"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{:?}", r.body);
    let r =
        call(&c.app, "POST", &format!("/api/projects/{p}/pins"), &[("authorization", &op)], Some(json!({"ref": format!("screenshot:_overseer/{id}")}))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    // The run routes check the run.
    assert_eq!(call(&c.app, "GET", &format!("/api/runs/%2E%2E/screenshots/{id}.png"), &[("authorization", &viewer)], None).await.status, StatusCode::NOT_FOUND);
    let img = call(&c.app, "GET", &format!("/api/projects/{p}/screenshots/{id}.png"), &[("authorization", &viewer)], None).await;
    assert_eq!(img.status, StatusCode::OK);
    assert_eq!(
        call(&c.app, "GET", &format!("/api/projects/{p}/screenshots/nope.png"), &[("authorization", &viewer)], None).await.status,
        StatusCode::NOT_FOUND
    );
    // Bad targets.
    for bad in [
        json!({}),
        json!({"route": "https://example.com/"}),
        json!({"route": "//evil"}),
        json!({"route": "#/", "instance": "ai-1"}),
        json!({"route": "#/", "bogus": 1}),
        json!({"instance": "ai-nope"}),
    ] {
        let r = call(&c.app, "POST", &format!("/api/projects/{p}/screenshots"), &[("authorization", &op)], Some(bad.clone())).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}: {:?}", r.body);
    }
    // Capture failures map to statuses with their partial results.
    *f.mode.lock().unwrap() = Mode::Timeout;
    let r = call(&c.app, "POST", &format!("/api/projects/{p}/screenshots"), &[("authorization", &op)], Some(json!({"route": "#/"}))).await;
    assert_eq!(r.status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(r.body["blocked"], json!(["https://cdn.example/a.js"]));
    *f.mode.lock().unwrap() = Mode::Busy;
    let r = call(&c.app, "POST", &format!("/api/projects/{p}/screenshots"), &[("authorization", &op)], Some(json!({"route": "#/"}))).await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(c.engine.shots().list(&forge_engine::screenshot::store::ShotScope::Project(p.clone()), 100).len(), 1, "failures aren't stored");
    let _ = std::fs::remove_dir_all(&c.data);
}

/// The text block of an MCP tool result.
fn tool_result(body: &Value) -> (&Value, bool) {
    (&body["result"]["content"], body["result"]["isError"].as_bool().unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn primes_screenshot_returns_an_image_and_lands_in_the_transcript() {
    let c = setup("cap-mcp", &[], ServerOptions::default());
    let f = fake(&c);
    let p = project(&c, "mcp");
    let token = format!("Bearer {}", c.chat.token(&p));
    let call_tool = |args: Value| {
        let (app, token, p) = (c.app.clone(), token.clone(), p.clone());
        async move {
            call(
                &app,
                "POST",
                &format!("/mcp/{p}"),
                &[("authorization", &token)],
                Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "screenshot", "arguments": args}})),
            )
            .await
        }
    };
    let r = call_tool(json!({"route": "#/runs"})).await;
    let (content, is_error) = tool_result(&r.body);
    assert!(!is_error, "{:?}", r.body);
    assert_eq!(content[0]["type"], "image");
    assert_eq!(content[0]["mimeType"], "image/png");
    use base64::Engine as _;
    let data = base64::engine::general_purpose::STANDARD.decode(content[0]["data"].as_str().unwrap()).unwrap();
    assert_eq!(data, png(800, 1000), "the agent gets its own, smaller copy");
    let text: Value = serde_json::from_str(content[1]["text"].as_str().unwrap()).unwrap();
    assert!(text["url"].as_str().unwrap().starts_with(&format!("api/projects/{p}/screenshots/")));
    assert_eq!(text["agent_size"], json!([800, 1000]));
    {
        let seen = f.seen.lock().unwrap();
        let (req, g) = seen.last().unwrap();
        assert!(req.agent_copy);
        assert_eq!(req.options.max_height, 1600);
        let g = g.as_ref().unwrap();
        assert_eq!((g.username.clone(), g.role), (format!("prime:{p}"), Role::Admin));
    }
    let (_, entries) = c.chat.entries(&p).unwrap();
    assert!(entries.iter().any(|e| matches!(&e.body, forge_engine::LogBody::Screenshot { url, .. } if url.contains("/screenshots/"))));
    // Failures are an isError text, never a hung call.
    *f.mode.lock().unwrap() = Mode::Busy;
    let r = call_tool(json!({"route": "#/"})).await;
    let (content, is_error) = tool_result(&r.body);
    assert!(is_error);
    assert!(content[0]["text"].as_str().unwrap().contains("capacity busy"));
    *f.mode.lock().unwrap() = Mode::Timeout;
    let r = call_tool(json!({"route": "#/"})).await;
    let (content, is_error) = tool_result(&r.body);
    assert!(is_error);
    let t = content[0]["text"].as_str().unwrap();
    assert!(t.contains("timed out while loading the page") && t.contains("cdn.example"), "{t}");
    let _ = std::fs::remove_dir_all(&c.data);
}

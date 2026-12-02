//! HTTP-level tests of the trigger API and the public webhook endpoint.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use base64::Engine as _;
use forge_engine::{Engine, EngineConfig};
use forge_server::auth::{Auth, Role};
use forge_server::{router, ServerOptions};
use serde_json::{json, Value};
use std::path::PathBuf;
use tower::ServiceExt;

const QUICK: &str = "name: quick\ninputs:\n  - name: x\n    type: string\n    default: none\nnodes:\n  a:\n    task:\n      command: [\"powershell\", \"-NoProfile\", \"-Command\", \"exit 0\"]\n";

struct Ctx {
    app: Router,
    engine: Engine,
    data: PathBuf,
}

impl Drop for Ctx {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.data);
    }
}

fn setup(tag: &str, users: &[(&str, Role)], require_auth: bool) -> Ctx {
    let data = std::env::temp_dir().join(format!("forge-trig-http-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let engine = Engine::new(EngineConfig {
        data_dir: data.clone(),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: Some(data.join("no-claude")),
        max_parallel_agents: 1,
        max_parallel_tasks: 2,
        strip_api_key: true,
        default_workspace: std::env::temp_dir(),
    })
    .unwrap();
    let ws = data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let p = engine.projects().create("Demo", None, &ws, None).unwrap();
    engine.projects().save_pipeline(&p.id, "quick", QUICK).unwrap();
    let opts = ServerOptions { require_auth, ..Default::default() };
    let auth = Auth::new(&data, opts.require_auth, false);
    for (name, role) in users {
        auth.users.add(name, &format!("{name}-password"), *role).unwrap();
    }
    Ctx { app: router(engine.clone(), auth, opts), engine, data }
}

struct Resp {
    status: StatusCode,
    body: Value,
}

async fn call(app: &Router, method: &str, path: &str, headers: &[(&str, &str)], body: Option<Vec<u8>>, ct: &str) -> Resp {
    let mut req = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let req = match body {
        Some(b) => req.header(header::CONTENT_TYPE, ct).body(Body::from(b)),
        None => req.body(Body::empty()),
    }
    .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
    Resp { status, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null) }
}

async fn api(app: &Router, method: &str, path: &str, headers: &[(&str, &str)], body: Option<Value>) -> Resp {
    call(app, method, path, headers, body.map(|b| b.to_string().into_bytes()), "application/json").await
}

fn basic(user: &str) -> String {
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{user}-password")))
}

#[tokio::test(flavor = "multi_thread")]
async fn api_crud_secrets_and_history() {
    let c = setup("crud", &[], false);
    let base = "/api/projects/demo/triggers";
    let hook = json!({"name": "Push", "source": {"kind": "webhook"}, "target": {"kind": "run", "pipeline": "quick", "arguments": {"x": "{{ body.ref }}"}}, "overlap": "parallel"});
    let r = api(&c.app, "POST", base, &[], Some(hook)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    let secret = r.body["trigger"]["source"]["secret"].as_str().unwrap().to_string();
    assert!(secret.len() >= 64, "the secret is shown in full on create");
    assert_eq!(r.body["trigger"]["id"], "push");
    // Reads mask it.
    let r = api(&c.app, "GET", base, &[], None).await;
    assert_eq!(r.status, StatusCode::OK);
    let masked = r.body["triggers"][0]["source"]["secret"].as_str().unwrap();
    assert!(masked.starts_with('…') && !masked.contains(&secret));
    assert_eq!(r.body["triggers"][0]["webhook_path"], "hooks/demo/push");
    let r = api(&c.app, "GET", &format!("{base}/push"), &[], None).await;
    assert!(!r.body.to_string().contains(&secret));
    // Validation errors are 400 with the message; unknown ids 404; duplicates 409.
    let r = api(&c.app, "POST", base, &[], Some(json!({"name": "x", "source": {"kind": "schedule", "cron": "nope"}, "target": {"kind": "prime", "message": "m"}}))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body["error"].as_str().unwrap().contains("invalid cron `nope`"));
    assert_eq!(api(&c.app, "GET", &format!("{base}/zzz"), &[], None).await.status, StatusCode::NOT_FOUND);
    assert_eq!(api(&c.app, "GET", "/api/projects/zzz/triggers", &[], None).await.status, StatusCode::NOT_FOUND);
    let r = api(&c.app, "POST", base, &[], Some(json!({"id": "push", "name": "x", "source": {"kind": "manual"}, "target": {"kind": "prime", "message": "m"}}))).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    // Manual fire with a test payload; history shows it.
    let r = api(&c.app, "POST", &format!("{base}/push/fire"), &[], Some(json!({"payload": {"ref": "refs/heads/main"}}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["outcome"]["status"], "started");
    let run = c.engine.get_run(r.body["outcome"]["run_id"].as_str().unwrap()).unwrap();
    assert_eq!(run.arguments["x"], "refs/heads/main");
    let r = api(&c.app, "GET", &format!("{base}/push/history"), &[], None).await;
    assert_eq!(r.body["history"].as_array().unwrap().len(), 1);
    assert_eq!(r.body["history"][0]["source"]["kind"], "manual");
    // Update (pause), regenerate the secret (shown in full), delete.
    let r = api(&c.app, "PATCH", &format!("{base}/push"), &[], Some(json!({"enabled": false}))).await;
    assert_eq!(r.body["trigger"]["enabled"], false);
    let r = api(&c.app, "POST", &format!("{base}/push/secret"), &[], None).await;
    let new_secret = r.body["trigger"]["source"]["secret"].as_str().unwrap();
    assert!(new_secret.len() >= 64 && new_secret != secret);
    assert_eq!(api(&c.app, "DELETE", &format!("{base}/push"), &[], None).await.status, StatusCode::OK);
    assert_eq!(api(&c.app, "DELETE", &format!("{base}/push"), &[], None).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn roles_viewer_reads_prime_role_changes() {
    let c = setup("roles", &[("ann", Role::Admin), ("olly", Role::Operator), ("vic", Role::Viewer)], true);
    let base = "/api/projects/demo/triggers";
    let body = json!({"name": "T", "source": {"kind": "manual"}, "target": {"kind": "prime", "message": "hi"}});
    let admin = basic("ann");
    assert_eq!(api(&c.app, "POST", base, &[], Some(body.clone())).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(api(&c.app, "POST", base, &[("authorization", &basic("olly"))], Some(body.clone())).await.status, StatusCode::FORBIDDEN);
    assert_eq!(api(&c.app, "POST", base, &[("authorization", &admin)], Some(body)).await.status, StatusCode::CREATED);
    assert_eq!(api(&c.app, "GET", base, &[("authorization", &basic("vic"))], None).await.status, StatusCode::OK);
    assert_eq!(api(&c.app, "GET", &format!("{base}/t/history"), &[("authorization", &basic("vic"))], None).await.status, StatusCode::OK);
    for (m, p) in [("POST", "/t/fire"), ("POST", "/t/secret"), ("PATCH", "/t"), ("DELETE", "/t")] {
        let r = api(&c.app, m, &format!("{base}{p}"), &[("authorization", &basic("olly"))], Some(json!({}))).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {p}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn webhook_endpoint_is_public_and_protected_by_the_secret() {
    // Authentication on and no session: the hook still works with the secret, /api does not.
    let c = setup("hook", &[("ann", Role::Admin)], true);
    let admin = basic("ann");
    let hook = json!({"name": "Hook", "source": {"kind": "webhook", "github_secret": "ghs"}, "overlap": "parallel", "target": {"kind": "run", "pipeline": "quick", "arguments": {"x": "{{ body.n }}-{{ query.b }}"}}});
    let r = api(&c.app, "POST", "/api/projects/demo/triggers", &[("authorization", &admin)], Some(hook)).await;
    let secret = r.body["trigger"]["source"]["secret"].as_str().unwrap().to_string();
    assert_eq!(api(&c.app, "GET", "/api/projects/demo/triggers", &[], None).await.status, StatusCode::UNAUTHORIZED);
    let url = "/hooks/demo/hook";
    let json_body = br#"{"n": 5}"#.to_vec();
    // No / wrong credential: 401.
    assert_eq!(call(&c.app, "POST", url, &[], Some(json_body.clone()), "application/json").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(call(&c.app, "POST", url, &[("x-forge-secret", "nope")], Some(json_body.clone()), "application/json").await.status, StatusCode::UNAUTHORIZED);
    // Secret via header, bearer and query: 202 with the run id; arguments are rendered from body and query.
    let r = call(&c.app, "POST", "/hooks/demo/hook?b=main", &[("x-forge-secret", &secret), ("x-forwarded-for", "203.0.113.5")], Some(json_body.clone()), "application/json").await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.body);
    assert_eq!(r.body["outcome"], "started");
    let run = c.engine.get_run(r.body["run_id"].as_str().unwrap()).unwrap();
    assert_eq!(run.arguments["x"], "5-main");
    assert!(!r.body.to_string().contains(&secret), "secrets are never echoed");
    let bearer = format!("Bearer {secret}");
    assert_eq!(call(&c.app, "POST", url, &[("authorization", &bearer)], Some(json_body.clone()), "application/json").await.status, StatusCode::ACCEPTED);
    assert_eq!(call(&c.app, "POST", &format!("{url}?secret={secret}"), &[], Some(json_body.clone()), "application/json").await.status, StatusCode::ACCEPTED);
    // GitHub signature instead of the secret.
    use hmac::{Hmac, Mac};
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(b"ghs").unwrap();
    mac.update(&json_body);
    let sig = format!("sha256={}", mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>());
    assert_eq!(call(&c.app, "POST", url, &[("x-hub-signature-256", &sig)], Some(json_body.clone()), "application/json").await.status, StatusCode::ACCEPTED);
    assert_eq!(call(&c.app, "POST", url, &[("x-hub-signature-256", &sig)], Some(b"{\"n\": 6}".to_vec()), "application/json").await.status, StatusCode::UNAUTHORIZED);
    // Plain text body; invalid JSON with a json content type: 400.
    assert_eq!(call(&c.app, "POST", url, &[("x-forge-secret", &secret)], Some(b"hello".to_vec()), "text/plain").await.status, StatusCode::ACCEPTED);
    assert_eq!(call(&c.app, "POST", url, &[("x-forge-secret", &secret)], Some(b"{oops".to_vec()), "application/json").await.status, StatusCode::BAD_REQUEST);
    // Body limit: 1 MB.
    let big = vec![b'a'; 1024 * 1024 + 10];
    assert_eq!(call(&c.app, "POST", url, &[("x-forge-secret", &secret)], Some(big), "text/plain").await.status, StatusCode::PAYLOAD_TOO_LARGE);
    let ok = vec![b'a'; 1024 * 1000];
    assert_eq!(call(&c.app, "POST", url, &[("x-forge-secret", &secret)], Some(ok), "text/plain").await.status, StatusCode::ACCEPTED);
    // Unknown trigger / project: 404. Only POST exists.
    assert_eq!(call(&c.app, "POST", "/hooks/demo/none", &[("x-forge-secret", &secret)], Some(vec![]), "text/plain").await.status, StatusCode::NOT_FOUND);
    assert_eq!(call(&c.app, "POST", "/hooks/nope/hook", &[("x-forge-secret", &secret)], Some(vec![]), "text/plain").await.status, StatusCode::NOT_FOUND);
    assert_eq!(call(&c.app, "GET", url, &[("x-forge-secret", &secret)], None, "").await.status, StatusCode::METHOD_NOT_ALLOWED);
    // Paused: 409; a regenerated secret invalidates the old one.
    api(&c.app, "PATCH", "/api/projects/demo/triggers/hook", &[("authorization", &admin)], Some(json!({"enabled": false}))).await;
    assert_eq!(call(&c.app, "POST", url, &[("x-forge-secret", &secret)], Some(vec![]), "text/plain").await.status, StatusCode::CONFLICT);
    api(&c.app, "PATCH", "/api/projects/demo/triggers/hook", &[("authorization", &admin)], Some(json!({"enabled": true}))).await;
    api(&c.app, "POST", "/api/projects/demo/triggers/hook/secret", &[("authorization", &admin)], None).await;
    assert_eq!(call(&c.app, "POST", url, &[("x-forge-secret", &secret)], Some(vec![]), "text/plain").await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread")]
async fn webhook_rate_limit_is_429() {
    let c = setup("rate", &[], false);
    let r = api(&c.app, "POST", "/api/projects/demo/triggers", &[], Some(json!({"name": "R", "source": {"kind": "webhook"}, "target": {"kind": "prime", "message": "m"}}))).await;
    let secret = r.body["trigger"]["source"]["secret"].as_str().unwrap().to_string();
    let mut statuses = vec![];
    for _ in 0..62 {
        statuses.push(call(&c.app, "POST", "/hooks/demo/r", &[("x-forge-secret", &secret)], Some(vec![]), "text/plain").await.status);
    }
    assert_eq!(statuses.iter().filter(|s| **s == StatusCode::ACCEPTED).count(), 60);
    assert_eq!(statuses[60], StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(statuses[61], StatusCode::TOO_MANY_REQUESTS);
}

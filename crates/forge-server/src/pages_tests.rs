//! HTTP, security and MCP tests of interactive pages.

use super::*;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Request};
use forge_engine::events::Actor;
use forge_engine::{Engine, EngineConfig, ExecKind, StartRunRequest};
use std::time::Duration;
use tower::ServiceExt;

struct Env {
    app: axum::Router,
    s: AppState,
    dir: std::path::PathBuf,
}

const SRC: &str = "import { Ask, Button } from 'forge';\nexport default function Page() { return <div><Ask id=\"q1\" prompt=\"?\" /><Button event=\"go\">Go</Button></div>; }";

/// The router and `s` share the engine (hence the same disk); pages are stateless
/// apart from the rate limiter, so both views agree.
fn env() -> Env {
    let dir = std::env::temp_dir().join(format!("forge-pages-http-{}", rand::random::<u32>()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let engine = Engine::new(EngineConfig {
        data_dir: dir.join("data"),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: None,
        max_parallel_agents: 1,
        max_parallel_tasks: 2,
        strip_api_key: true,
        default_workspace: dir.clone(),
    })
    .unwrap();
    engine.projects().create("Demo", None, &dir, None).unwrap();
    let chat = forge_engine::chat::ChatManager::new(engine.clone());
    let auth = crate::auth::Auth::new(&dir.join("data"), false, false);
    let app = crate::router_with(engine.clone(), auth.clone(), crate::ServerOptions::default(), chat.clone());
    let s = AppState::new(engine, auth, crate::ServerOptions::default(), chat);
    Env { app, s, dir }
}

impl Env {
    async fn req(&self, method: &str, path: &str, body: Option<Value>, headers: &[(&str, &str)]) -> (StatusCode, HeaderMap, Bytes) {
        let mut r = Request::builder().method(method).uri(path);
        for (k, v) in headers {
            r = r.header(*k, *v);
        }
        let body = match body {
            Some(b) => {
                r = r.header(header::CONTENT_TYPE, "application/json");
                Body::from(b.to_string())
            }
            None => Body::empty(),
        };
        let res = self.app.clone().oneshot(r.body(body).unwrap()).await.unwrap();
        let (st, h) = (res.status(), res.headers().clone());
        (st, h, axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap())
    }

    fn create(&self) -> PageInfo {
        self.s.pages.create("demo", "home", "Home", SRC, None, "prime").unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn html_has_sandbox_csp_and_wrong_secret_is_404() {
    let e = env();
    let info = e.create();
    let path = format!("/p/demo/home/{}", info.share_secret);
    let (st, h, body) = e.req("GET", &path, None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    let csp = h["content-security-policy"].to_str().unwrap();
    assert!(csp.starts_with("sandbox allow-scripts allow-forms allow-popups;"), "{csp}");
    assert!(csp.contains("connect-src 'self'"));
    assert_eq!(h["x-content-type-options"], "nosniff");
    assert_eq!(h["referrer-policy"], "no-referrer");
    assert_eq!(h["permissions-policy"], "microphone=(), camera=(), geolocation=()");
    assert!(h.get("x-frame-options").is_none(), "pages are framed by the Forge UI");
    assert!(String::from_utf8_lossy(&body).contains("<title>Home</title>"));
    for bad in ["/p/demo/home/wrong", "/p/demo/nope/x", "/p/other/home/x", &format!("/p/demo/home/{}x", info.share_secret)] {
        assert_eq!(e.req("GET", bad, None, &[]).await.0, StatusCode::NOT_FOUND, "{bad}");
    }
    let _ = std::fs::remove_dir_all(&e.dir);
}

#[test]
fn page_title_is_escaped() {
    assert!(render_html("<script>x</script>").contains("&lt;script&gt;"));
}

#[tokio::test(flavor = "multi_thread")]
async fn cors_null_only_on_page_endpoints() {
    let e = env();
    let info = e.create();
    let base = format!("/p/demo/home/{}", info.share_secret);
    for suffix in ["/source", "/state"] {
        let (st, h, _) = e.req("GET", &format!("{base}{suffix}"), None, &[("origin", "null")]).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(h["access-control-allow-origin"], "null", "{suffix}");
        assert!(h.get("access-control-allow-credentials").is_none());
    }
    let (st, h, _) = e.req("OPTIONS", &format!("{base}/events"), None, &[("origin", "null"), ("access-control-request-method", "POST")]).await;
    assert!(st.is_success());
    assert_eq!(h["access-control-allow-origin"], "null");
    // even a refused request carries the header, so the runtime can tell 404 from a network error
    let (st, h, _) = e.req("GET", "/p/demo/home/bad/state", None, &[]).await;
    assert_eq!((st, h["access-control-allow-origin"].to_str().unwrap()), (StatusCode::NOT_FOUND, "null"));
    // /api never gets it
    let (_, h, _) = e.req("GET", "/api/health", None, &[("origin", "null")]).await;
    assert!(h.get("access-control-allow-origin").is_none());
    let (_, h, _) = e.req("GET", "/api/projects/demo/pages", None, &[("origin", "null")]).await;
    assert!(h.get("access-control-allow-origin").is_none());
    let _ = std::fs::remove_dir_all(&e.dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn source_and_state_endpoints() {
    let e = env();
    let info = e.create();
    e.s.pages.patch_state("demo", "home", &[pages::StateOp { op: "set".into(), path: "a".into(), value: Some(json!(1)) }]).unwrap();
    let base = format!("/p/demo/home/{}", info.share_secret);
    let (_, _, b) = e.req("GET", &format!("{base}/source"), None, &[]).await;
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!((v["version"].as_u64(), v["source"].as_str()), (Some(1), Some(SRC)));
    let (_, _, b) = e.req("GET", &format!("{base}/state"), None, &[]).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap(), json!({"a": 1}));
    let _ = std::fs::remove_dir_all(&e.dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn emit_publishes_guest_event_with_targets_and_limits() {
    let e = env();
    let info = e.create();
    let mut rx = e.s.engine.events().subscribe();
    let url = format!("/p/demo/home/{}/events", info.share_secret);
    let (st, h, b) = e.req("POST", &url, Some(json!({"type": "question", "data": {"id": "q1", "text": "hi"}})), &[("origin", "null")]).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{}", String::from_utf8_lossy(&b));
    assert_eq!(h["access-control-allow-origin"], "null");
    let ev = rx.try_recv().unwrap();
    assert_eq!(ev.r#type, "page.question");
    assert_eq!(ev.source.id.as_deref(), Some("home"));
    assert_eq!(ev.actor.unwrap(), Actor::new(forge_engine::events::ActorKind::Guest, "guest"));
    assert_eq!(ev.targets, vec![Target::Prime]);
    // target outside the page's allowed set
    let (st, _, _) = e.req("POST", &url, Some(json!({"type": "x.y", "targets": ["worker:coder"]})), &[]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // bad type, too large
    assert_eq!(e.req("POST", &url, Some(json!({"type": "Bad Type"})), &[]).await.0, StatusCode::BAD_REQUEST);
    let big = json!({"type": "big", "data": "x".repeat(pages::MAX_EVENT_DATA_BYTES + 1)});
    assert_eq!(e.req("POST", &url, Some(big), &[]).await.0, StatusCode::BAD_REQUEST);
    // wrong secret
    assert_eq!(e.req("POST", "/p/demo/home/nope/events", Some(json!({"type": "a.b"})), &[]).await.0, StatusCode::NOT_FOUND);
    // rate limit: 30 per minute per page and client
    let mut last = StatusCode::ACCEPTED;
    for _ in 0..40 {
        last = e.req("POST", &url, Some(json!({"type": "click"})), &[]).await.0;
        if last == StatusCode::TOO_MANY_REQUESTS {
            break;
        }
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    let _ = std::fs::remove_dir_all(&e.dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn regenerate_revokes_old_link_via_api() {
    let e = env();
    let old = e.create().share_secret;
    let (st, _, b) = e.req("POST", "/api/projects/demo/pages/home/share/regenerate", Some(json!({})), &[]).await;
    assert_eq!(st, StatusCode::OK);
    let v: Value = serde_json::from_slice(&b).unwrap();
    let new = v["share_path"].as_str().unwrap().rsplit('/').next().unwrap().to_string();
    assert_ne!(new, old);
    assert_eq!(e.req("GET", &format!("/p/demo/home/{old}"), None, &[]).await.0, StatusCode::NOT_FOUND);
    assert_eq!(e.req("GET", &format!("/p/demo/home/{new}"), None, &[]).await.0, StatusCode::OK);
    let _ = std::fs::remove_dir_all(&e.dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn rename_page_changes_title_only() {
    let e = env();
    let info = e.create();
    let (st, _, b) = e.req("PATCH", "/api/projects/demo/pages/home", Some(json!({"title": "  New name "})), &[]).await;
    assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!((v["id"].as_str(), v["title"].as_str(), v["current_version"].as_u64()), (Some("home"), Some("New name"), Some(1)));
    assert_eq!(v["share_path"], json!(info.share_path("demo")), "share link unchanged");
    assert!(v["updated_at"].as_str() >= Some(info.updated_at.to_rfc3339().as_str()));
    // the public link still works and shows the new title
    let (st, _, b) = e.req("GET", &format!("/p/demo/home/{}/source", info.share_secret), None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["title"], "New name");
    for bad in [json!({"title": ""}), json!({"title": "   "}), json!({"title": "x".repeat(121)})] {
        let (st, _, _) = e.req("PATCH", "/api/projects/demo/pages/home", Some(bad), &[]).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, _, _) = e.req("PATCH", "/api/projects/demo/pages/nope", Some(json!({"title": "T"})), &[]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _, _) = e.req("PATCH", "/api/projects/nope/pages/home", Some(json!({"title": "T"})), &[]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let _ = std::fs::remove_dir_all(&e.dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn rename_page_needs_operator_role() {
    use base64::Engine as _;
    let dir = std::env::temp_dir().join(format!("forge-pages-rename-auth-{}", rand::random::<u32>()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let engine = Engine::new(EngineConfig {
        data_dir: dir.join("data"),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: None,
        max_parallel_agents: 1,
        max_parallel_tasks: 1,
        strip_api_key: true,
        default_workspace: dir.clone(),
    })
    .unwrap();
    engine.projects().create("Demo", None, &dir, None).unwrap();
    let chat = forge_engine::chat::ChatManager::new(engine.clone());
    let auth = crate::auth::Auth::new(&dir.join("data"), true, false);
    auth.users.add("viewer", "pw-viewer-123", crate::auth::Role::Viewer).unwrap();
    auth.users.add("op", "pw-operator-123", crate::auth::Role::Operator).unwrap();
    let opts = crate::ServerOptions { require_auth: true, ..Default::default() };
    let app = crate::router_with(engine.clone(), auth, opts, chat);
    let pages = forge_engine::pages::Pages::new(engine.projects().clone(), engine.events().clone());
    pages.create("demo", "home", "Home", SRC, None, "prime").unwrap();
    let patch = |user: &str, pw: &str| {
        let basic = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pw}"));
        Request::builder()
            .method("PATCH")
            .uri("/api/projects/demo/pages/home")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Basic {basic}"))
            .header("x-forge-csrf", "1")
            .body(Body::from(json!({"title": "By user"}).to_string()))
            .unwrap()
    };
    let anon = Request::builder().method("PATCH").uri("/api/projects/demo/pages/home").header(header::CONTENT_TYPE, "application/json").body(Body::from(json!({"title": "x"}).to_string())).unwrap();
    assert_eq!(app.clone().oneshot(anon).await.unwrap().status(), StatusCode::UNAUTHORIZED);
    assert_eq!(app.clone().oneshot(patch("viewer", "pw-viewer-123")).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(pages.get("demo", "home").unwrap().title, "Home");
    assert_eq!(app.clone().oneshot(patch("op", "pw-operator-123")).await.unwrap().status(), StatusCode::OK);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn forge_api_crud_state_rollback() {
    let e = env();
    let (st, _, b) = e.req("POST", "/api/projects/demo/pages", Some(json!({"id": "home", "title": "Home", "source": SRC})), &[]).await;
    assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
    let (st, _, _) = e.req("POST", "/api/projects/demo/pages", Some(json!({"id": "bad", "title": "x", "source": "import fs from 'fs'; export default 1"})), &[]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, b) = e.req("PUT", "/api/projects/demo/pages/home/source", Some(json!({"source": "export default function Page(){ return null }"})), &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["current_version"], 2);
    let (st, _, b) = e.req("PATCH", "/api/projects/demo/pages/home/state", Some(json!({"ops": [{"op": "append", "path": "items", "value": "a"}]})), &[]).await;
    assert_eq!((st, serde_json::from_slice::<Value>(&b).unwrap()), (StatusCode::OK, json!({"items": ["a"]})));
    let (_, _, b) = e.req("POST", "/api/projects/demo/pages/home/rollback", Some(json!({"version": 1})), &[]).await;
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!((v["current_version"].as_u64(), v["source"].as_str()), (Some(3), Some(SRC)));
    assert_eq!(v["state"], json!({"items": ["a"]}));
    let (_, _, b) = e.req("GET", "/api/projects/demo/pages", None, &[]).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["pages"].as_array().unwrap().len(), 1);
    assert_eq!(e.req("DELETE", "/api/projects/demo/pages/home", None, &[]).await.0, StatusCode::OK);
    assert_eq!(e.req("GET", "/api/projects/demo/pages/home", None, &[]).await.0, StatusCode::NOT_FOUND);
    let _ = std::fs::remove_dir_all(&e.dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_tools_roundtrip() {
    let e = env();
    let call = |name: &str, a: Value| super::call(&e.s, "demo", "prime", name, &a).unwrap();
    assert!(super::call(&e.s, "demo", "prime", "list_runs", &json!({})).is_none());
    let created = call("create_page", json!({"id": "home", "title": "Home", "source": SRC, "targets": ["prime", "worker:coder"]})).unwrap();
    assert!(created["share_path"].as_str().unwrap().starts_with("p/demo/home/"));
    assert!(call("create_page", json!({"id": "home", "title": "Home", "source": SRC})).is_err());
    assert!(call("create_page", json!({"id": "x", "title": "X", "source": "import a from 'b'; export default 1"})).is_err());
    let st = call("patch_page_state", json!({"id": "home", "ops": [{"op": "set", "path": "answers.q1", "value": "yes"}]})).unwrap();
    assert_eq!(st["state"]["answers"]["q1"], "yes");
    assert!(call("patch_page_state", json!({"id": "home", "ops": [{"op": "append", "path": "answers", "value": 1}]})).is_err());
    assert_eq!(call("update_page_source", json!({"id": "home", "source": "export default function Page(){ return <i/> }"})).unwrap()["version"], 2);
    let got = call("get_page", json!({"id": "home"})).unwrap();
    assert_eq!((got["version"].as_u64(), got["state"]["answers"]["q1"].as_str()), (Some(2), Some("yes")));
    assert_eq!(call("list_pages", json!({})).unwrap()["pages"].as_array().unwrap().len(), 1);
    assert_eq!(call("rollback_page", json!({"id": "home", "version": 1})).unwrap()["version"], 3);
    let old = call("share_page", json!({"id": "home"})).unwrap()["share_path"].clone();
    let new = call("share_page", json!({"id": "home", "regenerate": true})).unwrap()["share_path"].clone();
    assert_ne!(old, new);
    let info = e.s.pages.get("demo", "home").unwrap();
    e.s.pages.emit(&info, "demo", "click", json!(1), None, pages::guest()).unwrap();
    assert_eq!(call("page_events", json!({"id": "home"})).unwrap()["events"].as_array().unwrap().len(), 1);
    assert_eq!(call("delete_page", json!({"id": "home"})).unwrap()["deleted"], "home");
    assert!(call("get_page", json!({"id": "home"})).is_err());
    // listed on Prime's MCP server too
    let names: Vec<String> = crate::mcp::tool_names();
    assert!(["create_page", "update_page_source", "patch_page_state", "get_page", "list_pages", "page_events", "rollback_page", "delete_page", "share_page"].iter().all(|n| names.iter().any(|m| m == n)), "{names:?}");
    let _ = std::fs::remove_dir_all(&e.dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn per_execution_endpoint_offers_page_tools_scoped_to_the_run_project() {
    let e = env();
    let yaml = "name: slow\nnodes:\n  wait:\n    task:\n      command: [\"powershell\", \"-NoProfile\", \"-Command\", \"Start-Sleep -Seconds 60\"]\n";
    let run = e.s.engine.start_run(StartRunRequest { yaml: Some(yaml.into()), project: Some("demo".into()), ..Default::default() }).unwrap();
    let exec_id = loop {
        let r = e.s.engine.get_run(&run.id).unwrap();
        if let Some(x) = r.executions.values().find(|x| x.kind != ExecKind::Pipeline) {
            break x.id.clone();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let token = e.s.engine.issue_exec_token(&run.id, &exec_id);
    let auth = format!("Bearer {token}");
    let rpc = |body: Value| {
        let app = e.app.clone();
        let auth = auth.clone();
        async move {
            let r = Request::builder().method("POST").uri("/mcp-human").header(header::CONTENT_TYPE, "application/json").header(header::AUTHORIZATION, auth).body(Body::from(body.to_string())).unwrap();
            let res = app.oneshot(r).await.unwrap();
            serde_json::from_slice::<Value>(&axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap()).unwrap()
        }
    };
    let list = rpc(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})).await;
    let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"ask_human") && names.contains(&"create_page") && names.contains(&"patch_page_state"), "{names:?}");
    assert!(!names.contains(&"start_run"));
    let out = rpc(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "create_page", "arguments": {"id": "from-agent", "title": "A", "source": SRC}}})).await;
    assert_eq!(out["result"]["isError"], false, "{out}");
    let info = e.s.pages.get("demo", "from-agent").unwrap();
    assert_eq!(info.created_by, "agent");
    let bad = rpc(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "start_run", "arguments": {}}})).await;
    assert_eq!(bad["result"]["isError"], true);
    let _ = e.s.engine.cancel_run(&run.id, "test");
    let _ = std::fs::remove_dir_all(&e.dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn public_stream_shows_only_agent_status_and_this_pages_delivery_fields() {
    use futures::StreamExt;
    let e = env();
    let info = e.create();
    let other = e.s.pages.create("demo", "other", "Other", SRC, None, "prime").unwrap();
    let req = Request::builder().uri(format!("/p/demo/home/{}/stream", info.share_secret)).body(Body::empty()).unwrap();
    let res = e.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let mut body = res.into_body().into_data_stream();
    // another page's event, then this page's
    e.s.pages.emit(&other, "demo", "click", json!({"secret": "other-data"}), None, pages::guest()).unwrap();
    let mine = e.s.pages.emit(&info, "demo", "ask", json!({"text": "private question"}), None, pages::guest()).unwrap();
    let mut text = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !(text.contains("delivery
") && text.contains("activity
")) && tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(chunk))) = tokio::time::timeout(Duration::from_millis(500), body.next()).await {
            text.push_str(&String::from_utf8_lossy(&chunk));
        }
    }
    let data = |name: &str| -> Vec<Value> {
        let mut out = vec![];
        let mut cur = "";
        for l in text.lines() {
            if let Some(n) = l.strip_prefix("event:") {
                cur = n.trim();
            } else if let Some(d) = l.strip_prefix("data:") {
                if cur == name {
                    out.push(serde_json::from_str(d.trim()).unwrap());
                }
            }
        }
        out
    };
    let activity = &data("activity")[0];
    assert_eq!(activity["agents"][0]["target"], "prime");
    assert!(["idle", "working"].contains(&activity["agents"][0]["state"].as_str().unwrap()));
    let mut keys: Vec<&str> = activity["agents"][0].as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(keys, vec!["queued", "state", "target"]);
    let deliveries = data("delivery");
    assert!(!deliveries.is_empty());
    for d in &deliveries {
        assert_eq!(d["id"], json!(mine.id), "only this page's events");
        let mut k: Vec<&str> = d.as_object().unwrap().keys().map(String::as_str).collect();
        k.sort();
        assert_eq!(k, vec!["how", "id", "sent", "status", "target", "type", "updated"]);
    }
    assert!(!text.contains("private question") && !text.contains("other-data"), "no event data in the activity stream: {text}");
    let _ = std::fs::remove_dir_all(&e.dir);
}

#[test]
fn stream_connections_are_capped_per_page_and_per_ip() {
    let counts = StreamCounts::default();
    let a1 = ConnGuard::acquire(&counts, "cap-p", "pg", "1.1.1.1", 3, 2).unwrap();
    let _a2 = ConnGuard::acquire(&counts, "cap-p", "pg", "1.1.1.1", 3, 2).unwrap();
    assert!(ConnGuard::acquire(&counts, "cap-p", "pg", "1.1.1.1", 3, 2).is_none(), "per-IP cap");
    let _b = ConnGuard::acquire(&counts, "cap-p", "pg", "2.2.2.2", 3, 2).unwrap();
    assert!(ConnGuard::acquire(&counts, "cap-p", "pg", "3.3.3.3", 3, 2).is_none(), "per-page cap");
    assert!(ConnGuard::acquire(&counts, "cap-p", "other", "3.3.3.3", 3, 2).is_some(), "other pages are separate");
    drop(a1);
    assert!(ConnGuard::acquire(&counts, "cap-p", "pg", "3.3.3.3", 3, 2).is_some(), "a slot frees on drop");
}

//! HTTP-level access-control tests.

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

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

struct Ctx {
    engine: Engine,
    app: Router,
    auth: std::sync::Arc<Auth>,
    data: PathBuf,
}

fn setup(tag: &str, users: &[(&str, Role)], opts: ServerOptions) -> Ctx {
    let data = std::env::temp_dir().join(format!("forge-acl-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let engine = Engine::new(EngineConfig {
        data_dir: data.clone(),
        pipeline_dirs: vec![repo().join("examples").join("pipelines")],
        component_dirs: vec![repo().join("examples").join("components")],
        claude_bin: None,
        max_parallel_agents: 1,
        max_parallel_tasks: 2,
        strip_api_key: true,
        default_workspace: std::env::temp_dir(),
    })
    .unwrap();
    let auth = Auth::new(&data, opts.require_auth, false);
    for (name, role) in users {
        auth.users.add(name, &format!("{name}-password"), *role).unwrap();
    }
    Ctx { engine: engine.clone(), app: router(engine, auth.clone(), opts), auth, data }
}

struct Resp {
    status: StatusCode,
    cookie: Option<String>,
    body: Value,
}

async fn call(app: &Router, method: &str, path: &str, headers: &[(&str, &str)], body: Option<Value>) -> Resp {
    let mut req = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let req = match body {
        Some(b) => req.header(header::CONTENT_TYPE, "application/json").body(Body::from(b.to_string())),
        None => req.body(Body::empty()),
    }
    .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let cookie = res
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .map(|c| c.split(';').next().unwrap().to_string());
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
    Resp { status, cookie, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null) }
}

async fn login(app: &Router, user: &str) -> String {
    let r = call(app, "POST", "/api/auth/login", &[], Some(json!({"username": user, "password": format!("{user}-password")}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    r.cookie.expect("session cookie")
}

fn basic(user: &str, pw: &str) -> String {
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pw}")))
}

#[tokio::test]
async fn open_mode_allows_local_but_refuses_proxied_requests() {
    let c = setup("open", &[], ServerOptions::default());
    assert_eq!(call(&c.app, "GET", "/api/runs", &[], None).await.status, StatusCode::OK);
    let proxied = call(&c.app, "GET", "/api/runs", &[("x-forwarded-for", "203.0.113.5")], None).await;
    assert_eq!(proxied.status, StatusCode::FORBIDDEN);
    let arr = call(&c.app, "GET", "/api/runs", &[("x-arr-ssl", "2048|256|...")], None).await;
    assert_eq!(arr.status, StatusCode::FORBIDDEN);
    // Health stays public.
    assert_eq!(call(&c.app, "GET", "/api/health", &[("x-forwarded-for", "1.2.3.4")], None).await.status, StatusCode::OK);
}

#[tokio::test]
async fn require_auth_with_no_users_refuses_everything() {
    let c = setup("required", &[], ServerOptions { require_auth: true, ..Default::default() });
    assert_eq!(call(&c.app, "GET", "/api/runs", &[], None).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn sessions_roles_and_csrf() {
    let c = setup("roles", &[("alice", Role::Admin), ("olga", Role::Operator), ("vic", Role::Viewer)], ServerOptions::default());
    let app = &c.app;

    // Unauthenticated.
    assert_eq!(call(app, "GET", "/api/runs", &[], None).await.status, StatusCode::UNAUTHORIZED);
    let me = call(app, "GET", "/api/auth/me", &[], None).await;
    assert_eq!(me.body["authenticated"], json!(false));
    assert_eq!(me.body["auth_enabled"], json!(true));

    // Viewer: can read, cannot start.
    let vic = login(app, "vic").await;
    let me = call(app, "GET", "/api/auth/me", &[("cookie", &vic)], None).await;
    assert_eq!(me.body["user"]["role"], json!("viewer"));
    assert_eq!(call(app, "GET", "/api/runs", &[("cookie", &vic)], None).await.status, StatusCode::OK);
    let start = json!({"pipeline": "hello-tasks"});
    let r = call(app, "POST", "/api/runs", &[("cookie", &vic), ("x-forge-request", "1")], Some(start.clone())).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // Operator: needs the CSRF header with a cookie.
    let olga = login(app, "olga").await;
    let r = call(app, "POST", "/api/runs", &[("cookie", &olga)], Some(start.clone())).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "missing CSRF header must be rejected");
    let r = call(app, "POST", "/api/runs", &[("cookie", &olga), ("x-forge-request", "1")], Some(start.clone())).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    assert_eq!(r.body["created_by"], json!("olga"));
    let run_id = r.body["id"].as_str().unwrap().to_string();

    // Operator can't paste YAML, choose a workspace, or manage users.
    let yaml = json!({"yaml": "nodes:\n  a: { task: { shell: bash, script: echo hi } }\n"});
    let r = call(app, "POST", "/api/runs", &[("cookie", &olga), ("x-forge-request", "1")], Some(yaml.clone())).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let ws = json!({"pipeline": "hello-tasks", "workspace": std::env::temp_dir()});
    let r = call(app, "POST", "/api/runs", &[("cookie", &olga), ("x-forge-request", "1")], Some(ws)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(call(app, "GET", "/api/users", &[("cookie", &olga)], None).await.status, StatusCode::FORBIDDEN);

    // Admin via HTTP Basic (no CSRF header needed: no ambient credentials).
    let admin = basic("alice", "alice-password");
    let r = call(app, "POST", "/api/runs", &[("authorization", &admin)], Some(yaml)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    let users = call(app, "GET", "/api/users", &[("authorization", &admin)], None).await;
    assert_eq!(users.body.as_array().unwrap().len(), 3);
    assert!(users.body.to_string().find("password_hash").is_none(), "hashes never leave the server");
    let bad = call(app, "GET", "/api/users", &[("authorization", &basic("alice", "nope"))], None).await;
    assert_eq!(bad.status, StatusCode::UNAUTHORIZED);

    // Admin manages users; changes revoke sessions.
    let r = call(app, "POST", "/api/users", &[("authorization", &admin)], Some(json!({"username": "neo", "password": "short", "role": "viewer"}))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "password policy");
    let r = call(app, "PATCH", "/api/users/olga", &[("authorization", &admin)], Some(json!({"role": "viewer"}))).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(call(app, "GET", "/api/runs", &[("cookie", &olga)], None).await.status, StatusCode::UNAUTHORIZED, "role change ends sessions");
    let r = call(app, "DELETE", "/api/users/alice", &[("authorization", &admin)], None).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "can't delete yourself");

    // Audit trail: cancel records the actor.
    let olga = login(app, "olga").await; // now a viewer
    let r = call(app, "POST", &format!("/api/runs/{run_id}/cancel"), &[("cookie", &olga), ("x-forge-request", "1")], None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // Logout invalidates the session.
    let r = call(app, "POST", "/api/auth/logout", &[("cookie", &vic)], None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(call(app, "GET", "/api/runs", &[("cookie", &vic)], None).await.status, StatusCode::UNAUTHORIZED);
    let _ = std::fs::remove_dir_all(&c.data);
    let _ = c.auth;
}

#[tokio::test]
async fn login_lockout() {
    let c = setup("lockout", &[("alice", Role::Admin)], ServerOptions::default());
    for _ in 0..5 {
        let r = call(&c.app, "POST", "/api/auth/login", &[("x-forwarded-for", "198.51.100.7")], Some(json!({"username": "alice", "password": "wrong"}))).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    let r = call(&c.app, "POST", "/api/auth/login", &[("x-forwarded-for", "198.51.100.7")], Some(json!({"username": "alice", "password": "alice-password"}))).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "locked even with the right password");
    let r = call(&c.app, "POST", "/api/auth/login", &[("x-forwarded-for", "198.51.100.8")], Some(json!({"username": "alice", "password": "alice-password"}))).await;
    assert_eq!(r.status, StatusCode::OK, "other clients are unaffected");
}

#[tokio::test]
async fn workspace_roots_for_operators() {
    let root = std::env::temp_dir().join(format!("forge-wsroot-{}", std::process::id()));
    std::fs::create_dir_all(root.join("proj")).unwrap();
    let c = setup(
        "wsroots",
        &[("alice", Role::Admin), ("olga", Role::Operator)],
        ServerOptions { workspace_roots: vec![root.clone()], ..Default::default() },
    );
    let olga = basic("olga", "olga-password");
    let inside = json!({"pipeline": "hello-tasks", "workspace": root.join("proj")});
    assert_eq!(call(&c.app, "POST", "/api/runs", &[("authorization", &olga)], Some(inside)).await.status, StatusCode::CREATED);
    let outside = json!({"pipeline": "hello-tasks", "workspace": repo()});
    assert_eq!(call(&c.app, "POST", "/api/runs", &[("authorization", &olga)], Some(outside)).await.status, StatusCode::FORBIDDEN);
    let sneaky = json!({"pipeline": "hello-tasks", "workspace": root.join("proj").join("..").join("..")});
    assert_eq!(call(&c.app, "POST", "/api/runs", &[("authorization", &olga)], Some(sneaky)).await.status, StatusCode::FORBIDDEN);
}

/// Regression: the first status lookup of a project whose chat wasn't loaded
/// yet re-locked the chat map and deadlocked the server (right after create).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_create_list_update_does_not_hang() {
    let ws = std::env::temp_dir().join(format!("forge-projws-{}", std::process::id()));
    std::fs::create_dir_all(&ws).unwrap();
    let c = setup("projects", &[("alice", Role::Admin)], ServerOptions::default());
    let admin = basic("alice", "alice-password");
    let step = |method: &'static str, path: String, body: Option<Value>| {
        let (app, admin) = (c.app.clone(), admin.clone());
        async move {
            let task = tokio::spawn(async move { call(&app, method, &path, &[("authorization", &admin)], body).await });
            match tokio::time::timeout(std::time::Duration::from_secs(10), task).await {
                Ok(r) => r.unwrap(),
                Err(_) => {
                    // A deadlocked worker thread would also hang runtime shutdown
                    // after a panic, so fail the whole test binary instead.
                    eprintln!("{method} request hung for 10s (deadlock?)");
                    std::process::exit(101);
                }
            }
        }
    };
    let r = step("POST", "/api/projects".into(), Some(json!({"name": "Demo", "workspace": ws}))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    let id = r.body["id"].as_str().unwrap().to_string();
    let r = step("GET", "/api/projects".into(), None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body.as_array().unwrap().len(), 1);
    let r = step("PATCH", format!("/api/projects/{id}"), Some(json!({"description": "hello"}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let r = step("GET", format!("/api/projects/{id}"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["project"]["description"], json!("hello"));
    assert_eq!(r.body["chat"]["busy"], json!(false));
    let r = step("GET", "/api/health".into(), None).await;
    assert_eq!(r.status, StatusCode::OK);
    let _ = std::fs::remove_dir_all(&c.data);
}

const PAGE_SRC: &str = "export default function Page() { return <div>hi</div>; }";

async fn project_with_workspace(c: &Ctx, tag: &str) -> String {
    let ws = std::env::temp_dir().join(format!("forge-acl-ws-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&ws).unwrap();
    let admin = basic("alice", "alice-password");
    let r = call(&c.app, "POST", "/api/projects", &[("authorization", &admin)], Some(json!({"name": "Demo", "workspace": ws}))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    r.body["id"].as_str().unwrap().to_string()
}

/// The page share secret lets anyone deliver events to the page's targets
/// (Prime by default), so only users who can manage pages (operator, like
/// rename/delete) get it from the API; viewers see the pages without a link.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn page_share_link_is_only_returned_to_operators() {
    let c = setup("share", &[("alice", Role::Admin), ("opie", Role::Operator), ("vera", Role::Viewer)], ServerOptions::default());
    let id = project_with_workspace(&c, "share").await;
    let op = basic("opie", "opie-password");
    let viewer = basic("vera", "vera-password");
    let r = call(&c.app, "POST", &format!("/api/projects/{id}/pages"), &[("authorization", &op)], Some(json!({"id": "home", "title": "Home", "source": PAGE_SRC}))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    assert!(r.body["share_path"].as_str().unwrap().starts_with("p/"));
    let list = call(&c.app, "GET", &format!("/api/projects/{id}/pages"), &[("authorization", &op)], None).await;
    assert!(list.body["pages"][0]["share_path"].as_str().is_some(), "operators get the link");
    let get = call(&c.app, "GET", &format!("/api/projects/{id}/pages/home"), &[("authorization", &op)], None).await;
    assert!(get.body["share_path"].as_str().is_some());
    let list = call(&c.app, "GET", &format!("/api/projects/{id}/pages"), &[("authorization", &viewer)], None).await;
    assert_eq!(list.status, StatusCode::OK);
    assert_eq!(list.body["pages"][0]["id"], json!("home"));
    assert!(list.body["pages"][0].get("share_path").is_none(), "{:?}", list.body);
    let get = call(&c.app, "GET", &format!("/api/projects/{id}/pages/home"), &[("authorization", &viewer)], None).await;
    assert_eq!(get.status, StatusCode::OK);
    assert!(get.body.get("share_path").is_none(), "{:?}", get.body);
    let _ = std::fs::remove_dir_all(&c.data);
}

/// The open questions in the chat snapshot are the same data as
/// `GET /projects/{id}/questions`, which needs the prime role.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_events_snapshot_hides_questions_below_prime_role() {
    use futures::StreamExt;
    let c = setup("chatq", &[("alice", Role::Admin), ("opie", Role::Operator)], ServerOptions::default());
    let id = project_with_workspace(&c, "chatq").await;
    let nq = forge_engine::questions::NewQuestion { question: "Which?".into(), allow_free_text: true, direct: true, ..Default::default() };
    c.engine.questions().ask(Some(id.clone()), None, forge_engine::questions::Asker::prime(), &nq).unwrap();
    let snapshot_questions = |user: &'static str| {
        let app = c.app.clone();
        let uri = format!("/api/projects/{id}/chat/events");
        async move {
            let req = Request::builder().uri(uri).header(header::AUTHORIZATION, basic(user, &format!("{user}-password"))).body(Body::empty()).unwrap();
            let res = app.oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let mut stream = res.into_body().into_data_stream();
            let chunk = stream.next().await.unwrap().unwrap();
            let text = String::from_utf8_lossy(&chunk).to_string();
            let data = text.lines().find_map(|l| l.strip_prefix("data:")).unwrap().trim().to_string();
            serde_json::from_str::<Value>(&data).unwrap()["questions"].as_array().unwrap().len()
        }
    };
    assert_eq!(snapshot_questions("alice").await, 1, "prime role sees the question");
    assert_eq!(snapshot_questions("opie").await, 0, "below the prime role the snapshot has no questions");
    let _ = std::fs::remove_dir_all(&c.data);
}

/// Run questions are read with the same role as answering project questions.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_questions_need_prime_role() {
    let c = setup("runq", &[("alice", Role::Admin), ("opie", Role::Operator), ("vera", Role::Viewer)], ServerOptions::default());
    let get = |user: &'static str| call_as(&c, user, "/api/runs/nope/questions");
    assert_eq!(get("vera").await, StatusCode::FORBIDDEN);
    assert_eq!(get("opie").await, StatusCode::FORBIDDEN);
    assert_eq!(get("alice").await, StatusCode::NOT_FOUND, "prime role passes the guard (the run does not exist)");
    let _ = std::fs::remove_dir_all(&c.data);
}

async fn call_as(c: &Ctx, user: &str, path: &str) -> StatusCode {
    call(&c.app, "GET", path, &[("authorization", &basic(user, &format!("{user}-password")))], None).await.status
}

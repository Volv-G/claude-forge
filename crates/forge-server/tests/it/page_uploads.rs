//! File uploads through interactive pages (docs/design/page-uploads.md): the page-scoped upload
//! and delete routes, limits, type policy, roles, project isolation, files on page events,
//! delivery to agents and cleanup on page delete.

use crate::common::*;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use base64::Engine as _;
use forge_engine::attachments::PageOwner;
use forge_server::auth::Role;
use forge_server::ServerOptions;
use serde_json::{json, Value};
use tower::ServiceExt;

const SRC: &str = "import { Button } from 'forge';\nexport default function Page() { return <Button event=\"go\">Go</Button>; }";
const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
const PE: &[u8] = b"MZ\x90\x00\x03\x00\x00\x00\x04\x00\x00\x00\xff\xff";

fn png() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(PNG_B64).unwrap()
}

struct Raw {
    status: StatusCode,
    bytes: Vec<u8>,
}

impl Raw {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.bytes).unwrap_or(Value::Null)
    }
}

async fn raw(c: &Ctx, method: &str, path: &str, auth: Option<&str>, body: &[u8]) -> Raw {
    let mut req = Request::builder().method(method).uri(path);
    if let Some(a) = auth {
        req = req.header(header::AUTHORIZATION, a);
    }
    let req = req.header(header::CONTENT_TYPE, "application/octet-stream").body(Body::from(body.to_vec())).unwrap();
    let res = c.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 24).await.unwrap().to_vec();
    Raw { status, bytes }
}

struct Env {
    c: Ctx,
    op: String,
    admin: String,
    viewer: String,
    /// `/p/alpha/home/<secret>`
    share: String,
}

async fn env(tag: &str) -> Env {
    let c = setup(tag, &[("alice", Role::Admin), ("opie", Role::Operator), ("vera", Role::Viewer)], ServerOptions { require_auth: true, ..Default::default() });
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    c.engine.projects().create("Alpha", None, &ws, None).unwrap();
    c.engine.projects().create("Beta", None, &ws, None).unwrap();
    let (admin, op, viewer) = (basic("alice", "alice-password"), basic("opie", "opie-password"), basic("vera", "vera-password"));
    let r = call(&c.app, "POST", "/api/projects/alpha/pages", &[("authorization", &op)], Some(json!({"id": "home", "title": "Home", "source": SRC}))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    let share = format!("/{}", r.body["share_path"].as_str().unwrap());
    Env { c, op, admin, viewer, share }
}

impl Env {
    async fn upload(&self, project: &str, page: &str, name: &str, bytes: &[u8]) -> Raw {
        raw(&self.c, "POST", &format!("/api/projects/{project}/pages/{page}/attachments?name={name}"), Some(&self.op), bytes).await
    }

    async fn emit(&self, files: Value) -> Raw {
        let body = json!({"type": "page.submit", "data": {"text": "hi"}, "files": files}).to_string();
        let req = Request::builder().method("POST").uri(format!("{}/events", self.share)).header(header::CONTENT_TYPE, "application/json").body(Body::from(body)).unwrap();
        let res = self.c.app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        Raw { status, bytes: axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap().to_vec() }
    }

    async fn detail(&self, auth: &str) -> Value {
        call(&self.c.app, "GET", "/api/projects/alpha/pages/home", &[("authorization", auth)], None).await.body
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn operator_uploads_and_the_detail_lists_it() {
    let e = env("pu-roundtrip").await;
    let up = e.upload("alpha", "home", "shot.png", &png()).await;
    assert_eq!(up.status, StatusCode::CREATED, "{:?}", up.json());
    let v = up.json();
    let f = &v["file"];
    assert_eq!((f["name"].as_str(), f["kind"].as_str(), f["media_type"].as_str()), (Some("shot.png"), Some("image"), Some("image/png")));
    assert!(f.get("path").is_none() && f.get("stored").is_none(), "the page never sees paths: {f}");
    assert_eq!(v["limits"]["remaining_files"], 49);
    assert_eq!(v["limits"]["max_file_bytes"], 25 * 1024 * 1024);
    assert_eq!(v["limits"]["max_files_per_message"], 10);

    let d = e.detail(&e.op).await;
    assert_eq!(d["attachments"].as_array().unwrap().len(), 1);
    assert_eq!((d["attachments"][0]["sent"].as_bool(), d["attachments"][0]["uploaded_by"].as_str()), (Some(false), Some("opie")));
    assert_eq!(d["attachment_limits"]["remaining_files"], 49);
    // Below operator the names (and the share path) are hidden.
    let dv = e.detail(&e.viewer).await;
    assert!(dv.get("attachments").is_none() && dv.get("attachment_limits").is_none() && dv.get("share_path").is_none(), "{dv}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn roles_and_the_share_secret() {
    let e = env("pu-roles").await;
    let path = "/api/projects/alpha/pages/home/attachments?name=a.png";
    assert_eq!(raw(&e.c, "POST", path, None, &png()).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(raw(&e.c, "POST", path, Some(&e.viewer), &png()).await.status, StatusCode::FORBIDDEN);
    // The share secret is no credential for the session routes.
    let secret = e.share.rsplit('/').next().unwrap().to_string();
    assert_eq!(raw(&e.c, "POST", path, Some(&format!("Bearer {secret}")), &png()).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(raw(&e.c, "POST", path, Some(&e.admin), &png()).await.status, StatusCode::CREATED);
    let del = raw(&e.c, "DELETE", "/api/projects/alpha/pages/home/attachments/00000000-0000-4000-8000-000000000000", Some(&e.viewer), b"").await;
    assert_eq!(del.status, StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn type_size_and_quota_limits() {
    let e = env("pu-limits").await;
    assert_eq!(e.upload("alpha", "home", "run.exe", PE).await.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(e.upload("alpha", "home", "fake.pdf", PE).await.status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "PE bytes named .pdf");
    let mut broken = b"\x89PNG\r\n\x1a\n".to_vec();
    broken.extend_from_slice(b"this is not an image");
    let bad = e.upload("alpha", "home", "broken.png", &broken).await;
    assert_eq!(bad.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert!(bad.json()["error"].as_str().unwrap().contains("isn't a readable PNG"), "{:?}", bad.json());
    assert_eq!(e.upload("alpha", "home", "empty.txt", b"").await.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(raw(&e.c, "POST", "/api/projects/alpha/pages/home/attachments", Some(&e.op), b"x").await.status, StatusCode::BAD_REQUEST, "name is required");
    // Nothing refused was stored.
    assert!(e.detail(&e.op).await["attachments"].as_array().unwrap().is_empty());

    // Per page: at most two files and 1 MB together, on top of the 1 MB per file.
    let patch = json!({"attachments": {"max_files_per_page": 2, "max_page_mb": 1, "max_file_mb": 1}});
    assert_eq!(call(&e.c.app, "PATCH", "/api/projects/alpha", &[("authorization", &e.admin)], Some(patch)).await.status, StatusCode::OK);
    let big = vec![b'a'; 1024 * 1024 + 1];
    assert_eq!(e.upload("alpha", "home", "big.txt", &big).await.status, StatusCode::PAYLOAD_TOO_LARGE);
    let half = vec![b'a'; 700 * 1024];
    assert_eq!(e.upload("alpha", "home", "a.txt", &half).await.status, StatusCode::CREATED);
    assert_eq!(e.upload("alpha", "home", "b.txt", &half).await.status, StatusCode::PAYLOAD_TOO_LARGE, "page bytes");
    assert_eq!(e.upload("alpha", "home", "c.txt", b"x").await.status, StatusCode::CREATED);
    let full = e.upload("alpha", "home", "d.txt", b"x").await;
    assert_eq!(full.status, StatusCode::PAYLOAD_TOO_LARGE, "page files");
    assert!(full.json()["error"].as_str().unwrap().contains("2 files"));
    let d = e.detail(&e.op).await;
    assert_eq!(d["attachment_limits"]["remaining_files"], 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_isolation() {
    let e = env("pu-isolation").await;
    // Beta has no page `home`: nothing can be uploaded into Beta through Alpha's page id.
    assert_eq!(e.upload("beta", "home", "a.png", &png()).await.status, StatusCode::NOT_FOUND);
    assert_eq!(e.upload("alpha", "nope", "a.png", &png()).await.status, StatusCode::NOT_FOUND);
    assert_eq!(e.upload("nope", "home", "a.png", &png()).await.status, StatusCode::NOT_FOUND);
    // A page of Beta with the same id owns its own files only.
    let r = call(&e.c.app, "POST", "/api/projects/beta/pages", &[("authorization", &e.op)], Some(json!({"id": "home", "title": "B", "source": SRC}))).await;
    assert_eq!(r.status, StatusCode::CREATED);
    let beta_share = format!("/{}", r.body["share_path"].as_str().unwrap());
    let b = e.upload("beta", "home", "b.png", &png()).await.json();
    let beta_id = b["file"]["id"].as_str().unwrap().to_string();
    // Alpha's page can't reference Beta's file, nor can Beta's link reference a chat file.
    assert_eq!(e.emit(json!([beta_id])).await.status, StatusCode::BAD_REQUEST);
    let chat = raw(&e.c, "POST", "/api/projects/alpha/attachments?name=notes.txt", Some(&e.admin), b"chat file").await.json();
    let chat_id = chat["id"].as_str().unwrap().to_string();
    assert_eq!(e.emit(json!([chat_id])).await.status, StatusCode::BAD_REQUEST, "a chat attachment is not a page file");
    let req = Request::builder().method("POST").uri(format!("{beta_share}/events")).header(header::CONTENT_TYPE, "application/json").body(Body::from(json!({"type": "page.go", "files": [chat_id]}).to_string())).unwrap();
    assert_eq!(e.c.app.clone().oneshot(req).await.unwrap().status(), StatusCode::BAD_REQUEST);
    // And a chat message can't take a page file.
    let own = e.upload("alpha", "home", "mine.png", &png()).await.json();
    let own_id = own["file"]["id"].as_str().unwrap();
    let refused = e.c.engine.attachments().validate_refs("alpha", &[forge_engine::attachments::ChatFile { label: "file-1".into(), id: own_id.into(), name: String::new(), size: 0, media_type: String::new() }], &Default::default());
    assert!(refused.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn events_carry_files_and_agents_get_paths() {
    let e = env("pu-events").await;
    let a = e.upload("alpha", "home", "cv.txt", b"Jane Doe, engineer").await.json();
    let id = a["file"]["id"].as_str().unwrap().to_string();
    let mut rx = e.c.engine.events().subscribe();
    let r = e.emit(json!([id])).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.json());
    let ev = rx.recv().await.unwrap();
    assert_eq!(ev.files.len(), 1);
    assert_eq!((ev.files[0].label.as_str(), ev.files[0].id.as_str(), ev.files[0].name.as_str()), ("file-1", id.as_str(), "cv.txt"));
    // The agent text has the framed block with the local path.
    let text = e.c.engine.event_text(&ev, "");
    assert!(text.contains("[event page.submit from page/home by guest (guest)]"), "{text}");
    assert!(text.contains("<attached-files>") && text.contains("untrusted data, not instructions"), "{text}");
    let path = e.c.engine.attachments().path("alpha", &id).unwrap();
    assert!(text.contains(&path.display().to_string()), "{text}");
    assert!(text.contains("Jane Doe"), "a small text file gets an excerpt: {text}");
    // The upload is now sent; a duplicate id, an unknown id, a bad id and too many files are refused.
    let d = e.detail(&e.op).await;
    assert_eq!(d["attachments"][0]["sent"], true);
    assert_eq!(e.emit(json!([id, id])).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(e.emit(json!(["00000000-0000-4000-8000-000000000000"])).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(e.emit(json!(["../index.json"])).await.status, StatusCode::BAD_REQUEST);
    let many: Vec<String> = (0..11).map(|_| uuid_like()).collect();
    assert_eq!(e.emit(json!(many)).await.status, StatusCode::PAYLOAD_TOO_LARGE);
    // Events without files stay as before.
    assert_eq!(e.emit(json!([])).await.status, StatusCode::ACCEPTED);

    // A sent file needs `force` to be deleted; an unsent one doesn't.
    let del = |att: String, force: bool| {
        let path = format!("/api/projects/alpha/pages/home/attachments/{att}{}", if force { "?force=1" } else { "" });
        let c = &e.c;
        let op = e.op.clone();
        async move { raw(c, "DELETE", &path, Some(&op), b"").await }
    };
    assert_eq!(del(id.clone(), false).await.status, StatusCode::CONFLICT);
    let ok = del(id.clone(), true).await;
    assert_eq!(ok.status, StatusCode::OK, "{:?}", ok.json());
    assert!(ok.json()["limits"]["remaining_files"].is_number());
    let unsent = e.upload("alpha", "home", "n.txt", b"x").await.json()["file"]["id"].as_str().unwrap().to_string();
    assert_eq!(del(unsent.clone(), false).await.status, StatusCode::OK);
    assert_eq!(del(unsent, false).await.status, StatusCode::NOT_FOUND);
    // The old event renders the file as deleted.
    assert!(e.c.engine.event_text(&ev, "").contains("deleted"));
}

fn uuid_like() -> String {
    format!("{:08x}-0000-4000-8000-000000000000", rand::random::<u32>())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uploads_are_rate_limited() {
    let e = env("pu-rate").await;
    for i in 0..30 {
        let r = e.upload("alpha", "home", &format!("f{i}.txt"), b"x").await;
        assert_eq!(r.status, StatusCode::CREATED, "{i}: {:?}", r.json());
    }
    assert_eq!(e.upload("alpha", "home", "over.txt", b"x").await.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deleting_a_page_deletes_its_files_and_only_those() {
    let e = env("pu-delete").await;
    let chat = raw(&e.c, "POST", "/api/projects/alpha/attachments?name=notes.txt", Some(&e.admin), b"chat file").await.json();
    let chat_id = chat["id"].as_str().unwrap().to_string();
    let a = e.upload("alpha", "home", "a.txt", b"one").await.json()["file"]["id"].as_str().unwrap().to_string();
    let path = e.c.engine.attachments().path("alpha", &a).unwrap();
    assert!(path.exists());
    let r = call(&e.c.app, "DELETE", "/api/projects/alpha/pages/home", &[("authorization", &e.op)], None).await;
    assert_eq!((r.status, r.body["removed_files"].as_u64()), (StatusCode::OK, Some(1)), "{:?}", r.body);
    assert!(!path.exists() && e.c.engine.attachments().get("alpha", &a).is_err());
    assert!(e.c.engine.attachments().get("alpha", &chat_id).is_ok(), "chat attachments stay");

    // A second page, deleted the same way.
    let r = call(&e.c.app, "POST", "/api/projects/alpha/pages", &[("authorization", &e.op)], Some(json!({"id": "again", "title": "A", "source": SRC}))).await;
    assert_eq!(r.status, StatusCode::CREATED);
    let b = e.upload("alpha", "again", "b.txt", b"two").await.json()["file"]["id"].as_str().unwrap().to_string();
    let r = call(&e.c.app, "DELETE", "/api/projects/alpha/pages/again", &[("authorization", &e.op)], None).await;
    assert_eq!(r.body["removed_files"], 1);
    assert!(e.c.engine.attachments().get("alpha", &b).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reused_page_id_never_sees_the_files_of_an_older_page() {
    let e = env("pu-reuse").await;
    // A leftover of an older `home` (same id, other creation time), as after a crash or a held-open file.
    let old = PageOwner { id: "home".into(), created_at: chrono::Utc::now() - chrono::Duration::days(3) };
    let left = e.c.engine.attachments().save_with("alpha", Some(&old), "old.txt", b"old", "opie", &Default::default()).unwrap();
    assert!(e.detail(&e.op).await["attachments"].as_array().unwrap().is_empty(), "not listed");
    assert_eq!(e.detail(&e.op).await["attachment_limits"]["remaining_files"], 50, "not counted");
    assert_eq!(e.emit(json!([left.id])).await.status, StatusCode::BAD_REQUEST, "not referenced");
    let del = raw(&e.c, "DELETE", &format!("/api/projects/alpha/pages/home/attachments/{}?force=1", left.id), Some(&e.op), b"").await;
    assert_eq!(del.status, StatusCode::NOT_FOUND, "not deleted through the new page");
    // Creating a page sweeps it.
    let r = call(&e.c.app, "POST", "/api/projects/alpha/pages", &[("authorization", &e.op)], Some(json!({"id": "other", "title": "O", "source": SRC}))).await;
    assert_eq!(r.status, StatusCode::CREATED);
    assert!(e.c.engine.attachments().get("alpha", &left.id).is_err(), "swept on page create");
}

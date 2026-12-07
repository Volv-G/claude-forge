//! File attachment routes (docs/design/file-attachments.md): upload, list, download, delete,
//! refusals, headers and access control (role, other project, share links, anonymous).

mod common;

use axum::body::Body;
use axum::http::{header, HeaderMap, Request, StatusCode};
use common::*;
use forge_server::auth::Role;
use forge_server::ServerOptions;
use serde_json::{json, Value};
use tower::ServiceExt;

struct Raw {
    status: StatusCode,
    headers: HeaderMap,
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
    let (status, headers) = (res.status(), res.headers().clone());
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 24).await.unwrap().to_vec();
    Raw { status, headers, bytes }
}

fn env(tag: &str) -> (Ctx, String) {
    let c = setup(tag, &[("alice", Role::Admin), ("opie", Role::Operator), ("vera", Role::Viewer)], ServerOptions::default());
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    c.engine.projects().create("Alpha", None, &ws, None).unwrap();
    c.engine.projects().create("Beta", None, &ws, None).unwrap();
    (c, basic("alice", "alice-password"))
}

const PDF: &[u8] = b"%PDF-1.7\n1 0 obj\n<<>>\nendobj\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upload_list_download_delete_round_trip() {
    let (c, admin) = env("attach-rt");
    let a = Some(admin.as_str());
    let up = raw(&c, "POST", "/api/projects/alpha/attachments?name=CV%20Jane%20D%C3%B6e.pdf", a, PDF).await;
    assert_eq!(up.status, StatusCode::CREATED, "{:?}", up.json());
    let v = up.json();
    let id = v["id"].as_str().unwrap().to_string();
    assert_eq!(
        (v["name"].as_str(), v["kind"].as_str(), v["media_type"].as_str(), v["size"].as_u64()),
        (Some("CV Jane Döe.pdf"), Some("pdf"), Some("application/pdf"), Some(PDF.len() as u64))
    );
    assert_eq!(v["url"], json!(format!("api/projects/alpha/attachments/{id}")));
    assert_eq!(up.headers["x-content-type-options"], "nosniff");
    assert_eq!(up.headers["cache-control"], "private, no-store");

    // Stored under the data dir, outside the workspace.
    let list = raw(&c, "GET", "/api/projects/alpha/attachments", a, b"").await;
    assert_eq!(list.status, StatusCode::OK);
    let l = list.json();
    let dir = std::path::PathBuf::from(l["dir"].as_str().unwrap());
    assert!(dir.starts_with(&c.data) && !dir.starts_with(c.data.join("ws")), "{dir:?}");
    assert_eq!((l["total_bytes"].as_u64(), l["items"].as_array().unwrap().len(), l["limits"]["max_file_mb"].as_u64()), (Some(PDF.len() as u64), 1, Some(25)));

    // Download: an attachment, never sniffed, not cached, same-origin only.
    let dl = raw(&c, "GET", &format!("/api/projects/alpha/attachments/{id}"), a, b"").await;
    assert_eq!(dl.status, StatusCode::OK);
    assert_eq!(dl.bytes, PDF);
    assert_eq!(dl.headers["content-type"], "application/octet-stream");
    assert_eq!(dl.headers["content-disposition"], "attachment; filename=\"CV Jane D_e.pdf\"; filename*=UTF-8''CV%20Jane%20D%C3%B6e.pdf");
    assert_eq!(dl.headers["x-content-type-options"], "nosniff");
    assert_eq!(dl.headers["cross-origin-resource-policy"], "same-origin");
    // Preview: PDF inline with a CSP.
    let pv = raw(&c, "GET", &format!("/api/projects/alpha/attachments/{id}?inline=1"), a, b"").await;
    assert_eq!((pv.status, pv.headers["content-type"].to_str().unwrap()), (StatusCode::OK, "application/pdf"));
    assert!(pv.headers["content-disposition"].to_str().unwrap().starts_with("inline;"));
    assert!(pv.headers.contains_key("content-security-policy"));

    // HTML is previewed as text, sandboxed.
    let html = raw(&c, "POST", "/api/projects/alpha/attachments?name=page.html", a, b"<script>alert(1)</script>").await;
    let hid = html.json()["id"].as_str().unwrap().to_string();
    let pv = raw(&c, "GET", &format!("/api/projects/alpha/attachments/{hid}?inline=1"), a, b"").await;
    assert_eq!(pv.headers["content-type"], "text/plain; charset=utf-8");
    assert_eq!(pv.headers["content-security-policy"], "sandbox; default-src 'none'");

    // Zip and Office files are never previewed.
    let zip = raw(&c, "POST", "/api/projects/alpha/attachments?name=a.zip", a, b"PK\x03\x04rest").await;
    let zid = zip.json()["id"].as_str().unwrap().to_string();
    assert_eq!(raw(&c, "GET", &format!("/api/projects/alpha/attachments/{zid}?inline=1"), a, b"").await.status, StatusCode::BAD_REQUEST);

    // Delete.
    let del = raw(&c, "DELETE", &format!("/api/projects/alpha/attachments/{id}"), a, b"").await;
    assert_eq!(del.status, StatusCode::OK);
    assert_eq!(raw(&c, "GET", &format!("/api/projects/alpha/attachments/{id}"), a, b"").await.status, StatusCode::NOT_FOUND);
    assert_eq!(raw(&c, "DELETE", &format!("/api/projects/alpha/attachments/{id}"), a, b"").await.status, StatusCode::NOT_FOUND);

    // The overseer has its own folder.
    let ov = raw(&c, "POST", "/api/overseer/attachments?name=notes.md", a, b"# notes").await;
    assert_eq!(ov.status, StatusCode::CREATED);
    let oid = ov.json()["id"].as_str().unwrap().to_string();
    assert_eq!(raw(&c, "GET", &format!("/api/overseer/attachments/{oid}"), a, b"").await.bytes, b"# notes");
    assert_eq!(raw(&c, "GET", &format!("/api/projects/alpha/attachments/{oid}"), a, b"").await.status, StatusCode::NOT_FOUND);
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refusals_have_clear_messages() {
    let (c, admin) = env("attach-refuse");
    let a = Some(admin.as_str());
    let r = raw(&c, "POST", "/api/projects/alpha/attachments?name=setup.exe", a, b"MZ\x90\0").await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert!(r.json()["error"].as_str().unwrap().contains("executable files (.exe) can't be attached"), "{:?}", r.json());
    let r = raw(&c, "POST", "/api/projects/alpha/attachments?name=report.pdf", a, b"MZ\x90\0").await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert!(r.json()["error"].as_str().unwrap().contains("its content isn't a PDF"));
    let r = raw(&c, "POST", "/api/projects/alpha/attachments", a, b"x").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "a name is required");

    // Limits come from the project's settings (admin only).
    let op = basic("opie", "opie-password");
    let body = json!({"attachments": {"max_file_mb": 1, "allow": ["ps1"]}});
    let r = call(&c.app, "PATCH", "/api/projects/alpha", &[("authorization", &op)], Some(body.clone())).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    let r = call(&c.app, "PATCH", "/api/projects/alpha", &[("authorization", &admin)], Some(body)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["attachments"]["max_file_mb"], json!(1));
    let big = vec![b'a'; 1024 * 1024 + 1];
    let r = raw(&c, "POST", "/api/projects/alpha/attachments?name=big.txt", a, &big).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(r.json()["error"].as_str().unwrap().contains("larger than 1 MB"));
    let r = raw(&c, "POST", "/api/projects/alpha/attachments?name=run.ps1", a, b"Write-Host hi").await;
    assert_eq!(r.status, StatusCode::CREATED, "the project allows ps1: {:?}", r.json());
    // Beta keeps the defaults.
    let r = raw(&c, "POST", "/api/projects/beta/attachments?name=run.ps1", a, b"Write-Host hi").await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let bad = call(&c.app, "PATCH", "/api/projects/alpha", &[("authorization", &admin)], Some(json!({"attachments": {"max_file_mb": 0}}))).await;
    assert!(bad.status.is_client_error(), "{:?}", bad.body);

    // Archived projects take no uploads.
    call(&c.app, "PATCH", "/api/projects/beta", &[("authorization", &admin)], Some(json!({"archived": true}))).await;
    assert_eq!(raw(&c, "POST", "/api/projects/beta/attachments?name=a.md", a, b"x").await.status, StatusCode::CONFLICT);
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn access_is_limited_to_the_prime_role_and_the_project() {
    let (c, admin) = env("attach-acl");
    let a = Some(admin.as_str());
    let id = raw(&c, "POST", "/api/projects/alpha/attachments?name=cv.md", a, b"# private").await.json()["id"].as_str().unwrap().to_string();
    let path = format!("/api/projects/alpha/attachments/{id}");

    // Another project's route never reaches it.
    assert_eq!(raw(&c, "GET", &format!("/api/projects/beta/attachments/{id}"), a, b"").await.status, StatusCode::NOT_FOUND);
    assert_eq!(raw(&c, "DELETE", &format!("/api/projects/beta/attachments/{id}"), a, b"").await.status, StatusCode::NOT_FOUND);
    assert_eq!(raw(&c, "GET", "/api/projects/alpha/attachments/..%2Findex.json", a, b"").await.status, StatusCode::NOT_FOUND);

    // Anonymous, viewer and operator (below the Prime role) are refused.
    let r = raw(&c, "GET", &path, None, b"").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_ne!(r.bytes, b"# private");
    for who in ["vera", "opie"] {
        let auth = basic(who, &format!("{who}-password"));
        assert_eq!(raw(&c, "GET", &path, Some(&auth), b"").await.status, StatusCode::FORBIDDEN, "{who}");
        assert_eq!(raw(&c, "GET", "/api/projects/alpha/attachments", Some(&auth), b"").await.status, StatusCode::FORBIDDEN, "{who}");
    }

    // A page share secret is no credential for the API, and no `/p/…` route serves attachments.
    let op = basic("opie", "opie-password");
    let page = call(
        &c.app,
        "POST",
        "/api/projects/alpha/pages",
        &[("authorization", &op)],
        Some(json!({"id": "home", "title": "Home", "source": "export default function Page() { return <div>hi</div>; }"})),
    )
    .await;
    assert_eq!(page.status, StatusCode::CREATED, "{:?}", page.body);
    let share = page.body["share_path"].as_str().unwrap().to_string(); // p/<project>/<page>/<secret>
    let secret = share.rsplit('/').next().unwrap().to_string();
    assert_eq!(raw(&c, "GET", &path, Some(&format!("Bearer {secret}")), b"").await.status, StatusCode::UNAUTHORIZED);
    for p in [format!("/{share}/attachments/{id}"), format!("/p/alpha/attachments/{id}"), format!("/{share}/../../api/projects/alpha/attachments/{id}")] {
        let r = raw(&c, "GET", &p, None, b"").await;
        assert_ne!(r.bytes, b"# private", "{p}");
        assert!(r.status.is_client_error(), "{p}: {}", r.status);
    }
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deleting_a_project_deletes_its_attachments() {
    let (c, admin) = env("attach-del");
    let a = Some(admin.as_str());
    let id = raw(&c, "POST", "/api/projects/beta/attachments?name=cv.md", a, b"# cv").await.json()["id"].as_str().unwrap().to_string();
    let file = c.engine.attachments().path("beta", &id).unwrap();
    assert!(file.is_file());
    let r = call(&c.app, "DELETE", "/api/projects/beta", &[("authorization", &admin)], None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert!(!file.exists());
    let kept: Vec<_> =
        std::fs::read_dir(c.data.join("projects")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(".deleted-beta-")).collect();
    assert_eq!(kept.len(), 1);
    assert!(!kept[0].path().join("attachments").exists());
    let _ = std::fs::remove_dir_all(&c.data);
}

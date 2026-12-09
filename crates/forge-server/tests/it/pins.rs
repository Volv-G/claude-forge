//! HTTP-level tests of the pins API (docs/design/pins.md section 6).



use axum::http::StatusCode;
use crate::common::*;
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

// ---------------------------------------------------------------------------
// File pins (docs/design/pins.md, "File pins")
// ---------------------------------------------------------------------------

/// A request whose body is not JSON: (status, headers, bytes).
async fn raw(app: &axum::Router, path: &str, auth: Option<&str>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    use tower::ServiceExt;
    let mut req = axum::http::Request::builder().method("GET").uri(path);
    if let Some(a) = auth {
        req = req.header("authorization", a);
    }
    let res = app.clone().oneshot(req.body(axum::body::Body::empty()).unwrap()).await.unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 22).await.unwrap().to_vec();
    (status, headers, bytes)
}

fn hdr<'a>(h: &'a axum::http::HeaderMap, name: &str) -> &'a str {
    h.get(name).and_then(|v| v.to_str().ok()).unwrap_or("")
}

#[tokio::test(flavor = "multi_thread")]
async fn file_pins_roots_validation_serving_and_access_control() {
    let c = setup("pins-files", &[("op", Role::Operator), ("view", Role::Viewer), ("boss", Role::Admin)], ServerOptions { require_auth: true, ..Default::default() });
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let id = c.engine.projects().create("Demo", None, &ws, None).unwrap().id;
    let other_project = c.engine.projects().create("Other", None, &ws, None).unwrap().id;
    // A folder outside the data dir and the workspace, made by this test (and removed by it).
    let outside = std::env::temp_dir().join(format!("forge-pinfiles-srv-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&outside);
    std::fs::create_dir_all(outside.join("sub")).unwrap();
    std::fs::write(outside.join("draft.html"), "<h1>hi</h1><script>alert(1)</script>").unwrap();
    std::fs::write(outside.join("draft.pdf"), b"%PDF-1.4 fake").unwrap();
    std::fs::write(outside.join("Lebenslauf äö.docx"), b"PK-fake-docx").unwrap();
    std::fs::write(outside.join("secret.bin"), b"\x00\x01\x02").unwrap();
    std::fs::write(ws.join("notes.txt"), "workspace note").unwrap();
    let op = basic("op", "op-password");
    let view = basic("view", "view-password");
    let boss = basic("boss", "boss-password");
    let base = format!("/api/projects/{id}/pins");
    let abs = |n: &str| outside.join(n).display().to_string();
    let post = |reference: String| {
        let (app, op, base) = (c.app.clone(), op.clone(), base.clone());
        async move { call(&app, "POST", &base, &[("authorization", op.as_str())], Some(json!({"ref": reference}))).await }
    };

    // Outside every allowed root: refused, and the message names the roots.
    let r = post(abs("draft.pdf")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    let msg = r.body["error"].as_str().unwrap_or_default().to_string();
    assert!(msg.contains("workspace") && msg.contains("pin_roots"), "{msg}");

    // pin_roots validation: relative, missing, a file, the data folder, a drive root.
    let patch = |roots: serde_json::Value| {
        let (app, op, id) = (c.app.clone(), boss.clone(), id.clone());
        async move { call(&app, "PATCH", &format!("/api/projects/{id}"), &[("authorization", op.as_str())], Some(json!({"pin_roots": roots}))).await }
    };
    for bad in [json!(["relative/dir"]), json!([abs("nope")]), json!([abs("draft.pdf")]), json!([c.data.display().to_string()]), json!([if cfg!(windows) { "C:\\" } else { "/" }])] {
        let r = patch(bad.clone()).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {:?}", r.body);
    }
    assert_eq!(call(&c.app, "PATCH", &format!("/api/projects/{id}"), &[("authorization", view.as_str())], Some(json!({"pin_roots": []}))).await.status, StatusCode::FORBIDDEN);
    let r = patch(json!([outside.display().to_string()])).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(c.engine.projects().get(&id).unwrap().pin_roots.len(), 1);

    // Now the pin works: the title is the file name, the link and the list carry no folder.
    let r = post(abs("draft.html")).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    assert_eq!(r.body["title"], "draft.html");
    assert_eq!(r.body["href"], "file:draft.html");
    assert_eq!(r.body["missing"], false);
    assert_eq!((r.body["resolved"]["status"].as_str(), r.body["resolved"]["preview"].as_str()), (Some("ok"), Some("inline")));
    assert!(r.body["resolved"]["path"].as_str().unwrap().ends_with("draft.html"));
    let html = r.body["id"].as_str().unwrap().to_string();
    let pdf = post(abs("draft.pdf")).await.body["id"].as_str().unwrap().to_string();
    let docx = post(abs("Lebenslauf äö.docx")).await.body["id"].as_str().unwrap().to_string();
    let bin = post(abs("secret.bin")).await.body["id"].as_str().unwrap().to_string();
    let folder = post(abs("sub")).await;
    assert_eq!(folder.status, StatusCode::CREATED, "{:?}", folder.body);
    assert_eq!(folder.body["resolved"]["is_dir"], true);
    let folder = folder.body["id"].as_str().unwrap().to_string();
    // A workspace file pins relative; `..` out of the workspace is refused.
    let r = post("file:notes.txt".into()).await;
    assert_eq!((r.status, r.body["target"]["path"].as_str()), (StatusCode::CREATED, Some("notes.txt")));
    assert_eq!(post(format!("file:../{}", outside.file_name().unwrap().to_string_lossy())).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(post(format!("{}/../ws/notes.txt", ws.display())).await.body["target"]["path"], "notes.txt");

    // HTML: inline, sandboxed, nosniff.
    let (st, h, body) = raw(&c.app, &format!("{base}/{html}/file"), Some(&view)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdr(&h, "content-type"), "text/html; charset=utf-8");
    let csp = hdr(&h, "content-security-policy");
    assert!(csp.starts_with("sandbox;") && !csp.contains("allow-scripts") && csp.contains("default-src 'none'") && csp.contains("img-src data:") && csp.contains("style-src 'unsafe-inline'"), "{csp}");
    assert_eq!(hdr(&h, "x-content-type-options"), "nosniff");
    assert!(hdr(&h, "content-disposition").starts_with("inline;"), "{}", hdr(&h, "content-disposition"));
    assert_eq!(body, b"<h1>hi</h1><script>alert(1)</script>");
    // ?download=1 forces an attachment.
    let (_, h, _) = raw(&c.app, &format!("{base}/{html}/file?download=1"), Some(&view)).await;
    assert!(hdr(&h, "content-disposition").starts_with("attachment;"));
    let (_, h, _) = raw(&c.app, &format!("{base}/{html}/file?download=true"), Some(&view)).await;
    assert!(hdr(&h, "content-disposition").starts_with("attachment;"));
    // PDF: inline.
    let (st, h, body) = raw(&c.app, &format!("{base}/{pdf}/file"), Some(&view)).await;
    assert_eq!((st, hdr(&h, "content-type"), body.as_slice()), (StatusCode::OK, "application/pdf", &b"%PDF-1.4 fake"[..]));
    assert!(hdr(&h, "content-disposition").starts_with("inline;") && hdr(&h, "x-content-type-options") == "nosniff");
    assert_eq!(hdr(&h, "content-length"), "13");
    // docx with a non-ASCII name: a download that keeps the name.
    let (st, h, _) = raw(&c.app, &format!("{base}/{docx}/file"), Some(&view)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdr(&h, "content-type"), "application/vnd.openxmlformats-officedocument.wordprocessingml.document");
    let cd = hdr(&h, "content-disposition");
    assert!(cd.starts_with("attachment;") && cd.contains("filename*=UTF-8''Lebenslauf%20%C3%A4%C3%B6.docx"), "{cd}");
    assert!(cd.is_ascii());
    // An unknown type is an octet-stream download.
    let (_, h, _) = raw(&c.app, &format!("{base}/{bin}/file"), Some(&view)).await;
    assert_eq!((hdr(&h, "content-type"), hdr(&h, "content-disposition").starts_with("attachment;")), ("application/octet-stream", true));
    // A folder has no file to serve.
    assert_eq!(raw(&c.app, &format!("{base}/{folder}/file"), Some(&view)).await.0, StatusCode::BAD_REQUEST);

    // Access control: no login, another project, the pages' share routes.
    assert_eq!(raw(&c.app, &format!("{base}/{html}/file"), None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(raw(&c.app, &format!("/api/projects/{other_project}/pins/{html}/file"), Some(&view)).await.0, StatusCode::NOT_FOUND);
    assert_eq!(raw(&c.app, &format!("/api/projects/nope/pins/{html}/file"), Some(&view)).await.0, StatusCode::NOT_FOUND);
    assert_eq!(raw(&c.app, &format!("/p/{id}/page/secret/pins/{html}/file"), None).await.0, StatusCode::NOT_FOUND);
    // Pins of other kinds have no file.
    let run = call(&c.app, "POST", &base, &[("authorization", op.as_str())], Some(json!({"ref": "https://example.com/x"}))).await.body["id"].as_str().unwrap().to_string();
    assert_eq!(raw(&c.app, &format!("{base}/{run}/file"), Some(&view)).await.0, StatusCode::BAD_REQUEST);

    // A file that was deleted is missing (404, flagged in the list).
    std::fs::remove_file(outside.join("secret.bin")).unwrap();
    assert_eq!(raw(&c.app, &format!("{base}/{bin}/file"), Some(&view)).await.0, StatusCode::NOT_FOUND);
    let list = call(&c.app, "GET", &base, &[("authorization", view.as_str())], None).await;
    let st = |pin: &str| list.body["pins"].as_array().unwrap().iter().find(|p| p["id"] == pin).map(|p| (p["missing"].clone(), p["resolved"]["status"].clone())).unwrap();
    assert_eq!(st(&bin), (json!(true), json!("missing")));

    // The root is removed later: the same pins stop resolving, and nothing is served.
    assert_eq!(patch(json!([])).await.status, StatusCode::OK);
    assert_eq!(raw(&c.app, &format!("{base}/{html}/file"), Some(&view)).await.0, StatusCode::FORBIDDEN);
    let list = call(&c.app, "GET", &base, &[("authorization", view.as_str())], None).await;
    let p = list.body["pins"].as_array().unwrap().iter().find(|p| p["id"] == html.as_str()).unwrap().clone();
    assert_eq!((p["missing"].clone(), p["resolved"]["status"].clone()), (json!(true), json!("not_allowed")));
    assert!(p["resolved"]["message"].as_str().unwrap().contains("workspace"));
    // Workspace pins are unaffected.
    assert!(list.body["pins"].as_array().unwrap().iter().any(|p| p["target"]["path"] == "notes.txt" && p["missing"] == false));

    // Prime's pinned block shows a marker and the name, never the folder.
    let block = forge_engine::pin_resolve::pinned_block(&c.engine, &forge_engine::pins::Scope::Project(id.clone()), "Pinned", "").unwrap();
    assert!(block.contains(" file \"draft.html\" (not allowed)"), "{block}");
    assert!(!block.contains(&outside.display().to_string()), "{block}");
    let _ = std::fs::remove_dir_all(&outside);
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread")]
async fn file_pins_in_a_nested_repo_folder_accept_every_path_spelling() {
    let c = setup("pins-rest-nested", &[("op", Role::Operator)], ServerOptions { require_auth: true, ..Default::default() });
    let ws = c.data.join("ws");
    let draft = ws.join("private-repo").join("docs").join("draft");
    std::fs::create_dir_all(&draft).unwrap();
    std::fs::create_dir_all(ws.join("private-repo").join(".git")).unwrap();
    std::fs::create_dir_all(c.data.join("elsewhere")).unwrap();
    for n in ["report-draft.html", "report-draft.pdf"] {
        std::fs::write(draft.join(n), "placeholder").unwrap();
    }
    std::fs::write(c.data.join("elsewhere").join("other.pdf"), "placeholder").unwrap();
    let id = c.engine.projects().create("Demo", None, &ws, None).unwrap().id;
    let op = basic("op", "op-password");
    let base = format!("/api/projects/{id}/pins");
    let post = |reference: String| {
        let (app, op, base) = (c.app.clone(), op.clone(), base.clone());
        async move { call(&app, "POST", &base, &[("authorization", op.as_str())], Some(json!({"ref": reference}))).await }
    };
    for name in ["report-draft.html", "report-draft.pdf"] {
        let rel = format!("private-repo/docs/draft/{name}");
        let abs = draft.join(name).display().to_string();
        for spelling in crate::pins_mcp::path_spellings(&abs, &rel) {
            let r = post(spelling.clone()).await;
            assert!(r.status == StatusCode::CREATED || r.status == StatusCode::OK, "`{spelling}`: {:?}", r.body);
            assert_eq!(r.body["target"]["path"], rel, "`{spelling}`");
            assert_eq!(r.body["resolved"]["status"], "ok", "`{spelling}`");
        }
    }
    let out = c.data.join("elsewhere").join("other.pdf").display().to_string();
    for spelling in crate::pins_mcp::path_spellings(&out, "../elsewhere/other.pdf") {
        assert_eq!(post(spelling.clone()).await.status, StatusCode::BAD_REQUEST, "`{spelling}`");
    }
}

//! The VS Code extension download: `GET /api/vscode` and `GET /api/vscode/forge-vscode.vsix`.

mod common;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use common::*;
use forge_server::auth::Role;
use forge_server::vscode_api::{release_vsix, VERSION};
use forge_server::ServerOptions;
use serde_json::Value;
use tower::ServiceExt;

/// A unique folder of this test (deleted at the end).
fn scratch(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("forge-vsix-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

async fn get(c: &Ctx, path: &str, auth: Option<&str>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut req = Request::builder().uri(path);
    if let Some(a) = auth {
        req = req.header(header::AUTHORIZATION, a);
    }
    let res = c.app.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap().to_vec();
    (status, headers, bytes)
}

#[tokio::test]
async fn every_role_downloads_the_shipped_vsix_and_the_static_ui_does_not_serve_it() {
    let dir = scratch("shipped");
    let ui = dir.join("ui");
    std::fs::create_dir_all(&ui).unwrap();
    std::fs::write(ui.join("index.html"), "<html>forge</html>").unwrap();
    let vsix = release_vsix(&ui);
    std::fs::create_dir_all(vsix.parent().unwrap()).unwrap();
    std::fs::write(&vsix, b"PK\x03\x04vsix").unwrap();
    let opts = ServerOptions { ui_dir: Some(ui.clone()), vsix_path: Some(vsix.clone()), ..Default::default() };
    let c = setup("vsix-shipped", &[("vera", Role::Viewer)], opts);
    let viewer = basic("vera", "vera-password");

    let (status, _, body) = get(&c, "/api/vscode", Some(&viewer)).await;
    assert_eq!(status, StatusCode::OK);
    let info: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(info["available"], true);
    assert_eq!(info["version"], VERSION);
    assert_eq!(info["file_name"], format!("forge-vscode-{VERSION}.vsix"));
    assert_eq!(info["url"], "api/vscode/forge-vscode.vsix");
    assert_eq!(info["size"], 8);

    let (status, headers, body) = get(&c, "/api/vscode/forge-vscode.vsix", Some(&viewer)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"PK\x03\x04vsix");
    assert_eq!(headers[header::CONTENT_TYPE], "application/vsix");
    assert_eq!(headers[header::CONTENT_DISPOSITION].to_str().unwrap(), format!("attachment; filename=\"forge-vscode-{VERSION}.vsix\""));

    // Signed out: no download, not even through the static UI folder.
    assert_eq!(get(&c, "/api/vscode/forge-vscode.vsix", None).await.0, StatusCode::UNAUTHORIZED);
    // Other spellings ServeDir or NTFS would resolve to the same file: case, percent escapes, `\`, trailing dot.
    for path in [
        "/vscode/forge-vscode.vsix",
        "/VSCode/forge-vscode.vsix",
        "/%76scode/forge-vscode.vsix",
        "/vscode%5Cforge-vscode.vsix",
        "/vscode./forge-vscode.vsix",
    ] {
        let (status, _, body) = get(&c, path, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert!(!body.starts_with(b"PK"), "{path}");
    }
    // The UI itself is still served.
    assert_eq!(get(&c, "/", None).await.0, StatusCode::OK);

    let _ = std::fs::remove_dir_all(&c.data);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_build_without_the_vsix_answers_404_until_it_is_built() {
    let dir = scratch("missing");
    let vsix = dir.join("extensions").join("vscode").join("dist").join("forge-vscode.vsix");
    let opts = ServerOptions { vsix_path: Some(vsix.clone()), ..Default::default() };
    let c = setup("vsix-missing", &[("vera", Role::Viewer)], opts);
    let viewer = basic("vera", "vera-password");

    let (status, _, body) = get(&c, "/api/vscode", Some(&viewer)).await;
    assert_eq!(status, StatusCode::OK);
    let info: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(info["available"], false);
    assert_eq!(info["size"], Value::Null);
    let (status, _, body) = get(&c, "/api/vscode/forge-vscode.vsix", Some(&viewer)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let e: Value = serde_json::from_slice(&body).unwrap();
    assert!(e["error"].as_str().unwrap().contains("npm run build"), "{e}");

    // Built later: served without a restart.
    std::fs::create_dir_all(vsix.parent().unwrap()).unwrap();
    std::fs::write(&vsix, b"PK").unwrap();
    assert_eq!(get(&c, "/api/vscode/forge-vscode.vsix", Some(&viewer)).await.0, StatusCode::OK);

    let _ = std::fs::remove_dir_all(&c.data);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The download is named and labelled with Forge's version, so the extension's version must be the same.
#[test]
fn the_extension_version_is_forges_version() {
    let pkg: Value = serde_json::from_str(&std::fs::read_to_string(repo().join("extensions").join("vscode").join("package.json")).unwrap()).unwrap();
    assert_eq!(pkg["version"], VERSION, "bump extensions/vscode/package.json (and its package-lock.json) together with the workspace version");
}

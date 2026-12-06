//! The VS Code extension, downloadable from Forge (`extensions/vscode`, packaged by `npm run build` there).
//!
//! `GET /api/vscode` says whether this Forge ships the `.vsix` and which version it is;
//! `GET /api/vscode/forge-vscode.vsix` downloads it. Every signed-in role may do both.
//!
//! Where the file lives ([`ServerOptions::vsix_path`](crate::ServerOptions::vsix_path)): in a release
//! layout under the UI folder, `ui\vscode\forge-vscode.vsix` ([`release_vsix`]; the self-deploy apply
//! script installs only `forge.exe` and files under `ui\`); in a source checkout
//! `extensions/vscode/dist/forge-vscode.vsix`. It is read on each request, so a dev build that has no
//! `.vsix` yet serves one as soon as it is built, and answers 404 with how to build it until then.
//! The static UI never serves the `vscode/` folder itself (see `router_with`), so the download
//! always goes through the authenticated route.

use crate::{err, ApiResult, AppState};
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// File name of the packaged extension (`npm run build` in `extensions/vscode`).
pub const VSIX_FILE: &str = "forge-vscode.vsix";

/// The extension's version: the same as Forge's (a test keeps `extensions/vscode/package.json` in step).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Where a release layout keeps the `.vsix`: `<ui_dir>/vscode/forge-vscode.vsix`.
pub fn release_vsix(ui_dir: &Path) -> PathBuf {
    ui_dir.join("vscode").join(VSIX_FILE)
}

/// `forge-vscode-<version>.vsix`, the name the download is saved under.
pub fn download_name() -> String {
    format!("forge-vscode-{VERSION}.vsix")
}

const NOT_BUILT: &str = "The VS Code extension is not part of this Forge build. Build it with `npm ci && npm run build` \
     in extensions/vscode (it writes dist/forge-vscode.vsix; Forge picks it up without a restart), or get the \
     `forge-vscode-vsix` artifact of a CI run.";

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/vscode", get(info)).route("/vscode/forge-vscode.vsix", get(download))
}

fn vsix(s: &AppState) -> Option<PathBuf> {
    s.opts.vsix_path.clone().filter(|p| p.is_file())
}

/// `{available, version, file_name, url, size}`: `url` is relative to the UI's base (`api/...`).
async fn info(State(s): State<AppState>) -> Json<Value> {
    let file = vsix(&s);
    let size = file.as_ref().and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len());
    Json(json!({
        "available": size.is_some(),
        "version": VERSION,
        "file_name": download_name(),
        "url": format!("api/vscode/{VSIX_FILE}"),
        "size": size,
    }))
}

async fn download(State(s): State<AppState>) -> ApiResult<Response> {
    let Some(path) = vsix(&s) else {
        return Err(err(StatusCode::NOT_FOUND, NOT_BUILT));
    };
    let bytes = tokio::fs::read(&path).await.map_err(|_| err(StatusCode::NOT_FOUND, NOT_BUILT))?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/vsix".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{}\"", download_name())),
            (header::CACHE_CONTROL, "no-cache".to_string()),
        ],
        bytes,
    )
        .into_response())
}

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
//! The static UI never serves the `vscode/` folder itself, in any spelling of the path
//! ([`is_static_vscode_path`], checked by a middleware in `router_with`), so the download always goes
//! through the authenticated route.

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

/// Would the static UI (`ServeDir` over the UI folder) serve this request path from `<ui>/vscode/`?
/// Normalizes the way `ServeDir` and Windows do: percent-decoding (repeated, to be safe), `\` as a
/// separator, empty and `.` segments skipped, case ignored; a first segment that merely *starts* with
/// `vscode` counts too, which covers NTFS dropping trailing dots and spaces (`vscode.`) and stream
/// suffixes (`vscode::$INDEX_ALLOCATION`).
pub fn is_static_vscode_path(path: &str) -> bool {
    let mut p = path.to_string();
    for _ in 0..4 {
        let d = percent_decode(&p);
        if d == p {
            break;
        }
        p = d;
    }
    let first = p.split(['/', '\\']).find(|s| !s.is_empty() && *s != ".");
    first.is_some_and(|s| s.to_ascii_lowercase().starts_with("vscode"))
}

/// Decode `%XX` escapes (invalid escapes stay as they are; bytes that aren't UTF-8 become U+FFFD).
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
            if let Some(v) = hex {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_vscode_paths_are_recognized_in_every_spelling() {
        for p in [
            "/vscode/forge-vscode.vsix",
            "/VSCode/forge-vscode.vsix",
            "/%76scode/forge-vscode.vsix",
            "/%2576scode/forge-vscode.vsix",
            "//vscode/forge-vscode.vsix",
            "/./vscode/forge-vscode.vsix",
            "/vscode%2Fforge-vscode.vsix",
            "/vscode%5Cforge-vscode.vsix",
            "/vscode./forge-vscode.vsix",
            "/vscode%20/forge-vscode.vsix",
            "/vscode::$INDEX_ALLOCATION/forge-vscode.vsix",
            "/vscode",
        ] {
            assert!(is_static_vscode_path(p), "{p}");
        }
        for p in ["/", "/index.html", "/assets/vscode.js", "/api/vscode/forge-vscode.vsix", "/p/x", "/%zz"] {
            assert!(!is_static_vscode_path(p), "{p}");
        }
    }
}

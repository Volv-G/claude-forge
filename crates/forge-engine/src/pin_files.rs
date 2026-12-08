//! File pins outside the pins store (docs/design/pins.md, "File pins"): which paths a file pin may
//! point at, how a stored path resolves on every access, the `pin_roots` project setting and the
//! content policy of the route that serves a pinned file. A file pin stores only a path and a
//! label, never the file.
//!
//! Allowed roots of a project: its workspace, its attachments folder, the folders of its active
//! access grants and the folders of its `pin_roots` setting. Every access canonicalises the path
//! again (`..`, symlinks, junctions, 8.3 names, `\\?\` and UNC forms are resolved by the file system)
//! and compares it with the roots as they are NOW, so a pin whose root went away stops resolving.
//! Upper layer (it reads the engine); the pins store does not import it.

use crate::engine::Engine;
use crate::pins::PinError;
use crate::projects::Project;
pub use crate::pin_roots::{canonical, check_root, forbidden_for_roots, is_under, profile_root, validate_pin_roots, MAX_PIN_ROOTS};
use std::path::{Component, Path, PathBuf};

/// Largest file served inline (PDF, images, HTML); a bigger one is sent as a download.
pub const MAX_PREVIEW_BYTES: u64 = 25 * 1024 * 1024;

/// A canonical folder (or file) file pins may point into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    /// `workspace`, `attachments`, `grant` or `pin_roots`.
    pub kind: &'static str,
    pub path: PathBuf,
}

/// What a stored path resolves to right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileState {
    Ok(Found),
    /// Allowed, but nothing is there.
    Missing,
    /// Outside every allowed root (the root was removed, or the path never was inside one).
    NotAllowed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Canonical, without `\\?\` where that is possible.
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
}

/// The way a file is shown when somebody opens it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentPolicy {
    pub mime: &'static str,
    /// Shown in the browser tab (`inline`) instead of downloaded (`attachment`).
    pub inline: bool,
    /// Served with the inert-document Content-Security-Policy (HTML and SVG).
    pub sandbox: bool,
}

pub use crate::util::paths::is_absolute_str;

/// The workspace-relative `/` form of `p` when it is inside `workspace` (and not the workspace itself).
fn relative_to(p: &Path, workspace: &Path) -> Option<String> {
    if !is_under(p, workspace) {
        return None;
    }
    let tail: Vec<String> = p.components().skip(workspace.components().count()).map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    (!tail.is_empty()).then(|| tail.join("/"))
}

/// The folders (and files) of the active grants of `project`.
fn grant_paths(engine: &Engine, project: &str) -> Vec<PathBuf> {
    engine.grants().list().into_iter().filter(|g| g.status.is_active() && g.project() == Some(project)).map(|g| PathBuf::from(g.shown_path())).collect()
}


/// The roots file pins of `p` may point into right now. Roots that no longer exist (or that
/// `pin_roots` entries that became forbidden) are left out.
pub fn allowed_roots(engine: &Engine, p: &Project) -> Vec<Root> {
    let mut roots = Vec::new();
    if let Ok(w) = canonical(Path::new(&p.workspace)) {
        roots.push(Root { kind: "workspace", path: w });
    }
    if let Some(a) = engine.attachments().dir(&p.id).and_then(|d| canonical(&d).ok()) {
        roots.push(Root { kind: "attachments", path: a });
    }
    for g in grant_paths(engine, &p.id) {
        if let Ok(c) = canonical(&g) {
            roots.push(Root { kind: "grant", path: c });
        }
    }
    let (forbidden, profile) = (forbidden_for_roots(engine.cleanup_protected(p).first().map(PathBuf::as_path)), profile_root());
    for e in &p.pin_roots {
        if let Ok(c) = check_root(e, &forbidden, profile.as_deref()) {
            roots.push(Root { kind: "pin_roots", path: c });
        }
    }
    roots
}

/// The allowed roots in words, for refusals.
pub fn describe_roots(roots: &[Root]) -> String {
    if roots.is_empty() {
        return "none".into();
    }
    roots.iter().map(|r| format!("{} `{}`", r.kind, r.path.display())).collect::<Vec<_>>().join(", ")
}

fn refusal(path: &Path, roots: &[Root]) -> String {
    format!(
        "`{}` is outside the folders file pins may point into. Allowed: {}. Add a folder to the project's `pin_roots` setting or ask for an access grant.",
        path.display(),
        describe_roots(roots)
    )
}

/// The deepest existing ancestor of `p`, canonical, and the rest (a path that does not exist).
fn existing_prefix(p: &Path) -> Option<(PathBuf, PathBuf)> {
    let mut cur = p.to_path_buf();
    let mut tail = PathBuf::new();
    loop {
        if let Ok(c) = canonical(&cur) {
            return Some((c, tail));
        }
        let name = cur.file_name()?.to_os_string();
        tail = if tail.as_os_str().is_empty() { PathBuf::from(name) } else { Path::new(&name).join(&tail) };
        cur = cur.parent()?.to_path_buf();
    }
}

/// Resolve `full` (as stored, joined with its base) against `roots`.
pub fn locate_in(roots: &[Root], full: &Path) -> FileState {
    match canonical(full) {
        Ok(c) => {
            if !roots.iter().any(|r| is_under(&c, &r.path)) {
                return FileState::NotAllowed(refusal(&c, roots));
            }
            match std::fs::metadata(&c) {
                Ok(m) => FileState::Ok(Found { is_dir: m.is_dir(), size: if m.is_dir() { 0 } else { m.len() }, path: c }),
                Err(_) => FileState::Missing,
            }
        }
        Err(_) => match existing_prefix(full) {
            Some((base, tail)) if !tail.components().any(|c| matches!(c, Component::ParentDir)) && roots.iter().any(|r| is_under(&base.join(&tail), &r.path)) => FileState::Missing,
            _ => FileState::NotAllowed(refusal(full, roots)),
        },
    }
}

/// What the stored `path` of a file pin of `project` resolves to now: relative paths are inside
/// the workspace, absolute ones are checked against the roots.
pub fn locate(engine: &Engine, project: &str, stored: &str) -> FileState {
    let Some(p) = engine.projects().get(project) else { return FileState::Missing };
    let roots = allowed_roots(engine, &p);
    let full = if is_absolute_str(stored) { PathBuf::from(stored) } else { Path::new(&p.workspace).join(stored) };
    locate_in(&roots, &full)
}

/// A checked new file pin: the path to store and a title better than the default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub stored: String,
    pub title: Option<String>,
}

/// Check the path of a new file pin (absolute, or relative to the workspace or the attachments
/// folder) and decide what to store: a workspace-relative path for what is inside the workspace,
/// else the canonical absolute path.
pub fn check_new(engine: &Engine, project: &str, input: &str) -> Result<Checked, PinError> {
    let p = engine.projects().get(project).ok_or_else(|| PinError::NotFound(format!("project `{project}` not found")))?;
    let roots = allowed_roots(engine, &p);
    let attachments = engine.attachments().dir(&p.id);
    check_new_in(&roots, Path::new(&p.workspace), attachments.as_deref(), input)
}

pub fn check_new_in(roots: &[Root], workspace: &Path, attachments: Option<&Path>, input: &str) -> Result<Checked, PinError> {
    let input = input.trim();
    let candidates: Vec<PathBuf> = if is_absolute_str(input) {
        vec![PathBuf::from(input)]
    } else {
        let mut v = vec![workspace.join(input)];
        if let Some(a) = attachments {
            v.push(a.join(input));
        }
        v
    };
    let mut found = None;
    for c in &candidates {
        if let Ok(canon) = canonical(c) {
            found = Some(canon);
            break;
        }
    }
    let Some(canon) = found else {
        // A path that does not exist: say whether it would have been allowed at all.
        return match candidates.first().map(|c| locate_in(roots, c)) {
            Some(FileState::NotAllowed(m)) => Err(PinError::Invalid(m)),
            _ => Err(PinError::NotFound(if is_absolute_str(input) {
                format!("`{input}` does not exist")
            } else {
                format!("`{input}` was not found in the workspace or in the attachments folder")
            })),
        };
    };
    if !roots.iter().any(|r| is_under(&canon, &r.path)) {
        return Err(PinError::Invalid(refusal(&canon, roots)));
    }
    let ws = canonical(workspace).ok();
    let name = canon.file_name().map(|n| n.to_string_lossy().into_owned());
    match ws.as_deref().and_then(|w| relative_to(&canon, w)) {
        Some(rel) => Ok(Checked { stored: rel, title: None }),
        None => Ok(Checked { stored: canon.to_string_lossy().into_owned(), title: name }),
    }
}

/// How a file of this name is shown. Known safe types open in the browser tab (HTML and SVG
/// under a sandbox policy); everything else is a download.
pub fn content_policy(name: &str, size: u64) -> ContentPolicy {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let (mime, inline, sandbox) = match ext.as_str() {
        "pdf" => ("application/pdf", true, false),
        "png" => ("image/png", true, false),
        "jpg" | "jpeg" => ("image/jpeg", true, false),
        "gif" => ("image/gif", true, false),
        "webp" => ("image/webp", true, false),
        "bmp" => ("image/bmp", true, false),
        "ico" => ("image/x-icon", true, false),
        "svg" => ("image/svg+xml", true, true),
        "html" | "htm" => ("text/html; charset=utf-8", true, true),
        "docx" => ("application/vnd.openxmlformats-officedocument.wordprocessingml.document", false, false),
        "xlsx" => ("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", false, false),
        "pptx" => ("application/vnd.openxmlformats-officedocument.presentationml.presentation", false, false),
        "doc" => ("application/msword", false, false),
        "xls" => ("application/vnd.ms-excel", false, false),
        "ppt" => ("application/vnd.ms-powerpoint", false, false),
        "zip" => ("application/zip", false, false),
        "csv" => ("text/csv; charset=utf-8", false, false),
        "txt" | "md" | "log" => ("text/plain; charset=utf-8", false, false),
        "json" => ("application/json", false, false),
        _ => ("application/octet-stream", false, false),
    };
    ContentPolicy { mime, inline: inline && size <= MAX_PREVIEW_BYTES, sandbox }
}

/// The Content-Security-Policy of HTML and SVG: no scripts, no network, no plugins, a unique origin.
pub const SANDBOX_CSP: &str = "sandbox; default-src 'none'; img-src data:; style-src 'unsafe-inline'";

/// `Content-Disposition` for `name`: `attachment` or `inline`, with an ASCII fallback and the
/// RFC 5987 `filename*=UTF-8''` form (the original name, percent-encoded).
pub fn content_disposition(inline: bool, name: &str) -> String {
    let fallback: String = name.chars().map(|c| if c.is_ascii_graphic() && !matches!(c, '"' | '\\' | '%' | ';') || c == ' ' { c } else { '_' }).collect();
    let mut enc = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~') {
            enc.push(b as char);
        } else {
            enc.push_str(&format!("%{b:02X}"));
        }
    }
    format!("{}; filename=\"{fallback}\"; filename*=UTF-8''{enc}", if inline { "inline" } else { "attachment" })
}

#[cfg(test)]
mod tests;

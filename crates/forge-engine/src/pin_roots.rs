//! The path rules under file pins and the project setting `pin_roots` (docs/design/pins.md, "File
//! pins"): canonical paths, "is inside", and the validation of `pin_roots` entries. A low module (it
//! depends on `util` only, so `Engine::patch_project` may validate with it); `pin_files` builds the
//! allowed roots and the file resolution on top of it.

use crate::util::paths::{clean_verbatim, is_absolute_str};
use std::path::{Component, Path, PathBuf};

/// Most `pin_roots` entries.
pub const MAX_PIN_ROOTS: usize = 20;

pub fn canonical(p: &Path) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(p).map(clean_verbatim)
}

fn key(p: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(p.to_string_lossy().to_lowercase())
    } else {
        p.to_path_buf()
    }
}

/// `p` is `root` or inside it (both canonical).
pub fn is_under(p: &Path, root: &Path) -> bool {
    key(p).starts_with(key(root))
}

pub fn overlaps(a: &Path, b: &Path) -> bool {
    is_under(a, b) || is_under(b, a)
}


/// Folders a `pin_roots` entry may not be, or contain, or lie inside of: system folders, the app's
/// folder and Forge's data folder.
pub fn forbidden_for_roots(data_dir: Option<&Path>) -> Vec<(PathBuf, &'static str)> {
    let mut v: Vec<(PathBuf, &'static str)> = Vec::new();
    if let Some(d) = data_dir {
        v.push((d.to_path_buf(), "Forge's data folder"));
    }
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        v.push((dir, "Forge's program folder"));
    }
    for var in ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramData"] {
        if let Some(d) = std::env::var_os(var).filter(|d| !d.is_empty()) {
            v.push((PathBuf::from(d), "a system folder"));
        }
    }
    if !cfg!(windows) {
        for d in ["/etc", "/usr", "/bin", "/sbin", "/lib", "/boot", "/dev", "/proc", "/sys", "/var", "/root"] {
            v.push((PathBuf::from(d), "a system folder"));
        }
    }
    v.into_iter().map(|(d, why)| (canonical(&d).unwrap_or(d), why)).collect()
}

pub fn profile_root() -> Option<PathBuf> {
    crate::util::paths::home_dir().map(PathBuf::from).map(|h| canonical(&h).unwrap_or(h))
}

/// Check one `pin_roots` entry; the canonical folder.
pub fn check_root(entry: &str, forbidden: &[(PathBuf, &'static str)], profile: Option<&Path>) -> Result<PathBuf, String> {
    let e = entry.trim();
    if e.is_empty() || e.chars().any(char::is_control) || e.chars().count() > 500 {
        return Err("pin_roots: an entry is empty, has control characters or is longer than 500 characters".into());
    }
    if !is_absolute_str(e) {
        return Err(format!("pin_roots: `{e}` is not an absolute path"));
    }
    let c = canonical(Path::new(e)).map_err(|_| format!("pin_roots: `{e}` does not exist"))?;
    if !c.is_dir() {
        return Err(format!("pin_roots: `{e}` is not a folder"));
    }
    if c.components().filter(|x| matches!(x, Component::Normal(_))).count() == 0 {
        return Err(format!("pin_roots: `{e}` is a drive or filesystem root; name a folder below it"));
    }
    if let Some(p) = profile {
        if is_under(p, &c) {
            return Err(format!("pin_roots: `{e}` is your user profile folder or one of its parents; name a folder below it"));
        }
    }
    for (f, why) in forbidden {
        if overlaps(&c, f) {
            return Err(format!("pin_roots: `{e}` is, contains or lies inside {why} (`{}`)", f.display()));
        }
    }
    Ok(c)
}

/// Validate the `pin_roots` setting of `project` (absolute, existing folders, not a drive root, not
/// the profile root, not a system, Forge data or app folder); the list with duplicates removed.
pub fn validate_pin_roots(data_dir: Option<&Path>, list: &[String]) -> Result<Vec<String>, String> {
    if list.len() > MAX_PIN_ROOTS {
        return Err(format!("pin_roots: at most {MAX_PIN_ROOTS} folders"));
    }
    let (forbidden, profile) = (forbidden_for_roots(data_dir), profile_root());
    let mut out: Vec<String> = Vec::new();
    for e in list {
        check_root(e, &forbidden, profile.as_deref())?;
        let t = e.trim().to_string();
        if !out.contains(&t) {
            out.push(t);
        }
    }
    Ok(out)
}

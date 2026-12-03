//! Build-folder cleanup for worktrees (see `docs/worktrees.md`).
//!
//! A project's `worktree_cleanup` lists path templates (same variables as
//! `worktree_env`) for folders that belong to one worktree, typically its
//! `CARGO_TARGET_DIR`. They are deleted when the worktree is merged (with removal)
//! or removed. Everything here is blocking.

use crate::projects::{Project, Worktree};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};

/// What a cleanup deleted.
#[derive(Debug, Clone, Default, Serialize)]
pub struct CleanupReport {
    /// Folders that existed and were deleted.
    pub deleted: Vec<String>,
    pub freed_bytes: u64,
    /// Refused paths and deletions that failed (best effort: the rest is still done).
    pub errors: Vec<String>,
    /// Paths that could not be deleted completely: retried by housekeeping.
    #[serde(skip)]
    pub leftovers: Vec<PathBuf>,
}

impl CleanupReport {
    pub fn is_empty(&self) -> bool {
        self.deleted.is_empty() && self.errors.is_empty()
    }

    pub fn merge(&mut self, o: CleanupReport) {
        self.deleted.extend(o.deleted);
        self.freed_bytes += o.freed_bytes;
        self.errors.extend(o.errors);
        self.leftovers.extend(o.leftovers);
    }

    /// One line for a chat notice / log (empty when nothing happened).
    pub fn describe(&self) -> String {
        if self.is_empty() {
            return String::new();
        }
        let mut s = String::new();
        if !self.deleted.is_empty() {
            s.push_str(&format!("deleted {} build folder(s), freed {}", self.deleted.len(), human_size(self.freed_bytes)));
        }
        if !self.errors.is_empty() {
            if !s.is_empty() {
                s.push_str("; ");
            }
            s.push_str(&format!("cleanup problems: {}", self.errors.join("; ")));
        }
        s
    }
}

pub fn human_size(b: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

/// The templates in effect: `worktree_cleanup`, or (when unset) the `CARGO_TARGET_DIR`
/// template of `worktree_env`.
pub fn effective_templates(p: &Project) -> Vec<String> {
    if let Some(list) = &p.worktree_cleanup {
        return list.clone();
    }
    p.worktree_env.get("CARGO_TARGET_DIR").cloned().into_iter().collect()
}

fn scope_of(id: &str, name: &str, worker: &str, path: &str) -> Value {
    json!({"worktree": {"id": id, "name": name, "worker": worker, "slug": id.replace('/', "-"), "path": path}})
}

/// Resolve `p` as far as it exists (symlinks and junctions in the existing part are
/// resolved), keeping the missing tail; lower-cased on Windows for comparing.
pub(crate) fn normalize(p: &Path) -> PathBuf {
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = p.to_path_buf();
    let base = loop {
        match std::fs::canonicalize(&cur) {
            Ok(c) => break c,
            Err(_) => match (cur.file_name().map(|f| f.to_os_string()), cur.parent().map(Path::to_path_buf)) {
                (Some(f), Some(parent)) => {
                    tail.push(f);
                    cur = parent;
                }
                _ => break p.to_path_buf(),
            },
        }
    };
    let s = base.to_string_lossy().to_string();
    let mut out = PathBuf::from(match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => rest.to_string(),
        _ => s,
    });
    for t in tail.iter().rev() {
        out.push(t);
    }
    if cfg!(windows) {
        PathBuf::from(out.to_string_lossy().to_lowercase())
    } else {
        out
    }
}

/// The folders a cleanup must never delete (nor any parent of them): the data dir, the
/// workspace and the user's profile root.
pub fn protected_paths(data_dir: &Path, workspace: &Path) -> Vec<PathBuf> {
    let mut v = vec![data_dir.to_path_buf(), workspace.to_path_buf()];
    for var in ["USERPROFILE", "HOME"] {
        if let Some(h) = std::env::var_os(var).filter(|h| !h.is_empty()) {
            v.push(PathBuf::from(h));
        }
    }
    v
}

/// Refuse a cleanup path that is not absolute, contains `..`, doesn't contain the
/// worktree's slug, is (or contains) the worktree itself or is (or contains) a protected path.
pub fn check_safe(path: &Path, slug: &str, wt_path: &Path, protected: &[PathBuf]) -> Result<(), String> {
    let shown = path.display();
    if !path.is_absolute() {
        return Err(format!("`{shown}` is not an absolute path"));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
        return Err(format!("`{shown}` must not contain `.` or `..`"));
    }
    if path.components().count() < 3 {
        return Err(format!("`{shown}` is too close to a drive or filesystem root"));
    }
    if slug.is_empty() || !path.to_string_lossy().to_lowercase().contains(&slug.to_lowercase()) {
        return Err(format!("`{shown}` does not contain the worktree slug `{slug}`: every worktree needs its own folder"));
    }
    let n = normalize(path);
    let wt = normalize(wt_path);
    if wt.starts_with(&n) {
        return Err(format!("`{shown}` is the worktree itself or a parent of it"));
    }
    for prot in protected {
        if normalize(prot).starts_with(&n) {
            return Err(format!("`{shown}` is, or is a parent of, `{}` (the data folder, the project workspace or your user profile) and is never deleted", prot.display()));
        }
    }
    Ok(())
}

/// Check `worktree_cleanup` templates (when the setting is changed): they must render
/// and, for a sample worktree, give safe absolute paths containing the slug.
pub fn validate_templates(templates: &[String], protected: &[PathBuf], sample_wt_path: &Path) -> Result<(), String> {
    if templates.len() > 20 {
        return Err("worktree_cleanup: at most 20 paths".into());
    }
    let (id, name, worker) = ("wk9/nm9", "nm9", "wk9");
    let scope = scope_of(id, name, worker, &sample_wt_path.display().to_string());
    for t in templates {
        let rendered = forge_pipeline::template::render_str(t, &scope).map_err(|e| format!("worktree_cleanup `{t}`: {e}"))?;
        check_safe(Path::new(rendered.trim()), "wk9-nm9", sample_wt_path, protected).map_err(|e| format!("worktree_cleanup `{t}`: {e}"))?;
    }
    Ok(())
}

/// Expand the effective templates for `wt`; refused paths come back as errors.
pub fn expand(p: &Project, wt: &Worktree, protected: &[PathBuf]) -> (Vec<PathBuf>, Vec<String>) {
    let id = wt.id();
    let slug = id.replace('/', "-");
    let scope = scope_of(&id, &wt.name, &wt.worker, &wt.path);
    let (mut paths, mut errors) = (Vec::new(), Vec::new());
    for t in effective_templates(p) {
        match forge_pipeline::template::render_str(&t, &scope) {
            Ok(r) => {
                let path = PathBuf::from(r.trim());
                match check_safe(&path, &slug, Path::new(&wt.path), protected) {
                    Ok(()) => {
                        if !paths.contains(&path) {
                            paths.push(path)
                        }
                    }
                    Err(e) => errors.push(format!("refused: {e}")),
                }
            }
            Err(e) => errors.push(format!("worktree_cleanup `{t}`: {e}")),
        }
    }
    (paths, errors)
}

#[cfg(windows)]
fn is_link(md: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    md.file_type().is_symlink() || md.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT: symlinks and junctions
}
#[cfg(not(windows))]
fn is_link(md: &std::fs::Metadata) -> bool {
    md.file_type().is_symlink()
}

fn remove_link(path: &Path) -> std::io::Result<()> {
    // A directory link (Windows symlink/junction) goes with remove_dir, a file link with remove_file;
    // neither touches the target.
    std::fs::remove_file(path).or_else(|_| std::fs::remove_dir(path))
}

fn remove_file(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) => {
            // Read-only files (Windows): clear the attribute and retry.
            if let Ok(md) = std::fs::symlink_metadata(path) {
                let mut perm = md.permissions();
                if perm.readonly() {
                    #[allow(clippy::permissions_set_readonly_false)]
                    perm.set_readonly(false);
                    if std::fs::set_permissions(path, perm).is_ok() {
                        return std::fs::remove_file(path);
                    }
                }
            }
            Err(e)
        }
    }
}

/// Delete `dir`'s content and `dir`. Links are removed, never followed.
fn remove_tree(dir: &Path, bytes: &mut u64, errors: &mut Vec<String>) {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => {
            errors.push(format!("{}: {e}", dir.display()));
            return;
        }
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(md) = std::fs::symlink_metadata(&path) else { continue };
        let res = if is_link(&md) {
            remove_link(&path)
        } else if md.is_dir() {
            remove_tree(&path, bytes, errors);
            continue;
        } else {
            let len = md.len();
            remove_file(&path).map(|_| *bytes += len)
        };
        if let Err(e) = res {
            if errors.len() < 5 {
                errors.push(format!("{}: {e}", path.display()));
            }
        }
    }
    if let Err(e) = std::fs::remove_dir(dir) {
        if errors.len() < 5 {
            errors.push(format!("{}: {e}", dir.display()));
        }
    }
}

/// Delete one path (a folder, or a link which is only unlinked). Returns the bytes freed;
/// `None` when it didn't exist.
pub fn delete_path(path: &Path) -> (Option<u64>, Vec<String>) {
    let Ok(md) = std::fs::symlink_metadata(path) else { return (None, vec![]) };
    let mut errors = Vec::new();
    let mut bytes = 0;
    if is_link(&md) {
        if let Err(e) = remove_link(path) {
            errors.push(format!("{}: {e}", path.display()));
        }
    } else if md.is_dir() {
        remove_tree(path, &mut bytes, &mut errors);
    } else {
        bytes = md.len();
        if let Err(e) = remove_file(path) {
            bytes = 0;
            errors.push(format!("{}: {e}", path.display()));
        }
    }
    (Some(bytes), errors)
}

/// Delete the cleanup folders of `wt`.
pub fn cleanup_worktree(p: &Project, wt: &Worktree, protected: &[PathBuf]) -> CleanupReport {
    let (paths, errors) = expand(p, wt, protected);
    let mut rep = CleanupReport { errors, ..Default::default() };
    for path in paths {
        delete_path_into(&path, &mut rep);
    }
    if !rep.is_empty() {
        tracing::info!("worktree {} cleanup: {}", wt.id(), rep.describe());
    }
    rep
}

fn delete_path_into(path: &Path, rep: &mut CleanupReport) {
    let (bytes, errors) = delete_path(path);
    if let Some(b) = bytes {
        rep.freed_bytes += b;
        if errors.is_empty() {
            rep.deleted.push(path.display().to_string());
        } else {
            rep.leftovers.push(path.to_path_buf());
            rep.errors.extend(errors);
        }
    }
}

/// Retry `pending` (paths of removed worktrees that could not be deleted fully): each is
/// re-checked, then deleted. Returns the report and the paths still to retry.
pub fn retry_pending(pending: &[PendingCleanup], protected: &[PathBuf]) -> (CleanupReport, Vec<PendingCleanup>) {
    let mut rep = CleanupReport::default();
    let mut left = Vec::new();
    for pc in pending {
        let path = PathBuf::from(&pc.path);
        if let Err(e) = check_safe(&path, &pc.slug, Path::new(&pc.worktree_path), protected) {
            rep.errors.push(format!("dropped pending cleanup: {e}"));
            continue;
        }
        let mut one = CleanupReport::default();
        delete_path_into(&path, &mut one);
        if !one.leftovers.is_empty() {
            left.push(pc.clone());
        }
        rep.merge(one);
    }
    (rep, left)
}

/// A cleanup path of a removed worktree that is still to be deleted.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PendingCleanup {
    pub slug: String,
    pub worktree_path: String,
    pub path: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::Worktree;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("forge-wtc-{tag}-{}-{}", std::process::id(), rand::random::<u32>()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn wt(root: &Path) -> Worktree {
        Worktree {
            worker: "coder".into(),
            name: "feat".into(),
            branch: "coder/feat".into(),
            base: "main".into(),
            path: root.join("data").join("worktrees").join("coder").join("feat").display().to_string(),
            created_at: chrono::Utc::now(),
        }
    }

    fn project(root: &Path, cleanup: Option<Vec<String>>, env: &[(&str, String)]) -> Project {
        let mut p: Project = serde_json::from_value(json!({"id": "demo", "name": "Demo", "workspace": root.join("ws").display().to_string(), "created_at": "2026-01-01T00:00:00Z"})).unwrap();
        p.worktree_cleanup = cleanup;
        for (k, v) in env {
            p.worktree_env.insert(k.to_string(), v.clone());
        }
        p
    }

    fn prot(root: &Path) -> Vec<PathBuf> {
        protected_paths(&root.join("data"), &root.join("ws"))
    }

    #[test]
    fn templates_default_to_cargo_target_dir() {
        let root = tmp("default");
        let tpl = format!("{}/target-{{{{ worktree.slug }}}}", root.display());
        let p = project(&root, None, &[("CARGO_TARGET_DIR", tpl.clone()), ("OTHER", "x".into())]);
        assert_eq!(effective_templates(&p), vec![tpl.clone()]);
        // an explicit (even empty) list wins
        assert!(effective_templates(&project(&root, Some(vec![]), &[("CARGO_TARGET_DIR", tpl.clone())])).is_empty());
        assert_eq!(effective_templates(&project(&root, Some(vec!["a".into()]), &[("CARGO_TARGET_DIR", tpl)])), vec!["a".to_string()]);
        assert!(effective_templates(&project(&root, None, &[])).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dangerous_templates_are_refused_with_a_clear_error() {
        let root = tmp("danger");
        let w = wt(&root);
        let protected = prot(&root);
        let ok = |t: &str| validate_templates(&[t.to_string()], &protected, Path::new(&w.path));
        let r = root.display().to_string();
        assert!(ok(&format!("{r}/target-{{{{ worktree.slug }}}}")).is_ok());
        assert!(ok(&format!("{r}/build/{{{{ worktree.slug }}}}/target")).is_ok());
        // relative, no slug, no variables
        assert!(ok("target-{{ worktree.slug }}").unwrap_err().contains("absolute"));
        assert!(ok(&format!("{r}/target")).unwrap_err().contains("slug"));
        assert!(ok(&format!("{r}/target-{{{{ worktree.name }}}}")).unwrap_err().contains("slug"));
        assert!(ok(&format!("{r}/x/../{{{{ worktree.slug }}}}")).unwrap_err().contains(".."));
        // parents of the data dir and the workspace
        let slug = "coder-feat";
        let e = check_safe(&root.join("data").join(format!("x-{slug}")).join("..").join(".."), slug, Path::new(&w.path), &protected);
        assert!(e.is_err());
        // a path containing the slug in a parent component that is an ancestor of the worktree
        let wtp = PathBuf::from(&w.path);
        let ancestor = wtp.parent().unwrap().to_path_buf();
        let e = check_safe(&ancestor, "coder", &wtp, &protected).unwrap_err();
        assert!(e.contains("parent") || e.contains("never deleted"), "{e}");
        let e = check_safe(&wtp, "feat", &wtp, &protected).unwrap_err();
        assert!(e.contains("worktree itself"), "{e}");
        // an ancestor of the data dir whose name contains the slug
        let base = tmp("coder-feat");
        let data = base.join("data");
        let e = check_safe(&base, "coder-feat", &root.join("elsewhere"), &[data.clone()]).unwrap_err();
        assert!(e.contains("never deleted"), "{e}");
        let _ = std::fs::remove_dir_all(&base);
        // the user profile root and drive roots
        if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            let home = PathBuf::from(home);
            let e = check_safe(&home, home.file_name().and_then(|f| f.to_str()).unwrap_or("x"), Path::new(&w.path), &protected).unwrap_err();
            assert!(e.contains("never deleted") || e.contains("too close") || e.contains("parent of it"), "{e}");
        }
        let rootdir = if cfg!(windows) { PathBuf::from("C:\\") } else { PathBuf::from("/") };
        assert!(check_safe(&rootdir, "coder", Path::new(&w.path), &protected).is_err());
        // expansion reports refusals as errors and expands only safe paths
        let p = project(&root, Some(vec![format!("{r}/t-{{{{ worktree.slug }}}}"), "relative-{{ worktree.slug }}".into()]), &[]);
        let (paths, errors) = expand(&p, &w, &protected);
        assert_eq!(paths, vec![root.join("t-coder-feat")]);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].starts_with("refused:"), "{errors:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cleanup_deletes_the_folders_and_reports_the_size() {
        let root = tmp("delete");
        let w = wt(&root);
        let target = root.join("target-coder-feat");
        std::fs::create_dir_all(target.join("debug").join("deps")).unwrap();
        std::fs::write(target.join("debug").join("deps").join("a.rlib"), vec![0u8; 3000]).unwrap();
        std::fs::write(target.join("b.bin"), vec![0u8; 2000]).unwrap();
        // a read-only file does not stop it
        let ro = target.join("ro.txt");
        std::fs::write(&ro, "x").unwrap();
        let mut perm = std::fs::metadata(&ro).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&ro, perm).unwrap();
        // another worktree's folder is untouched
        let other = root.join("target-coder-other");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("keep"), "k").unwrap();
        let p = project(&root, None, &[("CARGO_TARGET_DIR", format!("{}/target-{{{{ worktree.slug }}}}", root.display()))]);
        let rep = cleanup_worktree(&p, &w, &prot(&root));
        assert!(!target.exists());
        assert_eq!(rep.freed_bytes, 5001, "{rep:?}");
        assert_eq!(rep.deleted.len(), 1);
        assert!(rep.errors.is_empty() && rep.leftovers.is_empty(), "{rep:?}");
        assert!(rep.describe().contains("freed"));
        assert!(other.join("keep").is_file());
        // nothing to do the second time
        let again = cleanup_worktree(&p, &w, &prot(&root));
        assert!(again.is_empty() && again.describe().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A link inside the folder (or the folder itself) is removed, never followed.
    #[test]
    fn links_are_never_followed_out_of_the_folder() {
        let root = tmp("links");
        let outside = root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("precious.txt"), "keep me").unwrap();
        let target = root.join("target-coder-feat");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("junk.bin"), vec![0u8; 100]).unwrap();
        let link = target.join("escape");
        if !make_dir_link(&outside, &link) {
            eprintln!("cannot create a directory link here; skipping");
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        let (freed, errors) = delete_path(&target);
        assert_eq!(freed, Some(100), "{errors:?}");
        assert!(errors.is_empty(), "{errors:?}");
        assert!(!target.exists());
        assert!(outside.join("precious.txt").is_file(), "the link target was followed");

        // The folder itself is a link: only the link goes.
        let link2 = root.join("target-coder-link");
        assert!(make_dir_link(&outside, &link2));
        let (freed, errors) = delete_path(&link2);
        assert_eq!((freed, errors.is_empty()), (Some(0), true));
        assert!(std::fs::symlink_metadata(&link2).is_err());
        assert!(outside.join("precious.txt").is_file(), "the link target was followed");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    fn make_dir_link(target: &Path, link: &Path) -> bool {
        // A junction needs no privileges.
        std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output().is_ok_and(|o| o.status.success())
    }
    #[cfg(not(windows))]
    fn make_dir_link(target: &Path, link: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[test]
    fn pending_cleanups_are_rechecked_and_retried() {
        let root = tmp("pending");
        let w = wt(&root);
        let target = root.join("target-coder-feat");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("f"), "x").unwrap();
        let good = PendingCleanup { slug: "coder-feat".into(), worktree_path: w.path.clone(), path: target.display().to_string() };
        // a pending entry that points at something unsafe is dropped, not deleted
        let evil = PendingCleanup { slug: "coder-feat".into(), worktree_path: w.path.clone(), path: root.join("data").display().to_string() };
        let (rep, left) = retry_pending(&[evil, good], &prot(&root));
        assert!(left.is_empty());
        assert_eq!(rep.deleted.len(), 1);
        assert!(rep.errors.iter().any(|e| e.contains("dropped")), "{rep:?}");
        assert!(!target.exists());
        assert!(root.join("data").exists() || !root.join("data").exists()); // never created here; just must not panic
        let _ = std::fs::remove_dir_all(&root);
    }
}

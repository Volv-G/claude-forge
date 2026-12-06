//! Reading a checkout under review, all through [`crate::git`]: the base commit, the tree
//! fingerprint (from a copy of the real index, which is never touched), the marker file, the
//! changed files, one file's content and the patch.

use super::{ChangedFile, ReviewError, Side};
use crate::git::{self, QUICK, SLOW};
use std::path::{Path, PathBuf};

/// The empty tree: the base of a repository without commits.
pub const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// Largest file content served.
pub const MAX_CONTENT_BYTES: usize = 2 * 1024 * 1024;
/// Largest patch served (cut beyond).
pub const MAX_PATCH_BYTES: usize = 5 * 1024 * 1024;
/// Name of the marker file in a checkout's git directory.
pub const MARKER_FILE: &str = "forge-instance";

fn internal(e: anyhow::Error) -> ReviewError {
    ReviewError::Internal(format!("{e:#}"))
}

/// The commit `HEAD` points at, if any.
pub fn head_commit(dir: &Path) -> Option<String> {
    let o = git::run(dir, &["rev-parse", "--verify", "--quiet", "HEAD"], QUICK).ok()?;
    Some(o.stdout.trim().to_string()).filter(|s| o.ok && !s.is_empty())
}

/// What the change is compared against: the merge-base with the worktree's base branch, or
/// (main workspace) the `HEAD` recorded when the run started, or the current `HEAD`.
pub fn base_commit(dir: &Path, base_branch: Option<&str>, run_base: Option<&str>) -> Result<String, ReviewError> {
    if let Some(b) = base_branch.filter(|b| !b.trim().is_empty()) {
        let o = git::run(dir, &["merge-base", "HEAD", b], QUICK).map_err(internal)?;
        if o.ok && !o.stdout.trim().is_empty() {
            return Ok(o.stdout.trim().to_string());
        }
    }
    if let Some(c) = run_base.filter(|c| !c.trim().is_empty()) {
        return Ok(c.trim().to_string());
    }
    Ok(head_commit(dir).unwrap_or_else(|| EMPTY_TREE.to_string()))
}

/// The checkout's own git directory (`.git/worktrees/<name>` for a linked worktree).
pub fn git_dir(dir: &Path) -> Result<PathBuf, ReviewError> {
    let o = git::ok(dir, &["rev-parse", "--absolute-git-dir"], QUICK).map_err(internal)?;
    Ok(PathBuf::from(o.stdout.trim()))
}

/// Write this Forge's instance id into the checkout's git directory (never committed, never
/// part of any git config).
pub fn mark_checkout(dir: &Path, instance: &str) -> Result<(), ReviewError> {
    let path = git_dir(dir)?.join(MARKER_FILE);
    if std::fs::read_to_string(&path).is_ok_and(|s| s.trim() == instance) {
        return Ok(());
    }
    std::fs::write(&path, instance).map_err(|e| ReviewError::Internal(format!("cannot write {}: {e}", path.display())))
}

/// A fingerprint of the working tree (a tree id): `git add -A` + `git write-tree` on a copy of
/// the checkout's index in `tmp_dir`, so only changed files are hashed again and the real
/// index is left alone.
pub fn fingerprint(dir: &Path, tmp_dir: &Path) -> Result<String, ReviewError> {
    let o = git::ok(dir, &["rev-parse", "--git-path", "index"], QUICK).map_err(internal)?;
    let index = PathBuf::from(o.stdout.trim());
    let index = if index.is_absolute() { index } else { dir.join(index) };
    std::fs::create_dir_all(tmp_dir).map_err(|e| ReviewError::Internal(format!("cannot create {}: {e}", tmp_dir.display())))?;
    let tmp = tmp_dir.join(format!("review-index-{:016x}", rand::random::<u64>()));
    let result = (|| {
        if index.exists() {
            std::fs::copy(&index, &tmp).map_err(|e| ReviewError::Internal(format!("cannot copy the index: {e}")))?;
        }
        let env = [("GIT_INDEX_FILE".to_string(), tmp.display().to_string())];
        let add = git::run_env(dir, &["add", "-A"], SLOW, &env).map_err(internal)?;
        if !add.ok {
            return Err(ReviewError::Internal(format!("git add: {}", add.message())));
        }
        let tree = git::run_env(dir, &["write-tree"], QUICK, &env).map_err(internal)?;
        if !tree.ok {
            return Err(ReviewError::Internal(format!("git write-tree: {}", tree.message())));
        }
        Ok(tree.stdout.trim().to_string())
    })();
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(tmp.with_extension("lock"));
    result
}

fn is_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8000).any(|b| *b == 0)
}

fn count_lines(bytes: &[u8]) -> u32 {
    if bytes.is_empty() {
        return 0;
    }
    let n = bytes.iter().filter(|b| **b == b'\n').count();
    (if bytes.ends_with(b"\n") { n } else { n + 1 }) as u32
}

/// Files that differ between `base` and the working tree, plus untracked files.
pub fn files(dir: &Path, base: &str) -> Result<Vec<ChangedFile>, ReviewError> {
    let raw = git::ok(dir, &["diff", "--raw", "-z", "-M", base], SLOW).map_err(internal)?.stdout;
    let mut out: Vec<ChangedFile> = Vec::new();
    let mut it = raw.split('\0').filter(|s| !s.is_empty());
    while let Some(head) = it.next() {
        let Some(head) = head.strip_prefix(':') else { continue };
        let f: Vec<&str> = head.split_whitespace().collect();
        if f.len() < 5 {
            continue;
        }
        let (old_mode, new_mode, status) = (f[0], f[1], f[4]);
        let symlink = old_mode == "120000" || new_mode == "120000";
        let kind = status.chars().next().unwrap_or('M');
        let (path, old_path) = if matches!(kind, 'R' | 'C') {
            let old = it.next().unwrap_or_default().to_string();
            let new = it.next().unwrap_or_default().to_string();
            (new, Some(old))
        } else {
            (it.next().unwrap_or_default().to_string(), None)
        };
        let status = match kind {
            'A' | 'C' => "A",
            'D' => "D",
            'R' => "R",
            _ => "M",
        };
        out.push(ChangedFile { path, old_path: old_path.filter(|_| status == "R"), status: status.into(), binary: false, additions: 0, deletions: 0, symlink });
    }
    // Line counts (`-` means binary).
    let num = git::ok(dir, &["diff", "--numstat", "-z", "-M", base], SLOW).map_err(internal)?.stdout;
    let mut it = num.split('\0');
    while let Some(entry) = it.next() {
        let mut parts = entry.splitn(3, '\t');
        let (Some(a), Some(d), Some(p)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let path = if p.is_empty() {
            let _old = it.next();
            it.next().unwrap_or_default().to_string()
        } else {
            p.to_string()
        };
        if let Some(f) = out.iter_mut().find(|f| f.path == path) {
            f.binary = a == "-" && d == "-";
            f.additions = a.parse().unwrap_or(0);
            f.deletions = d.parse().unwrap_or(0);
        }
    }
    let untracked = git::ok(dir, &["ls-files", "--others", "--exclude-standard", "-z"], SLOW).map_err(internal)?.stdout;
    for path in untracked.split('\0').filter(|s| !s.is_empty()) {
        let full = dir.join(path);
        let meta = std::fs::symlink_metadata(&full);
        let symlink = meta.as_ref().is_ok_and(|m| m.file_type().is_symlink());
        let (binary, additions) = if symlink {
            (false, 1)
        } else {
            match std::fs::read(&full) {
                Ok(b) => (is_binary(&b), if is_binary(&b) { 0 } else { count_lines(&b) }),
                Err(_) => (false, 0),
            }
        };
        out.push(ChangedFile { path: path.to_string(), old_path: None, status: "A".into(), binary, additions, deletions: 0, symlink });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

fn canonical(p: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(p).ok().map(crate::util::paths::clean_verbatim)
}

fn link_text(p: &Path) -> Result<String, ReviewError> {
    std::fs::read_link(p).map(|t| t.to_string_lossy().replace('\\', "/")).map_err(|e| ReviewError::Internal(format!("cannot read the link: {e}")))
}

/// The text of one changed file on one side. The path must be one of `files`; a symlink is
/// its link text (never the file it points to); a head-side file must stay under the
/// checkout (403 otherwise); binary content is refused, and so is anything over 2 MB.
pub fn content(dir: &Path, base: &str, files: &[ChangedFile], path: &str, side: Side) -> Result<String, ReviewError> {
    let path = path.trim().replace('\\', "/");
    let f = files
        .iter()
        .find(|f| f.path == path || (side == Side::Base && f.old_path.as_deref() == Some(path.as_str())))
        .ok_or_else(|| ReviewError::NotFound(format!("`{path}` is not a changed file of this review")))?;
    match side {
        Side::Base => {
            if f.status == "A" {
                return Ok(String::new());
            }
            let base_path = f.old_path.clone().unwrap_or_else(|| f.path.clone());
            if f.binary {
                return Err(ReviewError::Unsupported(format!("`{base_path}` is binary")));
            }
            let o = git::ok(dir, &["show", &format!("{base}:{base_path}")], SLOW).map_err(internal)?;
            if o.stdout.len() > MAX_CONTENT_BYTES {
                return Err(ReviewError::TooLarge(format!("`{base_path}` is larger than 2 MB")));
            }
            if o.stdout.contains('\0') {
                return Err(ReviewError::Unsupported(format!("`{base_path}` is binary")));
            }
            Ok(o.stdout)
        }
        Side::Head => {
            if f.status == "D" {
                return Ok(String::new());
            }
            let full = dir.join(&f.path);
            let meta = std::fs::symlink_metadata(&full).map_err(|_| ReviewError::NotFound(format!("`{}` is gone from the checkout", f.path)))?;
            if meta.file_type().is_symlink() {
                return link_text(&full);
            }
            let root = canonical(dir).ok_or_else(|| ReviewError::Internal("cannot resolve the checkout".into()))?;
            let real = canonical(&full).ok_or_else(|| ReviewError::NotFound(format!("`{}` is gone from the checkout", f.path)))?;
            if !real.starts_with(&root) {
                return Err(ReviewError::Forbidden(format!("`{}` resolves outside the checkout", f.path)));
            }
            if meta.len() as usize > MAX_CONTENT_BYTES {
                return Err(ReviewError::TooLarge(format!("`{}` is larger than 2 MB", f.path)));
            }
            let bytes = std::fs::read(&real).map_err(|e| ReviewError::Internal(format!("cannot read `{}`: {e}", f.path)))?;
            if is_binary(&bytes) {
                return Err(ReviewError::Unsupported(format!("`{}` is binary", f.path)));
            }
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        }
    }
}

/// The unified patch of the change: `git diff <base>`, plus untracked files as additions
/// (symlinks as their link text), cut at 5 MB.
pub fn patch(dir: &Path, base: &str, files: &[ChangedFile]) -> Result<String, ReviewError> {
    let mut out = git::ok(dir, &["diff", "-M", base], SLOW).map_err(internal)?.stdout;
    let untracked: std::collections::HashSet<String> = {
        let o = git::ok(dir, &["ls-files", "--others", "--exclude-standard", "-z"], SLOW).map_err(internal)?.stdout;
        o.split('\0').filter(|s| !s.is_empty()).map(String::from).collect()
    };
    for f in files.iter().filter(|f| untracked.contains(&f.path)) {
        if out.len() > MAX_PATCH_BYTES {
            break;
        }
        let full = dir.join(&f.path);
        let text = if f.symlink {
            link_text(&full).unwrap_or_default()
        } else if f.binary {
            out.push_str(&format!("diff --git a/{p} b/{p}\nnew file mode 100644\nBinary files /dev/null and b/{p} differ\n", p = f.path));
            continue;
        } else {
            match std::fs::read(&full) {
                Ok(b) if b.len() <= MAX_CONTENT_BYTES => String::from_utf8_lossy(&b).into_owned(),
                _ => continue,
            }
        };
        let mode = if f.symlink { "120000" } else { "100644" };
        let lines: Vec<&str> = text.lines().collect();
        out.push_str(&format!("diff --git a/{p} b/{p}\nnew file mode {mode}\n--- /dev/null\n+++ b/{p}\n@@ -0,0 +1,{n} @@\n", p = f.path, n = lines.len()));
        for l in &lines {
            out.push('+');
            out.push_str(l);
            out.push('\n');
        }
        if !text.ends_with('\n') && !text.is_empty() {
            out.push_str("\\ No newline at end of file\n");
        }
    }
    if out.len() > MAX_PATCH_BYTES {
        let mut cut = MAX_PATCH_BYTES;
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
        out.push_str("\n[patch cut at 5 MB]\n");
    }
    Ok(out)
}

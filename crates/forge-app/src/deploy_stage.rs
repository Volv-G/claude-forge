//! Staging of a build for the privileged apply task: `forge deploy-stage` copies the binary and the
//! built UI into the staging folder and writes a manifest with their hashes, last. The apply script
//! (`deploy/self-deploy/apply-staged.ps1`) enforces the same path rules and verifies the hashes before it
//! replaces anything.

use anyhow::{bail, Context, Result};
use forge_server::vscode_api::VSIX_FILE;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ManifestFile {
    /// `forge.exe` or `ui\...` (backslash separated).
    pub path: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub commit: String,
    pub built_at: String,
    pub requested_by_project: String,
    pub files: Vec<ManifestFile>,
}

/// Validate one manifest path with the rules apply-staged.ps1 enforces: only
/// `forge.exe` and files under `ui\`; no absolute paths, drive letters, `..`,
/// empty or odd components. Returns the normalized (backslash) path.
pub fn validate_path(path: &str) -> Result<String, String> {
    let norm = path.replace('/', "\\");
    if norm.is_empty() || norm.starts_with('\\') || norm.contains(':') {
        return Err(format!("absolute or drive path not allowed: `{path}`"));
    }
    let parts: Vec<&str> = norm.split('\\').collect();
    for p in &parts {
        if p.is_empty() || *p == "." || *p == ".." || p.ends_with('.') || p.ends_with(' ') || p.contains(['<', '>', '"', '|', '?', '*']) {
            return Err(format!("invalid path component in `{path}`"));
        }
    }
    if norm != "forge.exe" && !(parts[0] == "ui" && parts.len() >= 2) {
        return Err(format!("`{path}` is not allowed: only forge.exe and files under ui\\ can be deployed"));
    }
    Ok(norm)
}

impl Manifest {
    /// Structural checks (not the hashes; see [`verify_files`]).
    pub fn validate(&self) -> Result<(), String> {
        if self.commit.is_empty() || self.commit.len() > 64 || !self.commit.chars().all(|c| c.is_ascii_alphanumeric() || c == '+') {
            return Err(format!("bad commit `{}`", self.commit));
        }
        if self.commit.contains("dirty") || self.commit == "unknown" {
            return Err(format!("refusing to deploy a build of `{}`", self.commit));
        }
        let mut seen = std::collections::HashSet::new();
        for f in &self.files {
            let p = validate_path(&f.path)?;
            if !seen.insert(p.to_lowercase()) {
                return Err(format!("duplicate path `{}`", f.path));
            }
            if f.sha256.len() != 64 || !f.sha256.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')) {
                return Err(format!("bad sha256 for `{}`", f.path));
            }
        }
        for required in ["forge.exe", "ui\\index.html"] {
            if !seen.contains(required) {
                return Err(format!("manifest has no `{required}`"));
            }
        }
        Ok(())
    }
}

pub fn sha256_file(path: &Path) -> Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Check every listed file exists under `dir` as a regular file with the recorded hash.
#[allow(dead_code)] // the apply script verifies the hashes; the tests do it here
pub fn verify_files(dir: &Path, m: &Manifest) -> Result<()> {
    for f in &m.files {
        let rel = validate_path(&f.path).map_err(anyhow::Error::msg)?;
        let p = dir.join(rel.replace('\\', std::path::MAIN_SEPARATOR_STR));
        let meta = std::fs::symlink_metadata(&p).with_context(|| format!("missing staged file {}", f.path))?;
        if !meta.is_file() {
            bail!("staged file {} is not a regular file", f.path);
        }
        let actual = sha256_file(&p)?;
        if actual != f.sha256 {
            bail!("sha256 mismatch for {}", f.path);
        }
    }
    Ok(())
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<std::io::Result<_>>()?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        let meta = std::fs::symlink_metadata(&p)?;
        if meta.is_dir() {
            collect_files(root, &p, out)?;
        } else if meta.is_file() {
            out.push(p.strip_prefix(root)?.to_path_buf());
        } else {
            bail!("{} is a link or special file; not deploying it", p.display());
        }
    }
    Ok(())
}

/// Copy `exe`, `<src>/ui/dist` and, when built, `<src>/extensions/vscode/dist/forge-vscode.vsix` (as
/// `ui\vscode\forge-vscode.vsix`) into `staging` (emptied first) and write
/// `manifest.json` last, so a half-written staging area has no manifest and is
/// never applied. `commit` must be a clean commit id.
pub fn stage(src: &Path, exe: &Path, staging: &Path, commit: &str, project: &str) -> Result<Manifest> {
    let dist = src.join("ui").join("dist");
    if !exe.is_file() {
        bail!("{} not found (build first)", exe.display());
    }
    if !dist.join("index.html").is_file() {
        bail!("{} has no index.html (build the UI first)", dist.display());
    }
    // Refuse before touching staging, so a bad commit never wipes a good staged build.
    let probe = Manifest { commit: commit.to_string(), built_at: String::new(), requested_by_project: project.to_string(), files: vec![] };
    if let Err(e) = probe.validate() {
        if !e.contains("manifest has no") {
            bail!("{e}");
        }
    }
    std::fs::create_dir_all(staging)?;
    for e in std::fs::read_dir(staging)? {
        let p = e?.path();
        if std::fs::symlink_metadata(&p)?.is_dir() {
            std::fs::remove_dir_all(&p)?;
        } else {
            std::fs::remove_file(&p)?;
        }
    }
    let mut files = Vec::new();
    std::fs::copy(exe, staging.join("forge.exe")).context("copying forge.exe")?;
    files.push(ManifestFile { path: "forge.exe".into(), sha256: sha256_file(&staging.join("forge.exe"))? });
    let mut rels = Vec::new();
    collect_files(&dist, &dist, &mut rels)?;
    for rel in rels {
        let to = staging.join("ui").join(&rel);
        std::fs::create_dir_all(to.parent().unwrap())?;
        std::fs::copy(dist.join(&rel), &to).with_context(|| format!("copying {}", rel.display()))?;
        let path = format!("ui\\{}", rel.to_string_lossy().replace('/', "\\"));
        files.push(ManifestFile { path, sha256: sha256_file(&to)? });
    }
    // The VS Code extension goes under ui\ (the only folder the apply script installs), as
    // ui\vscode\forge-vscode.vsix, where the server looks for it (forge_server::vscode_api).
    let vsix = src.join("extensions").join("vscode").join("dist").join(VSIX_FILE);
    if vsix.is_file() {
        let to = staging.join("ui").join("vscode").join(VSIX_FILE);
        let path = format!("ui\\vscode\\{VSIX_FILE}");
        if files.iter().any(|f| f.path.eq_ignore_ascii_case(&path)) {
            bail!("ui/dist already has {path}");
        }
        std::fs::create_dir_all(to.parent().unwrap())?;
        std::fs::copy(&vsix, &to).context("copying the VS Code extension")?;
        files.push(ManifestFile { path, sha256: sha256_file(&to)? });
    } else {
        eprintln!("warning: {} not found; this build ships without the VS Code extension", vsix.display());
    }
    let manifest = Manifest {
        commit: commit.to_string(),
        built_at: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        requested_by_project: project.to_string(),
        files,
    };
    manifest.validate().map_err(anyhow::Error::msg)?;
    let tmp = staging.join("manifest.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&manifest)?)?;
    std::fs::rename(&tmp, staging.join("manifest.json"))?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("forge-deploy-{name}-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn path_rules() {
        for ok in ["forge.exe", "ui\\index.html", "ui/assets/app-1.js", "ui\\a\\b\\c.css"] {
            assert!(validate_path(ok).is_ok(), "{ok}");
        }
        for bad in [
            "claude.exe", "nssm.exe", "ui", "ui\\", "..\\forge.exe", "ui\\..\\..\\claude.exe", "C:\\Windows\\x", "\\forge.exe", "/forge.exe",
            "ui\\a:b", "", "ui\\\\x", "ui\\.\\x", "forge.exe\\x", "FORGE2.exe", "data\\users.json", "ui\\x.", "ui\\a|b",
        ] {
            assert!(validate_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn stage_writes_a_valid_manifest_and_verifies() {
        let root = tmp("stage");
        let (src, staging) = (root.join("src"), root.join("staging"));
        std::fs::create_dir_all(src.join("ui/dist/assets")).unwrap();
        std::fs::write(src.join("ui/dist/index.html"), "<html>").unwrap();
        std::fs::write(src.join("ui/dist/assets/a.js"), "x").unwrap();
        std::fs::write(root.join("forge.exe"), "binary").unwrap();
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("stale.txt"), "old").unwrap();

        let m = stage(&src, &root.join("forge.exe"), &staging, "abc1234", "demo").unwrap();
        assert_eq!(m.commit, "abc1234");
        assert_eq!(m.requested_by_project, "demo");
        let paths: Vec<&str> = m.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["forge.exe", "ui\\assets\\a.js", "ui\\index.html"]);
        assert!(!staging.join("stale.txt").exists());
        assert_eq!(m.files[0].sha256.len(), 64);
        let on_disk: Manifest = serde_json::from_slice(&std::fs::read(staging.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(on_disk, m);
        on_disk.validate().unwrap();
        verify_files(&staging, &on_disk).unwrap();

        // A built VS Code extension is staged under ui\vscode\.
        std::fs::create_dir_all(src.join("extensions/vscode/dist")).unwrap();
        std::fs::write(src.join("extensions/vscode/dist/forge-vscode.vsix"), "PK-vsix").unwrap();
        let m = stage(&src, &root.join("forge.exe"), &staging, "abc1234", "demo").unwrap();
        let paths: Vec<&str> = m.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["forge.exe", "ui\\assets\\a.js", "ui\\index.html", "ui\\vscode\\forge-vscode.vsix"]);
        assert_eq!(std::fs::read_to_string(staging.join("ui/vscode/forge-vscode.vsix")).unwrap(), "PK-vsix");
        verify_files(&staging, &m).unwrap();

        std::fs::write(staging.join("forge.exe"), "tampered").unwrap();
        assert!(verify_files(&staging, &on_disk).unwrap_err().to_string().contains("sha256 mismatch"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stage_refuses_dirty_or_missing_inputs() {
        let root = tmp("stage-bad");
        std::fs::write(root.join("forge.exe"), "b").unwrap();
        // no ui/dist
        assert!(stage(&root, &root.join("forge.exe"), &root.join("st"), "abc1234", "demo").is_err());
        std::fs::create_dir_all(root.join("ui/dist")).unwrap();
        std::fs::write(root.join("ui/dist/index.html"), "x").unwrap();
        assert!(stage(&root, &root.join("forge.exe"), &root.join("st"), "abc1234+dirty", "demo").is_err());
        assert!(stage(&root, &root.join("forge.exe"), &root.join("st"), "unknown", "demo").is_err());
        assert!(!root.join("st").join("manifest.json").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn manifest_validation() {
        let h = "a".repeat(64);
        let good = Manifest {
            commit: "abc1234".into(),
            built_at: "2026-01-01T00:00:00Z".into(),
            requested_by_project: "demo".into(),
            files: vec![ManifestFile { path: "forge.exe".into(), sha256: h.clone() }, ManifestFile { path: "ui\\index.html".into(), sha256: h.clone() }],
        };
        good.validate().unwrap();
        let mut m = good.clone();
        m.files.push(ManifestFile { path: "claude.exe".into(), sha256: h.clone() });
        assert!(m.validate().is_err());
        let mut m = good.clone();
        m.files[0].sha256 = "XYZ".into();
        assert!(m.validate().is_err());
        let mut m = good.clone();
        m.files.push(ManifestFile { path: "ui/index.html".into(), sha256: h.clone() });
        assert!(m.validate().unwrap_err().contains("duplicate"));
        let mut m = good.clone();
        m.files.remove(0);
        assert!(m.validate().unwrap_err().contains("forge.exe"));
        let mut m = good.clone();
        m.commit = "abc+dirty".into();
        assert!(m.validate().is_err());
    }
}

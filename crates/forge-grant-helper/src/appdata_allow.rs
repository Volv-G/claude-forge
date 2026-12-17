//! The user's AppData allow-list (docs/design/appdata-exceptions.md): exact folders under AppData that need no
//! exception step. It is its own user-only file, `appdata-allow.json`, so nothing but this module writes it, and it is
//! read from disk for every classification (an `appdata-allow add` or `remove` counts from the next request on).
//! The helper's `appdata-allow list|add|remove` command and the dialog's "Remember" both go through [`AllowList`].

use crate::security::Security;
use forge_grants::appdata::valid_allow_entry;
use forge_grants::policy::UserFolders;
use forge_grants::WinPath;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;

/// Where the allow-list is kept. `load` gives the raw entries (validated by the caller).
pub trait AllowList: Send + Sync {
    /// A missing list is empty; an unreadable or unparsable one is an error.
    fn load(&self) -> Result<Vec<String>, String>;
    /// Add a path (no-op when it is there already).
    fn add(&self, p: &WinPath) -> Result<(), String>;
    /// Remove a path (case-insensitive); `true` when it was there.
    fn remove(&self, p: &WinPath) -> Result<bool, String>;
}

/// An empty, in-memory list: the default of a helper that has no file, and the fake of the tests (its entries can
/// be changed "behind the helper's back").
#[derive(Default)]
pub struct MemAllowList {
    pub entries: Mutex<Vec<String>>,
    /// While set, `load` fails (an unparsable file).
    pub broken: Mutex<bool>,
}

impl MemAllowList {
    pub fn with(entries: &[&str]) -> MemAllowList {
        MemAllowList {
            entries: Mutex::new(entries.iter().map(|s| s.to_string()).collect()),
            broken: Mutex::new(false),
        }
    }
}

fn same_entry(entry: &str, p: &WinPath) -> bool {
    WinPath::parse(entry).is_ok_and(|e| e.same(p))
}

impl AllowList for MemAllowList {
    fn load(&self) -> Result<Vec<String>, String> {
        if *self.broken.lock().unwrap() {
            return Err("the allow-list can't be read".into());
        }
        Ok(self.entries.lock().unwrap().clone())
    }

    fn add(&self, p: &WinPath) -> Result<(), String> {
        let mut e = self.entries.lock().unwrap();
        if !e.iter().any(|x| same_entry(x, p)) {
            e.push(p.to_string());
        }
        Ok(())
    }

    fn remove(&self, p: &WinPath) -> Result<bool, String> {
        let mut e = self.entries.lock().unwrap();
        let before = e.len();
        e.retain(|x| !same_entry(x, p));
        Ok(e.len() != before)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct FileData {
    #[serde(default)]
    paths: Vec<String>,
}

/// `appdata-allow.json` next to the helper's config.
pub struct FileAllowList {
    pub path: PathBuf,
}

impl FileAllowList {
    fn read(&self) -> Result<FileData, String> {
        match std::fs::read_to_string(&self.path) {
            Ok(t) => serde_json::from_str(&t)
                .map_err(|e| format!("{} can't be parsed: {e}", self.path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(FileData::default()),
            Err(e) => Err(format!("reading {}: {e}", self.path.display())),
        }
    }

    /// Write through a temp file and rename.
    fn write(&self, d: &FileData) -> Result<(), String> {
        let text = serde_json::to_string_pretty(d).map_err(|e| e.to_string())?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, text).map_err(|e| format!("writing {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &self.path)
            .map_err(|e| format!("replacing {}: {e}", self.path.display()))
    }
}

impl AllowList for FileAllowList {
    fn load(&self) -> Result<Vec<String>, String> {
        self.read().map(|d| d.paths)
    }

    fn add(&self, p: &WinPath) -> Result<(), String> {
        let mut d = self.read()?;
        if !d.paths.iter().any(|x| same_entry(x, p)) {
            d.paths.push(p.to_string());
            self.write(&d)?;
        }
        Ok(())
    }

    fn remove(&self, p: &WinPath) -> Result<bool, String> {
        let mut d = self.read()?;
        let before = d.paths.len();
        d.paths.retain(|x| !same_entry(x, p));
        let removed = d.paths.len() != before;
        if removed {
            self.write(&d)?;
        }
        Ok(removed)
    }
}

/// `appdata-allow add <path>`: resolve the path, require a folder, validate the canonical path and store it.
pub fn add_entry(
    sec: &dyn Security,
    list: &dyn AllowList,
    folders: &UserFolders,
    input: &str,
) -> Result<WinPath, String> {
    let requested = WinPath::parse(input).map_err(|e| e.to_string())?;
    let resolved = sec
        .resolve(&requested.to_string())
        .map_err(|e| e.to_string())?;
    if !resolved.is_dir {
        return Err(format!("{} is not a folder", resolved.canonical));
    }
    let canonical = WinPath::parse(&resolved.canonical)
        .map_err(|e| format!("the resolved path {}: {e}", resolved.canonical))?;
    valid_allow_entry(&canonical, folders)?;
    list.add(&canonical)?;
    Ok(canonical)
}

/// `appdata-allow remove <path>`: the canonical form when the folder still exists, the literal one otherwise.
pub fn remove_entry(sec: &dyn Security, list: &dyn AllowList, input: &str) -> Result<bool, String> {
    let requested = WinPath::parse(input).map_err(|e| e.to_string())?;
    let target = sec
        .resolve(&requested.to_string())
        .ok()
        .and_then(|r| WinPath::parse(&r.canonical).ok())
        .unwrap_or_else(|| requested.clone());
    let mut removed = list.remove(&target)?;
    if !removed && !target.same(&requested) {
        removed = list.remove(&requested)?;
    }
    Ok(removed)
}

/// The entries that pass the rules, and the ones that don't with their reason.
pub fn effective(
    list: &dyn AllowList,
    folders: &UserFolders,
) -> Result<(Vec<WinPath>, Vec<(String, String)>), String> {
    let raw = list.load()?;
    Ok(forge_grants::appdata::allow_list(&raw, folders))
}

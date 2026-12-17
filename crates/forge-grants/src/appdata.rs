//! The AppData rules (docs/design/appdata-exceptions.md): everything under a user's AppData is refused unless it is a
//! folder below an area root (`AppData\Local\<x>`) that is not on the secret list, does not contain a listed folder
//! and, for writing, is not a code-autorun location. What passes is only an *exception*: the helper asks the user
//! once more (or finds the exact folder on the user's allow-list).
//!
//! Pure and shared: Forge's lexical estimate, the helper's authoritative classification and the helper's allow-list
//! validation all call [`check`], so they cannot disagree.

use crate::path::{eq_ci, WinPath};
use crate::policy::UserFolders;
use crate::request::Mode;

/// Folders (relative to every AppData area root) that are never granted, for read or write. A listed entry refuses
/// itself, everything inside it and every folder above it.
pub const SECRET: &[&str] = &[
    // Browsers and mail.
    "Google\\Chrome",
    "Google\\Chrome Beta",
    "Google\\Chrome SxS",
    "Chromium",
    "Microsoft\\Edge",
    "Mozilla",
    "BraveSoftware",
    "Opera Software",
    "Vivaldi",
    "Thunderbird",
    "Microsoft\\Outlook",
    // Windows secrets, cookies and caches.
    "Microsoft\\Credentials",
    "Microsoft\\Protect",
    "Microsoft\\Vault",
    "Microsoft\\Crypto",
    "Microsoft\\SystemCertificates",
    "Microsoft\\TokenBroker",
    "Microsoft\\IdentityCache",
    "Microsoft\\OneDrive",
    "Microsoft\\Windows\\PowerShell",
    "Microsoft\\Windows\\INetCookies",
    "Microsoft\\Windows\\INetCache",
    "Microsoft\\Windows\\WebCache",
    "Packages",
    "Temp",
    // Claude and Forge.
    "Claude",
    "claude-cli",
    "claude-cli-nodejs",
    "AnthropicClaude",
    "ClaudeForge",
    "ClaudeForgeGrantHelper",
    "Programs\\ClaudeForgeGrantHelper",
    // Developer and cloud credentials.
    "GitHub CLI",
    "gh",
    "GitCredentialManager",
    ".IdentityService",
    "gnupg",
    "ssh",
    "gcloud",
    "rclone",
    "NuGet",
    "FileZilla",
    "Docker",
    "Docker Desktop",
    // Editors with token stores.
    "Code",
    "Code - Insiders",
    "VSCodium",
    "Cursor",
    "Windsurf",
    // Password managers.
    "1Password",
    "Bitwarden",
    "KeePass",
    "KeePassXC",
    // Messaging, meetings and sync.
    "Discord",
    "Slack",
    "Microsoft\\Teams",
    "Signal",
    "Telegram Desktop",
    "WhatsApp",
    "Zoom",
    "Element",
    "Dropbox",
    "Google\\DriveFS",
    "Box",
    "Box Sync",
];

/// Folders (relative to every area root) that are never written: programs load code from there. Reading stays
/// possible where [`SECRET`] allows it.
pub const NO_WRITE: &[&str] = &["Microsoft", "npm", "Python", "Programs\\Python"];

/// The AppData area names directly below `AppData`.
const AREAS: &[&str] = &["Local", "Roaming", "LocalLow"];

/// What the rules say about a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppData {
    /// Not in any AppData area of the profile.
    Outside,
    /// Never grantable for this mode: the reason in plain words.
    Refused(String),
    /// Grantable only as an exception. `allow_listed`: the path is exactly an entry of the allow-list.
    Exception { allow_listed: bool },
}

/// The area roots: the three default ones and the redirected ones the helper knows.
fn area_roots(f: &UserFolders) -> Vec<WinPath> {
    let appdata = f.profile.join("AppData");
    let mut v: Vec<WinPath> = AREAS.iter().map(|a| appdata.join(a)).collect();
    for r in [&f.appdata_local, &f.appdata_roaming].into_iter().flatten() {
        if !v.iter().any(|x| x.same(r)) {
            v.push(r.clone());
        }
    }
    v
}

/// `<profile>\APPDAT~1\…` is `<profile>\AppData\…` (Forge can't resolve short names, so it assumes the likely one).
fn expand_short(path: &WinPath, profile: &WinPath) -> WinPath {
    if let Some(rel) = path.relative_to(profile) {
        if let Some(first) = rel.first() {
            let up = first.to_uppercase();
            if up.starts_with("APPDAT") && up.contains('~') {
                return profile.join("AppData").join(&rel[1..].join("\\"));
            }
        }
    }
    path.clone()
}

fn hits(a: &WinPath, t: &WinPath) -> Option<&'static str> {
    if a.same(t) {
        Some("is")
    } else if a.is_inside(t) {
        Some("is inside")
    } else if t.is_inside(a) {
        Some("contains")
    } else {
        None
    }
}

/// Apply the rules to `path` for `mode`. `allow` holds the user's exact allow-list entries (helper only).
pub fn check(path: &WinPath, mode: Mode, folders: &UserFolders, allow: &[WinPath]) -> AppData {
    let p = expand_short(path, &folders.profile);
    let appdata = folders.profile.join("AppData");
    let roots = area_roots(folders);

    // 1. Not in AppData at all.
    let near_appdata = hits(&p, &appdata).is_some() || roots.iter().any(|r| hits(&p, r).is_some());
    if !near_appdata {
        return AppData::Outside;
    }
    // 2. Broad roots: AppData, an area, anything directly in AppData, or a folder holding one of those.
    let broad = p.same(&appdata)
        || appdata.is_inside(&p)
        || roots.iter().any(|r| p.same(r) || r.is_inside(&p))
        || (p.is_inside(&appdata) && !roots.iter().any(|r| p.is_inside(r)));
    if broad {
        return AppData::Refused(format!(
            "{path} is AppData or one of its areas (Local, Roaming, LocalLow) or a folder holding them; ask for one folder inside, such as AppData\\Local\\<toolchain>"
        ));
    }
    // 3. Depth is guaranteed: the path is strictly inside an area root. 4. Secret folders, and the folders above them.
    for root in &roots {
        for s in SECRET {
            if let Some(how) = hits(&p, &root.join(s)) {
                return AppData::Refused(format!(
                    "{path} {how} AppData\\...\\{s} (credentials, browser profiles, messaging or Forge data) and is never shared"
                ));
            }
        }
    }
    // 5. Code-autorun locations are never written.
    if mode == Mode::Write {
        for root in &roots {
            for s in NO_WRITE {
                if let Some(how) = hits(&p, &root.join(s)) {
                    return AppData::Refused(format!(
                        "{path} {how} AppData\\...\\{s}: programs load code from there, so it can't be written"
                    ));
                }
            }
        }
    }
    // 6./7. An exception, on the allow-list or not.
    let allow_listed = allow.iter().any(|a| a.same(path));
    AppData::Exception { allow_listed }
}

/// May this path be on the allow-list? It must be an exception for reading (rules 1 to 5) inside AppData.
pub fn valid_allow_entry(path: &WinPath, folders: &UserFolders) -> Result<(), String> {
    match check(path, Mode::Read, folders, &[]) {
        AppData::Exception { .. } => Ok(()),
        AppData::Outside => Err(format!("{path} is not inside the AppData folder")),
        AppData::Refused(r) => Err(r),
    }
}

/// Parse and validate allow-list entries. Invalid ones come back with their reason (for the audit).
pub fn allow_list(
    entries: &[String],
    folders: &UserFolders,
) -> (Vec<WinPath>, Vec<(String, String)>) {
    let mut ok = vec![];
    let mut bad = vec![];
    for e in entries {
        match WinPath::parse(e) {
            Err(err) => bad.push((e.clone(), err.to_string())),
            Ok(p) => match valid_allow_entry(&p, folders) {
                Ok(()) => {
                    if !ok.iter().any(|x: &WinPath| x.same(&p)) {
                        ok.push(p)
                    }
                }
                Err(r) => bad.push((e.clone(), r)),
            },
        }
    }
    (ok, bad)
}

/// Is `name` one of the area names (case-insensitive)?
pub fn is_area(name: &str) -> bool {
    AREAS.iter().any(|a| eq_ci(a, name))
}

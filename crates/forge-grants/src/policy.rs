//! Classification of a target path for a mode (design 6.2): Forbidden, Dangerous, Elevated or Normal, with the rules
//! that decided it in plain words.
//!
//! The reference folders (profiles, known folders, OneDrive roots, system and Forge folders) are an input, so the
//! policy is the same code in Forge (a lexical estimate from default folder names) and in the helper (authoritative,
//! on the canonical path with the user's resolved known folders), and testable on every platform.
//!
//! Every list entry forbids itself, everything inside it, and **every folder above it**: a target that contains a
//! forbidden path is forbidden in the same way.

use crate::appdata::{self, AppData};
use crate::path::{eq_ci, WinPath};
use crate::request::{Mode, Risk};
use serde::{Deserialize, Serialize};

/// Entry count above which a target is Dangerous.
pub const DANGEROUS_ENTRIES: u64 = 50_000;

/// One user's folders. For the helper they come from `SHGetKnownFolderPath` and the OneDrive registry keys (and can
/// be redirected anywhere); for Forge's estimate [`UserFolders::defaults`] derives them from the profile path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserFolders {
    pub profile: WinPath,
    pub documents: Option<WinPath>,
    pub desktop: Option<WinPath>,
    pub downloads: Option<WinPath>,
    pub pictures: Option<WinPath>,
    pub videos: Option<WinPath>,
    pub music: Option<WinPath>,
    #[serde(default)]
    pub onedrive_roots: Vec<WinPath>,
    /// `FOLDERID_LocalAppData` when it is not `<profile>\AppData\Local` (a redirected folder).
    #[serde(default)]
    pub appdata_local: Option<WinPath>,
    /// `FOLDERID_RoamingAppData` when it is not `<profile>\AppData\Roaming`.
    #[serde(default)]
    pub appdata_roaming: Option<WinPath>,
}

impl UserFolders {
    /// The default layout of a profile: `<profile>\Documents`, `\Desktop`, … and no OneDrive roots.
    pub fn defaults(profile: WinPath) -> UserFolders {
        UserFolders {
            documents: Some(profile.join("Documents")),
            desktop: Some(profile.join("Desktop")),
            downloads: Some(profile.join("Downloads")),
            pictures: Some(profile.join("Pictures")),
            videos: Some(profile.join("Videos")),
            music: Some(profile.join("Music")),
            onedrive_roots: vec![],
            appdata_local: None,
            appdata_roaming: None,
            profile,
        }
    }

    /// The known folders with their names, in display order.
    fn known(&self) -> Vec<(&'static str, &WinPath)> {
        [
            ("Documents", &self.documents),
            ("Desktop", &self.desktop),
            ("Downloads", &self.downloads),
            ("Pictures", &self.pictures),
            ("Videos", &self.videos),
            ("Music", &self.music),
        ]
        .into_iter()
        .filter_map(|(n, p)| p.as_ref().map(|p| (n, p)))
        .collect()
    }
}

/// The reference folders the policy compares against.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reference {
    /// Folders that hold the profiles (`C:\Users`).
    pub profiles_dirs: Vec<WinPath>,
    /// The interactive user's folders (helper). `None` for Forge's estimate: then any profile may be the user's and
    /// its default layout is assumed.
    #[serde(default)]
    pub user: Option<UserFolders>,
    /// `%WINDIR%`, `Program Files`, `Program Files (x86)`, `ProgramData`.
    pub system_dirs: Vec<WinPath>,
    /// Forge's data and app folders.
    pub forge_dirs: Vec<WinPath>,
    /// The forge account's own profile (it has access already).
    #[serde(default)]
    pub forge_profile: Option<WinPath>,
    /// The exact AppData folders on the user's allow-list (helper only; Forge leaves it empty).
    #[serde(default)]
    pub appdata_allow: Vec<WinPath>,
}

/// What only the helper can know about a target after opening it. Forge passes [`TargetFacts::default`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetFacts {
    /// The canonical path differs from the requested one (beyond case).
    pub resolved_elsewhere: bool,
    /// `Some(false)` for a file, `Some(true)` for a folder.
    pub is_dir: Option<bool>,
    /// Number of entries in the target's subtree.
    pub entries: Option<u64>,
    /// Write targets: a `.git` folder somewhere inside.
    pub has_git: bool,
    /// Write targets: scripts, programs or build files inside ([`write_warnings`]).
    pub has_scripts: bool,
}

/// The outcome: the risk and the rules that raised it, in plain words (for a Forbidden target the first reason is the
/// one shown).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Classification {
    pub risk: Risk,
    pub reasons: Vec<String>,
    /// Set for an AppData exception.
    #[serde(default)]
    pub appdata: Option<AppDataMark>,
}

/// A target inside AppData that passed the rules: only an exception.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppDataMark {
    /// The exact folder is on the user's allow-list.
    pub allow_listed: bool,
}

impl Classification {
    fn raise(&mut self, risk: Risk, reason: impl Into<String>) {
        self.risk = self.risk.max(risk);
        let r = reason.into();
        if !self.reasons.contains(&r) {
            self.reasons.push(r);
        }
    }

    /// The first reason (empty if none).
    pub fn reason(&self) -> &str {
        self.reasons.first().map(String::as_str).unwrap_or("")
    }
}

/// Files directly in the profile root that configure programs the user runs (write Forbidden even when Forge can't
/// tell a file from a folder).
const PROFILE_DOTFILES: &[&str] = &[
    ".gitconfig",
    ".bashrc",
    ".bash_profile",
    ".bash_login",
    ".bash_logout",
    ".profile",
    ".zshrc",
    ".zprofile",
    ".npmrc",
    ".yarnrc",
    ".wslconfig",
    ".netrc",
    ".pypirc",
    ".condarc",
    ".inputrc",
    ".vimrc",
    ".gitignore_global",
];

/// Profile sub-paths forbidden for read and write (with everything inside and above).
const SECRET_DIRS: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".kube",
    ".docker",
    ".config\\gh",
    ".git-credentials",
    // Claude Code's user config: MCP servers, their environment and tokens.
    ".claude.json",
];

/// Profile sub-paths forbidden for write: the user's programs run or load code from there.
const CODE_DIRS: &[&str] = &[
    ".cargo",
    ".rustup",
    ".config\\git",
    ".vscode",
    ".local\\bin",
];

/// How `a` and a rule target `t` relate.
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

/// The profile a path belongs to (the user's if it is inside it, else `profiles_dir\<name>`), and whether it is
/// another user's.
fn profile_of(p: &WinPath, r: &Reference) -> Option<(WinPath, bool)> {
    if let Some(u) = &r.user {
        if p.starts_with(&u.profile) {
            return Some((u.profile.clone(), false));
        }
    }
    for dir in &r.profiles_dirs {
        if let Some(rel) = p.relative_to(dir) {
            if let Some(name) = rel.first() {
                return Some((dir.join(name), r.user.is_some()));
            }
        }
    }
    None
}

/// Classify `path` for `mode`.
pub fn classify(path: &WinPath, mode: Mode, r: &Reference, facts: &TargetFacts) -> Classification {
    let mut c = Classification {
        risk: Risk::Normal,
        reasons: vec![],
        appdata: None,
    };
    if let Some(reason) = forbidden(path, mode, r, facts) {
        c.raise(Risk::Forbidden, reason);
        return c;
    }
    let folders = folders_for(path, r);

    if let Some(f) = &folders {
        if let AppData::Exception { allow_listed } = appdata::check(path, mode, f, &r.appdata_allow)
        {
            c.appdata = Some(AppDataMark { allow_listed });
            c.raise(
                Risk::Elevated,
                if allow_listed {
                    "AppData exception (on your allow-list)"
                } else {
                    "AppData exception (not on your allow-list)"
                },
            );
            if mode == Mode::Write {
                c.raise(Risk::Dangerous, "writing inside AppData");
            }
        }
    }
    if mode == Mode::Write {
        c.raise(Risk::Elevated, "write access");
    }
    if facts.resolved_elsewhere {
        c.raise(Risk::Elevated, "the path resolves elsewhere");
    }
    if path.has_short_name() {
        c.raise(
            Risk::Elevated,
            "short (8.3) name: the helper shows the real path",
        );
    }
    if let Some(f) = &folders {
        for root in &f.onedrive_roots {
            if path.same(root) {
                if mode == Mode::Read {
                    c.raise(Risk::Dangerous, "a whole OneDrive folder");
                }
            } else if root.is_inside(path) && mode == Mode::Read {
                c.raise(Risk::Dangerous, "contains a whole OneDrive folder");
            } else if path.is_inside(root) {
                c.raise(Risk::Elevated, "inside OneDrive");
            }
        }
        for (name, k) in f.known() {
            let whole = path.same(k);
            let contains = k.is_inside(path);
            if whole || contains {
                let what = if whole {
                    format!("your whole {name} folder")
                } else {
                    format!("contains your whole {name} folder")
                };
                // Read and write alike (writing all of Documents or the Desktop is Forbidden already).
                c.raise(Risk::Dangerous, what);
            }
        }
        if let Some(desk) = &f.desktop {
            if mode == Mode::Write && path.is_inside(desk) {
                c.raise(
                    Risk::Elevated,
                    "on the Desktop: scripts and shortcuts there run with a double-click",
                );
            }
        }
        let projects = f.profile.join(".claude\\projects");
        if path.same(&projects) {
            c.raise(Risk::Dangerous, "all Claude Code transcripts");
        } else if path.is_inside(&projects) {
            c.raise(Risk::Elevated, "Claude Code transcripts");
        }
    }
    if facts.entries.is_some_and(|n| n > DANGEROUS_ENTRIES) {
        c.raise(Risk::Dangerous, "more than 50 000 entries");
    }
    if mode == Mode::Write {
        if facts.has_git {
            c.raise(Risk::Elevated, "contains a git repository");
        }
        if facts.has_scripts {
            c.raise(Risk::Elevated, "contains scripts or programs");
        }
    }
    c
}

/// The folders whose rules apply: the user's (helper), or the default layout of the profile the path is in (Forge),
/// with OneDrive roots guessed from their names (`OneDrive`, `OneDrive - <org>`) directly in that profile.
fn folders_for(path: &WinPath, r: &Reference) -> Option<UserFolders> {
    if let Some(u) = &r.user {
        return Some(u.clone());
    }
    let (profile, _) = profile_of(path, r)?;
    let mut f = UserFolders::defaults(profile.clone());
    if let Some(rel) = path.relative_to(&profile) {
        if let Some(first) = rel.first() {
            let l = first.to_lowercase();
            if l == "onedrive" || l.starts_with("onedrive - ") {
                f.onedrive_roots.push(profile.join(first));
            }
        }
    }
    Some(f)
}

/// The reason a target is Forbidden for `mode`, if it is.
fn forbidden(path: &WinPath, mode: Mode, r: &Reference, facts: &TargetFacts) -> Option<String> {
    if path.is_drive_root() {
        return Some(format!("{path} is a drive root; ask for one folder"));
    }
    if let Some(first) = path.components().first() {
        if eq_ci(first, "$Recycle.Bin") || eq_ci(first, "System Volume Information") {
            return Some(format!("{path} is a system folder"));
        }
    }
    for d in &r.profiles_dirs {
        if let Some(how) = hits(path, d) {
            if how != "is inside" {
                return Some(format!("{path} {how} the folder of all user profiles"));
            }
        }
    }
    for d in &r.system_dirs {
        if let Some(how) = hits(path, d) {
            return Some(format!("{path} {how} a system folder ({d})"));
        }
    }
    for d in &r.forge_dirs {
        if let Some(how) = hits(path, d) {
            return Some(format!("{path} {how} a Forge data or program folder"));
        }
    }
    if let Some(fp) = &r.forge_profile {
        if let Some(how) = hits(path, fp) {
            return Some(format!("{path} {how} the Forge account's own profile"));
        }
    }
    if let Some(u) = &r.user {
        if u.profile.is_inside(path) || u.profile.same(path) {
            return Some(format!(
                "{path} is a profile root or contains one; ask for one folder inside it"
            ));
        }
    }
    if let Some((profile, other)) = profile_of(path, r) {
        if path.same(&profile) {
            return Some(format!(
                "{path} is a profile root; ask for one folder inside it"
            ));
        }
        if other {
            return Some(format!("{path} is inside another user's profile"));
        }
    }

    // Rules of the user's folders (absolute, so redirected folders count wherever they are).
    let f = folders_for(path, r)?;
    let p = &f.profile;
    if let AppData::Refused(why) = appdata::check(path, mode, &f, &r.appdata_allow) {
        return Some(why);
    }
    for s in SECRET_DIRS {
        if let Some(how) = hits(path, &p.join(s)) {
            return Some(format!(
                "{path} {how} {s} (credentials, browser profiles or startup programs)"
            ));
        }
    }
    let claude = p.join(".claude");
    if let Some(how) = hits(path, &claude) {
        let readable = mode == Mode::Read && path.starts_with(&claude.join("projects"));
        if !readable && how != "contains" {
            return Some(format!("{path} {how} .claude (Claude Code credentials, settings and hooks); only .claude\\projects\\<folder> may be read"));
        }
    }
    if mode == Mode::Write {
        let mut code: Vec<(String, WinPath)> = CODE_DIRS
            .iter()
            .map(|s| (s.to_string(), p.join(s)))
            .collect();
        if let Some(docs) = &f.documents {
            code.push((
                "the PowerShell profile folder".into(),
                docs.join("WindowsPowerShell"),
            ));
            code.push((
                "the PowerShell profile folder".into(),
                docs.join("PowerShell"),
            ));
        }
        for (name, t) in &code {
            if let Some(how) = hits(path, t) {
                return Some(format!("{path} {how} {name}: your programs run code from there, so it can't be written"));
            }
        }
        if let Some(rel) = path.relative_to(p) {
            if let Some(first) = rel.first() {
                if first.to_lowercase().starts_with(".vscode") {
                    return Some(format!(
                        "{path} holds VS Code settings or extensions, so it can't be written"
                    ));
                }
                if rel.len() == 1
                    && (facts.is_dir == Some(false)
                        || PROFILE_DOTFILES.iter().any(|d| eq_ci(d, first)))
                {
                    return Some(format!("{path} is a file directly in the profile root (program configuration), so it can't be written"));
                }
            }
        }
        if let Some(desk) = &f.desktop {
            if path.same(desk) || desk.is_inside(path) {
                return Some(format!("{path} is or contains the whole Desktop (shortcuts and scripts there run with a double-click); ask for a sub-folder"));
            }
        }
    }
    None
}

/// File and folder names that make a write target "contain scripts or programs".
const SCRIPT_EXTS: &[&str] = &[
    "ps1", "psm1", "psd1", "bat", "cmd", "vbs", "js", "exe", "dll", "lnk", "msi", "csproj",
];
const BUILD_FILES: &[&str] = &["package.json", "build.rs", "makefile"];

/// Scan the relative paths inside a write target for code the user may run later: `(has_git, has_scripts)`.
pub fn write_warnings<'a>(relative_paths: impl IntoIterator<Item = &'a str>) -> (bool, bool) {
    let (mut git, mut scripts) = (false, false);
    for rel in relative_paths {
        let comps: Vec<&str> = rel.split(['\\', '/']).filter(|c| !c.is_empty()).collect();
        if comps.iter().any(|c| c.eq_ignore_ascii_case(".git")) {
            git = true;
        }
        if let Some(name) = comps.last() {
            let lower = name.to_lowercase();
            let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
            let tasks = lower == "tasks.json"
                && comps.len() >= 2
                && comps[comps.len() - 2].eq_ignore_ascii_case(".vscode");
            if SCRIPT_EXTS.contains(&ext) || BUILD_FILES.contains(&lower.as_str()) || tasks {
                scripts = true;
            }
        }
        if git && scripts {
            break;
        }
    }
    (git, scripts)
}

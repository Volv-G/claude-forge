//! Helper integrity (design 7.6): the helper refuses to run unless its binary, config, store, audit file and every
//! parent folder up to the profile root can't be changed by anyone but the user, SYSTEM and Administrators, the forge
//! account can't read what holds the pairing key and the grant list, and the `Run` registry entry points at its own binary.
//! The ACL reading is a trait (`win::WinSelfCheck`); the evaluation is pure and tested with fabricated ACLs.

use std::path::{Path, PathBuf};

pub const SYSTEM_SID: &str = "S-1-5-18";
pub const ADMINS_SID: &str = "S-1-5-32-544";
/// Everyone, Authenticated Users, Users: read access for these on the secret files is as bad as for the grantee.
const BROAD_SIDS: &[&str] = &["S-1-1-0", "S-1-5-11", "S-1-5-32-545"];

pub const FILE_READ_DATA: u32 = 0x0001;
pub const FILE_WRITE_DATA: u32 = 0x0002;
pub const FILE_APPEND_DATA: u32 = 0x0004;
pub const FILE_READ_EA: u32 = 0x0008;
pub const FILE_WRITE_EA: u32 = 0x0010;
pub const FILE_DELETE_CHILD: u32 = 0x0040;
pub const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
pub const DELETE: u32 = 0x0001_0000;
pub const WRITE_DAC: u32 = 0x0004_0000;
pub const WRITE_OWNER: u32 = 0x0008_0000;
pub const GENERIC_ALL: u32 = 0x1000_0000;
pub const GENERIC_WRITE: u32 = 0x4000_0000;
pub const GENERIC_READ: u32 = 0x8000_0000;

const WRITE_MASK: u32 = FILE_WRITE_DATA
    | FILE_APPEND_DATA
    | FILE_WRITE_EA
    | FILE_DELETE_CHILD
    | FILE_WRITE_ATTRIBUTES
    | DELETE
    | WRITE_DAC
    | WRITE_OWNER
    | GENERIC_ALL
    | GENERIC_WRITE;
const READ_MASK: u32 = FILE_READ_DATA | FILE_READ_EA | GENERIC_ALL | GENERIC_READ;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AclEntry {
    pub sid: String,
    pub allow: bool,
    pub mask: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AclInfo {
    pub owner: String,
    pub aces: Vec<AclEntry>,
}

pub trait SelfCheckSource {
    fn acl(&self, path: &Path) -> Result<AclInfo, String>;
    /// The value of the helper's `HKCU\...\Run` entry, if there is one.
    fn run_entry(&self) -> Option<String>;
}

/// What is checked.
#[derive(Debug, Clone)]
pub struct Targets {
    pub binary: PathBuf,
    pub config: PathBuf,
    pub store: PathBuf,
    pub audit: PathBuf,
    /// The user's profile root: the walk up stops here (inclusive).
    pub profile_root: PathBuf,
    /// Whether the Run entry must exist (an installed helper) or may be missing (a manual start).
    pub require_run_entry: bool,
}

fn same(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .trim_end_matches('\\')
        .eq_ignore_ascii_case(b.to_string_lossy().trim_end_matches('\\'))
}

fn trusted(sid: &str, user: &str) -> bool {
    sid == user || sid == SYSTEM_SID || sid == ADMINS_SID
}

/// Check one object: owner, and who can write it. `secret`: also nobody else (the grantee, broad groups) may read.
fn check_object(
    what: &str,
    path: &Path,
    info: &AclInfo,
    user: &str,
    grantee: &str,
    secret: bool,
    out: &mut Vec<String>,
) {
    if !trusted(&info.owner, user) {
        out.push(format!(
            "{what} {}: owned by {}, not by you, SYSTEM or Administrators",
            path.display(),
            info.owner
        ));
    }
    for a in info.aces.iter().filter(|a| a.allow) {
        if !trusted(&a.sid, user) && a.mask & WRITE_MASK != 0 {
            out.push(format!(
                "{what} {}: {} can write, delete or change permissions",
                path.display(),
                a.sid
            ));
        }
        if secret
            && !trusted(&a.sid, user)
            && a.mask & READ_MASK != 0
            && (a.sid == grantee || BROAD_SIDS.contains(&a.sid.as_str()))
        {
            out.push(format!(
                "{what} {}: {} can read it (it holds the pairing key or the grant list)",
                path.display(),
                a.sid
            ));
        }
    }
}

/// Run the self-check; the failures, empty when everything is as required.
pub fn run(src: &dyn SelfCheckSource, user: &str, grantee: &str, t: &Targets) -> Vec<String> {
    let mut out = vec![];
    let files: [(&str, &Path, bool); 4] = [
        ("binary", &t.binary, false),
        ("config", &t.config, true),
        ("store", &t.store, true),
        ("audit", &t.audit, true),
    ];
    let mut parents: Vec<PathBuf> = vec![];
    for (what, path, secret) in files {
        match src.acl(path) {
            Ok(info) => check_object(what, path, &info, user, grantee, secret, &mut out),
            // The store and the audit file don't exist before the first grant: their parent is what counts.
            Err(e) if what == "store" || what == "audit" => {
                let _ = e;
            }
            Err(e) => out.push(format!(
                "{what} {}: can't read its permissions: {e}",
                path.display()
            )),
        }
        let mut cur = path.parent();
        while let Some(p) = cur {
            if !parents.iter().any(|q| same(q, p)) {
                parents.push(p.to_path_buf());
            }
            if same(p, &t.profile_root) {
                break;
            }
            cur = p.parent();
        }
    }
    for p in &parents {
        match src.acl(p) {
            Ok(info) => check_object("folder", p, &info, user, grantee, false, &mut out),
            Err(e) => out.push(format!(
                "folder {}: can't read its permissions: {e}",
                p.display()
            )),
        }
    }
    match src.run_entry() {
        Some(v) => {
            let v = v.trim().to_string();
            if !run_entry_matches(&v, &t.binary) {
                out.push(format!(
                    "the Run entry points at {v}, not at this binary ({})",
                    t.binary.display()
                ));
            }
        }
        None if t.require_run_entry => out.push("the Run entry is missing".to_string()),
        None => {}
    }
    out
}

/// Does the `Run` command line start the binary? `"C:\path\helper.exe" run`, `C:\path\helper.exe`, any case.
pub fn run_entry_matches(command: &str, binary: &Path) -> bool {
    let c = command.trim();
    if let Some(rest) = c.strip_prefix('"') {
        return same(Path::new(rest.split('"').next().unwrap_or("")), binary);
    }
    same(Path::new(c), binary)
        || c.split_whitespace()
            .next()
            .is_some_and(|first| same(Path::new(first), binary))
}

//! Broken Windows key storage (DPAPI), diagnosed and repaired in steps. Platform independent: the Windows calls sit
//! behind [`RepairEnv`] and [`crate::keyerr::DpapiApi`], so the decisions are tested with fakes.
//!
//! What can go wrong: the user's DPAPI folder `%APPDATA%\Microsoft\Protect\<SID>` has a wrong owner or ACL (after a
//! profile copy or a "take ownership" gone wrong), and then `CryptProtectData` fails with access denied or a bad key
//! state. Expected: owner = the user, the ACL inherited from `Roaming\Microsoft` (SYSTEM, Administrators and the user,
//! full control, nothing else). The repair touches that folder tree and nothing else:
//!
//! 1. self-test (protect and unprotect a few bytes) as the user;
//! 2. describe owner and ACL of `Protect` and `Protect\<SID>`, plan the steps ([`plan`]);
//! 3. after the user's confirmation, ONE UAC prompt runs `forge-grant-helper.exe repair-dpapi --user-sid <SID>`: a fixed
//!    action that accepts no path ([`RepairArgs::parse`]), computes the folder from the SID ([`Targets`]), saves the
//!    ACLs, takes ownership as Administrators, resets the ACLs to inherited and sets the owner back;
//! 4. self-test again; if it still fails, sign out and in with the password, and as the last resort a new key
//!    (`Preferred` renamed after a backup).
//!
//! Every step is audited; `--undo` restores the saved ACLs.

use crate::keyerr::{
    DpapiApi, ERROR_ACCESS_DENIED, ERROR_INVALID_DATA, FLAG_UI_FORBIDDEN, NTE_BAD_DATA,
    NTE_BAD_KEY, NTE_BAD_KEY_STATE,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const SID_SYSTEM: &str = "S-1-5-18";
pub const SID_ADMINS: &str = "S-1-5-32-544";

// -- the self-test -------------------------------------------------------------------------------------------------

/// Protect and unprotect a few bytes; the Win32 error of the first call that fails.
pub fn selftest(api: &dyn DpapiApi) -> Result<(), u32> {
    let clear = b"forge-grant-helper dpapi self-test";
    let blob = api.protect(clear, FLAG_UI_FORBIDDEN)?;
    let back = api.unprotect(&blob, FLAG_UI_FORBIDDEN)?;
    if back == clear {
        Ok(())
    } else {
        Err(ERROR_INVALID_DATA)
    }
}

/// Is this failure one that a damaged key folder explains (and the repair may fix)?
pub fn is_key_storage_error(code: u32) -> bool {
    matches!(
        code,
        ERROR_ACCESS_DENIED | ERROR_INVALID_DATA | NTE_BAD_KEY_STATE | NTE_BAD_KEY | NTE_BAD_DATA
    )
}

// -- what an owner and a DACL look like ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ace {
    pub sid: String,
    pub allow: bool,
    pub full: bool,
    pub inherited: bool,
}

/// Owner and DACL of a folder, from its SDDL string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AclDescription {
    pub owner: String,
    /// Inheritance from the parent is blocked.
    pub protected: bool,
    pub aces: Vec<Ace>,
}

fn sid_alias(s: &str) -> String {
    match s {
        "SY" => SID_SYSTEM,
        "BA" => SID_ADMINS,
        "WD" => "S-1-1-0",
        "AU" => "S-1-5-11",
        "BU" => "S-1-5-32-545",
        "CO" => "S-1-3-0",
        other => other,
    }
    .to_string()
}

/// Parse `O:<owner>G:<group>D:<flags>(ace)(ace)...` (the form `ConvertSecurityDescriptorToStringSecurityDescriptor` makes).
pub fn parse_sddl(sddl: &str) -> Result<AclDescription, String> {
    let s = sddl.trim();
    let section = |tag: &str| -> Option<&str> {
        let start = s.find(tag)? + tag.len();
        let rest = &s[start..];
        let end = ["O:", "G:", "D:", "S:"]
            .iter()
            .filter_map(|t| rest.find(t))
            .min()
            .unwrap_or(rest.len());
        Some(&rest[..end])
    };
    let owner = section("O:").ok_or("the security descriptor has no owner")?;
    let dacl = section("D:").ok_or("the security descriptor has no DACL")?;
    let flags_end = dacl.find('(').unwrap_or(dacl.len());
    let protected = dacl[..flags_end].contains('P');
    let mut aces = vec![];
    let mut rest = &dacl[flags_end..];
    while let Some(open) = rest.find('(') {
        let close = rest[open..]
            .find(')')
            .ok_or("unbalanced parentheses in the DACL")?
            + open;
        let f: Vec<&str> = rest[open + 1..close].split(';').collect();
        if f.len() < 6 {
            return Err(format!("unreadable ACE `{}`", &rest[open + 1..close]));
        }
        aces.push(Ace {
            sid: sid_alias(f[5]),
            allow: f[0] == "A",
            full: f[2] == "FA" || f[2].eq_ignore_ascii_case("0x1f01ff"),
            inherited: f[1].contains("ID"),
        });
        rest = &rest[close + 1..];
    }
    Ok(AclDescription {
        owner: sid_alias(owner),
        protected,
        aces,
    })
}

// -- diagnosis -----------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Target {
    /// `%APPDATA%\Microsoft\Protect` itself (its ACL only).
    ProtectRoot,
    /// `%APPDATA%\Microsoft\Protect\<SID>` and everything below.
    SidTree,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Finding {
    /// The owner or ACL could not be read (itself a sign of the damage).
    Unreadable(String),
    WrongOwner(String),
    InheritanceBlocked,
    /// An allow entry for someone besides SYSTEM, Administrators and the user.
    ExtraAce(String),
    Deny(String),
    /// SYSTEM, Administrators or the user lacks a full-control entry.
    MissingFull(String),
    /// An entry that is not inherited from `Roaming\Microsoft`.
    ExplicitAce(String),
}

impl Finding {
    pub fn text(&self) -> String {
        match self {
            Finding::Unreadable(e) => format!("can't read the permissions ({e})"),
            Finding::WrongOwner(o) => format!("the owner is {o}, not you"),
            Finding::InheritanceBlocked => "inheritance from the parent folder is blocked".into(),
            Finding::ExtraAce(s) => format!("{s} has access"),
            Finding::Deny(s) => format!("a deny entry for {s}"),
            Finding::MissingFull(s) => format!("{s} lacks full control"),
            Finding::ExplicitAce(s) => format!("a direct (not inherited) entry for {s}"),
        }
    }
}

/// What is wrong with one folder, given the user's SID. Empty: as expected.
pub fn diagnose(
    target: Target,
    user_sid: &str,
    d: &Result<AclDescription, String>,
) -> Vec<Finding> {
    let d = match d {
        Ok(d) => d,
        Err(e) => return vec![Finding::Unreadable(e.clone())],
    };
    let mut f = vec![];
    if target == Target::SidTree && !d.owner.eq_ignore_ascii_case(user_sid) {
        f.push(Finding::WrongOwner(d.owner.clone()));
    }
    if d.protected {
        f.push(Finding::InheritanceBlocked);
    }
    let known = |s: &str| s == SID_SYSTEM || s == SID_ADMINS || s.eq_ignore_ascii_case(user_sid);
    for a in &d.aces {
        if !a.allow {
            f.push(Finding::Deny(a.sid.clone()));
        } else if !known(&a.sid) {
            f.push(Finding::ExtraAce(a.sid.clone()));
        }
        if !a.inherited {
            f.push(Finding::ExplicitAce(a.sid.clone()));
        }
    }
    for want in [SID_SYSTEM, SID_ADMINS, user_sid] {
        let ok = d
            .aces
            .iter()
            .any(|a| a.allow && a.full && a.sid.eq_ignore_ascii_case(want));
        if !ok {
            f.push(Finding::MissingFull(want.to_string()));
        }
    }
    f
}

// -- the plan ------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Save the ACLs (and the two owners) before anything changes.
    Backup,
    /// Take ownership as Administrators.
    TakeOwnership(Target),
    /// Reset the ACL to the inherited default.
    ResetAcls(Target),
    /// Give the owner back (the user for the SID tree; the previous owner for `Protect`).
    SetOwner(Target, String),
    /// The self-test again, as the user.
    Retest,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    pub steps: Vec<Step>,
    pub findings: Vec<(Target, Vec<Finding>)>,
}

impl Plan {
    /// Nothing is wrong with the folders.
    pub fn healthy(&self) -> bool {
        self.steps.is_empty()
    }

    /// The findings as lines for the dialog and the audit.
    pub fn summary(&self) -> String {
        let mut lines = vec![];
        for (t, fs) in &self.findings {
            let name = match t {
                Target::ProtectRoot => "Protect",
                Target::SidTree => "Protect\\<your SID>",
            };
            for f in fs {
                lines.push(format!("- {name}: {}", f.text()));
            }
        }
        lines.join("\n")
    }
}

/// The steps for the findings of each target (`previous_root_owner`: who owns `Protect` now, to give it back).
pub fn plan(findings: Vec<(Target, Vec<Finding>)>, previous_root_owner: Option<&str>) -> Plan {
    let broken: Vec<Target> = findings
        .iter()
        .filter(|(_, f)| !f.is_empty())
        .map(|(t, _)| *t)
        .collect();
    if broken.is_empty() {
        return Plan {
            steps: vec![],
            findings,
        };
    }
    let mut steps = vec![Step::Backup];
    for t in &broken {
        steps.push(Step::TakeOwnership(*t));
        steps.push(Step::ResetAcls(*t));
        let owner = match t {
            // Given back below, once the user's SID is known to the caller of `commands`.
            Target::SidTree => String::new(),
            Target::ProtectRoot => previous_root_owner.unwrap_or(SID_SYSTEM).to_string(),
        };
        steps.push(Step::SetOwner(*t, owner));
    }
    steps.push(Step::Retest);
    Plan { steps, findings }
}

// -- the elevated action: arguments, paths, commands ----------------------------------------------------------------

/// The arguments of `repair-dpapi`: a SID, and `--undo`. Nothing else is accepted, in particular no path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepairArgs {
    pub user_sid: String,
    pub undo: bool,
}

impl RepairArgs {
    /// `args` are what follows the command word. Anything but `--user-sid <sid>` and `--undo` is refused.
    pub fn parse(args: &[String]) -> Result<RepairArgs, String> {
        let (mut sid, mut undo) = (None, false);
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match a.as_str() {
                "--user-sid" if sid.is_none() => {
                    sid = Some(it.next().ok_or("--user-sid needs a SID")?.clone())
                }
                "--undo" if !undo => undo = true,
                other => {
                    return Err(format!(
                        "repair-dpapi takes only --user-sid <SID> (and --undo); `{other}` is not accepted"
                    ))
                }
            }
        }
        let user_sid = sid.ok_or("--user-sid <SID> is required")?;
        if !crate::config::valid_sid(&user_sid) {
            return Err(format!("`{user_sid}` is not a SID"));
        }
        Ok(RepairArgs { user_sid, undo })
    }

    /// The command line the UAC prompt runs.
    pub fn command_line(&self) -> String {
        let mut c = format!("repair-dpapi --user-sid {}", self.user_sid);
        if self.undo {
            c.push_str(" --undo");
        }
        c
    }
}

/// The only paths the elevated action touches, all computed from the profile folder of the SID (read from the
/// machine's profile list, never from the command line or the environment).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Targets {
    pub microsoft: PathBuf,
    pub protect: PathBuf,
    pub sid_dir: PathBuf,
    /// The ACL backup and the owner notes, in the user's helper folder.
    pub backup: PathBuf,
    pub owners: PathBuf,
}

impl Targets {
    pub fn new(profile: &Path, sid: &str) -> Targets {
        let microsoft = profile.join("AppData").join("Roaming").join("Microsoft");
        let helper = profile
            .join("AppData")
            .join("Local")
            .join("ClaudeForge")
            .join("GrantHelper");
        Targets {
            protect: microsoft.join("Protect"),
            sid_dir: microsoft.join("Protect").join(sid),
            backup: helper.join("dpapi-acl-backup.txt"),
            owners: helper.join("dpapi-owner-backup.txt"),
            microsoft,
        }
    }

    pub fn path(&self, t: Target) -> &Path {
        match t {
            Target::ProtectRoot => &self.protect,
            Target::SidTree => &self.sid_dir,
        }
    }

    /// May the elevated action change this path? Only the two folders (and, for the SID tree, below it).
    pub fn allows(&self, p: &Path) -> bool {
        let comps_ok = !p
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir));
        comps_ok && (p == self.protect || p.starts_with(&self.sid_dir))
    }
}

/// One external program call of the repair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cmd {
    pub program: &'static str,
    pub args: Vec<String>,
    /// The folder the program runs in (the `Protect` backup is saved and restored relative to `Microsoft`).
    pub cwd: Option<PathBuf>,
    /// The paths the call changes, each of which must pass [`Targets::allows`].
    pub paths: Vec<PathBuf>,
}

fn p(path: &Path) -> String {
    path.to_string_lossy().to_string()
}

/// The program calls of a step. `user_sid` is the owner given back to the SID tree.
pub fn commands(step: &Step, t: &Targets, user_sid: &str) -> Vec<Cmd> {
    match step {
        Step::Backup => vec![Cmd {
            program: "icacls",
            args: vec![
                "Protect".into(),
                "/save".into(),
                p(&t.backup),
                "/t".into(),
                "/c".into(),
                "/q".into(),
            ],
            cwd: Some(t.microsoft.clone()),
            paths: vec![],
        }],
        Step::TakeOwnership(target) => {
            let mut args = vec!["/f".into(), p(t.path(*target)), "/a".into()];
            if *target == Target::SidTree {
                args.extend(["/r".into(), "/d".into(), "y".into()]);
            }
            vec![Cmd {
                program: "takeown",
                args,
                cwd: None,
                paths: vec![t.path(*target).to_path_buf()],
            }]
        }
        Step::ResetAcls(target) => {
            let mut args = vec![
                p(t.path(*target)),
                "/reset".into(),
                "/c".into(),
                "/q".into(),
            ];
            if *target == Target::SidTree {
                args.push("/t".into());
            }
            vec![Cmd {
                program: "icacls",
                args,
                cwd: None,
                paths: vec![t.path(*target).to_path_buf()],
            }]
        }
        Step::SetOwner(target, owner) => {
            let owner = if owner.is_empty() { user_sid } else { owner };
            let mut args = vec![
                p(t.path(*target)),
                "/setowner".into(),
                format!("*{owner}"),
                "/c".into(),
                "/q".into(),
            ];
            if *target == Target::SidTree {
                args.push("/t".into());
            }
            vec![Cmd {
                program: "icacls",
                args,
                cwd: None,
                paths: vec![t.path(*target).to_path_buf()],
            }]
        }
        Step::Retest => vec![],
    }
}

/// The calls of an undo: the saved ACLs back (relative to `Microsoft`), nothing else.
pub fn undo_commands(t: &Targets) -> Vec<Cmd> {
    vec![Cmd {
        program: "icacls",
        args: vec![
            p(&t.microsoft),
            "/restore".into(),
            p(&t.backup),
            "/c".into(),
            "/q".into(),
        ],
        cwd: None,
        paths: vec![],
    }]
}

/// Every path a command changes is inside the allowed tree.
pub fn all_allowed(cmds: &[Cmd], t: &Targets) -> bool {
    cmds.iter().all(|c| c.paths.iter().all(|x| t.allows(x)))
}

// -- the user's side: the flow --------------------------------------------------------------------------------------

/// What the repair flow needs from the platform.
pub trait RepairEnv {
    fn user_sid(&self) -> String;
    fn selftest(&self) -> Result<(), u32>;
    fn describe(&self, t: Target) -> Result<AclDescription, String>;
    /// Show the findings and ask whether to repair (the next thing is one UAC prompt).
    fn confirm_repair(&self, findings: &str) -> bool;
    /// Run `repair-dpapi --user-sid <sid>` elevated (one UAC prompt) and wait for it.
    fn elevated_repair(&self) -> Result<(), String>;
    /// Still failing: say to sign out and in with the password, and ask whether to create a new key (the last
    /// resort, with the warning about data encrypted with the old key).
    fn confirm_new_key(&self) -> bool;
    /// Back up and rename `Preferred`.
    fn new_key(&self) -> Result<(), String>;
    fn audit(&self, event: &str, fields: Value);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The self-test passes.
    Healthy,
    /// The self-test failed for a reason the key folder does not explain.
    NotKeyStorage(u32),
    /// The user said no.
    Declined,
    Repaired,
    /// Still failing: the user was told to sign out and in with the password.
    SignOutAdvised,
    NewKeyCreated,
    Failed(String),
}

/// The whole flow, from the first self-test.
pub fn run(env: &dyn RepairEnv) -> Outcome {
    let sid = env.user_sid();
    match env.selftest() {
        Ok(()) => {
            env.audit("dpapi_selftest", json!({"result": "ok"}));
            return Outcome::Healthy;
        }
        Err(code) => {
            env.audit("dpapi_selftest", json!({"result": "failed", "code": code}));
            if !is_key_storage_error(code) {
                return Outcome::NotKeyStorage(code);
            }
        }
    }
    let findings: Vec<(Target, Vec<Finding>)> = [Target::ProtectRoot, Target::SidTree]
        .into_iter()
        .map(|t| (t, diagnose(t, &sid, &env.describe(t))))
        .collect();
    let root_owner = env.describe(Target::ProtectRoot).ok().map(|d| d.owner);
    let plan = plan(findings, root_owner.as_deref());
    env.audit(
        "dpapi_diagnosis",
        json!({"findings": plan.summary(), "healthy_folders": plan.healthy()}),
    );
    if !plan.healthy() {
        if !env.confirm_repair(&plan.summary()) {
            env.audit("dpapi_repair", json!({"result": "declined"}));
            return Outcome::Declined;
        }
        match env.elevated_repair() {
            Ok(()) => env.audit("dpapi_repair", json!({"result": "done"})),
            Err(e) => {
                env.audit("dpapi_repair", json!({"result": "failed", "error": e}));
                return Outcome::Failed(e);
            }
        }
        if env.selftest().is_ok() {
            env.audit("dpapi_selftest", json!({"result": "ok", "after": "repair"}));
            return Outcome::Repaired;
        }
        env.audit(
            "dpapi_selftest",
            json!({"result": "failed", "after": "repair"}),
        );
    }
    // Still failing (or the folders were fine): sign out and in, then the last resort.
    if !env.confirm_new_key() {
        env.audit("dpapi_new_key", json!({"result": "declined"}));
        return Outcome::SignOutAdvised;
    }
    match env.new_key() {
        Ok(()) => env.audit("dpapi_new_key", json!({"result": "done"})),
        Err(e) => {
            env.audit("dpapi_new_key", json!({"result": "failed", "error": e}));
            return Outcome::Failed(e);
        }
    }
    match env.selftest() {
        Ok(()) => {
            env.audit(
                "dpapi_selftest",
                json!({"result": "ok", "after": "new_key"}),
            );
            Outcome::NewKeyCreated
        }
        Err(code) => {
            env.audit(
                "dpapi_selftest",
                json!({"result": "failed", "after": "new_key", "code": code}),
            );
            Outcome::Failed(format!(
                "the self-test still fails (code {code}); sign out and in with your password"
            ))
        }
    }
}

/// The text of the dialog that asks for the repair.
pub fn repair_text(findings: &str) -> String {
    format!(
        "Windows' key storage for your account is damaged, so the helper can't store its pairing key.\n\n{findings}\n\nThe helper can repair the permissions of %APPDATA%\\Microsoft\\Protect (and nothing else). The current permissions are saved first, and you can undo the repair. Windows will ask once for administrator permission.\n\nRepair now?"
    )
}

pub const NEW_KEY_TEXT: &str = "Repairing the permissions was not enough, or they were fine.\n\nFirst sign out and in again with your Windows password (not the PIN or Hello): that often fixes it.\n\nIf it still fails, the helper can create a new Windows key for your account. WARNING: data encrypted with the old key (saved browser passwords, EFS files, saved credentials) can't be read afterwards. The old key is saved next to the new one, so it can be put back.\n\nCreate a new key now?";

// -- links: the folders live in the user's own profile, so they may have been replaced -----------------------------------

/// The elevated action must not follow a junction or symlink the user put in place of `Protect\<SID>` (or of any folder
/// above it up to the profile): `takeown /r` and `icacls /t` would then change a system folder. Every folder from the
/// profile down to the SID folder must be a real directory, and no link may sit inside the SID tree.
/// `is_link` tells whether a path is a link; `link_in_tree` finds one below a folder.
pub fn link_guard(
    t: &Targets,
    is_link: &dyn Fn(&Path) -> bool,
    link_in_tree: &dyn Fn(&Path) -> Option<PathBuf>,
) -> Result<(), String> {
    link_guard_top(t, is_link)?;
    link_guard_tree(t, link_in_tree)
}

/// First phase: the six folders from the SID folder up to the profile are real directories. Needs no read access to
/// their content (only their own attributes), so it works for a SID folder whose ACL is the very problem.
pub fn link_guard_top(t: &Targets, is_link: &dyn Fn(&Path) -> bool) -> Result<(), String> {
    // sid_dir, Protect, Microsoft, Roaming, AppData, the profile.
    for p in t.sid_dir.ancestors().take(6) {
        if is_link(p) {
            return Err(format!(
                "{} is a link, not a folder; refusing to repair through it",
                p.display()
            ));
        }
    }
    Ok(())
}

/// Second phase, after the top folder was made readable by its non-recursive steps ([`top_level_commands`]): no link
/// inside the tree, and no unreadable folder (that is a real problem by now).
pub fn link_guard_tree(
    t: &Targets,
    link_in_tree: &dyn Fn(&Path) -> Option<PathBuf>,
) -> Result<(), String> {
    if let Some(l) = link_in_tree(&t.sid_dir) {
        return Err(format!(
            "{} is a link inside the key folder (or unreadable); refusing to repair through it",
            l.display()
        ));
    }
    Ok(())
}

/// The non-recursive steps on the SID folder alone, run before the tree is scanned: ownership as Administrators and the
/// reset ACL, so the scan can read what an unreadable folder holds. Nothing here recurses.
pub fn top_level_commands(t: &Targets) -> Vec<Cmd> {
    let top = t.sid_dir.to_string_lossy().to_string();
    vec![
        Cmd {
            program: "takeown",
            args: vec!["/f".into(), top.clone(), "/a".into()],
            cwd: None,
            paths: vec![t.sid_dir.clone()],
        },
        Cmd {
            program: "icacls",
            args: vec![top, "/reset".into(), "/c".into(), "/q".into()],
            cwd: None,
            paths: vec![t.sid_dir.clone()],
        },
    ]
}

/// The owners an undo gives back: only the two top folders, taken from `Targets` (never from the file), and only the
/// SID of each line (the file sits in the user's folder and may have been edited).
pub fn owners_from_file(text: &str, t: &Targets) -> Vec<(PathBuf, String)> {
    let mut out = vec![];
    for line in text.lines() {
        let Some((path, owner)) = line.split_once('\t') else {
            continue;
        };
        let owner = owner.trim();
        if !crate::config::valid_sid(owner) {
            continue;
        }
        for target in [Target::ProtectRoot, Target::SidTree] {
            let known = t.path(target);
            if path.trim().eq_ignore_ascii_case(&known.to_string_lossy()) {
                out.push((known.to_path_buf(), owner.to_string()));
            }
        }
    }
    out
}

// -- the saved ACLs are read back by an elevated process: check them first --------------------------------------------

/// The text of an `icacls /save` file (UTF-16 with or without a byte-order mark, or plain UTF-8).
pub fn decode_backup(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.get(1) == Some(&0) {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
            .trim_start_matches('\u{feff}')
            .to_string()
    } else {
        String::from_utf8_lossy(bytes).to_string()
    }
}

/// The backup lives in the user's folder, so the user could have edited it. It is restored only when every entry names
/// `Protect` or something below `Protect\<SID>`, without `..`: a restore can never reach another folder.
pub fn validate_backup(text: &str, sid: &str) -> Result<(), String> {
    let mut entries = 0;
    let own = ["protect", &sid.to_ascii_lowercase()].join("\\");
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let is_sddl = ["D:", "O:", "G:", "S:"].iter().any(|p| line.starts_with(p));
        if is_sddl {
            continue;
        }
        entries += 1;
        let lower = line.to_ascii_lowercase();
        let inside = lower == "protect" || lower == own || lower.starts_with(&format!("{own}\\"));
        if line.contains("..") || line.contains(':') || !inside {
            return Err(format!("the saved permissions name `{line}`, which is outside the key folder; not restoring"));
        }
    }
    if entries == 0 {
        return Err("the saved permissions are empty".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tampered_backup_is_refused() {
        let sid = "S-1-5-21-1-2-3-1002";
        let bs = char::from(92u8);
        let own = format!("Protect{bs}{sid}");
        let ok = format!("Protect\nD:AI(A;OICIID;FA;;;SY)\n\n{own}\nD:AI(A;OICIID;FA;;;SY)\n\n{own}{bs}Preferred\nD:AI\n");
        assert!(validate_backup(&ok, sid).is_ok());
        for bad in [
            r"..\..\Windows\System32",
            r"Protect\..\..\Windows",
            r"C:\Windows",
            r"Protect\S-1-5-21-9-9-9-9",
            r"Protect\S-1-5-21-1-2-3-10020",
            r"\Windows",
        ] {
            let text = format!("{bad}\nD:AI\n");
            assert!(validate_backup(&text, sid).is_err(), "{bad:?}");
        }
        assert!(validate_backup("", sid).is_err());
    }

    #[test]
    fn utf16_backups_decode() {
        let text = "Protect\r\nD:AI\r\n";
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(text.encode_utf16().flat_map(|u| u.to_le_bytes()));
        assert_eq!(decode_backup(&bytes), text);
        assert_eq!(decode_backup(text.as_bytes()), text);
    }
}

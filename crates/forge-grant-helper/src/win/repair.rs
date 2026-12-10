//! Repair of Windows key storage, the Windows side (decisions: [`crate::dpapi_repair`]). Two parts:
//!
//! - [`WinRepairEnv`], the user's side: describes the key folders, asks, starts the elevated action with ONE UAC prompt,
//!   runs the self-test, creates a new key as the last resort;
//! - [`repair_dpapi`], the elevated action `forge-grant-helper repair-dpapi --user-sid <SID> [--undo]`: no path comes
//!   in; the folder is computed from the SID's profile (read from the machine's profile list), every command is
//!   checked against it before it runs, and every step is written to the audit in the user's helper folder.

use super::acl::map_err;
use super::dpapi::WinDpapi;
use super::install::elevation;
use super::{dialog, from_pwstr, wide};
use crate::audit::{Audit, FileAudit};
use crate::clock::SystemClock;
use crate::dpapi_repair::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use windows_sys::Win32::Foundation::{LocalFree, WAIT_OBJECT_0};
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
};
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// The SDDL (owner and DACL) of a folder.
fn sddl_of(path: &Path) -> Result<String, String> {
    let w = wide(&path.to_string_lossy());
    let mut owner: PSID = std::ptr::null_mut();
    let mut dacl: *mut windows_sys::Win32::Security::ACL = std::ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let rc = unsafe {
        GetNamedSecurityInfoW(
            w.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut sd,
        )
    };
    if rc != 0 {
        return Err(map_err(rc, &path.to_string_lossy()).to_string());
    }
    let mut out: *mut u16 = std::ptr::null_mut();
    let ok = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            1,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut out,
            std::ptr::null_mut(),
        )
    };
    let text = (ok != 0).then(|| unsafe { from_pwstr(out) });
    unsafe {
        if !out.is_null() {
            LocalFree(out as _);
        }
        LocalFree(sd as _);
    }
    text.ok_or_else(|| "the permissions can't be converted to text".into())
}

fn describe_path(path: &Path) -> Result<AclDescription, String> {
    parse_sddl(&sddl_of(path)?)
}

/// `HKLM\...\ProfileList\<sid>\ProfileImagePath`, through `reg query` (the SID is validated, nothing goes through a shell).
fn profile_of_sid(sid: &str) -> Result<PathBuf, String> {
    if !crate::config::valid_sid(sid) {
        return Err(format!("`{sid}` is not a SID"));
    }
    let key = format!(r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\{sid}");
    let out = hidden("reg", &["query", &key, "/v", "ProfileImagePath"], None)?;
    let line = out
        .lines()
        .find(|l| l.contains("ProfileImagePath"))
        .ok_or("no profile is registered for that SID")?;
    let value = line
        .split("REG_EXPAND_SZ")
        .nth(1)
        .or_else(|| line.split("REG_SZ").nth(1))
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .ok_or("the profile path is empty")?;
    Ok(PathBuf::from(value))
}

fn hidden(program: &str, args: &[&str], cwd: Option<&Path>) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let mut c = std::process::Command::new(program);
    c.args(args).creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    let o = c.output().map_err(|e| format!("{program}: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    if o.status.success() {
        Ok(text)
    } else {
        Err(format!("{program} failed ({}): {}", o.status, text.trim()))
    }
}

fn run_cmd(c: &Cmd) -> Result<String, String> {
    let args: Vec<&str> = c.args.iter().map(String::as_str).collect();
    hidden(c.program, &args, c.cwd.as_deref())
}

// -- the user's side ------------------------------------------------------------------------------------------------

pub struct WinRepairEnv {
    pub sid: String,
    pub targets: Targets,
    pub audit: Arc<dyn Audit>,
}

impl WinRepairEnv {
    /// For the signed-in user (profile and SID from the process).
    pub fn for_current_user(audit: Arc<dyn Audit>) -> Result<WinRepairEnv, String> {
        let sid = super::acl::current_user()
            .map_err(|e| e.to_string())?
            .string();
        let profile = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .ok_or("%USERPROFILE% is not set")?;
        Ok(WinRepairEnv {
            targets: Targets::new(&profile, &sid),
            sid,
            audit,
        })
    }
}

impl RepairEnv for WinRepairEnv {
    fn user_sid(&self) -> String {
        self.sid.clone()
    }

    fn selftest(&self) -> Result<(), u32> {
        selftest(&WinDpapi)
    }

    fn describe(&self, t: Target) -> Result<AclDescription, String> {
        describe_path(self.targets.path(t))
    }

    fn confirm_repair(&self, findings: &str) -> bool {
        dialog::ok_cancel(
            "Claude Forge grant helper: repair Windows key storage",
            &repair_text(findings),
            true,
        )
    }

    fn elevated_repair(&self) -> Result<(), String> {
        run_elevated(&RepairArgs {
            user_sid: self.sid.clone(),
            undo: false,
        })
    }

    fn confirm_new_key(&self) -> bool {
        dialog::confirm(
            "Claude Forge grant helper: create a new Windows key?",
            NEW_KEY_TEXT,
        )
    }

    fn new_key(&self) -> Result<(), String> {
        let preferred = self.targets.sid_dir.join("Preferred");
        if !self.targets.allows(&preferred) {
            return Err("internal: the path is outside the key folder".into());
        }
        let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
        let backup = self
            .targets
            .sid_dir
            .join(format!("Preferred.forge-backup-{stamp}"));
        std::fs::copy(&preferred, &backup).map_err(|e| format!("saving Preferred: {e}"))?;
        std::fs::rename(
            &preferred,
            self.targets
                .sid_dir
                .join(format!("Preferred.replaced-{stamp}")),
        )
        .map_err(|e| format!("renaming Preferred: {e}"))?;
        self.audit.record(
            "dpapi_new_key_files",
            json!({"backup": backup.to_string_lossy(), "stamp": stamp.to_string()}),
        );
        Ok(())
    }

    fn audit(&self, event: &str, fields: Value) {
        self.audit.record(event, fields);
    }
}

/// Run `repair-dpapi` elevated through the shell's `runas` (one UAC prompt) and wait for it.
pub fn run_elevated(args: &RepairArgs) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe_s = exe
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_string();
    let (verb, file, params) = (wide("runas"), wide(&exe_s), wide(&args.command_line()));
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = SW_SHOWNORMAL as i32;
    if unsafe { ShellExecuteExW(&mut info) } == 0 || info.hProcess.is_null() {
        return Err("the administrator prompt was declined or could not be shown".into());
    }
    let h = super::Handle(info.hProcess);
    if unsafe { WaitForSingleObject(h.0, 120_000) } != WAIT_OBJECT_0 {
        return Err("the repair did not finish within two minutes".into());
    }
    let mut code = 1u32;
    unsafe { GetExitCodeProcess(h.0, &mut code) };
    if code == 0 {
        Ok(())
    } else {
        Err(format!(
            "the repair failed (exit code {code}); the audit has the details"
        ))
    }
}

// -- the elevated action --------------------------------------------------------------------------------------------

/// `repair-dpapi --user-sid <SID> [--undo]`, run elevated. `rest` is what follows the command word.
pub fn repair_dpapi(rest: &[String]) -> Result<(), String> {
    let args = RepairArgs::parse(rest)?;
    if elevation() != crate::keyerr::Elevation::Elevated {
        return Err(
            "repair-dpapi must run elevated (the helper starts it with a UAC prompt)".into(),
        );
    }
    let profile = profile_of_sid(&args.user_sid)?;
    let t = Targets::new(&profile, &args.user_sid);
    let helper_dir = t.backup.parent().map(Path::to_path_buf).unwrap_or_default();
    std::fs::create_dir_all(&helper_dir).map_err(|e| format!("{}: {e}", helper_dir.display()))?;
    let audit = FileAudit::new(helper_dir.join("audit.jsonl"), Arc::new(SystemClock));
    audit.record(
        "dpapi_repair_start",
        json!({"sid": args.user_sid, "undo": args.undo, "protect": t.protect.to_string_lossy()}),
    );
    let result = if args.undo {
        undo(&t, &args.user_sid, &audit)
    } else {
        repair(&t, &args.user_sid, &audit)
    };
    audit.record(
        "dpapi_repair_end",
        json!({"ok": result.is_ok(), "error": result.as_ref().err()}),
    );
    result
}

fn step(audit: &FileAudit, name: &str, cmds: &[Cmd], t: &Targets) -> Result<(), String> {
    if !all_allowed(cmds, t) {
        let m = "a command points outside the key folder; refused";
        audit.record(
            "dpapi_repair_step",
            json!({"step": name, "result": "refused", "error": m}),
        );
        return Err(m.into());
    }
    for c in cmds {
        let r = run_cmd(c);
        audit.record(
            "dpapi_repair_step",
            json!({"step": name, "program": c.program, "args": c.args, "result": if r.is_ok() {"ok"} else {"failed"}, "output": r.as_ref().map(|s| s.trim().to_string()).unwrap_or_else(|e| e.clone())}),
        );
        r?;
    }
    Ok(())
}

/// Is this path a symbolic link or a junction? (The user owns the helper folder: a link there must not redirect the
/// elevated writes below.)
fn is_reparse(p: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    std::fs::symlink_metadata(p).is_ok_and(|m| m.file_attributes() & 0x400 != 0)
}

/// Make room for a fresh backup: refuse links in the way, keep the previous backup as `.previous`.
fn prepare_backup_slot(t: &Targets) -> Result<(), String> {
    let dir = t.backup.parent().ok_or("no helper folder")?;
    for d in [Some(dir), dir.parent()].into_iter().flatten() {
        if is_reparse(d) {
            return Err(format!(
                "{} is a link; refusing to write there as administrator",
                d.display()
            ));
        }
    }
    for f in [&t.backup, &t.owners] {
        if f.exists() || is_reparse(f) {
            if is_reparse(f) {
                std::fs::remove_file(f).map_err(|e| format!("{}: {e}", f.display()))?;
            } else {
                let prev = f.with_extension("previous.txt");
                let _ = std::fs::remove_file(&prev);
                std::fs::rename(f, &prev).map_err(|e| format!("{}: {e}", f.display()))?;
            }
        }
    }
    Ok(())
}

fn repair(t: &Targets, sid: &str, audit: &FileAudit) -> Result<(), String> {
    // First of all: nothing from the profile down to the SID folder may be a link (needs no read access to the SID folder).
    audit_refusal(audit, link_guard_top(t, &is_reparse))?;
    if !t.sid_dir.is_dir() {
        return Err(format!(
            "{} does not exist; nothing to repair",
            t.sid_dir.display()
        ));
    }
    let described: Vec<(Target, Result<AclDescription, String>)> =
        [Target::ProtectRoot, Target::SidTree]
            .into_iter()
            .map(|x| (x, describe_path(t.path(x))))
            .collect();
    let root_owner = described[0].1.as_ref().ok().map(|d| d.owner.clone());
    let findings: Vec<_> = described
        .iter()
        .map(|(x, d)| (*x, diagnose(*x, sid, d)))
        .collect();
    let unreadable = findings
        .iter()
        .flat_map(|(_, f)| f)
        .any(|f| matches!(f, Finding::Unreadable(_)));
    let plan = plan(findings, root_owner.as_deref());
    audit.record(
        "dpapi_diagnosis",
        json!({"findings": plan.summary(), "elevated": true}),
    );
    if plan.healthy() {
        return Ok(());
    }
    prepare_backup_slot(t)?;
    // The owners of the two top folders (icacls /save keeps the DACLs, not the owners).
    let owners: String = described
        .iter()
        .filter_map(|(x, d)| {
            d.as_ref()
                .ok()
                .map(|d| format!("{}\t{}\n", t.path(*x).display(), d.owner))
        })
        .collect();
    std::fs::write(&t.owners, owners).map_err(|e| format!("{}: {e}", t.owners.display()))?;
    let mut tree_checked = false;
    for s in &plan.steps {
        // After the backup: the top folder alone first (ownership, reset ACL), so that its content can be read; then the
        // tree is scanned for links and unreadable folders, and only then do the recursive steps run.
        if *s != Step::Backup && !tree_checked {
            step(audit, "Top folder first", &top_level_commands(t), t)?;
            audit_refusal(audit, link_guard_tree(t, &link_in_tree))?;
            tree_checked = true;
        }
        let name = format!("{s:?}");
        let cmds = commands(s, t, sid);
        match step(audit, &name, &cmds, t) {
            Err(e) if *s == Step::Backup && unreadable => {
                audit.record("dpapi_repair_step", json!({"step": name, "note": "the permissions were unreadable, so the backup is incomplete", "error": e}));
            }
            r => r?,
        }
    }
    Ok(())
}

fn undo(t: &Targets, sid: &str, audit: &FileAudit) -> Result<(), String> {
    guard_links(t, audit)?;
    if !t.backup.is_file() || is_reparse(&t.backup) {
        return Err(format!("no saved permissions at {}", t.backup.display()));
    }
    // The file sits in the user's folder: only entries inside the key folder are restored.
    let text = decode_backup(&std::fs::read(&t.backup).map_err(|e| e.to_string())?);
    validate_backup(&text, sid)?;
    step(
        audit,
        "Undo: restore the saved permissions",
        &undo_commands(t),
        t,
    )?;
    // The owners of the two top folders: the paths come from `Targets`, only the SIDs from the file.
    if let Ok(text) = std::fs::read_to_string(&t.owners) {
        for (path, owner) in owners_from_file(&text, t) {
            let cmd = Cmd {
                program: "icacls",
                args: vec![
                    path.to_string_lossy().to_string(),
                    "/setowner".into(),
                    format!("*{owner}"),
                    "/c".into(),
                    "/q".into(),
                ],
                cwd: None,
                paths: vec![path],
            };
            step(audit, "Undo: restore an owner", &[cmd], t)?;
        }
    }
    Ok(())
}

/// A link below `dir` (a symlink or junction inside the tree), found without following any.
fn link_in_tree(dir: &Path) -> Option<PathBuf> {
    // A folder that can't be read is refused like a link: its content can't be vouched for.
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return Some(dir.to_path_buf()),
    };
    for e in rd.flatten() {
        let p = e.path();
        if is_reparse(&p) {
            return Some(p);
        }
        if p.is_dir() {
            if let Some(l) = link_in_tree(&p) {
                return Some(l);
            }
        }
    }
    None
}

/// Before any elevated command on the whole tree: no link on the way to the key folder or inside it, no unreadable
/// folder (see `link_guard`). Used by the undo; the repair runs the two phases around its top-folder steps.
fn guard_links(t: &Targets, audit: &FileAudit) -> Result<(), String> {
    audit_refusal(audit, link_guard(t, &is_reparse, &link_in_tree))
}

/// A refused guard is written to the audit.
fn audit_refusal(audit: &FileAudit, r: Result<(), String>) -> Result<(), String> {
    r.inspect_err(|e| {
        audit.record(
            "dpapi_repair_step",
            json!({"step": "link check", "result": "refused", "error": e}),
        );
    })
}

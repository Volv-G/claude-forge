//! The Windows application: command line, wiring and the helper's threads.

use forge_grant_helper::audit::{Audit, FileAudit};
use forge_grant_helper::clock::{Clock, SystemClock};
use forge_grant_helper::config::{Config, Paths};
use forge_grant_helper::engine::{Deps, Helper};
use forge_grant_helper::install::{self, parse_install_args, uninstall_files, Layout};
use forge_grant_helper::keyerr::PairState;
use forge_grant_helper::link::{ForgeLink, HttpLink, SwitchLink};
use forge_grant_helper::security::Security;
use forge_grant_helper::selfcheck::{self, Targets};
use forge_grant_helper::store::Store;
use forge_grant_helper::win::dpapi::Dpapi;
use forge_grant_helper::win::install::{read_secret_line, WinPlatform, WinRunEntry};
use forge_grant_helper::win::security::WinSecurity;
use forge_grant_helper::win::selfcheck::WinSelfCheck;
use forge_grant_helper::win::tray::{self, WinUi};
use forge_grant_helper::win::{dialog, known, wide};
use serde_json::json;
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows_sys::Win32::System::Threading::CreateMutexW;

struct Args {
    cmd: String,
    /// No command on the command line (a double-click).
    bare: bool,
    dir: Option<PathBuf>,
    rest: Vec<String>,
    /// Restarted by an elevated helper (`--relaunched`): a second elevated start refuses instead of restarting again.
    relaunched: bool,
}

fn parse() -> Args {
    let mut it = std::env::args().skip(1);
    let mut cmd = None;
    let mut dir = None;
    let mut rest = vec![];
    let mut relaunched = false;
    while let Some(a) = it.next() {
        if a == forge_grant_helper::relaunch::RELAUNCHED_FLAG {
            relaunched = true;
        } else if a == "--dir" {
            dir = it.next().map(PathBuf::from);
        } else if cmd.is_none() && !a.starts_with("--") {
            cmd = Some(a);
        } else {
            rest.push(a);
        }
    }
    Args {
        bare: cmd.is_none(),
        cmd: cmd.unwrap_or_else(|| "run".into()),
        dir,
        rest,
        relaunched,
    }
}

fn flag(rest: &[String], name: &str) -> Option<String> {
    rest.iter()
        .position(|a| a == name)
        .and_then(|i| rest.get(i + 1).cloned())
}

fn flags(rest: &[String], name: &str) -> Vec<String> {
    rest.iter()
        .enumerate()
        .filter(|(_, a)| *a == name)
        .filter_map(|(i, _)| rest.get(i + 1).cloned())
        .collect()
}

fn data_dir(a: &Args) -> PathBuf {
    a.dir.clone().unwrap_or_else(|| {
        PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into()))
            .join("ClaudeForge")
            .join("GrantHelper")
    })
}

pub fn main() -> i32 {
    let a = parse();
    let paths = Paths::new(data_dir(&a));
    // `repair-dpapi` is the one elevated action: it takes no folder from outside (not even `--dir`).
    if a.cmd == "repair-dpapi" {
        if a.dir.is_some() {
            eprintln!("forge-grant-helper: repair-dpapi accepts no folder (--dir)");
            return 2;
        }
        return match forge_grant_helper::win::repair::repair_dpapi(&a.rest) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("forge-grant-helper: {e}");
                2
            }
        };
    }
    // Started elevated (a double-click from an administrator context, an administrator shell): restart as the
    // interactive user instead of failing.
    if forge_grant_helper::relaunch::relaunches(&a.cmd) {
        if let Some(code) = elevated_start(&a, &paths) {
            return code;
        }
    }
    // Started without a command from outside the installed location (double-click in Downloads): offer the install or
    // upgrade instead of the integrity refusal. Anything else (the Run entry's `run`, every explicit command) is as before.
    if a.bare && !is_installed_copy() {
        return match launcher(&paths) {
            Ok(()) => 0,
            Err(e) => {
                dialog::info("Claude Forge grant helper", &format!("Not done: {e}"));
                2
            }
        };
    }
    let r = match a.cmd.as_str() {
        "run" => run(&paths),
        "init" => init(&paths, &a.rest),
        "pair" => pair(&paths, &a.rest),
        "selfcheck" => self_check(&paths),
        "legacy-scan" => legacy_scan(&paths, &a.rest),
        "appdata-allow" => appdata_allow_cmd(&paths, &a.rest),
        "install" => install_cmd(&paths, &a.rest),
        "uninstall" => uninstall(&paths),
        "admin-setup" => admin_setup(&paths, &a.rest),
        "boot-cleanup" => boot_cleanup(&paths),
        "fix-key-storage" => fix_key_storage(&paths),
        "undo-dpapi-repair" => undo_dpapi_repair(),
        other => Err(format!(
            "unknown command `{other}` (see the header of main.rs)"
        )),
    };
    match r {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("forge-grant-helper: {e}");
            2
        }
    }
}

/// The decision for an elevated start (see `relaunch`): `None` to go on, `Some(exit code)` when this process is done
/// (it restarted itself as the user, or it said why it can't).
fn elevated_start(a: &Args, paths: &Paths) -> Option<i32> {
    use forge_grant_helper::relaunch::{self, Action};
    use forge_grant_helper::win::{install::elevation, relaunch as win_relaunch};
    let e = elevation();
    let can = e.refuses() && win_relaunch::can_relaunch();
    let audit = |event: &str, fields: serde_json::Value| {
        if paths.dir.is_dir() {
            file_audit(paths).record(event, fields);
        }
    };
    match relaunch::decide(e, a.relaunched, can) {
        Action::Continue => None,
        Action::Relaunch => {
            let args: Vec<String> = std::env::args().skip(1).collect();
            match win_relaunch::relaunch(&relaunch::relaunch_args(&args)) {
                Ok(()) => {
                    audit(
                        "elevated_relaunch",
                        json!({"command": a.cmd, "elevation": e.name()}),
                    );
                    Some(0)
                }
                Err(why) => {
                    let m = relaunch::failed(&why);
                    audit(
                        "elevated_refused",
                        json!({"command": a.cmd, "elevation": e.name(), "relaunch_error": why}),
                    );
                    dialog::info("Claude Forge grant helper: not started", &m);
                    Some(2)
                }
            }
        }
        Action::Refuse(m) => {
            audit(
                "elevated_refused",
                json!({"command": a.cmd, "elevation": e.name(), "relaunched": a.relaunched}),
            );
            dialog::info("Claude Forge grant helper: not started", &m);
            eprintln!("forge-grant-helper: {m}");
            Some(2)
        }
    }
}

/// The DPAPI self-test and, when it fails because the key folder is damaged, the guided repair (the helper does this
/// at its start; `fix-key-storage` runs it by hand).
fn key_storage_check(audit: Arc<dyn Audit>) {
    use forge_grant_helper::dpapi_repair::Outcome;
    let Ok(env) = forge_grant_helper::win::repair::WinRepairEnv::for_current_user(audit) else {
        return;
    };
    let title = "Claude Forge grant helper: Windows key storage";
    match forge_grant_helper::dpapi_repair::run(&env) {
        Outcome::Healthy | Outcome::NotKeyStorage(_) | Outcome::Declined => {}
        Outcome::Repaired => dialog::info(
            title,
            "Repaired. The permissions that were there before are saved; to put them back run `forge-grant-helper undo-dpapi-repair`.",
        ),
        Outcome::SignOutAdvised => dialog::info(
            title,
            "Windows key storage still fails. Sign out and in again with your Windows password (not the PIN or Hello), then start the helper again. Nothing else was changed.",
        ),
        Outcome::NewKeyCreated => dialog::info(
            title,
            "A new Windows key was created and works. The old one is saved next to it in %APPDATA%\\Microsoft\\Protect (Preferred.forge-backup-*).",
        ),
        Outcome::Failed(e) => dialog::info(title, &format!("The repair did not work: {e}")),
    }
}

fn fix_key_storage(paths: &Paths) -> Result<(), String> {
    key_storage_check(file_audit(paths));
    Ok(())
}

/// Put back the permissions saved before the last repair (one UAC prompt).
fn undo_dpapi_repair() -> Result<(), String> {
    let sid = forge_grant_helper::win::acl::current_user()
        .map_err(|e| e.to_string())?
        .string();
    forge_grant_helper::win::repair::run_elevated(&forge_grant_helper::dpapi_repair::RepairArgs {
        user_sid: sid,
        undo: true,
    })?;
    dialog::info(
        "Claude Forge grant helper",
        "The saved permissions of the Windows key folder were restored.",
    );
    Ok(())
}

/// Pair with a code: ask Forge for it, show it, open the confirm page, store the sealed key that comes back (encrypted
/// for this user). Errors are the text for the user; the caller offers the pasted key.
fn pair_by_code(paths: &Paths, reason: Option<String>) -> Result<[u8; 32], String> {
    let cfg = Config::load(&paths.config()).map_err(|e| e.to_string())?;
    let env = forge_grant_helper::win::pairing::WinPairEnv::new(&cfg.forge_url, reason)?;
    let key = forge_grant_helper::pairflow::pair_with_code(&env, &cfg.forge_url)
        .map_err(|e| e.to_string())?;
    let audit = file_audit(paths);
    let dpapi = Dpapi::with_audit(audit.clone());
    let mut c = Config::load(&paths.config()).map_err(|e| e.to_string())?;
    // Set in memory, written in one piece: a failure leaves the old config untouched.
    c.set_pairing_key(&key, &dpapi).map_err(|e| e.to_string())?;
    c.save(&paths.config()).map_err(|e| e.to_string())?;
    audit.record("paired", json!({"how": "code"}));
    Ok(key)
}

fn init(paths: &Paths, rest: &[String]) -> Result<(), String> {
    let url = flag(rest, "--forge-url").ok_or("--forge-url is required")?;
    let sid = flag(rest, "--grantee-sid").ok_or("--grantee-sid is required")?;
    let mut cfg = Config::configured(
        Config::load(&paths.config()).ok(),
        &url,
        &sid,
        flags(rest, "--forge-dir"),
        flag(rest, "--forge-profile"),
    )
    .map_err(|e| e.to_string())?;
    if let Some(c) = flag(rest, "--commit") {
        cfg.installed_commit = Some(c);
    }
    cfg.save(&paths.config()).map_err(|e| e.to_string())?;
    println!("config written to {}", paths.config().display());
    Ok(())
}

/// The audit file in the helper's folder.
fn file_audit(paths: &Paths) -> Arc<dyn Audit> {
    Arc::new(FileAudit::new(paths.audit(), Arc::new(SystemClock)))
}

/// Refuse an elevated (administrator) process before anything is read or written: the helper must run as the
/// normal user. The refusal is audited with the token state.
fn refuse_elevated(paths: &Paths, what: &str) -> Result<(), String> {
    use forge_grant_helper::win::install::{elevation, session_id};
    let e = elevation();
    forge_grant_helper::keyerr::refuse_elevated(e).inspect_err(|_| {
        file_audit(paths).record(
            "elevated_refused",
            json!({"command": what, "elevation": e.name(), "session_id": session_id()}),
        );
    })
}

fn pair(paths: &Paths, rest: &[String]) -> Result<(), String> {
    refuse_elevated(paths, "pair")?;
    let key = match flag(rest, "--key") {
        Some(k) => k,
        None => {
            let mut s = String::new();
            std::io::stdin()
                .read_to_string(&mut s)
                .map_err(|e| e.to_string())?;
            s
        }
    };
    let key = forge_grants::channel::parse_key(&key).map_err(|e| e.to_string())?;
    let mut cfg = Config::load(&paths.config()).map_err(|e| e.to_string())?;
    cfg.set_pairing_key(&key, &Dpapi::with_audit(file_audit(paths)))
        .map_err(|e| e.to_string())?;
    cfg.save(&paths.config()).map_err(|e| e.to_string())?;
    println!("paired; the key is stored encrypted for this user only");
    Ok(())
}

fn targets(paths: &Paths) -> Result<Targets, String> {
    let profile = known::reference_base()
        .map_err(|e| e.to_string())?
        .user
        .profile
        .to_string();
    Ok(Targets {
        binary: std::env::current_exe().map_err(|e| e.to_string())?,
        config: paths.config(),
        store: paths.store(),
        audit: paths.audit(),
        profile_root: PathBuf::from(profile),
        require_run_entry: false,
    })
}

fn self_check(paths: &Paths) -> Result<(), String> {
    let cfg = Config::load(&paths.config()).map_err(|e| e.to_string())?;
    let sec = WinSecurity::new(&cfg.grantee_sid).map_err(|e| e.to_string())?;
    let f = selfcheck::run(
        &WinSelfCheck,
        &sec.user_sid(),
        &cfg.grantee_sid,
        &targets(paths)?,
    );
    if f.is_empty() {
        println!("self-check passed");
        Ok(())
    } else {
        for m in &f {
            println!("FAIL {m}");
        }
        Err(format!("{} problem(s)", f.len()))
    }
}

/// One instance per user session.
fn single_instance() -> bool {
    let name = wide("Local\\ClaudeForgeGrantHelper");
    unsafe {
        let h = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        // The handle lives as long as the process.
        let _ = h;
        !exists
    }
}

fn run(paths: &Paths) -> Result<(), String> {
    if let Err(m) = refuse_elevated(paths, "run") {
        dialog::info("Claude Forge grant helper: not started", &m);
        return Err(m);
    }
    if !single_instance() {
        return Err("the grant helper is already running".into());
    }
    let cfg = Config::load(&paths.config()).map_err(|e| e.to_string())?;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let audit = Arc::new(FileAudit::new(paths.audit(), clock.clone()));
    let dpapi = Arc::new(Dpapi::with_audit(audit.clone()));
    let sec = Arc::new(WinSecurity::new(&cfg.grantee_sid).map_err(|e| e.to_string())?);
    let user = sec.user_sid();

    // Integrity first (7.6): refuse to run, and say why.
    let t = targets(paths)?;
    let failures = selfcheck::run(&WinSelfCheck, &user, &cfg.grantee_sid, &t);
    if !failures.is_empty() {
        audit.record("selfcheck_failed", json!({"failures": failures}));
        dialog::info(
            "Claude Forge grant helper: not started",
            &format!(
                "The helper refuses to run because it could be tampered with:\n\n{}",
                failures.join("\n")
            ),
        );
        return Err("self-check failed".into());
    }

    // Windows key storage first: a damaged key folder is diagnosed and (with the user's consent) repaired before the
    // pairing key is read.
    key_storage_check(audit.clone());
    let paired = cfg.pairing_key(dpapi.as_ref());
    let key = paired.clone().unwrap_or([0u8; 32]);
    let link = Arc::new(SwitchLink::new(Arc::new(HttpLink::new(
        &cfg.forge_url,
        &key,
        clock.clone(),
    ))));
    let ui = Arc::new(WinUi::new(cfg.reauth));
    let store = Store::open(paths.store())?;
    let helper = Arc::new(Helper::new(Deps {
        cfg: cfg.clone(),
        sec: sec.clone(),
        ui: ui.clone(),
        link: link.clone() as Arc<dyn ForgeLink>,
        clock: clock.clone(),
        audit: audit.clone(),
        store,
    }));
    helper.set_allow_list(Arc::new(forge_grant_helper::appdata_allow::FileAllowList {
        path: paths.appdata_allow(),
    }));
    if let Err(e) = &paired {
        audit.record("not_paired", json!({"reason": e.to_string()}));
        ui.set_pair_state(PairState::NotPaired(e.to_string()));
    }
    helper.start();

    let stop = Arc::new(AtomicBool::new(false));
    // For an upgrade: the PID (the upgrade stops exactly this process) and a way to ask for a clean exit.
    let _ = std::fs::write(
        forge_grant_helper::upgrade::pid_path(&paths.dir),
        std::process::id().to_string(),
    );
    {
        let (h, stop) = (helper.clone(), stop.clone());
        forge_grant_helper::win::process::listen_for_stop(move || {
            if !stop.swap(true, Ordering::SeqCst) {
                h.shutdown("upgrade");
            }
            std::process::exit(0);
        });
    }
    // The dialog worker: the only thread that waits for the user.
    {
        let (h, stop) = (helper.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                h.wait_for_work(Duration::from_secs(1));
                h.dialog_step();
            }
        });
    }
    // The timer: expiry every 30 s on the wall clock, the integrity self-check every hour.
    {
        let (h, stop, t) = (helper.clone(), stop.clone(), t.clone());
        let (grantee, user, audit) = (cfg.grantee_sid.clone(), user.clone(), audit.clone());
        std::thread::spawn(move || {
            let mut ticks = 0u32;
            while !stop.load(Ordering::SeqCst) {
                for _ in 0..30 {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
                h.tick();
                ticks += 1;
                if ticks % 120 == 0 {
                    let f = selfcheck::run(&WinSelfCheck, &user, &grantee, &t);
                    if !f.is_empty() {
                        audit.record("selfcheck_failed", json!({"failures": f}));
                        h.shutdown("selfcheck_failed");
                        dialog::info(
                            "Claude Forge grant helper: stopped",
                            &format!(
                                "The integrity self-check failed; all access was removed.\n\n{}",
                                f.join("\n")
                            ),
                        );
                        std::process::exit(3);
                    }
                    h.recheck_incomplete();
                }
            }
        });
    }

    // Pairing again (the tray, or at once when the stored key is missing or can't be decrypted) replaces the key
    // without a restart.
    let pair_link = link.clone();
    let pair_clock = clock.clone();
    let pair_cfg = cfg.clone();
    let pair_dpapi = dpapi.clone();
    let pair_paths = paths.clone();
    let pair_helper = helper.clone();
    let audit_pair = audit.clone();
    // One pairing at a time (the tray item and the automatic flow share the dialog and the key).
    let pairing_busy = Arc::new(AtomicBool::new(false));
    type PairFn = dyn Fn(String, Option<String>) -> Result<(), String> + Send + Sync;
    let pair_with: Arc<PairFn> = Arc::new(move |text, reason| {
        if pairing_busy.swap(true, Ordering::SeqCst) {
            return Err("a pairing is already in progress; finish it in its window".into());
        }
        let r = (|| -> Result<(), String> {
            // An empty key asks for the pairing code (the browser confirms it); a pasted key is the fallback.
            let key = if text.trim().is_empty() {
                pair_by_code(&pair_paths, reason)?
            } else {
                let key = forge_grants::channel::parse_key(&text).map_err(|e| e.to_string())?;
                let mut c = Config::load(&pair_paths.config()).map_err(|e| e.to_string())?;
                c.set_pairing_key(&key, pair_dpapi.as_ref())
                    .map_err(|e| e.to_string())?;
                c.save(&pair_paths.config()).map_err(|e| e.to_string())?;
                key
            };
            // The new key is in the config; the engine's next poll uses it, and the rejection streak is over.
            pair_link.set(Arc::new(HttpLink::new(
                &pair_cfg.forge_url,
                &key,
                pair_clock.clone(),
            )));
            pair_helper.repair_finished(true);
            audit_pair.record("key_switched", json!({"engine": "new key in use"}));
            // Verify the new key at once (the status shows the result without waiting for the next 5 s poll).
            let h = pair_helper.clone();
            std::thread::spawn(move || {
                h.poll_once();
            });
            Ok(())
        })();
        if r.is_err() {
            // Cancelled or failed: no new automatic dialog right away.
            pair_helper.repair_finished(false);
        }
        pairing_busy.store(false, Ordering::SeqCst);
        r
    });
    if let forge_grant_helper::pairflow::StartAction::PairNow(reason) =
        forge_grant_helper::pairflow::start_action(&paired)
    {
        // Stale or missing key: the dialog with the code opens right away (after the tray icon exists).
        audit.record("pair_now", json!({"reason": reason}));
        let (pair_with, ui, audit) = (pair_with.clone(), ui.clone(), audit.clone());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(1));
            match pair_with(String::new(), Some(reason)) {
                Ok(()) => ui.set_pair_state(PairState::Paired),
                Err(e) => {
                    if e.starts_with("a pairing is already") {
                        return;
                    }
                    audit.record("pair_failed", json!({"reason": e}));
                    ui.set_pair_state(PairState::NotPaired(e));
                }
            }
        });
    }
    // A key that decrypts but that Forge keeps rejecting: the same code flow, started by the engine (once per run).
    {
        let (pair_with, ui, audit) = (pair_with.clone(), ui.clone(), audit.clone());
        helper.set_repair_hook(Arc::new(move |reason| {
            // Not paired at once (tooltip, menu, status line), then the code dialog on its own thread.
            ui.set_pair_state(PairState::NotPaired(reason.clone()));
            let (pair_with, ui, audit) = (pair_with.clone(), ui.clone(), audit.clone());
            std::thread::spawn(move || match pair_with(String::new(), Some(reason)) {
                Ok(()) => ui.set_pair_state(PairState::Paired),
                Err(e) => {
                    if e.starts_with("a pairing is already") {
                        return;
                    }
                    audit.record("pair_failed", json!({"reason": e}));
                    ui.set_pair_state(PairState::NotPaired(e));
                }
            });
        }));
    }
    let pair: Box<dyn Fn(String) -> Result<(), String> + Send + Sync> = {
        let pair_with = pair_with.clone();
        Box::new(move |text| pair_with(text, None))
    };
    // The poller starts last: the repair hook must be set before the first answer can ask for it.
    // The poller: every 5 s (design 7.4).
    {
        let (h, stop) = (helper.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                h.poll_once();
                for _ in 0..20 {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
        });
    }
    let r = tray::run(helper.clone(), ui, stop.clone(), paths.audit(), pair);
    // Leaving the loop for any reason: nothing the helper manages may outlive it.
    stop.store(true, Ordering::SeqCst);
    helper.shutdown("helper_exit");
    let _ = std::fs::remove_file(forge_grant_helper::upgrade::pid_path(&paths.dir));
    r
}

fn uninstall(paths: &Paths) -> Result<(), String> {
    let cfg = Config::load(&paths.config()).map_err(|e| e.to_string())?;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let audit = Arc::new(FileAudit::new(paths.audit(), clock.clone()));
    let sec = Arc::new(WinSecurity::new(&cfg.grantee_sid).map_err(|e| e.to_string())?);
    // Revoke through the same engine (no UI, no Forge): reports wait in the store's outbox, which is deleted below.
    struct Quiet;
    impl forge_grant_helper::dialog::Ui for Quiet {
        fn decide(
            &self,
            _: &forge_grant_helper::dialog::Prompt,
        ) -> forge_grant_helper::dialog::Decision {
            forge_grant_helper::dialog::Decision::Later
        }
        fn reauth(
            &self,
            _: &forge_grant_helper::dialog::Prompt,
        ) -> forge_grant_helper::reauth::Reauth {
            forge_grant_helper::reauth::Reauth::Cancelled(
                forge_grant_helper::reauth::Method::TypeName,
            )
        }
        fn confirm_delete(&self, _: &str, _: &[String]) -> bool {
            false
        }
        fn offer_quarantine(&self, _: &str, _: &str) -> bool {
            false
        }
        fn notify(&self, _: &forge_grant_helper::dialog::Notice) {}
        fn status(&self, _: &forge_grant_helper::dialog::TrayStatus) {}
    }
    let key = cfg.pairing_key(&Dpapi::new()).unwrap_or([0u8; 32]);
    let link: Arc<dyn ForgeLink> = Arc::new(HttpLink::new(&cfg.forge_url, &key, clock.clone()));
    let helper = Helper::new(Deps {
        cfg: cfg.clone(),
        sec,
        ui: Arc::new(Quiet),
        link,
        clock,
        audit,
        store: Store::open(paths.store())?,
    });
    helper.shutdown("uninstall");
    let left = helper
        .grants()
        .iter()
        .filter(|g| g.state != forge_grant_helper::store::State::Done)
        .count();
    let out = uninstall_files(&layout()?, paths, &WinRunEntry, left == 0);
    if left == 0 {
        println!(
            "revoked everything; removed {} (the audit stays)",
            out.removed.join(", ")
        );
    } else {
        println!(
            "revoked all access; {left} cleanup(s) still need you (admin commands are in the audit); removed {}",
            out.removed.join(", ")
        );
    }
    for n in &out.notes {
        println!("{n}");
    }
    if let Some(old) = out.leftover {
        // Delete the parked binary (and its folder) after this process has exited.
        let dir = old.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        let script = format!(
            "ping -n 4 127.0.0.1 >nul & del /f /q \"{}\" & rmdir \"{}\"",
            plain_path(&old),
            plain_path(&dir)
        );
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("cmd")
            .args(["/c", &script])
            .creation_flags(0x0800_0008) // CREATE_NO_WINDOW | DETACHED_PROCESS
            .spawn();
    }
    Ok(())
}

fn layout() -> Result<Layout, String> {
    let env = |n: &str| {
        std::env::var(n)
            .ok()
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| format!("%{n}% is not set"))
    };
    Ok(Layout {
        local_app_data: env("LOCALAPPDATA")?,
        program_data: env("ProgramData")?,
        user_profile: env("USERPROFILE")?,
    })
}

/// `install`: what the clone installer does after the build, from any copy of the binary (a download from a release,
/// or the freshly built one). Refuses when elevated or as the service account.
fn install_cmd(paths: &Paths, rest: &[String]) -> Result<(), String> {
    install_flow(paths, rest, false)
}

/// `gui`: the pairing key is asked in a dialog (a double-clicked binary) instead of on the console.
fn install_flow(paths: &Paths, rest: &[String], gui: bool) -> Result<(), String> {
    let args = parse_install_args(rest)?;
    let layout = layout()?;
    let stdin_key = if args.pairing_key_stdin {
        let mut s = String::new();
        std::io::stdin()
            .read_to_string(&mut s)
            .map_err(|e| e.to_string())?;
        Some(s)
    } else {
        None
    };
    let src = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut prompt = || {
        if gui {
            // No key to paste: the helper that starts below shows a pairing code and opens Forge to confirm it.
            return None;
        }
        eprint!(
            "Pairing key (Forge: Access grants > Connect the grant helper; Enter to pair later): "
        );
        let _ = std::io::Write::flush(&mut std::io::stderr());
        Some(read_secret_line())
    };
    let out = install::install(
        &args,
        &layout,
        &paths.dir,
        &WinPlatform,
        &WinRunEntry,
        &Dpapi::with_audit(file_audit(paths)),
        &src,
        stdin_key.as_deref(),
        &mut prompt,
    )?;
    println!("installed {}", out.exe.display());
    println!("config written to {}", out.config.display());
    for w in &out.warnings {
        eprintln!("warning: {w}");
    }
    if !out.paired {
        println!("not paired yet: run `forge-grant-helper pair` or use the tray menu");
    }
    // The installed binary checks itself (its own location, ACLs and Run entry).
    let status = std::process::Command::new(&out.exe)
        .args(["selfcheck", "--dir"])
        .arg(&paths.dir)
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(
            "the self-check failed (see above); the helper will refuse to run until that is fixed"
                .into(),
        );
    }
    use std::os::windows::process::CommandExt;
    std::process::Command::new(&out.exe)
        .args(["run", "--dir"])
        .arg(&paths.dir)
        .creation_flags(0x0000_0008) // DETACHED_PROCESS
        .spawn()
        .map_err(|e| format!("starting the helper: {e}"))?;
    println!("the helper is running (tray icon)");
    Ok(())
}

/// Is this process the installed copy (the binary in the program folder)?
fn is_installed_copy() -> bool {
    match (layout(), std::env::current_exe()) {
        (Ok(l), Ok(me)) => install::same_path(&me, &l.exe()),
        _ => false,
    }
}

/// The version of the installed binary, asked from the binary itself (`--version`); empty when unreadable.
fn installed_version(exe: &std::path::Path) -> String {
    std::process::Command::new(exe)
        .arg("--version")
        .output()
        .ok()
        .and_then(|o| {
            forge_grant_helper::upgrade::parse_version_text(&String::from_utf8_lossy(&o.stdout))
        })
        .unwrap_or_default()
}

fn start_helper(exe: &std::path::Path, dir: &std::path::Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    std::process::Command::new(exe)
        .args(["run", "--dir"])
        .arg(dir)
        .creation_flags(0x0000_0008) // DETACHED_PROCESS
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("starting the helper: {e}"))
}

/// The no-argument start of a binary that is not the installed copy: ask, then install or upgrade.
fn launcher(paths: &Paths) -> Result<(), String> {
    use forge_grant_helper::install::RunEntry;
    use forge_grant_helper::upgrade::{self, Plan};
    let layout = layout()?;
    let installed = layout
        .exe()
        .exists()
        .then(|| installed_version(&layout.exe()));
    let plan = upgrade::plan(installed.as_deref(), env!("CARGO_PKG_VERSION"));
    let offer = upgrade::offer(&plan);
    if !offer.confirm {
        dialog::info(&offer.title, &offer.text);
        return Ok(());
    }
    if !dialog::ok_cancel(&offer.title, &offer.text, offer.warn) {
        return Ok(());
    }
    if plan == Plan::Install {
        install_flow(paths, &[], true)?;
        dialog::info(
            "Claude Forge grant helper",
            "Installed. The helper runs now (tray icon, bottom right). It shows a pairing code and opens Forge: confirm the code there.",
        );
        return Ok(());
    }
    // Upgrade, downgrade or replace: the install's refusals (not elevated, not the service account) apply before
    // anything is stopped. The configuration (and with it the pairing key) stays as it is.
    Config::load(&paths.config())
        .map_err(|e| format!("the installed helper's configuration: {e}"))?;
    install::check_who(&WinPlatform, install::DEFAULT_SERVICE_ACCOUNT)?;
    let exe = layout.exe();
    // Stop the running helper by the PID in its own folder (never by image name).
    if let Some(pid) = std::fs::read_to_string(upgrade::pid_path(&paths.dir))
        .ok()
        .and_then(|t| upgrade::parse_pid(&t))
    {
        forge_grant_helper::win::process::stop_helper(pid, &exe, Duration::from_secs(20))?;
    }
    // A helper that is still running (an older version writes no PID file and has no stop event, or the stop failed)
    // must not have its binary replaced: it would go on running the old version.
    for _ in 0..20 {
        if !forge_grant_helper::win::process::helper_running() {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    if forge_grant_helper::win::process::helper_running() {
        return Err("the grant helper is still running and can't be stopped from here. Quit it from its tray icon (Quit), then run this file again.".into());
    }
    let src = std::env::current_exe().map_err(|e| e.to_string())?;
    upgrade::replace_binary(&src, &exe)?;
    let _ = std::fs::remove_file(upgrade::pid_path(&paths.dir));
    // The Run entry keeps pointing at the installed binary.
    let cmd = install::run_command(&exe, &paths.dir, &layout);
    if WinRunEntry.get().as_deref() != Some(cmd.as_str()) && !WinRunEntry.set(&cmd) {
        return Err("can't write the Run entry in HKCU".into());
    }
    let status = std::process::Command::new(&exe)
        .args(["selfcheck", "--dir"])
        .arg(&paths.dir)
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("the new binary was installed, but its self-check failed, so the helper was not started (run `forge-grant-helper selfcheck` for details)".into());
    }
    start_helper(&exe, &paths.dir)?;
    dialog::info(
        "Claude Forge grant helper",
        &format!(
            "The grant helper is now {} and running again. Configuration and pairing were kept.",
            env!("CARGO_PKG_VERSION")
        ),
    );
    Ok(())
}

/// Old permanent ACEs of the forge account (T24): list them, remove them after confirmation where the user may.
/// `appdata-allow list | add <path> | remove <path>`: the user's AppData allow-list (docs/access-grants.md).
fn appdata_allow_cmd(paths: &Paths, rest: &[String]) -> Result<(), String> {
    use forge_grant_helper::appdata_allow::{self as aa, AllowList};
    let cfg = Config::load(&paths.config()).map_err(|e| e.to_string())?;
    let sec = WinSecurity::new(&cfg.grantee_sid).map_err(|e| e.to_string())?;
    let base = sec.reference_base().map_err(|e| e.to_string())?;
    let list = aa::FileAllowList {
        path: paths.appdata_allow(),
    };
    let audit = file_audit(paths);
    let args: Vec<&String> = rest.iter().filter(|a| !a.starts_with("--")).collect();
    match (args.first().map(|s| s.as_str()), args.get(1)) {
        (Some("list"), None) => {
            let (ok, bad) = aa::effective(&list, &base.user)?;
            for p in &ok {
                println!("{p}");
            }
            for (e, why) in &bad {
                println!("ignored {e}: {why}");
            }
            if ok.is_empty() && bad.is_empty() {
                println!("(empty)");
            }
            Ok(())
        }
        (Some("add"), Some(p)) => {
            let canonical = aa::add_entry(&sec, &list, &base.user, p)?;
            audit.record(
                "appdata_allow_add",
                json!({"path": canonical.to_string(), "via": "cli"}),
            );
            println!("added {canonical}");
            Ok(())
        }
        (Some("remove"), Some(p)) => {
            let removed = aa::remove_entry(&sec, &list, p)?;
            audit.record(
                "appdata_allow_remove",
                json!({"path": p, "removed": removed, "via": "cli"}),
            );
            println!("{}", if removed { "removed" } else { "not on the list" });
            let _ = list.load();
            Ok(())
        }
        _ => Err("usage: forge-grant-helper appdata-allow list | add <path> | remove <path>".into()),
    }
}

fn legacy_scan(paths: &Paths, rest: &[String]) -> Result<(), String> {
    let cfg = Config::load(&paths.config()).map_err(|e| e.to_string())?;
    let sec = WinSecurity::new(&cfg.grantee_sid).map_err(|e| e.to_string())?;
    let base = sec.reference_base().map_err(|e| e.to_string())?;
    let mut candidates: Vec<String> = rest
        .iter()
        .filter(|a| !a.starts_with("--"))
        .cloned()
        .collect();
    if candidates.is_empty() {
        let u = &base.user;
        for p in [
            &u.documents,
            &u.desktop,
            &u.downloads,
            &u.pictures,
            &u.videos,
            &u.music,
        ]
        .into_iter()
        .flatten()
        {
            candidates.push(p.to_string());
        }
        candidates.extend(u.onedrive_roots.iter().map(|p| p.to_string()));
        let claude = u.profile.join(".claude");
        candidates.push(claude.to_string());
        let projects = u.profile.join(".claude\\projects");
        candidates.push(projects.to_string());
        if let Ok(kids) = sec.list_children(&projects.to_string()) {
            candidates.extend(kids.into_iter().map(|c| c.path));
        }
    }
    let mut found = 0;
    for p in candidates {
        match sec.explicit_grantee_ace(&p, &cfg.grantee_sid) {
            Ok(true) => {
                found += 1;
                println!("explicit ACE of the forge account on {p}");
                let line = format!("icacls \"{p}\" /remove:g *{} /t /c", cfg.grantee_sid);
                if dialog::confirm(
                    "Claude Forge grant helper: old permanent access",
                    &format!("The forge account has permanent access to:\n\n{p}\n\nRemove it (and below)?"),
                ) {
                    match forge_grant_helper::tree::remove(&sec, &p, &cfg.grantee_sid) {
                        Ok(rep) => println!("  removed: {}", rep.summary()),
                        Err(e) => println!("  can't remove it as you ({e}); in an elevated shell run:\n  {line}"),
                    }
                } else {
                    println!("  kept; to remove it later in an elevated shell:\n  {line}");
                }
            }
            Ok(false) => {}
            Err(e) => println!("skipped {p}: {e}"),
        }
    }
    println!("{found} folder(s) with permanent access found");
    Ok(())
}

const BOOT_TASK: &str = "ClaudeForge Grant Helper Boot Cleanup";
const EVENT_SOURCE_KEY: &str =
    r"HKLM\SYSTEM\CurrentControlSet\Services\EventLog\Application\ClaudeForge Grant Helper";

fn run_tool(program: &str, args: &[&str]) -> Result<(), String> {
    let out = std::process::Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{program} failed ({}): {}{}",
            out.status,
            String::from_utf8_lossy(&out.stdout).trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// A path without the `\?\` prefix `canonicalize` adds (the task and its arguments need the plain form).
fn plain_path(p: &std::path::Path) -> String {
    p.to_string_lossy().trim_start_matches(r"\\?\").to_string()
}

/// The optional admin step (design 7.6, choice 8). Elevated: registers the at-startup SYSTEM task that removes
/// every ACE listed in the helper's store (`boot-cleanup`), and the event-log source. `--remove` undoes both.
fn admin_setup(paths: &Paths, rest: &[String]) -> Result<(), String> {
    if rest.iter().any(|a| a == "--remove") {
        let t = run_tool("schtasks", &["/Delete", "/TN", BOOT_TASK, "/F"]);
        let e = run_tool("reg", &["delete", EVENT_SOURCE_KEY, "/f"]);
        println!("boot task: {}", t.map_or_else(|e| e, |_| "removed".into()));
        println!(
            "event-log source: {}",
            e.map_or_else(|e| e, |_| "removed".into())
        );
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir =
        std::fs::canonicalize(&paths.dir).map_err(|e| format!("{}: {e}", paths.dir.display()))?;
    let action = format!(
        "\"{}\" boot-cleanup --dir \"{}\"",
        plain_path(&exe),
        plain_path(&dir)
    );
    run_tool(
        "schtasks",
        &[
            "/Create", "/TN", BOOT_TASK, "/SC", "ONSTART", "/RU", "SYSTEM", "/RL", "HIGHEST", "/F",
            "/TR", &action,
        ],
    )
    .map_err(|e| format!("registering the boot task (needs an elevated shell): {e}"))?;
    println!("registered the boot task `{BOOT_TASK}` (SYSTEM, at startup)");
    run_tool(
        "reg",
        &[
            "add",
            EVENT_SOURCE_KEY,
            "/v",
            "EventMessageFile",
            "/t",
            "REG_EXPAND_SZ",
            "/d",
            r"%SystemRoot%\System32\EventCreate.exe",
            "/f",
        ],
    )
    .map_err(|e| format!("registering the event-log source: {e}"))?;
    println!("registered the event-log source `ClaudeForge Grant Helper`");
    Ok(())
}

/// What the at-startup SYSTEM task runs: remove the forge account's ACEs of every grant that still holds access
/// in the helper's store. Its only input is that store (the self-check keeps forge away from it); it changes
/// nothing in the store, the helper reconciles at the next logon.
fn boot_cleanup(paths: &Paths) -> Result<(), String> {
    let cfg = Config::load(&paths.config()).map_err(|e| e.to_string())?;
    let sec = WinSecurity::new(&cfg.grantee_sid).map_err(|e| e.to_string())?;
    let store = Store::open(paths.store())?;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let audit = FileAudit::new(paths.audit(), clock);
    let mut n = 0;
    for g in store.active() {
        let result = match forge_grant_helper::tree::remove(&sec, &g.path, &cfg.grantee_sid) {
            Ok(rep) => rep.summary(),
            Err(e) => format!("failed: {e}"),
        };
        audit.record(
            "boot_cleanup",
            json!({"grant": g.id, "path": g.path, "result": result}),
        );
        n += 1;
    }
    println!("boot cleanup: {n} grant(s) processed");
    Ok(())
}

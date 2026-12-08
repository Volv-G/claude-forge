//! The Windows application: command line, wiring and the helper's threads.

use forge_grant_helper::audit::{Audit, FileAudit};
use forge_grant_helper::clock::{Clock, SystemClock};
use forge_grant_helper::config::{Config, Paths};
use forge_grant_helper::engine::{Deps, Helper};
use forge_grant_helper::link::{ForgeLink, HttpLink, SwitchLink};
use forge_grant_helper::security::Security;
use forge_grant_helper::selfcheck::{self, Targets};
use forge_grant_helper::store::Store;
use forge_grant_helper::win::dpapi::Dpapi;
use forge_grant_helper::win::security::WinSecurity;
use forge_grant_helper::win::selfcheck::WinSelfCheck;
use forge_grant_helper::win::tray::{self, WinUi};
use forge_grant_helper::win::{dialog, known, registry, wide};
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
    dir: Option<PathBuf>,
    rest: Vec<String>,
}

fn parse() -> Args {
    let mut it = std::env::args().skip(1);
    let mut cmd = None;
    let mut dir = None;
    let mut rest = vec![];
    while let Some(a) = it.next() {
        if a == "--dir" {
            dir = it.next().map(PathBuf::from);
        } else if cmd.is_none() && !a.starts_with("--") {
            cmd = Some(a);
        } else {
            rest.push(a);
        }
    }
    Args {
        cmd: cmd.unwrap_or_else(|| "run".into()),
        dir,
        rest,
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
    let r = match a.cmd.as_str() {
        "run" => run(&paths),
        "init" => init(&paths, &a.rest),
        "pair" => pair(&paths, &a.rest),
        "selfcheck" => self_check(&paths),
        "legacy-scan" => legacy_scan(&paths, &a.rest),
        "uninstall" => uninstall(&paths),
        "admin-setup" => admin_setup(&paths, &a.rest),
        "boot-cleanup" => boot_cleanup(&paths),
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

fn init(paths: &Paths, rest: &[String]) -> Result<(), String> {
    let url = flag(rest, "--forge-url").ok_or("--forge-url is required")?;
    let sid = flag(rest, "--grantee-sid").ok_or("--grantee-sid is required")?;
    let mut cfg = match Config::load(&paths.config()) {
        Ok(c) => c,
        Err(_) => Config::new(&url, &sid),
    };
    cfg.forge_url = url;
    cfg.grantee_sid = sid;
    let dirs = flags(rest, "--forge-dir");
    if !dirs.is_empty() {
        cfg.forge_dirs = dirs;
    }
    if let Some(p) = flag(rest, "--forge-profile") {
        cfg.forge_profile = Some(p);
    }
    if let Some(c) = flag(rest, "--commit") {
        cfg.installed_commit = Some(c);
    }
    let cfg = cfg.normalized().map_err(|e| e.to_string())?;
    cfg.save(&paths.config()).map_err(|e| e.to_string())?;
    println!("config written to {}", paths.config().display());
    Ok(())
}

fn pair(paths: &Paths, rest: &[String]) -> Result<(), String> {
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
    cfg.set_pairing_key(&key, &Dpapi)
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
    if !single_instance() {
        return Err("the grant helper is already running".into());
    }
    let cfg = Config::load(&paths.config()).map_err(|e| e.to_string())?;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let audit = Arc::new(FileAudit::new(paths.audit(), clock.clone()));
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

    let paired = cfg.pairing_key(&Dpapi);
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
    if paired.is_err() {
        audit.record("not_paired", json!({}));
    }
    helper.start();

    let stop = Arc::new(AtomicBool::new(false));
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

    // Pairing again from the tray replaces the key without a restart.
    let pair_paths = paths.clone();
    let pair_link = link.clone();
    let pair_clock = clock.clone();
    let pair_cfg = cfg.clone();
    let pair: Box<dyn Fn(String) -> Result<(), String> + Send + Sync> = Box::new(move |text| {
        let key = forge_grants::channel::parse_key(&text).map_err(|e| e.to_string())?;
        let mut c = Config::load(&pair_paths.config()).map_err(|e| e.to_string())?;
        c.set_pairing_key(&key, &Dpapi).map_err(|e| e.to_string())?;
        c.save(&pair_paths.config()).map_err(|e| e.to_string())?;
        pair_link.set(Arc::new(HttpLink::new(
            &pair_cfg.forge_url,
            &key,
            pair_clock.clone(),
        )));
        Ok(())
    });
    let r = tray::run(helper.clone(), ui, stop.clone(), paths.audit(), pair);
    // Leaving the loop for any reason: nothing the helper manages may outlive it.
    stop.store(true, Ordering::SeqCst);
    helper.shutdown("helper_exit");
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
        fn reauth(&self, _: &forge_grant_helper::dialog::Prompt) -> bool {
            false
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
    let key = cfg.pairing_key(&Dpapi).unwrap_or([0u8; 32]);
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
    registry::delete_value(registry::RUN_KEY, registry::RUN_VALUE);
    if left == 0 {
        let _ = std::fs::remove_file(paths.config());
        let _ = std::fs::remove_file(paths.store());
        println!(
            "revoked everything; removed the Run entry, the config and the store (the audit stays)"
        );
    } else {
        println!(
            "revoked all access; {left} cleanup(s) still need you (admin commands are in the audit); config and store kept"
        );
    }
    Ok(())
}

/// Old permanent ACEs of the forge account (T24): list them, remove them after confirmation where the user may.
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

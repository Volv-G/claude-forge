//! Real Win32 ACL changes on a temporary folder (the proof of the calls the fake backend only simulates). Ignored by
//! default and opt-in:
//!
//! - `FORGE_GRANT_WIN_TESTS=1 cargo test -p forge-grant-helper --test it win_acl -- --ignored` (no administrator
//!   rights; the grantee is the well-known `NETWORK SERVICE` SID, so no account is created);
//! - the ownership cases additionally need an **elevated** shell and `FORGE_GRANT_ADMIN_TESTS=1`, because only an
//!   elevated process can create objects owned by another SID (`SeRestorePrivilege`).
//!
//! Every test works in its own new folder under the temp directory and deletes only that folder. The spike tests print
//! their observation (`--nocapture`) and are the source of the "As built" notes in the design (S1, S7).

use forge_grant_helper::cleanup::{self, CleanupUi};
use forge_grant_helper::security::Desired;
use forge_grant_helper::security::{Kind, Security, Target};
use forge_grant_helper::selfcheck::SelfCheckSource;
use forge_grant_helper::tree;
use forge_grant_helper::win::security::WinSecurity;
use forge_grant_helper::win::selfcheck::WinSelfCheck;
use std::path::{Path, PathBuf};

const GRANTEE: &str = "S-1-5-20";
const OWNER_RIGHTS: &str = "S-1-3-4";

fn enabled() -> bool {
    std::env::var("FORGE_GRANT_WIN_TESTS").is_ok_and(|v| v == "1")
}

fn admin_enabled() -> bool {
    std::env::var("FORGE_GRANT_ADMIN_TESTS").is_ok_and(|v| v == "1")
}

/// A new folder of our own under the temp directory, removed on drop (only this folder).
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let p = std::env::temp_dir().join(format!(
            "forge-grant-helper-win-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&p).unwrap();
        Scratch(p)
    }

    fn path(&self, rel: &str) -> String {
        self.0.join(rel).to_string_lossy().to_string()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Junctions first (remove_dir_all would follow nothing, but be explicit), then the folder we made.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn sec() -> WinSecurity {
    WinSecurity::new(GRANTEE).unwrap()
}

fn sids(path: &str) -> Vec<(String, u32)> {
    WinSelfCheck
        .acl(Path::new(path))
        .unwrap()
        .aces
        .into_iter()
        .filter(|a| a.allow)
        .map(|a| (a.sid, a.mask))
        .collect()
}

fn has(path: &str, sid: &str) -> bool {
    sids(path).iter().any(|(s, _)| s == sid)
}

fn junction(link: &str, target: &str) {
    let st = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J", link, target])
        .output()
        .unwrap();
    assert!(
        st.status.success(),
        "mklink: {}",
        String::from_utf8_lossy(&st.stdout)
    );
}

#[test]
#[ignore = "real ACL changes: FORGE_GRANT_WIN_TESTS=1"]
fn read_grant_applies_and_revokes_real_aces_down_the_tree() {
    if !enabled() {
        return;
    }
    let s = Scratch::new("read");
    std::fs::create_dir_all(s.path("a\\sub")).unwrap();
    std::fs::write(s.path("a\\f.txt"), "x").unwrap();
    std::fs::write(s.path("a\\sub\\g.txt"), "y").unwrap();
    let w = sec();
    let r = w.resolve(&s.path("a")).unwrap();
    assert!(r.is_dir);
    assert!(!w.explicit_grantee_ace(&r.canonical, GRANTEE).unwrap());

    let rep = tree::apply(&w, &r.canonical, &r.id, GRANTEE, Desired { write: false }).unwrap();
    assert_eq!(rep.error_count, 0, "{rep:?}");
    for p in ["a", "a\\f.txt", "a\\sub", "a\\sub\\g.txt"] {
        assert!(has(&s.path(p), GRANTEE), "{p}");
        assert!(
            !has(&s.path(p), OWNER_RIGHTS),
            "read has no OWNER RIGHTS ACE: {p}"
        );
    }
    assert!(w.explicit_grantee_ace(&r.canonical, GRANTEE).unwrap());
    // Idempotent: a second apply leaves the same ACEs.
    let before = sids(&s.path("a"));
    tree::apply(&w, &r.canonical, &r.id, GRANTEE, Desired { write: false }).unwrap();
    assert_eq!(sids(&s.path("a")), before);

    tree::remove(&w, &r.canonical, GRANTEE).unwrap();
    for p in ["a", "a\\f.txt", "a\\sub", "a\\sub\\g.txt"] {
        assert!(!has(&s.path(p), GRANTEE), "{p}");
    }
}

#[test]
#[ignore = "real ACL changes: FORGE_GRANT_WIN_TESTS=1"]
fn write_grant_has_modify_without_write_dac_and_owner_rights_only_while_it_lasts() {
    if !enabled() {
        return;
    }
    let s = Scratch::new("write");
    std::fs::create_dir_all(s.path("w")).unwrap();
    let w = sec();
    let r = w.resolve(&s.path("w")).unwrap();
    tree::apply(&w, &r.canonical, &r.id, GRANTEE, Desired { write: true }).unwrap();
    let aces = sids(&r.canonical);
    let modify = aces.iter().find(|(sid, _)| sid == GRANTEE).unwrap().1;
    assert_eq!(modify & 0x0004_0000, 0, "no WRITE_DAC");
    assert_eq!(modify & 0x0008_0000, 0, "no WRITE_OWNER");
    assert_ne!(modify & 0x0001_0000, 0, "delete is included (choice 5)");
    assert!(has(&r.canonical, OWNER_RIGHTS));
    // Downgrade to read: the OWNER RIGHTS ACE goes.
    tree::apply(&w, &r.canonical, &r.id, GRANTEE, Desired { write: false }).unwrap();
    assert!(has(&r.canonical, GRANTEE) && !has(&r.canonical, OWNER_RIGHTS));
    tree::remove(&w, &r.canonical, GRANTEE).unwrap();
    assert!(!has(&r.canonical, GRANTEE) && !has(&r.canonical, OWNER_RIGHTS));
}

#[test]
#[ignore = "real ACL changes: FORGE_GRANT_WIN_TESTS=1"]
fn a_junction_inside_the_granted_folder_leaves_the_sentinel_acl_unchanged() {
    if !enabled() {
        return;
    }
    let s = Scratch::new("junction");
    std::fs::create_dir_all(s.path("granted")).unwrap();
    std::fs::create_dir_all(s.path("sentinel\\inner")).unwrap();
    std::fs::write(s.path("sentinel\\inner\\secret.txt"), "s").unwrap();
    junction(&s.path("granted\\link"), &s.path("sentinel"));
    let snapshot = || {
        ["sentinel", "sentinel\\inner", "sentinel\\inner\\secret.txt"]
            .map(|p| sids(&s.path(p)))
            .to_vec()
    };
    let before = snapshot();
    let w = sec();
    let r = w.resolve(&s.path("granted")).unwrap();
    let rep = tree::apply(&w, &r.canonical, &r.id, GRANTEE, Desired { write: true }).unwrap();
    assert_eq!(rep.reparse_skipped, 1, "{rep:?}");
    assert_eq!(
        snapshot(),
        before,
        "granting must leave the sentinel byte for byte unchanged"
    );
    tree::remove(&w, &r.canonical, GRANTEE).unwrap();
    assert_eq!(snapshot(), before);
}

#[test]
#[ignore = "real ACL changes: FORGE_GRANT_WIN_TESTS=1"]
fn a_requested_path_through_a_junction_resolves_to_its_target() {
    if !enabled() {
        return;
    }
    let s = Scratch::new("resolve");
    std::fs::create_dir_all(s.path("real")).unwrap();
    junction(&s.path("shortcut"), &s.path("real"));
    let r = sec().resolve(&s.path("shortcut")).unwrap();
    assert!(
        r.canonical.to_lowercase().ends_with("\\real"),
        "{}",
        r.canonical
    );
    // The ACL is set through a handle whose identity must match the one checked.
    let w = sec();
    let wrong = w.set_grantee(
        &s.path("real"),
        GRANTEE,
        Some(Desired { write: false }),
        Target::Root {
            id: "00000000:0000000000000000",
        },
    );
    assert!(
        wrong.is_err(),
        "a different object than the one checked is refused"
    );
}

#[test]
#[ignore = "real ACL changes: FORGE_GRANT_WIN_TESTS=1"]
fn protected_children_stay_closed() {
    if !enabled() {
        return;
    }
    let s = Scratch::new("protected");
    std::fs::create_dir_all(s.path("top\\closed")).unwrap();
    let st = std::process::Command::new("icacls")
        .args([&s.path("top\\closed"), "/inheritance:d"])
        .output()
        .unwrap();
    assert!(st.status.success());
    let w = sec();
    let r = w.resolve(&s.path("top")).unwrap();
    let rep = tree::apply(&w, &r.canonical, &r.id, GRANTEE, Desired { write: false }).unwrap();
    assert_eq!(rep.protected_skipped, 1);
    assert!(has(&r.canonical, GRANTEE) && !has(&s.path("top\\closed"), GRANTEE));
}

/// Spike S1: does system propagation (`SetNamedSecurityInfoW`, what `icacls /grant ... /t` and the inheritance
/// engine use) cross a junction inside the tree? Prints the observation; the helper doesn't rely on propagation
/// either way (its own walker never crosses).
#[test]
#[ignore = "spike S1: FORGE_GRANT_WIN_TESTS=1, prints the observation"]
fn spike_s1_does_system_propagation_cross_a_junction() {
    if !enabled() {
        return;
    }
    let s = Scratch::new("s1");
    std::fs::create_dir_all(s.path("tree")).unwrap();
    std::fs::create_dir_all(s.path("outside")).unwrap();
    std::fs::write(s.path("outside\\f.txt"), "x").unwrap();
    junction(&s.path("tree\\link"), &s.path("outside"));
    let out = std::process::Command::new("icacls")
        .args([&s.path("tree"), "/grant", "*S-1-5-20:(OI)(CI)R"])
        .output()
        .unwrap();
    println!("icacls: {}", String::from_utf8_lossy(&out.stdout));
    let crossed = has(&s.path("outside"), GRANTEE) || has(&s.path("outside\\f.txt"), GRANTEE);
    println!("S1 RESULT: system propagation crossed the junction = {crossed}");
}

/// Spike S7: does the `OWNER RIGHTS` ACE survive `robocopy /COPYALL`, and does it disturb the user's own access?
#[test]
#[ignore = "spike S7: FORGE_GRANT_WIN_TESTS=1, prints the observation"]
fn spike_s7_owner_rights_with_robocopy_and_the_users_own_access() {
    if !enabled() {
        return;
    }
    let s = Scratch::new("s7");
    std::fs::create_dir_all(s.path("src")).unwrap();
    let w = sec();
    let r = w.resolve(&s.path("src")).unwrap();
    tree::apply(&w, &r.canonical, &r.id, GRANTEE, Desired { write: true }).unwrap();
    std::fs::write(s.path("src\\made-by-user.txt"), "x").unwrap();
    // The user still reads and deletes their own file (OWNER RIGHTS must not lock the user out).
    let own_access = std::fs::read_to_string(s.path("src\\made-by-user.txt")).is_ok()
        && std::fs::remove_file(s.path("src\\made-by-user.txt")).is_ok();
    let out = std::process::Command::new("robocopy")
        .args([
            &s.path("src"),
            &s.path("dst"),
            "/COPYALL",
            "/E",
            "/NFL",
            "/NDL",
            "/NJH",
            "/NJS",
        ])
        .output()
        .unwrap();
    println!("robocopy exit {:?}", out.status.code());
    let survived = has(&s.path("dst"), OWNER_RIGHTS);
    println!("S7 RESULT: user keeps own access = {own_access}; OWNER RIGHTS ACE survives robocopy /COPYALL = {survived}");
    tree::remove(&w, &r.canonical, GRANTEE).unwrap();
}

// -- the ownership suite (elevated) ----------------------------------------------------------------------------------

struct Confirm(bool, bool);

impl CleanupUi for Confirm {
    fn confirm_delete(&self, _id: &str, _items: &[String]) -> bool {
        self.0
    }

    fn offer_quarantine(&self, _id: &str, _path: &str) -> bool {
        self.1
    }
}

/// Enable `SeRestorePrivilege` (needs an elevated token).
fn enable_restore_privilege() {
    use windows_sys::Win32::Foundation::{HANDLE, LUID};
    use windows_sys::Win32::Security::{
        AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED,
        TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut token: HANDLE = std::ptr::null_mut();
    unsafe {
        assert_ne!(
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
                &mut token
            ),
            0
        );
        let name: Vec<u16> = "SeRestorePrivilege\0".encode_utf16().collect();
        let mut luid = LUID {
            LowPart: 0,
            HighPart: 0,
        };
        assert_ne!(
            LookupPrivilegeValueW(std::ptr::null(), name.as_ptr(), &mut luid),
            0
        );
        let tp = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        assert_ne!(
            AdjustTokenPrivileges(token, 0, &tp, 0, std::ptr::null_mut(), std::ptr::null_mut()),
            0
        );
        windows_sys::Win32::Foundation::CloseHandle(token);
    }
}

/// Make `path` owned by the grantee. With `lock_user_out`, also give it a protected DACL that admits only the grantee
/// and SYSTEM (what a creator can do at creation time without `WRITE_DAC`).
fn make_owned_by_grantee(path: &str, lock_user_out: bool) {
    enable_restore_privilege();
    let run = |args: &[&str]| {
        let o = std::process::Command::new("icacls")
            .args(args)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "icacls {args:?}: {}",
            String::from_utf8_lossy(&o.stdout)
        );
    };
    run(&[path, "/setowner", "*S-1-5-20"]);
    if lock_user_out {
        run(&[path, "/inheritance:r"]);
        run(&[path, "/grant:r", "*S-1-5-20:(F)", "*S-1-5-18:(F)"]);
    }
}

fn admin_guard() -> bool {
    enabled() && admin_enabled()
}

#[test]
#[ignore = "elevated: FORGE_GRANT_WIN_TESTS=1 FORGE_GRANT_ADMIN_TESTS=1"]
fn ownership_a_file_and_folder_forge_owned_are_handed_to_the_user() {
    if !admin_guard() {
        return;
    }
    let s = Scratch::new("own-a");
    std::fs::create_dir_all(s.path("g\\made-dir")).unwrap();
    std::fs::write(s.path("g\\made.txt"), "x").unwrap();
    make_owned_by_grantee(&s.path("g\\made.txt"), false);
    make_owned_by_grantee(&s.path("g\\made-dir"), false);
    let w = sec();
    let user = w.user_sid();
    let rep = cleanup::run(
        &w,
        &s.path("g"),
        GRANTEE,
        &user,
        "G1",
        Some(&Confirm(false, false)),
    );
    assert!(rep.complete(), "{rep:?}");
    for p in ["g\\made.txt", "g\\made-dir"] {
        let info = w.inspect(&s.path(p)).unwrap();
        assert_eq!(info.owner, user, "{p} is the user's now");
        assert!(!info.grantee_ace && !info.dacl_protected, "{p}");
    }
}

#[test]
#[ignore = "elevated: FORGE_GRANT_WIN_TESTS=1 FORGE_GRANT_ADMIN_TESTS=1"]
fn ownership_locked_out_file_and_empty_folder_are_deleted_after_confirmation() {
    if !admin_guard() {
        return;
    }
    let s = Scratch::new("own-b");
    std::fs::create_dir_all(s.path("g\\empty")).unwrap();
    std::fs::write(s.path("g\\hidden.bin"), "x").unwrap();
    make_owned_by_grantee(&s.path("g\\hidden.bin"), true);
    make_owned_by_grantee(&s.path("g\\empty"), true);
    let w = sec();
    let rep = cleanup::run(
        &w,
        &s.path("g"),
        GRANTEE,
        &w.user_sid(),
        "G1",
        Some(&Confirm(true, false)),
    );
    assert!(rep.complete(), "{rep:?}");
    assert!(
        !Path::new(&s.path("g\\hidden.bin")).exists() && !Path::new(&s.path("g\\empty")).exists()
    );
}

#[test]
#[ignore = "elevated: FORGE_GRANT_WIN_TESTS=1 FORGE_GRANT_ADMIN_TESTS=1"]
fn ownership_non_empty_locked_folder_is_reported_and_can_be_quarantined() {
    if !admin_guard() {
        return;
    }
    let s = Scratch::new("own-ce");
    std::fs::create_dir_all(s.path("g\\locked")).unwrap();
    std::fs::write(s.path("g\\locked\\inner.txt"), "x").unwrap();
    make_owned_by_grantee(&s.path("g\\locked\\inner.txt"), false);
    make_owned_by_grantee(&s.path("g\\locked"), true);
    let w = sec();
    // (c) reported with the admin commands, nothing else changes
    let rep = cleanup::run(
        &w,
        &s.path("g"),
        GRANTEE,
        &w.user_sid(),
        "G1",
        Some(&Confirm(true, false)),
    );
    assert_eq!(rep.incomplete.len(), 1, "{rep:?}");
    assert!(rep.incomplete[0].commands[0].starts_with("takeown /f"));
    assert!(Path::new(&s.path("g\\locked")).exists());
    // (e) renamed into quarantine through the parent's FILE_DELETE_CHILD right
    let rep = cleanup::run(
        &w,
        &s.path("g"),
        GRANTEE,
        &w.user_sid(),
        "G1",
        Some(&Confirm(true, true)),
    );
    assert!(rep.incomplete[0].quarantined, "{rep:?}");
    assert!(Path::new(&s.path("g\\locked.forge-quarantine-G1")).exists());
    assert!(!Path::new(&s.path("g\\locked")).exists());
}

#[test]
#[ignore = "elevated: FORGE_GRANT_WIN_TESTS=1 FORGE_GRANT_ADMIN_TESTS=1"]
fn ownership_a_junction_forge_created_is_deleted_and_its_target_is_untouched() {
    if !admin_guard() {
        return;
    }
    let s = Scratch::new("own-d");
    std::fs::create_dir_all(s.path("g")).unwrap();
    std::fs::create_dir_all(s.path("target")).unwrap();
    std::fs::write(s.path("target\\keep.txt"), "k").unwrap();
    junction(&s.path("g\\link"), &s.path("target"));
    make_owned_by_grantee(&s.path("g\\link"), false);
    let before = sids(&s.path("target\\keep.txt"));
    let w = sec();
    let rep = cleanup::run(
        &w,
        &s.path("g"),
        GRANTEE,
        &w.user_sid(),
        "G1",
        Some(&Confirm(false, false)),
    );
    assert_eq!(rep.reparse_deleted, 1, "{rep:?}");
    assert!(!Path::new(&s.path("g\\link")).exists());
    assert!(Path::new(&s.path("target\\keep.txt")).exists());
    assert_eq!(sids(&s.path("target\\keep.txt")), before);
    let _ = Kind::File;
}

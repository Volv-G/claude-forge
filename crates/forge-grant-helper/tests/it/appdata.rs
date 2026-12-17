//! AppData exceptions (docs/design/appdata-exceptions.md): the shared case table through the helper's inspection,
//! the exception steps, the allow-list, links and hard links, the re-check at apply time.

use crate::common::*;
use forge_grant_helper::appdata_allow::{self, AllowList, FileAllowList, MemAllowList};
use forge_grant_helper::dialog::AppDataChoice;
use forge_grant_helper::engine::Considered;
use forge_grant_helper::fake::FakeSecurity;
use forge_grant_helper::inspect::{inspect_request, reference};
use forge_grant_helper::security::{Desired, Kind, Security};
use forge_grant_helper::store::State;
use forge_grant_helper::tree::{self, ApplyOpts};
use forge_grants::WinPath;

const TOOL: &str = "C:\\Users\\alice\\AppData\\Local\\ExampleToolchain";

fn tool(sec: &FakeSecurity) {
    sec.add_dir(TOOL);
    sec.add_dir(&format!("{TOOL}\\jdk"));
    sec.add_file(&format!("{TOOL}\\jdk\\release"));
}

/// The same table `forge-grants` runs, through the helper's inspection on a fake file system.
#[test]
fn the_shared_case_table_agrees() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../forge-grants/tests/fixtures/appdata_cases.json"
    ))
    .unwrap();
    let rows: Vec<serde_json::Value> = serde_json::from_str(&text).unwrap();
    for row in rows {
        let path = row["path"].as_str().unwrap();
        let mode = if row["mode"] == "write" {
            "fs_write"
        } else {
            "fs_read"
        };
        let sec = FakeSecurity::new(USER);
        if WinPath::parse(path).is_ok() {
            sec.add_dir(row["dir"].as_str().unwrap_or(path));
        }
        let base = sec.reference_base().unwrap();
        let mut refs = reference(&config(), &base);
        let allow: Vec<String> = row["allow"]
            .as_array()
            .map(|a| a.iter().map(|s| s.as_str().unwrap().to_string()).collect())
            .unwrap_or_default();
        refs.appdata_allow = forge_grants::appdata::allow_list(&allow, &base.user).0;
        let got = match inspect_request(&sec, &refs, &request("G1", mode, path)) {
            Err(_) => "forbidden",
            Ok(i) if i.risk() == forge_grants::Risk::Forbidden => "forbidden",
            Ok(i) => match i.class.appdata {
                Some(m) if m.allow_listed => "exception_listed",
                Some(_) => "exception",
                None => "outside",
            },
        };
        assert_eq!(got, row["helper"].as_str().unwrap(), "{path} {mode}");
    }
}

#[test]
fn an_exception_needs_the_extra_step_and_once_leaves_the_list_alone() {
    let r = rig();
    tool(&r.sec);
    r.ui.push(approve(3600));
    r.ui.appdata_choices
        .lock()
        .unwrap()
        .push_back(AppDataChoice::Once);
    let res = r.helper.consider(&request("G1", "fs_read", TOOL), false);
    assert_eq!(res, Considered::Approved("G1".into()));
    assert_eq!(*r.ui.appdata_calls.lock().unwrap(), 1);
    let prompt = r.ui.prompts.lock().unwrap()[0].clone();
    assert!(prompt.title.contains("AppData exception"));
    assert!(prompt
        .warnings
        .iter()
        .any(|w| w.contains("inside your AppData")));
    assert!(prompt.warnings.iter().any(|w| w.contains(TOOL)));
    assert!(r.helper.grant("G1").unwrap().appdata);
    assert!(r.allow.load().unwrap().is_empty());
    assert!(r.forge.count("G1", "applied") == 1);
}

#[test]
fn cancelling_the_exception_step_leaves_the_request_pending() {
    let r = rig();
    tool(&r.sec);
    r.ui.push(approve(3600));
    let res = r.helper.consider(&request("G1", "fs_read", TOOL), false);
    assert_eq!(res, Considered::Later);
    assert!(r.helper.grant("G1").is_none());
    assert!(r.sec.with_ace(GRANTEE).is_empty());
    assert!(r
        .audit
        .records()
        .iter()
        .any(|x| x["decision"] == "appdata_cancelled"));
    assert_eq!(r.helper.waiting(), 1);
}

#[test]
fn remember_puts_the_canonical_folder_on_the_list_and_skips_the_step_next_time() {
    let r = rig();
    tool(&r.sec);
    r.ui.push(approve(3600));
    r.ui.appdata_choices
        .lock()
        .unwrap()
        .push_back(AppDataChoice::Remember);
    r.helper.consider(&request("G1", "fs_read", TOOL), false);
    assert_eq!(r.allow.load().unwrap(), vec![TOOL.to_string()]);
    assert!(r.audit.count("appdata_allow_add") == 1);
    r.ui.push(approve(3600));
    let res = r.helper.consider(&request("G2", "fs_read", TOOL), false);
    assert_eq!(res, Considered::Approved("G2".into()));
    assert_eq!(*r.ui.appdata_calls.lock().unwrap(), 1, "no second step");
}

#[test]
fn a_change_of_the_list_counts_from_the_next_request_without_a_restart() {
    let r = rig();
    tool(&r.sec);
    r.allow.add(&WinPath::parse(TOOL).unwrap()).unwrap();
    r.ui.push(approve(3600));
    r.helper.consider(&request("G1", "fs_read", TOOL), false);
    assert_eq!(*r.ui.appdata_calls.lock().unwrap(), 0, "listed: no step");
    // Another process removes the entry; the helper's reference cache is still warm.
    r.allow.entries.lock().unwrap().clear();
    r.ui.push(approve(3600));
    let res = r.helper.consider(&request("G2", "fs_read", TOOL), false);
    assert_eq!(
        res,
        Considered::Later,
        "the step is back and nobody answered it"
    );
    assert_eq!(*r.ui.appdata_calls.lock().unwrap(), 1);
    // ... and an add from outside skips it again.
    r.allow.add(&WinPath::parse(TOOL).unwrap()).unwrap();
    r.ui.push(approve(3600));
    let res = r.helper.consider(&request("G3", "fs_read", TOOL), false);
    assert_eq!(res, Considered::Approved("G3".into()));
}

#[test]
fn an_unreadable_list_counts_as_empty_and_invalid_entries_are_audited() {
    let r = rig();
    tool(&r.sec);
    *r.allow.broken.lock().unwrap() = true;
    r.ui.push(approve(3600));
    r.helper.consider(&request("G1", "fs_read", TOOL), false);
    assert_eq!(*r.ui.appdata_calls.lock().unwrap(), 1);
    assert_eq!(r.audit.count("appdata_allow_error"), 1);
    *r.allow.broken.lock().unwrap() = false;
    r.allow
        .entries
        .lock()
        .unwrap()
        .push("C:\\Users\\alice\\AppData\\Local".into());
    r.ui.push(approve(3600));
    r.helper.consider(&request("G2", "fs_read", TOOL), false);
    assert_eq!(r.audit.count("appdata_allow_invalid"), 1);
}

#[test]
fn writing_asks_a_second_question_and_cancel_leaves_the_request_pending() {
    let r = rig();
    tool(&r.sec);
    r.allow.add(&WinPath::parse(TOOL).unwrap()).unwrap();
    r.ui.push(approve(3600));
    let res = r.helper.consider(&request("G1", "fs_write", TOOL), false);
    assert_eq!(res, Considered::Later);
    assert_eq!(*r.ui.appdata_write_calls.lock().unwrap(), 1);
    assert_eq!(
        *r.ui.reauth_calls.lock().unwrap(),
        0,
        "the confirmation comes first"
    );
    *r.ui.appdata_write_ok.lock().unwrap() = true;
    r.ui.push(approve(3600));
    let res = r.helper.consider(&request("G2", "fs_write", TOOL), false);
    assert_eq!(res, Considered::Approved("G2".into()));
    let g = r.helper.grant("G2").unwrap();
    assert_eq!(g.risk, forge_grants::Risk::Dangerous);
    assert!(g.reauthenticated);
    assert!(g.duration_s <= 3600);
}

#[test]
fn a_write_to_a_code_autorun_folder_is_refused_without_a_dialog() {
    let r = rig();
    let p = "C:\\Users\\alice\\AppData\\Roaming\\Microsoft\\Windows\\Start Menu\\Programs\\Startup";
    r.sec.add_dir(p);
    let res = r.helper.consider(&request("G1", "fs_write", p), false);
    assert!(matches!(res, Considered::AutoDenied(_)));
    assert_eq!(r.ui.dialogs(), 0);
}

#[test]
fn a_junction_into_a_secret_folder_is_refused_after_resolution() {
    let r = rig();
    let secret = "C:\\Users\\alice\\AppData\\Roaming\\Microsoft\\Credentials";
    r.sec.add_dir(secret);
    r.sec.add_junction("C:\\work\\jdk", secret);
    let res = r
        .helper
        .consider(&request("G1", "fs_read", "C:\\work\\jdk"), false);
    assert!(matches!(res, Considered::AutoDenied(_)), "{res:?}");
    // A junction with an allowed-looking name that points out of the allowed area.
    r.sec.add_junction(TOOL, secret);
    let res = r.helper.consider(&request("G2", "fs_read", TOOL), false);
    assert!(matches!(res, Considered::AutoDenied(_)), "{res:?}");
    assert_eq!(r.ui.dialogs(), 0);
}

#[test]
fn a_file_with_several_hard_links_is_refused_inside_and_outside_appdata() {
    let r = rig();
    tool(&r.sec);
    let f = format!("{TOOL}\\x.dat");
    r.sec.add_file(&f);
    r.sec.edit(&f, |n| n.hard_links = 2);
    r.sec.add_file("C:\\work\\cookies");
    r.sec.edit("C:\\work\\cookies", |n| n.hard_links = 3);
    for (i, p) in [f.as_str(), "C:\\work\\cookies"].iter().enumerate() {
        let res = r
            .helper
            .consider(&request(&format!("G{i}"), "fs_read", p), false);
        match res {
            Considered::AutoDenied(why) => assert!(why.contains("hard links"), "{why}"),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(r.ui.dialogs(), 0);
}

#[test]
fn links_inside_the_folder_are_counted_shown_and_never_followed() {
    let r = rig();
    tool(&r.sec);
    let chrome = "C:\\Users\\alice\\AppData\\Local\\Google\\Chrome";
    r.sec.add_dir(chrome);
    r.sec.add_file(&format!("{chrome}\\Cookies"));
    r.sec.add_junction(&format!("{TOOL}\\link"), chrome);
    r.ui.push(approve(3600));
    r.ui.appdata_choices
        .lock()
        .unwrap()
        .push_back(AppDataChoice::Once);
    let res = r.helper.consider(&request("G1", "fs_read", TOOL), false);
    assert_eq!(res, Considered::Approved("G1".into()));
    let prompt = r.ui.prompts.lock().unwrap()[0].clone();
    assert!(prompt
        .warnings
        .iter()
        .any(|w| w.contains("1 links inside are not followed")));
    for p in r.sec.with_ace(GRANTEE) {
        assert!(
            !p.to_lowercase().contains("chrome") && !p.ends_with("link"),
            "{p}"
        );
    }
}

#[test]
fn hard_linked_files_inside_get_no_ace_for_an_appdata_grant() {
    let sec = FakeSecurity::new(USER);
    tool(&sec);
    sec.add_file(&format!("{TOOL}\\plain.txt"));
    sec.add_file(&format!("{TOOL}\\shared.txt"));
    sec.edit(&format!("{TOOL}\\shared.txt"), |n| n.hard_links = 2);
    let root = sec.resolve(TOOL).unwrap();
    let rep = tree::apply_with(
        &sec,
        TOOL,
        &root.id,
        GRANTEE,
        Desired { write: false },
        ApplyOpts {
            skip_hard_linked: true,
        },
    )
    .unwrap();
    assert_eq!(rep.linked_skipped, 1);
    assert!(rep
        .summary()
        .contains("1 files with several hard links left alone"));
    let with = sec.with_ace(GRANTEE);
    assert!(with.iter().any(|p| p.ends_with("plain.txt")));
    assert!(!with.iter().any(|p| p.ends_with("shared.txt")));
}

#[test]
fn the_apply_re_check_stops_a_folder_swapped_for_a_junction_to_a_secret() {
    let r = rig();
    tool(&r.sec);
    r.allow.add(&WinPath::parse(TOOL).unwrap()).unwrap();
    // Forge is unreachable when the user decides: the grant waits as `Decided`.
    *r.forge.report_down.lock().unwrap() = true;
    r.ui.push(approve(3600));
    r.helper.consider(&request("G1", "fs_read", TOOL), false);
    assert_eq!(r.helper.grant("G1").unwrap().state, State::Decided);
    // The folder is replaced by a junction into a secret folder before the grant is applied.
    let secret = "C:\\Users\\alice\\AppData\\Roaming\\Microsoft\\Credentials";
    r.sec.add_dir(secret);
    r.sec.edit(TOOL, |n| {
        n.kind = Kind::Reparse;
        n.target = Some(secret.to_string());
    });
    *r.forge.report_down.lock().unwrap() = false;
    r.helper.retry_decided();
    assert_eq!(r.helper.grant("G1").unwrap().state, State::Done);
    assert!(r.sec.with_ace(GRANTEE).is_empty());
    assert_eq!(r.audit.count("appdata_recheck_failed"), 1);
    assert_eq!(r.forge.count("G1", "failed"), 1);
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!(
        "forge-grant-helper-allow-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn the_cli_logic_validates_resolves_and_removes_case_insensitively() {
    let sec = FakeSecurity::new(USER);
    tool(&sec);
    let folders = sec.reference_base().unwrap().user;
    let list = MemAllowList::default();
    // A link resolves to its target.
    sec.add_junction("C:\\work\\tc", TOOL);
    let p = appdata_allow::add_entry(&sec, &list, &folders, "C:\\work\\tc").unwrap();
    assert_eq!(p.to_string(), TOOL);
    // Not a folder, not AppData, a broad root, a secret folder.
    assert!(
        appdata_allow::add_entry(&sec, &list, &folders, &format!("{TOOL}\\jdk\\release")).is_err()
    );
    sec.add_dir("C:\\work\\x");
    assert!(appdata_allow::add_entry(&sec, &list, &folders, "C:\\work\\x").is_err());
    sec.add_dir("C:\\Users\\alice\\AppData\\Local");
    assert!(
        appdata_allow::add_entry(&sec, &list, &folders, "C:\\Users\\alice\\AppData\\Local")
            .is_err()
    );
    sec.add_dir("C:\\Users\\alice\\AppData\\Local\\Google\\Chrome");
    assert!(appdata_allow::add_entry(
        &sec,
        &list,
        &folders,
        "C:\\Users\\alice\\AppData\\Local\\Google\\Chrome"
    )
    .is_err());
    assert_eq!(list.load().unwrap().len(), 1);
    let (ok, bad) = appdata_allow::effective(&list, &folders).unwrap();
    assert_eq!((ok.len(), bad.len()), (1, 0));
    assert!(appdata_allow::remove_entry(&sec, &list, &TOOL.to_lowercase()).unwrap());
    assert!(!appdata_allow::remove_entry(&sec, &list, TOOL).unwrap());
    assert!(list.load().unwrap().is_empty());
}

#[test]
fn the_allow_list_file_round_trips_and_an_unparsable_file_is_an_error() {
    let d = temp_dir("file");
    let l = FileAllowList {
        path: d.join("appdata-allow.json"),
    };
    assert!(l.load().unwrap().is_empty(), "a missing file is empty");
    let p = WinPath::parse(TOOL).unwrap();
    l.add(&p).unwrap();
    l.add(&WinPath::parse(&TOOL.to_uppercase()).unwrap())
        .unwrap();
    assert_eq!(l.load().unwrap(), vec![TOOL.to_string()]);
    assert!(l.remove(&p).unwrap());
    assert!(!l.remove(&p).unwrap());
    std::fs::write(&l.path, "{ not json").unwrap();
    assert!(l.load().is_err());
    assert!(l.add(&p).is_err());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_start_re_check_revokes_an_applied_grant_whose_folder_became_a_link_to_a_secret() {
    let r = rig();
    tool(&r.sec);
    r.allow.add(&WinPath::parse(TOOL).unwrap()).unwrap();
    r.ui.push(approve(3600));
    let res = r.helper.consider(&request("G1", "fs_read", TOOL), false);
    assert_eq!(res, Considered::Approved("G1".into()));
    assert_eq!(r.helper.grant("G1").unwrap().state, State::Applied);
    assert!(!r.sec.with_ace(GRANTEE).is_empty());
    // While the helper was off the folder was swapped for a link into a secret folder.
    let secret = r"C:\Users\alice\AppData\Roaming\Microsoft\Credentials";
    r.sec.add_dir(secret);
    r.sec.edit(TOOL, |n| n.target = Some(secret.to_string()));
    r.helper.start();
    assert_eq!(r.helper.grant("G1").unwrap().state, State::Done);
    assert_eq!(r.audit.count("appdata_recheck_failed"), 1);
    assert!(r.sec.with_ace(GRANTEE).is_empty());
}

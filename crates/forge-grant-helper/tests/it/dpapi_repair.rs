//! The DPAPI diagnosis and repair planner (pure), the `repair-dpapi` argument rules and the repair flow with a fake.

use forge_grant_helper::dpapi_repair::*;
use forge_grant_helper::keyerr::{
    DpapiApi, DpapiContext, Elevation, TokenInfo, ERROR_ACCESS_DENIED, NTE_BAD_KEY_STATE,
};
use serde_json::Value;
use std::cell::RefCell;
use std::path::Path;

const USER: &str = "S-1-5-21-1-2-3-1002";
const OTHER: &str = "S-1-5-21-1-2-3-1003";

fn good_sddl() -> String {
    format!("O:{USER}G:{USER}D:AI(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA)(A;OICIID;FA;;;{USER})")
}

fn d(sddl: &str) -> Result<AclDescription, String> {
    parse_sddl(sddl)
}

#[test]
fn the_expected_layout_has_no_findings() {
    assert!(diagnose(Target::SidTree, USER, &d(&good_sddl())).is_empty());
    // Protect itself is owned by SYSTEM: only its ACL is checked.
    let root = format!("O:SYG:SYD:AI(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA)(A;OICIID;FA;;;{USER})");
    assert!(diagnose(Target::ProtectRoot, USER, &d(&root)).is_empty());
}

#[test]
fn sddl_is_parsed() {
    let p = d(&good_sddl()).unwrap();
    assert_eq!(p.owner, USER);
    assert!(!p.protected);
    assert_eq!(p.aces.len(), 3);
    assert_eq!(p.aces[0].sid, SID_SYSTEM);
    assert!(p.aces.iter().all(|a| a.allow && a.full && a.inherited));
    assert!(d("garbage").is_err());
    assert!(d("O:SYG:SYD:PAI(A;;FA;;;SY)").unwrap().protected);
}

#[test]
fn each_kind_of_damage_is_found() {
    let wrong_owner =
        format!("O:BAG:BAD:AI(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA)(A;OICIID;FA;;;{USER})");
    assert_eq!(
        diagnose(Target::SidTree, USER, &d(&wrong_owner)),
        vec![Finding::WrongOwner(SID_ADMINS.into())]
    );

    let blocked =
        format!("O:{USER}G:{USER}D:PAI(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA)(A;OICIID;FA;;;{USER})");
    assert_eq!(
        diagnose(Target::SidTree, USER, &d(&blocked)),
        vec![Finding::InheritanceBlocked]
    );

    let extra = format!("{}(A;OICIID;FA;;;{OTHER})", good_sddl());
    assert_eq!(
        diagnose(Target::SidTree, USER, &d(&extra)),
        vec![Finding::ExtraAce(OTHER.into())]
    );

    let deny = format!("{}(D;OICIID;FA;;;{OTHER})", good_sddl());
    assert!(diagnose(Target::SidTree, USER, &d(&deny)).contains(&Finding::Deny(OTHER.into())));

    let missing = format!("O:{USER}G:{USER}D:AI(A;OICIID;FA;;;SY)(A;OICIID;FA;;;{USER})");
    assert_eq!(
        diagnose(Target::SidTree, USER, &d(&missing)),
        vec![Finding::MissingFull(SID_ADMINS.into())]
    );

    let explicit =
        format!("O:{USER}G:{USER}D:AI(A;OICI;FA;;;SY)(A;OICIID;FA;;;BA)(A;OICIID;FA;;;{USER})");
    assert_eq!(
        diagnose(Target::SidTree, USER, &d(&explicit)),
        vec![Finding::ExplicitAce(SID_SYSTEM.into())]
    );

    let unreadable = diagnose(Target::SidTree, USER, &Err("access denied".into()));
    assert!(matches!(unreadable[..], [Finding::Unreadable(_)]));
}

#[test]
fn a_healthy_tree_gets_no_steps_and_a_broken_one_a_backup_first() {
    let healthy = plan(
        vec![(Target::ProtectRoot, vec![]), (Target::SidTree, vec![])],
        None,
    );
    assert!(healthy.healthy());

    let broken = plan(
        vec![
            (Target::ProtectRoot, vec![]),
            (Target::SidTree, vec![Finding::WrongOwner(OTHER.into())]),
        ],
        Some(SID_SYSTEM),
    );
    assert_eq!(
        broken.steps,
        vec![
            Step::Backup,
            Step::TakeOwnership(Target::SidTree),
            Step::ResetAcls(Target::SidTree),
            Step::SetOwner(Target::SidTree, String::new()),
            Step::Retest,
        ]
    );
    assert!(broken.summary().contains("the owner is"));

    let both = plan(
        vec![
            (Target::ProtectRoot, vec![Finding::InheritanceBlocked]),
            (Target::SidTree, vec![Finding::InheritanceBlocked]),
        ],
        Some("S-1-5-18"),
    );
    assert_eq!(both.steps.first(), Some(&Step::Backup));
    assert_eq!(both.steps.last(), Some(&Step::Retest));
    assert_eq!(
        both.steps
            .iter()
            .filter(|s| matches!(s, Step::TakeOwnership(_)))
            .count(),
        2
    );
}

fn targets() -> Targets {
    Targets::new(Path::new("C:\\Users\\alice"), USER)
}

#[test]
fn the_owner_is_given_back_to_the_user_and_the_commands_stay_inside_the_key_folder() {
    let t = targets();
    assert_eq!(
        t.sid_dir,
        Path::new("C:\\Users\\alice\\AppData\\Roaming\\Microsoft\\Protect").join(USER)
    );
    let steps = plan(
        vec![
            (Target::ProtectRoot, vec![Finding::InheritanceBlocked]),
            (Target::SidTree, vec![Finding::InheritanceBlocked]),
        ],
        Some(SID_SYSTEM),
    )
    .steps;
    let mut all = vec![];
    for s in &steps {
        all.extend(commands(s, &t, USER));
    }
    assert!(all_allowed(&all, &t));
    let set_owner: Vec<_> = all
        .iter()
        .filter(|c| c.args.iter().any(|a| a == "/setowner"))
        .collect();
    assert!(
        set_owner[0].args.contains(&"*S-1-5-18".to_string()),
        "Protect goes back to its previous owner"
    );
    assert!(
        set_owner[1].args.contains(&format!("*{USER}")),
        "the SID folder goes back to the user"
    );
    // The recursion is for the SID tree only; Protect itself is changed alone.
    for c in &all {
        if c.paths.iter().any(|p| *p == t.protect) {
            assert!(
                !c.args.iter().any(|a| a == "/t" || a == "/r"),
                "{:?}",
                c.args
            );
        }
    }
    // Every program is one of the two Windows tools, never a shell.
    assert!(all
        .iter()
        .all(|c| c.program == "icacls" || c.program == "takeown"));
}

#[test]
fn only_the_protect_tree_is_allowed() {
    let t = targets();
    for bad in [
        "C:\\Users\\alice",
        "C:\\Users\\alice\\AppData\\Roaming\\Microsoft",
        "C:\\Users\\alice\\AppData\\Roaming\\Microsoft\\Protect\\Other",
        "C:\\Users\\alice\\AppData\\Roaming\\Microsoft\\Protect\\..\\..",
        "C:\\Windows",
    ] {
        assert!(!t.allows(Path::new(bad)), "{bad}");
    }
    assert!(t.allows(&t.protect));
    assert!(t.allows(&t.sid_dir.join("Preferred")));
    let evil = Cmd {
        program: "icacls",
        args: vec![],
        cwd: None,
        paths: vec!["C:\\Windows".into()],
    };
    assert!(!all_allowed(&[evil], &t));
    assert_eq!(undo_commands(&t)[0].args[1], "/restore");
}

#[test]
fn repair_dpapi_takes_a_sid_and_no_path() {
    let a = |v: &[&str]| RepairArgs::parse(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert_eq!(
        a(&["--user-sid", USER]).unwrap(),
        RepairArgs {
            user_sid: USER.into(),
            undo: false
        }
    );
    assert!(a(&["--user-sid", USER, "--undo"]).unwrap().undo);
    for bad in [
        vec![],
        vec!["--user-sid"],
        vec!["--user-sid", "alice"],
        vec!["--user-sid", "S-1-5-21-1\\..\\x"],
        vec!["--user-sid", USER, "--path", "C:\\Windows"],
        vec!["--user-sid", USER, "C:\\Windows"],
        vec!["--user-sid", USER, "--dir", "C:\\x"],
        vec!["--user-sid", USER, "--user-sid", OTHER],
        vec!["C:\\Windows\\System32"],
    ] {
        assert!(a(&bad).is_err(), "{bad:?}");
    }
    assert_eq!(
        a(&["--user-sid", USER, "--undo"]).unwrap().command_line(),
        format!("repair-dpapi --user-sid {USER} --undo")
    );
    assert!(
        forge_grant_helper::relaunch::relaunches("run")
            && !forge_grant_helper::relaunch::relaunches("repair-dpapi")
    );
}

// -- the self-test and the flow ----------------------------------------------------------------------------------

struct Api {
    protect: Result<(), u32>,
}

impl DpapiApi for Api {
    fn protect(&self, clear: &[u8], _: u32) -> Result<Vec<u8>, u32> {
        self.protect.map(|()| clear.to_vec())
    }
    fn unprotect(&self, blob: &[u8], _: u32) -> Result<Vec<u8>, u32> {
        Ok(blob.to_vec())
    }
    fn context(&self, flags: u32) -> DpapiContext {
        DpapiContext {
            elevation: Elevation::Normal,
            session_id: None,
            profile_loaded: None,
            flags,
            token: TokenInfo::default(),
            master_key_dir_readable: None,
        }
    }
}

#[test]
fn the_selftest_reports_the_win32_error() {
    assert_eq!(selftest(&Api { protect: Ok(()) }), Ok(()));
    assert_eq!(
        selftest(&Api {
            protect: Err(NTE_BAD_KEY_STATE)
        }),
        Err(NTE_BAD_KEY_STATE)
    );
    assert!(is_key_storage_error(ERROR_ACCESS_DENIED) && is_key_storage_error(NTE_BAD_KEY_STATE));
    assert!(!is_key_storage_error(1312));
}

struct Env {
    /// The self-test results in order.
    tests: RefCell<Vec<Result<(), u32>>>,
    acl: Result<AclDescription, String>,
    confirm_repair: bool,
    confirm_new_key: bool,
    elevated: RefCell<u32>,
    new_keys: RefCell<u32>,
    audit: RefCell<Vec<String>>,
    asked: RefCell<Vec<String>>,
}

impl Env {
    fn new(tests: Vec<Result<(), u32>>, acl: &str) -> Env {
        Env {
            tests: RefCell::new(tests),
            acl: parse_sddl(acl),
            confirm_repair: true,
            confirm_new_key: true,
            elevated: RefCell::new(0),
            new_keys: RefCell::new(0),
            audit: RefCell::default(),
            asked: RefCell::default(),
        }
    }
}

impl RepairEnv for Env {
    fn user_sid(&self) -> String {
        USER.into()
    }
    fn selftest(&self) -> Result<(), u32> {
        let mut t = self.tests.borrow_mut();
        if t.len() > 1 {
            t.remove(0)
        } else {
            t[0]
        }
    }
    fn describe(&self, _: Target) -> Result<AclDescription, String> {
        self.acl.clone()
    }
    fn confirm_repair(&self, findings: &str) -> bool {
        self.asked.borrow_mut().push(findings.to_string());
        self.confirm_repair
    }
    fn elevated_repair(&self) -> Result<(), String> {
        *self.elevated.borrow_mut() += 1;
        Ok(())
    }
    fn confirm_new_key(&self) -> bool {
        self.confirm_new_key
    }
    fn new_key(&self) -> Result<(), String> {
        *self.new_keys.borrow_mut() += 1;
        Ok(())
    }
    fn audit(&self, event: &str, _: Value) {
        self.audit.borrow_mut().push(event.into());
    }
}

fn broken() -> String {
    format!("O:BAG:BAD:PAI(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA)(A;OICIID;FA;;;{USER})")
}

#[test]
fn a_passing_selftest_changes_nothing() {
    let e = Env::new(vec![Ok(())], &broken());
    assert_eq!(run(&e), Outcome::Healthy);
    assert_eq!(*e.elevated.borrow(), 0);
}

#[test]
fn an_unrelated_failure_is_not_repaired() {
    let e = Env::new(vec![Err(1312)], &broken());
    assert_eq!(run(&e), Outcome::NotKeyStorage(1312));
    assert_eq!(*e.elevated.borrow(), 0);
}

#[test]
fn a_damaged_folder_is_repaired_with_one_elevated_action() {
    let e = Env::new(vec![Err(ERROR_ACCESS_DENIED), Ok(())], &broken());
    assert_eq!(run(&e), Outcome::Repaired);
    assert_eq!(*e.elevated.borrow(), 1, "one UAC prompt");
    assert!(e.asked.borrow()[0].contains("inheritance"), "{:?}", e.asked);
    assert_eq!(
        *e.audit.borrow(),
        [
            "dpapi_selftest",
            "dpapi_diagnosis",
            "dpapi_repair",
            "dpapi_selftest"
        ],
        "every step is audited"
    );
}

#[test]
fn declining_changes_nothing() {
    let mut e = Env::new(vec![Err(ERROR_ACCESS_DENIED)], &broken());
    e.confirm_repair = false;
    assert_eq!(run(&e), Outcome::Declined);
    assert_eq!(*e.elevated.borrow(), 0);
}

#[test]
fn still_bad_after_the_repair_advises_signing_out_and_offers_a_new_key_last() {
    let mut e = Env::new(vec![Err(NTE_BAD_KEY_STATE)], &broken());
    e.confirm_new_key = false;
    assert_eq!(run(&e), Outcome::SignOutAdvised);
    assert_eq!((*e.elevated.borrow(), *e.new_keys.borrow()), (1, 0));

    let e = Env::new(
        vec![Err(NTE_BAD_KEY_STATE), Err(NTE_BAD_KEY_STATE), Ok(())],
        &broken(),
    );
    assert_eq!(run(&e), Outcome::NewKeyCreated);
    assert_eq!(*e.new_keys.borrow(), 1);
}

#[test]
fn good_folders_but_a_failing_selftest_go_straight_to_the_sign_out_advice() {
    let mut e = Env::new(vec![Err(NTE_BAD_KEY_STATE)], &good_sddl());
    e.confirm_new_key = false;
    assert_eq!(run(&e), Outcome::SignOutAdvised);
    assert_eq!(
        *e.elevated.borrow(),
        0,
        "no UAC prompt when the permissions are right"
    );
}

#[test]
fn a_link_anywhere_on_the_way_is_refused() {
    let t = targets();
    let none = |_: &Path| None;
    assert!(link_guard(&t, &|_| false, &none).is_ok());
    // The SID folder, Protect, or any folder up to the profile replaced by a junction.
    for linked in t.sid_dir.ancestors().take(6) {
        let e = link_guard(&t, &|p| p == linked, &none).unwrap_err();
        assert!(e.contains("is a link"), "{e}");
    }
    // A link inside the tree: takeown /r and icacls /t would walk through it.
    let inner = t.sid_dir.join("Preferred");
    let e = link_guard(&t, &|_| false, &|_| Some(inner.clone())).unwrap_err();
    assert!(e.contains("link inside"), "{e}");
}

#[test]
fn an_undo_takes_paths_from_targets_not_from_the_file() {
    let t = targets();
    let file = format!(
        "{}\t{OTHER}\n{}\t{USER}\nC:\\Windows\tS-1-5-18\n{}\tnot-a-sid\n",
        t.protect.display(),
        t.sid_dir.display(),
        t.sid_dir.display()
    );
    let got = owners_from_file(&file, &t);
    assert_eq!(
        got,
        vec![
            (t.protect.clone(), OTHER.to_string()),
            (t.sid_dir.clone(), USER.to_string())
        ]
    );
}

#[test]
fn an_unreadable_top_folder_gets_the_top_level_steps_first_and_an_unreadable_subfolder_afterwards_refuses(
) {
    let t = targets();
    // The top folder can't be read (its ACL is the problem): the first phase only needs its own attributes.
    assert!(link_guard_top(&t, &|_| false).is_ok());
    let cmds = top_level_commands(&t);
    assert!(all_allowed(&cmds, &t));
    assert!(
        cmds.iter()
            .all(|c| !c.args.iter().any(|a| a == "/r" || a == "/t" || a == "/d")),
        "nothing recurses"
    );
    assert_eq!(cmds[0].program, "takeown");
    assert!(cmds[0].args.contains(&"/a".to_string()));
    assert_eq!(cmds[1].args[1], "/reset");
    // After those, a subfolder that still can't be read (or a link) refuses the recursive steps.
    let sub = t.sid_dir.join("sub");
    assert!(link_guard_tree(&t, &|_| Some(sub.clone())).is_err());
    assert!(link_guard_tree(&t, &|_| None).is_ok());
    // A link on the way is refused already in the first phase.
    assert!(link_guard_top(&t, &|p| p == t.sid_dir).is_err());
}

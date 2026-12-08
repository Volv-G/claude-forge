//! The ownership cleanup after a write grant (design 7.5), cases (a)-(e) of the elevated suite against the fake
//! security backend (so every branch runs without administrator rights).

use crate::common::{GRANTEE, USER};
use forge_grant_helper::cleanup::{self, CleanupUi};
use forge_grant_helper::fake::FakeSecurity;
use forge_grant_helper::security::{Kind, Security};
use std::sync::Mutex;

const ROOT: &str = "C:\\Users\\alice\\work\\granted";

struct Ui {
    delete: bool,
    quarantine: bool,
    asked: Mutex<Vec<Vec<String>>>,
}

impl Ui {
    fn new(delete: bool, quarantine: bool) -> Ui {
        Ui {
            delete,
            quarantine,
            asked: Mutex::default(),
        }
    }
}

impl CleanupUi for Ui {
    fn confirm_delete(&self, _id: &str, items: &[String]) -> bool {
        self.asked.lock().unwrap().push(items.to_vec());
        self.delete
    }

    fn offer_quarantine(&self, _id: &str, _path: &str) -> bool {
        self.quarantine
    }
}

fn fake() -> FakeSecurity {
    let sec = FakeSecurity::new(USER);
    sec.add_dir(ROOT);
    sec
}

fn run(sec: &FakeSecurity, ui: Option<&Ui>) -> cleanup::CleanupReport {
    cleanup::run(
        sec,
        ROOT,
        GRANTEE,
        USER,
        "G7",
        ui.map(|u| u as &dyn CleanupUi),
    )
}

#[test]
fn objects_forge_created_are_handed_to_the_user_with_a_reset_dacl() {
    let sec = fake();
    let (f, d) = (format!("{ROOT}\\made.txt"), format!("{ROOT}\\made-dir"));
    sec.add_owned(&f, Kind::File, GRANTEE);
    sec.add_owned(&d, Kind::Dir, GRANTEE);
    sec.edit(&f, |n| {
        n.aces.push(forge_grant_helper::fake::FakeAce {
            sid: GRANTEE.into(),
            mask: forge_grant_helper::fake::FakeMask::Modify,
            inherited: false,
        })
    });
    sec.add_file(&format!("{ROOT}\\users-own.txt"));
    let rep = run(&sec, Some(&Ui::new(false, false)));
    assert_eq!(rep.taken_over, 2);
    assert!(rep.complete());
    for p in [&f, &d] {
        let n = sec.node(p).unwrap();
        assert_eq!(n.owner, USER);
        assert!(n.aces.is_empty() && !n.protected);
    }
    assert_eq!(
        sec.node(&format!("{ROOT}\\users-own.txt")).unwrap().owner,
        USER
    );
    assert_eq!(
        sec.log()
            .iter()
            .filter(|l| l.starts_with("take_over"))
            .count(),
        2,
        "only forge's objects are touched"
    );
}

#[test]
fn locked_out_files_and_empty_folders_are_deleted_after_the_user_confirms() {
    let sec = fake();
    let (f, d) = (
        format!("{ROOT}\\hidden.bin"),
        format!("{ROOT}\\hidden-empty"),
    );
    sec.add_owned(&f, Kind::File, GRANTEE);
    sec.add_owned(&d, Kind::Dir, GRANTEE);
    for p in [&f, &d] {
        sec.edit(p, |n| {
            n.protected = true;
            n.user_access = false;
        });
    }
    let ui = Ui::new(true, false);
    let rep = run(&sec, Some(&ui));
    assert!(rep.complete(), "{rep:?}");
    assert_eq!(rep.deleted.len(), 2);
    assert!(!sec.exists(&f) && !sec.exists(&d));
    assert_eq!(
        ui.asked.lock().unwrap().len(),
        1,
        "one confirmation for both"
    );
}

#[test]
fn declining_the_confirmation_deletes_nothing_and_leaves_the_files_incomplete() {
    let sec = fake();
    let f = format!("{ROOT}\\hidden.bin");
    sec.add_owned(&f, Kind::File, GRANTEE);
    sec.edit(&f, |n| n.user_access = false);
    let rep = run(&sec, Some(&Ui::new(false, false)));
    assert!(sec.exists(&f));
    assert_eq!(rep.incomplete.len(), 1);
    assert!(rep.incomplete[0].commands[0].starts_with("takeown /f"));
}

#[test]
fn a_non_empty_locked_folder_is_reported_with_the_admin_commands_and_nothing_else_changes() {
    let sec = fake();
    let locked = format!("{ROOT}\\locked");
    sec.add_owned(&locked, Kind::Dir, GRANTEE);
    sec.add_owned(&format!("{locked}\\inner.txt"), Kind::File, GRANTEE);
    sec.edit(&locked, |n| {
        n.protected = true;
        n.user_access = false;
    });
    sec.add_owned(&format!("{ROOT}\\ordinary.txt"), Kind::File, GRANTEE);
    let before_inner = sec
        .node(&format!("{locked}\\inner.txt"))
        .unwrap()
        .owner
        .clone();

    let rep = run(&sec, Some(&Ui::new(true, false)));
    assert!(!rep.complete());
    assert_eq!(rep.incomplete.len(), 1);
    let inc = &rep.incomplete[0];
    assert_eq!(inc.path, locked);
    assert!(!inc.quarantined);
    assert_eq!(inc.commands[0], format!("takeown /f \"{locked}\" /r /d y"));
    assert_eq!(inc.commands[1], format!("icacls \"{locked}\" /reset /t /c"));
    assert!(sec.exists(&locked), "the folder is not deleted");
    assert_eq!(
        sec.node(&format!("{locked}\\inner.txt")).unwrap().owner,
        before_inner
    );
    assert_eq!(
        sec.node(&format!("{ROOT}\\ordinary.txt")).unwrap().owner,
        USER,
        "the rest is still handed over"
    );
}

#[test]
fn a_reparse_point_forge_created_is_deleted_and_its_target_is_untouched() {
    let sec = fake();
    sec.add_dir("C:\\Users\\alice\\Target");
    sec.add_file("C:\\Users\\alice\\Target\\keep.txt");
    let link = format!("{ROOT}\\link");
    sec.add_junction(&link, "C:\\Users\\alice\\Target");
    sec.edit(&link, |n| n.owner = GRANTEE.to_string());
    let before: Vec<_> = sec
        .snapshot()
        .into_iter()
        .filter(|(p, ..)| p.contains("Target"))
        .collect();
    let rep = run(&sec, Some(&Ui::new(false, false)));
    assert_eq!(rep.reparse_deleted, 1);
    assert!(!sec.exists(&link));
    let after: Vec<_> = sec
        .snapshot()
        .into_iter()
        .filter(|(p, ..)| p.contains("Target"))
        .collect();
    assert_eq!(before, after);
}

#[test]
fn a_junction_the_user_made_is_not_followed_or_deleted() {
    let sec = fake();
    sec.add_dir("C:\\Users\\alice\\Target");
    sec.add_owned(
        "C:\\Users\\alice\\Target\\forge-made.txt",
        Kind::File,
        GRANTEE,
    );
    let link = format!("{ROOT}\\users-link");
    sec.add_junction(&link, "C:\\Users\\alice\\Target");
    let rep = run(&sec, Some(&Ui::new(false, false)));
    assert_eq!(rep.reparse_deleted, 0);
    assert!(sec.exists(&link));
    assert_eq!(
        sec.node("C:\\Users\\alice\\Target\\forge-made.txt")
            .unwrap()
            .owner,
        GRANTEE,
        "outside the grant: untouched"
    );
}

#[test]
fn files_with_more_than_one_hard_link_are_reported_and_left_alone() {
    let sec = fake();
    let f = format!("{ROOT}\\shared.txt");
    sec.add_owned(&f, Kind::File, GRANTEE);
    sec.edit(&f, |n| n.hard_links = 2);
    let rep = run(&sec, Some(&Ui::new(false, false)));
    assert_eq!(rep.hardlinks_skipped, [f.clone()]);
    assert_eq!(sec.node(&f).unwrap().owner, GRANTEE);
    assert!(rep.complete());
}

#[test]
fn a_locked_folder_can_be_quarantined_without_admin_and_stays_incomplete() {
    let sec = fake();
    let locked = format!("{ROOT}\\locked");
    sec.add_owned(&locked, Kind::Dir, GRANTEE);
    sec.add_owned(&format!("{locked}\\inner.txt"), Kind::File, GRANTEE);
    sec.edit(&locked, |n| n.user_access = false);

    let rep = run(&sec, Some(&Ui::new(true, true)));
    let quarantined = format!("{ROOT}\\locked.forge-quarantine-G7");
    assert_eq!(rep.incomplete.len(), 1);
    assert_eq!(rep.incomplete[0].path, quarantined);
    assert!(rep.incomplete[0].quarantined);
    assert!(rep.incomplete[0].commands[0].contains(&quarantined));
    assert!(!sec.exists(&locked) && sec.exists(&quarantined));
    assert!(
        sec.exists(&format!("{quarantined}\\inner.txt")),
        "nothing inside changed"
    );
    assert_eq!(
        sec.node(&format!("{quarantined}\\inner.txt"))
            .unwrap()
            .owner,
        GRANTEE
    );
}

#[test]
fn without_a_ui_nothing_that_needs_a_confirmation_is_done() {
    let sec = fake();
    let f = format!("{ROOT}\\hidden.bin");
    sec.add_owned(&f, Kind::File, GRANTEE);
    sec.edit(&f, |n| n.user_access = false);
    sec.add_owned(&format!("{ROOT}\\ordinary.txt"), Kind::File, GRANTEE);
    let rep = run(&sec, None);
    assert_eq!(rep.unconfirmed, [f.clone()]);
    assert!(!rep.complete());
    assert!(sec.exists(&f));
}

#[test]
fn the_fake_refuses_to_list_a_folder_the_user_cannot_open() {
    let sec = fake();
    let d = format!("{ROOT}\\locked");
    sec.add_owned(&d, Kind::Dir, GRANTEE);
    sec.edit(&d, |n| n.user_access = false);
    assert!(sec.list_children(&d).is_err());
}

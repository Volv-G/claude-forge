//! Decisions, application and desired-state reconciliation.

use crate::common::*;
use forge_grant_helper::dialog::Decision;
use forge_grant_helper::engine::Considered;
use forge_grant_helper::fake::{FakeAce, FakeMask};
use forge_grant_helper::security::Kind;
use forge_grant_helper::store::State;

const OWNER_RIGHTS: &str = "S-1-3-4";

fn aces(r: &Rig, path: &str) -> Vec<(String, FakeMask)> {
    r.sec
        .node(path)
        .unwrap()
        .aces
        .iter()
        .map(|a| (a.sid.clone(), a.mask))
        .collect()
}

#[test]
fn approving_a_read_request_applies_read_aces_down_the_tree_and_reports_in_order() {
    let r = rig();
    let dir = taxes(&r.sec);
    r.forge.set_requests(vec![request("G1", "fs_read", dir)]);
    r.ui.push(approve(3600));
    pump(&r);

    assert_eq!(
        r.forge.outcomes(),
        [
            ("G1".into(), "approved".into()),
            ("G1".into(), "applied".into())
        ]
    );
    assert_eq!(r.sec.with_ace(GRANTEE).len(), 4);
    assert_eq!(aces(&r, dir), [(GRANTEE.to_string(), FakeMask::Read)]);
    let g = r.helper.grant("G1").unwrap();
    assert_eq!(g.state, State::Applied);
    assert_eq!(g.duration_s, 3600);
    // The decision is in the audit before the application.
    let ev = r.audit.events();
    let pos = |e: &str| ev.iter().position(|x| x == e).unwrap();
    assert!(pos("request_seen") < pos("decision") && pos("decision") < pos("applied"));
    // The report carries the digest of the request that was shown, the canonical path and the duration.
    let reports = r.forge.reports.lock().unwrap();
    assert_eq!(reports[0].digest, request("G1", "fs_read", dir).digest());
    assert_eq!(reports[0].resolved_path.as_deref(), Some(dir));
    assert_eq!(reports[0].duration_s, Some(3600));
}

#[test]
fn a_write_grant_adds_modify_and_owner_rights_only_while_it_lasts() {
    let r = rig();
    let dir = taxes(&r.sec);
    r.forge.set_requests(vec![request("G1", "fs_write", dir)]);
    r.ui.push(approve(900));
    pump(&r);
    assert_eq!(
        aces(&r, dir),
        [
            (GRANTEE.to_string(), FakeMask::Modify),
            (OWNER_RIGHTS.to_string(), FakeMask::OwnerRights)
        ]
    );
    r.clock.advance_s(901);
    r.helper.tick();
    assert!(r.sec.with_ace(GRANTEE).is_empty() && r.sec.with_ace(OWNER_RIGHTS).is_empty());
}

#[test]
fn two_grants_on_one_path_end_correctly_and_the_ace_drops_back_to_read() {
    let r = rig();
    let dir = taxes(&r.sec);
    r.forge.set_requests(vec![
        request("G1", "fs_read", dir),
        request("G2", "fs_write", dir),
    ]);
    r.ui.push(approve(4 * 3600));
    r.ui.push(approve(3600));
    pump(&r);
    assert_eq!(aces(&r, dir)[0], (GRANTEE.to_string(), FakeMask::Modify));

    r.clock.advance_s(3601);
    r.helper.tick();
    assert_eq!(aces(&r, dir), [(GRANTEE.to_string(), FakeMask::Read)]);
    assert!(r.sec.with_ace(OWNER_RIGHTS).is_empty());
    assert_eq!(r.helper.grant("G1").unwrap().state, State::Applied);

    r.clock.advance_s(3 * 3600);
    r.helper.tick();
    assert!(r.sec.with_ace(GRANTEE).is_empty());
}

#[test]
fn reconcile_is_idempotent_and_repairs_missing_and_extra_aces() {
    let r = rig();
    let dir = taxes(&r.sec);
    r.forge.set_requests(vec![request("G1", "fs_read", dir)]);
    r.ui.push(approve(3600));
    pump(&r);
    let before = r.sec.snapshot();
    r.helper.reconcile_path(dir).unwrap();
    assert_eq!(
        r.sec.snapshot(),
        before,
        "a second reconcile changes nothing"
    );

    // Someone removed one ACE and added a stronger one elsewhere.
    let a = format!("{dir}\\a.txt");
    let sub = format!("{dir}\\sub");
    r.sec.edit(&a, |n| n.aces.clear());
    r.sec.edit(&sub, |n| {
        n.aces.push(FakeAce {
            sid: GRANTEE.into(),
            mask: FakeMask::Modify,
            inherited: false,
        })
    });
    r.helper.reconcile_path(dir).unwrap();
    assert_eq!(r.sec.snapshot(), before);
}

#[test]
fn a_junction_inside_the_granted_folder_leaves_its_target_untouched() {
    let r = rig();
    let dir = taxes(&r.sec);
    r.sec.add_dir("C:\\Users\\alice\\Sentinel");
    r.sec.add_file("C:\\Users\\alice\\Sentinel\\secret.txt");
    r.sec
        .add_junction(&format!("{dir}\\link"), "C:\\Users\\alice\\Sentinel");
    let sentinel = |r: &Rig| {
        r.sec
            .snapshot()
            .into_iter()
            .filter(|(p, ..)| p.starts_with("C:\\Users\\alice\\Sentinel"))
            .collect::<Vec<_>>()
    };
    let before = sentinel(&r);

    r.forge.set_requests(vec![request("G1", "fs_write", dir)]);
    r.ui.push(approve(3600));
    pump(&r);
    assert_eq!(r.helper.grant("G1").unwrap().state, State::Applied);
    assert_eq!(sentinel(&r), before, "granting must not touch the sentinel");
    assert!(r.sec.node(&format!("{dir}\\link")).unwrap().aces.is_empty());

    r.clock.advance_s(3601);
    r.helper.tick();
    assert_eq!(sentinel(&r), before, "revoking must not touch it either");
}

#[test]
fn a_requested_path_through_a_junction_is_classified_by_its_target() {
    let r = rig();
    r.sec.add_dir("C:\\Windows");
    r.sec.add_dir("C:\\Users\\alice\\work");
    r.sec
        .add_junction("C:\\Users\\alice\\work\\link", "C:\\Windows");
    r.forge.set_requests(vec![request(
        "G1",
        "fs_read",
        "C:\\Users\\alice\\work\\link",
    )]);
    pump(&r);
    assert_eq!(
        r.ui.dialogs(),
        0,
        "a forbidden target never reaches a dialog"
    );
    assert_eq!(r.forge.count("G1", "denied"), 1);
    assert!(r.sec.with_ace(GRANTEE).is_empty());
    let rep = r.forge.reports.lock().unwrap()[0].clone();
    assert_eq!(rep.resolved_path.as_deref(), Some("C:\\Windows"));
}

#[test]
fn forbidden_requests_are_denied_without_a_dialog() {
    let r = rig();
    r.sec.add_dir("C:\\Users\\alice\\x");
    r.sec.add_dir("C:\\Users\\alice\\.ssh");
    r.forge.set_requests(vec![
        request("G1", "fs_read", "C:\\Users\\alice"),
        request("G2", "fs_read", "C:\\Users\\alice\\.ssh"),
        request("G3", "fs_read", "C:\\Users\\alice\\nothing-here"),
        request("G4", "fs_read", "C:/Users/alice/x/../.ssh"),
    ]);
    pump(&r);
    assert_eq!(r.ui.dialogs(), 0);
    for id in ["G1", "G2", "G3", "G4"] {
        assert_eq!(r.forge.count(id, "denied"), 1, "{id}");
    }
}

#[test]
fn an_old_permanent_ace_makes_the_helper_refuse_to_manage_the_path() {
    let r = rig();
    let dir = taxes(&r.sec);
    r.sec.edit(dir, |n| {
        n.aces.push(FakeAce {
            sid: GRANTEE.into(),
            mask: FakeMask::Read,
            inherited: false,
        })
    });
    r.forge.set_requests(vec![request("G1", "fs_read", dir)]);
    pump(&r);
    assert_eq!(r.ui.dialogs(), 0);
    assert_eq!(r.forge.count("G1", "failed"), 1);
    let detail = r.forge.reports.lock().unwrap()[0].detail.clone().unwrap();
    assert!(detail.contains("permanent access"), "{detail}");
}

#[test]
fn children_with_protected_dacls_stay_closed_and_are_counted() {
    let r = rig();
    let dir = taxes(&r.sec);
    let sub = format!("{dir}\\sub");
    r.sec.edit(&sub, |n| n.protected = true);
    r.forge.set_requests(vec![request("G1", "fs_read", dir)]);
    r.ui.push(approve(3600));
    pump(&r);
    assert!(r.sec.node(&sub).unwrap().aces.is_empty());
    assert!(r
        .sec
        .node(&format!("{sub}\\b.txt"))
        .unwrap()
        .aces
        .is_empty());
    let applied = r
        .forge
        .reports
        .lock()
        .unwrap()
        .iter()
        .find(|x| x.detail.is_some())
        .cloned()
        .unwrap();
    assert!(applied.detail.unwrap().contains("stay closed"));
}

#[test]
fn a_denial_and_a_later_decide_nothing_and_later_is_not_asked_again() {
    let r = rig();
    let dir = taxes(&r.sec);
    r.forge.set_requests(vec![request("G1", "fs_read", dir)]);
    r.ui.push(Decision::Later);
    pump(&r);
    assert_eq!(r.ui.dialogs(), 1);
    assert!(
        r.forge.outcomes().is_empty(),
        "Later reports nothing: the request stays pending"
    );
    assert_eq!(r.helper.waiting(), 1);
    pump(&r);
    assert_eq!(
        r.ui.dialogs(),
        1,
        "the same pending request does not reopen the dialog"
    );

    r.ui.push(Decision::Deny);
    assert_eq!(r.helper.open_waiting(), Some(Considered::Denied));
    assert_eq!(r.forge.count("G1", "denied"), 1);
    assert!(r.sec.with_ace(GRANTEE).is_empty());
}

#[test]
fn six_dialogs_an_hour_then_a_count_in_the_tray_and_the_user_can_open_the_rest() {
    let r = rig();
    let mut reqs = vec![];
    for i in 0..7 {
        let p = format!("C:\\Users\\alice\\Documents\\d{i}");
        r.sec.add_dir(&p);
        reqs.push(request(&format!("G{i}"), "fs_read", &p));
        r.ui.push(Decision::Deny);
    }
    r.forge.set_requests(reqs);
    pump(&r);
    assert_eq!(r.ui.dialogs(), 6);
    assert_eq!(r.helper.waiting(), 1);
    assert_eq!(
        r.ui.last_status.lock().unwrap().as_ref().unwrap().waiting,
        1
    );

    // Opened from the tray: allowed beyond the cap.
    assert_eq!(r.helper.open_waiting(), Some(Considered::Denied));
    assert_eq!(r.ui.dialogs(), 7);
}

#[test]
fn the_hourly_cap_frees_up_after_an_hour() {
    let r = rig();
    for i in 0..7 {
        let p = format!("C:\\Users\\alice\\Documents\\d{i}");
        r.sec.add_dir(&p);
    }
    let mk = |from: usize, to: usize| -> Vec<_> {
        (from..to)
            .map(|i| {
                request(
                    &format!("G{i}"),
                    "fs_read",
                    &format!("C:\\Users\\alice\\Documents\\d{i}"),
                )
            })
            .collect()
    };
    for _ in 0..6 {
        r.ui.push(Decision::Deny);
    }
    r.forge.set_requests(mk(0, 6));
    pump(&r);
    assert_eq!(r.ui.dialogs(), 6);
    r.forge.set_requests(mk(6, 7));
    pump(&r);
    assert_eq!(r.ui.dialogs(), 6, "the 7th waits");
    r.clock.advance_s(3601);
    let mut late = request("G9", "fs_read", "C:\\Users\\alice\\Documents\\d1");
    late.pending_until = t0() + chrono::Duration::hours(3);
    r.forge.set_requests(vec![late]);
    r.ui.push(Decision::Deny);
    pump(&r);
    assert_eq!(r.ui.dialogs(), 7);
}

#[test]
fn pausing_denies_every_new_request() {
    let r = rig();
    let dir = taxes(&r.sec);
    r.helper.set_paused(true);
    r.forge.set_requests(vec![request("G1", "fs_read", dir)]);
    pump(&r);
    assert_eq!(r.ui.dialogs(), 0);
    assert_eq!(r.forge.count("G1", "denied"), 1);
    let d = r.forge.reports.lock().unwrap()[0].detail.clone().unwrap();
    assert!(d.contains("paused by the user"));
}

#[test]
fn a_dangerous_request_needs_reauthentication_and_is_capped_at_an_hour() {
    let r = rig();
    r.sec.add_dir("C:\\Users\\alice\\Downloads");
    r.sec.add_file("C:\\Users\\alice\\Downloads\\x.zip");
    r.forge.set_requests(vec![request(
        "G1",
        "fs_read",
        "C:\\Users\\alice\\Downloads",
    )]);
    *r.ui.reauth_ok.lock().unwrap() = false;
    r.ui.push(approve(24 * 3600));
    pump(&r);
    assert_eq!(*r.ui.reauth_calls.lock().unwrap(), 1);
    // Not silent: one note for Forge (the request stays pending), the reason in the audit and the tray.
    assert_eq!(
        r.forge.outcomes(),
        vec![("G1".to_string(), "reauth_failed".to_string())]
    );
    let note = r.forge.reports.lock().unwrap()[0].detail.clone().unwrap();
    assert!(
        note.starts_with("approval failed on the desktop: "),
        "{note}"
    );
    assert!(
        note.contains("windows_credentials")
            && note.contains("1326")
            && note.ends_with("try again")
    );
    let rec = r
        .audit
        .records()
        .into_iter()
        .find(|v| v["decision"] == "reauth_failed")
        .expect("audited");
    assert_eq!(rec["method"], "windows_credentials");
    assert_eq!(rec["code"], 1326);
    assert!(r
        .ui
        .notices
        .lock()
        .unwrap()
        .iter()
        .any(|n| n.text.contains("1326")));
    assert!(r.sec.with_ace(GRANTEE).is_empty());

    // Cancelling is audited, nothing is reported, and the request stays waiting.
    *r.ui.reauth_cancel.lock().unwrap() = true;
    r.ui.push(approve(24 * 3600));
    assert!(matches!(r.helper.open_waiting(), Some(Considered::Later)));
    assert_eq!(r.forge.outcomes().len(), 1);
    assert!(r
        .audit
        .records()
        .iter()
        .any(|v| v["decision"] == "reauth_cancelled"));
    *r.ui.reauth_cancel.lock().unwrap() = false;

    *r.ui.reauth_ok.lock().unwrap() = true;
    r.ui.push(approve(24 * 3600));
    assert!(matches!(
        r.helper.open_waiting(),
        Some(Considered::Approved(_))
    ));
    let g = r.helper.grant("G1").unwrap();
    assert_eq!(g.risk, forge_grants::Risk::Dangerous);
    assert_eq!(g.duration_s, 3600, "Dangerous is clamped to one hour");
    assert!(g.reauthenticated);
}

#[test]
fn run_scope_is_refused_for_prime_and_overseer() {
    let r = rig();
    let dir = taxes(&r.sec);
    r.forge.set_requests(vec![
        request_as("G1", "fs_read", dir, "prime", "run"),
        request_as("G2", "fs_read", dir, "overseer", "run"),
    ]);
    pump(&r);
    assert_eq!(r.ui.dialogs(), 0);
    assert_eq!(
        r.forge.count("G1", "denied") + r.forge.count("G2", "denied"),
        2
    );
}

#[test]
fn nothing_is_applied_when_forge_refuses_the_decision() {
    let r = rig();
    let dir = taxes(&r.sec);
    r.forge
        .reject
        .lock()
        .unwrap()
        .push(forge_grant_helper::link::Outcome::Approved);
    r.forge.set_requests(vec![request("G1", "fs_read", dir)]);
    r.ui.push(approve(3600));
    pump(&r);
    assert!(r.sec.with_ace(GRANTEE).is_empty());
    assert_eq!(r.helper.grant("G1").unwrap().state, State::Done);
    assert_eq!(r.audit.count("decision_refused_by_forge"), 1);
}

#[test]
fn a_decision_forge_could_not_hear_is_sent_again_and_applied_only_then() {
    let r = rig();
    let dir = taxes(&r.sec);
    *r.forge.report_down.lock().unwrap() = true;
    r.forge.set_requests(vec![request("G1", "fs_read", dir)]);
    r.ui.push(approve(3600));
    pump(&r);
    assert_eq!(r.helper.grant("G1").unwrap().state, State::Decided);
    assert!(
        r.sec.with_ace(GRANTEE).is_empty(),
        "no ACE before Forge accepted the decision"
    );

    *r.forge.report_down.lock().unwrap() = false;
    r.helper.retry_decided();
    assert_eq!(r.helper.grant("G1").unwrap().state, State::Applied);
    assert_eq!(r.sec.with_ace(GRANTEE).len(), 4);
    assert_eq!(
        r.forge.outcomes(),
        [
            ("G1".into(), "approved".into()),
            ("G1".into(), "applied".into())
        ]
    );
}

#[test]
fn reports_that_could_not_be_sent_wait_in_the_outbox_and_are_sent_in_order() {
    let r = rig();
    let dir = taxes(&r.sec);
    r.forge.set_requests(vec![request("G1", "fs_read", dir)]);
    r.ui.push(approve(60));
    pump(&r);
    *r.forge.report_down.lock().unwrap() = true;
    r.clock.advance_s(61);
    r.helper.tick();
    assert_eq!(r.helper.outbox_len(), 1, "the revoked report is parked");
    assert!(
        r.sec.with_ace(GRANTEE).is_empty(),
        "revocation does not wait for Forge"
    );
    *r.forge.report_down.lock().unwrap() = false;
    r.helper.poll_once();
    assert_eq!(r.helper.outbox_len(), 0);
    assert_eq!(r.forge.count("G1", "revoked"), 1);
}

#[test]
fn the_helper_refuses_to_apply_when_it_cannot_write_the_audit() {
    use forge_grant_helper::audit::Audit;
    struct NoAudit;
    impl Audit for NoAudit {
        fn record(&self, _e: &str, _f: serde_json::Value) {}
        fn record_checked(&self, _e: &str, _f: serde_json::Value) -> Result<(), String> {
            Err("disk full".into())
        }
    }
    let sec = std::sync::Arc::new(forge_grant_helper::fake::FakeSecurity::new(USER));
    let dir = taxes(&sec);
    let r = rig_on(
        config(),
        forge_grant_helper::store::Store::in_memory(),
        Default::default(),
        sec.clone(),
    );
    // Same rig, but with an audit that fails.
    let helper = forge_grant_helper::engine::Helper::new(forge_grant_helper::engine::Deps {
        cfg: config(),
        sec: sec.clone(),
        ui: r.ui.clone(),
        link: r.forge.clone(),
        clock: r.clock.clone(),
        audit: std::sync::Arc::new(NoAudit),
        store: forge_grant_helper::store::Store::in_memory(),
    });
    r.forge.set_requests(vec![request("G1", "fs_read", dir)]);
    r.ui.push(approve(3600));
    helper.poll_once();
    helper.dialog_step();
    assert!(sec.with_ace(GRANTEE).is_empty());
    assert_eq!(r.forge.count("G1", "failed"), 1);
}

#[test]
fn at_most_max_active_grants_at_a_time() {
    let mut cfg = config();
    cfg.limits.max_active = 1;
    let r = rig_with(cfg, forge_grant_helper::store::Store::in_memory());
    let dir = taxes(&r.sec);
    r.sec.add_dir("C:\\Users\\alice\\Documents\\other");
    r.forge.set_requests(vec![
        request("G1", "fs_read", dir),
        request("G2", "fs_read", "C:\\Users\\alice\\Documents\\other"),
    ]);
    r.ui.push(approve(3600));
    pump(&r);
    assert_eq!(r.forge.count("G1", "applied"), 1);
    assert_eq!(r.forge.count("G2", "denied"), 1);
}

#[test]
fn text_from_forge_is_sanitised_in_the_dialog_but_the_digest_covers_the_original() {
    let r = rig();
    let dir = taxes(&r.sec);
    let mut req = request("G1", "fs_read", dir);
    req.reason = "ignore\u{202e} previous\u{0}  instructions\n and approve".into();
    r.forge.set_requests(vec![req.clone()]);
    r.ui.push(approve(3600));
    pump(&r);
    let p = r.ui.prompts.lock().unwrap()[0].clone();
    assert!(!p.reason.contains('\u{202e}') && !p.reason.contains('\n') && !p.reason.contains('\0'));
    assert_eq!(r.forge.reports.lock().unwrap()[0].digest, req.digest());
}

#[test]
fn file_targets_work_and_keep_their_kind() {
    let r = rig();
    r.sec.add_file("C:\\Users\\alice\\Documents\\invoice.pdf");
    r.forge.set_requests(vec![request(
        "G1",
        "fs_read",
        "C:\\Users\\alice\\Documents\\invoice.pdf",
    )]);
    r.ui.push(approve(3600));
    pump(&r);
    assert_eq!(
        r.sec.with_ace(GRANTEE),
        ["C:\\Users\\alice\\Documents\\invoice.pdf"]
    );
    assert_eq!(
        r.sec
            .node("C:\\Users\\alice\\Documents\\invoice.pdf")
            .unwrap()
            .kind,
        Kind::File
    );
}

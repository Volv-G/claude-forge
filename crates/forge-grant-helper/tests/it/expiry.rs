//! Revocation: TTL on the injected clock, run-scoped grants, Forge restart and outage, exit, crash recovery, the lockout watch.

use crate::common::*;
use forge_grant_helper::audit::MemAudit;
use forge_grant_helper::dialog::Decision;
use forge_grant_helper::fake::FakeSecurity;
use forge_grant_helper::link::RevokeAsk;
use forge_grant_helper::security::Kind;
use forge_grant_helper::store::{Cleanup, State, Store};
use std::sync::Arc;

fn run_only(duration_s: u32) -> Decision {
    Decision::Approve {
        duration_s,
        run_only: true,
    }
}

/// Two grants: G1 timed (read) on `dir`, G2 run-scoped on another folder.
fn timed_and_run(r: &Rig) -> (&'static str, &'static str) {
    let a = taxes(&r.sec);
    let b = "C:\\Users\\alice\\Documents\\run-folder";
    r.sec.add_dir(b);
    r.forge.set_requests(vec![
        request("G1", "fs_read", a),
        request_as("G2", "fs_read", b, "exec", "run"),
    ]);
    r.ui.push(approve(4 * 3600));
    r.ui.push(run_only(3600));
    pump(r);
    assert_eq!(r.helper.grant("G2").unwrap().state, State::Applied);
    (a, b)
}

#[test]
fn a_grant_expires_on_its_ttl_independent_of_forge() {
    let r = rig();
    let dir = taxes(&r.sec);
    r.forge.set_requests(vec![request("G1", "fs_read", dir)]);
    r.ui.push(approve(900));
    pump(&r);
    *r.forge.down.lock().unwrap() = true;
    r.clock.advance_s(899);
    r.helper.tick();
    assert_eq!(r.sec.with_ace(GRANTEE).len(), 4);
    r.clock.advance_s(2);
    r.helper.tick();
    assert!(r.sec.with_ace(GRANTEE).is_empty());
    assert_eq!(r.helper.grant("G1").unwrap().state, State::Done);
    assert_eq!(
        r.helper.grant("G1").unwrap().revoke_trigger.as_deref(),
        Some("expired")
    );
    // The report waits for Forge.
    assert_eq!(r.helper.outbox_len(), 1);
}

#[test]
fn run_grants_are_dropped_after_five_minutes_without_a_verified_poll_and_timed_ones_stay() {
    let r = rig();
    let (a, b) = timed_and_run(&r);
    *r.forge.down.lock().unwrap() = true;
    r.clock.advance_s(299);
    assert!(!r.helper.poll_once());
    assert!(!r.sec.with_ace(GRANTEE).is_empty());
    assert!(
        r.sec.node(b).unwrap().aces.len() == 1,
        "still there after 299 s"
    );

    r.clock.advance_s(2);
    assert!(!r.helper.poll_once());
    assert!(
        r.sec.node(b).unwrap().aces.is_empty(),
        "the run grant is gone after 5 minutes"
    );
    assert_eq!(
        r.sec.node(a).unwrap().aces.len(),
        1,
        "the timed grant keeps its TTL"
    );
    assert_eq!(
        r.helper.grant("G2").unwrap().revoke_trigger.as_deref(),
        Some("forge_unreachable")
    );

    // Forge comes back: the report arrives, once.
    *r.forge.down.lock().unwrap() = false;
    r.forge.set_requests(vec![]);
    r.helper.poll_once();
    assert_eq!(r.forge.count("G2", "revoked"), 1);
}

#[test]
fn a_changed_boot_id_drops_run_grants_only() {
    let r = rig();
    let (a, b) = timed_and_run(&r);
    *r.forge.boot_id.lock().unwrap() = "boot-2".into();
    r.helper.poll_once();
    assert!(r.sec.node(b).unwrap().aces.is_empty());
    assert_eq!(r.sec.node(a).unwrap().aces.len(), 1);
    assert_eq!(
        r.helper.grant("G2").unwrap().revoke_trigger.as_deref(),
        Some("forge_restart")
    );
    assert_eq!(r.helper.grant("G1").unwrap().state, State::Applied);
}

#[test]
fn a_run_grant_is_capped_at_two_hours_even_if_forge_never_reports_the_end() {
    let r = rig();
    let b = taxes(&r.sec);
    r.forge
        .set_requests(vec![request_as("G2", "fs_read", b, "exec", "run")]);
    r.ui.push(run_only(24 * 3600));
    pump(&r);
    // Whatever the dialog says, a run grant is clamped to the run cap.
    assert_eq!(r.helper.grant("G2").unwrap().duration_s, 2 * 3600);
    // Forge stays reachable (a verified poll before every tick), so only the cap can end the grant.
    let mut elapsed = 0;
    while elapsed < 2 * 3600 - 60 {
        r.clock.advance_s(60);
        elapsed += 60;
        assert!(r.helper.poll_once());
        r.helper.tick();
    }
    assert_eq!(
        r.sec.node(b).unwrap().aces.len(),
        1,
        "still active just before the cap"
    );
    r.clock.advance_s(61);
    assert!(r.helper.poll_once());
    r.helper.tick();
    assert!(r.sec.node(b).unwrap().aces.is_empty());
    assert_eq!(
        r.helper.grant("G2").unwrap().revoke_trigger.as_deref(),
        Some("expired"),
        "ended by the cap, not by the unreachable-Forge rule"
    );
}

#[test]
fn forge_can_ask_for_removal() {
    let r = rig();
    let (a, _) = timed_and_run(&r);
    r.forge.revoke.lock().unwrap().push(RevokeAsk {
        id: "G1".into(),
        trigger: "user".into(),
    });
    r.forge.set_requests(vec![]);
    r.helper.poll_once();
    assert!(r.sec.node(a).unwrap().aces.is_empty());
    let rep = r
        .forge
        .reports
        .lock()
        .unwrap()
        .iter()
        .find(|x| x.id == "G1" && x.trigger.is_some())
        .cloned()
        .unwrap();
    assert_eq!(rep.trigger.as_deref(), Some("user"));
    // Asking again is harmless.
    r.helper.poll_once();
    assert_eq!(r.forge.count("G1", "revoked"), 1);
}

#[test]
fn quitting_removes_every_ace_before_exit() {
    let r = rig();
    let (a, b) = timed_and_run(&r);
    r.helper.shutdown("helper_exit");
    assert!(r.sec.with_ace(GRANTEE).is_empty());
    assert!(r.sec.node(a).unwrap().aces.is_empty() && r.sec.node(b).unwrap().aces.is_empty());
    assert_eq!(r.audit.count("helper_stop"), 1);
    assert_eq!(
        r.forge.count("G1", "revoked") + r.forge.count("G2", "revoked"),
        2
    );
}

#[test]
fn exit_leaves_a_cleanup_that_needs_a_confirmation_pending_for_the_next_start() {
    let r = rig();
    let dir = taxes(&r.sec);
    r.forge.set_requests(vec![request("G1", "fs_write", dir)]);
    r.ui.push(approve(3600));
    pump(&r);
    // Forge created a file the user can't open during the grant.
    let locked = format!("{dir}\\locked.bin");
    r.sec.add_owned(&locked, Kind::File, GRANTEE);
    r.sec.edit(&locked, |n| n.user_access = false);

    r.helper.shutdown("logoff");
    assert!(r.sec.with_ace(GRANTEE).is_empty());
    assert!(
        r.sec.exists(&locked),
        "nothing is deleted without a confirmation"
    );
    let g = r.helper.grant("G1").unwrap();
    assert_eq!((g.state, g.cleanup), (State::Revoked, Cleanup::Pending));
    assert_eq!(r.audit.count("cleanup_deferred"), 1);

    // Next start: the cleanup resumes, with a dialog.
    r.helper.dialog_step();
    assert!(!r.sec.exists(&locked));
    assert_eq!(r.forge.count("G1", "cleaned"), 1);
    assert_eq!(r.helper.grant("G1").unwrap().state, State::Done);
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!(
        "forge-grant-helper-{tag}-{}-{}",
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
fn a_crash_between_decided_and_applied_is_finished_at_the_next_start() {
    let dir_store = temp_dir("crash");
    let path = dir_store.join("grants.json");
    let sec = Arc::new(FakeSecurity::new(USER));
    let dir = taxes(&sec);
    {
        let r = rig_on(
            config(),
            Store::open(path.clone()).unwrap(),
            Arc::new(MemAudit::default()),
            sec.clone(),
        );
        *r.forge.report_down.lock().unwrap() = true;
        r.forge.set_requests(vec![request("G1", "fs_read", dir)]);
        r.ui.push(approve(3600));
        pump(&r);
        assert_eq!(r.helper.grant("G1").unwrap().state, State::Decided);
    }
    // The crash: Forge had accepted the decision, the process died before applying.
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\"decided\"", "\"approved\"");
    std::fs::write(&path, text).unwrap();
    assert!(sec.with_ace(GRANTEE).is_empty());

    let r = rig_on(
        config(),
        Store::open(path.clone()).unwrap(),
        Arc::new(MemAudit::default()),
        sec.clone(),
    );
    r.helper.start();
    assert_eq!(r.helper.grant("G1").unwrap().state, State::Applied);
    assert_eq!(sec.with_ace(GRANTEE).len(), 4);
    assert_eq!(r.forge.count("G1", "applied"), 1);
    let _ = std::fs::remove_dir_all(&dir_store);
}

#[test]
fn start_removes_expired_and_orphaned_aces_and_repairs_live_ones() {
    let dir_store = temp_dir("start");
    let path = dir_store.join("grants.json");
    let sec = Arc::new(FakeSecurity::new(USER));
    let dir = taxes(&sec);
    {
        let r = rig_on(
            config(),
            Store::open(path.clone()).unwrap(),
            Arc::new(MemAudit::default()),
            sec.clone(),
        );
        r.forge.set_requests(vec![request("G1", "fs_read", dir)]);
        r.ui.push(approve(900));
        pump(&r);
        assert_eq!(sec.with_ace(GRANTEE).len(), 4);
    }
    // The helper was not running when the grant expired (the clock of the next run is later).
    let r = rig_on(
        config(),
        Store::open(path.clone()).unwrap(),
        Arc::new(MemAudit::default()),
        sec.clone(),
    );
    r.clock.advance_s(3600);
    r.helper.start();
    assert!(
        sec.with_ace(GRANTEE).is_empty(),
        "expired while the helper was down: removed at start"
    );
    assert_eq!(r.helper.grant("G1").unwrap().state, State::Done);
    let _ = std::fs::remove_dir_all(&dir_store);
}

#[test]
fn the_lockout_watch_notices_a_folder_forge_locked_once() {
    let r = rig();
    let dir = taxes(&r.sec);
    r.forge.set_requests(vec![request("G1", "fs_write", dir)]);
    r.ui.push(approve(3600));
    pump(&r);
    let locked = format!("{dir}\\forge-made");
    r.sec.add_owned(&locked, Kind::Dir, GRANTEE);
    r.sec.edit(&locked, |n| {
        n.protected = true;
        n.user_access = false;
    });
    r.helper.tick();
    let notes = r.ui.notices.lock().unwrap().clone();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].grant.as_deref(), Some("G1"));
    assert!(notes[0].text.contains("forge-made"));

    r.clock.advance_s(61);
    r.helper.tick();
    assert_eq!(
        r.ui.notices.lock().unwrap().len(),
        1,
        "one notice per object"
    );
    assert_eq!(r.audit.count("lockout"), 1);
}

#[test]
fn a_bad_mac_is_a_pairing_problem_only_when_it_persists() {
    let r = rig();
    assert!(r.helper.poll_once());
    *r.forge.bad_mac.lock().unwrap() = true;
    // A restart: unsigned answers for a while, interleaved with refused connections.
    for i in 0..5 {
        r.clock.advance_s(10);
        *r.forge.down.lock().unwrap() = i % 2 == 1;
        assert!(!r.helper.poll_once());
    }
    assert_eq!(
        r.audit.count("channel_unverified"),
        0,
        "quiet during the first minute"
    );
    *r.forge.down.lock().unwrap() = false;
    r.clock.advance_s(20);
    assert!(!r.helper.poll_once());
    assert_eq!(
        r.audit.count("channel_unverified"),
        1,
        "persisting: reported"
    );
    r.clock.advance_s(30);
    assert!(!r.helper.poll_once());
    assert_eq!(r.audit.count("channel_unverified"), 1, "reported once");

    // Recovery resets the streak: a later short blip is quiet again.
    *r.forge.bad_mac.lock().unwrap() = false;
    assert!(r.helper.poll_once());
    *r.forge.bad_mac.lock().unwrap() = true;
    r.clock.advance_s(10);
    assert!(!r.helper.poll_once());
    assert_eq!(r.audit.count("channel_unverified"), 1);
}

#[test]
fn repeated_bad_macs_start_the_pairing_flow_once() {
    let r = rig();
    let started = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sink = started.clone();
    r.helper
        .set_repair_hook(std::sync::Arc::new(move |m| sink.lock().unwrap().push(m)));
    assert!(r.helper.poll_once());
    *r.forge.bad_mac.lock().unwrap() = true;
    for _ in 0..3 {
        r.clock.advance_s(10);
        assert!(!r.helper.poll_once());
    }
    assert!(
        started.lock().unwrap().is_empty(),
        "quiet in the first minute"
    );
    r.clock.advance_s(40);
    assert!(!r.helper.poll_once());
    assert_eq!(started.lock().unwrap().len(), 1);
    assert_eq!(r.audit.count("auto_repair"), 1);
    r.clock.advance_s(40);
    assert!(!r.helper.poll_once());
    assert_eq!(started.lock().unwrap().len(), 1, "at most once per run");
}

#[test]
fn helper_start_logs_the_version_and_the_session_kind() {
    let r = rig();
    r.helper.start();
    let rec = r
        .audit
        .records()
        .into_iter()
        .find(|v| v["event"] == "helper_start")
        .expect("helper_start");
    assert_eq!(rec["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(rec["session"], "console");
}

fn hook_log(r: &Rig) -> Arc<std::sync::Mutex<Vec<String>>> {
    let log = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sink = log.clone();
    r.helper
        .set_repair_hook(Arc::new(move |m| sink.lock().unwrap().push(m)));
    log
}

#[test]
fn a_stale_key_answer_starts_the_pairing_flow_at_once() {
    let r = rig();
    let log = hook_log(&r);
    assert!(r.helper.poll_once());
    *r.forge.stale_key.lock().unwrap() = true;
    r.clock.advance_s(5);
    assert!(!r.helper.poll_once());
    assert_eq!(log.lock().unwrap().len(), 1, "no 60 s wait");
    assert_eq!(r.audit.count("auto_repair"), 1);
    // The flow is open: further stale answers don't open a second one.
    r.clock.advance_s(5);
    assert!(!r.helper.poll_once());
    assert_eq!(log.lock().unwrap().len(), 1);
}

#[test]
fn a_cancelled_flow_comes_back_later_not_at_once() {
    let r = rig();
    let log = hook_log(&r);
    *r.forge.stale_key.lock().unwrap() = true;
    assert!(!r.helper.poll_once());
    r.helper.repair_finished(false);
    r.clock.advance_s(60);
    assert!(!r.helper.poll_once());
    assert_eq!(log.lock().unwrap().len(), 1, "cooling down");
    r.clock
        .advance_s(forge_grant_helper::engine::REPAIR_RETRY_S);
    assert!(!r.helper.poll_once());
    assert_eq!(log.lock().unwrap().len(), 2);
}

#[test]
fn after_pairing_the_running_engine_polls_with_the_new_key() {
    use forge_grant_helper::engine::{Deps, Helper};
    use forge_grant_helper::link::{ForgeLink, SwitchLink};
    // Old Forge answer: stale. New key: a link that works.
    let old = Arc::new(FakeForge::default());
    *old.stale_key.lock().unwrap() = true;
    let new = Arc::new(FakeForge::default());
    let link = Arc::new(SwitchLink::new(old.clone()));
    let clock = Arc::new(forge_grant_helper::clock::ManualClock::new(t0()));
    let audit = Arc::new(MemAudit::default());
    let helper = Arc::new(Helper::new(Deps {
        cfg: config(),
        sec: Arc::new(FakeSecurity::new(USER)),
        ui: Arc::new(FakeUi::default()),
        link: link.clone() as Arc<dyn ForgeLink>,
        clock: clock.clone(),
        audit: audit.clone(),
        store: Store::in_memory(),
    }));
    // The hook plays the app: the code flow ends with a new key, handed to the link; the engine is told.
    let (l, h, n) = (link.clone(), helper.clone(), new.clone());
    helper.set_repair_hook(Arc::new(move |_| {
        l.set(n.clone());
        h.repair_finished(true);
    }));
    assert!(!helper.poll_once(), "stale");
    clock.advance_s(5);
    assert!(helper.poll_once(), "the very next poll uses the new key");
    clock.advance_s(5);
    assert!(helper.poll_once());
    assert_eq!(audit.count("auto_repair"), 1);
}

#[test]
fn a_stale_answer_from_before_the_key_switch_is_ignored_but_a_later_one_is_not() {
    let r = rig();
    let log = hook_log(&r);
    *r.forge.stale_key.lock().unwrap() = true;
    assert!(!r.helper.poll_once());
    r.helper.repair_finished(true);
    // A poll that was in flight with the old key answers stale right after the pairing.
    r.clock.advance_s(1);
    assert!(!r.helper.poll_once());
    assert_eq!(log.lock().unwrap().len(), 1, "no second dialog");
    // Once the settle window has passed, a stale key (replaced again) reaches the flow.
    r.clock
        .advance_s(forge_grant_helper::engine::REPAIR_SETTLE_S);
    assert!(!r.helper.poll_once());
    assert_eq!(log.lock().unwrap().len(), 2);
}

#[test]
fn a_stale_answer_before_the_hook_is_set_is_not_lost() {
    let r = rig();
    *r.forge.stale_key.lock().unwrap() = true;
    assert!(!r.helper.poll_once());
    assert_eq!(
        r.audit.count("auto_repair"),
        0,
        "nothing recorded without a hook"
    );
    let log = hook_log(&r);
    assert!(!r.helper.poll_once());
    assert_eq!(log.lock().unwrap().len(), 1);
}

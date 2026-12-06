use super::*;

fn item(id: &str) -> Item {
    Item {
        id: id.into(),
        title: id.into(),
        work: Work::Worker { worker: "coder".into(), prompt: "p".into(), outputs: vec![] },
        place: Place::Main,
        deps: vec![],
        lane: None,
        priority: 0,
        position: 0,
        on_failure: None,
        merge: None,
        success_when: None,
        max_attempts: 1,
        status: ItemStatus::Queued,
        blocked_by: None,
        attempts: vec![],
        resolutions: vec![],
        awaiting_review: None,
        outputs: serde_json::Value::Null,
        summary: None,
        worktree: None,
        question: None,
        created_by: "t".into(),
        created_at: chrono::Utc::now(),
    }
}

/// A backlog of `(id, status, deps)`; positions follow the order given. Items work in worktrees
/// named after them, so checkouts don't interfere unless a test wants them to.
fn backlog(items: &[(&str, ItemStatus, &[&str])]) -> Backlog {
    let mut b = Backlog::new("p", "main", "t", "t");
    b.settings.max_concurrency = 10;
    b.settings.yield_to_interactive = false;
    for (n, (id, status, deps)) in items.iter().enumerate() {
        let mut i = item(id);
        i.status = *status;
        i.position = n as u32;
        i.deps = deps.iter().map(|d| Dep::wait(d)).collect();
        i.place = Place::Worktree { id: format!("coder/{id}") };
        b.items.insert(id.to_string(), i);
    }
    b
}

fn start(id: &str) -> Effect {
    Effect::Start { item: id.into(), attempt: 1 }
}

fn block(id: &str, on: &str) -> Effect {
    Effect::Block { item: id.into(), waiting_on: on.into() }
}

use ItemStatus::*;

#[test]
fn ready_items_start_in_order_and_dependents_block() {
    let b = backlog(&[("a", Queued, &[]), ("b", Queued, &["a"]), ("c", Queued, &[])]);
    assert_eq!(plan(&b, &Env::default()), vec![start("a"), block("b", "waiting for #a"), start("c")]);
}

#[test]
fn priority_then_position_then_id() {
    let mut b = backlog(&[("a", Queued, &[]), ("b", Queued, &[]), ("c", Queued, &[])]);
    b.items["c"].priority = -1;
    b.settings.max_concurrency = 2;
    assert_eq!(plan(&b, &Env::default()), vec![start("c"), start("a")]);
    // Same priority and position: by id.
    for i in b.items.values_mut() {
        i.priority = 0;
        i.position = 0;
    }
    assert_eq!(plan(&b, &Env::default()), vec![start("a"), start("b")]);
}

#[test]
fn a_satisfied_dependency_unblocks() {
    let mut b = backlog(&[("a", Succeeded, &[]), ("b", Blocked, &["a"])]);
    b.items["b"].blocked_by = Some("waiting for #a".into());
    assert_eq!(plan(&b, &Env::default()), vec![start("b")]);
    // Over the concurrency limit it goes back to Queued instead.
    b.settings.max_concurrency = 0;
    assert_eq!(plan(&b, &Env::default()), vec![Effect::Unblock { item: "b".into() }]);
}

#[test]
fn a_blocked_item_with_the_same_reason_is_left_alone() {
    let mut b = backlog(&[("a", Running, &[]), ("b", Blocked, &["a"])]);
    b.items["b"].blocked_by = Some("waiting for #a".into());
    assert_eq!(plan(&b, &Env::default()), vec![]);
}

#[test]
fn dep_fail_wait_skip_run() {
    for (status, word) in [(Failed, "failed"), (Cancelled, "cancelled"), (Skipped, "skipped")] {
        let mut b = backlog(&[("a", status, &[]), ("w", Queued, &["a"]), ("s", Queued, &["a"]), ("r", Queued, &["a"])]);
        b.items["s"].deps[0].on_fail = DepFail::Skip;
        b.items["r"].deps[0].on_fail = DepFail::Run;
        assert_eq!(
            plan(&b, &Env::default()),
            vec![block("w", &format!("waiting for #a {word}")), Effect::Skip { item: "s".into(), reason: format!("dependency #a {word}") }, start("r")],
            "{word}"
        );
    }
}

#[test]
fn skips_cascade_over_rounds() {
    let mut b = backlog(&[("a", Failed, &[]), ("b", Queued, &["a"]), ("c", Queued, &["b"])]);
    b.items["b"].deps[0].on_fail = DepFail::Skip;
    b.items["c"].deps[0].on_fail = DepFail::Skip;
    assert_eq!(plan(&b, &Env::default()), vec![Effect::Skip { item: "b".into(), reason: "dependency #a failed".into() }, block("c", "waiting for #b")]);
    b.items["b"].status = Skipped;
    assert_eq!(plan(&b, &Env::default()), vec![Effect::Skip { item: "c".into(), reason: "dependency #b skipped".into() }]);
}

#[test]
fn unmerged_or_waiting_items_do_not_satisfy_dependents() {
    for s in [Queued, Blocked, Running, WaitingForHuman, Merging, MergeConflict] {
        let b = backlog(&[("a", s, &[]), ("b", Queued, &["a"])]);
        assert!(plan(&b, &Env::default()).contains(&block("b", "waiting for #a")), "{s:?}");
    }
}

#[test]
fn max_concurrency_counts_running_items() {
    let mut b = backlog(&[("a", Running, &[]), ("b", Queued, &[]), ("c", Queued, &[])]);
    b.settings.max_concurrency = 2;
    assert_eq!(plan(&b, &Env::default()), vec![start("b")]);
    b.settings.max_concurrency = 1;
    assert_eq!(plan(&b, &Env::default()), vec![]);
}

#[test]
fn items_waiting_for_a_review_free_their_slot_but_keep_their_checkout() {
    let mut b = backlog(&[("a", Running, &[]), ("b", Queued, &[]), ("c", Queued, &[])]);
    b.settings.max_concurrency = 1;
    b.items["a"].lane = Some("backend".into());
    b.items["b"].lane = Some("backend".into());
    assert_eq!(plan(&b, &Env::default()), vec![]);
    // `a` waits for a review: neither max_concurrency nor its lane counts it.
    b.items["a"].awaiting_review = Some("R3".into());
    assert_eq!(plan(&b, &Env::default()), vec![start("b")]);
    // Its checkout stays busy.
    b.items["c"].place = Place::Worktree { id: "coder/a".into() };
    b.items["b"].status = Running;
    assert_eq!(plan(&b, &Env::default()), vec![block("c", "checkout busy (#a in backlog main)")]);
    // Back from the review (changes requested): the backlog may be over its limit for a while,
    // and nothing new starts until it is back under it.
    b.items["a"].awaiting_review = None;
    b.items["c"].place = Place::Worktree { id: "coder/c".into() };
    b.items["c"].status = Queued;
    assert_eq!(plan(&b, &Env::default()), vec![]);
}

#[test]
fn lanes_default_to_one() {
    let mut b = backlog(&[("a", Queued, &[]), ("b", Queued, &[]), ("c", Queued, &[]), ("d", Queued, &[])]);
    for id in ["a", "b", "c"] {
        b.items[id].lane = Some("backend".into());
    }
    assert_eq!(plan(&b, &Env::default()), vec![start("a"), start("d")]);
    b.settings.lanes.insert("backend".into(), 2);
    assert_eq!(plan(&b, &Env::default()), vec![start("a"), start("b"), start("d")]);
    // A running item of the lane counts.
    b.items["a"].status = Running;
    assert_eq!(plan(&b, &Env::default()), vec![start("b"), start("d")]);
}

#[test]
fn one_running_item_per_checkout() {
    let mut b = backlog(&[("a", Queued, &[]), ("b", Queued, &[]), ("c", Queued, &[])]);
    for i in b.items.values_mut() {
        i.place = Place::Main;
    }
    b.items["c"].place = Place::Worktree { id: "coder/x".into() };
    assert_eq!(plan(&b, &Env::default()), vec![start("a"), block("b", "checkout busy (#a in backlog main)"), start("c")]);
    // A running item of this backlog holds it.
    b.items["a"].status = Running;
    b.items["b"].status = Blocked;
    b.items["b"].blocked_by = Some("checkout busy (#a in backlog main)".into());
    assert_eq!(plan(&b, &Env::default()), vec![start("c")]);
    // A Worktree item and a NewWorktree item resolving to the same id collide.
    let mut b = backlog(&[("a", Queued, &[]), ("b", Queued, &[])]);
    b.items["a"].place = Place::NewWorktree { worker: "coder".into(), name: None };
    b.items["b"].place = Place::Worktree { id: "coder/main-a".into() };
    assert_eq!(plan(&b, &Env::default()), vec![start("a"), block("b", "checkout busy (#a in backlog main)")]);
}

#[test]
fn checkouts_busy_in_other_backlogs_block() {
    let b = backlog(&[("a", Queued, &[])]);
    let mut env = Env::default();
    env.busy_checkouts.insert("coder/a".into(), "#z in backlog other".into());
    assert_eq!(plan(&b, &env), vec![block("a", "checkout busy (#z in backlog other)")]);
}

#[test]
fn paused_and_stopped_backlogs_start_nothing() {
    let mut b = backlog(&[("a", Queued, &[]), ("b", Queued, &["a"])]);
    b.state = BacklogState::Paused;
    assert_eq!(plan(&b, &Env::default()), vec![block("b", "waiting for #a")]);
    b.state = BacklogState::Stopped;
    assert_eq!(plan(&b, &Env::default()), vec![]);
}

#[test]
fn budget_pauses_and_slots_yield() {
    let mut b = backlog(&[("a", Queued, &[])]);
    b.settings.budget_usd = Some(5.0);
    let env = Env { spent: 5.5, ..Env::default() };
    assert_eq!(plan(&b, &env), vec![Effect::PauseBacklog { reason: "budget".into() }]);
    b.settings.budget_usd = None;
    b.settings.yield_to_interactive = true;
    assert_eq!(plan(&b, &Env { free_agent_slots: 0, ..Env::default() }), vec![]);
    assert_eq!(plan(&b, &Env { free_agent_slots: 1, ..Env::default() }), vec![start("a")]);
    b.settings.yield_to_interactive = false;
    assert_eq!(plan(&b, &Env { free_agent_slots: 0, ..Env::default() }), vec![start("a")]);
}

#[test]
fn slots_taken_by_earlier_rounds_are_not_offered_again() {
    // Two items could start (max_concurrency 2) but only one slot was free; after round 1 started "a"
    // the driver offers the remaining slots (free minus started) and "b" must wait.
    let mut b = backlog(&[("a", Queued, &[]), ("b", Queued, &[])]);
    b.settings.yield_to_interactive = true;
    b.settings.max_concurrency = 2;
    assert_eq!(plan(&b, &Env { free_agent_slots: 1, ..Env::default() }), vec![start("a")]);
    b.items.get_mut("a").unwrap().status = Running;
    assert_eq!(plan(&b, &Env { free_agent_slots: 0, ..Env::default() }), vec![]);
}

#[test]
fn the_worktree_limit_blocks_new_worktrees() {
    let mut b = backlog(&[("a", Queued, &[]), ("b", Queued, &[])]);
    for i in b.items.values_mut() {
        i.place = Place::NewWorktree { worker: "coder".into(), name: None };
    }
    b.settings.max_worktrees = 1;
    assert_eq!(plan(&b, &Env::default()), vec![start("a"), block("b", "worktree limit")]);
    assert_eq!(plan(&b, &Env { worktrees_open: 1, ..Env::default() }), vec![block("a", "worktree limit"), block("b", "worktree limit")]);
}

#[test]
fn attempt_numbers_continue() {
    let mut b = backlog(&[("a", Queued, &[])]);
    b.items["a"].attempts.push(Attempt { n: 1, run_id: None, started_at: chrono::Utc::now(), ended_at: None, status: AttemptStatus::Failed, error: None, cost_usd: 0.0 });
    assert_eq!(plan(&b, &Env::default()), vec![Effect::Start { item: "a".into(), attempt: 2 }]);
}

#[test]
fn done_waits_for_blocked_items_and_idle_does_not_finish() {
    let mut b = backlog(&[("a", Succeeded, &[])]);
    assert_eq!(b.derived_state(), DerivedState::Idle);
    assert_eq!(plan(&b, &Env::default()), vec![]);
    b.settings.keep_open = false;
    assert_eq!(b.derived_state(), DerivedState::Done);
    assert_eq!(plan(&b, &Env::default()), vec![Effect::Finish]);
    // A blocked item keeps it open.
    let mut b = backlog(&[("a", Failed, &[]), ("b", Blocked, &["a"])]);
    b.settings.keep_open = false;
    b.items["b"].blocked_by = Some("waiting for #a failed".into());
    assert_eq!(b.derived_state(), DerivedState::Active);
    assert_eq!(plan(&b, &Env::default()), vec![]);
}

#[test]
fn cycles_and_unknown_deps_are_found() {
    let ok: BTreeMap<&str, Vec<&str>> = [("a", vec![]), ("b", vec!["a"]), ("c", vec!["a", "b"])].into();
    assert!(check_deps(&ok).is_ok());
    let cyc: BTreeMap<&str, Vec<&str>> = [("a", vec!["c"]), ("b", vec!["a"]), ("c", vec!["b"])].into();
    let e = check_deps(&cyc).unwrap_err();
    assert!(e.starts_with("dependency cycle: ") && e.contains("a") && e.contains("b") && e.contains("c"), "{e}");
    let own: BTreeMap<&str, Vec<&str>> = [("a", vec!["a"])].into();
    assert!(check_deps(&own).unwrap_err().contains("itself"));
    let unknown: BTreeMap<&str, Vec<&str>> = [("a", vec!["zz"])].into();
    assert!(check_deps(&unknown).unwrap_err().contains("unknown item `zz`"));
    // A diamond is not a cycle.
    let diamond: BTreeMap<&str, Vec<&str>> = [("a", vec![]), ("b", vec!["a"]), ("c", vec!["a"]), ("d", vec!["b", "c"])].into();
    assert!(check_deps(&diamond).is_ok());
}

#[test]
fn the_ledger_keeps_the_newest_in_full() {
    let mut b = Backlog::new("p", "main", "t", "t");
    for n in 0..(LEDGER_FULL + 5) {
        b.push_ledger(LedgerEntry { item: format!("i{n}"), title: "t".into(), status: Some(Succeeded), summary: "x".repeat(2000), at: chrono::Utc::now(), note: false });
    }
    assert_eq!(b.ledger.len(), LEDGER_FULL + 5);
    assert!(b.ledger[0].summary.is_empty());
    assert!(b.ledger[4].summary.is_empty());
    assert_eq!(b.ledger[5].summary.len(), MAX_SUMMARY_BYTES);
}

#[test]
fn an_existing_worktree_is_adopted_without_room() {
    let mut b = backlog(&[("a", Queued, &[])]);
    b.items["a"].place = Place::NewWorktree { worker: "coder".into(), name: None };
    b.settings.max_worktrees = 1;
    let mut env = Env { worktrees_open: 1, ..Env::default() };
    assert_eq!(plan(&b, &env), vec![block("a", "worktree limit")]);
    env.worktrees_existing.insert("coder/main-a".into());
    assert_eq!(plan(&b, &env), vec![start("a")]);
}

#[test]
fn a_usage_hold_starts_nothing_and_fails_nothing() {
    // docs/design/usage-limits.md section 6.6: queued items wait, running ones keep running.
    let mut b = backlog(&[("a", Running, &[]), ("b", Queued, &[]), ("c", Queued, &[])]);
    b.settings.max_concurrency = 3;
    let held = Env { usage_held: true, ..Env::default() };
    assert_eq!(plan(&b, &held), vec![]);
    assert_eq!(plan(&b, &Env::default()), vec![start("b"), start("c")]);
    b.items.get_mut("a").unwrap().status = Queued;
    b.items.get_mut("b").unwrap().status = Running;
    assert_eq!(plan(&b, &held), vec![]);
}

use super::*;
use std::time::Duration as StdDuration;

fn temp_dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!("forge-usage-hold-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn limit_in(ms: i64) -> UsageLimit {
    UsageLimit { scope: LimitScope::FiveHour, resets_at: Some(Utc::now() + Duration::milliseconds(ms)), tz: None, message: "You've hit your 5-hour limit".into() }
}

fn ok() -> Result<AgentResult, AgentError> {
    Ok(AgentResult::default())
}

fn limited(ms: i64) -> Result<AgentResult, AgentError> {
    Err(AgentError::UsageLimit { limit: limit_in(ms), partial: None })
}

fn nobody() -> HitBy {
    HitBy::default()
}

/// Polls `cond` until it holds (30 s at most, only so a hang ends in a clear failure).
async fn wait_for(mut cond: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + StdDuration::from_secs(30);
    while !cond() {
        assert!(std::time::Instant::now() < deadline, "condition not reached in time");
        tokio::time::sleep(StdDuration::from_millis(5)).await;
    }
}

/// A limit hold whose `until` is `ms` ahead (set directly: the margin and floor would keep it
/// at least a minute away).
fn hold_for(h: &UsageHold, ms: i64) {
    h.record_limit(&limit_in(0), nobody());
    let mut g = h.inner.lock().unwrap();
    if let State::Held(hold) = &mut g.state {
        hold.until = Utc::now() + Duration::milliseconds(ms);
    }
    drop(g);
    h.version.send_modify(|v| *v += 1);
}

async fn gate(h: &Arc<UsageHold>) -> Gate {
    h.wait_clear(Waiter::AgentNode, &CancellationToken::new(), |_| {}).await.unwrap()
}

#[tokio::test]
async fn no_hold_opens_at_once() {
    let d = Dir(temp_dir());
    let h = UsageHold::open(&d.0, DEFAULT_BACKOFF);
    assert!(matches!(gate(&h).await, Gate::Open));
    assert!(h.view().hold.is_none());
    assert!(!d.0.join(FILE).exists());
}

#[tokio::test]
async fn waiters_block_then_exactly_one_probes_and_its_success_opens_everyone() {
    let d = Dir(temp_dir());
    let h = UsageHold::open(&d.0, DEFAULT_BACKOFF);
    hold_for(&h, 2000);
    assert!(h.view().blocks_new_work(Utc::now()));
    let mut tasks = Vec::new();
    for _ in 0..3 {
        let h = h.clone();
        tasks.push(tokio::spawn(async move { h.wait_clear(Waiter::AgentNode, &CancellationToken::new(), |_| {}).await.unwrap() }));
    }
    wait_for(|| h.view().waiting.agent_nodes == 3).await;
    assert_eq!(h.view().waiting.agent_nodes, 3);
    // After the lapse: one probe, the others wait for its verdict.
    wait_for(|| tasks.iter().any(|t| t.is_finished())).await;
    let finished: Vec<_> = tasks.iter().filter(|t| t.is_finished()).collect();
    assert_eq!(finished.len(), 1);
    assert!(h.view().probing);
    let mut probe = None;
    let mut rest = Vec::new();
    for t in tasks {
        if t.is_finished() {
            probe = Some(t.await.unwrap());
        } else {
            rest.push(t);
        }
    }
    let probe = probe.unwrap();
    assert!(probe.is_probe());
    assert!(h.report(probe, &ok(), nobody()).is_none());
    assert!(h.view().hold.is_none());
    for t in rest {
        assert!(matches!(tokio::time::timeout(StdDuration::from_secs(2), t).await.unwrap().unwrap(), Gate::Open));
    }
    assert_eq!(h.view().waiting, WaitCounts::default());
    assert!(!d.0.join(FILE).exists());
}

#[tokio::test]
async fn wait_not_held_returns_at_lapse_and_while_probing_and_never_probes() {
    let d = Dir(temp_dir());
    let h = UsageHold::open(&d.0, DEFAULT_BACKOFF);
    hold_for(&h, 200);
    let started = std::time::Instant::now();
    let mut waits = 0;
    h.wait_not_held(Waiter::AgentNode, &CancellationToken::new(), |_| waits += 1).await.unwrap();
    assert!(started.elapsed() >= StdDuration::from_millis(150));
    assert!(waits >= 1);
    // Lapsed, not probing: wait_not_held didn't claim it.
    let v = h.view();
    assert!(v.lapsed && !v.probing);
    let probe = gate(&h).await;
    assert!(probe.is_probe());
    // While the probe is out, wait_not_held returns at once.
    tokio::time::timeout(StdDuration::from_secs(30), h.wait_not_held(Waiter::AgentNode, &CancellationToken::new(), |_| {})).await.unwrap().unwrap();
    drop(probe);
}

#[tokio::test]
async fn a_probe_that_hits_the_limit_again_renews_the_hold_with_a_floor() {
    let d = Dir(temp_dir());
    let h = UsageHold::open(&d.0, DEFAULT_BACKOFF);
    hold_for(&h, 0);
    let probe = gate(&h).await;
    assert!(probe.is_probe());
    // The CLI names a time already past: the floor after a failed probe applies (5 min).
    h.report(probe, &limited(-60_000), nobody());
    let v = h.view();
    let hold = v.hold.clone().unwrap();
    assert_eq!(hold.failed_probes, 1);
    assert!(!v.probing);
    assert!(hold.until >= Utc::now() + Duration::minutes(4));
    assert!(v.blocks_new_work(Utc::now()));
}

#[tokio::test]
async fn a_failed_or_cancelled_probe_and_a_dropped_guard_hand_the_probe_on() {
    let d = Dir(temp_dir());
    let h = UsageHold::open(&d.0, DEFAULT_BACKOFF);
    hold_for(&h, 0);
    for result in [Err(AgentError::Failed("boom".into())), Err(AgentError::Cancelled)] {
        let probe = gate(&h).await;
        assert!(probe.is_probe());
        assert!(h.report(probe, &result, nobody()).is_none());
        let v = h.view();
        assert!(v.lapsed && !v.probing && v.hold.is_some());
    }
    let probe = gate(&h).await;
    drop(probe);
    assert!(h.view().lapsed);
    assert!(gate(&h).await.is_probe());
}

#[tokio::test]
async fn missing_session_hands_the_gate_back_to_the_same_caller() {
    let d = Dir(temp_dir());
    let h = UsageHold::open(&d.0, DEFAULT_BACKOFF);
    hold_for(&h, 0);
    let probe = gate(&h).await;
    let back = h.report(probe, &Err(AgentError::MissingSession("gone".into())), nobody()).unwrap();
    assert!(back.is_probe());
    assert!(h.view().probing);
    // Nobody else gets a probe meanwhile.
    let other = tokio::time::timeout(StdDuration::from_millis(100), gate(&h)).await;
    assert!(other.is_err());
    assert!(h.report(back, &ok(), nobody()).is_none());
    assert!(h.view().hold.is_none());
}

#[tokio::test]
async fn blocks_new_work_until_lapse_and_while_probing() {
    let d = Dir(temp_dir());
    let h = UsageHold::open(&d.0, DEFAULT_BACKOFF);
    assert!(!h.blocks_new_work());
    hold_for(&h, 60_000);
    assert!(h.blocks_new_work());
    h.resume_now("alice");
    assert!(!h.blocks_new_work());
    let probe = gate(&h).await;
    assert!(h.blocks_new_work());
    h.report(probe, &ok(), nobody());
    assert!(!h.blocks_new_work());
}

#[test]
fn a_later_limit_extends_an_earlier_one_does_not() {
    let d = Dir(temp_dir());
    let h = UsageHold::open(&d.0, DEFAULT_BACKOFF);
    h.record_limit(&limit_in(3_600_000), nobody());
    let first = h.view().hold.unwrap();
    let mut weekly = limit_in(7_200_000);
    weekly.scope = LimitScope::Weekly;
    h.record_limit(&weekly, nobody());
    let second = h.view().hold.unwrap();
    assert!(second.until > first.until);
    assert_eq!(second.scope, Some(LimitScope::Weekly));
    assert_eq!(second.since, first.since);
    h.record_limit(&limit_in(60_000), nobody());
    assert_eq!(h.view().hold.unwrap().until, second.until);
    // The margin is added to the reset time.
    assert!(first.until >= first.resets_at.unwrap() + MARGIN);
}

#[test]
fn an_unknown_reset_uses_the_backoff() {
    let d = Dir(temp_dir());
    let h = UsageHold::open(&d.0, StdDuration::from_secs(600));
    h.record_limit(&UsageLimit { scope: LimitScope::Other, resets_at: None, tz: None, message: "Usage limit reached".into() }, nobody());
    let until = h.view().hold.unwrap().until;
    assert!(until >= Utc::now() + Duration::minutes(9) && until <= Utc::now() + Duration::minutes(11));
}

#[test]
fn manual_holds_are_validated() {
    let d = Dir(temp_dir());
    let h = UsageHold::open(&d.0, DEFAULT_BACKOFF);
    assert!(h.hold_until(Utc::now() - Duration::minutes(1), None, "alice").is_err());
    assert!(h.hold_until(Utc::now() + Duration::days(15), None, "alice").is_err());
    let v = h.hold_until(Utc::now() + Duration::hours(2), Some("upgrade".into()), "alice").unwrap();
    let hold = v.hold.unwrap();
    assert_eq!((hold.reason, hold.by.as_deref(), hold.message.as_str()), (HoldReason::Manual, Some("alice"), "upgrade"));
    // A later limit extends it.
    h.record_limit(&limit_in(3 * 3_600_000), nobody());
    assert_eq!(h.view().hold.unwrap().reason, HoldReason::Limit);
    // Resume now lapses it.
    assert!(h.resume_now("bob").lapsed);
}

#[tokio::test]
async fn the_hold_survives_a_restart_and_a_lapsed_one_lets_the_next_session_probe() {
    let d = Dir(temp_dir());
    {
        let h = UsageHold::open(&d.0, DEFAULT_BACKOFF);
        h.record_limit(&limit_in(3_600_000), HitBy { run_id: Some("r1".into()), ..Default::default() });
    }
    let h = UsageHold::open(&d.0, DEFAULT_BACKOFF);
    let v = h.view();
    assert!(v.blocks_new_work(Utc::now()));
    assert_eq!(v.hold.as_ref().unwrap().hit_by.as_ref().unwrap().run_id.as_deref(), Some("r1"));
    h.resume_now("alice");
    drop(h);
    let h = UsageHold::open(&d.0, DEFAULT_BACKOFF);
    assert!(h.view().lapsed);
    let probe = gate(&h).await;
    assert!(probe.is_probe());
    h.report(probe, &ok(), nobody());
    assert!(!d.0.join(FILE).exists());
}

#[tokio::test]
async fn cancel_ends_both_waits() {
    let d = Dir(temp_dir());
    let h = UsageHold::open(&d.0, DEFAULT_BACKOFF);
    hold_for(&h, 60_000);
    let cancel = CancellationToken::new();
    let (h1, c1) = (h.clone(), cancel.clone());
    let a = tokio::spawn(async move { h1.wait_clear(Waiter::Chat, &c1, |_| {}).await.map(|_| ()) });
    let (h2, c2) = (h.clone(), cancel.clone());
    let b = tokio::spawn(async move { h2.wait_not_held(Waiter::AgentNode, &c2, |_| {}).await });
    wait_for(|| { let v = h.view(); (v.waiting.chats, v.waiting.agent_nodes) == (1, 1) }).await;
    let v = h.view();
    assert_eq!((v.waiting.chats, v.waiting.agent_nodes), (1, 1));
    cancel.cancel();
    assert_eq!(a.await.unwrap(), Err(Cancelled));
    assert_eq!(b.await.unwrap(), Err(Cancelled));
    assert_eq!(h.view().waiting, WaitCounts::default());
    assert!(h.view().hold.is_some());
}

#[tokio::test]
async fn an_open_session_that_hits_the_limit_records_it_and_others_wait() {
    let d = Dir(temp_dir());
    let h = UsageHold::open(&d.0, DEFAULT_BACKOFF);
    let g = gate(&h).await;
    assert!(h.report(g, &limited(3_600_000), HitBy { chat: Some("demo".into()), ..Default::default() }).is_none());
    let mut rx = h.subscribe();
    assert!(rx.borrow_and_update().blocks_new_work(Utc::now()));
    assert!(tokio::time::timeout(StdDuration::from_millis(100), gate(&h)).await.is_err());
    assert_eq!(h.view().hold.unwrap().hit_by.unwrap().describe(), "Prime of `demo`");
}

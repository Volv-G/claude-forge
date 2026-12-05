use super::*;
use std::sync::atomic::{AtomicU32, Ordering};

fn allowed() -> Vec<String> {
    ["haiku", "sonnet", "opus"].iter().map(|s| s.to_string()).collect()
}

fn dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("forge-advisor-{tag}-{}-{}", std::process::id(), rand::random::<u32>()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn request() -> AdviceRequest {
    AdviceRequest {
        task: "fix the failing test".into(),
        kind: AdviceSubject::WorkerTurn { worker: "coder".into(), type_id: Some("coder".into()) },
        role_summary: "You are a coder".into(),
        attempt: 0,
        round: None,
        session_model: None,
        history: vec![],
        allowed: allowed(),
        floor: None,
    }
}

fn ask(mode: SelectionMode, request: AdviceRequest) -> Ask {
    Ask {
        project: "demo".into(),
        subject_key: "worker:demo/coder".into(),
        subject: request.kind.clone(),
        mode,
        request,
        fallback_model: Some("sonnet".into()),
        effort: None,
        run_id: Some("r1".into()),
        exec_id: Some("a#1".into()),
    }
}

/// An advisor that answers with a fixed model after an optional delay, counting its calls.
struct Fixed {
    model: &'static str,
    difficulty: u8,
    delay: Duration,
    fail: bool,
    calls: Arc<AtomicU32>,
}

impl Fixed {
    fn new(model: &'static str) -> (Arc<Fixed>, Arc<AtomicU32>) {
        let calls = Arc::new(AtomicU32::new(0));
        (Arc::new(Fixed { model, difficulty: 3, delay: Duration::ZERO, fail: false, calls: calls.clone() }), calls)
    }
}

impl ModelAdvisor for Fixed {
    fn name(&self) -> &str {
        "fixed"
    }
    fn advise(&self, _: &AdviceRequest) -> anyhow::Result<Advice> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(self.delay);
        if self.fail {
            anyhow::bail!("boom");
        }
        Ok(Advice { difficulty: self.difficulty, model: self.model.into(), effort: None, confidence: 0.9, reason: "because".into() })
    }
}

fn advisor(a: Arc<dyn ModelAdvisor>, timeout: Option<Duration>, d: &std::path::Path) -> Arc<Advisor> {
    Arc::new(Advisor::new(a, timeout, DecisionLog::new(d)))
}

#[test]
fn levels_and_models_map_both_ways() {
    let a = allowed();
    assert_eq!([1, 2, 3, 4, 5].map(|d| model_for(&a, d).unwrap()), ["haiku", "sonnet", "sonnet", "opus", "opus"]);
    assert_eq!([level_of(&a, "haiku"), level_of(&a, "sonnet"), level_of(&a, "opus"), level_of(&a, "x")], [Some(1), Some(3), Some(5), None]);
    assert_eq!(model_for(&["only".to_string()], 5).as_deref(), Some("only"));
    assert_eq!(model_for(&[], 3), None);
}

#[test]
fn the_rules_advisor_follows_length_rounds_retries_and_history() {
    let r = RulesAdvisor;
    let ask_for = |f: &dyn Fn(&mut AdviceRequest)| {
        let mut q = request();
        f(&mut q);
        r.advise(&q).unwrap()
    };
    assert_eq!(ask_for(&|_| {}).model, "haiku", "a short task");
    assert_eq!(ask_for(&|q| q.task = "x".repeat(2000)).model, "sonnet");
    assert_eq!(ask_for(&|q| q.task = "x".repeat(5000)).model, "opus");
    assert_eq!(ask_for(&|q| q.kind = AdviceSubject::PrimeTurn).model, "opus");
    // a retry and later loop rounds escalate
    assert!(ask_for(&|q| q.attempt = 1).difficulty > ask_for(&|_| {}).difficulty);
    assert!(ask_for(&|q| q.round = Some(3)).difficulty > ask_for(&|q| q.round = Some(2)).difficulty);
    // a failure on the current model escalates; five clean turns try cheaper
    let past = |ok: bool, retries: u32| PastOutcome { model: Some("sonnet".into()), effort: None, ok, retries, cost: 0.1 };
    let base = ask_for(&|q| q.task = "x".repeat(2000)).difficulty;
    assert_eq!(ask_for(&|q| {
        q.task = "x".repeat(2000);
        q.history = vec![past(false, 0)];
    }).difficulty, base + 1);
    assert_eq!(ask_for(&|q| {
        q.task = "x".repeat(2000);
        q.history = (0..5).map(|_| past(true, 0)).collect();
    }).difficulty, base - 1);
    assert!(r.advise(&AdviceRequest { allowed: vec![], ..request() }).is_err());
    assert!(!ask_for(&|_| {}).reason.is_empty());
}

#[tokio::test]
async fn off_resolves_auto_to_the_middle_model_without_a_call() {
    let d = dir("off");
    let (a, calls) = Fixed::new("opus");
    let adv = advisor(a, None, &d);
    let v = adv.decide(ask(SelectionMode::Off, request())).await;
    assert_eq!((v.model.as_deref(), v.source, v.advice_id), (Some("sonnet"), ModelSource::Default, None));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(!adv.log().path("demo").exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test]
async fn auto_applies_the_advice_bounded_by_allowed_models_and_the_floor() {
    let d = dir("auto");
    let (a, calls) = Fixed::new("haiku");
    let adv = advisor(a, None, &d);
    let v = adv.decide(ask(SelectionMode::Auto, request())).await;
    assert_eq!((v.model.as_deref(), v.source), (Some("haiku"), ModelSource::Advisor));
    assert!(v.advice_id.is_some());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // the floor: never below sonnet
    let v = adv.decide(ask(SelectionMode::Auto, AdviceRequest { floor: Some("sonnet".into()), ..request() })).await;
    assert_eq!(v.model.as_deref(), Some("sonnet"));
    // a model that isn't allowed: the fallback, logged as such
    let (bad, _) = Fixed::new("gpt-5");
    let adv2 = advisor(bad, None, &d);
    let v = adv2.decide(ask(SelectionMode::Auto, request())).await;
    assert_eq!((v.model.as_deref(), v.source), (Some("sonnet"), ModelSource::Default));
    let log = std::fs::read_to_string(adv2.log().path("demo")).unwrap();
    assert!(log.contains("which isn't allowed"), "{log}");
    // an effort the chosen model doesn't support is not applied
    struct WithEffort;
    impl ModelAdvisor for WithEffort {
        fn name(&self) -> &str {
            "effort"
        }
        fn advise(&self, _: &AdviceRequest) -> anyhow::Result<Advice> {
            Ok(Advice { difficulty: 1, model: "haiku".into(), effort: Some("high".into()), confidence: 1.0, reason: String::new() })
        }
    }
    let v = advisor(Arc::new(WithEffort), None, &d).decide(ask(SelectionMode::Auto, request())).await;
    assert_eq!((v.model.as_deref(), v.effort), (Some("haiku"), None));
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test]
async fn a_slow_failing_or_panicking_advisor_falls_back_and_never_fails_the_turn() {
    let d = dir("fallback");
    // slower than the timeout
    let (slow, _) = {
        let calls = Arc::new(AtomicU32::new(0));
        (Arc::new(Fixed { model: "opus", difficulty: 5, delay: Duration::from_millis(600), fail: false, calls: calls.clone() }), calls)
    };
    let adv = advisor(slow, Some(Duration::from_millis(50)), &d);
    let started = Instant::now();
    let v = adv.decide(ask(SelectionMode::Auto, request())).await;
    assert!(started.elapsed() < Duration::from_millis(500), "the turn must not wait for a slow advisor");
    assert_eq!((v.model.as_deref(), v.source), (Some("sonnet"), ModelSource::Default));
    let line = std::fs::read_to_string(adv.log().path("demo")).unwrap();
    assert!(line.contains("took longer than"), "{line}");
    // an error
    let failing = Arc::new(Fixed { model: "opus", difficulty: 5, delay: Duration::ZERO, fail: true, calls: Arc::new(AtomicU32::new(0)) });
    let v = advisor(failing, None, &d).decide(ask(SelectionMode::Auto, request())).await;
    assert_eq!(v.model.as_deref(), Some("sonnet"));
    // a panic
    struct Panics;
    impl ModelAdvisor for Panics {
        fn name(&self) -> &str {
            "panics"
        }
        fn advise(&self, _: &AdviceRequest) -> anyhow::Result<Advice> {
            panic!("advisor blew up")
        }
    }
    let v = advisor(Arc::new(Panics), None, &d).decide(ask(SelectionMode::Auto, request())).await;
    assert_eq!(v.model.as_deref(), Some("sonnet"));
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test]
async fn advise_mode_never_delays_the_turn_and_logs_the_decision_when_it_arrives() {
    let d = dir("advise");
    let calls = Arc::new(AtomicU32::new(0));
    let slow = Arc::new(Fixed { model: "opus", difficulty: 5, delay: Duration::from_millis(400), fail: false, calls: calls.clone() });
    let adv = advisor(slow, None, &d);
    let started = Instant::now();
    let v = adv.decide(ask(SelectionMode::Advise, request())).await;
    assert!(started.elapsed() < Duration::from_millis(200), "shadow mode must not wait: {:?}", started.elapsed());
    // the turn runs with the `off` resolution, linked to the decision it will get
    assert_eq!((v.model.as_deref(), v.source), (Some("sonnet"), ModelSource::Default));
    let id = v.advice_id.clone().unwrap();
    for _ in 0..100 {
        if adv.log().path("demo").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let tail = adv.log().tail("demo");
    assert_eq!(tail.len(), 1);
    let (key, dec) = &tail[0];
    assert_eq!((key.as_str(), dec.id.as_str(), dec.mode), ("worker:demo/coder", id.as_str(), SelectionMode::Advise));
    // what the advisor said is recorded, what was used is the `off` model
    assert_eq!(dec.advice.as_ref().unwrap().model, "opus");
    assert_eq!((dec.applied.model.as_deref(), dec.applied.source), (Some("sonnet"), ModelSource::Default));
    assert!(dec.switched, "the advice differed from what ran");
    assert_eq!(dec.run_id.as_deref(), Some("r1"));
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test]
async fn a_resumed_session_keeps_its_model_unless_the_advice_is_far_away_and_is_asked_only_when_needed() {
    let d = dir("sticky");
    let (a, calls) = Fixed::new("opus"); // difficulty 3 (sonnet level), model opus
    let adv = advisor(a, None, &d);
    let resumed = |attempt: u32, round: Option<u32>| AdviceRequest { session_model: Some("haiku".into()), attempt, round, ..request() };
    // an ordinary turn of a resumed session: no call, the session's model stays (auto mode)
    let v = adv.decide(ask(SelectionMode::Auto, resumed(0, None))).await;
    assert_eq!((v.model.as_deref(), v.advice_id), (Some("haiku"), None));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    // a retry asks; opus (5) is 4 levels from haiku (1): switch
    let v = adv.decide(ask(SelectionMode::Auto, resumed(1, None))).await;
    assert_eq!(v.model.as_deref(), Some("opus"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // round 2 asks too; advice sonnet (3) is 2 levels from haiku: switch; but from a sonnet session an opus advice (2 levels) switches, a haiku-to-sonnet (2) does too
    let near = Fixed { model: "sonnet", difficulty: 2, delay: Duration::ZERO, fail: false, calls: Arc::new(AtomicU32::new(0)) };
    let adv2 = advisor(Arc::new(near), None, &d);
    // sonnet is level 3; the session is on opus (5): 2 apart, so it switches; on haiku (1) 2 apart too
    let v = adv2.decide(ask(SelectionMode::Auto, AdviceRequest { session_model: Some("opus".into()), round: Some(2), ..request() })).await;
    assert_eq!(v.model.as_deref(), Some("sonnet"));
    // a session on sonnet and advice haiku (2 apart): switch; a one-level difference would stay (covered by level math)
    let low = Fixed { model: "haiku", difficulty: 1, delay: Duration::ZERO, fail: false, calls: Arc::new(AtomicU32::new(0)) };
    let v = advisor(Arc::new(low), None, &d).decide(ask(SelectionMode::Auto, AdviceRequest { session_model: Some("sonnet".into()), round: Some(2), ..request() })).await;
    assert_eq!(v.model.as_deref(), Some("haiku"));
    // with five models, neighbours are one level apart: the session stays
    let five: Vec<String> = ["a", "b", "c", "d", "e"].iter().map(|s| s.to_string()).collect();
    let step = Fixed { model: "c", difficulty: 3, delay: Duration::ZERO, fail: false, calls: Arc::new(AtomicU32::new(0)) };
    let v = advisor(Arc::new(step), None, &d).decide(ask(SelectionMode::Auto, AdviceRequest { session_model: Some("b".into()), round: Some(2), allowed: five, ..request() })).await;
    assert_eq!(v.model.as_deref(), Some("b"));
    // shadow mode of a resumed session without a reason to ask: no call and nothing logged
    let (a3, calls3) = Fixed::new("opus");
    let v = advisor(a3, None, &d).decide(ask(SelectionMode::Advise, resumed(0, None))).await;
    assert_eq!((v.model.as_deref(), v.advice_id), (Some("sonnet"), None));
    assert_eq!(calls3.load(Ordering::SeqCst), 0);
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test]
async fn the_history_ring_collects_outcomes_is_seeded_from_the_log_and_the_log_rotates() {
    let d = dir("history");
    let (a, _) = Fixed::new("sonnet");
    let adv = advisor(a, None, &d);
    let v = adv.decide(ask(SelectionMode::Auto, request())).await;
    let id = v.advice_id.unwrap();
    assert!(adv.history().completed("worker:demo/coder").is_empty(), "no outcome yet");
    assert_eq!(adv.history().last_model("worker:demo/coder").as_deref(), Some("sonnet"));
    adv.outcome("worker:demo/coder", &id, false, 2, 0.5);
    let done = adv.history().completed("worker:demo/coder");
    assert_eq!((done.len(), done[0].ok, done[0].retries, done[0].cost), (1, false, 2, 0.5));
    // a ring of 20
    for _ in 0..25 {
        adv.decide(ask(SelectionMode::Auto, request())).await;
    }
    assert!(adv.history().rings_len("worker:demo/coder") <= 20);
    // a fresh advisor is seeded from the log tail
    let fresh = advisor(Fixed::new("sonnet").0, None, &d);
    assert_eq!(fresh.history().last_model("worker:demo/coder"), None);
    fresh.seed(&["demo".to_string()]);
    assert_eq!(fresh.history().last_model("worker:demo/coder").as_deref(), Some("sonnet"));
    // lines older than 90 days are dropped
    let old = Decision { ts: chrono::Utc::now() - chrono::Duration::days(100), ..fresh.log().tail("demo")[0].1.clone() };
    fresh.log().append("demo", &old).unwrap();
    let before = fresh.log().tail("demo").len();
    fresh.log().prune("demo");
    assert_eq!(fresh.log().tail("demo").len(), before - 1);
    // a bad project id is refused, not written
    assert!(fresh.log().append("../evil", &old).is_err());
    let _ = std::fs::remove_dir_all(&d);
}

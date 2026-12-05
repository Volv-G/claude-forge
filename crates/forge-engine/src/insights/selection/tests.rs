use super::*;
use chrono::TimeZone;
use serde_json::json;
use std::collections::HashMap;

fn decision(i: usize, mode: &str, advised: &str, ran: &str, difficulty: u8, source: &str) -> Decision {
    serde_json::from_value::<Decision>(json!({
        "id": format!("d{i}"), "ts": Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap(), "advisor": "rules", "mode": mode,
        "subject": {"kind": "worker_turn", "worker": "coder", "type": "coder"},
        "advice": {"difficulty": difficulty, "model": advised}, "applied": {"model": ran, "source": source}, "switched": false,
    }))
    .map(|d| Decision { project: "demo".into(), ..d })
    .unwrap()
}

fn outcome(ok: bool, cost: f64) -> Outcome {
    Outcome { ok, retries: if ok { 0 } else { 1 }, cost_usd: cost, wall_ms: 1000, round: 1, model: None }
}

fn modes(m: &str) -> BTreeMap<String, String> {
    [("demo".to_string(), m.to_string())].into()
}

#[test]
fn groups_by_advisor_mode_and_difficulty_with_outcome_averages() {
    let ds = vec![decision(1, "auto", "opus", "opus", 5, "advisor"), decision(2, "auto", "opus", "opus", 5, "advisor"), decision(3, "auto", "haiku", "haiku", 1, "advisor"), decision(4, "advise", "opus", "sonnet", 5, "default")];
    let mut os = HashMap::new();
    os.insert("d1".to_string(), outcome(true, 2.0));
    os.insert("d2".to_string(), outcome(false, 4.0));
    os.insert("d3".to_string(), outcome(true, 0.1));
    // d4 has no outcome yet: counted as a decision, not as joined
    let s = evaluate(&ds, &os, &modes("auto"));
    assert_eq!((s.decisions, s.joined), (4, 3));
    let g = s.groups.iter().find(|g| g.difficulty == 5).unwrap();
    assert_eq!((g.decisions, g.success_rate, g.retries_avg, g.cost_avg_usd, g.wall_ms_avg), (2, 0.5, 0.5, 3.0, 1000.0));
    assert_eq!(s.groups.len(), 2);
}

/// `n` shadow decisions: the advice said haiku, sonnet ran; and `n` auto decisions where haiku actually ran (the evidence).
fn shadow_world(n: usize, haiku_ok: bool, sonnet_cost: f64, haiku_cost: f64) -> (Vec<Decision>, HashMap<String, Outcome>) {
    let mut ds = vec![];
    let mut os = HashMap::new();
    for i in 0..n {
        ds.push(decision(i, "advise", "haiku", "sonnet", 2, "default"));
        os.insert(format!("d{i}"), outcome(true, sonnet_cost));
        ds.push(decision(1000 + i, "auto", "haiku", "haiku", 2, "advisor"));
        os.insert(format!("d{}", 1000 + i), outcome(haiku_ok, haiku_cost));
    }
    (ds, os)
}

#[test]
fn an_advise_project_graduates_only_with_enough_decisions_safe_success_and_a_saving() {
    // 30 shadow decisions, the cheaper model did as well and cost less: suggest auto
    let (ds, os) = shadow_world(30, true, 1.0, 0.2);
    let p = &evaluate(&ds, &os, &modes("advise")).projects[0];
    assert_eq!((p.shadow_decisions, p.advice_cheaper, p.advice_cheaper_observed), (30, 30, 30));
    assert_eq!((p.success_actual, p.success_under_advice), (1.0, 1.0));
    assert!((p.saving_usd.estimate - 24.0).abs() < 1e-9, "{:?}", p.saving_usd);
    assert_eq!(p.suggestion.as_deref(), Some("auto"));
    assert!(p.suggestion_why.as_deref().unwrap().contains("saved $24.00"));
    // not in advise mode: no suggestion
    assert_eq!(evaluate(&ds, &os, &modes("off")).projects[0].suggestion, None);
    // 29 decisions are too few
    let (ds, os) = shadow_world(29, true, 1.0, 0.2);
    assert_eq!(evaluate(&ds, &os, &modes("advise")).projects[0].suggestion, None);
    // the cheaper model failed: success under the advice is lower by more than 5 points
    let (ds, os) = shadow_world(30, false, 1.0, 0.2);
    let p = &evaluate(&ds, &os, &modes("advise")).projects[0];
    assert_eq!((p.success_actual, p.success_under_advice), (1.0, 0.0));
    assert_eq!(p.suggestion, None);
    // no saving (the cheaper model cost more): none
    let (ds, os) = shadow_world(30, true, 0.2, 1.0);
    assert_eq!(evaluate(&ds, &os, &modes("advise")).projects[0].suggestion, None);
    // nothing is known of the cheaper model: as it went, no saving counted
    let (mut ds, mut os) = shadow_world(30, true, 1.0, 0.2);
    ds.retain(|d| d.mode == "advise");
    os.retain(|k, _| ds.iter().any(|d| &d.id == k));
    let p = &evaluate(&ds, &os, &modes("advise")).projects[0];
    assert_eq!((p.advice_cheaper, p.advice_cheaper_observed, p.saving_usd.estimate), (30, 0, 0.0));
    assert_eq!(p.suggestion, None);
}

#[test]
fn the_saving_has_an_interval_that_widens_with_the_spread() {
    let flat = interval_total(&[1.0, 1.0, 1.0, 1.0]);
    assert_eq!((flat.estimate, flat.low, flat.high), (4.0, 4.0, 4.0));
    let spread = interval_total(&[0.0, 2.0, 0.0, 2.0]);
    assert!(spread.low < spread.estimate && spread.high > spread.estimate);
    let one = interval_total(&[3.0]);
    assert_eq!((one.low, one.high), (3.0, 3.0));
}

#[test]
fn an_auto_project_is_sent_back_to_advise_when_it_does_worse_than_the_baseline() {
    let mut ds = vec![];
    let mut os = HashMap::new();
    // baseline: 10 shadow decisions that all went well and cost 1.0
    for i in 0..10 {
        ds.push(decision(i, "advise", "sonnet", "sonnet", 3, "default"));
        os.insert(format!("d{i}"), outcome(true, 1.0));
    }
    // 30 auto decisions: half failed
    for i in 0..30 {
        ds.push(decision(100 + i, "auto", "haiku", "haiku", 3, "advisor"));
        os.insert(format!("d{}", 100 + i), outcome(i % 2 == 0, 0.5));
    }
    let p = &evaluate(&ds, &os, &modes("auto")).projects[0];
    assert_eq!((p.auto_decisions, p.suggestion.as_deref()), (30, Some("advise")));
    assert!(p.suggestion_why.as_deref().unwrap().contains("50%"));
    // doing as well and costing less: stay
    let mut os2 = os.clone();
    for i in 0..30 {
        os2.insert(format!("d{}", 100 + i), outcome(true, 0.5));
    }
    assert_eq!(evaluate(&ds, &os2, &modes("auto")).projects[0].suggestion, None);
    // no baseline to compare with: no suggestion
    let only_auto: Vec<Decision> = ds.iter().filter(|d| d.mode == "auto").cloned().collect();
    assert_eq!(evaluate(&only_auto, &os, &modes("auto")).projects[0].suggestion, None);
}

#[test]
fn switched_decisions_and_the_log_reader() {
    let mut d = decision(1, "auto", "opus", "opus", 5, "advisor");
    d.switched = true;
    let os: HashMap<_, _> = [("d1".to_string(), outcome(true, 3.0))].into();
    let p = &evaluate(&[d], &os, &modes("auto")).projects[0];
    assert_eq!((p.switched, p.switched_cost_usd), (1, 3.0));
    // the reader keeps decisions of the window and skips garbage
    let dir = std::env::temp_dir().join(format!("forge-selection-{}-{}", std::process::id(), rand::random::<u32>()));
    std::fs::create_dir_all(&dir).unwrap();
    let line = |day: u32| json!({"id": format!("x{day}"), "ts": Utc.with_ymd_and_hms(2026, 12, day, 0, 0, 0).unwrap(), "advisor": "rules", "mode": "advise", "subject": {"kind": "prime_turn"}, "advice": null, "applied": {"model": null, "source": "default"}}).to_string();
    std::fs::write(dir.join("log.jsonl"), format!("{}\nnot json\n{}\n", line(1), line(20))).unwrap();
    let got = read_decisions(&dir.join("log.jsonl"), "demo", Utc.with_ymd_and_hms(2026, 11, 28, 0, 0, 0).unwrap(), Utc.with_ymd_and_hms(2026, 12, 5, 0, 0, 0).unwrap());
    assert_eq!(got.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["x1"]);
    assert_eq!(got[0].project, "demo");
    let _ = std::fs::remove_dir_all(&dir);
}

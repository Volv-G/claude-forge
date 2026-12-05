use super::*;
use crate::insights::aggregate::*;
use crate::types::usage::Tokens;
use chrono::{Duration, TimeZone};

/// An empty report over exactly one week (so per-week scaling is 1).
fn report() -> Report {
    let from = Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap();
    Report {
        created_at: from,
        window: (from, from + Duration::days(7)),
        scope: vec!["demo".into()],
        truncation: Truncation::default(),
        executions_scanned: 0,
        chat_turns_scanned: 0,
        log_bytes_scanned: 0,
        headline: Metrics { cost_usd: 10.0, tokens: Tokens { input: 1_000_000, output: 0, cache_read: 0, cache_creation: 0 }, ..Default::default() },
        groups: Groups::default(),
        repeated_reads: vec![],
        long_outputs: vec![],
        node_rounds: vec![],
        slow_tasks: vec![],
        prompt_sizes: vec![],
        context_stats: vec![],
        roles: vec![],
        model_selection: Default::default(),
    }
}

fn group(key: &str, m: Metrics) -> Group {
    Group { key: key.into(), metrics: m, evidence: vec![format!("#/runs/r1?exec={key}")] }
}

fn kinds(fs: &[Finding]) -> Vec<FindingKind> {
    fs.iter().map(|f| f.kind).collect()
}

fn only(r: &Report, kind: FindingKind) -> Vec<Finding> {
    detect(r).into_iter().filter(|f| f.kind == kind).collect()
}

#[test]
fn an_empty_report_has_no_findings() {
    assert!(detect(&report()).is_empty());
}

#[test]
fn repeated_reads_need_three_reads_and_20_kb_a_week() {
    let rr = |count, wasted| RepeatedRead { project: "demo".into(), worker: Some("coder".into()), session: "s".into(), target: "Read:a.rs".into(), count, wasted_tokens: wasted, run_id: Some("r1".into()), exec_id: Some("code#1".into()) };
    let mut r = report();
    r.repeated_reads = vec![rr(3, 6000)];
    let f = &only(&r, FindingKind::RepeatedReads)[0];
    assert_eq!(f.subject, "demo/coder");
    assert_eq!(f.evidence, ["#/runs/r1?exec=code#1"]);
    // 6000 tokens x the window's price (10 USD / 1M tokens)
    assert!((f.estimated_savings.usd_per_week - 0.06).abs() < 1e-9, "{:?}", f.estimated_savings);
    assert!(f.estimated_savings.basis.contains("6000 tokens"));
    // two reads is not enough; 5000 tokens (20 KB) is the line; a half-length window doubles the weekly amount
    r.repeated_reads = vec![rr(2, 600_000)];
    assert!(only(&r, FindingKind::RepeatedReads).is_empty());
    r.repeated_reads = vec![rr(3, 4000)];
    assert!(only(&r, FindingKind::RepeatedReads).is_empty());
    r.window.1 = r.window.0 + Duration::hours(84);
    assert_eq!(only(&r, FindingKind::RepeatedReads).len(), 1);
}

#[test]
fn long_outputs_need_ten_a_week() {
    let lo = |count| LongOutput { tool: "Bash".into(), command: Some("cargo test".into()), count, total_bytes: count * 12_000, capped: false, run_id: Some("r1".into()), exec_id: Some("a#1".into()) };
    let mut r = report();
    r.long_outputs = vec![lo(9)];
    assert!(only(&r, FindingKind::LongToolOutputs).is_empty());
    r.long_outputs = vec![lo(10)];
    let f = &only(&r, FindingKind::LongToolOutputs)[0];
    assert_eq!(f.subject, "Bash: cargo test");
    // (120000 - 10 x 1024) / 4 tokens x 10 USD / 1M
    assert!((f.estimated_savings.usd_per_week - (120_000.0 - 10_240.0) / 4.0 * 1e-5).abs() < 1e-4, "{:?}", f.estimated_savings);
}

#[test]
fn oversized_context_by_median_or_cache_ratio() {
    let mut r = report();
    r.context_stats = vec![ContextStat { subject: "demo/coder".into(), median: 150_000, max: 190_000, samples: 5 }];
    let f = &only(&r, FindingKind::OversizedContext)[0];
    assert_eq!(f.subject, "demo/coder");
    assert!(f.title.contains("median context"));
    assert_eq!(f.metrics["median_context_tokens"], 150_000.0);
    // below the line: nothing
    r.context_stats[0].median = 90_000;
    assert!(only(&r, FindingKind::OversizedContext).is_empty());
    // a low cache hit ratio on a worker with enough input
    let m = Metrics { items: 6, tokens: Tokens { input: 100_000, output: 1000, cache_read: 50_000, cache_creation: 50_000 }, ..Default::default() };
    r.groups.by_role = vec![group("demo/coder", m.clone())];
    let f = &only(&r, FindingKind::OversizedContext)[0];
    assert!(f.title.contains("cache hit ratio"), "{}", f.title);
    assert_eq!(f.metrics["cache_hit_ratio"], 0.25);
    // a good ratio is fine
    r.groups.by_role = vec![group("demo/coder", Metrics { tokens: Tokens { input: 10_000, output: 0, cache_read: 190_000, cache_creation: 0 }, ..m })];
    assert!(only(&r, FindingKind::OversizedContext).is_empty());
}

#[test]
fn reminder_churn_over_twenty_percent_of_turns() {
    let m = |reprompted| Metrics { items: 10, reprompted, retries: reprompted, cost_usd: 5.0, wall_ms: 600_000, ..Default::default() };
    let mut r = report();
    r.groups.by_role = vec![group("demo/coder", m(2))];
    assert!(only(&r, FindingKind::ReminderChurn).is_empty(), "exactly 20% is not over");
    r.groups.by_role = vec![group("demo/coder", m(3))];
    let f = &only(&r, FindingKind::ReminderChurn)[0];
    assert_eq!(f.metrics["reprompted"], 3.0);
    // cost / (10 turns + 3 re-prompts) x 3
    assert!((f.estimated_savings.usd_per_week - 5.0 / 13.0 * 3.0).abs() < 1e-3);
    // too few turns to judge
    r.groups.by_role = vec![group("demo/coder", Metrics { items: 4, reprompted: 4, retries: 4, ..Default::default() })];
    assert!(only(&r, FindingKind::ReminderChurn).is_empty());
}

#[test]
fn redundant_rounds_when_the_median_reaches_three() {
    let mut r = report();
    r.groups.by_node = vec![group("dev-loop/code", Metrics { items: 12, cost_usd: 6.0, wall_ms: 1_200_000, ..Default::default() })];
    r.node_rounds = vec![NodeRounds { pipeline: "dev-loop".into(), node: "code".into(), runs: 4, median: 2, max: 3 }];
    assert!(only(&r, FindingKind::RedundantReviewRounds).is_empty());
    r.node_rounds[0].median = 3;
    let f = &only(&r, FindingKind::RedundantReviewRounds)[0];
    assert_eq!(f.subject, "dev-loop/code");
    // (3 - 2) x 4 runs x 0.5 USD per execution
    assert!((f.estimated_savings.usd_per_week - 2.0).abs() < 1e-9);
    assert!((f.estimated_savings.minutes_per_week - 4.0 * 100_000.0 / 60_000.0).abs() < 0.1);
    assert!(f.estimated_savings.basis.contains("rejections"));
    // too few runs
    r.node_rounds[0].runs = 2;
    assert!(only(&r, FindingKind::RedundantReviewRounds).is_empty());
}

#[test]
fn slow_tests_by_p50_or_loop_share() {
    let task = |p50, total| SlowTask { pipeline: "dev-loop".into(), node: "test".into(), count: 4, total_ms: total, p50_ms: p50, max_ms: p50 * 2 };
    let mut r = report();
    r.groups.by_pipeline = vec![group("dev-loop", Metrics { wall_ms: 10_000_000, ..Default::default() })];
    r.slow_tasks = vec![task(60_000, 240_000)];
    assert!(only(&r, FindingKind::SlowTests).is_empty());
    // p50 over 5 minutes
    r.slow_tasks = vec![task(301_000, 1_204_000)];
    let f = &only(&r, FindingKind::SlowTests)[0];
    assert_eq!(f.subject, "dev-loop/test");
    assert!(f.estimated_savings.basis.contains("assumption"));
    assert!((f.estimated_savings.minutes_per_week - 10.0).abs() < 0.1);
    // over 30% of the pipeline's node time, though quick
    r.slow_tasks = vec![task(60_000, 3_500_000)];
    assert_eq!(only(&r, FindingKind::SlowTests).len(), 1);
}

#[test]
fn idle_waits_over_fifteen_percent() {
    let m = |lock| Metrics { items: 5, wall_ms: 1_000_000, waits_ms: [("worker_lock".to_string(), lock), ("human".to_string(), 900_000)].into(), ..Default::default() };
    let mut r = report();
    r.groups.by_role = vec![group("demo/coder", m(150_000))];
    assert!(only(&r, FindingKind::IdleWaits).is_empty(), "exactly 15% (and waiting for a human doesn't count)");
    r.groups.by_role = vec![group("demo/coder", m(200_000))];
    let f = &only(&r, FindingKind::IdleWaits)[0];
    assert!((f.estimated_savings.minutes_per_week - 3.3).abs() < 0.1);
    // a role that barely ran isn't judged
    r.groups.by_role = vec![group("demo/coder", Metrics { wall_ms: 100_000, waits_ms: [("agent_slot".to_string(), 90_000)].into(), ..Default::default() })];
    assert!(only(&r, FindingKind::IdleWaits).is_empty());
}

fn node_model(model: &str, items: u64, failed: u64, retries: u64, cost: f64) -> Group {
    group(&format!("dev-loop/code@{model}"), Metrics { items, failed, retries, cost_usd: cost, wall_ms: items * 60_000, turns: items * 10, ..Default::default() })
}

#[test]
fn model_fit_up_when_the_cheaper_model_fails_much_more() {
    let mut r = report();
    r.groups.by_node_model = vec![node_model("haiku", 10, 4, 1, 1.0), node_model("opus", 10, 0, 0, 8.0)];
    let f = &only(&r, FindingKind::ModelFitUp)[0];
    assert_eq!(f.subject, "dev-loop/code");
    assert!(f.title.contains("haiku") && f.title.contains("opus"));
    assert_eq!(f.metrics["cheaper_rate"], 0.5);
    // 0.5 x 10 executions x 0.1 USD each
    assert!((f.estimated_savings.usd_per_week - 0.5).abs() < 1e-9);
    // similar failure rates: nothing; too few samples: nothing
    r.groups.by_node_model = vec![node_model("haiku", 10, 4, 1, 1.0), node_model("opus", 10, 4, 0, 8.0)];
    assert!(only(&r, FindingKind::ModelFitUp).is_empty());
    r.groups.by_node_model = vec![node_model("haiku", 3, 3, 0, 1.0), node_model("opus", 10, 0, 0, 8.0)];
    assert!(only(&r, FindingKind::ModelFitUp).is_empty());
    // unknown models aren't ranked
    r.groups.by_node_model = vec![node_model("claude-x-1", 10, 9, 0, 1.0), node_model("opus", 10, 0, 0, 8.0)];
    assert!(only(&r, FindingKind::ModelFitUp).is_empty());
}

#[test]
fn model_fit_down_for_short_always_succeeding_nodes() {
    let quick = |model: &str, cost: f64| {
        group(
            &format!("pick/test-command@{model}"),
            Metrics { items: 10, cost_usd: cost, wall_ms: 200_000, turns: 20, tool_calls: [("Read".to_string(), 10)].into(), tokens: Tokens { input: 100_000, output: 20_000, cache_read: 0, cache_creation: 0 }, ..Default::default() },
        )
    };
    let mut r = report();
    r.groups.by_node_model = vec![quick("opus", 3.0)];
    // no cheaper model ran: a finding without an estimate
    let f = &only(&r, FindingKind::ModelFitDown)[0];
    assert_eq!(f.subject, "pick/test-command");
    assert_eq!(f.estimated_savings.usd_per_week, 0.0);
    assert!(f.estimated_savings.basis.contains("no cheaper model"));
    // sonnet's price was observed: 1 USD over 200k tokens = 0.000005 per token
    r.groups.by_model = vec![group("sonnet", Metrics { cost_usd: 1.0, tokens: Tokens { input: 150_000, output: 50_000, cache_read: 0, cache_creation: 0 }, ..Default::default() })];
    let f = &only(&r, FindingKind::ModelFitDown)[0];
    // 3.0 - 120000 x 0.000005
    assert!((f.estimated_savings.usd_per_week - 2.4).abs() < 1e-6, "{:?}", f.estimated_savings);
    // any failure, many tools, or a cheap model already: no finding
    let mut failing = quick("opus", 3.0);
    failing.metrics.failed = 1;
    r.groups.by_node_model = vec![failing];
    assert!(only(&r, FindingKind::ModelFitDown).is_empty());
    let mut tools = quick("opus", 3.0);
    tools.metrics.tool_calls = [("Bash".to_string(), 100)].into();
    r.groups.by_node_model = vec![tools];
    assert!(only(&r, FindingKind::ModelFitDown).is_empty());
    r.groups.by_node_model = vec![quick("sonnet", 1.0)];
    assert!(only(&r, FindingKind::ModelFitDown).is_empty());
}

#[test]
fn prompt_length_over_4kb_and_steady() {
    let ps = |role, avg, max, n| PromptSize { worker: "demo/auditor".into(), role_chars: role, first_message_avg: avg, first_message_max: max, executions: n };
    let mut r = report();
    r.prompt_sizes = vec![ps(5000, 100, 120, 5)];
    let f = &only(&r, FindingKind::PromptLength)[0];
    assert_eq!(f.subject, "demo/auditor");
    // (5000 - 4096) / 4 tokens x 5 starts x 10 USD / 1M
    assert!((f.estimated_savings.usd_per_week - 904.0 / 4.0 * 5.0 * 1e-5).abs() < 1e-4);
    // a long first message that varies a lot is not "steady"
    r.prompt_sizes = vec![ps(100, 5000, 20_000, 5)];
    assert!(only(&r, FindingKind::PromptLength).is_empty());
    r.prompt_sizes = vec![ps(100, 5000, 6000, 5)];
    assert_eq!(only(&r, FindingKind::PromptLength).len(), 1);
    // short, or too few executions
    r.prompt_sizes = vec![ps(4000, 100, 100, 5), ps(9000, 100, 100, 2)];
    assert!(only(&r, FindingKind::PromptLength).is_empty());
}

#[test]
fn worker_split_is_advice_for_many_places_and_a_big_context() {
    let mut r = report();
    r.roles = vec![RoleInfo { role: "demo/coder".into(), places: 3, labels: 3 }];
    assert!(only(&r, FindingKind::WorkerSplit).is_empty(), "needs a big context too");
    r.context_stats = vec![ContextStat { subject: "demo/coder".into(), median: 120_000, max: 150_000, samples: 4 }];
    let f = &only(&r, FindingKind::WorkerSplit)[0];
    assert_eq!(f.suggests, ["advice"]);
    assert_eq!(f.estimated_savings.usd_per_week, 0.0);
    r.roles[0].places = 2;
    assert!(only(&r, FindingKind::WorkerSplit).is_empty());
}

#[test]
fn model_selection_suggestions_become_findings() {
    use crate::insights::selection::{Interval, ProjectSelection};
    let mut r = report();
    r.model_selection.projects = vec![
        ProjectSelection { project: "demo".into(), mode: "advise".into(), shadow_decisions: 40, success_actual: 0.95, success_under_advice: 0.94, saving_usd: Interval { estimate: 12.0, low: 8.0, high: 16.0 }, suggestion: Some("auto".into()), suggestion_why: Some("because".into()), ..Default::default() },
        ProjectSelection { project: "quiet".into(), mode: "off".into(), ..Default::default() },
    ];
    let f = &only(&r, FindingKind::ModelSelection);
    assert_eq!(f.len(), 1);
    assert_eq!((f[0].subject.as_str(), f[0].suggests[0].as_str()), ("demo", "setting"));
    assert!((f[0].estimated_savings.usd_per_week - 12.0).abs() < 1e-9);
    assert_eq!(f[0].metrics["saving_high"], 16.0);
    assert_eq!(f[0].estimated_savings.basis, "because");
    // going back to advise estimates no saving
    r.model_selection.projects[0].suggestion = Some("advise".into());
    assert_eq!(only(&r, FindingKind::ModelSelection)[0].estimated_savings.usd_per_week, 0.0);
}

#[test]
fn findings_are_sorted_by_saving_and_the_report_round_trips() {
    let mut r = report();
    r.long_outputs = vec![LongOutput { tool: "Bash".into(), command: Some("a".into()), count: 10, total_bytes: 20_000, capped: true, run_id: None, exec_id: None }];
    r.repeated_reads = vec![RepeatedRead { project: "demo".into(), worker: None, session: "s".into(), target: "Read:x".into(), count: 3, wasted_tokens: 100_000, run_id: None, exec_id: None }];
    let fr = findings(&r);
    assert_eq!(kinds(&fr.findings), [FindingKind::RepeatedReads, FindingKind::LongToolOutputs]);
    // a chat session without a worker is reported as prime; evidence falls back to the role view
    assert_eq!(fr.findings[0].subject, "demo/prime");
    assert_eq!(fr.findings[0].evidence, ["#/projects/demo/agents/prime"]);
    let back: FindingsReport = serde_json::from_str(&serde_json::to_string(&fr).unwrap()).unwrap();
    assert_eq!(back.findings, fr.findings);
    assert!(serde_json::to_string(&fr).unwrap().contains(r#""kind":"repeated_reads""#));
}

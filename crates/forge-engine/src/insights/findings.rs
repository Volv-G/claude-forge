//! Deterministic detectors (docs/design/self-improvement.md section 4.3): candidate findings from a
//! usage [`Report`], each with evidence links, its metric values, a savings estimate and a confidence.
//!
//! Savings are explicit arithmetic over the report (wasted tokens x the price per token observed in
//! the same window; minutes x occurrences), scaled to a week, and every estimate says how it was
//! obtained in `basis`. Nothing here talks to a model.

use super::aggregate::{Group, Report};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

// Initial thresholds (section 4.3).
pub const REPEATED_READ_MIN_COUNT: u64 = 3;
pub const REPEATED_READ_MIN_BYTES_PER_WEEK: f64 = 20.0 * 1024.0;
pub const LONG_OUTPUT_MIN_PER_WEEK: f64 = 10.0;
pub const CONTEXT_MEDIAN_TOKENS: u64 = 100_000;
pub const CACHE_HIT_MIN: f64 = 0.5;
pub const REMINDER_SHARE: f64 = 0.2;
pub const ROUNDS_MEDIAN: u64 = 3;
pub const SLOW_TEST_P50_MS: u64 = 5 * 60 * 1000;
pub const SLOW_TEST_LOOP_SHARE: f64 = 0.3;
pub const IDLE_WAIT_SHARE: f64 = 0.15;
pub const PROMPT_CHARS: u64 = 4096;
pub const SPLIT_PLACES: u64 = 3;
/// Fewer items than this on a model/worker is too little to judge (model fit, shares).
pub const MIN_SAMPLES: u64 = 5;
/// Fit down: "short, low-tool" means at most this many turns and tool calls per execution, and under 2 minutes.
const SHORT_TURNS: f64 = 3.0;
const SHORT_TOOLS: f64 = 3.0;
const SHORT_WALL_MS: f64 = 120_000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    RepeatedReads,
    LongToolOutputs,
    OversizedContext,
    ReminderChurn,
    RedundantReviewRounds,
    SlowTests,
    IdleWaits,
    ModelFitUp,
    ModelFitDown,
    PromptLength,
    WorkerSplit,
    /// An applied proposal made its metric clearly worse (found by the measurement step).
    ConsiderReverting,
    /// The evaluation of the model advisor says a project should change its `models.selection`.
    ModelSelection,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Savings {
    pub usd_per_week: f64,
    pub minutes_per_week: f64,
    /// How the numbers were obtained (or why there are none).
    pub basis: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    pub kind: FindingKind,
    /// What it is about: `<project>/<role>`, `<pipeline>/<node>`, a command, ...
    pub subject: String,
    pub title: String,
    /// Deep links (`#/runs/<run>?exec=<exec>`, `#/projects/<id>/agents/<role>`).
    pub evidence: Vec<String>,
    pub metrics: BTreeMap<String, f64>,
    pub estimated_savings: Savings,
    /// 0..1: how sure the rule is that this is real and fixable.
    pub confidence: f32,
    /// Kinds of proposal it suggests (`role_addendum`, `knowledge_note`, `pipeline`, `setting`, `model`, `advice`, ...).
    pub suggests: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FindingsReport {
    pub created_at: DateTime<Utc>,
    pub window: (DateTime<Utc>, DateTime<Utc>),
    pub scope: Vec<String>,
    pub findings: Vec<Finding>,
}

/// Run every detector over `report`; biggest estimated saving first.
pub fn findings(report: &Report) -> FindingsReport {
    FindingsReport { created_at: Utc::now(), window: report.window, scope: report.scope.clone(), findings: detect(report) }
}

pub fn detect(r: &Report) -> Vec<Finding> {
    let mut out = Vec::new();
    repeated_reads(r, &mut out);
    long_outputs(r, &mut out);
    oversized_context(r, &mut out);
    reminder_churn(r, &mut out);
    redundant_rounds(r, &mut out);
    slow_tests(r, &mut out);
    idle_waits(r, &mut out);
    model_fit(r, &mut out);
    prompt_length(r, &mut out);
    worker_split(r, &mut out);
    model_selection(r, &mut out);
    out.sort_by(|a, b| {
        let key = |f: &Finding| (f.estimated_savings.usd_per_week, f.estimated_savings.minutes_per_week);
        key(b).partial_cmp(&key(a)).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.subject.cmp(&b.subject))
    });
    out
}

/// How many windows make a week (a 3.5-day window counts double).
fn per_week(r: &Report) -> f64 {
    let secs = (r.window.1 - r.window.0).num_seconds().max(1) as f64;
    7.0 * 86_400.0 / secs
}

/// Dollars per token (input plus output) observed in the window for a group, or for everything.
fn price(g: Option<&Group>, r: &Report) -> Option<f64> {
    let p = |m: &super::aggregate::Metrics| {
        let t = (m.tokens.input_total() + m.tokens.output) as f64;
        (t > 0.0 && m.cost_usd > 0.0).then(|| m.cost_usd / t)
    };
    g.and_then(|g| p(&g.metrics)).or_else(|| p(&r.headline))
}

fn find<'a>(gs: &'a [Group], key: &str) -> Option<&'a Group> {
    gs.iter().find(|g| g.key == key)
}

fn usd(x: f64) -> f64 {
    (x * 10_000.0).round() / 10_000.0
}

fn mins(ms: f64) -> f64 {
    (ms / 60_000.0 * 10.0).round() / 10.0
}

fn metrics(pairs: &[(&str, f64)]) -> BTreeMap<String, f64> {
    pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
}

fn role_link(subject: &str) -> String {
    match subject.split_once('/') {
        Some((p, role)) if p != super::aggregate::OVERSEER_KEY => format!("#/projects/{p}/agents/{role}"),
        _ => "#/overseer".into(),
    }
}

fn run_link(run: &Option<String>, exec: &Option<String>, fallback: String) -> String {
    match (run, exec) {
        (Some(r), Some(e)) => format!("#/runs/{r}?exec={e}"),
        (Some(r), None) => format!("#/runs/{r}"),
        _ => fallback,
    }
}

fn repeated_reads(r: &Report, out: &mut Vec<Finding>) {
    let w = per_week(r);
    // by `<project>/<role>`
    let mut by: HashMap<String, (u64, u64, u64, Vec<String>)> = HashMap::new();
    for rr in r.repeated_reads.iter().filter(|x| x.count >= REPEATED_READ_MIN_COUNT) {
        let subject = format!("{}/{}", rr.project, rr.worker.clone().unwrap_or_else(|| "prime".into()));
        let e = by.entry(subject.clone()).or_default();
        e.0 += 1;
        e.1 += rr.count;
        e.2 += rr.wasted_tokens;
        if e.3.len() < 3 {
            e.3.push(run_link(&rr.run_id, &rr.exec_id, role_link(&subject)));
        }
    }
    for (subject, (files, reads, wasted, evidence)) in by {
        if (wasted * 4) as f64 * w < REPEATED_READ_MIN_BYTES_PER_WEEK {
            continue;
        }
        let p = price(find(&r.groups.by_role, &subject), r);
        let saved = wasted as f64 * w;
        out.push(Finding {
            kind: FindingKind::RepeatedReads,
            title: format!("{subject} reads the same {files} file(s)/search(es) at least {REPEATED_READ_MIN_COUNT} times per session"),
            subject,
            evidence,
            metrics: metrics(&[("files", files as f64), ("reads", reads as f64), ("wasted_tokens", wasted as f64)]),
            estimated_savings: Savings {
                usd_per_week: usd(p.map_or(0.0, |p| saved * p)),
                minutes_per_week: 0.0,
                basis: format!("{wasted} tokens re-read in the window (result size / 4) x {:.0} windows per week x {} per token observed in the window", w, p.map_or("no observed price (0)".to_string(), |p| format!("${p:.8}"))),
            },
            confidence: if files >= 3 { 0.7 } else { 0.5 },
            suggests: vec!["role_addendum".into(), "knowledge_note".into()],
        });
    }
}

fn long_outputs(r: &Report, out: &mut Vec<Finding>) {
    let w = per_week(r);
    for l in &r.long_outputs {
        if l.count as f64 * w < LONG_OUTPUT_MIN_PER_WEEK {
            continue;
        }
        let subject = l.command.clone().map_or_else(|| l.tool.clone(), |c| format!("{}: {c}", l.tool));
        // The output could be cut to about 1 KB per call (`--quiet`, `tail`, filters).
        let cut = l.total_bytes.saturating_sub(l.count * 1024) as f64 / 4.0 * w;
        let p = price(None, r);
        out.push(Finding {
            kind: FindingKind::LongToolOutputs,
            title: format!("`{subject}` returns more than 8 KB, {} times in the window", l.count),
            subject,
            evidence: vec![run_link(&l.run_id, &l.exec_id, "#/runs".into())],
            metrics: metrics(&[("count", l.count as f64), ("total_bytes", l.total_bytes as f64), ("capped", l.capped as u8 as f64)]),
            estimated_savings: Savings {
                usd_per_week: usd(p.map_or(0.0, |p| cut * p)),
                minutes_per_week: 0.0,
                basis: format!("{} bytes over {} calls; cutting each to 1 KB saves {:.0} tokens per week (bytes / 4) x the window's average price per token{}", l.total_bytes, l.count, cut, if l.capped { "; some results hit the 16 KB log cap, so the real size is larger" } else { "" }),
            },
            confidence: 0.6,
            suggests: vec!["role_addendum".into(), "pipeline".into()],
        });
    }
}

fn oversized_context(r: &Report, out: &mut Vec<Finding>) {
    let mut subjects: Vec<String> = r.context_stats.iter().filter(|c| c.median > CONTEXT_MEDIAN_TOKENS).map(|c| c.subject.clone()).collect();
    for g in &r.groups.by_role {
        let low = g.metrics.items >= MIN_SAMPLES && g.metrics.tokens.cache_hit_ratio().is_some_and(|c| c < CACHE_HIT_MIN) && g.metrics.tokens.input_total() >= CONTEXT_MEDIAN_TOKENS;
        if low && !subjects.contains(&g.key) {
            subjects.push(g.key.clone());
        }
    }
    for subject in subjects {
        let ctx = r.context_stats.iter().find(|c| c.subject == subject);
        let g = find(&r.groups.by_role, &subject);
        let ratio = g.and_then(|g| g.metrics.tokens.cache_hit_ratio());
        let big = ctx.is_some_and(|c| c.median > CONTEXT_MEDIAN_TOKENS);
        let low = ratio.is_some_and(|c| c < CACHE_HIT_MIN) && g.is_some_and(|g| g.metrics.items >= MIN_SAMPLES);
        if !big && !low {
            continue;
        }
        let mut m = metrics(&[]);
        if let Some(c) = ctx {
            m.insert("median_context_tokens".into(), c.median as f64);
            m.insert("max_context_tokens".into(), c.max as f64);
        }
        if let Some(c) = ratio {
            m.insert("cache_hit_ratio".into(), (c * 1000.0).round() / 1000.0);
        }
        let mut evidence = vec![role_link(&subject)];
        evidence.extend(g.map(|g| g.evidence.clone()).unwrap_or_default());
        out.push(Finding {
            kind: FindingKind::OversizedContext,
            title: match (big, low) {
                (true, true) => format!("{subject} runs with a context over {}k tokens and a low cache hit ratio", CONTEXT_MEDIAN_TOKENS / 1000),
                (true, false) => format!("{subject} runs with a median context over {}k tokens", CONTEXT_MEDIAN_TOKENS / 1000),
                _ => format!("{subject} has a cache hit ratio under {:.0}%", CACHE_HIT_MIN * 100.0),
            },
            subject,
            evidence,
            metrics: m,
            estimated_savings: Savings { usd_per_week: 0.0, minutes_per_week: 0.0, basis: "not estimated: the saving depends on how much context a split or a shorter role would drop".into() },
            confidence: 0.6,
            suggests: vec!["advice".into(), "role_addendum".into()],
        });
    }
}

fn reminder_churn(r: &Report, out: &mut Vec<Finding>) {
    let w = per_week(r);
    for g in &r.groups.by_role {
        let m = &g.metrics;
        if m.items < MIN_SAMPLES || (m.reprompted as f64 / m.items as f64) <= REMINDER_SHARE {
            continue;
        }
        let attempts = (m.items + m.retries) as f64;
        out.push(Finding {
            kind: FindingKind::ReminderChurn,
            title: format!("{:.0}% of {}'s turns needed an end_turn re-prompt", m.reprompted as f64 / m.items as f64 * 100.0, g.key),
            subject: g.key.clone(),
            evidence: [vec![role_link(&g.key)], g.evidence.clone()].concat(),
            metrics: metrics(&[("turns", m.items as f64), ("reprompted", m.reprompted as f64), ("retries", m.retries as f64), ("unfinished", m.unfinished as f64)]),
            estimated_savings: Savings {
                usd_per_week: usd(m.cost_usd / attempts * m.retries as f64 * w),
                minutes_per_week: mins(m.wall_ms as f64 / attempts * m.retries as f64 * w),
                basis: format!("{} re-prompts, each costing about one attempt: cost and wall time / ({} turns + {} re-prompts) x {} re-prompts, per week", m.retries, m.items, m.retries, m.retries),
            },
            confidence: 0.7,
            suggests: vec!["role_addendum".into()],
        });
    }
}

fn redundant_rounds(r: &Report, out: &mut Vec<Finding>) {
    let w = per_week(r);
    for n in r.node_rounds.iter().filter(|n| n.median >= ROUNDS_MEDIAN && n.runs >= 3) {
        let key = format!("{}/{}", n.pipeline, n.node);
        let g = find(&r.groups.by_node, &key);
        let extra = (n.median - 2) as f64 * n.runs as f64;
        let (cost, wall) = g.map_or((0.0, 0.0), |g| (g.metrics.cost_usd / g.metrics.items.max(1) as f64, g.metrics.wall_ms as f64 / g.metrics.items.max(1) as f64));
        out.push(Finding {
            kind: FindingKind::RedundantReviewRounds,
            title: format!("{key} runs {} rounds per run (median) over {} runs", n.median, n.runs),
            subject: key,
            evidence: g.map(|g| g.evidence.clone()).unwrap_or_default(),
            metrics: metrics(&[("runs", n.runs as f64), ("median_rounds", n.median as f64), ("max_rounds", n.max as f64)]),
            estimated_savings: Savings {
                usd_per_week: usd(extra * cost * w),
                minutes_per_week: mins(extra * wall * w),
                basis: format!("bringing the median from {} to 2 rounds saves {} node executions in the window, each costing the node's average; reviewer rejections about the same files are not recorded, so this only counts rounds", n.median, extra),
            },
            confidence: 0.4,
            suggests: vec!["role_addendum".into(), "pipeline".into(), "setting".into()],
        });
    }
}

fn slow_tests(r: &Report, out: &mut Vec<Finding>) {
    let w = per_week(r);
    for t in r.slow_tasks.iter().filter(|t| t.count >= 3) {
        let pipeline_wall = find(&r.groups.by_pipeline, &t.pipeline).map_or(0, |g| g.metrics.wall_ms);
        let share = if pipeline_wall > 0 { t.total_ms as f64 / pipeline_wall as f64 } else { 0.0 };
        if t.p50_ms <= SLOW_TEST_P50_MS && share <= SLOW_TEST_LOOP_SHARE {
            continue;
        }
        let key = format!("{}/{}", t.pipeline, t.node);
        out.push(Finding {
            kind: FindingKind::SlowTests,
            title: format!("task {key} takes {:.1} min at the median ({:.0}% of the pipeline's node time)", t.p50_ms as f64 / 60_000.0, share * 100.0),
            subject: key.clone(),
            evidence: find(&r.groups.by_node, &key).map(|g| g.evidence.clone()).unwrap_or_default(),
            metrics: metrics(&[("count", t.count as f64), ("p50_ms", t.p50_ms as f64), ("max_ms", t.max_ms as f64), ("total_ms", t.total_ms as f64), ("share_of_pipeline", (share * 1000.0).round() / 1000.0)]),
            estimated_savings: Savings {
                usd_per_week: 0.0,
                minutes_per_week: mins(t.total_ms as f64 * 0.5 * w),
                basis: format!("{} runs took {:.1} min in total; assuming narrowing or caching halves them (an assumption, not a measurement), per week", t.count, t.total_ms as f64 / 60_000.0),
            },
            confidence: 0.4,
            suggests: vec!["pipeline".into(), "setting".into()],
        });
    }
}

fn idle_waits(r: &Report, out: &mut Vec<Finding>) {
    let w = per_week(r);
    for g in &r.groups.by_role {
        let m = &g.metrics;
        let idle: u64 = ["worker_lock", "agent_slot", "task_slot"].iter().map(|k| m.waits_ms.get(*k).copied().unwrap_or(0)).sum();
        // Wall time includes the waits; compare against it.
        if m.wall_ms < 10 * 60_000 || (idle as f64 / m.wall_ms as f64) <= IDLE_WAIT_SHARE {
            continue;
        }
        out.push(Finding {
            kind: FindingKind::IdleWaits,
            title: format!("{} waited for a lock or a slot for {:.0}% of its time", g.key, idle as f64 / m.wall_ms as f64 * 100.0),
            subject: g.key.clone(),
            evidence: [vec![role_link(&g.key)], g.evidence.clone()].concat(),
            metrics: metrics(&[("idle_ms", idle as f64), ("wall_ms", m.wall_ms as f64), ("worker_lock_ms", m.waits_ms.get("worker_lock").copied().unwrap_or(0) as f64), ("agent_slot_ms", m.waits_ms.get("agent_slot").copied().unwrap_or(0) as f64), ("task_slot_ms", m.waits_ms.get("task_slot").copied().unwrap_or(0) as f64)]),
            estimated_savings: Savings { usd_per_week: 0.0, minutes_per_week: mins(idle as f64 * w), basis: format!("{:.1} min of lock and slot waits in the window, per week: an upper bound, since not all of it can be removed", idle as f64 / 60_000.0) },
            confidence: 0.5,
            suggests: vec!["setting".into(), "advice".into()],
        });
    }
}

/// Order of the known model families, cheapest first (`None` for a model Forge doesn't know).
pub(crate) fn rank(model: &str) -> Option<u8> {
    let m = model.to_ascii_lowercase();
    [("haiku", 1), ("sonnet", 2), ("opus", 3), ("fable", 4)].iter().find(|(k, _)| m.contains(k)).map(|(_, r)| *r)
}

fn model_fit(r: &Report, out: &mut Vec<Finding>) {
    let w = per_week(r);
    // node -> [(model, group)]
    let mut nodes: HashMap<String, Vec<(String, &Group)>> = HashMap::new();
    for g in &r.groups.by_node_model {
        if let Some((node, model)) = g.key.rsplit_once('@') {
            nodes.entry(node.to_string()).or_default().push((model.to_string(), g));
        }
    }
    let rate = |g: &Group| (g.metrics.failed + g.metrics.retries) as f64 / g.metrics.items.max(1) as f64;
    for (node, mut models) in nodes {
        models.sort_by_key(|(m, _)| rank(m).unwrap_or(0));
        // Up: a cheaper model fails or retries much more than a dearer one on the same node.
        for (ci, (cm, cg)) in models.iter().enumerate() {
            for (dm, dg) in models.iter().skip(ci + 1) {
                let (Some(cr), Some(dr)) = (rank(cm), rank(dm)) else { continue };
                if cr >= dr || cg.metrics.items < MIN_SAMPLES || dg.metrics.items < MIN_SAMPLES {
                    continue;
                }
                let (c_rate, d_rate) = (rate(cg), rate(dg));
                if c_rate >= 0.3 && c_rate >= d_rate + 0.2 {
                    let wasted = (c_rate - d_rate) * cg.metrics.items as f64;
                    let per_item = cg.metrics.cost_usd / cg.metrics.items as f64;
                    out.push(Finding {
                        kind: FindingKind::ModelFitUp,
                        title: format!("{node} fails or retries on {cm} ({:.0}%) much more than on {dm} ({:.0}%)", c_rate * 100.0, d_rate * 100.0),
                        subject: node.clone(),
                        evidence: [cg.evidence.clone(), dg.evidence.clone()].concat(),
                        metrics: metrics(&[("cheaper_items", cg.metrics.items as f64), ("cheaper_rate", c_rate), ("dearer_items", dg.metrics.items as f64), ("dearer_rate", d_rate)]),
                        estimated_savings: Savings {
                            usd_per_week: usd(wasted * per_item * w),
                            minutes_per_week: mins(wasted * cg.metrics.wall_ms as f64 / cg.metrics.items as f64 * w),
                            basis: format!("(failure and retry rate {c_rate:.2} - {d_rate:.2}) x {} executions x the average cost and time of an execution on {cm}, per week", cg.metrics.items),
                        },
                        confidence: 0.6,
                        suggests: vec!["model".into()],
                    });
                }
            }
        }
        // Down: the dearest model on short, low-tool, always-succeeding executions.
        let Some((top_model, top)) = models.last() else { continue };
        let Some(top_rank) = rank(top_model).filter(|r| *r >= 3) else { continue };
        let m = &top.metrics;
        let n = m.items as f64;
        if m.items < MIN_SAMPLES || m.failed > 0 || m.retries > 0 || m.unfinished > 0 || m.turns as f64 / n > SHORT_TURNS || m.tool_calls.values().sum::<u64>() as f64 / n > SHORT_TOOLS || m.wall_ms as f64 / n > SHORT_WALL_MS {
            continue;
        }
        // The cheapest cheaper model whose price was observed in the window.
        let cheaper = r
            .groups
            .by_model
            .iter()
            .filter(|g| rank(&g.key).is_some_and(|k| k < top_rank))
            .filter_map(|g| price(Some(g), r).filter(|_| (g.metrics.tokens.input_total() + g.metrics.tokens.output) > 0).map(|p| (g.key.clone(), p)))
            .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        let tokens = (m.tokens.input_total() + m.tokens.output) as f64;
        let (saved, basis) = match &cheaper {
            Some((cm, p)) => ((m.cost_usd - tokens * p).max(0.0) * w, format!("{} spent {:.4} USD on {} tokens; at the {cm} price observed in the window (${p:.8} per token) the same tokens cost {:.4} USD; per week", top_model, m.cost_usd, tokens, tokens * p)),
            None => (0.0, format!("no cheaper model ran in the window, so there is no observed price to compare with; {top_model} spent {:.4} USD on these executions", m.cost_usd)),
        };
        out.push(Finding {
            kind: FindingKind::ModelFitDown,
            title: format!("{node} runs on {top_model} but its {} executions were short, used few tools and always succeeded", m.items),
            subject: node.clone(),
            evidence: top.evidence.clone(),
            metrics: metrics(&[("items", n), ("avg_turns", m.turns as f64 / n), ("avg_tool_calls", m.tool_calls.values().sum::<u64>() as f64 / n), ("avg_wall_ms", m.wall_ms as f64 / n), ("cost_usd", m.cost_usd)]),
            estimated_savings: Savings { usd_per_week: usd(saved), minutes_per_week: 0.0, basis },
            confidence: if cheaper.is_some() { 0.5 } else { 0.3 },
            suggests: vec!["model".into()],
        });
    }
}

fn prompt_length(r: &Report, out: &mut Vec<Finding>) {
    let w = per_week(r);
    for p in &r.prompt_sizes {
        let long_role = p.role_chars > PROMPT_CHARS;
        let long_msg = p.first_message_avg > PROMPT_CHARS && (p.first_message_max as f64) <= p.first_message_avg as f64 * 1.5;
        if p.executions < 3 || !(long_role || long_msg) {
            continue;
        }
        let over = (p.role_chars.saturating_sub(PROMPT_CHARS) + p.first_message_avg.saturating_sub(PROMPT_CHARS)) as f64;
        let price = price(find(&r.groups.by_role, &p.worker), r);
        let tokens = over / 4.0 * p.executions as f64 * w;
        out.push(Finding {
            kind: FindingKind::PromptLength,
            title: format!("{} starts with {} chars of role and {} chars of first message on average (over 4 KB, steady)", p.worker, p.role_chars, p.first_message_avg),
            subject: p.worker.clone(),
            evidence: vec![role_link(&p.worker)],
            metrics: metrics(&[("role_chars", p.role_chars as f64), ("first_message_avg", p.first_message_avg as f64), ("first_message_max", p.first_message_max as f64), ("executions", p.executions as f64)]),
            estimated_savings: Savings {
                usd_per_week: usd(price.map_or(0.0, |x| tokens * x)),
                minutes_per_week: 0.0,
                basis: format!("{over:.0} chars over 4 KB / 4 = {:.0} tokens per start x {} starts x {:.0} windows per week x the observed price per token (an upper bound: cached prompts cost less)", over / 4.0, p.executions, w),
            },
            confidence: 0.4,
            suggests: vec!["role_addendum".into()],
        });
    }
}

/// A project whose advisor evaluation recommends moving `models.selection` (docs/design/self-improvement.md 7.5).
fn model_selection(r: &Report, out: &mut Vec<Finding>) {
    let w = per_week(r);
    for p in r.model_selection.projects.iter().filter(|p| p.suggestion.is_some()) {
        let to = p.suggestion.clone().unwrap_or_default();
        let saving = if to == "auto" { p.saving_usd.estimate * w } else { 0.0 };
        out.push(Finding {
            kind: FindingKind::ModelSelection,
            title: format!("{}: change the model optimizer from {} to {to}", p.project, p.mode),
            subject: p.project.clone(),
            evidence: vec![format!("#/projects/{}", p.project)],
            metrics: metrics(&[
                ("shadow_decisions", p.shadow_decisions as f64),
                ("auto_decisions", p.auto_decisions as f64),
                ("success_actual", p.success_actual),
                ("success_under_advice", p.success_under_advice),
                ("saving_usd", p.saving_usd.estimate),
                ("saving_low", p.saving_usd.low),
                ("saving_high", p.saving_usd.high),
            ]),
            estimated_savings: Savings { usd_per_week: usd(saving), minutes_per_week: 0.0, basis: p.suggestion_why.clone().unwrap_or_default() },
            confidence: 0.6,
            suggests: vec!["setting".into()],
        });
    }
}

fn worker_split(r: &Report, out: &mut Vec<Finding>) {
    // Only the first rule of the table is detected: files shared by two roles that always run in
    // sequence are not recorded.
    for ro in r.roles.iter().filter(|x| x.places >= SPLIT_PLACES && x.labels >= SPLIT_PLACES) {
        let Some(c) = r.context_stats.iter().find(|c| c.subject == ro.role && c.median > CONTEXT_MEDIAN_TOKENS) else { continue };
        out.push(Finding {
            kind: FindingKind::WorkerSplit,
            title: format!("{} works in {} places on {} labelled topics and its context is over {}k tokens", ro.role, ro.places, ro.labels, CONTEXT_MEDIAN_TOKENS / 1000),
            subject: ro.role.clone(),
            evidence: vec![role_link(&ro.role)],
            metrics: metrics(&[("places", ro.places as f64), ("labels", ro.labels as f64), ("median_context_tokens", c.median as f64)]),
            estimated_savings: Savings { usd_per_week: 0.0, minutes_per_week: 0.0, basis: "advice only: not estimated".into() },
            confidence: 0.3,
            suggests: vec!["advice".into()],
        });
    }
}

#[cfg(test)]
mod tests;

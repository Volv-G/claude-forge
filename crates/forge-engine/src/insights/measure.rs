//! Measuring applied proposals (docs/design/self-improvement.md section 9, step A7): the metric a proposal
//! expected to move, in the week before it was applied and the week after, from the same aggregation the
//! reports use. Too few executions on either side is reported as "insufficient data", never as a result.
//! A change that made its metric clearly worse becomes a "consider reverting" finding.

use super::aggregate::{aggregate, Metrics, Options, Report};
use super::findings::{Finding, FindingKind, Savings};
use super::reports::{Measurement, Proposal, ProposalStatus, ReportStore};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

/// Each side of the comparison looks at this long (default 7 days).
pub const WINDOW_DAYS: i64 = 7;
/// Executions (and chat turns) each side needs before the numbers mean anything.
pub const MIN_ITEMS: u64 = 5;
/// A relative change at least this big in the expected direction is an improvement, in the other a regression.
pub const MOVED: f64 = 0.10;
/// A regression this big makes a "consider reverting" finding.
pub const REVERT_AT: f64 = 0.20;

/// The value of the metric `name` of a group: per execution (or turn) for the additive metrics, as is for
/// ratios and `max_context`.
pub fn metric_value(m: &Metrics, name: &str) -> Option<f64> {
    let n = m.items.max(1) as f64;
    let per = |v: f64| Some(v / n);
    match name {
        "cost_usd" => per(m.cost_usd),
        "wall_ms" => per(m.wall_ms as f64),
        "model_ms" => per(m.model_ms() as f64),
        "tool_ms" => per(m.tool_ms as f64),
        "wait_ms" => per(m.wait_ms_total() as f64),
        "turns" => per(m.turns as f64),
        "retries" => per(m.retries as f64),
        "unfinished" => per(m.unfinished as f64),
        "tool_errors" => per(m.tool_errors as f64),
        "repeated_reads" => per(m.repeated_reads as f64),
        "repeated_read_tokens" => per(m.repeated_read_tokens as f64),
        "long_outputs" => per(m.long_outputs as f64),
        "input_tokens" => per(m.tokens.input_total() as f64),
        "output_tokens" => per(m.tokens.output as f64),
        "max_context" => Some(m.max_context as f64),
        "cache_hit_ratio" => m.tokens.cache_hit_ratio(),
        "reprompt_share" => per(m.reprompted as f64),
        "failure_rate" => per(m.failed as f64),
        _ => None,
    }
}

/// The metrics of the group a subject names: `<project>/<role>`, `<pipeline>/<node>`, a project, a pipeline, a model or a type.
pub fn subject_metrics<'a>(r: &'a Report, subject: &str) -> Option<&'a Metrics> {
    let g = &r.groups;
    [&g.by_role, &g.by_node, &g.by_project, &g.by_pipeline, &g.by_model, &g.by_type].into_iter().find_map(|list| list.iter().find(|x| x.key == subject).map(|x| &x.metrics))
}

/// `improved`, `worse` or `unchanged`, from the relative change and the expected direction (`down` or `up`).
pub fn verdict(before: f64, after: f64, direction: &str) -> &'static str {
    let rel = if before == 0.0 { if after == 0.0 { 0.0 } else { 1.0 } } else { (after - before) / before.abs() };
    let signed = if direction == "up" { rel } else { -rel };
    if signed >= MOVED {
        "improved"
    } else if signed <= -MOVED {
        "worse"
    } else {
        "unchanged"
    }
}

/// Measure one applied proposal as of `now`. The summary has `before`, `after`, `before_n`, `after_n`, `metric`,
/// `subject`, `direction`, `verdict` and `change_pct`; `insufficient: true` (with the counts) when either side has too few
/// executions; `final` once the week after the apply is over.
pub fn measure(data_dir: &Path, p: &Proposal, now: DateTime<Utc>) -> anyhow::Result<Value> {
    let applied = p.applied_at.ok_or_else(|| anyhow::anyhow!("proposal {} was not applied", p.id))?;
    let week = Duration::days(WINDOW_DAYS);
    let side = |since: DateTime<Utc>, until: DateTime<Utc>| -> anyhow::Result<(Option<f64>, u64)> {
        if until <= since {
            return Ok((None, 0));
        }
        let report = aggregate(&Options::new(data_dir, vec![p.project.clone()], since, until))?;
        Ok(match subject_metrics(&report, &p.expected.subject) {
            Some(m) => (metric_value(m, &p.expected.metric), m.items),
            None => (None, 0),
        })
    };
    let (before, before_n) = side(applied - week, applied)?;
    let (after, after_n) = side(applied, (applied + week).min(now))?;
    let done = now >= applied + week;
    let mut s = json!({"metric": p.expected.metric, "subject": p.expected.subject, "direction": p.expected.direction, "before_n": before_n, "after_n": after_n, "final": done});
    match (before, after) {
        (Some(b), Some(a)) if before_n >= MIN_ITEMS && after_n >= MIN_ITEMS => {
            s["before"] = json!(b);
            s["after"] = json!(a);
            s["verdict"] = json!(verdict(b, a, &p.expected.direction));
            s["change_pct"] = json!(if b == 0.0 { Value::Null } else { json!(((a - b) / b.abs() * 1000.0).round() / 10.0) });
        }
        _ => s["insufficient"] = json!(true),
    }
    Ok(s)
}

/// Is the metric name one `metric_value` knows? (Checked when a report is submitted.)
pub fn known_metric(name: &str) -> bool {
    metric_value(&Metrics::default(), name).is_some() || name == "cache_hit_ratio"
}

/// Measure every applied proposal of `scope` (the report store's scope) whose measurement isn't final yet,
/// store the results, and return the "consider reverting" findings for proposals that got clearly worse.
pub fn measure_scope(store: &ReportStore, data_dir: &Path, scope: &str, now: DateTime<Utc>) -> Vec<Finding> {
    let mut findings = Vec::new();
    for s in store.list(scope) {
        let Some(report) = store.get(scope, &s.id) else { continue };
        for p in report.proposals.iter().filter(|p| p.status == ProposalStatus::Applied && p.expected.metric != "" && p.applied_at.is_some()) {
            if p.measurement.as_ref().is_some_and(|m| m.summary.get("final") == Some(&Value::Bool(true))) {
                // Already final: still worth a finding while it stays applied and was clearly worse.
                if let Some(f) = revert_finding(&report.id, scope, p, p.measurement.as_ref().map(|m| &m.summary).unwrap_or(&Value::Null)) {
                    findings.push(f);
                }
                continue;
            }
            let Ok(summary) = measure(data_dir, p, now) else { continue };
            let _ = store.update(scope, &report.id, |r| {
                if let Some(q) = r.proposals.iter_mut().find(|q| q.id == p.id) {
                    q.measurement = Some(Measurement { measured_at: now, summary: summary.clone() });
                }
                Ok(())
            });
            if let Some(f) = revert_finding(&report.id, scope, p, &summary) {
                findings.push(f);
            }
        }
    }
    findings
}

/// The finding for an applied proposal whose metric got worse by at least [`REVERT_AT`].
pub fn revert_finding(report: &str, scope: &str, p: &Proposal, summary: &Value) -> Option<Finding> {
    if summary.get("verdict").and_then(Value::as_str) != Some("worse") {
        return None;
    }
    let (b, a) = (summary.get("before")?.as_f64()?, summary.get("after")?.as_f64()?);
    let direction = summary.get("direction").and_then(Value::as_str).unwrap_or("down");
    let rel = if b == 0.0 { 1.0 } else { (a - b) / b.abs() };
    if (if direction == "up" { -rel } else { rel }) < REVERT_AT {
        return None;
    }
    let href = if scope == super::reports::SCOPE_ALL { format!("#/overseer/improvements?report={report}") } else { format!("#/projects/{}/improvements?report={report}", p.project) };
    let mut metrics = BTreeMap::new();
    metrics.insert("before".to_string(), b);
    metrics.insert("after".to_string(), a);
    metrics.insert("before_n".to_string(), summary.get("before_n").and_then(Value::as_f64).unwrap_or(0.0));
    metrics.insert("after_n".to_string(), summary.get("after_n").and_then(Value::as_f64).unwrap_or(0.0));
    Some(Finding {
        kind: FindingKind::ConsiderReverting,
        subject: format!("{report}/{}", p.id),
        title: format!("{} was applied and {} of {} moved the wrong way ({b:.3} → {a:.3}): consider reverting it", p.title, p.expected.metric, p.expected.subject),
        evidence: vec![href],
        metrics,
        estimated_savings: Savings { usd_per_week: 0.0, minutes_per_week: 0.0, basis: "not estimated: the measured change is the evidence".into() },
        confidence: 0.5,
        suggests: vec!["revert".into()],
    })
}

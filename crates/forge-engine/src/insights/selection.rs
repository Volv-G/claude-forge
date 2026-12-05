//! Evaluation of the model advisor (docs/design/self-improvement.md 7.5): the decisions of
//! `projects/<id>/model_decisions.jsonl` joined with the outcomes of the executions that carry their `advice_id`.
//!
//! Per advisor, mode and difficulty: success rate, retries, rounds, cost and duration. For shadow (`advise`)
//! decisions: how often the advice was cheaper than what ran, how the cheaper model fared where it actually ran (the
//! same subject and difficulty), and an estimated saving with an interval. A project moves from `advise` to `auto` only
//! when, over at least 30 decisions, the estimated success under the advice isn't lower than the actual one by more than
//! 5 points and the saving is positive; the same rule suggests going back to `advise`.

use super::findings::rank;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::Path;

/// Decisions needed before a mode change is suggested.
pub const MIN_DECISIONS: usize = 30;
/// The success rate under the advice may be at most this much (as a fraction) below the actual one.
pub const SUCCESS_MARGIN: f64 = 0.05;

/// One line of a decision log, as far as the evaluation needs it.
#[derive(Debug, Clone, Deserialize)]
pub struct Decision {
    pub id: String,
    pub ts: DateTime<Utc>,
    pub advisor: String,
    pub mode: String,
    pub subject: Value,
    pub advice: Option<Advice>,
    pub applied: Applied,
    #[serde(default)]
    pub switched: bool,
    /// Set by [`read_decisions`].
    #[serde(skip)]
    pub project: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Advice {
    pub difficulty: u8,
    pub model: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Applied {
    pub model: Option<String>,
    #[serde(default)]
    pub source: String,
}

/// What became of the execution a decision was for.
#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub ok: bool,
    pub retries: u64,
    pub cost_usd: f64,
    pub wall_ms: u64,
    /// The loop round (activation) of the execution.
    pub round: u64,
    pub model: Option<String>,
}

/// The decisions of `project` made within the window (a log line that doesn't parse is skipped).
pub fn read_decisions(path: &Path, project: &str, since: DateTime<Utc>, until: DateTime<Utc>) -> Vec<Decision> {
    let Ok(f) = std::fs::File::open(path) else { return vec![] };
    BufReader::new(f)
        .lines()
        .map_while(Result::ok)
        .filter_map(|l| serde_json::from_str::<Decision>(&l).ok())
        .filter(|d| d.ts >= since && d.ts <= until)
        .map(|d| Decision { project: project.to_string(), ..d })
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SelectionGroup {
    pub advisor: String,
    pub mode: String,
    /// The advisor's difficulty estimate (0: it gave none, a fallback).
    pub difficulty: u8,
    pub decisions: u64,
    pub success_rate: f64,
    pub retries_avg: f64,
    pub rounds_avg: f64,
    pub cost_avg_usd: f64,
    pub wall_ms_avg: f64,
}

/// An estimate with its 95% interval.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Interval {
    pub estimate: f64,
    pub low: f64,
    pub high: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProjectSelection {
    pub project: String,
    /// The project's `models.selection` now.
    pub mode: String,
    pub shadow_decisions: u64,
    pub auto_decisions: u64,
    /// Shadow decisions whose advice named a cheaper model than the one that ran.
    pub advice_cheaper: u64,
    /// ... and of those, how many have an observed outcome of the cheaper model for the same subject and difficulty.
    pub advice_cheaper_observed: u64,
    pub success_actual: f64,
    pub success_under_advice: f64,
    /// What following the advice would have saved over the window (only where the cheaper model's cost was observed).
    pub saving_usd: Interval,
    /// Executions of decisions that moved a resumed session to another model: how many, and what they cost
    /// (the cache miss of the first turn is part of that).
    pub switched: u64,
    pub switched_cost_usd: f64,
    /// `advise` → `auto` or back, when the rule says so; the reason is in `suggestion_why`.
    pub suggestion: Option<String>,
    pub suggestion_why: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SelectionSection {
    pub decisions: u64,
    pub joined: u64,
    pub groups: Vec<SelectionGroup>,
    pub projects: Vec<ProjectSelection>,
}

fn mean(v: &[f64]) -> f64 {
    if v.is_empty() {
        0.0
    } else {
        v.iter().sum::<f64>() / v.len() as f64
    }
}

/// The total of `xs` with a 95% interval from their spread (a single value has none).
fn interval_total(xs: &[f64]) -> Interval {
    let n = xs.len() as f64;
    let total: f64 = xs.iter().sum();
    if xs.len() < 2 {
        return Interval { estimate: total, low: total, high: total };
    }
    let m = total / n;
    let sd = (xs.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (n - 1.0)).sqrt();
    let half = 1.96 * sd * n.sqrt();
    Interval { estimate: total, low: total - half, high: total + half }
}

/// Evaluate `decisions` against `outcomes` (by decision id). `modes` gives each project's current setting.
pub fn evaluate(decisions: &[Decision], outcomes: &std::collections::HashMap<String, Outcome>, modes: &BTreeMap<String, String>) -> SelectionSection {
    let joined: Vec<(&Decision, &Outcome)> = decisions.iter().filter_map(|d| outcomes.get(&d.id).map(|o| (d, o))).collect();
    // Per advisor, mode and difficulty.
    let mut groups: BTreeMap<(String, String, u8), Vec<&Outcome>> = BTreeMap::new();
    for (d, o) in &joined {
        groups.entry((d.advisor.clone(), d.mode.clone(), d.advice.as_ref().map_or(0, |a| a.difficulty))).or_default().push(o);
    }
    let groups: Vec<SelectionGroup> = groups
        .into_iter()
        .map(|((advisor, mode, difficulty), os)| {
            let f = |g: &dyn Fn(&&Outcome) -> f64| mean(&os.iter().map(g).collect::<Vec<_>>());
            SelectionGroup {
                advisor,
                mode,
                difficulty,
                decisions: os.len() as u64,
                success_rate: f(&|o| o.ok as u8 as f64),
                retries_avg: f(&|o| o.retries as f64),
                rounds_avg: f(&|o| o.round as f64),
                cost_avg_usd: f(&|o| o.cost_usd),
                wall_ms_avg: f(&|o| o.wall_ms as f64),
            }
        })
        .collect();
    // What each model did for a subject at a difficulty (from any decision): (n, ok, cost sum).
    let mut seen: BTreeMap<(String, String, u8, String), (u64, u64, f64)> = BTreeMap::new();
    for (d, o) in &joined {
        let (Some(model), Some(a)) = (d.applied.model.clone(), d.advice.as_ref()) else { continue };
        let e = seen.entry((d.project.clone(), d.subject.to_string(), a.difficulty, model)).or_default();
        e.0 += 1;
        e.1 += o.ok as u64;
        e.2 += o.cost_usd;
    }
    let mut projects: BTreeMap<String, Vec<(&Decision, &Outcome)>> = BTreeMap::new();
    for (d, o) in &joined {
        projects.entry(d.project.clone()).or_default().push((d, o));
    }
    let projects = projects
        .into_iter()
        .map(|(project, rows)| {
            let shadow: Vec<&(&Decision, &Outcome)> = rows.iter().filter(|(d, _)| d.mode == "advise" && d.advice.is_some()).collect();
            let auto: Vec<&(&Decision, &Outcome)> = rows.iter().filter(|(d, _)| d.mode == "auto" && d.applied.source == "advisor").collect();
            let (mut actual, mut under, mut savings) = (vec![], vec![], vec![]);
            let (mut cheaper, mut observed) = (0u64, 0u64);
            for (d, o) in &shadow {
                actual.push(o.ok as u8 as f64);
                let a = d.advice.as_ref().unwrap();
                let ran = d.applied.model.as_deref().unwrap_or("");
                let is_cheaper = matches!((rank(&a.model), rank(ran)), (Some(x), Some(y)) if x < y);
                let sample = is_cheaper.then(|| seen.get(&(project.clone(), d.subject.to_string(), a.difficulty, a.model.clone()))).flatten().filter(|s| s.0 > 0);
                if is_cheaper {
                    cheaper += 1;
                }
                match sample {
                    Some((n, ok, cost)) => {
                        observed += 1;
                        under.push(*ok as f64 / *n as f64);
                        savings.push(o.cost_usd - cost / *n as f64);
                    }
                    // Following the advice changes nothing, or nothing is known of the cheaper model: as it went.
                    None => under.push(o.ok as u8 as f64),
                }
            }
            let (success_actual, success_under) = (mean(&actual), mean(&under));
            let saving = interval_total(&savings);
            let (switched, switched_cost) = rows.iter().filter(|(d, _)| d.switched && d.mode == "auto").fold((0u64, 0.0), |a, (_, o)| (a.0 + 1, a.1 + o.cost_usd));
            let mode = modes.get(&project).cloned().unwrap_or_default();
            let (mut suggestion, mut why) = (None, None);
            if mode == "advise" && shadow.len() >= MIN_DECISIONS && success_under >= success_actual - SUCCESS_MARGIN && saving.estimate > 0.0 {
                suggestion = Some("auto".to_string());
                why = Some(format!(
                    "over {} shadow decisions the estimated success under the advice is {:.0}% (actual {:.0}%) and following it would have saved ${:.2} (95% interval ${:.2} to ${:.2})",
                    shadow.len(), success_under * 100.0, success_actual * 100.0, saving.estimate, saving.low, saving.high
                ));
            }
            if mode == "auto" && auto.len() >= MIN_DECISIONS {
                // The shadow decisions of the same window are what ran without the advisor: the baseline.
                let base: Vec<f64> = shadow.iter().map(|(_, o)| o.ok as u8 as f64).collect();
                let base_cost = mean(&shadow.iter().map(|(_, o)| o.cost_usd).collect::<Vec<_>>());
                let auto_ok = mean(&auto.iter().map(|(_, o)| o.ok as u8 as f64).collect::<Vec<_>>());
                let auto_cost = mean(&auto.iter().map(|(_, o)| o.cost_usd).collect::<Vec<_>>());
                if shadow.len() >= 10 && (auto_ok < mean(&base) - SUCCESS_MARGIN || auto_cost >= base_cost) {
                    suggestion = Some("advise".to_string());
                    why = Some(format!(
                        "over {} auto decisions the success rate is {:.0}% against {:.0}% without the advisor and a turn costs ${:.3} against ${:.3}",
                        auto.len(), auto_ok * 100.0, mean(&base) * 100.0, auto_cost, base_cost
                    ));
                }
            }
            ProjectSelection {
                project,
                mode,
                shadow_decisions: shadow.len() as u64,
                auto_decisions: auto.len() as u64,
                advice_cheaper: cheaper,
                advice_cheaper_observed: observed,
                success_actual,
                success_under_advice: success_under,
                saving_usd: saving,
                switched,
                switched_cost_usd: switched_cost,
                suggestion,
                suggestion_why: why,
            }
        })
        .collect();
    SelectionSection { decisions: decisions.len() as u64, joined: joined.len() as u64, groups, projects }
}

#[cfg(test)]
mod tests;

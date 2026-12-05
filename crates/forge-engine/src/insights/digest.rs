//! A clipped view of a usage report for the analysis agent's prompt (docs/design/self-improvement.md
//! section 5.1): the headline and the biggest groups, shrunk until it fits `max_bytes`.

use super::aggregate::Report;
use serde_json::{json, Value};

/// Largest digest handed to the agent.
pub const DIGEST_BYTES: usize = 30 * 1024;

/// The report with at most `n` entries in each list; what is left out is counted in `omitted`.
fn shrink(r: &Report, n: usize) -> Value {
    let v = serde_json::to_value(r).unwrap_or(Value::Null);
    let mut out = json!({"window": v["window"], "scope": v["scope"], "truncation": v["truncation"], "executions_scanned": v["executions_scanned"], "chat_turns_scanned": v["chat_turns_scanned"], "headline": v["headline"]});
    let mut omitted = serde_json::Map::new();
    let mut take = |name: &str, list: &Value, out: &mut Value| {
        let items = list.as_array().cloned().unwrap_or_default();
        if items.len() > n {
            omitted.insert(name.to_string(), json!(items.len() - n));
        }
        out[name] = Value::Array(items.into_iter().take(n).collect());
    };
    for g in ["by_project", "by_pipeline", "by_node", "by_role", "by_type", "by_model", "by_model_source", "by_node_model", "by_week"] {
        let mut groups = out.get("groups").cloned().unwrap_or_else(|| json!({}));
        take(g, &v["groups"][g], &mut groups);
        out["groups"] = groups;
    }
    for l in ["repeated_reads", "long_outputs", "node_rounds", "slow_tasks", "prompt_sizes", "context_stats", "roles"] {
        take(l, &v[l], &mut out);
    }
    out["model_selection"] = v["model_selection"].clone();
    if !omitted.is_empty() {
        out["omitted"] = Value::Object(omitted);
    }
    out
}

/// The report clipped to at most `max_bytes` of JSON: each list is cut to the same length, longest
/// first, until it fits.
pub fn digest(r: &Report, max_bytes: usize) -> Value {
    let mut n = 50;
    loop {
        let v = shrink(r, n);
        if n <= 1 || v.to_string().len() <= max_bytes {
            return v;
        }
        n = (n * 2 / 3).max(1);
        if n == 1 {
            return shrink(r, 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::aggregate::*;
    use super::*;
    use chrono::{Duration, Utc};

    fn report(groups: usize) -> Report {
        let now = Utc::now();
        let g = |i: usize| Group { key: format!("project/role-{i}-{}", "x".repeat(40)), metrics: Metrics { items: i as u64, cost_usd: i as f64, ..Default::default() }, evidence: vec![format!("#/runs/r{i}?exec=a#1")] };
        Report {
            created_at: now,
            window: (now - Duration::days(7), now),
            scope: vec!["demo".into()],
            truncation: Truncation::default(),
            executions_scanned: 10,
            chat_turns_scanned: 2,
            log_bytes_scanned: 0,
            headline: Metrics { items: 12, ..Default::default() },
            groups: Groups { by_role: (0..groups).map(g).collect(), by_node: (0..groups).map(g).collect(), ..Default::default() },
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

    #[test]
    fn a_small_report_is_kept_and_a_big_one_is_cut_to_the_limit() {
        let small = digest(&report(3), DIGEST_BYTES);
        assert_eq!(small["groups"]["by_role"].as_array().unwrap().len(), 3);
        assert!(small.get("omitted").is_none());
        assert_eq!(small["headline"]["items"], 12);
        let big = report(2000);
        let d = digest(&big, DIGEST_BYTES);
        assert!(d.to_string().len() <= DIGEST_BYTES, "{}", d.to_string().len());
        assert!(d["groups"]["by_role"].as_array().unwrap().len() < 2000);
        assert!(d["omitted"]["by_role"].as_u64().unwrap() > 0);
        // the headline survives any cut
        assert_eq!(digest(&big, 10)["headline"]["items"], 12);
    }
}

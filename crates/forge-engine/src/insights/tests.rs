//! Fixture-based tests: synthetic data folders with run files and chat transcripts.

use super::aggregate::*;
use chrono::{DateTime, Duration, TimeZone, Utc};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// A unique data folder under the temp dir, removed on drop (only this folder).
struct Data(PathBuf);

impl Data {
    fn new() -> Data {
        static N: AtomicU32 = AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!("forge-insights-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        std::fs::create_dir_all(&p).unwrap();
        Data(p)
    }
    fn write(&self, rel: &str, text: &str) {
        let p = self.0.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
}

impl Drop for Data {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 2, 10, 0, 0).unwrap()
}

fn ts(sec: i64) -> String {
    (t0() + Duration::seconds(sec)).to_rfc3339()
}

/// One log line.
fn line(seq: u64, sec: i64, body: Value) -> String {
    let mut v = body;
    v["seq"] = json!(seq);
    v["ts"] = json!(ts(sec));
    format!("{v}\n")
}

fn tool_use(id: &str, name: &str, input: Value) -> Value {
    json!({"kind": "tool_use", "id": id, "name": name, "input": input})
}

fn tool_result(id: &str, content: &str, is_error: bool) -> Value {
    json!({"kind": "tool_result", "tool_use_id": id, "content": content, "is_error": is_error})
}

fn result(cost: f64, turns: u32, usage: Option<Value>, turn: Option<Value>) -> Value {
    let mut v = json!({"kind": "agent_result", "subtype": "success", "is_error": false, "num_turns": turns, "cost_usd": cost, "result": null, "structured_output": null});
    if let Some(u) = usage {
        v["usage"] = u;
    }
    if let Some(t) = turn {
        v["turn"] = t;
    }
    v
}

fn exec(id: &str, node: &str, kind: &str, activation: u32, start: i64, end: i64, status: &str, extra: Value) -> Value {
    let mut e = json!({"id": id, "node_id": node, "activation": activation, "name": node, "kind": kind, "status": status, "started_at": ts(start), "ended_at": ts(end)});
    for (k, v) in extra.as_object().unwrap() {
        e[k] = v.clone();
    }
    e
}

fn write_run(d: &Data, id: &str, project: Option<&str>, pipeline: &str, execs: Vec<Value>) {
    let mut m = serde_json::Map::new();
    for e in execs {
        m.insert(e["id"].as_str().unwrap().to_string(), e);
    }
    let mut run = json!({"id": id, "pipeline_name": pipeline, "spec": {}, "arguments": {}, "workspace": "/w", "status": "succeeded", "created_at": ts(0), "executions": m});
    if let Some(p) = project {
        run["project_id"] = json!(p);
    }
    d.write(&format!("runs/{id}/run.json"), &run.to_string());
}

fn opts(d: &Data, projects: &[&str]) -> Options {
    Options::new(&d.0, projects.iter().map(|s| s.to_string()).collect(), t0() - Duration::days(1), t0() + Duration::days(1))
}

fn group<'a>(g: &'a [Group], key: &str) -> &'a Metrics {
    &g.iter().find(|x| x.key == key).unwrap_or_else(|| panic!("no group {key}: {:?}", g.iter().map(|x| &x.key).collect::<Vec<_>>())).metrics
}

/// A worker run `r1` of project `demo`: a coder with tools, waits, a repeated read and a long output,
/// plus a test task and a second round of the same node.
fn standard(d: &Data) {
    d.write("projects/demo/project.json", &json!({"id": "demo", "workers": {"coder": {"type": "coder", "role": "abc"}, "scribe": {"role": "xyz!"}}}).to_string());
    let big = "x".repeat(10_000);
    let log1 = [
        line(1, 0, json!({"kind": "user_message", "text": "do the thing please"})),
        line(2, 10, tool_use("a", "Read", json!({"file_path": "src/a.rs"}))),
        line(3, 12, tool_result("a", &"r".repeat(4000), false)),
        line(4, 20, tool_use("b", "Read", json!({"file_path": "src/a.rs"}))),
        line(5, 24, tool_result("b", &"r".repeat(4000), false)),
        line(6, 30, tool_use("c", "Bash", json!({"command": "cargo test --workspace"}))),
        line(7, 90, tool_result("c", &big, true)),
        line(8, 100, result(0.5, 4, Some(json!({"input": 100, "output": 50, "cache_read": 700, "cache_creation": 200, "context_tokens": 5000})), None)),
    ]
    .concat();
    d.write("runs/r1/logs/code_1.jsonl", &log1);
    let log2 = [line(1, 200, json!({"kind": "user_message", "text": "again"})), line(2, 230, result(0.25, 2, Some(json!({"input": 10, "output": 5, "cache_read": 10, "cache_creation": 0})), None))].concat();
    d.write("runs/r1/logs/code_2.jsonl", &log2);
    write_run(
        d,
        "r1",
        Some("demo"),
        "dev-loop",
        vec![
            exec(
                "code#1",
                "code",
                "agent",
                1,
                0,
                100,
                "succeeded",
                json!({"waits": [{"kind": "worker_lock", "ms": 5000}, {"kind": "human", "ms": 1000}], "agent": {"runtime": "claude-code", "session_id": "s1", "model": "opus", "model_source": "role", "num_turns": 4, "cost_usd": 0.5, "worker": "coder",
                       "last_turn": {"status": "done", "started_at": ts(0), "retries": 1}}}),
            ),
            exec(
                "code#2",
                "code",
                "agent",
                2,
                200,
                230,
                "failed",
                json!({"agent": {"runtime": "claude-code", "session_id": "s1", "model": "sonnet", "model_source": "type", "num_turns": 2, "cost_usd": 0.25, "worker": "coder",
                       "last_turn": {"status": "unfinished", "started_at": ts(200), "retries": 2}}}),
            ),
            exec("test#1", "test", "task", 1, 100, 400, "succeeded", json!({})),
            exec("test#2", "test", "task", 2, 400, 460, "succeeded", json!({})),
            exec("root", "root", "pipeline", 0, 0, 460, "succeeded", json!({})),
        ],
    );
}

#[test]
fn aggregates_executions_by_every_dimension() {
    let d = Data::new();
    standard(&d);
    let r = aggregate(&opts(&d, &["demo"])).unwrap();
    // pipeline and root executions are not items: 2 agent + 2 task
    assert_eq!(r.executions_scanned, 4);
    assert_eq!(r.headline.items, 4);
    assert!((r.headline.cost_usd - 0.75).abs() < 1e-9);
    assert_eq!((r.headline.succeeded, r.headline.failed), (3, 1));
    assert_eq!(r.headline.turns, 6);
    assert_eq!(r.headline.tokens.input, 110);
    assert_eq!(r.headline.tokens.cache_read, 710);
    assert_eq!(r.headline.max_context, 5000);
    // tools
    assert_eq!(r.headline.tool_calls["Read"], 2);
    assert_eq!(r.headline.tool_calls["Bash"], 1);
    assert_eq!(r.headline.tool_errors, 1);
    // tool time: 2 + 4 + 60 seconds
    assert_eq!(r.headline.tool_ms, 66_000);
    // waits
    assert_eq!(r.headline.waits_ms["worker_lock"], 5000);
    assert_eq!(r.headline.waits_ms["human"], 1000);
    // reminders
    assert_eq!((r.headline.retries, r.headline.unfinished), (3, 1));
    // groups
    assert_eq!(r.groups.by_project.len(), 1);
    assert_eq!(group(&r.groups.by_pipeline, "dev-loop").items, 4);
    assert_eq!(group(&r.groups.by_node, "dev-loop/code").items, 2);
    assert_eq!(group(&r.groups.by_node, "dev-loop/test").items, 2);
    assert_eq!(group(&r.groups.by_role, "demo/coder").items, 2);
    assert_eq!(group(&r.groups.by_type, "coder").items, 2);
    assert!((group(&r.groups.by_model, "opus").cost_usd - 0.5).abs() < 1e-9);
    assert!((group(&r.groups.by_model, "sonnet").cost_usd - 0.25).abs() < 1e-9);
    assert_eq!(group(&r.groups.by_model_source, "role").items, 1);
    assert_eq!(group(&r.groups.by_week, "2026-W49").items, 4);
    // model time = wall - tool - waits
    let code = group(&r.groups.by_node, "dev-loop/code");
    assert_eq!(code.wall_ms, 130_000);
    assert_eq!(code.model_ms(), 130_000 - 66_000 - 6_000);
}

#[test]
fn finds_repeated_reads_long_outputs_rounds_slow_tasks_and_prompt_sizes() {
    let d = Data::new();
    standard(&d);
    let r = aggregate(&opts(&d, &["demo"])).unwrap();
    assert_eq!(r.headline.repeated_reads, 1);
    assert_eq!(r.headline.repeated_read_tokens, 1000);
    let rr = &r.repeated_reads[0];
    assert_eq!((rr.target.as_str(), rr.count, rr.wasted_tokens, rr.session.as_str()), ("Read:src/a.rs", 2, 1000, "s1"));
    assert_eq!((rr.run_id.as_deref(), rr.exec_id.as_deref()), (Some("r1"), Some("code#1")));
    // the 10 KB cargo output
    assert_eq!(r.headline.long_outputs, 1);
    let l = &r.long_outputs[0];
    assert_eq!((l.tool.as_str(), l.command.as_deref(), l.count, l.total_bytes), ("Bash", Some("cargo test --workspace"), 1, 10_000));
    // loop rounds: `code` and `test` both ran twice in r1
    let code = r.node_rounds.iter().find(|n| n.node == "code").unwrap();
    assert_eq!((code.runs, code.median, code.max), (1, 2, 2));
    // slow tasks: test took 300 s and 60 s
    let t = &r.slow_tasks[0];
    assert_eq!((t.node.as_str(), t.count, t.total_ms, t.max_ms, t.p50_ms), ("test", 2, 360_000, 300_000, 300_000));
    // prompt sizes
    let p = &r.prompt_sizes[0];
    assert_eq!(p.worker, "demo/coder");
    assert_eq!((p.role_chars, p.first_message_max, p.executions), (3, 19, 2));
    assert_eq!(p.first_message_avg, (19 + 5) / 2);
    // the report never carries tool output
    let json = serde_json::to_string(&r).unwrap();
    assert!(!json.contains("rrrrrrrr") && !json.contains("xxxxxxxx"));
}

#[test]
fn the_window_and_the_scope_limit_what_is_read() {
    let d = Data::new();
    standard(&d);
    // another project's run and a project-less run
    write_run(&d, "r2", Some("other"), "p", vec![exec("n#1", "n", "task", 1, 0, 10, "succeeded", json!({}))]);
    write_run(&d, "r3", None, "self-improve", vec![exec("n#1", "n", "task", 1, 0, 10, "succeeded", json!({}))]);
    let r = aggregate(&opts(&d, &["demo"])).unwrap();
    assert_eq!(r.executions_scanned, 4);
    assert!(r.groups.by_project.iter().all(|g| g.key == "demo"));
    let mut o = opts(&d, &["demo", "other"]);
    assert_eq!(aggregate(&o).unwrap().executions_scanned, 5);
    o.include_overseer = true;
    let all = aggregate(&o).unwrap();
    assert_eq!(all.executions_scanned, 6);
    assert!(all.scope.contains(&OVERSEER_KEY.to_string()));
    assert_eq!(group(&all.groups.by_project, OVERSEER_KEY).items, 1);
    // a window that excludes everything
    let mut o = opts(&d, &["demo"]);
    o.since = t0() + Duration::days(2);
    o.until = t0() + Duration::days(3);
    assert_eq!(aggregate(&o).unwrap().headline.items, 0);
    // window validation
    assert!(parse_window("7d").is_ok() && parse_window("90m").is_ok());
    assert!(parse_window("31d").is_err() && parse_window("0d").is_err() && parse_window("x").is_err() && parse_window("7").is_err());
    let mut o = opts(&d, &["demo"]);
    o.since = t0() - Duration::days(40);
    assert!(aggregate(&o).is_err());
}

#[test]
fn limits_truncate_and_say_so() {
    let d = Data::new();
    standard(&d);
    let mut o = opts(&d, &["demo"]);
    o.max_executions = 2;
    let r = aggregate(&o).unwrap();
    assert!(r.truncation.executions && r.executions_scanned == 2);
    // only the newest two (code#2 and test#2)
    assert_eq!(r.groups.by_node.len(), 2);
    assert_eq!(group(&r.groups.by_node, "dev-loop/code").items, 1);
    let mut o = opts(&d, &["demo"]);
    o.max_log_bytes = 10;
    let r = aggregate(&o).unwrap();
    assert!(r.truncation.log_bytes && !r.truncation.notes.is_empty());
    assert_eq!(r.headline.tool_calls.len(), 0, "no log was read");
    assert_eq!(r.headline.items, 4, "executions are still counted from run.json");
}

#[test]
fn raw_output_is_the_fallback_for_runs_before_usage_was_logged() {
    let d = Data::new();
    d.write("runs/old/logs/a_1.jsonl", &line(1, 0, json!({"kind": "user_message", "text": "hi"})));
    d.write(
        "runs/old/raw/a_1.jsonl",
        &format!(
            "{}\n{}\nnot json\n",
            json!({"type": "assistant", "message": {"usage": {"input_tokens": 1}}}),
            json!({"type": "result", "subtype": "success", "usage": {"input_tokens": 7, "output_tokens": 8, "cache_read_input_tokens": 9, "cache_creation_input_tokens": 1}})
        ),
    );
    write_run(&d, "old", Some("demo"), "p", vec![exec("a#1", "a", "agent", 1, 0, 5, "succeeded", json!({"agent": {"runtime": "claude-code", "num_turns": 1, "cost_usd": 0.1}}))]);
    let r = aggregate(&opts(&d, &["demo"])).unwrap();
    assert_eq!((r.headline.tokens.input, r.headline.tokens.output, r.headline.tokens.cache_read), (7, 8, 9));
    // a log with usage wins over the raw file
    d.write("runs/old/logs/a_1.jsonl", &line(1, 1, result(0.1, 1, Some(json!({"input": 100})), None)));
    let r = aggregate(&opts(&d, &["demo"])).unwrap();
    assert_eq!(r.headline.tokens.input, 100);
}

#[test]
fn prime_turns_come_from_the_chat_transcript() {
    let d = Data::new();
    let status = |s: &str, retries: u32| json!({"status": s, "started_at": ts(0), "retries": retries});
    let chat = [
        line(1, 0, json!({"kind": "agent_init", "session_id": "ps1", "model": "opus"})),
        line(2, 1, json!({"kind": "user_message", "text": "hello"})),
        line(3, 5, tool_use("a", "Read", json!({"file_path": "x"}))),
        line(4, 7, tool_result("a", "ok", false)),
        // an attempt, then the re-prompted final result with the turn status: ONE turn
        line(5, 20, result(0.1, 2, Some(json!({"input": 10, "cache_read": 30})), None)),
        line(6, 21, json!({"kind": "system", "text": "reminder"})),
        line(7, 40, result(0.2, 1, None, Some(status("done", 1)))),
        line(8, 100, json!({"kind": "user_message", "text": "next"})),
        line(9, 130, result(0.3, 3, None, Some(status("unfinished", 2)))),
    ]
    .concat();
    d.write("projects/demo/chat.jsonl", &chat);
    let r = aggregate(&opts(&d, &["demo"])).unwrap();
    assert_eq!(r.chat_turns_scanned, 2);
    let m = group(&r.groups.by_node, "(chat)/prime");
    assert_eq!((m.items, m.turns, m.retries, m.unfinished, m.succeeded, m.failed), (2, 6, 3, 1, 1, 1));
    assert!((m.cost_usd - 0.6).abs() < 1e-9);
    assert_eq!(m.tokens.input, 10);
    assert_eq!(m.tool_ms, 2000);
    assert_eq!(group(&r.groups.by_model, "opus").items, 2);
    assert_eq!(m.wall_ms, 39_000 + 30_000);
    // no overseer transcript without the all scope
    d.write("overseer/overseer.jsonl", &[line(1, 0, json!({"kind": "user_message", "text": "x"})), line(2, 9, result(1.0, 1, None, Some(status("done", 0))))].concat());
    assert!(aggregate(&opts(&d, &["demo"])).unwrap().groups.by_project.iter().all(|g| g.key == "demo"));
    let mut o = opts(&d, &["demo"]);
    o.include_overseer = true;
    let r = aggregate(&o).unwrap();
    assert_eq!(group(&r.groups.by_project, OVERSEER_KEY).items, 1);
}

#[test]
fn legacy_chat_without_turn_statuses_ends_a_turn_at_each_result() {
    let d = Data::new();
    let chat = [
        line(1, 0, json!({"kind": "user_message", "text": "a"})),
        line(2, 10, result(0.1, 1, None, None)),
        line(3, 20, json!({"kind": "user_message", "text": "b"})),
        line(4, 30, result(0.2, 1, None, None)),
    ]
    .concat();
    d.write("projects/demo/chat.jsonl", &chat);
    let r = aggregate(&opts(&d, &["demo"])).unwrap();
    assert_eq!(r.chat_turns_scanned, 2);
    assert!((r.headline.cost_usd - 0.3).abs() < 1e-9);
}

#[test]
fn an_empty_or_missing_data_dir_gives_an_empty_report() {
    let d = Data::new();
    let r = aggregate(&opts(&d, &["demo"])).unwrap();
    assert_eq!((r.headline.items, r.executions_scanned, r.chat_turns_scanned), (0, 0, 0));
    assert!(Path::new(&d.0).is_dir());
    // the report is serializable (the CLI writes it as JSON)
    let back: Report = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
    assert_eq!(back.headline, r.headline);
}

fn applied_proposal(applied_at: DateTime<Utc>, subject: &str, metric: &str, direction: &str) -> super::reports::Proposal {
    serde_json::from_value(json!({
        "id": "P1", "finding": 1, "project": "demo", "title": "use opus", "rationale": "", "risk": "",
        "change": {"kind": "advice", "text": "x"},
        "expected": {"subject": subject, "metric": metric, "direction": direction, "estimate": "-20%"},
        "status": "applied", "captured": {"kind": "none"}, "applied_at": applied_at,
    }))
    .unwrap()
}

/// `n` executions of node `code` starting at `from`, one hour apart, each costing `cost`.
fn node_runs(d: &Data, prefix: &str, from: DateTime<Utc>, n: i64, cost: f64) {
    for i in 0..n {
        let start = from + Duration::hours(i);
        let e = json!({"id": "code#1", "node_id": "code", "activation": 1, "name": "code", "kind": "agent", "status": "succeeded", "started_at": start.to_rfc3339(), "ended_at": (start + Duration::minutes(5)).to_rfc3339(),
            "agent": {"runtime": "claude-code", "num_turns": 2, "cost_usd": cost, "worker": "coder", "model": "opus"}});
        let run = json!({"id": format!("{prefix}{i}"), "pipeline_name": "dev-loop", "spec": {}, "arguments": {}, "workspace": "/w", "status": "succeeded", "created_at": start.to_rfc3339(), "project_id": "demo", "executions": {"code#1": e}});
        d.write(&format!("runs/{prefix}{i}/run.json"), &run.to_string());
    }
}

#[test]
fn a_proposal_is_measured_before_and_after_and_too_little_data_is_not_a_result() {
    use super::measure::*;
    let d = Data::new();
    let applied = Utc.with_ymd_and_hms(2026, 12, 10, 0, 0, 0).unwrap();
    let now = applied + Duration::days(8);
    node_runs(&d, "b", applied - Duration::days(3), 6, 1.0);
    node_runs(&d, "a", applied + Duration::days(1), 6, 2.0);
    // the cost per execution of the node doubled: worse, and by more than 20%
    let p = applied_proposal(applied, "dev-loop/code", "cost_usd", "down");
    let s = measure(&d.0, &p, now).unwrap();
    assert_eq!((s["before"].as_f64(), s["after"].as_f64(), s["before_n"].as_u64(), s["after_n"].as_u64()), (Some(1.0), Some(2.0), Some(6), Some(6)));
    assert_eq!((s["verdict"].as_str(), s["change_pct"].as_f64(), s["final"].as_bool()), (Some("worse"), Some(100.0), Some(true)));
    assert!(s.get("insufficient").is_none());
    // the same data for a metric that should go up: improved
    assert_eq!(measure(&d.0, &applied_proposal(applied, "dev-loop/code", "cost_usd", "up"), now).unwrap()["verdict"], "improved");
    // by role too
    let by_role = measure(&d.0, &applied_proposal(applied, "demo/coder", "turns", "down"), now).unwrap();
    assert_eq!(by_role["verdict"], "unchanged");
    // too few executions after the apply: insufficient, and not final until the week is over
    let early = measure(&d.0, &p, applied + Duration::days(1) + Duration::hours(2)).unwrap();
    assert_eq!((early["insufficient"].as_bool(), early["after_n"].as_u64(), early["final"].as_bool()), (Some(true), Some(3), Some(false)));
    assert_eq!(super::measure::measure(&d.0, &applied_proposal(applied, "dev-loop/nope", "cost_usd", "down"), now).unwrap()["insufficient"], true);
    assert!(known_metric("retries") && known_metric("cache_hit_ratio") && !known_metric("vibes"));
    assert_eq!(verdict(10.0, 10.5, "down"), "unchanged");
    assert_eq!(verdict(0.0, 0.0, "down"), "unchanged");
}

#[test]
fn a_clearly_worse_applied_proposal_becomes_a_consider_reverting_finding() {
    use super::measure::*;
    let d = Data::new();
    let applied = Utc::now() - Duration::days(8);
    node_runs(&d, "b", applied - Duration::days(3), 6, 1.0);
    node_runs(&d, "a", applied + Duration::days(1), 6, 2.0);
    d.write("projects/demo/project.json", &json!({"id": "demo", "name": "demo", "workspace": "/w", "created_at": "2026-01-01T00:00:00Z"}).to_string());
    let projects = std::sync::Arc::new(crate::projects::ProjectStore::open(&d.0).unwrap());
    let store = super::reports::ReportStore::new(projects, &d.0);
    let mut p = applied_proposal(applied, "dev-loop/code", "cost_usd", "down");
    let mut ok = applied_proposal(applied, "dev-loop/code", "turns", "down");
    ok.id = "P2".into();
    p.expected.estimate = "-20%".into();
    let report = super::reports::ImprovementReport { id: "r1".into(), scope: "demo".into(), window: (applied, applied), run_id: "x".into(), created_at: applied, cost_usd: 0.0, headline: Value::Null, findings: vec![], proposals: vec![p, ok], question: None };
    store.save_new(&report).unwrap();
    let found = measure_scope(&store, &d.0, "demo", Utc::now());
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!((found[0].kind, found[0].subject.as_str()), (super::findings::FindingKind::ConsiderReverting, "r1/P1"));
    assert_eq!(found[0].evidence, ["#/projects/demo/improvements?report=r1"]);
    // the measurements are stored in the report
    let stored = store.get("demo", "r1").unwrap();
    assert_eq!(stored.proposals[0].measurement.as_ref().unwrap().summary["verdict"], "worse");
    assert_eq!(stored.proposals[1].measurement.as_ref().unwrap().summary["verdict"], "unchanged");
    // a final measurement is kept, and still reported while the proposal stays applied
    assert_eq!(measure_scope(&store, &d.0, "demo", Utc::now()).len(), 1);
}

#[test]
fn the_report_joins_advisor_decisions_with_the_outcomes_of_their_executions() {
    let d = Data::new();
    d.write("projects/demo/project.json", &json!({"id": "demo", "name": "demo", "workspace": "/w", "created_at": "2026-01-01T00:00:00Z", "models": {"selection": "advise"}}).to_string());
    let mut decisions = String::new();
    let mut execs = serde_json::Map::new();
    for i in 0..3 {
        let id = format!("dec{i}");
        decisions.push_str(&format!("{}\n", json!({"id": id, "ts": ts(10 + i), "advisor": "rules", "mode": "advise", "subject": {"kind": "worker_turn", "worker": "coder", "type": "coder"},
            "advice": {"difficulty": 2, "model": "haiku"}, "applied": {"model": "sonnet", "source": "default"}, "switched": false})));
        let name = format!("code#{}", i + 1);
        execs.insert(name.clone(), exec(&name, "code", "agent", (i + 1) as u32, 20 * i, 20 * i + 10, if i == 2 { "failed" } else { "succeeded" }, json!({"agent": {"runtime": "claude-code", "num_turns": 1, "cost_usd": 1.5, "worker": "coder", "model": "sonnet", "advice_id": id}})));
    }
    d.write("projects/demo/model_decisions.jsonl", &decisions);
    let run = json!({"id": "r1", "pipeline_name": "dev-loop", "spec": {}, "arguments": {}, "workspace": "/w", "status": "succeeded", "created_at": ts(0), "project_id": "demo", "executions": execs});
    d.write("runs/r1/run.json", &run.to_string());
    let r = aggregate(&opts(&d, &["demo"])).unwrap();
    let s = &r.model_selection;
    assert_eq!((s.decisions, s.joined), (3, 3));
    assert_eq!(s.groups.len(), 1);
    assert_eq!((s.groups[0].advisor.as_str(), s.groups[0].mode.as_str(), s.groups[0].difficulty, s.groups[0].decisions), ("rules", "advise", 2, 3));
    assert!((s.groups[0].success_rate - 2.0 / 3.0).abs() < 1e-9);
    assert!((s.groups[0].cost_avg_usd - 1.5).abs() < 1e-9);
    let p = &s.projects[0];
    assert_eq!((p.project.as_str(), p.mode.as_str(), p.shadow_decisions, p.advice_cheaper), ("demo", "advise", 3, 3));
    // too few decisions for a suggestion
    assert!(p.suggestion.is_none());
}

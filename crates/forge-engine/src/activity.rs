//! Agent activity: what a worker (or Prime) is doing right now and has done,
//! per instance (the main workspace or one worktree). Read-only views built from
//! the run records and the Prime chat transcript; nothing here changes how agents run.

use crate::model::{ExecKind, ExecStatus, Execution, LogBody, LogEntry, Run};
use crate::turn::TurnState;
use chrono::{DateTime, Utc};
use serde::Serialize;

/// Default and maximum number of recent items per instance.
pub const DEFAULT_LIMIT: usize = 20;
pub const MAX_LIMIT: usize = 100;

/// One execution of a worker (or one Prime turn).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ActivityItem {
    /// Workers: the run and execution (`code#2`). Prime turns have neither.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pipeline: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exec_id: Option<String>,
    /// `running`, `succeeded`, `failed`, `cancelled`, ... (an errored Prime turn is `failed`).
    pub status: String,
    pub awaiting_human: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
    pub cost_usd: f64,
    /// Agent turns (`num_turns`).
    pub turns: u32,
    /// Tool calls (Prime turns).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steps: Option<u32>,
    /// One line: the result, or the error.
    pub summary: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ActivityTotals {
    pub executions: usize,
    pub cost_today_usd: f64,
    pub cost_total_usd: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InstanceActivity {
    /// Worktree id (`<worker>/<name>`); `""` is the main workspace.
    pub worktree: String,
    /// What this instance is dedicated to.
    #[serde(default)]
    pub labels: Vec<String>,
    pub session_id: Option<String>,
    pub busy: bool,
    pub current: Option<ActivityItem>,
    /// Newest first, not including `current`.
    pub recent: Vec<ActivityItem>,
    pub totals: ActivityTotals,
    pub last_used_at: Option<DateTime<Utc>>,
    /// How the instance's latest turn ended (see docs/turns.md).
    pub last_turn: Option<crate::turn::TurnStatus>,
}

/// Accumulates one instance's executions across runs.
#[derive(Default)]
struct InstanceScan {
    running: Vec<ActivityItem>,
    done: Vec<ActivityItem>,
    totals: ActivityTotals,
}

/// Scans runs for the executions of one worker, grouped by instance.
pub struct WorkerScan {
    worker: String,
    now: DateTime<Utc>,
    by_instance: std::collections::HashMap<String, InstanceScan>,
}

fn status_str(s: ExecStatus) -> String {
    serde_json::to_value(s).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
}

/// The first non-empty line of `s`, cut to `max` characters.
pub fn one_line(s: &str, max: usize) -> String {
    let line = s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    if line.chars().count() > max {
        let cut: String = line.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    } else {
        line.to_string()
    }
}

fn exec_summary(e: &Execution) -> String {
    if let Some(err) = e.error.as_deref().filter(|s| !s.trim().is_empty()) {
        return one_line(err, 200);
    }
    e.outputs.get("result").and_then(|v| v.as_str()).map(|s| one_line(s, 200)).unwrap_or_default()
}

fn newest_first(v: &mut [ActivityItem]) {
    v.sort_by(|a, b| b.started_at.cmp(&a.started_at));
}

impl WorkerScan {
    pub fn new(worker: &str, now: DateTime<Utc>) -> Self {
        WorkerScan { worker: worker.to_string(), now, by_instance: Default::default() }
    }

    /// Take the worker's agent executions out of one run.
    pub fn add_run(&mut self, run: &Run) {
        let instance = run.worktree.clone().unwrap_or_default();
        for e in run.executions.values() {
            let Some(a) = e.agent.as_ref().filter(|a| e.kind == ExecKind::Agent && a.worker.as_deref() == Some(self.worker.as_str())) else {
                continue;
            };
            let item = ActivityItem {
                run_id: Some(run.id.clone()),
                run_label: run.label.clone(),
                pipeline: Some(run.pipeline_name.clone()),
                exec_id: Some(e.id.clone()),
                status: status_str(e.status),
                awaiting_human: e.awaiting_human,
                started_at: e.started_at,
                ended_at: e.ended_at,
                cost_usd: a.cost_usd,
                turns: a.num_turns,
                steps: None,
                summary: exec_summary(e),
            };
            let inst = self.by_instance.entry(instance.clone()).or_default();
            inst.totals.executions += 1;
            inst.totals.cost_total_usd += a.cost_usd;
            if e.started_at.is_some_and(|t| t.date_naive() == self.now.date_naive()) {
                inst.totals.cost_today_usd += a.cost_usd;
            }
            if e.status == ExecStatus::Running {
                inst.running.push(item);
            } else {
                inst.done.push(item);
            }
        }
    }

    /// The instance's activity: `current` is the newest running execution,
    /// `recent` the newest `limit` others.
    pub fn instance(&mut self, worktree: &str, session_id: Option<String>, busy: bool, last_used_at: Option<DateTime<Utc>>, limit: usize) -> InstanceActivity {
        let mut scan = self.by_instance.remove(worktree).unwrap_or_default();
        newest_first(&mut scan.running);
        let mut running = scan.running.into_iter();
        let current = running.next();
        let mut recent: Vec<ActivityItem> = running.chain(scan.done).collect();
        newest_first(&mut recent);
        recent.truncate(limit.clamp(1, MAX_LIMIT));
        InstanceActivity { worktree: worktree.to_string(), labels: vec![], session_id, busy, current, recent, totals: scan.totals, last_used_at, last_turn: None }
    }

    /// Worktree ids seen in runs that haven't been taken yet.
    pub fn seen(&self) -> Vec<String> {
        self.by_instance.keys().cloned().collect()
    }
}

/// Busy instances first, then the most recently active, then by name (main first).
pub fn sort_instances(v: &mut [InstanceActivity]) {
    let last = |i: &InstanceActivity| i.current.as_ref().or(i.recent.first()).and_then(|x| x.started_at).or(i.last_used_at);
    v.sort_by(|a, b| b.busy.cmp(&a.busy).then_with(|| last(b).cmp(&last(a))).then_with(|| a.worktree.cmp(&b.worktree)));
}

/// Prime's turns from the chat transcript. A turn ends at the `agent_result`
/// that carries its final status; earlier results of the same turn (reprompt
/// attempts) are folded into it. The synthetic `interrupted` marker is shown but
/// is not an execution. A turn starts at the first user message after the
/// previous one, or at the `started_at` of its status (Forge-started turns
/// have no user message). A result without a status is a reprompt attempt when
/// the turn's final result (with a status) follows before the next user message;
/// otherwise (transcripts from before turn statuses existed) it counts as a turn.
pub fn prime_activity(entries: &[LogEntry], busy: bool, session_id: Option<String>, now: DateTime<Utc>, limit: usize) -> InstanceActivity {
    let mut done: Vec<ActivityItem> = Vec::new();
    let mut totals = ActivityTotals::default();
    let mut start: Option<DateTime<Utc>> = None;
    let mut steps = 0u32;
    let (mut pending_cost, mut pending_turns) = (0.0f64, 0u32);
    let mut fold = crate::runtime::CostFold::default();
    // Results without a status that are followed by their turn's final result: reprompt attempts.
    let mut attempt = vec![false; entries.len()];
    let mut final_follows = false;
    for (i, e) in entries.iter().enumerate().rev() {
        match &e.body {
            LogBody::UserMessage { .. } => final_follows = false,
            LogBody::AgentResult { turn: Some(_), .. } => final_follows = true,
            LogBody::AgentResult { turn: None, is_error: false, .. } => attempt[i] = final_follows,
            _ => {}
        }
    }
    for (i, e) in entries.iter().enumerate() {
        match &e.body {
            LogBody::UserMessage { .. } => {
                start.get_or_insert(e.ts);
            }
            LogBody::ToolUse { .. } => steps += 1,
            LogBody::AgentResult { is_error, num_turns, cost_usd, cumulative_cost_usd, result, subtype, turn, .. } => {
                let cost_usd = &fold.turn_cost(*cost_usd, *cumulative_cost_usd);
                totals.cost_total_usd += cost_usd;
                if e.ts.date_naive() == now.date_naive() {
                    totals.cost_today_usd += cost_usd;
                }
                // A reprompt attempt: folded into the turn's final result.
                if attempt[i] {
                    pending_cost += cost_usd;
                    pending_turns += num_turns;
                    continue;
                }
                let interrupted = turn.as_ref().is_some_and(|t| t.status == TurnState::Interrupted);
                if !interrupted {
                    totals.executions += 1;
                }
                let summary = match result.as_deref().map(|r| one_line(r, 200)).filter(|s| !s.is_empty()) {
                    Some(s) => s,
                    None if *is_error => subtype.clone(),
                    None => String::new(),
                };
                let started = start.take().or_else(|| turn.as_ref().map(|t| t.started_at)).unwrap_or(e.ts);
                done.push(ActivityItem {
                    run_id: None,
                    run_label: None,
                    pipeline: None,
                    exec_id: None,
                    status: if interrupted { "interrupted" } else if *is_error { "failed" } else { "succeeded" }.into(),
                    awaiting_human: false,
                    started_at: Some(started),
                    ended_at: Some(e.ts),
                    cost_usd: cost_usd + std::mem::take(&mut pending_cost),
                    turns: num_turns + std::mem::take(&mut pending_turns),
                    steps: Some(steps),
                    summary,
                });
                steps = 0;
            }
            _ => {}
        }
    }
    let current = busy.then(|| ActivityItem {
        run_id: None,
        run_label: None,
        pipeline: None,
        exec_id: None,
        status: "running".into(),
        awaiting_human: false,
        started_at: start.or_else(|| entries.last().map(|e| e.ts)),
        ended_at: None,
        cost_usd: 0.0,
        turns: 0,
        steps: Some(steps),
        summary: String::new(),
    });
    done.reverse();
    done.truncate(limit.clamp(1, MAX_LIMIT));
    InstanceActivity { worktree: String::new(), labels: vec![], session_id, busy, current, recent: done, totals, last_used_at: entries.last().map(|e| e.ts), last_turn: None }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentInfo, RunStatus};
    use chrono::Duration;
    use indexmap::IndexMap;

    fn exec(id: &str, worker: &str, status: ExecStatus, started: DateTime<Utc>, cost: f64, result: &str) -> Execution {
        let mut e = Execution::new(id.into(), Some("root".into()), id.split('#').next().unwrap().into(), id.into(), ExecKind::Agent);
        e.status = status;
        e.started_at = Some(started);
        e.agent = Some(AgentInfo { runtime: "claude-code".into(), worker: Some(worker.into()), cost_usd: cost, num_turns: 2, ..Default::default() });
        e.outputs = serde_json::json!({ "result": result });
        e
    }

    fn run(id: &str, worktree: Option<&str>, execs: Vec<Execution>) -> Run {
        Run {
            id: id.into(),
            pipeline_name: "build".into(),
            pipeline_source: None,
            label: Some(format!("label {id}")),
            created_by: None,
            project_id: Some("p".into()),
            origin: None,
            trigger: None,
            worktree: worktree.map(String::from),
            spec: Default::default(),
            graph: None,
            arguments: serde_json::Value::Null,
            workspace: String::new(),
            status: RunStatus::Running,
            paused: false,
            created_at: Utc::now(),
            ended_at: None,
            error: None,
            outputs: serde_json::Value::Null,
            executions: execs.into_iter().map(|e| (e.id.clone(), e)).collect::<IndexMap<_, _>>(),
            insights_scope: None,
            review_policy: None,
            backlog_item: None,
            base_commit: None,
            parked: None,
            parent: None,
        }
    }

    #[test]
    fn scan_groups_by_instance_and_orders() {
        let now = Utc::now();
        let ago = |h: i64| now - Duration::hours(h);
        let mut failed = exec("code#2", "coder", ExecStatus::Failed, ago(2), 0.5, "");
        failed.error = Some("boom\nsecond line".into());
        let runs = vec![
            run("r1", None, vec![exec("code#1", "coder", ExecStatus::Succeeded, ago(5), 1.0, "did it\nmore"), failed, exec("rev#1", "reviewer", ExecStatus::Succeeded, ago(1), 9.0, "x")]),
            run("r2", Some("coder/pages"), vec![exec("code#1", "coder", ExecStatus::Running, ago(0), 0.25, "")]),
            run("r3", None, vec![exec("code#1", "coder", ExecStatus::Succeeded, ago(100), 2.0, "old")]),
        ];
        let mut scan = WorkerScan::new("coder", now);
        runs.iter().for_each(|r| scan.add_run(r));
        let mut seen = scan.seen();
        seen.sort();
        assert_eq!(seen, vec!["", "coder/pages"]);

        let main = scan.instance("", Some("s".into()), false, None, 2);
        assert!(main.current.is_none());
        let ids: Vec<_> = main.recent.iter().map(|i| i.exec_id.clone().unwrap()).collect();
        assert_eq!(ids, vec!["code#2", "code#1"]);
        assert_eq!(main.recent[0].summary, "boom");
        assert_eq!(main.recent[0].status, "failed");
        assert_eq!(main.recent[1].summary, "did it");
        assert_eq!(main.totals.executions, 3, "totals cover all runs, not just recent");
        assert!((main.totals.cost_total_usd - 3.5).abs() < 1e-9);
        assert!(main.totals.cost_today_usd <= 1.5 + 1e-9, "the 100-hour-old run is not today");

        let wt = scan.instance("coder/pages", None, true, None, 20);
        let cur = wt.current.unwrap();
        assert_eq!((cur.run_id.as_deref(), cur.exec_id.as_deref(), cur.status.as_str()), (Some("r2"), Some("code#1"), "running"));
        assert!(wt.recent.is_empty());
    }

    #[test]
    fn instances_sort_busy_first() {
        let mk = |wt: &str, busy: bool, ago: i64| InstanceActivity {
            worktree: wt.into(),
            labels: vec![],
            session_id: None,
            busy,
            current: None,
            recent: vec![],
            totals: Default::default(),
            last_used_at: Some(Utc::now() - Duration::hours(ago)),
            last_turn: None,
        };
        let mut v = vec![mk("", false, 1), mk("coder/a", true, 9), mk("coder/b", false, 0)];
        sort_instances(&mut v);
        assert_eq!(v.iter().map(|i| i.worktree.as_str()).collect::<Vec<_>>(), vec!["coder/a", "coder/b", ""]);
    }

    fn entry(seq: u64, ts: DateTime<Utc>, body: LogBody) -> LogEntry {
        LogEntry { seq, ts, body }
    }

    #[test]
    fn prime_turns() {
        let now = Utc::now();
        let t = |m: i64| now - Duration::minutes(m);
        let user = |s: &str| LogBody::UserMessage { text: s.into(), author: None, images: vec![], files: vec![], context: None, steer: false };
        let tool = || LogBody::ToolUse { id: "t".into(), name: "Bash".into(), input: serde_json::Value::Null };
        let result = |cost: f64, err: bool, text: &str| LogBody::AgentResult { subtype: "success".into(), is_error: err, num_turns: 3, cost_usd: cost, cumulative_cost_usd: Some(cost), result: Some(text.into()), structured_output: None, turn: None, usage: None };
        let entries = vec![
            entry(1, t(30), user("a")),
            entry(2, t(29), tool()),
            entry(3, t(29), tool()),
            entry(4, t(28), result(0.5, false, "first done\nx")),
            entry(5, t(10), user("b")),
            entry(6, t(9), user("b2")),
            entry(7, t(8), result(1.0, true, "")),
            entry(8, t(2), user("c")),
            entry(9, t(1), tool()),
        ];
        let a = prime_activity(&entries, true, Some("s".into()), now, 10);
        assert_eq!(a.totals.executions, 2);
        assert!((a.totals.cost_total_usd - 1.5).abs() < 1e-9);
        assert_eq!(a.recent.len(), 2);
        assert_eq!(a.recent[0].status, "failed");
        assert_eq!(a.recent[0].summary, "success");
        assert_eq!(a.recent[0].started_at, Some(t(10)));
        assert_eq!(a.recent[1].steps, Some(2));
        assert_eq!(a.recent[1].summary, "first done");
        let cur = a.current.unwrap();
        assert_eq!((cur.started_at, cur.steps), (Some(t(2)), Some(1)));
        assert!(prime_activity(&entries, false, None, now, 1).current.is_none());
        assert_eq!(prime_activity(&entries, false, None, now, 1).recent.len(), 1);
    }

    #[test]
    fn prime_turns_count_forge_started_reprompt_and_recovery_turns_once() {
        use crate::turn::TurnStatus;
        let now = Utc::now();
        let t = |m: i64| now - Duration::minutes(m);
        let user = |s: &str| LogBody::UserMessage { text: s.into(), author: None, images: vec![], files: vec![], context: None, steer: false };
        let tool = || LogBody::ToolUse { id: "t".into(), name: "Bash".into(), input: serde_json::Value::Null };
        let res = |cost: f64, turn: Option<TurnStatus>, sub: &str, err: bool| LogBody::AgentResult { subtype: sub.into(), is_error: err, num_turns: 1, cost_usd: cost, cumulative_cost_usd: Some(cost), result: Some("r".into()), structured_output: None, turn, usage: None };
        let fin = |started: DateTime<Utc>, state: TurnState| {
            let mut s = TurnStatus::running(started, false);
            s.status = state;
            s
        };
        let entries = vec![
            // user turn with one reprompt: two results, one turn
            entry(1, t(60), user("go")),
            entry(2, t(59), tool()),
            entry(3, t(58), res(0.25, None, "success", false)),
            entry(4, t(57), tool()),
            entry(5, t(56), res(0.5, Some(fin(t(60), TurnState::Done)), "success", false)),
            // a server restart interrupted a turn: synthetic result, not an execution
            entry(6, t(40), res(0.0, Some(fin(t(50), TurnState::Interrupted)), "interrupted", true)),
            // the Forge-started recovery turn has no user message
            entry(7, t(30), tool()),
            entry(8, t(20), res(1.0, Some(fin(t(30), TurnState::Done)), "success", false)),
        ];
        let a = prime_activity(&entries, false, None, now, 10);
        assert_eq!(a.totals.executions, 2, "interrupted marker and reprompt are not executions");
        assert!((a.totals.cost_total_usd - 1.75).abs() < 1e-9);
        assert_eq!(a.recent.len(), 3);
        let (newest, interrupted, first) = (&a.recent[0], &a.recent[1], &a.recent[2]);
        assert_eq!((newest.started_at, newest.ended_at), (Some(t(30)), Some(t(20))));
        assert_eq!(interrupted.status, "interrupted");
        assert_eq!((first.started_at, first.status.as_str(), first.steps), (Some(t(60)), "succeeded", Some(2)));
        assert!((first.cost_usd - 0.75).abs() < 1e-9);
    }
}

/// What a worker is doing and has done, per instance (busy first). `worktree`
/// limits it to one instance (`""` or `main`: the main workspace). Scans the
/// in-memory run records of the project (no disk reads).
pub fn worker_activity(
    projects: &crate::projects::ProjectStore,
    registry: &crate::run_registry::RunRegistry,
    project: &str,
    worker: &str,
    worktree: Option<&str>,
    limit: usize,
) -> Result<(crate::projects::Worker, Vec<InstanceActivity>), crate::error::EngineError> {
    use crate::error::EngineError;
    let p = projects.get(project).ok_or_else(|| EngineError::NotFound(format!("project `{project}` not found")))?;
    let w = p.workers.get(worker).cloned().ok_or_else(|| EngineError::NotFound(format!("role `{worker}` not found")))?;
    let only = worktree.map(|t| if t == "main" { "" } else { t });
    let mut scan = WorkerScan::new(worker, Utc::now());
    for h in registry.handles() {
        let st = h.state.lock().unwrap();
        if st.project_id.as_deref() == Some(project) && st.executions.values().any(|e| e.agent.as_ref().is_some_and(|a| a.worker.as_deref() == Some(worker))) {
            scan.add_run(&st);
        }
    }
    // The main workspace, every instance with a session, every worktree the worker owns, and any seen in runs.
    let mut keys: Vec<String> = vec![String::new()];
    keys.extend(w.instances.keys().cloned());
    keys.extend(p.worktrees.values().filter(|t| t.worker == worker).map(|t| t.id()));
    keys.extend(scan.seen());
    let mut seen = std::collections::HashSet::new();
    keys.retain(|k| only.is_none_or(|o| o == k) && seen.insert(k.clone()));
    let mut out: Vec<InstanceActivity> = keys
        .into_iter()
        .map(|k| {
            let i = w.instances.get(&k);
            let mut a = scan.instance(&k, i.and_then(|i| i.session_id.clone()), i.is_some_and(|i| i.busy), i.and_then(|i| i.last_used_at), limit);
            a.labels = i.map(|i| i.labels.clone()).unwrap_or_default();
            a.last_turn = i.and_then(|i| i.last_turn.clone());
            a
        })
        .collect();
    sort_instances(&mut out);
    Ok((w, out))
}

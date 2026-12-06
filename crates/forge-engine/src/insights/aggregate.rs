//! The usage report: metrics of section 4.2 of docs/design/self-improvement.md over runs, project
//! chats and (for an authorised `all` scope) the overseer's chat, grouped by project, pipeline,
//! node, role, type, model and week. It only reads: JSON/JSONL files, streamed line by line, within
//! the size limits of section 6. The report holds counts, sizes, durations, tool names, file paths
//! and command names, never the contents of tool output.

use crate::model::{ExecKind, ExecStatus, Execution, LogBody, LogEntry, Run, WaitKind};
use crate::store::exec_file_token;
use crate::types::turn::{TurnState, TurnStatus};
use crate::types::usage::{Tokens, Usage};
use chrono::{DateTime, Datelike, Duration, Utc};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A tool result larger than this is a "long output" (the log keeps at most 16 KB of it).
pub const LONG_OUTPUT_BYTES: usize = 8 * 1024;
/// The project name the overseer's own turns and project-less runs are reported under.
pub const OVERSEER_KEY: &str = "(overseer)";
const MAX_EXECUTIONS: usize = 5000;
const MAX_LOG_BYTES: u64 = 500 * 1024 * 1024;
const MAX_WINDOW_DAYS: i64 = 30;

#[derive(Debug, Clone)]
pub struct Options {
    /// The data folder (`runs/`, `projects/`, `overseer/` live in it).
    pub data_dir: PathBuf,
    /// The projects to analyse. Callers take this from a validated source (section 5.1 (b)), never from free text.
    pub projects: Vec<String>,
    /// Also analyse the overseer's chat and project-less runs (an authorised `scope: all`).
    pub include_overseer: bool,
    pub since: DateTime<Utc>,
    pub until: DateTime<Utc>,
    pub max_executions: usize,
    pub max_log_bytes: u64,
}

impl Options {
    pub fn new(data_dir: impl Into<PathBuf>, projects: Vec<String>, since: DateTime<Utc>, until: DateTime<Utc>) -> Options {
        Options { data_dir: data_dir.into(), projects, include_overseer: false, since, until, max_executions: MAX_EXECUTIONS, max_log_bytes: MAX_LOG_BYTES }
    }
}

/// Parse a window like `7d`, `12h` or `90m`; at most 30 days.
pub fn parse_window(s: &str) -> Result<Duration, String> {
    let s = s.trim();
    let bad = || format!("bad window `{s}` (like 7d, 12h or 90m)");
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: i64 = num.parse().map_err(|_| bad())?;
    let d = match unit {
        "d" => Duration::days(n),
        "h" => Duration::hours(n),
        "m" => Duration::minutes(n),
        _ => return Err(bad()),
    };
    if d <= Duration::zero() || d > Duration::days(MAX_WINDOW_DAYS) {
        return Err(format!("the window must be between 1 minute and {MAX_WINDOW_DAYS} days"));
    }
    Ok(d)
}

/// Additive metrics of a set of executions or Prime/overseer turns.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Metrics {
    /// Executions and chat turns.
    pub items: u64,
    pub succeeded: u64,
    pub failed: u64,
    pub turns: u64,
    pub wall_ms: u64,
    pub max_wall_ms: u64,
    /// Time between a tool call and its result.
    pub tool_ms: u64,
    /// Waits by kind (`worker_lock`, `agent_slot`, `task_slot`, `human`), in ms.
    pub waits_ms: BTreeMap<String, u64>,
    pub cost_usd: f64,
    pub tokens: Tokens,
    /// The largest context seen (input tokens of the last model call of a turn).
    pub max_context: u64,
    pub tool_calls: BTreeMap<String, u64>,
    pub tool_errors: u64,
    /// `end_turn` re-prompts.
    pub retries: u64,
    /// Executions/turns that needed at least one re-prompt.
    pub reprompted: u64,
    /// Turns that ended without `end_turn` after the retries.
    pub unfinished: u64,
    /// Turns started by restart recovery.
    pub recovery: u64,
    /// Reads of something already read in the same session, and the tokens that wasted (result size / 4).
    pub repeated_reads: u64,
    pub repeated_read_tokens: u64,
    /// Tool results over 8 KB.
    pub long_outputs: u64,
    /// Characters of the first user message of each agent execution, summed (divide by `prompt_count`).
    pub prompt_chars: u64,
    pub prompt_count: u64,
}

impl Metrics {
    pub fn add(&mut self, o: &Metrics) {
        self.items += o.items;
        self.succeeded += o.succeeded;
        self.failed += o.failed;
        self.turns += o.turns;
        self.wall_ms += o.wall_ms;
        self.max_wall_ms = self.max_wall_ms.max(o.max_wall_ms);
        self.tool_ms += o.tool_ms;
        for (k, v) in &o.waits_ms {
            *self.waits_ms.entry(k.clone()).or_default() += v;
        }
        self.cost_usd += o.cost_usd;
        self.tokens.add(&o.tokens);
        self.max_context = self.max_context.max(o.max_context);
        for (k, v) in &o.tool_calls {
            *self.tool_calls.entry(k.clone()).or_default() += v;
        }
        self.tool_errors += o.tool_errors;
        self.retries += o.retries;
        self.reprompted += o.reprompted;
        self.unfinished += o.unfinished;
        self.recovery += o.recovery;
        self.repeated_reads += o.repeated_reads;
        self.repeated_read_tokens += o.repeated_read_tokens;
        self.long_outputs += o.long_outputs;
        self.prompt_chars += o.prompt_chars;
        self.prompt_count += o.prompt_count;
    }

    pub fn wait_ms_total(&self) -> u64 {
        self.waits_ms.values().sum()
    }

    /// Time the model worked: wall time minus tool time and waits.
    pub fn model_ms(&self) -> u64 {
        self.wall_ms.saturating_sub(self.tool_ms + self.wait_ms_total())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Group {
    pub key: String,
    pub metrics: Metrics,
    /// Up to three places to look (deep links like `#/runs/<run>?exec=<exec>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
}

/// The same items grouped by each dimension, biggest spender first (weeks in order).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Groups {
    pub by_project: Vec<Group>,
    pub by_pipeline: Vec<Group>,
    /// `<pipeline>/<node>`
    pub by_node: Vec<Group>,
    /// `<project>/<role>`
    pub by_role: Vec<Group>,
    /// The built-in type of a role (its `type` in `project.json`), or `custom`.
    pub by_type: Vec<Group>,
    pub by_model: Vec<Group>,
    /// Which level chose the model (`node`, `worker`, ...), for executions that recorded it.
    pub by_model_source: Vec<Group>,
    /// `<pipeline>/<node>@<model>`: how a node fares on each model it ran on.
    pub by_node_model: Vec<Group>,
    /// ISO week (`2026-W49`).
    pub by_week: Vec<Group>,
}

/// The same file or search read more than once in one session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepeatedRead {
    pub project: String,
    pub worker: Option<String>,
    /// The session (or the execution when it has none).
    pub session: String,
    /// `Read:<path>` or `Grep:<pattern>@<path>`.
    pub target: String,
    pub count: u64,
    pub wasted_tokens: u64,
    /// Where it was first read (a deep link target); both `None` in a Prime/overseer chat.
    pub run_id: Option<String>,
    pub exec_id: Option<String>,
}

/// A command (or tool) whose results are over 8 KB.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LongOutput {
    pub tool: String,
    /// The command line (first 80 chars) of a `Bash` call.
    pub command: Option<String>,
    pub count: u64,
    pub total_bytes: u64,
    /// At least one result hit the 16 KB cap of the log (the real size is unknown).
    pub capped: bool,
    /// Where it was first seen (a deep link target); both `None` in a chat.
    pub run_id: Option<String>,
    pub exec_id: Option<String>,
}

/// The size of the context a role (`<project>/<role>`) ran with.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextStat {
    pub subject: String,
    pub median: u64,
    pub max: u64,
    pub samples: u64,
}

/// A role and the places (workers) it has: the main workspace and its worktrees.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleInfo {
    /// `<project>/<role>`
    pub role: String,
    pub places: u64,
    /// Labels over all its places.
    pub labels: u64,
}

/// A node that ran more than once in some run (a loop).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeRounds {
    pub pipeline: String,
    pub node: String,
    pub runs: u64,
    pub median: u64,
    pub max: u64,
}

/// A task node's durations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlowTask {
    pub pipeline: String,
    pub node: String,
    pub count: u64,
    pub total_ms: u64,
    pub p50_ms: u64,
    pub max_ms: u64,
}

/// Prompt size of a role: its own instructions and the first user message of its executions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptSize {
    /// `<project>/<role>`
    pub worker: String,
    pub role_chars: u64,
    pub first_message_avg: u64,
    pub first_message_max: u64,
    pub executions: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Truncation {
    /// More executions in the window than the limit: the oldest were left out.
    pub executions: bool,
    /// The log byte budget ran out: some logs were not read.
    pub log_bytes: bool,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub created_at: DateTime<Utc>,
    pub window: (DateTime<Utc>, DateTime<Utc>),
    /// The projects analysed (plus `(overseer)` for an `all` scope).
    pub scope: Vec<String>,
    pub truncation: Truncation,
    pub executions_scanned: u64,
    pub chat_turns_scanned: u64,
    pub log_bytes_scanned: u64,
    pub headline: Metrics,
    pub groups: Groups,
    pub repeated_reads: Vec<RepeatedRead>,
    pub long_outputs: Vec<LongOutput>,
    pub node_rounds: Vec<NodeRounds>,
    pub slow_tasks: Vec<SlowTask>,
    pub prompt_sizes: Vec<PromptSize>,
    pub context_stats: Vec<ContextStat>,
    pub roles: Vec<RoleInfo>,
    /// The evaluation of the model advisor (decisions joined with their outcomes).
    #[serde(default)]
    pub model_selection: super::selection::SelectionSection,
}

/// One execution or chat turn with the dimensions it is grouped by.
struct Item {
    project: String,
    pipeline: String,
    node: String,
    worker: String,
    role: String,
    model: String,
    model_source: Option<String>,
    week: String,
    /// A deep link to the execution (or the chat) it comes from.
    link: String,
    metrics: Metrics,
}

impl Item {
    /// Executions of pipeline nodes (not chat turns): the ones whose model is a per-node choice.
    fn worker_kind_agent(&self) -> bool {
        self.pipeline != "(chat)"
    }
}

#[derive(Default)]
struct ProjectInfo {
    /// role name -> (type, chars of its own instructions)
    workers: HashMap<String, (Option<String>, u64)>,
    /// role name -> (places, labels)
    places: HashMap<String, (u64, u64)>,
    /// `models.selection` now (`off`, `advise` or `auto`).
    selection: String,
}

fn project_info(data_dir: &Path, id: &str) -> ProjectInfo {
    let mut info = ProjectInfo::default();
    let Ok(text) = std::fs::read_to_string(data_dir.join("projects").join(id).join("project.json")) else { return info };
    let Ok(v) = serde_json::from_str::<Value>(&text) else { return info };
    info.selection = v.pointer("/models/selection").and_then(Value::as_str).unwrap_or("off").to_string();
    for (name, w) in v.get("workers").and_then(Value::as_object).into_iter().flatten() {
        let ty = w.get("type").and_then(Value::as_str).map(String::from);
        let role = w.get("role").and_then(Value::as_str).map(|r| r.chars().count() as u64).unwrap_or(0);
        info.workers.insert(name.clone(), (ty, role));
        let inst = w.get("instances").and_then(Value::as_object);
        let labels = inst.map(|i| i.values().map(|x| x.get("labels").and_then(Value::as_array).map_or(0, |l| l.len() as u64)).sum()).unwrap_or(0);
        info.places.insert(name.clone(), (inst.map_or(0, |i| i.len() as u64), labels));
    }
    info
}

struct Budget {
    used: u64,
    max: u64,
    exhausted: bool,
}

impl Budget {
    /// Count `path` against the budget; false when it no longer fits.
    fn take(&mut self, path: &Path) -> bool {
        let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        if self.used + len > self.max {
            self.exhausted = true;
            return false;
        }
        self.used += len;
        true
    }
}

fn week_of(ts: DateTime<Utc>) -> String {
    let w = ts.iso_week();
    format!("{}-W{:02}", w.year(), w.week())
}

type LongMap = HashMap<(String, Option<String>), LongOutput>;

/// Per-session memory of what was read, to find repeated reads.
#[derive(Default)]
struct Sessions {
    seen: HashMap<String, HashMap<String, RepeatedRead>>,
}

struct PendingCall {
    name: String,
    target: Option<String>,
    command: Option<String>,
    ts: DateTime<Utc>,
}

/// Accounts log entries into metrics and the cross-cutting lists.
struct Scan<'a> {
    sessions: &'a mut Sessions,
    session: String,
    project: String,
    worker: Option<String>,
    run_id: Option<String>,
    exec_id: Option<String>,
    pending: HashMap<String, PendingCall>,
    long: &'a mut LongMap,
}

fn read_target(name: &str, input: &Value) -> Option<String> {
    match name {
        "Read" => input.get("file_path").and_then(Value::as_str).map(|p| format!("Read:{p}")),
        "Grep" => {
            let pat = input.get("pattern").and_then(Value::as_str)?;
            Some(format!("Grep:{pat}@{}", input.get("path").and_then(Value::as_str).unwrap_or("")))
        }
        _ => None,
    }
}

impl Scan<'_> {
    fn entry(&mut self, e: &LogEntry, m: &mut Metrics) {
        match &e.body {
            LogBody::ToolUse { id, name, input } => {
                *m.tool_calls.entry(name.clone()).or_default() += 1;
                let command = if name == "Bash" { input.get("command").and_then(Value::as_str).map(|c| c.chars().take(80).collect::<String>()) } else { None };
                self.pending.insert(id.clone(), PendingCall { name: name.clone(), target: read_target(name, input), command, ts: e.ts });
            }
            LogBody::ToolResult { tool_use_id, content, is_error } => {
                if *is_error {
                    m.tool_errors += 1;
                }
                let Some(p) = self.pending.remove(tool_use_id) else { return };
                m.tool_ms += (e.ts - p.ts).num_milliseconds().max(0) as u64;
                let size = content.len();
                if size > LONG_OUTPUT_BYTES {
                    m.long_outputs += 1;
                    let l = self.long.entry((p.name.clone(), p.command.clone())).or_insert_with(|| LongOutput { tool: p.name.clone(), command: p.command.clone(), count: 0, total_bytes: 0, capped: false, run_id: self.run_id.clone(), exec_id: self.exec_id.clone() });
                    l.count += 1;
                    l.total_bytes += size as u64;
                    l.capped |= size >= 16_000;
                }
                if let Some(t) = p.target {
                    let seen = self.sessions.seen.entry(self.session.clone()).or_default();
                    match seen.get_mut(&t) {
                        Some(r) => {
                            r.count += 1;
                            r.wasted_tokens += (size / 4) as u64;
                            m.repeated_reads += 1;
                            m.repeated_read_tokens += (size / 4) as u64;
                        }
                        None => {
                            let r = RepeatedRead { project: self.project.clone(), worker: self.worker.clone(), session: self.session.clone(), target: t.clone(), count: 1, wasted_tokens: 0, run_id: self.run_id.clone(), exec_id: self.exec_id.clone() };
                            seen.insert(t, r);
                        }
                    }
                }
            }
            LogBody::AgentResult { usage: Some(u), .. } => add_usage(m, u),
            _ => {}
        }
    }
}

fn add_usage(m: &mut Metrics, u: &Usage) {
    m.tokens.add(&u.tokens);
    m.max_context = m.max_context.max(u.context_tokens.unwrap_or(0));
}

/// Stream the entries of a JSONL log; unparsable lines are skipped.
fn for_each_entry(path: &Path, mut f: impl FnMut(LogEntry)) {
    let Ok(file) = std::fs::File::open(path) else { return };
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        if let Ok(e) = serde_json::from_str::<LogEntry>(&line) {
            f(e);
        }
    }
}

/// Usage from the raw runtime output, for runs recorded before `AgentResult.usage` existed.
fn usage_from_raw(path: &Path, m: &mut Metrics) {
    let Ok(file) = std::fs::File::open(path) else { return };
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        if !line.contains("\"result\"") {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            if v.get("type").and_then(Value::as_str) == Some("result") {
                if let Some(u) = Usage::from_result_event(&v, None) {
                    add_usage(m, &u);
                }
            }
        }
    }
}

fn median(v: &mut [u64]) -> u64 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v[v.len() / 2]
}

fn group(items: &[Item], key: impl Fn(&Item) -> Option<String>) -> Vec<Group> {
    let mut map: IndexMap<String, (Metrics, Vec<String>)> = IndexMap::new();
    for it in items {
        if let Some(k) = key(it) {
            let e = map.entry(k).or_default();
            e.0.add(&it.metrics);
            if e.1.len() < 3 && !e.1.contains(&it.link) {
                e.1.push(it.link.clone());
            }
        }
    }
    let mut out: Vec<Group> = map.into_iter().map(|(key, (metrics, evidence))| Group { key, metrics, evidence }).collect();
    out.sort_by(|a, b| b.metrics.cost_usd.partial_cmp(&a.metrics.cost_usd).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.key.cmp(&b.key)));
    out
}

fn wait_key(k: WaitKind) -> &'static str {
    match k {
        WaitKind::WorkerLock => "worker_lock",
        WaitKind::AgentSlot => "agent_slot",
        WaitKind::TaskSlot => "task_slot",
        WaitKind::Human => "human",
        WaitKind::UsageLimit => "usage_limit",
    }
}

/// The executions in scope and window: (their run without executions, the execution, its start).
fn collect_executions(opts: &Options) -> Vec<(Arc<Run>, Execution, DateTime<Utc>)> {
    let mut out = Vec::new();
    let Ok(dirs) = std::fs::read_dir(opts.data_dir.join("runs")) else { return out };
    for d in dirs.flatten() {
        let Ok(bytes) = std::fs::read(d.path().join("run.json")) else { continue };
        let Ok(mut run) = serde_json::from_slice::<Run>(&bytes) else { continue };
        let in_scope = match &run.project_id {
            Some(id) => opts.projects.contains(id),
            None => opts.include_overseer,
        };
        if !in_scope || run.created_at > opts.until {
            continue;
        }
        let execs = std::mem::take(&mut run.executions);
        let keep: Vec<_> = execs
            .into_values()
            .filter_map(|e| {
                let started = e.started_at?;
                (matches!(e.kind, ExecKind::Agent | ExecKind::Task | ExecKind::If) && started >= opts.since && started <= opts.until && e.status != ExecStatus::Pending).then_some((e, started))
            })
            .collect();
        if keep.is_empty() {
            continue;
        }
        let run = Arc::new(run);
        out.extend(keep.into_iter().map(|(e, s)| (run.clone(), e, s)));
    }
    out
}

/// Build the report.
pub fn aggregate(opts: &Options) -> anyhow::Result<Report> {
    anyhow::ensure!(opts.since < opts.until, "the window is empty");
    anyhow::ensure!(opts.until - opts.since <= Duration::days(MAX_WINDOW_DAYS), "the window is longer than {MAX_WINDOW_DAYS} days");
    let mut trunc = Truncation::default();
    let mut budget = Budget { used: 0, max: opts.max_log_bytes, exhausted: false };
    let mut sessions = Sessions::default();
    let mut long: LongMap = HashMap::new();
    let mut items: Vec<Item> = Vec::new();
    let infos: HashMap<String, ProjectInfo> = opts.projects.iter().map(|p| (p.clone(), project_info(&opts.data_dir, p))).collect();

    // 1. Executions of the runs in scope: the newest `max_executions` of the window, oldest first.
    let mut execs = collect_executions(opts);
    execs.sort_by_key(|(_, _, started)| *started);
    if execs.len() > opts.max_executions {
        trunc.executions = true;
        trunc.notes.push(format!("{} executions in the window; only the newest {} were analysed", execs.len(), opts.max_executions));
        execs.drain(..execs.len() - opts.max_executions);
    }
    let mut rounds: HashMap<(String, String, String), u64> = HashMap::new(); // (pipeline, node, run) -> max activation
    let mut task_ms: HashMap<(String, String), Vec<u64>> = HashMap::new();
    let mut prompts: HashMap<String, (u64, u64, u64)> = HashMap::new(); // worker -> (sum, max, n)
    let mut executions_scanned = 0u64;
    // The executions that carry the id of an advisor decision: what became of them (section 7.5).
    let mut outcomes: HashMap<String, super::selection::Outcome> = HashMap::new();
    for (run, e, started) in &execs {
        executions_scanned += 1;
        let project = run.project_id.clone().unwrap_or_else(|| OVERSEER_KEY.to_string());
        let ended = e.ended_at.unwrap_or(*started);
        let wall = (ended - *started).num_milliseconds().max(0) as u64;
        let mut m = Metrics { items: 1, wall_ms: wall, max_wall_ms: wall, ..Default::default() };
        match e.status {
            ExecStatus::Succeeded => m.succeeded = 1,
            ExecStatus::Failed => m.failed = 1,
            _ => {}
        }
        for w in &e.waits {
            *m.waits_ms.entry(wait_key(w.kind).into()).or_default() += w.ms;
        }
        let r = rounds.entry((run.pipeline_name.clone(), e.node_id.clone(), run.id.clone())).or_default();
        *r = (*r).max(e.activation as u64);
        let mut worker = String::new();
        let mut role = "custom".to_string();
        let mut model = String::new();
        let mut model_source = None;
        if let Some(a) = &e.agent {
            if let Some(id) = &a.advice_id {
                let retries = a.last_turn.as_ref().map_or(0, |t| t.retries as u64);
                let unfinished = a.last_turn.as_ref().is_some_and(|t| t.status == TurnState::Unfinished);
                outcomes.insert(id.clone(), super::selection::Outcome { ok: e.status == ExecStatus::Succeeded && !unfinished, retries, cost_usd: a.cost_usd, wall_ms: wall, round: e.activation as u64, model: a.model.clone() });
            }
            m.turns = a.num_turns as u64;
            m.cost_usd = a.cost_usd;
            model = a.model.clone().unwrap_or_default();
            model_source = a.model_source.and_then(|s| serde_json::to_value(s).ok()).and_then(|v| v.as_str().map(String::from));
            if let Some(t) = &a.last_turn {
                m.retries = t.retries as u64;
                m.reprompted = (t.retries > 0) as u64;
                m.unfinished = (t.status == TurnState::Unfinished) as u64;
                m.recovery = t.recovery as u64;
            }
            if let Some(w) = &a.worker {
                worker = w.clone();
                role = infos.get(&project).and_then(|i| i.workers.get(w)).and_then(|(t, _)| t.clone()).unwrap_or_else(|| "custom".into());
            }
        } else if matches!(e.kind, ExecKind::Task | ExecKind::If) {
            task_ms.entry((run.pipeline_name.clone(), e.node_id.clone())).or_default().push(wall);
        }
        // The log: tools, usage, prompt size.
        let token = exec_file_token(&e.id);
        let log = opts.data_dir.join("runs").join(&run.id).join("logs").join(format!("{token}.jsonl"));
        if e.agent.is_some() && log.is_file() && budget.take(&log) {
            let session = e.agent.as_ref().and_then(|a| a.session_id.clone()).unwrap_or_else(|| format!("{}/{}", run.id, e.id));
            let mut scan = Scan {
                sessions: &mut sessions,
                session,
                project: project.clone(),
                worker: e.agent.as_ref().and_then(|a| a.worker.clone()),
                run_id: Some(run.id.clone()),
                exec_id: Some(e.id.clone()),
                pending: HashMap::new(),
                long: &mut long,
            };
            let (mut first_user, mut has_usage) = (None::<u64>, false);
            for_each_entry(&log, |entry| {
                if first_user.is_none() {
                    if let LogBody::UserMessage { text, .. } = &entry.body {
                        first_user = Some(text.chars().count() as u64);
                    }
                }
                has_usage |= matches!(&entry.body, LogBody::AgentResult { usage: Some(_), .. });
                scan.entry(&entry, &mut m);
            });
            if let Some(n) = first_user {
                m.prompt_chars = n;
                m.prompt_count = 1;
                if !worker.is_empty() {
                    let p = prompts.entry(format!("{project}/{worker}")).or_default();
                    p.0 += n;
                    p.1 = p.1.max(n);
                    p.2 += 1;
                }
            }
            if !has_usage {
                let raw = opts.data_dir.join("runs").join(&run.id).join("raw").join(format!("{token}.jsonl"));
                if raw.is_file() && budget.take(&raw) {
                    usage_from_raw(&raw, &mut m);
                }
            }
        }
        items.push(Item { project, pipeline: run.pipeline_name.clone(), node: e.node_id.clone(), worker, role, model, model_source, week: week_of(*started), link: format!("#/runs/{}?exec={}", run.id, e.id), metrics: m });
    }

    // 2. Prime chats (and the overseer's).
    let mut chat_turns = 0u64;
    let mut chats: Vec<(String, PathBuf, &'static str)> = opts.projects.iter().map(|p| (p.clone(), opts.data_dir.join("projects").join(p).join("chat.jsonl"), "prime")).collect();
    if opts.include_overseer {
        chats.push((OVERSEER_KEY.to_string(), opts.data_dir.join("overseer").join("overseer.jsonl"), "overseer"));
    }
    for (project, path, who) in chats {
        if path.is_file() && budget.take(&path) {
            chat_turns += scan_chat(&path, &project, who, opts, &mut sessions, &mut long, &mut items);
        }
    }
    if budget.exhausted {
        trunc.log_bytes = true;
        trunc.notes.push(format!("the {} MB log budget ran out; some logs were not read", opts.max_log_bytes / (1024 * 1024)));
    }

    // 3. Groups and the cross-cutting lists.
    let mut headline = Metrics::default();
    for it in &items {
        headline.add(&it.metrics);
    }
    let groups = Groups {
        by_project: group(&items, |i| Some(i.project.clone())),
        by_pipeline: group(&items, |i| Some(i.pipeline.clone())),
        by_node: group(&items, |i| Some(format!("{}/{}", i.pipeline, i.node))),
        by_role: group(&items, |i| (!i.worker.is_empty()).then(|| format!("{}/{}", i.project, i.worker))),
        by_type: group(&items, |i| (!i.worker.is_empty()).then(|| i.role.clone())),
        by_model: group(&items, |i| (!i.model.is_empty()).then(|| i.model.clone())),
        by_model_source: group(&items, |i| i.model_source.clone().filter(|s| !s.is_empty())),
        by_node_model: group(&items, |i| (!i.model.is_empty() && i.worker_kind_agent()).then(|| format!("{}/{}@{}", i.pipeline, i.node, i.model))),
        by_week: {
            let mut g = group(&items, |i| Some(i.week.clone()));
            g.sort_by(|a, b| a.key.cmp(&b.key));
            g
        },
    };
    let mut repeated: Vec<RepeatedRead> = sessions.seen.into_values().flat_map(|m| m.into_values()).filter(|r| r.count >= 2).collect();
    repeated.sort_by(|a, b| b.wasted_tokens.cmp(&a.wasted_tokens).then_with(|| a.target.cmp(&b.target)));
    repeated.truncate(50);
    let mut long_outputs: Vec<LongOutput> = long.into_values().collect();
    long_outputs.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| b.total_bytes.cmp(&a.total_bytes)).then_with(|| (&a.tool, &a.command).cmp(&(&b.tool, &b.command))));
    long_outputs.truncate(20);
    let mut by_node: HashMap<(String, String), Vec<u64>> = HashMap::new();
    for ((p, n, _), max) in rounds {
        by_node.entry((p, n)).or_default().push(max);
    }
    let mut node_rounds: Vec<NodeRounds> = by_node
        .into_iter()
        .filter(|(_, v)| v.iter().any(|&x| x > 1))
        .map(|((pipeline, node), mut v)| NodeRounds { pipeline, node, runs: v.len() as u64, max: v.iter().copied().max().unwrap_or(0), median: median(&mut v) })
        .collect();
    node_rounds.sort_by(|a, b| b.median.cmp(&a.median).then(b.max.cmp(&a.max)).then_with(|| (&a.pipeline, &a.node).cmp(&(&b.pipeline, &b.node))));
    let mut slow_tasks: Vec<SlowTask> = task_ms
        .into_iter()
        .map(|((pipeline, node), mut v)| SlowTask { pipeline, node, count: v.len() as u64, total_ms: v.iter().sum(), max_ms: v.iter().copied().max().unwrap_or(0), p50_ms: median(&mut v) })
        .collect();
    slow_tasks.sort_by(|a, b| b.total_ms.cmp(&a.total_ms).then_with(|| (&a.pipeline, &a.node).cmp(&(&b.pipeline, &b.node))));
    slow_tasks.truncate(20);
    let mut prompt_sizes: Vec<PromptSize> = prompts
        .into_iter()
        .map(|(key, (sum, max, n))| {
            let (project, worker) = key.split_once('/').unwrap_or(("", &key));
            let role_chars = infos.get(project).and_then(|i| i.workers.get(worker)).map(|(_, c)| *c).unwrap_or(0);
            PromptSize { worker: key.clone(), role_chars, first_message_avg: sum / n.max(1), first_message_max: max, executions: n }
        })
        .collect();
    prompt_sizes.sort_by(|a, b| b.first_message_avg.cmp(&a.first_message_avg).then_with(|| a.worker.cmp(&b.worker)));

    let mut ctx: HashMap<String, Vec<u64>> = HashMap::new();
    for it in &items {
        if !it.worker.is_empty() && it.metrics.max_context > 0 {
            ctx.entry(format!("{}/{}", it.project, it.worker)).or_default().push(it.metrics.max_context);
        }
    }
    let mut context_stats: Vec<ContextStat> = ctx.into_iter().map(|(subject, mut v)| ContextStat { max: v.iter().copied().max().unwrap_or(0), samples: v.len() as u64, median: median(&mut v), subject }).collect();
    context_stats.sort_by(|a, b| b.median.cmp(&a.median).then_with(|| a.subject.cmp(&b.subject)));
    let mut roles: Vec<RoleInfo> = infos.iter().flat_map(|(p, i)| i.places.iter().map(move |(r, (places, labels))| RoleInfo { role: format!("{p}/{r}"), places: *places, labels: *labels })).collect();
    roles.sort_by(|a, b| a.role.cmp(&b.role));
    // The model advisor's decisions of the window, joined with those outcomes.
    let mut decisions = Vec::new();
    for p in &opts.projects {
        decisions.extend(super::selection::read_decisions(&opts.data_dir.join("projects").join(p).join("model_decisions.jsonl"), p, opts.since, opts.until));
    }
    let modes: std::collections::BTreeMap<String, String> = infos.iter().map(|(p, i)| (p.clone(), i.selection.clone())).collect();
    let model_selection = super::selection::evaluate(&decisions, &outcomes, &modes);
    let mut scope = opts.projects.clone();
    if opts.include_overseer {
        scope.push(OVERSEER_KEY.to_string());
    }
    Ok(Report {
        created_at: Utc::now(),
        window: (opts.since, opts.until),
        scope,
        truncation: trunc,
        executions_scanned,
        chat_turns_scanned: chat_turns,
        log_bytes_scanned: budget.used,
        headline,
        groups,
        repeated_reads: repeated,
        long_outputs,
        node_rounds,
        slow_tasks,
        prompt_sizes,
        context_stats,
        roles,
        model_selection,
    })
}

/// Turn a finished chat turn into an item (`None` when it ended outside the window).
fn finish_turn(m: &mut Metrics, start: &mut Option<DateTime<Utc>>, end: DateTime<Utc>, status: Option<&TurnStatus>, project: &str, who: &str, model: &str, opts: &Options) -> Option<Item> {
    let began = start.take().unwrap_or(end);
    let mut done = std::mem::take(m);
    if end < opts.since || end > opts.until {
        return None;
    }
    done.items = 1;
    let wall = (end - began).num_milliseconds().max(0) as u64;
    done.wall_ms = wall;
    done.max_wall_ms = wall;
    if let Some(t) = status {
        done.retries = t.retries as u64;
        done.reprompted = (t.retries > 0) as u64;
        done.unfinished = (t.status == TurnState::Unfinished) as u64;
        done.recovery = t.recovery as u64;
        done.succeeded = matches!(t.status, TurnState::Done | TurnState::WaitingForRun | TurnState::WaitingForHuman) as u64;
        done.failed = matches!(t.status, TurnState::Unfinished | TurnState::Interrupted | TurnState::Blocked) as u64;
    }
    Some(Item { project: project.to_string(), pipeline: "(chat)".into(), node: who.to_string(), worker: who.to_string(), role: who.to_string(), model: model.to_string(), model_source: None, week: week_of(end), link: if project == OVERSEER_KEY { "#/overseer".into() } else { format!("#/projects/{project}") }, metrics: done })
}

/// Scan a chat transcript into one item per turn; returns how many turns fell in the window.
///
/// A turn ends at the `AgentResult` that carries its `TurnStatus`; the results of attempts before
/// it (re-prompts) belong to the same turn. A transcript from before turn statuses existed has no
/// such result: each result then ends a turn (at the next user message or the end of the file).
fn scan_chat(path: &Path, project: &str, who: &str, opts: &Options, sessions: &mut Sessions, long: &mut LongMap, items: &mut Vec<Item>) -> u64 {
    let mut turns = 0u64;
    let mut model = String::new();
    let mut m = Metrics::default();
    let mut start: Option<DateTime<Utc>> = None;
    let (mut open, mut legacy) = (false, true);
    let mut last_ts = opts.until;
    let mut scan = Scan { sessions, session: format!("{project}/chat"), project: project.to_string(), worker: Some(who.to_string()), run_id: None, exec_id: None, pending: HashMap::new(), long };
    let mut out: Vec<Item> = Vec::new();
    for_each_entry(path, |e| {
        last_ts = e.ts;
        match &e.body {
            LogBody::AgentInit { model: mo, session_id, .. } => {
                if let Some(mo) = mo {
                    model = mo.clone();
                }
                scan.session = format!("{project}/{session_id}");
            }
            LogBody::UserMessage { steer, .. } => {
                if open && legacy && !steer {
                    out.extend(finish_turn(&mut m, &mut start, e.ts, None, project, who, &model, opts));
                    open = false;
                }
                start.get_or_insert(e.ts);
            }
            LogBody::AgentResult { turn, num_turns, cost_usd, .. } => {
                m.turns += *num_turns as u64;
                m.cost_usd += cost_usd;
                scan.entry(&e, &mut m);
                start.get_or_insert(e.ts);
                match turn {
                    Some(t) => {
                        legacy = false;
                        out.extend(finish_turn(&mut m, &mut start, e.ts, Some(t), project, who, &model, opts));
                        open = false;
                    }
                    None => open = true,
                }
            }
            _ => {
                start.get_or_insert(e.ts);
                scan.entry(&e, &mut m);
            }
        }
    });
    if open {
        out.extend(finish_turn(&mut m, &mut start, last_ts, None, project, who, &model, opts));
    }
    turns += out.len() as u64;
    items.extend(out);
    turns
}

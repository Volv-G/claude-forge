//! Triggers: schedules, webhooks and event reactions that start runs or message
//! agents. Built on the event bus (`events.rs`) and `ChatManager`
//! (`deliver`, `start_worker_run`). See docs/triggers.md.

use crate::chat::ChatManager;
use crate::engine::Engine;
use crate::events::{valid_event_type, Actor, DeliveryOutcome, EventSource, EventSourceKind, ForgeEvent, Target, TriggerCause};
use crate::runtime::AgentMessage;
use crate::StartRunRequest;
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use croner::parser::{CronParser, Seconds};
use croner::Cron;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::sync::Notify;

/// A chain of trigger-caused events stops at this depth.
pub const MAX_DEPTH: u32 = 5;
/// Shortest `every` interval.
pub const MIN_EVERY_SECS: u64 = 30;
/// Webhook body limit.
pub const MAX_WEBHOOK_BODY: usize = 1024 * 1024;
/// Authenticated webhook calls per trigger per minute.
pub const WEBHOOK_RATE_PER_MIN: usize = 60;
/// Failed authentications per trigger per minute (beyond: 429).
pub const WEBHOOK_FAIL_PER_MIN: usize = 30;
/// Minimum length (bytes) of a webhook secret.
pub const SECRET_BYTES: usize = 32;
const HISTORY_KEEP_LINES: usize = 1000;
const HISTORY_ROTATE_BYTES: u64 = 2 * 1024 * 1024;
/// Placeholder in the running list while a firing starts its run.
const RESERVED: &str = "<starting>";
const PRIME_CTX_TTL: Duration = Duration::from_secs(15 * 60);
const MASK_PREFIX: &str = "…";

// ---------------------------------------------------------------------------
// Model
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Overlap {
    /// A firing while the previous run is still active is skipped.
    #[default]
    Skip,
    /// It waits (at most one pending firing is held).
    Queue,
    /// It starts anyway.
    Parallel,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Caps {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_firings_per_day: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cost_usd_per_day: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Filter {
    /// Path into the event's `data` (`a.b`, `items[0].name`).
    pub path: String,
    pub equals: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    Schedule {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cron: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        every: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timezone: Option<String>,
    },
    Webhook {
        #[serde(default)]
        secret: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        github_secret: Option<String>,
    },
    Event {
        /// Exact (`run.failed`) or prefix ending with `.` (`page.`).
        #[serde(rename = "type")]
        event_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_id: Option<String>,
        #[serde(default, rename = "where", skip_serializing_if = "Vec::is_empty")]
        filters: Vec<Filter>,
    },
    Manual,
}

impl Source {
    pub fn kind(&self) -> &'static str {
        match self {
            Source::Schedule { .. } => "schedule",
            Source::Webhook { .. } => "webhook",
            Source::Event { .. } => "event",
            Source::Manual => "manual",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TriggerTarget {
    Run {
        pipeline: String,
        #[serde(default)]
        arguments: Map<String, Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
    Prime {
        message: String,
    },
    Worker {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree: Option<String>,
        message: String,
    },
}

/// What a firing did. `status`: `started` (run id), `delivered`, `queued`
/// (held until the running run ends), `skipped` (reason), `failed` (reason).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl Outcome {
    fn new(status: &str, run_id: Option<String>, reason: Option<String>) -> Self {
        Outcome { status: status.into(), run_id, reason }
    }
    pub fn skipped(reason: impl Into<String>) -> Self {
        Self::new("skipped", None, Some(reason.into()))
    }
    pub fn failed(reason: impl Into<String>) -> Self {
        Self::new("failed", None, Some(reason.into()))
    }
    fn fired(&self) -> bool {
        matches!(self.status.as_str(), "started" | "delivered")
    }
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trigger {
    /// Slug; assigned from the name when empty.
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    pub source: Source,
    pub target: TriggerTarget,
    #[serde(default)]
    pub overlap: Overlap,
    #[serde(default)]
    pub caps: Caps,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    #[serde(default = "Utc::now")]
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_fired_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_result: Option<Outcome>,
    /// Scheduler bookkeeping: the last time a schedule was served (missed times are measured from here).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tick: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub at: DateTime<Utc>,
    /// Source details: `kind`, and for webhooks `method`, `content_type`, `body_size`, `verified`.
    pub source: Value,
    pub outcome: Outcome,
}

#[derive(Debug)]
pub enum TriggerError {
    NotFound(String),
    Invalid(String),
    Conflict(String),
}

impl std::fmt::Display for TriggerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TriggerError::NotFound(m) | TriggerError::Invalid(m) | TriggerError::Conflict(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for TriggerError {}

fn invalid<T>(m: impl Into<String>) -> Result<T, TriggerError> {
    Err(TriggerError::Invalid(m.into()))
}

// ---------------------------------------------------------------------------
// Schedules
// ---------------------------------------------------------------------------

/// A parsed schedule.
#[derive(Debug)]
pub enum Cadence {
    Cron(Box<Cron>),
    Every(chrono::Duration),
}

/// `30s`, `15m`, `2h`, `1d` -> seconds (at least [`MIN_EVERY_SECS`]).
pub fn parse_every(s: &str) -> Result<u64, String> {
    let s = s.trim();
    let bad = || format!("invalid `every` value `{s}`: use a number and a unit like `30s`, `15m`, `2h` or `1d`");
    let unit = s.chars().last().ok_or_else(bad)?;
    let mult = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        'd' => 86400,
        _ => return Err(bad()),
    };
    let n: u64 = s[..s.len() - 1].parse().map_err(|_| bad())?;
    let secs = n.checked_mul(mult).ok_or_else(bad)?;
    if secs < MIN_EVERY_SECS {
        return Err(format!("`every` must be at least {MIN_EVERY_SECS}s (got `{s}`)"));
    }
    if secs > 366 * 86400 {
        return Err(format!("`every` is too long (`{s}`); the maximum is 366d"));
    }
    Ok(secs)
}

pub fn parse_cron(expr: &str) -> Result<Cron, String> {
    let fields = expr.split_whitespace().count();
    if fields != 5 {
        return Err(format!("invalid cron `{expr}`: expected 5 fields (minute hour day-of-month month day-of-week), got {fields}"));
    }
    CronParser::builder()
        .seconds(Seconds::Disallowed)
        .build()
        .parse(expr)
        .map_err(|e| format!("invalid cron `{expr}`: {e}"))
}

/// The server's local IANA zone (UTC when it can't be determined).
pub fn local_tz() -> Tz {
    static TZ: OnceLock<Tz> = OnceLock::new();
    *TZ.get_or_init(|| iana_time_zone::get_timezone().ok().and_then(|n| n.parse().ok()).unwrap_or(Tz::UTC))
}

pub fn parse_tz(name: Option<&str>) -> Result<Tz, String> {
    match name.map(str::trim).filter(|n| !n.is_empty()) {
        None => Ok(local_tz()),
        Some(n) => n.parse().map_err(|_| format!("unknown timezone `{n}` (use an IANA name like `Europe/Berlin`)")),
    }
}

/// A schedule's cadence and zone.
#[derive(Debug)]
pub struct Schedule {
    pub cadence: Cadence,
    pub tz: Tz,
}

impl Schedule {
    pub fn new(cron: Option<&str>, every: Option<&str>, timezone: Option<&str>) -> Result<Schedule, String> {
        let tz = parse_tz(timezone)?;
        let cadence = match (cron.map(str::trim).filter(|c| !c.is_empty()), every.map(str::trim).filter(|c| !c.is_empty())) {
            (Some(c), None) => Cadence::Cron(Box::new(parse_cron(c)?)),
            (None, Some(e)) => Cadence::Every(chrono::Duration::seconds(parse_every(e)? as i64)),
            (Some(_), Some(_)) => return Err("a schedule takes `cron` or `every`, not both".into()),
            (None, None) => return Err("a schedule needs `cron` (5 fields) or `every` (like `15m`)".into()),
        };
        Ok(Schedule { cadence, tz })
    }

    /// The first fire time strictly after `after`.
    pub fn next_after(&self, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match &self.cadence {
            Cadence::Every(d) => Some(after + *d),
            Cadence::Cron(c) => c.find_next_occurrence(&after.with_timezone(&self.tz), false).ok().map(|t| t.with_timezone(&Utc)),
        }
    }

    /// How many fire times fall in `(from, to]` (counting at most `cap`).
    pub fn count_between(&self, from: DateTime<Utc>, to: DateTime<Utc>, cap: u32) -> u32 {
        if to <= from {
            return 0;
        }
        match &self.cadence {
            Cadence::Every(d) => (((to - from).num_seconds() / d.num_seconds().max(1)).max(0) as u32).min(cap),
            Cadence::Cron(_) => {
                let (mut n, mut at) = (0, from);
                while n < cap {
                    match self.next_after(at) {
                        Some(t) if t <= to => {
                            n += 1;
                            at = t;
                        }
                        _ => break,
                    }
                }
                n
            }
        }
    }
}

impl Trigger {
    pub fn schedule(&self) -> Option<Result<Schedule, String>> {
        match &self.source {
            Source::Schedule { cron, every, timezone } => Some(Schedule::new(cron.as_deref(), every.as_deref(), timezone.as_deref())),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Templates: {{ event.type }}, {{ event.data.a.b[0] }}, {{ body.x }}, {{ headers.x-foo }}, {{ query.q }}
// ---------------------------------------------------------------------------

const ROOTS: [&str; 4] = ["event", "body", "headers", "query"];

enum Seg {
    Text(String),
    Expr(String),
}

fn parse_template(t: &str) -> Result<Vec<Seg>, String> {
    let mut segs = vec![];
    let mut rest = t;
    let mut text = String::new();
    while let Some(i) = rest.find("{{") {
        if rest[i..].starts_with("{{{{") {
            text.push_str(&rest[..i]);
            text.push_str("{{");
            rest = &rest[i + 4..];
            continue;
        }
        text.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let end = after.find("}}").ok_or("unclosed `{{` in template")?;
        let expr = after[..end].trim();
        if expr.is_empty() {
            return Err("empty `{{ }}` in template".into());
        }
        if !text.is_empty() {
            segs.push(Seg::Text(std::mem::take(&mut text)));
        }
        segs.push(Seg::Expr(expr.to_string()));
        rest = &after[end + 2..];
    }
    text.push_str(rest);
    if !text.is_empty() {
        segs.push(Seg::Text(text));
    }
    Ok(segs)
}

/// Split `a.b[0].c` into path steps.
fn path_steps(expr: &str) -> Result<Vec<String>, String> {
    let mut steps = vec![];
    for part in expr.split('.') {
        let (name, mut idx) = match part.find('[') {
            Some(i) => (&part[..i], &part[i..]),
            None => (part, ""),
        };
        if name.is_empty() && steps.is_empty() {
            return Err(format!("bad path `{expr}`"));
        }
        if !name.is_empty() {
            if !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '@' | '$' | ' ')) {
                return Err(format!("bad path `{expr}`: unexpected character in `{name}`"));
            }
            steps.push(name.to_string());
        }
        while !idx.is_empty() {
            let close = idx.find(']').ok_or_else(|| format!("bad path `{expr}`: missing `]`"))?;
            let n = &idx[1..close];
            n.parse::<usize>().map_err(|_| format!("bad path `{expr}`: `[{n}]` is not an index"))?;
            steps.push(format!("[{n}]"));
            idx = &idx[close + 1..];
            if !idx.is_empty() && !idx.starts_with('[') {
                return Err(format!("bad path `{expr}`"));
            }
        }
    }
    Ok(steps)
}

/// Walk `steps` into `v`; `ci` compares object keys case-insensitively (headers).
fn lookup<'a>(v: &'a Value, steps: &[String], ci: bool) -> Option<&'a Value> {
    let mut cur = v;
    for s in steps {
        cur = if let Some(n) = s.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            cur.as_array()?.get(n.parse::<usize>().ok()?)?
        } else {
            let m = cur.as_object()?;
            match m.get(s) {
                Some(x) => x,
                None if ci => m.iter().find(|(k, _)| k.eq_ignore_ascii_case(s)).map(|(_, v)| v)?,
                None => return None,
            }
        };
    }
    Some(cur)
}

/// Check a template's syntax and variable roots. `webhook`: `body`, `headers` and `query` exist.
pub fn validate_template(t: &str, webhook: bool) -> Result<(), String> {
    for seg in parse_template(t)? {
        if let Seg::Expr(e) = seg {
            let steps = path_steps(&e)?;
            let root = steps[0].as_str();
            if !ROOTS.contains(&root) {
                return Err(format!("unknown variable `{root}` in `{{{{ {e} }}}}` (use event.*, and for webhooks body.*, headers.*, query.*)"));
            }
            if root != "event" && !webhook {
                return Err(format!("`{{{{ {e} }}}}`: `{root}` is only available in webhook triggers"));
            }
        }
    }
    Ok(())
}

fn stringify(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Render a template. A template that is exactly one `{{ x }}` gives the typed
/// value (missing: null); otherwise a string (missing parts are empty).
pub fn render_value(t: &str, ctx: &Value) -> Result<Value, String> {
    let segs = parse_template(t)?;
    let eval = |e: &str| -> Result<Value, String> {
        let steps = path_steps(e)?;
        let root = steps[0].as_str();
        Ok(ctx.get(root).and_then(|r| lookup(r, &steps[1..], root == "headers")).cloned().unwrap_or(Value::Null))
    };
    if let [Seg::Expr(e)] = segs.as_slice() {
        return eval(e);
    }
    let mut out = String::new();
    for s in &segs {
        match s {
            Seg::Text(x) => out.push_str(x),
            Seg::Expr(e) => out.push_str(&stringify(&eval(e)?)),
        }
    }
    Ok(Value::String(out))
}

pub fn render_string(t: &str, ctx: &Value) -> Result<String, String> {
    Ok(stringify(&render_value(t, ctx)?))
}

/// Render every string inside a JSON value.
pub fn render_json(v: &Value, ctx: &Value) -> Result<Value, String> {
    Ok(match v {
        Value::String(s) => render_value(s, ctx)?,
        Value::Array(a) => Value::Array(a.iter().map(|x| render_json(x, ctx)).collect::<Result<_, _>>()?),
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| Ok((k.clone(), render_json(x, ctx)?))).collect::<Result<Map<_, _>, String>>()?),
        other => other.clone(),
    })
}

fn validate_json_templates(v: &Value, webhook: bool, at: &str) -> Result<(), String> {
    match v {
        Value::String(s) => validate_template(s, webhook).map_err(|e| format!("{at}: {e}")),
        Value::Array(a) => a.iter().enumerate().try_for_each(|(i, x)| validate_json_templates(x, webhook, &format!("{at}[{i}]"))),
        Value::Object(m) => m.iter().try_for_each(|(k, x)| validate_json_templates(x, webhook, &format!("{at}.{k}"))),
        _ => Ok(()),
    }
}

// ---------------------------------------------------------------------------
// Event matching
// ---------------------------------------------------------------------------

fn filter_matches(f: &Filter, data: &Value) -> bool {
    let Ok(steps) = path_steps(&f.path) else { return false };
    match lookup(data, &steps, false) {
        None => false,
        Some(v) if *v == f.equals => true,
        // `equals: "3"` also matches 3 / true (forms and JSON paths are loose about types).
        Some(v) => matches!((v, &f.equals), (Value::Number(_) | Value::Bool(_), Value::String(s)) if v.to_string() == *s),
    }
}

/// Does `ev` satisfy an event trigger's filter?
pub fn event_matches(source: &Source, ev: &ForgeEvent) -> bool {
    let Source::Event { event_type, source_kind, source_id, filters } = source else { return false };
    let type_ok = if event_type.ends_with('.') { ev.r#type.starts_with(event_type.as_str()) } else { ev.r#type == *event_type };
    type_ok
        && source_kind.as_deref().is_none_or(|k| ev.source.kind.as_str() == k)
        && source_id.as_deref().is_none_or(|i| ev.source.id.as_deref() == Some(i))
        && filters.iter().all(|f| filter_matches(f, &ev.data))
}

// ---------------------------------------------------------------------------
// Webhook authentication
// ---------------------------------------------------------------------------

/// Constant-time string comparison (hashes first so lengths don't leak).
pub fn ct_eq(a: &str, b: &str) -> bool {
    let (ha, hb) = (Sha256::digest(a.as_bytes()), Sha256::digest(b.as_bytes()));
    ha.ct_eq(&hb).into()
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || !s.is_ascii() {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

/// `X-Hub-Signature-256: sha256=<hex hmac of the raw body>`.
pub fn github_signature_valid(secret: &str, header: &str, body: &[u8]) -> bool {
    let Some(sig) = header.trim().strip_prefix("sha256=").and_then(hex_decode) else { return false };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else { return false };
    mac.update(body);
    mac.verify_slice(&sig).is_ok()
}

/// The credentials a webhook call presented.
#[derive(Default)]
pub struct Presented<'a> {
    pub secret_header: Option<&'a str>,
    pub authorization: Option<&'a str>,
    pub query_secret: Option<&'a str>,
    pub github_signature: Option<&'a str>,
}

/// How a webhook call proved itself: `secret` or `github`; None when it did not.
pub fn verify_webhook(secret: &str, github_secret: Option<&str>, p: &Presented, body: &[u8]) -> Option<&'static str> {
    // Evaluate everything (no early exit) so timing doesn't reveal which check passed.
    let bearer = p.authorization.and_then(|a| a.strip_prefix("Bearer ").or_else(|| a.strip_prefix("bearer ")));
    let mut ok_secret = false;
    for cand in [p.secret_header, bearer, p.query_secret].into_iter().flatten() {
        ok_secret |= ct_eq(cand.trim(), secret) && !secret.is_empty();
    }
    let ok_github = match (github_secret.filter(|s| !s.is_empty()), p.github_signature) {
        (Some(gs), Some(sig)) => github_signature_valid(gs, sig, body),
        _ => false,
    };
    if ok_secret {
        Some("secret")
    } else if ok_github {
        Some("github")
    } else {
        None
    }
}

fn generate_secret() -> String {
    use rand::RngCore;
    let mut b = [0u8; SECRET_BYTES];
    rand::rngs::OsRng.fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn mask(s: &str) -> String {
    let tail: String = s.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    format!("{MASK_PREFIX}{tail}")
}

// ---------------------------------------------------------------------------
// Firing
// ---------------------------------------------------------------------------

/// One firing request.
#[derive(Debug, Clone)]
pub struct FireInput {
    /// The event handed to the template context and to agent deliveries.
    pub event: ForgeEvent,
    /// `body`, `headers`, `query` (webhooks).
    pub extra: Value,
    /// Source details for the history.
    pub details: Value,
    /// Chain depth of the firing (1 for schedule/webhook/manual).
    pub depth: u32,
    /// Manual firings work on paused triggers.
    pub manual: bool,
}

impl FireInput {
    fn synthetic(project: &str, tid: &str, kind: EventSourceKind, ty: &str, data: Value, details: Value, extra: Value, actor: Actor, manual: bool) -> Self {
        let event = ForgeEvent::new(project, EventSource::new(kind, Some(tid.to_string())), ty, data).with_actor(actor);
        FireInput { event, extra, details, depth: 1, manual }
    }

    pub fn schedule(project: &str, tid: &str, scheduled_for: DateTime<Utc>) -> Self {
        Self::synthetic(project, tid, EventSourceKind::Schedule, "schedule.tick", json!({"trigger": tid, "scheduled_for": scheduled_for}), json!({"kind": "schedule", "scheduled_for": scheduled_for}), Value::Null, Actor::system(), false)
    }

    /// A manual firing with an optional test payload (available as `event.data` and `body`).
    pub fn manual(project: &str, tid: &str, by: &str, payload: Value) -> Self {
        let extra = json!({"body": payload, "headers": {}, "query": {}});
        Self::synthetic(project, tid, EventSourceKind::Manual, "trigger.manual", payload, json!({"kind": "manual", "by": by}), extra, Actor::new(crate::events::ActorKind::User, by), true)
    }

    pub fn event(ev: &ForgeEvent) -> Self {
        let depth = ev.cause.as_ref().map(|c| c.depth).unwrap_or(0) + 1;
        FireInput { event: ev.clone(), extra: Value::Null, details: json!({"kind": "event", "event_type": ev.r#type, "event_id": ev.id}), depth, manual: false }
    }

    fn context(&self) -> Value {
        let mut ctx = json!({"event": serde_json::to_value(&self.event).unwrap_or(Value::Null)});
        if let (Some(m), Some(x)) = (ctx.as_object_mut(), self.extra.as_object()) {
            for (k, v) in x {
                m.insert(k.clone(), v.clone());
            }
        }
        ctx
    }
}

/// An HTTP webhook call, already split into parts (the server does no parsing).
pub struct WebhookRequest {
    pub method: String,
    /// Lower-case header names.
    pub headers: HashMap<String, String>,
    pub query: HashMap<String, String>,
    pub body: Vec<u8>,
}

#[derive(Debug, PartialEq)]
pub enum WebhookResult {
    NotFound,
    Unauthorized,
    Disabled,
    RateLimited,
    BadRequest(String),
    Accepted(Outcome),
}

type Key = (String, String);

pub struct Triggers {
    engine: Engine,
    chat: Arc<ChatManager>,
    /// Serializes read-modify-write of triggers.json files.
    io: Mutex<()>,
    notify: Notify,
    /// Runs started by a trigger that haven't ended.
    running: Mutex<HashMap<Key, Vec<String>>>,
    /// At most one held firing per trigger (overlap `queue`).
    pending: Mutex<HashMap<Key, FireInput>>,
    /// Scheduler cursors (last time a schedule was served).
    cursors: Mutex<HashMap<Key, DateTime<Utc>>>,
    rate: Mutex<HashMap<(String, String, bool), VecDeque<Instant>>>,
    prime_ctx: Mutex<HashMap<String, (TriggerCause, Instant)>>,
}

impl Triggers {
    pub fn new(engine: Engine, chat: Arc<ChatManager>) -> Arc<Self> {
        Arc::new(Triggers {
            engine,
            chat,
            io: Mutex::new(()),
            notify: Notify::new(),
            running: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            cursors: Mutex::new(HashMap::new()),
            rate: Mutex::new(HashMap::new()),
            prime_ctx: Mutex::new(HashMap::new()),
        })
    }

    /// Create the trigger system and start the scheduler and the event watcher.
    /// Needs a Tokio runtime.
    pub fn start(engine: Engine, chat: Arc<ChatManager>) -> Arc<Self> {
        let t = Self::new(engine, chat);
        tokio::spawn(t.clone().scheduler_loop());
        // Subscribe before spawning: events published right after `start` must not be missed.
        let rx = t.engine.events().subscribe();
        tokio::spawn(t.clone().event_loop(rx));
        t
    }

    // -- storage -------------------------------------------------------------------

    fn file(&self, project: &str) -> PathBuf {
        self.engine.projects().dir(project).join("triggers.json")
    }

    fn history_file(&self, project: &str, tid: &str) -> PathBuf {
        self.engine.projects().dir(project).join("triggers").join(format!("{tid}.jsonl"))
    }

    /// Read a project's triggers. A missing file is an empty list; a file that can't be read or
    /// parsed is an error (callers must not treat it as "no triggers" and write over it).
    fn try_load(&self, project: &str) -> Result<Vec<Trigger>, TriggerError> {
        let path = self.file(project);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => {
                tracing::error!("triggers of project `{project}`: can't read {}: {e}", path.display());
                return Err(TriggerError::Invalid(format!("can't read triggers.json of project `{project}`: {e}")));
            }
        };
        serde_json::from_str(&text).map_err(|e| {
            tracing::error!("triggers of project `{project}`: {} is unreadable ({e}); leaving the file untouched, no trigger of this project runs", path.display());
            TriggerError::Invalid(format!("triggers.json of project `{project}` is unreadable ({e}); fix or remove the file (it is not overwritten)"))
        })
    }

    /// Like [try_load], for readers that can only skip: an unreadable file is logged (by
    /// [try_load]) and counts as empty.
    fn load(&self, project: &str) -> Vec<Trigger> {
        self.try_load(project).unwrap_or_default()
    }

    fn save(&self, project: &str, list: &[Trigger]) -> Result<(), TriggerError> {
        let path = self.file(project);
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(list).map_err(|e| TriggerError::Invalid(e.to_string()))?;
        std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| TriggerError::Invalid(format!("can't save triggers: {e}")))
    }

    fn mutate<R>(&self, project: &str, f: impl FnOnce(&mut Vec<Trigger>) -> Result<R, TriggerError>) -> Result<R, TriggerError> {
        let _g = self.io.lock().unwrap();
        // Never start from an unreadable file: saving would overwrite every trigger in it.
        let mut list = self.try_load(project)?;
        let r = f(&mut list)?;
        self.save(project, &list)?;
        Ok(r)
    }

    pub fn list(&self, project: &str) -> Vec<Trigger> {
        self.load(project)
    }

    pub fn get(&self, project: &str, id: &str) -> Result<Trigger, TriggerError> {
        self.try_load(project)?.into_iter().find(|t| t.id == id).ok_or_else(|| TriggerError::NotFound(format!("trigger `{id}` not found")))
    }

    fn project_exists(&self, project: &str) -> Result<crate::projects::Project, TriggerError> {
        self.engine.projects().get(project).ok_or_else(|| TriggerError::NotFound(format!("project `{project}` not found")))
    }

    // -- CRUD ----------------------------------------------------------------------

    /// Create a trigger from JSON (see docs/triggers.md). The webhook secret is
    /// generated; the returned trigger carries it in full (show it once).
    pub fn create(&self, project: &str, input: Value, by: &str) -> Result<Trigger, TriggerError> {
        let p = self.project_exists(project)?;
        let mut t: Trigger = serde_json::from_value(input).map_err(|e| TriggerError::Invalid(format!("invalid trigger: {e}")))?;
        t.name = t.name.trim().to_string();
        t.created_by = Some(by.to_string());
        t.created_at = Utc::now();
        t.last_fired_at = None;
        t.last_result = None;
        t.last_tick = Some(Utc::now());
        if let Source::Webhook { secret, .. } = &mut t.source {
            *secret = generate_secret();
        }
        self.validate(&p, &t)?;
        let created = self.mutate(project, |list| {
            if t.id.trim().is_empty() {
                let base = slugify(&t.name);
                let mut id = base.clone();
                let mut n = 2;
                while list.iter().any(|x| x.id == id) {
                    id = format!("{base}-{n}");
                    n += 1;
                }
                t.id = id;
            } else {
                t.id = t.id.trim().to_string();
                if !valid_id(&t.id) {
                    return invalid(format!("invalid trigger id `{}`: use lowercase letters, digits and `-` (max 40 chars)", t.id));
                }
                if list.iter().any(|x| x.id == t.id) {
                    return Err(TriggerError::Conflict(format!("trigger `{}` already exists", t.id)));
                }
            }
            list.push(t.clone());
            Ok(t.clone())
        })?;
        self.notify.notify_one();
        Ok(created)
    }

    /// Change a trigger. `patch` holds the fields to replace (`source` and `target` as a whole;
    /// the webhook secret is kept unless regenerated).
    pub fn update(&self, project: &str, id: &str, patch: Value) -> Result<Trigger, TriggerError> {
        let p = self.project_exists(project)?;
        let Value::Object(patch) = patch else { return invalid("the update must be a JSON object") };
        let updated = self.mutate(project, |list| {
            let t = list.iter_mut().find(|t| t.id == id).ok_or_else(|| TriggerError::NotFound(format!("trigger `{id}` not found")))?;
            let mut cur = serde_json::to_value(&*t).map_err(|e| TriggerError::Invalid(e.to_string()))?;
            let m = cur.as_object_mut().unwrap();
            for (k, v) in patch {
                if matches!(k.as_str(), "id" | "created_by" | "created_at" | "last_fired_at" | "last_result" | "last_tick") {
                    continue;
                }
                m.insert(k, v);
            }
            let mut next: Trigger = serde_json::from_value(cur).map_err(|e| TriggerError::Invalid(format!("invalid trigger: {e}")))?;
            next.name = next.name.trim().to_string();
            // Secrets: only regenerate_secret changes the webhook secret; a masked github secret is kept.
            match (&mut next.source, &t.source) {
                (Source::Webhook { secret, github_secret }, old) => {
                    let (old_secret, old_gh) = match old {
                        Source::Webhook { secret, github_secret } => (secret.clone(), github_secret.clone()),
                        _ => (String::new(), None),
                    };
                    *secret = if old_secret.is_empty() { generate_secret() } else { old_secret };
                    if github_secret.as_deref().is_some_and(|g| g.starts_with(MASK_PREFIX)) {
                        *github_secret = old_gh;
                    }
                    if github_secret.as_deref().is_some_and(|g| g.trim().is_empty()) {
                        *github_secret = None;
                    }
                }
                _ => {}
            }
            self.validate(&p, &next)?;
            let schedule_changed = next.source != t.source;
            let resumed = next.enabled && !t.enabled;
            next.last_fired_at = t.last_fired_at;
            next.last_result = t.last_result.clone();
            next.last_tick = if schedule_changed || resumed { Some(Utc::now()) } else { t.last_tick };
            *t = next;
            Ok(t.clone())
        })?;
        if matches!(updated.source, Source::Schedule { .. }) {
            self.cursors.lock().unwrap().remove(&(project.to_string(), id.to_string()));
        }
        self.notify.notify_one();
        Ok(updated)
    }

    pub fn delete(&self, project: &str, id: &str) -> Result<(), TriggerError> {
        self.project_exists(project)?;
        self.mutate(project, |list| {
            let n = list.len();
            list.retain(|t| t.id != id);
            if list.len() == n {
                return Err(TriggerError::NotFound(format!("trigger `{id}` not found")));
            }
            Ok(())
        })?;
        let key = (project.to_string(), id.to_string());
        self.cursors.lock().unwrap().remove(&key);
        self.pending.lock().unwrap().remove(&key);
        self.running.lock().unwrap().remove(&key);
        let _ = std::fs::remove_file(self.history_file(project, id));
        self.notify.notify_one();
        Ok(())
    }

    /// A new webhook secret; returned in full (once).
    pub fn regenerate_secret(&self, project: &str, id: &str) -> Result<Trigger, TriggerError> {
        self.project_exists(project)?;
        self.mutate(project, |list| {
            let t = list.iter_mut().find(|t| t.id == id).ok_or_else(|| TriggerError::NotFound(format!("trigger `{id}` not found")))?;
            match &mut t.source {
                Source::Webhook { secret, .. } => *secret = generate_secret(),
                _ => return invalid("only webhook triggers have a secret"),
            }
            Ok(t.clone())
        })
    }

    fn validate(&self, p: &crate::projects::Project, t: &Trigger) -> Result<(), TriggerError> {
        if t.name.is_empty() || t.name.len() > 80 {
            return invalid("`name` is required (at most 80 characters)");
        }
        let webhook = matches!(t.source, Source::Webhook { .. });
        match &t.source {
            Source::Schedule { cron, every, timezone } => {
                Schedule::new(cron.as_deref(), every.as_deref(), timezone.as_deref()).map_err(|e| TriggerError::Invalid(format!("source: {e}")))?;
            }
            Source::Webhook { github_secret, .. } => {
                if github_secret.as_deref().is_some_and(|g| g.len() > 256) {
                    return invalid("source: `github_secret` is too long");
                }
            }
            Source::Event { event_type, source_kind, filters, .. } => {
                let ok = if let Some(prefix) = event_type.strip_suffix('.') {
                    !prefix.is_empty() && prefix.split('.').all(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
                } else {
                    valid_event_type(event_type)
                };
                if !ok {
                    return invalid(format!("source: invalid event type `{event_type}` (an exact name like `run.failed`, or a prefix ending with `.` like `page.`)"));
                }
                if let Some(k) = source_kind.as_deref() {
                    if EventSourceKind::parse(k).is_none() {
                        return invalid(format!("source: unknown source_kind `{k}` (schedule, webhook, run, page, question, manual, system)"));
                    }
                }
                for f in filters {
                    path_steps(&f.path).map_err(|e| TriggerError::Invalid(format!("source: where: {e}")))?;
                }
            }
            Source::Manual => {}
        }
        let tpl = |s: &str, at: &str| validate_template(s, webhook).map_err(|e| TriggerError::Invalid(format!("target {at}: {e}")));
        let check_worktree = |w: &Option<String>| -> Result<(), TriggerError> {
            if let Some(w) = w {
                if !p.worktrees.contains_key(w) {
                    let known: Vec<&String> = p.worktrees.keys().collect();
                    return invalid(format!("target: worktree `{w}` not found in project `{}` (known: {})", p.id, if known.is_empty() { "none".into() } else { known.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ") }));
                }
            }
            Ok(())
        };
        match &t.target {
            TriggerTarget::Run { pipeline, arguments, worktree, label } => {
                let detail = self.engine.project_library(&p.id).pipeline(pipeline).ok_or_else(|| TriggerError::Invalid(format!("target: pipeline `{pipeline}` not found in project `{}`", p.id)))?;
                if let Some(spec) = &detail.spec {
                    for k in arguments.keys() {
                        if !spec.body.inputs.iter().any(|i| &i.name == k) {
                            let names: Vec<&str> = spec.body.inputs.iter().map(|i| i.name.as_str()).collect();
                            return invalid(format!("target: pipeline `{pipeline}` has no input `{k}` (inputs: {})", if names.is_empty() { "none".into() } else { names.join(", ") }));
                        }
                    }
                    let missing: Vec<&str> = spec.body.inputs.iter().filter(|i| !i.optional && i.default.is_none() && !arguments.contains_key(&i.name)).map(|i| i.name.as_str()).collect();
                    if !missing.is_empty() {
                        return invalid(format!("target: pipeline `{pipeline}` needs input(s) {} in `arguments`", missing.join(", ")));
                    }
                }
                for (k, v) in arguments {
                    validate_json_templates(v, webhook, &format!("target arguments.{k}")).map_err(TriggerError::Invalid)?;
                }
                check_worktree(worktree)?;
                if let Some(l) = label {
                    tpl(l, "label")?;
                }
            }
            TriggerTarget::Prime { message } => {
                if message.trim().is_empty() {
                    return invalid("target: `message` is required");
                }
                tpl(message, "message")?;
            }
            TriggerTarget::Worker { name, worktree, message } => {
                if !p.workers.contains_key(name) {
                    let known: Vec<&str> = p.workers.keys().map(|s| s.as_str()).collect();
                    return invalid(format!("target: worker `{name}` not found in project `{}` (known: {})", p.id, if known.is_empty() { "none".into() } else { known.join(", ") }));
                }
                check_worktree(worktree)?;
                if message.trim().is_empty() {
                    return invalid("target: `message` is required");
                }
                tpl(message, "message")?;
            }
        }
        if let Some(n) = t.caps.max_firings_per_day {
            if n == 0 {
                return invalid("caps: `max_firings_per_day` must be at least 1");
            }
        }
        if t.caps.max_cost_usd_per_day.is_some_and(|c| !(c > 0.0) || !c.is_finite()) {
            return invalid("caps: `max_cost_usd_per_day` must be a positive number");
        }
        Ok(())
    }

    // -- views ---------------------------------------------------------------------

    /// The next scheduled time of a (schedule) trigger.
    pub fn next_fire(&self, project: &str, t: &Trigger) -> Option<DateTime<Utc>> {
        if !t.enabled {
            return None;
        }
        let sched = t.schedule()?.ok()?;
        let from = self.cursors.lock().unwrap().get(&(project.to_string(), t.id.clone())).copied().unwrap_or_else(Utc::now);
        sched.next_after(from)
    }

    /// JSON for the API and MCP: secrets masked unless `reveal`; `next_fire` for schedules.
    pub fn view(&self, project: &str, t: &Trigger, reveal: bool) -> Value {
        let mut v = serde_json::to_value(t).unwrap_or(Value::Null);
        if let Some(src) = v.get_mut("source").and_then(Value::as_object_mut) {
            if !reveal {
                if let Some(Value::String(s)) = src.get("secret") {
                    src.insert("secret".into(), Value::String(mask(s)));
                }
            }
            if let Some(Value::String(s)) = src.get("github_secret") {
                if !s.is_empty() {
                    src.insert("github_secret".into(), Value::String(if reveal { s.clone() } else { mask(s) }));
                }
            }
            if let Source::Schedule { timezone, .. } = &t.source {
                src.insert("timezone_effective".into(), Value::String(timezone.clone().filter(|z| !z.trim().is_empty()).unwrap_or_else(|| local_tz().name().to_string())));
            }
        }
        if let Some(m) = v.as_object_mut() {
            m.remove("last_tick");
            m.insert("next_fire".into(), self.next_fire(project, t).map(|d| json!(d)).unwrap_or(Value::Null));
            if matches!(t.source, Source::Webhook { .. }) {
                m.insert("webhook_path".into(), json!(format!("hooks/{project}/{}", t.id)));
            }
            m.insert("project".into(), json!(project));
        }
        v
    }

    // -- history -------------------------------------------------------------------

    pub fn history(&self, project: &str, id: &str, limit: usize) -> Result<Vec<HistoryEntry>, TriggerError> {
        self.get(project, id)?;
        Ok(self.read_history(project, id, limit))
    }

    /// The newest `limit` entries, newest first.
    fn read_history(&self, project: &str, id: &str, limit: usize) -> Vec<HistoryEntry> {
        let text = std::fs::read_to_string(self.history_file(project, id)).unwrap_or_default();
        let mut v: Vec<HistoryEntry> = text.lines().rev().filter_map(|l| serde_json::from_str(l).ok()).take(limit).collect();
        v.shrink_to_fit();
        v
    }

    fn append_history(&self, project: &str, id: &str, entry: &HistoryEntry) {
        let path = self.history_file(project, id);
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > HISTORY_ROTATE_BYTES) {
            if let Ok(text) = std::fs::read_to_string(&path) {
                let lines: Vec<&str> = text.lines().collect();
                let keep = lines[lines.len().saturating_sub(HISTORY_KEEP_LINES)..].join("\n");
                let _ = std::fs::write(&path, format!("{keep}\n"));
            }
        }
        if let (Ok(line), Ok(mut f)) = (serde_json::to_string(entry), std::fs::OpenOptions::new().create(true).append(true).open(&path)) {
            let _ = writeln!(f, "{line}");
        }
    }

    // -- firing --------------------------------------------------------------------

    /// Fire a trigger (every kind of firing goes through here). Records history and
    /// publishes `trigger.fired`. Errors only for unknown project/trigger.
    pub fn fire(&self, project: &str, id: &str, input: FireInput) -> Result<Outcome, TriggerError> {
        let t = self.get(project, id)?;
        let key = (project.to_string(), id.to_string());
        if !t.enabled && !input.manual {
            return Ok(self.record(project, &t, &input, Outcome::skipped("disabled")));
        }
        // Manual firings bypass the daily caps (and never pause the trigger).
        if !input.manual {
            if let Some(why) = self.cap_reached(project, &t) {
                self.pause_for_cap(project, &t, &why);
                return Ok(self.record(project, &t, &input, Outcome::skipped(format!("cap: {why}; trigger paused"))));
            }
        }
        // Overlap applies to what leaves a run behind (run and worker targets). The check and the
        // reservation of the running slot are one step, so simultaneous firings can't both start.
        let reserve = !matches!(t.target, TriggerTarget::Prime { .. }) && t.overlap != Overlap::Parallel;
        if reserve && !self.try_reserve(&key) {
            return Ok(match t.overlap {
                Overlap::Queue => {
                    let mut pending = self.pending.lock().unwrap();
                    if pending.contains_key(&key) {
                        drop(pending);
                        self.record(project, &t, &input, Outcome::skipped("overlap: a firing is already waiting"))
                    } else {
                        pending.insert(key, input.clone());
                        drop(pending);
                        self.record(project, &t, &input, Outcome::new("queued", None, Some("waiting for the running run to end".into())))
                    }
                }
                _ => self.record(project, &t, &input, Outcome::skipped("overlap: the previous run is still running")),
            });
        }
        let outcome = self.execute(project, &t, &input).unwrap_or_else(|e| Outcome::failed(e));
        let drained = reserve && self.release_reservation(&key);
        let outcome = self.record(project, &t, &input, outcome);
        if drained {
            self.fire_held(&key);
        }
        Ok(outcome)
    }

    fn execute(&self, project: &str, t: &Trigger, input: &FireInput) -> Result<Outcome, String> {
        let ctx = input.context();
        let cause = TriggerCause { trigger: t.id.clone(), depth: input.depth };
        let mut event = input.event.clone();
        event.cause = Some(cause.clone());
        let by = Some(format!("trigger:{}", t.id));
        let key = (project.to_string(), t.id.clone());
        match &t.target {
            TriggerTarget::Run { pipeline, arguments, worktree, label } => {
                let args = match render_json(&Value::Object(arguments.clone()), &ctx)? {
                    Value::Object(m) => m,
                    _ => Map::new(),
                };
                let label = label.as_deref().map(|l| render_string(l, &ctx)).transpose()?.filter(|l| !l.trim().is_empty()).or_else(|| Some(t.name.clone()));
                let run = self
                    .engine
                    .start_run(StartRunRequest {
                        pipeline: Some(pipeline.clone()),
                        arguments: args,
                        label,
                        project: Some(project.to_string()),
                        worktree: worktree.clone(),
                        created_by: by,
                        origin: Some("trigger".into()),
                        trigger: Some(cause),
                        ..Default::default()
                    })
                    .map_err(|e| e.to_string())?;
                self.chat.log_run_started(project, &run.id, &run.pipeline_name, run.label.clone());
                self.running.lock().unwrap().entry(key).or_default().push(run.id.clone());
                Ok(Outcome::new("started", Some(run.id), None))
            }
            TriggerTarget::Prime { message } => {
                let text = render_string(message, &ctx)?;
                let out = self.chat.deliver(project, &Target::Prime, AgentMessage { text, images: vec![] }, &event).map_err(|e| format!("{e:#}"))?;
                match out {
                    DeliveryOutcome::Unsupported(why) => Err(why),
                    o => {
                        self.prime_ctx.lock().unwrap().insert(project.to_string(), (cause, Instant::now()));
                        Ok(Outcome::new("delivered", None, Some(o.describe())))
                    }
                }
            }
            TriggerTarget::Worker { name, worktree, message } => {
                let text = event.agent_text(&render_string(message, &ctx)?);
                let run = self
                    .chat
                    .start_worker_run(project, name, worktree.as_deref(), text, Some(format!("{} → {name}", t.name)), Some(cause), by)
                    .map_err(|e| format!("{e:#}"))?;
                self.running.lock().unwrap().entry(key).or_default().push(run.id.clone());
                Ok(Outcome::new("started", Some(run.id), None))
            }
        }
    }

    /// Atomically: if no run of the trigger is active, take the running slot (a placeholder
    /// that `execute` replaces with the run id). False when a run is active or being started.
    fn try_reserve(&self, key: &Key) -> bool {
        let mut map = self.running.lock().unwrap();
        let ids = map.entry(key.clone()).or_default();
        ids.retain(|id| id == RESERVED || self.engine.get_run(id).is_ok_and(|r| r.status == crate::RunStatus::Running));
        if !ids.is_empty() {
            return false;
        }
        ids.push(RESERVED.to_string());
        true
    }

    /// Give up the placeholder slot. Runs that already ended (instantly, before `execute` returned)
    /// are dropped too, since `run_ended` ran when the list was not yet empty. Returns whether
    /// the running list is now empty, i.e. a held firing may start.
    fn release_reservation(&self, key: &Key) -> bool {
        let mut map = self.running.lock().unwrap();
        let Some(ids) = map.get_mut(key) else { return true };
        if let Some(i) = ids.iter().position(|id| id == RESERVED) {
            ids.remove(i);
        }
        ids.retain(|id| self.engine.get_run(id).is_ok_and(|r| r.status == crate::RunStatus::Running));
        ids.is_empty()
    }

    /// Fire the held (queued) firing of a trigger, if any.
    fn fire_held(&self, key: &Key) {
        let held = self.pending.lock().unwrap().remove(key);
        if let Some(input) = held {
            if let Err(e) = self.fire(&key.0, &key.1, input) {
                tracing::warn!("trigger `{}`: held firing dropped: {e}", key.1);
            }
        }
    }

    /// Record a firing: history, last result, `trigger.fired` event.
    fn record(&self, project: &str, t: &Trigger, input: &FireInput, outcome: Outcome) -> Outcome {
        let entry = HistoryEntry { at: Utc::now(), source: input.details.clone(), outcome: outcome.clone() };
        self.append_history(project, &t.id, &entry);
        let (id, o, fired) = (t.id.clone(), outcome.clone(), outcome.fired());
        let _ = self.mutate(project, |list| {
            if let Some(x) = list.iter_mut().find(|x| x.id == id) {
                x.last_result = Some(o);
                if fired {
                    x.last_fired_at = Some(entry.at);
                }
            }
            Ok(())
        });
        let data = json!({"trigger": t.id, "name": t.name, "source": input.details.get("kind"), "outcome": outcome.status, "run_id": outcome.run_id, "reason": outcome.reason});
        self.engine.events().emit(
            ForgeEvent::new(project, EventSource::new(EventSourceKind::System, Some(t.id.clone())), "trigger.fired", data)
                .with_actor(Actor::system())
                .with_cause(Some(TriggerCause { trigger: t.id.clone(), depth: input.depth })),
        );
        outcome
    }

    // -- caps ----------------------------------------------------------------------

    fn cap_reached(&self, project: &str, t: &Trigger) -> Option<String> {
        if t.caps.max_firings_per_day.is_none() && t.caps.max_cost_usd_per_day.is_none() {
            return None;
        }
        let today = Utc::now().date_naive();
        let history = self.read_history(project, &t.id, 5000);
        let todays: Vec<&HistoryEntry> = history.iter().filter(|h| h.at.date_naive() == today && h.outcome.fired()).collect();
        if let Some(max) = t.caps.max_firings_per_day {
            if todays.len() as u32 >= max {
                return Some(format!("{max} firings per day reached"));
            }
        }
        if let Some(max) = t.caps.max_cost_usd_per_day {
            let cost: f64 = todays
                .iter()
                .filter_map(|h| h.outcome.run_id.as_deref())
                .filter_map(|id| self.engine.get_run(id).ok())
                .map(|r| r.executions.values().filter_map(|e| e.agent.as_ref()).map(|a| a.cost_usd).sum::<f64>())
                .sum();
            if cost >= max {
                return Some(format!("daily cost cap ${max:.2} reached (${cost:.2} spent)"));
            }
        }
        None
    }

    fn pause_for_cap(&self, project: &str, t: &Trigger, why: &str) {
        let id = t.id.clone();
        let _ = self.mutate(project, |list| {
            if let Some(x) = list.iter_mut().find(|x| x.id == id) {
                x.enabled = false;
            }
            Ok(())
        });
        self.chat.notice(project, format!("Trigger `{}` paused: {why}. Resume it in the Triggers section when ready.", t.name), "warning", None);
        self.notify.notify_one();
    }

    // -- events ----------------------------------------------------------------------

    /// The trigger behind Prime's current turn (events Prime emits carry it; loop guard).
    pub fn prime_cause(&self, project: &str) -> Option<TriggerCause> {
        let map = self.prime_ctx.lock().unwrap();
        map.get(project).filter(|(_, at)| at.elapsed() < PRIME_CTX_TTL).map(|(c, _)| c.clone())
    }

    async fn event_loop(self: Arc<Self>, mut rx: tokio::sync::broadcast::Receiver<ForgeEvent>) {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    // File I/O and firings can block (see [Triggers::spawn_fire]): off the async task.
                    let t = self.clone();
                    tokio::task::spawn_blocking(move || t.on_event_with(&ev, &*t.spawn_fire()));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => tracing::warn!("trigger event watcher lagged by {n} events"),
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    }

    /// A firing dispatcher that runs each firing on its own blocking thread: a firing stuck
    /// on a worktree lock (a merge holds it for minutes) can't hold up other triggers.
    fn spawn_fire(self: &Arc<Self>) -> Box<dyn Fn(&str, &str, FireInput) + Send + Sync> {
        let t = self.clone();
        Box::new(move |project: &str, id: &str, input: FireInput| {
            let (t, project, id) = (t.clone(), project.to_string(), id.to_string());
            tokio::task::spawn_blocking(move || {
                if let Err(e) = t.fire(&project, &id, input) {
                    tracing::warn!("trigger `{id}`: {e}");
                }
            });
        })
    }

    /// Handle one published event: release finished runs (queue), fire matching event triggers.
    pub fn on_event(&self, ev: &ForgeEvent) {
        self.on_event_with(ev, &|project, id, input| {
            if let Err(e) = self.fire(project, id, input) {
                tracing::warn!("trigger `{id}`: {e}");
            }
        });
    }

    fn on_event_with(&self, ev: &ForgeEvent, fire: &dyn Fn(&str, &str, FireInput)) {
        if ev.source.kind == EventSourceKind::Run && ev.r#type.starts_with("run.") {
            if let Some(run_id) = ev.source.id.as_deref() {
                self.run_ended(&ev.project, run_id);
            }
        }
        for t in self.load(&ev.project) {
            if !t.enabled || !event_matches(&t.source, ev) {
                continue;
            }
            if let Some(c) = &ev.cause {
                if c.trigger == t.id {
                    tracing::info!("loop guard: trigger `{}` ignores event {} it caused itself", t.id, ev.r#type);
                    continue;
                }
                if c.depth >= MAX_DEPTH {
                    tracing::info!("loop guard: trigger `{}` not fired by {} (chain depth {})", t.id, ev.r#type, c.depth);
                    let input = FireInput::event(ev);
                    let entry = HistoryEntry { at: Utc::now(), source: input.details.clone(), outcome: Outcome::skipped(format!("loop guard: chain of trigger-caused events reached depth {MAX_DEPTH}")) };
                    self.append_history(&ev.project, &t.id, &entry);
                    continue;
                }
            }
            fire(&ev.project, &t.id, FireInput::event(ev));
        }
    }

    fn run_ended(&self, project: &str, run_id: &str) {
        let keys: Vec<Key> = {
            let mut map = self.running.lock().unwrap();
            let mut keys = vec![];
            for (k, ids) in map.iter_mut() {
                if k.0 == project && ids.iter().any(|i| i == run_id) {
                    ids.retain(|i| i != run_id);
                    if ids.is_empty() {
                        keys.push(k.clone());
                    }
                }
            }
            keys
        };
        for key in keys {
            self.fire_held(&key);
        }
    }

    // -- scheduler -----------------------------------------------------------------

    /// Serve the schedules due at `now`; returns the earliest next fire time.
    /// Times missed while the server was down are skipped and logged once.
    pub fn scheduler_pass(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        self.scheduler_pass_with(now, &|project, id, input| {
            if let Err(e) = self.fire(project, id, input) {
                tracing::warn!("trigger `{id}`: {e}");
            }
        })
    }

    fn scheduler_pass_with(&self, now: DateTime<Utc>, fire: &dyn Fn(&str, &str, FireInput)) -> Option<DateTime<Utc>> {
        let mut earliest: Option<DateTime<Utc>> = None;
        for p in self.engine.projects().list() {
            if p.archived_at.is_some() {
                continue;
            }
            for t in self.load(&p.id) {
                if !t.enabled {
                    continue;
                }
                let Some(Ok(sched)) = t.schedule() else { continue };
                let key = (p.id.clone(), t.id.clone());
                let cursor = self.cursors.lock().unwrap().get(&key).copied();
                let cursor = match cursor {
                    Some(c) => c,
                    None => {
                        // First sight (start-up, new or changed trigger).
                        let base = t.last_tick.unwrap_or(t.created_at);
                        let missed = sched.count_between(base, now, 10_000);
                        if missed > 0 {
                            let input = FireInput::schedule(&p.id, &t.id, now);
                            let reason = format!("missed {missed} scheduled time(s) while the server was down; not replayed");
                            tracing::info!("trigger `{}`: {reason}", t.id);
                            self.append_history(&p.id, &t.id, &HistoryEntry { at: now, source: input.details, outcome: Outcome::skipped(reason) });
                        }
                        self.set_tick(&p.id, &t.id, now);
                        self.cursors.lock().unwrap().insert(key.clone(), now);
                        now
                    }
                };
                let mut next = sched.next_after(cursor);
                if let Some(due) = next.filter(|n| *n <= now) {
                    self.cursors.lock().unwrap().insert(key.clone(), now);
                    self.set_tick(&p.id, &t.id, now);
                    fire(&p.id, &t.id, FireInput::schedule(&p.id, &t.id, due));
                    next = sched.next_after(now);
                }
                if let Some(n) = next {
                    earliest = Some(earliest.map_or(n, |e| e.min(n)));
                }
            }
        }
        earliest
    }

    fn set_tick(&self, project: &str, id: &str, at: DateTime<Utc>) {
        let _ = self.mutate(project, |list| {
            if let Some(x) = list.iter_mut().find(|x| x.id == id) {
                x.last_tick = Some(at);
            }
            Ok(())
        });
    }

    async fn scheduler_loop(self: Arc<Self>) {
        loop {
            let now = Utc::now();
            let t = self.clone();
            let earliest = tokio::task::spawn_blocking(move || t.scheduler_pass_with(now, &*t.spawn_fire())).await.unwrap_or_else(|e| {
                tracing::error!("trigger scheduler pass failed: {e}");
                None
            });
            let wait = earliest.map(|e| (e - Utc::now()).to_std().unwrap_or(Duration::ZERO)).unwrap_or(Duration::from_secs(60));
            let wait = wait.clamp(Duration::from_millis(200), Duration::from_secs(60));
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = self.notify.notified() => {}
            }
        }
    }

    // -- webhooks --------------------------------------------------------------------

    fn rate_hit(&self, project: &str, id: &str, authed: bool, limit: usize) -> bool {
        let mut map = self.rate.lock().unwrap();
        let q = map.entry((project.to_string(), id.to_string(), authed)).or_default();
        let now = Instant::now();
        while q.front().is_some_and(|t| now.duration_since(*t) > Duration::from_secs(60)) {
            q.pop_front();
        }
        if q.len() >= limit {
            return false;
        }
        q.push_back(now);
        true
    }

    /// Handle a webhook call (see docs/triggers.md): auth, rate limit, body parsing, firing.
    pub fn webhook(&self, project: &str, id: &str, req: WebhookRequest) -> WebhookResult {
        let Some(t) = self.load(project).into_iter().find(|t| t.id == id) else { return WebhookResult::NotFound };
        let Source::Webhook { secret, github_secret } = &t.source else { return WebhookResult::NotFound };
        let presented = Presented {
            secret_header: req.headers.get("x-forge-secret").map(String::as_str),
            authorization: req.headers.get("authorization").map(String::as_str),
            query_secret: req.query.get("secret").map(String::as_str),
            github_signature: req.headers.get("x-hub-signature-256").map(String::as_str),
        };
        let Some(via) = verify_webhook(secret, github_secret.as_deref(), &presented, &req.body) else {
            return if self.rate_hit(project, id, false, WEBHOOK_FAIL_PER_MIN) { WebhookResult::Unauthorized } else { WebhookResult::RateLimited };
        };
        if !self.rate_hit(project, id, true, WEBHOOK_RATE_PER_MIN) {
            return WebhookResult::RateLimited;
        }
        let content_type = req.headers.get("content-type").cloned().unwrap_or_default();
        let details = json!({"kind": "webhook", "method": req.method, "content_type": content_type, "body_size": req.body.len(), "verified": true, "via": via});
        // Credentials never reach the template context, the event or the history.
        let headers: Map<String, Value> = req
            .headers
            .iter()
            .filter(|(k, _)| !matches!(k.as_str(), "x-forge-secret" | "authorization" | "x-hub-signature-256" | "x-hub-signature" | "cookie"))
            .map(|(k, v)| (k.clone(), json!(v)))
            .collect();
        let query: Map<String, Value> = req.query.iter().filter(|(k, _)| k.as_str() != "secret").map(|(k, v)| (k.clone(), json!(v))).collect();
        let body = if content_type.to_ascii_lowercase().contains("json") {
            if req.body.iter().all(u8::is_ascii_whitespace) {
                Value::Null
            } else {
                match serde_json::from_slice(&req.body) {
                    Ok(v) => v,
                    Err(e) => return WebhookResult::BadRequest(format!("invalid JSON body: {e}")),
                }
            }
        } else {
            Value::String(String::from_utf8_lossy(&req.body).into_owned())
        };
        if !t.enabled {
            let input = FireInput::synthetic(project, id, EventSourceKind::Webhook, "webhook.received", Value::Null, details, Value::Null, Actor::system(), false);
            self.record(project, &t, &input, Outcome::skipped("disabled"));
            return WebhookResult::Disabled;
        }
        let data = json!({"body": body, "query": query, "headers": headers});
        let extra = json!({"body": body, "headers": headers, "query": query});
        let input = FireInput::synthetic(project, id, EventSourceKind::Webhook, "webhook.received", data, details, extra, Actor::system(), false);
        match self.fire(project, id, input) {
            Ok(o) => WebhookResult::Accepted(o),
            Err(_) => WebhookResult::NotFound,
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn slugify(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out: String = out.trim_end_matches('-').chars().take(36).collect();
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() { "trigger".into() } else { out }
}

#[cfg(test)]
#[path = "triggers_tests.rs"]
mod tests;

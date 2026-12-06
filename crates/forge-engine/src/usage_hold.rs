//! The Forge-wide usage hold (docs/design/usage-limits.md, section 5).
//!
//! A Claude usage limit belongs to the account, and Forge runs every session under one account:
//! when any session hits the limit, no new agent session should start until the reset. The hold
//! records that, survives restarts (`<data>/usage-hold.json`) and lets exactly one session probe
//! once the reset time has passed:
//!
//! * [`UsageHold::wait_not_held`]: for units that hold nothing yet (an agent node before its worker
//!   lease and slot). Returns as soon as the hold has lapsed or a probe is out; never probes.
//! * [`UsageHold::wait_clear`]: right before a session starts, when the caller holds everything the
//!   session needs. A lapsed hold makes the caller the probe ([`Gate::Probe`]); the others wait for its
//!   verdict, which the caller gives with [`UsageHold::report`].
//!
//! Nothing polls: waiters sleep on the hold's `until` and on state changes only.

use crate::runtime::{AgentError, AgentResult};
use crate::types::usage_limit::{LimitScope, UsageLimit};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// Added to a reset time read from the CLI before sessions start again.
const MARGIN: Duration = Duration::seconds(60);
/// The shortest hold after a limit (a reset time that is already past can't cause a quick loop).
const FLOOR: Duration = Duration::minutes(1);
/// The floor after a failed probe, doubled with every further failed probe (capped at the backoff).
const PROBE_FLOOR: Duration = Duration::minutes(5);
/// The longest manual hold.
pub const MAX_MANUAL_DAYS: i64 = 14;
/// The default backoff when the reset time can't be read.
pub const DEFAULT_BACKOFF: std::time::Duration = std::time::Duration::from_secs(30 * 60);

const FILE: &str = "usage-hold.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HoldReason {
    /// A session hit a usage limit.
    Limit,
    /// A user paused agent work ("Pause until").
    Manual,
}

/// Who saw the limit first.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HitBy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_id: Option<String>,
    /// A chat: a project id (Prime) or the overseer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<String>,
}

impl HitBy {
    /// "run 2026…/review#1 (project demo)", "Prime of demo", ... for notices.
    pub fn describe(&self) -> String {
        match (&self.chat, &self.run_id) {
            (Some(c), _) if c.starts_with('_') => "the overseer".to_string(),
            (Some(c), _) => format!("Prime of `{c}`"),
            (None, Some(r)) => format!("run `{r}`{}", self.exec_id.as_ref().map(|e| format!(" (`{e}`)")).unwrap_or_default()),
            (None, None) => "an agent session".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hold {
    pub since: DateTime<Utc>,
    /// When sessions may start again (one probe first).
    pub until: DateTime<Utc>,
    pub reason: HoldReason,
    /// From the limit; `None` for manual holds or unparsed resets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<LimitScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tz: Option<String>,
    /// The CLI's text, or the manual note.
    #[serde(default)]
    pub message: String,
    /// Manual: the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// Limit: the session that saw it first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_by: Option<HitBy>,
    #[serde(default)]
    pub failed_probes: u32,
}

/// How many units wait for the hold.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitCounts {
    pub agent_nodes: u32,
    pub chats: u32,
}

/// The hold as REST, MCP and the UI see it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HoldView {
    pub hold: Option<Hold>,
    /// One session is checking whether the limit has reset.
    pub probing: bool,
    /// `until` has passed and no probe is out: the next agent session probes.
    pub lapsed: bool,
    pub waiting: WaitCounts,
}

impl HoldView {
    /// New agent work should not start: a hold is in force (not lapsed) or a probe is out.
    pub fn blocks_new_work(&self, now: DateTime<Utc>) -> bool {
        match &self.hold {
            None => false,
            Some(h) => self.probing || h.until > now,
        }
    }

    /// One line for MCP tools and logs.
    pub fn summary(&self, now: DateTime<Utc>) -> String {
        match &self.hold {
            None => "no hold: agent sessions start normally".to_string(),
            Some(_) if self.probing => "probing: one agent session is checking whether the usage limit has reset".to_string(),
            Some(h) if h.until <= now => "lapsed: agent work resumes with the next agent session".to_string(),
            Some(h) => {
                let what = match (h.reason, h.scope) {
                    (HoldReason::Manual, _) => format!("paused by {}", h.by.as_deref().unwrap_or("a user")),
                    (HoldReason::Limit, Some(s)) => format!("Claude {} limit reached", s.label()),
                    (HoldReason::Limit, None) => "Claude usage limit reached".to_string(),
                };
                format!(
                    "held until {} ({what}); {} agent node(s) and {} chat(s) waiting",
                    h.until.format("%Y-%m-%d %H:%M UTC"),
                    self.waiting.agent_nodes,
                    self.waiting.chats
                )
            }
        }
    }
}

/// Which kind of unit waits (for the counts).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Waiter {
    AgentNode,
    Chat,
}

/// The wait was cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

#[derive(Debug, Clone)]
enum State {
    Clear,
    Held(Hold),
    /// `until` has passed; the probe with this id is out.
    Probing(Hold, u64),
}

struct Inner {
    state: State,
    next_probe: u64,
    waiting: WaitCounts,
}

pub struct UsageHold {
    path: PathBuf,
    backoff: Mutex<Duration>,
    inner: Mutex<Inner>,
    /// Bumped on every state change (wakes waiters; count changes don't).
    version: watch::Sender<u64>,
    view_tx: watch::Sender<HoldView>,
}

/// What a session may do, from [`UsageHold::wait_clear`].
#[derive(Debug)]
pub enum Gate {
    /// No hold: start.
    Open,
    /// The hold has lapsed and this session checks whether the limit has reset. Report its result.
    Probe(ProbeGuard),
}

impl Gate {
    pub fn is_probe(&self) -> bool {
        matches!(self, Gate::Probe(_))
    }
}

/// The probe a session holds. Dropped without a report (the session never ran, panicked, was
/// cancelled), it releases the probe: the next session to reach `wait_clear` probes.
pub struct ProbeGuard {
    hold: Arc<UsageHold>,
    id: u64,
    reported: bool,
}

impl std::fmt::Debug for ProbeGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeGuard").field("id", &self.id).field("reported", &self.reported).finish()
    }
}

impl Drop for ProbeGuard {
    fn drop(&mut self) {
        if !self.reported {
            self.hold.release_probe(self.id);
        }
    }
}

/// Counts a waiter while it lives.
struct WaitTicket<'a> {
    hold: &'a UsageHold,
    who: Waiter,
}

impl Drop for WaitTicket<'_> {
    fn drop(&mut self) {
        self.hold.count(self.who, -1);
    }
}

fn lapsed(h: &Hold, now: DateTime<Utc>) -> bool {
    h.until <= now
}

impl UsageHold {
    /// Load the hold persisted in `data_dir` (a broken file counts as no hold).
    pub fn open(data_dir: &Path, backoff: std::time::Duration) -> Arc<UsageHold> {
        let path = data_dir.join(FILE);
        let state = match std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Hold>(&b).ok()) {
            Some(h) => State::Held(h),
            None => State::Clear,
        };
        let hold = Arc::new(UsageHold {
            path,
            backoff: Mutex::new(Duration::from_std(backoff).unwrap_or(Duration::minutes(30))),
            inner: Mutex::new(Inner { state, next_probe: 1, waiting: WaitCounts::default() }),
            version: watch::channel(0).0,
            view_tx: watch::channel(HoldView::default()).0,
        });
        let view = hold.view();
        hold.view_tx.send_replace(view);
        hold
    }

    /// The backoff used when a limit's reset time can't be read.
    pub fn set_backoff(&self, backoff: std::time::Duration) {
        if let Ok(d) = Duration::from_std(backoff) {
            *self.backoff.lock().unwrap() = d.max(Duration::minutes(1));
        }
    }

    pub fn backoff(&self) -> std::time::Duration {
        self.backoff.lock().unwrap().to_std().unwrap_or(DEFAULT_BACKOFF)
    }

    fn view_of(inner: &Inner, now: DateTime<Utc>) -> HoldView {
        match &inner.state {
            State::Clear => HoldView { hold: None, probing: false, lapsed: false, waiting: inner.waiting },
            State::Held(h) => HoldView { hold: Some(h.clone()), probing: false, lapsed: lapsed(h, now), waiting: inner.waiting },
            State::Probing(h, _) => HoldView { hold: Some(h.clone()), probing: true, lapsed: false, waiting: inner.waiting },
        }
    }

    pub fn view(&self) -> HoldView {
        Self::view_of(&self.inner.lock().unwrap(), Utc::now())
    }

    /// Follow the hold (state and waiting counts).
    pub fn subscribe(&self) -> watch::Receiver<HoldView> {
        self.view_tx.subscribe()
    }

    /// The hold in force or probing blocks new agent work now.
    pub fn blocks_new_work(&self) -> bool {
        self.view().blocks_new_work(Utc::now())
    }

    /// Persist, wake the waiters and tell the subscribers. Call with the lock released.
    fn changed(&self, persist: Option<Option<Hold>>) {
        if let Some(hold) = persist {
            let result = match hold {
                Some(h) => serde_json::to_vec_pretty(&h).map_err(std::io::Error::other).and_then(|b| crate::util::fsx::write_atomic(&self.path, &b)),
                None => match std::fs::remove_file(&self.path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                    _ => Ok(()),
                },
            };
            if let Err(e) = result {
                tracing::warn!("could not persist the usage hold to {}: {e}", self.path.display());
            }
            self.version.send_modify(|v| *v += 1);
        }
        self.view_tx.send_replace(self.view());
    }

    fn count(&self, who: Waiter, delta: i32) {
        {
            let mut g = self.inner.lock().unwrap();
            let c = match who {
                Waiter::AgentNode => &mut g.waiting.agent_nodes,
                Waiter::Chat => &mut g.waiting.chats,
            };
            *c = (*c as i64 + delta as i64).max(0) as u32;
        }
        self.changed(None);
    }

    /// Sleep until `until` (if any), a state change or the cancel.
    async fn sleep(&self, mut rx: watch::Receiver<u64>, until: Option<DateTime<Utc>>, cancel: &CancellationToken) -> Result<(), Cancelled> {
        let timer = async {
            match until {
                Some(t) => tokio::time::sleep((t - Utc::now()).to_std().unwrap_or_default()).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = cancel.cancelled() => Err(Cancelled),
            _ = rx.changed() => Ok(()),
            _ = timer => Ok(()),
        }
    }

    /// Wait while a hold is in force, without ever claiming the probe: for units that don't hold
    /// what a session needs yet. Returns at once when there is no hold, it has lapsed or a probe is out.
    /// `on_wait` is called with the hold before every sleep (the first one: the unit starts waiting).
    pub async fn wait_not_held(&self, who: Waiter, cancel: &CancellationToken, mut on_wait: impl FnMut(&Hold)) -> Result<(), Cancelled> {
        let mut ticket: Option<WaitTicket> = None;
        loop {
            let rx = self.version.subscribe();
            let until = {
                let g = self.inner.lock().unwrap();
                match &g.state {
                    State::Held(h) if !lapsed(h, Utc::now()) => {
                        on_wait(h);
                        h.until
                    }
                    _ => return Ok(()),
                }
            };
            if ticket.is_none() {
                self.count(who, 1);
                ticket = Some(WaitTicket { hold: self, who });
            }
            self.sleep(rx, Some(until), cancel).await?;
        }
    }

    /// Wait until a session may start: right before `runtime.run`, holding everything the session
    /// needs. The first caller after the hold lapsed gets [`Gate::Probe`]; while it runs, the others
    /// wait for its verdict. `on_wait` is called with the hold before every sleep.
    pub async fn wait_clear(self: &Arc<Self>, who: Waiter, cancel: &CancellationToken, mut on_wait: impl FnMut(&Hold)) -> Result<Gate, Cancelled> {
        let mut ticket: Option<WaitTicket> = None;
        loop {
            if cancel.is_cancelled() {
                return Err(Cancelled);
            }
            let rx = self.version.subscribe();
            let sleep_until = {
                let mut g = self.inner.lock().unwrap();
                let now = Utc::now();
                match &g.state {
                    State::Clear => return Ok(Gate::Open),
                    State::Held(h) if lapsed(h, now) => {
                        let (h, id) = (h.clone(), g.next_probe);
                        g.next_probe += 1;
                        g.state = State::Probing(h, id);
                        drop(g);
                        drop(ticket);
                        // A probe is not persisted: after a restart the hold is lapsed again.
                        self.version.send_modify(|v| *v += 1);
                        self.changed(None);
                        return Ok(Gate::Probe(ProbeGuard { hold: self.clone(), id, reported: false }));
                    }
                    State::Held(h) => {
                        on_wait(h);
                        Some(h.until)
                    }
                    State::Probing(h, _) => {
                        on_wait(h);
                        None
                    }
                }
            };
            if ticket.is_none() {
                self.count(who, 1);
                ticket = Some(WaitTicket { hold: self, who });
            }
            self.sleep(rx, sleep_until, cancel).await?;
        }
    }

    /// Record a limit a session hit.
    pub fn record_limit(&self, limit: &UsageLimit, hit_by: HitBy) {
        self.record(limit, hit_by, false);
    }

    fn record(&self, limit: &UsageLimit, hit_by: HitBy, failed_probe: bool) {
        let now = Utc::now();
        let backoff = *self.backoff.lock().unwrap();
        let persisted = {
            let mut g = self.inner.lock().unwrap();
            let existing = match &g.state {
                State::Clear => None,
                State::Held(h) | State::Probing(h, _) => Some(h.clone()),
            };
            let failed_probes = existing.as_ref().map(|h| h.failed_probes).unwrap_or(0) + u32::from(failed_probe);
            let floor = if failed_probes == 0 {
                FLOOR
            } else {
                let doubled = PROBE_FLOOR * 2i32.saturating_pow((failed_probes - 1).min(16));
                doubled.min(backoff).max(FLOOR)
            };
            let until = match limit.resets_at {
                Some(r) => (r + MARGIN).max(now + floor),
                None => (now + backoff).max(now + floor),
            };
            let fresh = Hold {
                since: now,
                until,
                reason: HoldReason::Limit,
                resets_at: limit.resets_at,
                scope: Some(limit.scope),
                tz: limit.tz.clone(),
                message: limit.message.clone(),
                by: None,
                hit_by: Some(hit_by),
                failed_probes,
            };
            let hold = match existing {
                None => fresh,
                // A later limit extends the hold; scope and message follow it.
                Some(h) if until > h.until => Hold { since: h.since, ..fresh },
                Some(h) => Hold { failed_probes, ..h },
            };
            // A probe that is out stays out unless this was its verdict.
            g.state = match (&g.state, failed_probe) {
                (State::Probing(_, id), false) => State::Probing(hold.clone(), *id),
                _ => State::Held(hold.clone()),
            };
            hold
        };
        self.changed(Some(Some(persisted)));
    }

    /// The result of the session started with `gate`. A `MissingSession` during a probe hands the
    /// gate back: the same unit restarts with a fresh session and keeps the probe.
    pub fn report(&self, gate: Gate, result: &Result<AgentResult, AgentError>, hit_by: HitBy) -> Option<Gate> {
        let mut guard = match gate {
            Gate::Open => {
                if let Err(AgentError::UsageLimit { limit, .. }) = result {
                    self.record_limit(limit, hit_by);
                }
                return None;
            }
            Gate::Probe(g) => g,
        };
        match result {
            Err(AgentError::MissingSession(_)) => return Some(Gate::Probe(guard)),
            Ok(_) => {
                guard.reported = true;
                let cleared = {
                    let mut g = self.inner.lock().unwrap();
                    match &g.state {
                        State::Probing(_, id) if *id == guard.id => {
                            g.state = State::Clear;
                            true
                        }
                        _ => false,
                    }
                };
                if cleared {
                    self.changed(Some(None));
                }
            }
            Err(AgentError::UsageLimit { limit, .. }) => {
                guard.reported = true;
                let ours = matches!(&self.inner.lock().unwrap().state, State::Probing(_, id) if *id == guard.id);
                self.record(limit, hit_by, ours);
            }
            Err(AgentError::Failed(_) | AgentError::Cancelled) => {} // the guard's drop releases the probe
        }
        None
    }

    /// Give a probe back without a verdict: the hold is lapsed again, the next session probes.
    fn release_probe(&self, id: u64) {
        let released = {
            let mut g = self.inner.lock().unwrap();
            match &g.state {
                State::Probing(h, pid) if *pid == id => {
                    g.state = State::Held(h.clone());
                    true
                }
                _ => false,
            }
        };
        if released {
            self.version.send_modify(|v| *v += 1);
            self.changed(None);
        }
    }

    /// "Resume now": the hold lapses; the next session to start probes.
    pub fn resume_now(&self, by: &str) -> HoldView {
        let persisted = {
            let mut g = self.inner.lock().unwrap();
            match &mut g.state {
                State::Held(h) => {
                    h.until = h.until.min(Utc::now());
                    h.failed_probes = 0;
                    tracing::info!("usage hold resumed early by {by}");
                    Some(h.clone())
                }
                _ => None,
            }
        };
        if let Some(h) = persisted {
            self.changed(Some(Some(h)));
        }
        self.view()
    }

    /// "Pause until": a manual hold. Refused if `until` is in the past or more than 14 days ahead.
    /// A hold in force until later keeps its end.
    pub fn hold_until(&self, until: DateTime<Utc>, note: Option<String>, by: &str) -> Result<HoldView, String> {
        let now = Utc::now();
        if until <= now {
            return Err("`until` must be in the future".into());
        }
        if until > now + Duration::days(MAX_MANUAL_DAYS) {
            return Err(format!("`until` may be at most {MAX_MANUAL_DAYS} days ahead"));
        }
        let note = note.map(|n| n.trim().chars().take(500).collect::<String>()).filter(|n| !n.is_empty());
        let persisted = {
            let mut g = self.inner.lock().unwrap();
            let existing = match &g.state {
                State::Clear => None,
                State::Held(h) | State::Probing(h, _) => Some(h.clone()),
            };
            let hold = match existing {
                Some(h) if h.until >= until => h,
                Some(h) => Hold { until, reason: HoldReason::Manual, message: note.unwrap_or_default(), by: Some(by.to_string()), ..h },
                None => Hold {
                    since: now,
                    until,
                    reason: HoldReason::Manual,
                    resets_at: None,
                    scope: None,
                    tz: None,
                    message: note.unwrap_or_default(),
                    by: Some(by.to_string()),
                    hit_by: None,
                    failed_probes: 0,
                },
            };
            // A probe that is out loses its claim: its report finds the hold changed.
            g.state = State::Held(hold.clone());
            hold
        };
        self.changed(Some(Some(persisted)));
        Ok(self.view())
    }
}

#[cfg(test)]
mod tests;

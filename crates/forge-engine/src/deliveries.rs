//! Delivery tracking of page events: what happened to an event after a page sent it
//! to its targets (`sent` → `delivered` → `working` → `done` / `failed`). Kept in
//! memory, a few records per page; shown by the page's header (docs/pages.md).
//! Records carry only ids, the event type, the target label, status and times.

use crate::types::events::Target;
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use tokio::sync::broadcast;

/// Records kept per page.
pub const KEEP_PER_PAGE: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    /// Published on the bus; not handed to the target yet.
    Sent,
    /// Handed over but the agent has not started on it (queued for the next turn / waiting for the worker).
    Delivered,
    /// The agent's turn that includes the event is running.
    Working,
    Done,
    Failed,
}

impl DeliveryStatus {
    fn rank(self) -> u8 {
        match self {
            Self::Sent => 0,
            Self::Delivered => 1,
            Self::Working => 2,
            Self::Done | Self::Failed => 3,
        }
    }
}

crate::util::wire::string_enum! {
    /// How a target took an event.
    pub enum DeliveryHow {
        Started = "started",
        Steered = "steered",
        Queued = "queued",
    }
}

/// One event delivery to one target. This is exactly what the public page stream shows.
#[derive(Debug, Clone, Serialize)]
pub struct DeliveryRec {
    pub id: String,
    #[serde(rename = "type")]
    pub ty: String,
    pub target: String,
    pub status: DeliveryStatus,
    /// Once delivered.
    pub how: Option<DeliveryHow>,
    pub sent: DateTime<Utc>,
    pub updated: DateTime<Utc>,
    #[serde(skip)]
    run: Option<String>,
    #[serde(skip)]
    prime: bool,
}

#[derive(Debug, Clone)]
pub struct DeliveryNote {
    pub project: String,
    pub page: String,
    pub rec: DeliveryRec,
}

pub struct Deliveries {
    inner: Mutex<HashMap<(String, String), VecDeque<DeliveryRec>>>,
    tx: broadcast::Sender<DeliveryNote>,
}

impl Default for Deliveries {
    fn default() -> Self {
        Self::new()
    }
}

impl Deliveries {
    pub fn new() -> Self {
        Deliveries { inner: Mutex::new(HashMap::new()), tx: broadcast::channel(256).0 }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<DeliveryNote> {
        self.tx.subscribe()
    }

    /// Oldest first.
    pub fn recent(&self, project: &str, page: &str) -> Vec<DeliveryRec> {
        self.inner.lock().unwrap().get(&(project.into(), page.into())).map(|q| q.iter().cloned().collect()).unwrap_or_default()
    }

    /// An event of `page` was published for `targets`.
    pub fn sent(&self, project: &str, page: &str, event: &str, ty: &str, targets: &[Target]) {
        let now = Utc::now();
        let mut m = self.inner.lock().unwrap();
        let q = m.entry((project.into(), page.into())).or_default();
        for t in targets {
            let rec = DeliveryRec {
                id: event.into(),
                ty: ty.into(),
                target: t.label(),
                status: DeliveryStatus::Sent,
                how: None,
                sent: now,
                updated: now,
                run: None,
                prime: matches!(t, Target::Prime),
            };
            let _ = self.tx.send(DeliveryNote { project: project.into(), page: page.into(), rec: rec.clone() });
            q.push_back(rec);
        }
        while q.len() > KEEP_PER_PAGE {
            q.pop_front();
        }
    }

    /// Apply `f` to every record of the project; `true` = changed (stamp + notify).
    fn update(&self, project: &str, mut f: impl FnMut(&mut DeliveryRec) -> bool) {
        let mut m = self.inner.lock().unwrap();
        for ((p, page), q) in m.iter_mut().filter(|((p, _), _)| p == project) {
            for rec in q.iter_mut() {
                if f(rec) {
                    rec.updated = Utc::now();
                    let _ = self.tx.send(DeliveryNote { project: p.clone(), page: page.clone(), rec: rec.clone() });
                }
            }
        }
    }

    /// Statuses only move forward.
    fn advance(rec: &mut DeliveryRec, to: DeliveryStatus) -> bool {
        if to.rank() > rec.status.rank() {
            rec.status = to;
            true
        } else {
            false
        }
    }

    /// The target took the event: `how` is `started`, `steered` or `queued`;
    /// `working` when its turn is running now. `run` is the worker run that carries it.
    pub fn delivered(&self, project: &str, event: &str, target: &Target, how: DeliveryHow, working: bool, run: Option<String>) {
        let label = target.label();
        self.update(project, |r| {
            if r.id != event || r.target != label {
                return false;
            }
            r.how = Some(how.clone());
            if run.is_some() {
                r.run = run.clone();
            }
            Self::advance(r, if working { DeliveryStatus::Working } else { DeliveryStatus::Delivered });
            true
        });
    }

    pub fn failed(&self, project: &str, event: &str, target: &Target) {
        let label = target.label();
        self.update(project, |r| r.id == event && r.target == label && Self::advance(r, DeliveryStatus::Failed));
    }

    /// Prime started a turn that takes everything queued so far.
    pub fn prime_turn_started(&self, project: &str) {
        self.update(project, |r| r.prime && r.status == DeliveryStatus::Delivered && Self::advance(r, DeliveryStatus::Working));
    }

    /// Prime's turn ended: what it was working on is done (or failed).
    pub fn prime_turn_ended(&self, project: &str, ok: bool) {
        let to = if ok { DeliveryStatus::Done } else { DeliveryStatus::Failed };
        self.update(project, |r| r.prime && r.status == DeliveryStatus::Working && Self::advance(r, to));
    }

    /// The turn that took the event ended before answering it: it goes back to
    /// `Delivered` (queued) until the turn that really handles it ends.
    pub fn requeued(&self, project: &str, event: &str, target: &Target) {
        let label = target.label();
        self.update(project, |r| {
            if r.id == event && r.target == label && r.status == DeliveryStatus::Working {
                r.status = DeliveryStatus::Delivered;
                r.how = Some(DeliveryHow::Queued);
                true
            } else {
                false
            }
        });
    }

    /// A worker run ended.
    pub fn run_ended(&self, run: &str, ok: bool) {
        let to = if ok { DeliveryStatus::Done } else { DeliveryStatus::Failed };
        let mut m = self.inner.lock().unwrap();
        for ((p, page), q) in m.iter_mut() {
            for rec in q.iter_mut().filter(|r| r.run.as_deref() == Some(run)) {
                if Self::advance(rec, to) {
                    rec.updated = Utc::now();
                    let _ = self.tx.send(DeliveryNote { project: p.clone(), page: page.clone(), rec: rec.clone() });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(d: &Deliveries, id: &str) -> Vec<(String, DeliveryStatus)> {
        d.recent("p", "home").into_iter().filter(|r| r.id == id).map(|r| (r.target, r.status)).collect()
    }

    #[test]
    fn prime_lifecycle_started_then_done() {
        let d = Deliveries::new();
        let mut rx = d.subscribe();
        d.sent("p", "home", "e1", "page.click", &[Target::Prime]);
        assert_eq!(st(&d, "e1"), vec![("prime".into(), DeliveryStatus::Sent)]);
        d.delivered("p", "e1", &Target::Prime, DeliveryHow::Started, true, None);
        assert_eq!(st(&d, "e1")[0].1, DeliveryStatus::Working);
        assert_eq!(d.recent("p", "home")[0].how, Some(DeliveryHow::Started));
        d.prime_turn_ended("p", true);
        assert_eq!(st(&d, "e1")[0].1, DeliveryStatus::Done);
        assert_eq!(rx.try_recv().unwrap().rec.status, DeliveryStatus::Sent);
        assert_eq!(rx.try_recv().unwrap().rec.status, DeliveryStatus::Working);
        assert_eq!(rx.try_recv().unwrap().rec.status, DeliveryStatus::Done);
    }

    #[test]
    fn queued_waits_for_the_next_turn_and_failure_sticks() {
        let d = Deliveries::new();
        d.sent("p", "home", "e1", "page.ask", &[Target::Prime]);
        d.delivered("p", "e1", &Target::Prime, DeliveryHow::Queued, false, None);
        assert_eq!(st(&d, "e1")[0].1, DeliveryStatus::Delivered);
        d.prime_turn_ended("p", true); // the running turn ends: the queued one is not part of it
        assert_eq!(st(&d, "e1")[0].1, DeliveryStatus::Delivered);
        d.prime_turn_started("p");
        assert_eq!(st(&d, "e1")[0].1, DeliveryStatus::Working);
        d.prime_turn_ended("p", false);
        assert_eq!(st(&d, "e1")[0].1, DeliveryStatus::Failed);
        d.prime_turn_ended("p", true);
        assert_eq!(st(&d, "e1")[0].1, DeliveryStatus::Failed, "terminal states do not change");
    }

    #[test]
    fn worker_runs_and_delivery_failures() {
        let d = Deliveries::new();
        let w = Target::Worker { name: "coder".into(), worktree: None };
        d.sent("p", "home", "e1", "page.go", &[Target::Prime, w.clone()]);
        d.failed("p", "e1", &Target::Prime);
        d.delivered("p", "e1", &w, DeliveryHow::Started, true, Some("run-1".into()));
        d.run_ended("run-1", true);
        assert_eq!(st(&d, "e1"), vec![("prime".into(), DeliveryStatus::Failed), ("worker:coder".into(), DeliveryStatus::Done)]);
    }

    #[test]
    fn keeps_a_bounded_history_and_json_has_only_public_fields() {
        let d = Deliveries::new();
        for i in 0..30 {
            d.sent("p", "home", &format!("e{i}"), "page.click", &[Target::Prime]);
        }
        let all = d.recent("p", "home");
        assert_eq!(all.len(), KEEP_PER_PAGE);
        assert_eq!(all.last().unwrap().id, "e29");
        d.delivered("p", "e29", &Target::Prime, DeliveryHow::Steered, true, Some("secret-run".into()));
        let v = serde_json::to_value(d.recent("p", "home").last().unwrap()).unwrap();
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort();
        assert_eq!(keys, vec!["how", "id", "sent", "status", "target", "type", "updated"]);
        assert!(d.recent("p", "other").is_empty() && d.recent("q", "home").is_empty());
    }
}

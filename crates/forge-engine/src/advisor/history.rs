//! The in-memory history ring per subject and the decision log (`projects/<id>/model_decisions.jsonl`).

use super::AdviceSubject;
use crate::types::models::{ModelSource, SelectionMode};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

/// Entries kept per subject.
const RING: usize = 20;
/// The decision log is read for seeding from its last megabyte, and lines older than this are dropped.
const SEED_BYTES: u64 = 1024 * 1024;
const RETENTION_DAYS: i64 = 90;

/// One past turn of a subject, as the advisor sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PastOutcome {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub ok: bool,
    pub retries: u32,
    pub cost: f64,
}

#[derive(Debug, Clone)]
struct Entry {
    id: String,
    model: Option<String>,
    effort: Option<String>,
    /// `None` until the execution ended.
    outcome: Option<(bool, u32, f64)>,
}

#[derive(Default)]
pub struct History {
    rings: Mutex<HashMap<String, VecDeque<Entry>>>,
}

impl History {
    /// A decision was made: it joins the ring, its outcome still open.
    pub fn record(&self, key: &str, d: &Decision) {
        let mut g = self.rings.lock().unwrap();
        let ring = g.entry(key.to_string()).or_default();
        if ring.iter().any(|e| e.id == d.id) {
            return;
        }
        ring.push_back(Entry { id: d.id.clone(), model: d.applied.model.clone(), effort: d.applied.effort.clone(), outcome: None });
        while ring.len() > RING {
            ring.pop_front();
        }
    }

    /// The execution of decision `id` ended.
    pub fn outcome(&self, key: &str, id: &str, ok: bool, retries: u32, cost: f64) {
        if let Some(e) = self.rings.lock().unwrap().get_mut(key).and_then(|r| r.iter_mut().find(|e| e.id == id)) {
            e.outcome = Some((ok, retries, cost));
        }
    }

    /// The finished turns of a subject, oldest first.
    pub fn completed(&self, key: &str) -> Vec<PastOutcome> {
        self.rings
            .lock()
            .unwrap()
            .get(key)
            .map(|r| r.iter().filter_map(|e| e.outcome.map(|(ok, retries, cost)| PastOutcome { model: e.model.clone(), effort: e.effort.clone(), ok, retries, cost })).collect())
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn rings_len(&self, key: &str) -> usize {
        self.rings.lock().unwrap().get(key).map_or(0, |r| r.len())
    }

    /// The model the subject's latest turn ran on (what a resumed session is on).
    pub fn last_model(&self, key: &str) -> Option<String> {
        self.rings.lock().unwrap().get(key).and_then(|r| r.back()).and_then(|e| e.model.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Inputs {
    pub task_len: usize,
    pub attempt: u32,
    pub round: Option<u32>,
    pub session_model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Applied {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub source: ModelSource,
}

/// One line of the decision log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub id: String,
    pub ts: DateTime<Utc>,
    pub advisor: String,
    pub mode: SelectionMode,
    pub subject: AdviceSubject,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_id: Option<String>,
    pub inputs: Inputs,
    /// `None` when the advisor gave none (`fallback` says why).
    pub advice: Option<super::Advice>,
    pub applied: Applied,
    /// The advice moved the session to another model (the cache miss is priced by the evaluation).
    pub switched: bool,
    pub latency_ms: u64,
    pub advisor_cost_usd: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
}

/// Appends decisions to a project's `model_decisions.jsonl`.
pub struct DecisionLog {
    /// `<data>/projects`
    root: PathBuf,
}

impl DecisionLog {
    pub fn new(data_dir: impl Into<PathBuf>) -> DecisionLog {
        DecisionLog { root: data_dir.into().join("projects") }
    }

    pub fn path(&self, project: &str) -> PathBuf {
        self.root.join(project).join("model_decisions.jsonl")
    }

    pub fn append(&self, project: &str, d: &Decision) -> anyhow::Result<()> {
        anyhow::ensure!(crate::util::ids::valid_slug(project, 64, true), "bad project id");
        let path = self.path(project);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
        f.write_all(format!("{}\n", serde_json::to_string(d)?).as_bytes())?;
        Ok(())
    }

    /// The decisions of the last megabyte of the log, oldest first, with their history keys.
    pub fn tail(&self, project: &str) -> Vec<(String, Decision)> {
        use std::io::{Read, Seek, SeekFrom};
        let Ok(mut f) = std::fs::File::open(self.path(project)) else { return vec![] };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        let start = len.saturating_sub(SEED_BYTES);
        let _ = f.seek(SeekFrom::Start(start));
        let mut text = String::new();
        let _ = f.read_to_string(&mut text);
        let mut lines = text.lines();
        if start > 0 {
            lines.next(); // a cut line
        }
        lines.filter_map(|l| serde_json::from_str::<Decision>(l).ok()).map(|d| (super::subject_key(project, &d.subject), d)).collect()
    }

    /// Drop the lines older than the retention (90 days).
    pub fn prune(&self, project: &str) {
        let path = self.path(project);
        let Ok(text) = std::fs::read_to_string(&path) else { return };
        let cutoff = Utc::now() - Duration::days(RETENTION_DAYS);
        let kept: Vec<&str> = text.lines().filter(|l| serde_json::from_str::<Decision>(l).map_or(true, |d| d.ts >= cutoff)).collect();
        if kept.len() < text.lines().count() {
            let body = if kept.is_empty() { String::new() } else { format!("{}\n", kept.join("\n")) };
            let _ = crate::util::fsx::write_atomic(&path, body.as_bytes());
        }
    }
}

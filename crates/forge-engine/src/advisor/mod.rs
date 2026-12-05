//! The model advisor (docs/design/self-improvement.md section 7): for a turn whose model is `auto`, a cheap
//! decision which of the allowed models to use. A lower module beside the stores: it imports `types` and
//! `util` only and knows nothing of the engine.
//!
//! Pinned models are never touched: only a model value of `auto` (on a worker, a type default or a
//! pipeline node) asks the advisor. `models.selection` decides what happens with its advice:
//! `off` (default) resolves `auto` to the middle allowed model; `advise` records the advice but uses that
//! same model (shadow mode, no waiting); `auto` applies the advice, waiting for it up to the advisor's timeout.
//! A failing, slow or malformed advisor never fails a turn: the fallback is the `off` resolution.

mod claude;
mod history;
mod http;
mod rules;

pub use claude::ClaudeAdvisor;
pub use http::{is_loopback_url, HttpAdvisor};
pub use history::{Decision, DecisionLog, History, PastOutcome};
pub use rules::RulesAdvisor;

use crate::types::models::{check_pair, ModelSource, SelectionMode};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What the advice is for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AdviceSubject {
    WorkerTurn { worker: String, #[serde(rename = "type")] type_id: Option<String> },
    NodeTurn { pipeline: String, node: String },
    /// Reserved: Prime and overseer turns make no advisor call in v1 (`auto` is refused for them).
    PrimeTurn,
}

#[derive(Debug, Clone)]
pub struct AdviceRequest {
    /// The prompt or message, clipped to 4 KB.
    pub task: String,
    pub kind: AdviceSubject,
    /// The first line of the resolved role.
    pub role_summary: String,
    /// Retries so far (0 = the first attempt) and the loop round of the node.
    pub attempt: u32,
    pub round: Option<u32>,
    /// The model the resumed session is on, if any.
    pub session_model: Option<String>,
    /// The last outcomes of this subject (completed ones only).
    pub history: Vec<PastOutcome>,
    /// The models the advisor may choose from, cheapest first.
    pub allowed: Vec<String>,
    /// Never choose a model below this one (its position in `allowed`).
    pub floor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Advice {
    /// How hard the turn looks, 1 (trivial) to 5 (demanding).
    pub difficulty: u8,
    pub model: String,
    pub effort: Option<String>,
    pub confidence: f32,
    pub reason: String,
    /// What the advice itself cost (the Claude advisor's call).
    #[serde(default)]
    pub cost_usd: f64,
}

/// The JSON object in a model's text answer (it may be wrapped in a code fence or prose).
pub(crate) fn extract_json(text: &str) -> Option<serde_json::Value> {
    let (a, b) = (text.find('{')?, text.rfind('}')?);
    serde_json::from_str(text.get(a..=b)?).ok()
}

/// Turn a model's answer into advice for `req`: the difficulty is clamped to 1-5; a model that is missing or not
/// allowed is derived from the difficulty; a missing difficulty from the model.
pub(crate) fn parse_advice(v: &serde_json::Value, req: &AdviceRequest) -> anyhow::Result<Advice> {
    let allowed = &req.allowed;
    let named = v.get("model").and_then(|m| m.as_str()).map(str::trim).filter(|m| allowed.iter().any(|a| a == m)).map(String::from);
    let difficulty = v.get("difficulty").and_then(|d| d.as_f64()).map(|d| d.round().clamp(1.0, 5.0) as u8).or_else(|| named.as_deref().and_then(|m| level_of(allowed, m)));
    let difficulty = difficulty.ok_or_else(|| anyhow::anyhow!("the answer has neither a difficulty nor an allowed model"))?;
    let model = named.or_else(|| model_for(allowed, difficulty)).ok_or_else(|| anyhow::anyhow!("no model to choose from"))?;
    let effort = v.get("effort").and_then(|e| e.as_str()).map(str::trim).filter(|e| !e.is_empty() && *e != "null").map(String::from);
    Ok(Advice {
        difficulty,
        model,
        effort,
        confidence: v.get("confidence").and_then(|c| c.as_f64()).unwrap_or(0.5).clamp(0.0, 1.0) as f32,
        reason: v.get("reason").and_then(|r| r.as_str()).unwrap_or("").chars().take(300).collect(),
        cost_usd: 0.0,
    })
}

/// Which advisor a server runs (`--model-advisor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdvisorSpec {
    Rules,
    Claude,
    Http(String),
}

impl AdvisorSpec {
    pub fn parse(s: &str) -> Result<AdvisorSpec, String> {
        match s.trim() {
            "rules" => Ok(AdvisorSpec::Rules),
            "claude" => Ok(AdvisorSpec::Claude),
            h if h.starts_with("http:") && h.len() > 5 => Ok(AdvisorSpec::Http(h[5..].to_string())),
            o => Err(format!("unknown model advisor `{o}` (rules, claude or http:<url>, e.g. http://127.0.0.1:11434)")),
        }
    }

    /// The timeout when none is given: none for rules, 3 s for a local HTTP model, 20 s for Claude (the CLI
    /// starts a process and makes an API round trip).
    pub fn default_timeout(&self) -> Option<Duration> {
        match self {
            AdvisorSpec::Rules => None,
            AdvisorSpec::Http(_) => Some(Duration::from_secs(3)),
            AdvisorSpec::Claude => Some(Duration::from_secs(20)),
        }
    }
}

pub trait ModelAdvisor: Send + Sync {
    fn name(&self) -> &str;
    /// Blocking: called on a blocking thread with a timeout.
    fn advise(&self, req: &AdviceRequest) -> anyhow::Result<Advice>;
}

/// The longest task text an advisor sees.
pub const TASK_CLIP: usize = 4096;

/// The position of `model` in `allowed` (a model that isn't listed has none).
fn position(allowed: &[String], model: &str) -> Option<usize> {
    allowed.iter().position(|m| m == model)
}

/// The difficulty (1-5) a model of `allowed` serves, spread over the list.
pub fn level_of(allowed: &[String], model: &str) -> Option<u8> {
    let i = position(allowed, model)?;
    Some(if allowed.len() <= 1 { 3 } else { 1 + (i as f32 * 4.0 / (allowed.len() - 1) as f32).round() as u8 })
}

/// The model of `allowed` for a difficulty (1-5): the inverse of [`level_of`].
pub fn model_for(allowed: &[String], difficulty: u8) -> Option<String> {
    if allowed.is_empty() {
        return None;
    }
    let n = allowed.len();
    let i = ((difficulty.clamp(1, 5) - 1) as f32 * (n - 1) as f32 / 4.0).round() as usize;
    allowed.get(i.min(n - 1)).cloned()
}

/// What the engine asks for one `auto` turn.
#[derive(Debug, Clone)]
pub struct Ask {
    pub project: String,
    /// Keys the history: `worker:<project>/<role>` or `node:<project>/<pipeline>/<node>`.
    pub subject_key: String,
    pub subject: AdviceSubject,
    pub mode: SelectionMode,
    pub request: AdviceRequest,
    /// What the turn would run with without the advisor (the `off` resolution).
    pub fallback_model: Option<String>,
    pub effort: Option<String>,
    pub run_id: Option<String>,
    pub exec_id: Option<String>,
}

/// The model and effort a turn gets, and the decision behind it.
#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub source: ModelSource,
    /// Set when the advisor was consulted (or will be, in shadow mode): the id of the logged decision.
    pub advice_id: Option<String>,
}

/// The advisor, its timeout, the history ring and the decision log.
pub struct Advisor {
    advisor: Arc<dyn ModelAdvisor>,
    /// `None`: no limit (the rules advisor).
    timeout: Option<Duration>,
    history: Arc<History>,
    log: Arc<DecisionLog>,
}

impl Advisor {
    pub fn new(advisor: Arc<dyn ModelAdvisor>, timeout: Option<Duration>, log: DecisionLog) -> Advisor {
        Advisor { advisor, timeout, history: Arc::new(History::default()), log: Arc::new(log) }
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    pub fn log(&self) -> &DecisionLog {
        &self.log
    }

    pub fn name(&self) -> &str {
        self.advisor.name()
    }

    /// Run the advisor on a blocking thread, within the timeout. `Err` says why there is no advice.
    async fn consult(&self, req: AdviceRequest) -> (Result<Advice, String>, u64) {
        let started = Instant::now();
        let a = self.advisor.clone();
        let work = tokio::task::spawn_blocking(move || a.advise(&req));
        let out = match self.timeout {
            Some(t) => match tokio::time::timeout(t, work).await {
                Ok(r) => r,
                Err(_) => return (Err(format!("the advisor took longer than {} s", t.as_secs_f32())), started.elapsed().as_millis() as u64),
            },
            None => work.await,
        };
        let r = match out {
            Ok(Ok(a)) => Ok(a),
            Ok(Err(e)) => Err(format!("the advisor failed: {e:#}")),
            Err(e) => Err(format!("the advisor panicked: {e}")),
        };
        (r, started.elapsed().as_millis() as u64)
    }

    /// Bound the advice by the allowed models and the floor, and keep the session's model unless the advice
    /// differs by at least two difficulty levels. `None` when the advice names a model that isn't allowed.
    fn bound(&self, ask: &Ask, advice: &Advice) -> Option<(String, bool)> {
        let allowed = &ask.request.allowed;
        let mut idx = position(allowed, &advice.model)?;
        if let Some(f) = ask.request.floor.as_deref().and_then(|f| position(allowed, f)) {
            idx = idx.max(f);
        }
        let mut model = allowed[idx].clone();
        if let Some(s) = ask.request.session_model.as_deref() {
            if s != model {
                let (sl, al) = (level_of(allowed, s), level_of(allowed, &model));
                // Stay on the session's model (its cache is warm) unless the estimate is far from it.
                if let (Some(sl), Some(al)) = (sl, al) {
                    if (sl as i16 - al as i16).abs() < 2 {
                        model = s.to_string();
                    }
                }
            }
        }
        let switched = ask.request.session_model.as_deref().is_some_and(|s| s != model);
        Some((model, switched))
    }

    fn record(&self, ask: &Ask, id: &str, advice: Option<&Advice>, applied: (&Option<String>, &Option<String>, ModelSource), switched: bool, latency_ms: u64, fallback: Option<String>) {
        let d = Decision {
            id: id.to_string(),
            ts: Utc::now(),
            advisor: self.advisor.name().to_string(),
            mode: ask.mode,
            subject: ask.subject.clone(),
            run_id: ask.run_id.clone(),
            exec_id: ask.exec_id.clone(),
            inputs: history::Inputs { task_len: ask.request.task.chars().count(), attempt: ask.request.attempt, round: ask.request.round, session_model: ask.request.session_model.clone() },
            advice: advice.cloned(),
            applied: history::Applied { model: applied.0.clone(), effort: applied.1.clone(), source: applied.2 },
            switched,
            latency_ms,
            advisor_cost_usd: advice.map_or(0.0, |a| a.cost_usd),
            fallback,
        };
        self.history.record(&ask.subject_key, &d);
        if let Err(e) = self.log.append(&ask.project, &d) {
            tracing::warn!("model decision log of {}: {e:#}", ask.project);
        }
    }

    /// The model for one `auto` turn.
    ///
    /// `off`: the middle allowed model, no call. `advise`: the same model at once, the advisor runs detached and its
    /// decision is logged when it arrives. `auto`: wait for the advice (up to the timeout) and apply it; fall back
    /// to the `off` resolution on a timeout, an error or a model that isn't allowed. The advisor is only asked
    /// for a new session, a retry or a loop round from the second on; otherwise a resumed session keeps its model.
    pub async fn decide(self: &Arc<Self>, ask: Ask) -> Verdict {
        let off = Verdict { model: ask.fallback_model.clone(), effort: ask.effort.clone(), source: ModelSource::Default, advice_id: None };
        if ask.mode == SelectionMode::Off || ask.request.allowed.is_empty() {
            return off;
        }
        let resumed = ask.request.session_model.is_some();
        let asks = !resumed || ask.request.attempt > 0 || ask.request.round.unwrap_or(1) >= 2;
        if !asks {
            return match (ask.mode, ask.request.session_model.clone()) {
                (SelectionMode::Auto, Some(m)) if position(&ask.request.allowed, &m).is_some() => Verdict { model: Some(m), effort: ask.effort.clone(), source: ModelSource::Advisor, advice_id: None },
                _ => off,
            };
        }
        let id = uuid::Uuid::new_v4().to_string();
        if ask.mode == SelectionMode::Advise {
            // Shadow mode never waits: the turn starts with the `off` resolution now.
            let this = self.clone();
            let (id2, off2) = (id.clone(), off.clone());
            tokio::spawn(async move {
                let mut req = ask.request.clone();
                req.history = this.history.completed(&ask.subject_key);
                let (r, ms) = this.consult(req).await;
                match r {
                    Ok(advice) => {
                        let switched = this.bound(&ask, &advice).is_some_and(|(m, _)| Some(&m) != off2.model.as_ref());
                        this.record(&ask, &id2, Some(&advice), (&off2.model, &off2.effort, ModelSource::Default), switched, ms, None)
                    }
                    Err(why) => this.record(&ask, &id2, None, (&off2.model, &off2.effort, ModelSource::Default), false, ms, Some(why)),
                }
            });
            return Verdict { advice_id: Some(id), ..off };
        }
        let mut req = ask.request.clone();
        req.history = self.history.completed(&ask.subject_key);
        let (r, ms) = self.consult(req).await;
        let advice = match r {
            Ok(a) => a,
            Err(why) => {
                self.record(&ask, &id, None, (&off.model, &off.effort, ModelSource::Default), false, ms, Some(why));
                return Verdict { advice_id: Some(id), ..off };
            }
        };
        let Some((model, switched)) = self.bound(&ask, &advice) else {
            self.record(&ask, &id, Some(&advice), (&off.model, &off.effort, ModelSource::Default), false, ms, Some(format!("the advisor chose `{}`, which isn't allowed", advice.model)));
            return Verdict { advice_id: Some(id), ..off };
        };
        // The advisor's effort counts only where the model supports it; otherwise the turn's own effort stays.
        let effort = advice.effort.clone().filter(|e| check_pair(Some(&model), Some(e)).is_ok()).or_else(|| ask.effort.clone());
        let (m, e) = (Some(model), effort);
        self.record(&ask, &id, Some(&advice), (&m, &e, ModelSource::Advisor), switched, ms, None);
        Verdict { model: m, effort: e, source: ModelSource::Advisor, advice_id: Some(id) }
    }

    /// The outcome of an execution that had a decision: it joins the subject's history.
    pub fn outcome(&self, subject_key: &str, advice_id: &str, ok: bool, retries: u32, cost_usd: f64) {
        self.history.outcome(subject_key, advice_id, ok, retries, cost_usd);
    }

    /// Fill the history from the tail of each project's decision log (once, at startup), and drop log lines
    /// older than the retention.
    pub fn seed(&self, projects: &[String]) {
        for p in projects {
            self.log.prune(p);
            for (key, d) in self.log.tail(p) {
                self.history.record(&key, &d);
            }
        }
    }
}

/// The key a decision's subject has in the history: `worker:<project>/<role>` or `node:<project>/<pipeline>/<node>`.
pub fn subject_key(project: &str, subject: &AdviceSubject) -> String {
    match subject {
        AdviceSubject::WorkerTurn { worker, .. } => format!("worker:{project}/{worker}"),
        AdviceSubject::NodeTurn { pipeline, node } => format!("node:{project}/{pipeline}/{node}"),
        AdviceSubject::PrimeTurn => format!("prime:{project}"),
    }
}

#[cfg(test)]
mod tests;

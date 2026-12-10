//! The overseer: a chat with an agent that watches and steers all projects
//! (see docs/overseer.md). The chat itself is a [`ChatManager`] chat of kind
//! overseer (id [`OVERSEER_ID`]); this module is everything around it: the
//! project cards, the controls the overseer's tools call, the events that flow
//! back to it (coalesced per project) and the triage of project questions.

use crate::chat::{ChatManager, Delivery, TurnEnd, OVERSEER_ID};
use crate::engine::GlobalEvent;
use crate::model::{ChatImage, LogBody, RunStatus, RunSummary};
use crate::text::clip;
use crate::questions::{Answer, NewQuestion, Question, QuestionStatus, Reply, Triage, OVERSEER_SCOPE};
use anyhow::{Context, Result};
use chrono::Utc;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;

/// Bursts of events of one project are sent as one message after this long.
pub const COALESCE: Duration = Duration::from_secs(30);
/// A question the overseer hasn't decided on after this long goes to the user.
pub const TRIAGE_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// How much of Prime's final reply the overseer gets.
pub const DIGEST_CHARS: usize = 600;

/// Something the overseer page should show.
#[derive(Debug, Clone)]
pub enum OverseerChange {
    /// A project's card changed.
    Project(String),
    /// A question was opened, answered, escalated, dismissed or cancelled.
    Question(Question),
}

pub struct Overseer {
    chat: Arc<ChatManager>,
    window: Duration,
    triage_timeout: Duration,
    buf: Mutex<HashMap<String, Vec<String>>>,
    timers: Mutex<HashSet<String>>,
    reported: Mutex<crate::util::seen::SeenSet>,
    /// Changes the overseer made itself (not echoed back to it): `<project>:paused`.
    quiet: Mutex<HashSet<String>>,
    changes: broadcast::Sender<OverseerChange>,
}

/// Which new questions of a project the overseer takes first: not the ones that must reach the
/// user directly, not its own, and not "done?" confirmations.
fn triage_policy(project: &str, n: &NewQuestion) -> bool {
    !(n.direct || project == OVERSEER_SCOPE || n.options.iter().any(|o| o.trim_start().to_ascii_lowercase().starts_with("done")))
}

impl Overseer {
    /// Start following the engine. Needs a Tokio runtime.
    pub fn new(chat: Arc<ChatManager>) -> Arc<Self> {
        Self::with_timing(chat, COALESCE, TRIAGE_TIMEOUT)
    }

    pub fn with_timing(chat: Arc<ChatManager>, window: Duration, triage_timeout: Duration) -> Arc<Self> {
        let o = Arc::new(Overseer {
            chat: chat.clone(),
            window,
            triage_timeout,
            buf: Mutex::new(HashMap::new()),
            timers: Mutex::new(HashSet::new()),
            reported: Mutex::new(Default::default()),
            quiet: Mutex::new(HashSet::new()),
            changes: broadcast::channel(512).0,
        });
        let engine = chat.engine().clone();
        let weak = Arc::downgrade(&o);
        engine.questions().set_triage_gate(Arc::new({
            let w = weak.clone();
            move |project: &str, n: &NewQuestion| triage_policy(project, n) && w.upgrade().is_some_and(|o| o.available())
        }));
        engine.questions().add_observer(Arc::new({
            let w = weak.clone();
            move |q| {
                if let Some(o) = w.upgrade() {
                    o.on_question(q);
                }
            }
        }));
        chat.set_turn_hook(Arc::new({
            let w = weak.clone();
            move |t| {
                if let Some(o) = w.upgrade() {
                    o.on_turn_end(t);
                }
            }
        }));
        let mut runs = engine.subscribe_global();
        let mut changes = engine.projects().subscribe_changes();
        let mut status = chat.subscribe_status();
        tokio::spawn({
            let w = weak.clone();
            async move {
                loop {
                    let ev = runs.recv().await;
                    let Some(o) = w.upgrade() else { break };
                    match ev {
                        Ok(ev) => o.on_global(ev),
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    }
                }
            }
        });
        tokio::spawn({
            let w = weak.clone();
            async move {
                loop {
                    let ch = changes.recv().await;
                    let Some(o) = w.upgrade() else { break };
                    match ch {
                        Ok(ch) => o.on_project_change(&ch.project, ch.reason),
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    }
                }
            }
        });
        tokio::spawn({
            let w = weak.clone();
            async move {
                loop {
                    let id = status.recv().await;
                    let Some(o) = w.upgrade() else { break };
                    match id {
                        Ok(id) if id != OVERSEER_ID => {
                            let _ = o.changes.send(OverseerChange::Project(id));
                        }
                        Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    }
                }
            }
        });
        tokio::spawn({
            let w = weak;
            let every = (triage_timeout / 4).clamp(Duration::from_millis(50), Duration::from_secs(30));
            async move {
                loop {
                    tokio::time::sleep(every).await;
                    let Some(o) = w.upgrade() else { break };
                    o.sweep();
                }
            }
        });
        o
    }

    pub fn subscribe(&self) -> broadcast::Receiver<OverseerChange> {
        self.changes.subscribe()
    }

    pub fn chat(&self) -> &Arc<ChatManager> {
        &self.chat
    }

    /// Can the overseer take questions and events right now?
    pub fn available(&self) -> bool {
        self.chat.can_run_turns() && self.chat.status(OVERSEER_ID).last_error.is_none()
    }

    // -- events flowing back --------------------------------------------------------

    /// Queue a line about a project. Urgent lines (and everything buffered before them) go out at once.
    fn push(self: &Arc<Self>, project: &str, line: String, urgent: bool) {
        self.buf.lock().unwrap().entry(project.to_string()).or_default().push(line);
        if urgent {
            self.flush(project);
        } else if self.timers.lock().unwrap().insert(project.to_string()) {
            let (o, p, w) = (self.clone(), project.to_string(), self.window);
            tokio::spawn(async move {
                tokio::time::sleep(w).await;
                o.timers.lock().unwrap().remove(&p);
                o.flush(&p);
            });
        }
    }

    /// Send the buffered lines of a project to the overseer as one message.
    pub fn flush(self: &Arc<Self>, project: &str) {
        let lines = self.buf.lock().unwrap().remove(project).unwrap_or_default();
        if lines.is_empty() || !self.chat.can_run_turns() {
            return;
        }
        let text = if lines.len() == 1 {
            format!("[project {project}] {}", lines[0])
        } else {
            format!("[project {project}]\n{}", lines.iter().map(|l| format!("- {l}")).collect::<Vec<_>>().join("\n"))
        };
        self.chat.notice(OVERSEER_ID, text.clone(), "info", None);
        self.chat.notify_overseer(text);
    }

    fn on_global(self: &Arc<Self>, ev: GlobalEvent) {
        if let GlobalEvent::Run(s) = ev {
            let Some(pid) = s.project_id.clone() else { return };
            let _ = self.changes.send(OverseerChange::Project(pid.clone()));
            if s.status != RunStatus::Running && self.reported.lock().unwrap().insert(s.id.clone()) {
                self.push(&pid, run_line(&s), false);
            }
        }
    }

    fn on_project_change(self: &Arc<Self>, project: &str, reason: &str) {
        let _ = self.changes.send(OverseerChange::Project(project.to_string()));
        if reason == "paused" && !self.quiet.lock().unwrap().remove(&format!("{project}:paused")) {
            let paused = self.chat.engine().projects().get(project).is_some_and(|p| p.paused_at.is_some());
            self.push(project, if paused { "paused".into() } else { "resumed".into() }, false);
        }
    }

    fn on_question(self: &Arc<Self>, q: &Question) {
        let _ = self.changes.send(OverseerChange::Question(q.clone()));
        if let Some(p) = &q.project {
            let _ = self.changes.send(OverseerChange::Project(p.clone()));
        }
        let Some(project) = q.project.clone().filter(|p| p != OVERSEER_SCOPE) else { return };
        match q.status {
            QuestionStatus::Open if q.with_overseer() => {
                let mut line = format!("question {} needs triage (asked by {}): {}", q.id, q.asker.label(), clip(&q.question, 800));
                if !q.options.is_empty() {
                    line.push_str(&format!("\n  options: {}{}", q.options.join(" | "), if q.multiple { " (several allowed)" } else { "" }));
                }
                if !q.allow_free_text {
                    line.push_str("\n  (free text not allowed)");
                }
                if let Some(c) = &q.context {
                    line.push_str(&format!("\n  context: {}", clip(c, 600)));
                }
                if !q.allow_details && !q.options.is_empty() {
                    line.push_str("\n  (details not allowed)");
                }
                line.push_str(&format!("\n  → answer_question(project=\"{project}\", qid=\"{}\") or escalate_question", q.id));
                self.push(&project, line, true);
            }
            QuestionStatus::Open if q.triage.is_none() => self.push(&project, format!("question {} asked of the user: {}", q.id, clip(&q.question, 200)), false),
            QuestionStatus::Answered | QuestionStatus::Dismissed if q.resolved_by.as_deref() != Some("overseer") => {
                let how = if q.status == QuestionStatus::Answered { "answered" } else { "dismissed" };
                let what = q.answer.as_ref().map(Answer::display).or_else(|| q.explanation.clone()).unwrap_or_default();
                self.push(&project, format!("question {} {how} by {}: {}", q.id, q.resolved_by.as_deref().unwrap_or("the user"), clip(&what, 200)), false);
            }
            _ => {}
        }
    }

    fn on_turn_end(self: &Arc<Self>, t: TurnEnd) {
        if t.project == OVERSEER_ID {
            if !t.ok {
                self.escalate_pending("the overseer is unavailable (its last turn failed)");
            }
            return;
        }
        if t.from_overseer {
            let reply = if !t.ok && t.reply.is_empty() { "(the turn failed)".to_string() } else if t.reply.is_empty() { "(no reply)".to_string() } else { clip(&t.reply, DIGEST_CHARS) };
            self.push(&t.project, reply, true);
        }
    }

    // -- triage ------------------------------------------------------------------

    /// Pass every question that waits for the overseer on to the user.
    pub fn escalate_pending(&self, why: &str) -> usize {
        let mut n = 0;
        for q in self.chat.engine().questions().open_all().into_iter().filter(Question::with_overseer) {
            let Some(scope) = q.project.clone() else { continue };
            if self.chat.engine().questions().escalate(&scope, &q.id, why).is_ok() {
                n += 1;
            }
        }
        n
    }

    fn sweep(self: &Arc<Self>) {
        let limit = chrono::Duration::from_std(self.triage_timeout).unwrap_or_else(|_| chrono::Duration::minutes(10));
        let now = Utc::now();
        let late: Vec<Question> = self.chat.engine().questions().open_all().into_iter().filter(|q| q.with_overseer() && now - q.created_at >= limit).collect();
        for q in late {
            let Some(scope) = q.project.clone() else { continue };
            let note = format!("no decision from the overseer within {} min", self.triage_timeout.as_secs().div_ceil(60));
            if self.chat.engine().questions().escalate(&scope, &q.id, &note).is_ok() {
                self.push(&scope, format!("question {} was passed on to the user ({note})", q.id), false);
            }
        }
    }

    fn triage_target(&self, project: &str, qid: &str) -> Result<Question> {
        let q = self.chat.engine().questions().get(project, qid).with_context(|| format!("question `{qid}` not found in project `{project}`"))?;
        anyhow::ensure!(q.status == QuestionStatus::Open, "question {qid} is already {}", crate::questions::status_word(q.status));
        anyhow::ensure!(!q.direct, "question {qid} is for the user directly; you can't answer it");
        match &q.triage {
            Some(Triage::Overseer) => Ok(q),
            Some(Triage::Escalated) => anyhow::bail!("question {qid} was already escalated to the user"),
            _ => anyhow::bail!("question {qid} is not waiting for the overseer (it was put to the user)"),
        }
    }

    /// Answer a question that waits for the overseer. Delivered to the asker like a user's answer.
    pub fn answer_question(&self, project: &str, qid: &str, choices: Vec<String>, text: Option<String>) -> Result<Question> {
        self.answer_question_with(project, qid, choices, text, None)
    }

    /// [`Self::answer_question`] with details alongside the chosen options (questions that allow them).
    pub fn answer_question_with(&self, project: &str, qid: &str, choices: Vec<String>, text: Option<String>, details: Option<String>) -> Result<Question> {
        self.triage_target(project, qid)?;
        self.chat
            .engine()
            .questions()
            .resolve(project, qid, Reply::Answer(Answer { choices, text, images: vec![], files: vec![], details }), "overseer")
            .map_err(|e| anyhow::anyhow!("{e}"))
    }

    /// Pass a question on to the user, with a note.
    pub fn escalate_question(&self, project: &str, qid: &str, note: &str) -> Result<Question> {
        self.triage_target(project, qid)?;
        self.chat.engine().questions().escalate(project, qid, note).map_err(|e| anyhow::anyhow!("{e}"))
    }

    /// Open questions of all projects (and the overseer's own) with who has to act.
    pub fn list_questions(&self) -> Vec<Value> {
        self.chat
            .engine()
            .questions()
            .open_all()
            .iter()
            .map(|q| {
                let waiting = if q.project.as_deref() == Some(OVERSEER_SCOPE) {
                    "user (asked by you)"
                } else if q.with_overseer() {
                    "overseer (you: answer_question or escalate_question)"
                } else if q.triage == Some(Triage::Escalated) {
                    "user (escalated)"
                } else {
                    "user"
                };
                json!({
                    "project": q.project, "id": q.id, "asker": q.asker.label(), "question": q.question, "options": q.options,
                    "multiple": q.multiple, "allow_free_text": q.allow_free_text, "allow_details": q.allow_details, "context": q.context, "direct": q.direct,
                    "waiting_for": waiting, "escalation_note": q.escalation_note, "asked_at": q.created_at,
                })
            })
            .collect()
    }

    // -- controls ---------------------------------------------------------------------

    /// Message a project's Prime as the overseer (images are files of the overseer chat).
    pub fn send_to_project(&self, project: &str, text: &str, image_files: &[String]) -> Result<Delivery> {
        let engine = self.chat.engine();
        let p = engine.projects().get(project).with_context(|| format!("project `{project}` not found"))?;
        anyhow::ensure!(p.archived_at.is_none(), "project `{project}` is archived; unarchive it first");
        let mut images = Vec::new();
        for (i, file) in image_files.iter().enumerate() {
            let media = crate::chat::valid_image_file(file).with_context(|| format!("invalid image file `{file}`"))?;
            let src = self.chat.image_path(OVERSEER_ID, file);
            anyhow::ensure!(src.is_file(), "image `{file}` not found among the overseer chat's images");
            let dst = self.chat.image_path(project, file);
            if let Some(dir) = dst.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::copy(&src, &dst)?;
            images.push(ChatImage { label: format!("image-{}", i + 1), file: file.clone(), media_type: media.to_string() });
        }
        self.chat.send_user(project, text, "overseer", images)
    }

    /// Pause (optionally cancelling the active runs) or resume a project.
    pub fn set_paused(&self, project: &str, paused: bool, cancel_runs: bool, actor: &str) -> Result<usize> {
        let before = self.chat.engine().projects().get(project).with_context(|| format!("project `{project}` not found"))?.paused_at.is_some();
        if before != paused && actor == "overseer" {
            self.quiet.lock().unwrap().insert(format!("{project}:paused"));
        }
        self.chat.set_paused(project, paused, actor)?;
        let mut cancelled = 0;
        if paused && cancel_runs {
            for r in self.chat.engine().list_runs().into_iter().filter(|r| r.project_id.as_deref() == Some(project) && r.status == RunStatus::Running) {
                if self.chat.engine().cancel_run(&r.id, actor).is_ok() {
                    cancelled += 1;
                }
            }
        }
        Ok(cancelled)
    }

    // -- cards ---------------------------------------------------------------------------

    /// All projects (newest activity first).
    pub fn cards(&self) -> Vec<Value> {
        let runs = self.chat.engine().list_runs();
        let mut cards: Vec<Value> = self.chat.engine().projects().list().iter().map(|p| self.card_with(&p.id, &runs).unwrap_or(Value::Null)).collect();
        cards.retain(|c| !c.is_null());
        cards
    }

    pub fn card(&self, id: &str) -> Option<Value> {
        self.card_with(id, &self.chat.engine().list_runs())
    }

    fn card_with(&self, id: &str, runs: &[RunSummary]) -> Option<Value> {
        let engine = self.chat.engine();
        let p = engine.projects().get(id)?;
        let st = self.chat.status(id);
        let mine: Vec<&RunSummary> = runs.iter().filter(|r| r.project_id.as_deref() == Some(id)).collect();
        let now = Utc::now();
        let (day, week) = (now - chrono::Duration::hours(24), now - chrono::Duration::days(7));
        let (cd, cw, ct) = self.chat.spend(id);
        let run_cost = |since: Option<chrono::DateTime<Utc>>| mine.iter().filter(|r| since.is_none_or(|s| r.created_at >= s)).map(|r| r.cost_usd).sum::<f64>();
        let qs: Vec<Question> = engine.questions().list(id).into_iter().filter(|q| q.status == QuestionStatus::Open).collect();
        let last_run = mine.iter().map(|r| r.ended_at.unwrap_or(r.created_at)).max();
        let state = if st.busy { "working" } else if st.queued > 0 { "queued" } else { "idle" };
        Some(json!({
            "id": p.id, "name": p.name, "description": p.description, "workspace": p.workspace,
            "archived": p.archived_at.is_some(), "paused": p.paused_at.is_some(), "paused_at": p.paused_at,
            "status": p.status,
            "prime": {"state": state, "busy": st.busy, "queued": st.queued, "model": p.prime.model, "effort": p.prime.effort, "can_edit": p.prime.can_edit, "last_error": st.last_error, "last_turn": st.last_turn},
            "active_runs": mine.iter().filter(|r| r.status == RunStatus::Running).count(),
            "busy_workers": p.workers.values().map(|w| w.instances.values().filter(|i| i.busy).count()).sum::<usize>(),
            "last_run_status": mine.iter().max_by_key(|r| r.created_at).map(|r| r.status),
            "last_run_at": mine.iter().map(|r| r.created_at).max(),
            "open_questions": qs.iter().filter(|q| !q.with_overseer()).count(),
            "escalated_questions": qs.iter().filter(|q| q.triage == Some(Triage::Escalated)).count(),
            "triage_questions": qs.iter().filter(|q| q.with_overseer()).count(),
            "roles": p.workers.len(),
            "pins": engine.pins().count(&crate::pins::Scope::Project(p.id.clone())),
            "last_activity": self.chat.last_entry_at(id).into_iter().chain(last_run).max(),
            "spend": {"today": cd + run_cost(Some(day)), "week": cw + run_cost(Some(week)), "total": ct + run_cost(None)},
        }))
    }

    /// A card plus recent activity: what an overseer needs to judge a project.
    pub fn project_status(&self, id: &str, recent: usize) -> Option<Value> {
        let engine = self.chat.engine();
        let mut card = self.card(id)?;
        let p = engine.projects().get(id)?;
        let (_, entries) = self.chat.entries(id).ok()?;
        let mut out: Vec<Value> = Vec::new();
        for e in entries.iter().rev() {
            if out.len() >= recent {
                break;
            }
            let item = match &e.body {
                LogBody::AgentText { text } => json!({"at": e.ts, "kind": "prime", "text": clip(text, 600)}),
                LogBody::UserMessage { text, author, .. } => json!({"at": e.ts, "kind": "message", "from": author, "text": clip(text, 300)}),
                LogBody::Notice { text, level, .. } if level != "info" || text.starts_with("Run ") => json!({"at": e.ts, "kind": "notice", "text": clip(text, 300)}),
                LogBody::Question { id, question, status, answer, by, .. } => json!({"at": e.ts, "kind": "question", "id": id, "question": clip(question, 200), "status": status, "answer": answer, "by": by}),
                _ => continue,
            };
            out.push(item);
        }
        out.reverse();
        let mut runs: Vec<RunSummary> = engine.list_runs().into_iter().filter(|r| r.project_id.as_deref() == Some(id)).collect();
        runs.truncate(10);
        card["recent"] = Value::Array(out);
        card["runs"] = json!(runs.iter().map(|r| json!({
            "id": r.id, "label": r.label, "pipeline": r.pipeline_name, "status": r.status, "created_at": r.created_at, "ended_at": r.ended_at,
            "error": r.error.as_deref().map(|e| clip(e, 200)), "cost_usd": r.cost_usd,
        })).collect::<Vec<_>>());
        card["questions"] = json!(engine.questions().list(id).into_iter().filter(|q| q.status == QuestionStatus::Open).map(|q| json!({
            "id": q.id, "question": clip(&q.question, 200), "asker": q.asker.label(), "waiting_for": if q.with_overseer() { "overseer" } else { "user" },
        })).collect::<Vec<_>>());
        // Each role with its workers (one per place: "main" = the main workspace, else a worktree id).
        card["roles_detail"] = json!(p.workers.values().map(|w| json!({
            "name": w.name, "type": w.worker_type, "kind": w.kind, "busy": w.busy, "has_memory": w.has_memory(),
            "workers": w.instances.iter().map(|(k, i)| json!({
                "worktree": if k.is_empty() { "main" } else { k.as_str() }, "busy": i.busy, "has_memory": i.session_id.is_some(), "labels": i.labels,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>());
        card["worktrees"] = json!(p.worktrees.values().map(|w| json!({"id": w.id(), "branch": w.branch, "base": w.base})).collect::<Vec<_>>());
        Some(card)
    }
}

fn run_line(s: &RunSummary) -> String {
    let name = s.label.clone().unwrap_or_else(|| s.pipeline_name.clone());
    let status = s.status.as_str();
    let mut line = format!("run {} ({name}) {status}", s.id);
    if let Some(end) = s.ended_at {
        let secs = (end - s.created_at).num_seconds().max(0);
        line.push_str(&format!(" after {}m{:02}s", secs / 60, secs % 60));
    }
    if let Some(e) = &s.error {
        line.push_str(&format!(": {}", clip(e.lines().find(|l| !l.trim().is_empty()).unwrap_or(""), 160)));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Engine, EngineConfig};
    use crate::questions::NewQuestion;
    use std::path::PathBuf;

    /// Golden texts: the overseer's run lines and asker labels (byte-identical across refactors).
    #[test]
    fn golden_lines_and_labels() {
        assert_eq!(clip("  héllo wörld  ", 3), "hél…");
        assert_eq!(clip("short", 10), "short");
        let run: RunSummary = serde_json::from_value(serde_json::json!({
            "id": "r1", "pipeline_name": "dev-loop", "label": "Fix it", "status": "failed", "paused": false,
            "created_at": "2026-01-01T00:00:00Z", "ended_at": "2026-01-01T00:02:05Z", "error": "\nboom\nmore",
            "workspace": "", "counts": {}, "cost_usd": 0.0
        }))
        .unwrap();
        assert_eq!(run_line(&run), "run r1 (Fix it) failed after 2m05s: boom");
        let mut running = run.clone();
        running.label = None;
        running.status = crate::model::RunStatus::Running;
        running.ended_at = None;
        running.error = None;
        assert_eq!(run_line(&running), "run r1 (dev-loop) running");

        let mk = |asker: crate::questions::Asker| -> Question {
            serde_json::from_value(serde_json::json!({
                "id": "Q1", "project": "p", "asker": asker, "question": "?", "options": [], "multiple": false, "wait": false,
                "allow_free_text": true, "status": "open", "created_at": "2026-01-01T00:00:00Z"
            }))
            .unwrap()
        };
        let a = |kind: &str, run: Option<&str>, worker: Option<&str>| crate::questions::Asker { kind: kind.into(), run_id: run.map(String::from), exec_id: None, worker: worker.map(String::from), instance: None, backlog: None, review: None };
        assert_eq!(mk(a("prime", None, None)).asker.label(), "Prime");
        assert_eq!(mk(a("agent", Some("r1"), Some("coder"))).asker.label(), "worker coder (run r1)");
        let mut wt = a("agent", Some("r1"), Some("coder"));
        wt.instance = Some("coder/x".into());
        assert_eq!(mk(wt).asker.label(), "worker coder@coder/x (run r1)");
        assert_eq!(mk(a("agent", Some("r1"), None)).asker.label(), "a pipeline agent (run r1)");
        assert_eq!(mk(a("agent", None, None)).asker.label(), "an agent");
    }

    struct Env {
        o: Arc<Overseer>,
        chat: Arc<ChatManager>,
        engine: Engine,
        project: String,
        root: PathBuf,
    }

    fn env(tag: &str, mcp: bool, window_ms: u64, triage_ms: u64) -> Env {
        let root = std::env::temp_dir().join(format!("forge-overseer-{tag}-{}", rand::random::<u32>()));
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let engine = Engine::new(EngineConfig {
            data_dir: root.join("data"),
            pipeline_dirs: vec![],
            component_dirs: vec![],
            // A binary that cannot start: turns begin and fail at once.
            claude_bin: Some(root.join("no-such-claude")),
            max_parallel_agents: 1,
            max_parallel_tasks: 1,
            strip_api_key: true,
            default_workspace: ws.clone(),
        })
        .unwrap();
        let project = engine.projects().create("Demo", None, &ws, None).unwrap().id;
        let chat = ChatManager::new(engine.clone());
        if mcp {
            chat.set_mcp_base("http://127.0.0.1:1".into());
        }
        let o = Overseer::with_timing(chat.clone(), Duration::from_millis(window_ms), Duration::from_millis(triage_ms));
        Env { o, chat, engine, project, root }
    }

    fn notices(e: &Env, prefix: &str) -> Vec<String> {
        e.chat
            .entries(OVERSEER_ID)
            .unwrap()
            .1
            .into_iter()
            .filter_map(|x| match x.body {
                LogBody::Notice { text, .. } if text.starts_with(prefix) => Some(text),
                _ => None,
            })
            .collect()
    }

    fn nq(direct: bool, options: &[&str], wait: bool) -> NewQuestion {
        NewQuestion { question: "Which one?".into(), options: options.iter().map(|s| s.to_string()).collect(), allow_free_text: true, wait, direct, ..Default::default() }
    }

    #[tokio::test]
    async fn bursts_are_coalesced_per_project_and_urgent_lines_flush_at_once() {
        let e = env("coalesce", true, 500, 60_000);
        e.chat.hold_for_test(OVERSEER_ID); // events queue, no turn
        e.o.push("demo", "run r1 succeeded".into(), false);
        e.o.push("demo", "run r2 failed: boom".into(), false);
        e.o.push("other", "run r9 succeeded".into(), false);
        assert!(notices(&e, "[project").is_empty(), "nothing before the window ends");
        let mut got = notices(&e, "[project");
        for _ in 0..600 {
            if got.len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            got = notices(&e, "[project");
        }
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got.iter().any(|t| t == "[project demo]\n- run r1 succeeded\n- run r2 failed: boom"), "{got:?}");
        assert!(got.iter().any(|t| t == "[project other] run r9 succeeded"), "{got:?}");
        // an urgent line takes the buffered ones with it
        e.o.push("demo", "paused".into(), false);
        e.o.push("demo", "question Q1 needs triage".into(), true);
        let got = notices(&e, "[project demo]");
        assert_eq!(got.last().unwrap(), "[project demo]\n- paused\n- question Q1 needs triage");
        let _ = std::fs::remove_dir_all(&e.root);
    }

    #[tokio::test]
    async fn digest_of_a_reply_to_an_overseer_message_only() {
        let e = env("digest", true, 100, 60_000);
        e.chat.hold_for_test(OVERSEER_ID);
        let long = "x".repeat(2000);
        e.o.on_turn_end(TurnEnd { project: "demo".into(), from_overseer: false, reply: "hi".into(), ok: true });
        assert!(notices(&e, "[project").is_empty(), "replies to users are not forwarded");
        e.o.on_turn_end(TurnEnd { project: "demo".into(), from_overseer: true, reply: long, ok: true });
        let got = notices(&e, "[project demo] ");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].chars().count(), "[project demo] ".len() + DIGEST_CHARS + 1, "clipped to ~600 chars");
        // End to end: a message by the overseer is a user message of author overseer and its turn is reported.
        e.o.send_to_project(&e.project, "do the thing", &[]).unwrap();
        let entries = e.chat.entries(&e.project).unwrap().1;
        assert!(entries.iter().any(|x| matches!(&x.body, LogBody::UserMessage { author: Some(a), text, .. } if a == "overseer" && text == "do the thing")));
        let mut n = 0;
        for _ in 0..600 {
            n = notices(&e, "[project demo] (the turn failed)").len();
            if n > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(n, 1, "the failed turn is reported to the overseer");
        let _ = std::fs::remove_dir_all(&e.root);
    }

    #[tokio::test]
    async fn questions_go_to_the_overseer_first_unless_direct_or_unavailable() {
        let e = env("triage", true, 100, 60_000);
        e.chat.hold_for_test(OVERSEER_ID);
        let qs = e.engine.questions();
        let (q1, _) = e.engine.ask_human_prime(&e.project, &nq(false, &["a", "b"], false)).unwrap();
        assert_eq!(q1.triage, Some(Triage::Overseer));
        assert!(q1.with_overseer());
        let routed = notices(&e, "[project demo] question Q1 needs triage");
        assert_eq!(routed.len(), 1, "the overseer is told at once");
        assert!(routed[0].contains("options: a | b") && routed[0].contains("answer_question"));
        // direct, `Done` outcome options and global approvals stay with the user
        let (q2, _) = e.engine.ask_human_prime(&e.project, &nq(true, &["Approve"], false)).unwrap();
        let (q3, _) = e.engine.ask_human_prime(&e.project, &nq(false, &["Done", "Not now"], false)).unwrap();
        assert!(q2.triage.is_none() && q2.direct && q3.triage.is_none());
        // the overseer's own questions are never triaged
        let (q4, _) = e.engine.ask_human_overseer(&nq(false, &["x"], false)).unwrap();
        assert!(q4.triage.is_none());
        assert!(root_has(&e, "overseer/questions.jsonl"));
        // every open question is listed with who has to act
        let listed = e.o.list_questions();
        assert_eq!(listed.iter().filter(|q| q["waiting_for"].as_str().unwrap().starts_with("overseer")).count(), 1);
        // a direct question can't be answered by the overseer
        assert!(e.o.answer_question(&e.project, &q2.id, vec!["Approve".into()], None).is_err());
        let _ = qs;
        let _ = std::fs::remove_dir_all(&e.root);

        // no MCP endpoint: the overseer can't run, so everything goes to the user as before
        let e = env("triage-off", false, 100, 60_000);
        let (q, _) = e.engine.ask_human_prime(&e.project, &nq(false, &["a"], false)).unwrap();
        assert!(q.triage.is_none());
        let _ = std::fs::remove_dir_all(&e.root);
    }

    fn root_has(e: &Env, rel: &str) -> bool {
        e.root.join("data").join(rel).is_file()
    }

    #[tokio::test]
    async fn answering_delivers_to_the_asker_and_is_recorded_as_by_overseer() {
        let e = env("answer", true, 100, 60_000);
        e.chat.hold_for_test(OVERSEER_ID);
        e.chat.hold_for_test(&e.project); // Prime is busy: nothing else consumes the queue
        let (q, pending) = e.engine.ask_human_prime(&e.project, &nq(false, &["a", "b"], true)).unwrap();
        let waiter = tokio::spawn(pending.unwrap().wait());
        assert!(e.o.answer_question(&e.project, &q.id, vec!["zzz".into()], None).is_err(), "validated like a user answer");
        let done = e.o.answer_question(&e.project, &q.id, vec!["b".into()], None).unwrap();
        assert_eq!((done.status, done.resolved_by.as_deref()), (QuestionStatus::Answered, Some("overseer")));
        let result = waiter.await.unwrap();
        assert_eq!(crate::questions::tool_result(&result).unwrap(), format!("The user answered {}: b", q.id));
        let (_, entries) = e.chat.entries(&e.project).unwrap();
        assert!(entries.iter().any(|x| matches!(&x.body, LogBody::Question { status, answer, by, .. } if status == "answered" && answer.as_deref() == Some("b") && by.as_deref() == Some("overseer"))));
        // answered: can't be answered or escalated again; the overseer isn't told about its own answer
        assert!(e.o.escalate_question(&e.project, &q.id, "late").is_err());
        assert!(notices(&e, "[project demo] question Q1 answered").is_empty());
        let _ = std::fs::remove_dir_all(&e.root);
    }

    #[tokio::test]
    async fn the_overseer_can_answer_with_details_unless_the_question_opts_out() {
        let e = env("answer-details", true, 100, 60_000);
        e.chat.hold_for_test(OVERSEER_ID);
        e.chat.hold_for_test(&e.project);
        let (q, pending) = e.engine.ask_human_prime(&e.project, &nq(false, &["a", "b"], true)).unwrap();
        let waiter = tokio::spawn(pending.unwrap().wait());
        let done = e.o.answer_question_with(&e.project, &q.id, vec!["b".into()], None, Some("because".into())).unwrap();
        assert_eq!(done.message(), format!("[human answer to {}] choice: b\ndetails: because", q.id));
        assert_eq!(crate::questions::tool_result(&waiter.await.unwrap()).unwrap(), format!("The user answered {}: choice: b\ndetails: because", q.id));
        let _ = std::fs::remove_dir_all(&e.root);
        let e = env("answer-details-off", true, 100, 60_000);
        e.chat.hold_for_test(OVERSEER_ID);
        e.chat.hold_for_test(&e.project);
        let off = NewQuestion { allow_details: false, ..nq(false, &["a", "b"], true) };
        let (q2, _pending) = e.engine.ask_human_prime(&e.project, &off).unwrap();
        assert!(e.o.answer_question_with(&e.project, &q2.id, vec!["a".into()], None, Some("x".into())).is_err());
        let r = e.o.answer_question(&e.project, &q2.id, vec!["a".into()], None);
        assert!(r.is_ok(), "{r:?}");
        let _ = std::fs::remove_dir_all(&e.root);
    }

    #[tokio::test]
    async fn escalating_shows_the_question_to_the_user_with_the_note() {
        let e = env("escalate", true, 100, 60_000);
        e.chat.hold_for_test(OVERSEER_ID);
        let (_, _, _, mut rx) = e.chat.subscribe(&e.project).unwrap();
        let (q, _) = e.engine.ask_human_prime(&e.project, &nq(false, &["a", "b"], false)).unwrap();
        let q = e.o.escalate_question(&e.project, &q.id, "pricing decision, I'd pick a").unwrap();
        assert_eq!((q.triage.clone(), q.escalation_note.as_deref()), (Some(Triage::Escalated), Some("pricing decision, I'd pick a")));
        assert!(!q.with_overseer(), "now visible to the user");
        let mut seen = false;
        while let Ok(ev) = rx.try_recv() {
            if let crate::chat::ChatEvent::Question { question } = ev {
                seen |= question.triage == Some(Triage::Escalated) && question.escalation_note.is_some();
            }
        }
        assert!(seen, "the project's chat stream carries the escalated question");
        // the note survives a reload
        let reloaded = e.engine.questions().get(&e.project, &q.id).unwrap();
        assert_eq!(reloaded.escalation_note.as_deref(), Some("pricing decision, I'd pick a"));
        assert!(e.o.escalate_question(&e.project, &q.id, "again").is_err());
        let card = e.o.card(&e.project).unwrap();
        assert_eq!((card["escalated_questions"].as_u64(), card["triage_questions"].as_u64(), card["open_questions"].as_u64()), (Some(1), Some(0), Some(1)));
        let _ = std::fs::remove_dir_all(&e.root);
    }

    #[tokio::test]
    async fn questions_fall_back_to_the_user_when_the_overseer_fails_or_stalls() {
        let e = env("fallback", true, 100, 60_000);
        e.chat.hold_for_test(OVERSEER_ID);
        let (q1, _) = e.engine.ask_human_prime(&e.project, &nq(false, &["a"], false)).unwrap();
        e.o.on_turn_end(TurnEnd { project: OVERSEER_ID.into(), from_overseer: false, reply: String::new(), ok: false });
        let q1 = e.engine.questions().get(&e.project, &q1.id).unwrap();
        assert_eq!(q1.triage, Some(Triage::Escalated));
        assert!(q1.escalation_note.unwrap().contains("unavailable"));
        let _ = std::fs::remove_dir_all(&e.root);

        // no decision in time: the sweep passes it on
        let e = env("stall", true, 100, 200);
        e.chat.hold_for_test(OVERSEER_ID);
        let (q, _) = e.engine.ask_human_prime(&e.project, &nq(false, &["a"], false)).unwrap();
        let mut esc = false;
        for _ in 0..600 {
            esc = e.engine.questions().get(&e.project, &q.id).unwrap().triage == Some(Triage::Escalated);
            if esc {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(esc, "a stalled triage is escalated");
        let _ = std::fs::remove_dir_all(&e.root);
    }

    #[tokio::test]
    async fn cards_and_status_show_state_status_line_and_pause() {
        let e = env("cards", true, 100, 60_000);
        e.chat.hold_for_test(OVERSEER_ID);
        e.engine.projects().set_status(&e.project, "Fixing login; waiting for CI").unwrap();
        assert!(e.engine.projects().set_status(&e.project, &"x".repeat(141)).is_err());
        assert!(e.engine.projects().set_status(&e.project, "two\nlines").is_err());
        let c = e.o.card(&e.project).unwrap();
        assert_eq!(c["status"], "Fixing login; waiting for CI");
        assert_eq!((c["prime"]["state"].as_str(), c["paused"].as_bool(), c["active_runs"].as_u64()), (Some("idle"), Some(false), Some(0)));
        assert!(c["spend"]["total"].is_number());
        assert!(c["prime"]["last_turn"].is_null());
        let t = crate::turn::TurnStatus::finished(crate::turn::TurnState::WaitingForHuman, "asked", chrono::Utc::now(), 0, false);
        e.chat.primes().update(&e.project, |p| p.last_turn = Some(t)).unwrap();
        let c = e.o.card(&e.project).unwrap();
        assert_eq!((c["prime"]["last_turn"]["status"].as_str(), c["prime"]["last_turn"]["summary"].as_str()), (Some("waiting_for_human"), Some("asked")));
        e.o.set_paused(&e.project, true, false, "overseer").unwrap();
        let c = e.o.card(&e.project).unwrap();
        assert_eq!(c["paused"], true);
        e.o.send_to_project(&e.project, "later", &[]).unwrap();
        assert_eq!(e.o.card(&e.project).unwrap()["prime"]["state"], "queued");
        // pausing is the overseer's own action: not echoed back; a user's pause is
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(notices(&e, "[project demo]").is_empty(), "{:?}", notices(&e, "[project demo]"));
        e.o.set_paused(&e.project, false, false, "ann").unwrap();
        // Resuming starts the queued overseer message; its failed turn is reported too, usually in
        // the same burst ("- resumed" lines), but a loaded machine may split it into two notices, the first then a
        // lone "[project demo] resumed".
        for _ in 0..600 {
            let all = notices(&e, "[project demo]").join("\n");
            if all.contains("resumed") && all.contains("(the turn failed)") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let got = notices(&e, "[project demo]");
        assert!((1..=2).contains(&got.len()), "{got:?}");
        assert_eq!(got.iter().filter(|t| t.contains("resumed")).count(), 1, "{got:?}");
        assert!(got.join("\n").contains("(the turn failed)"), "{got:?}");
        let st = e.o.project_status(&e.project, 5).unwrap();
        assert!(st["recent"].as_array().unwrap().iter().any(|r| r["kind"] == "message" && r["from"] == "overseer"));
        assert!(st.get("runs").is_some() && st.get("roles_detail").is_some());
        let _ = std::fs::remove_dir_all(&e.root);
    }

    #[test]
    fn reserved_ids_are_skipped() {
        let dir = std::env::temp_dir().join(format!("forge-overseer-ids-{}", rand::random::<u32>()));
        let store = crate::projects::ProjectStore::open(&dir).unwrap();
        assert_eq!(store.create("Overseer", None, &dir, None).unwrap().id, "overseer-2");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

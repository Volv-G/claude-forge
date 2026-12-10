//! Improvement reports: storing what the analysis agent submits, asking the user once about all
//! its proposals, applying and reverting them (claim-once, through the store writers), the
//! `improvement.*` events and the excerpts and definitions the analysis agent may read
//! (docs/design/self-improvement.md sections 5 and 6).
//!
//! Only a human decides: nothing here is reachable by Prime or the overseer, and the answer to the
//! batched question is the only automatic path (it is the user's own answer).

use super::*;
use crate::events::{Actor, EventSource, ForgeEvent};
use crate::insights::apply::{self, Env};
use crate::insights::excerpt::{self, Target};
use crate::insights::reports::{Captured, Change, Expected, ImprovementReport, Measurement, Proposal, ProposalStatus, QuestionRef, ReportFinding, ReportStore, SCOPE_ALL};
use crate::types::events::EventSourceKind;
use crate::questions::QuestionStatus;
use crate::types::events::ActorKind;
use anyhow::anyhow;
use chrono::{DateTime, Duration};

/// What the analysis agent submits (`submit_improvement_report`).
#[derive(Debug, Deserialize)]
struct ReportInput {
    #[serde(default)]
    headline: Value,
    #[serde(default)]
    window: Option<WindowInput>,
    findings: Vec<FindingInput>,
    #[serde(default)]
    proposals: Vec<ProposalInput>,
}

#[derive(Debug, Deserialize)]
struct WindowInput {
    since: DateTime<Utc>,
    until: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
struct FindingInput {
    #[serde(default)]
    rank: Option<u32>,
    title: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    evidence: Vec<String>,
    #[serde(default)]
    metrics: Value,
    #[serde(default)]
    savings: Option<crate::insights::findings::Savings>,
    #[serde(default)]
    confidence: f32,
    #[serde(default)]
    explanation: String,
}

#[derive(Debug, Deserialize)]
struct ProposalInput {
    /// The rank of the finding it addresses (default: the first).
    #[serde(default)]
    finding: Option<u32>,
    /// The project it changes; required in a report over all projects.
    #[serde(default)]
    project: Option<String>,
    title: String,
    #[serde(default)]
    rationale: String,
    change: Change,
    #[serde(default)]
    risk: String,
    #[serde(default)]
    expected: Expected,
}

const MAX_FINDINGS: usize = 40;
const MAX_PROPOSALS: usize = 20;

impl Engine {
    /// Whose data a `self-improve` run analyses (`None` for any other run).
    pub fn run_insights_scope(&self, run_id: &str) -> Option<crate::model::InsightsScope> {
        self.get_run(run_id).ok().and_then(|r| r.insights_scope)
    }

    /// Use another model advisor (and its timeout; `None` = no limit) for the turns started from now on. The history
    /// starts afresh and is seeded from the decision logs.
    pub fn set_advisor(&self, advisor: Arc<dyn crate::advisor::ModelAdvisor>, timeout: Option<std::time::Duration>) {
        let a = Arc::new(crate::advisor::Advisor::new(advisor, timeout, crate::advisor::DecisionLog::new(self.inner.config.data_dir.clone())));
        a.seed(&self.inner.projects.list().into_iter().map(|p| p.id).collect::<Vec<_>>());
        *self.inner.advisor.write().unwrap() = a;
    }

    /// Choose the model advisor from the server option (`rules`, `claude` or `http:<url>`): `timeout` overrides the
    /// advisor's default (none for rules, 3 s for a local model, 20 s for Claude). Needs a Tokio runtime.
    pub fn configure_advisor(&self, spec: &str, timeout: Option<std::time::Duration>, allow_remote: bool) -> anyhow::Result<()> {
        use crate::advisor::{AdvisorSpec, ClaudeAdvisor, HttpAdvisor, RulesAdvisor};
        let spec = AdvisorSpec::parse(spec).map_err(anyhow::Error::msg)?;
        let timeout = timeout.or(spec.default_timeout());
        let advisor: Arc<dyn crate::advisor::ModelAdvisor> = match &spec {
            AdvisorSpec::Rules => Arc::new(RulesAdvisor),
            AdvisorSpec::Claude => {
                let rt = self.inner.runtimes.read().unwrap().get(crate::runtime::DEFAULT_RUNTIME).cloned().ok_or_else(|| anyhow::anyhow!("the claude advisor needs the Claude Code runtime, which isn't available"))?;
                Arc::new(ClaudeAdvisor::new(rt).with_usage_hold(self.inner.usage_hold.clone()))
            }
            AdvisorSpec::Http(url) => Arc::new(HttpAdvisor::new(url, allow_remote, timeout.unwrap_or(std::time::Duration::from_secs(3)))?),
        };
        self.set_advisor(advisor, timeout);
        Ok(())
    }

    /// The reports and proposals of every scope.
    pub fn improvements(&self) -> &Arc<ReportStore> {
        &self.inner.improvements
    }

    /// Run `f` with the checks that need the engine (pipeline validation, the shipped pipelines, the secret guard).
    fn with_apply_env<R>(&self, f: impl FnOnce(&Env) -> R) -> R {
        let check_pipeline = |project: &str, name: &str, yaml: &str| -> Result<(), String> {
            let v = self.validate_in_project(Some(project), yaml);
            if let Some(e) = v.error {
                return Err(format!("the pipeline doesn't parse: {e}"));
            }
            if let Some(sn) = v.spec.as_ref().and_then(|s| s.name.clone()) {
                if sn != name {
                    return Err(format!("the pipeline's `name:` ({sn}) differs from the proposal's ({name})"));
                }
            }
            if v.diagnostics.iter().any(forge_pipeline::validate::is_blocking) {
                return Err(format!("the pipeline has problems: {}", v.diagnostics.iter().map(|d| format!("{}: {}", d.path, d.message)).collect::<Vec<_>>().join("; ")));
            }
            Ok(())
        };
        // Shipped means built in: the shared scope and the library directories are not.
        let is_builtin = |name: &str| self.builtin_library().pipeline(name).is_some();
        let check_text = |text: &str| -> Result<(), String> {
            match crate::knowledge::guard::find_secret(text) {
                Some(found) => Err(found.to_string()),
                None => Ok(()),
            }
        };
        let env = Env { projects: self.inner.projects.as_ref(), check_pipeline: &check_pipeline, is_builtin: &is_builtin, check_text: &check_text };
        f(&env)
    }

    fn emit_improvement(&self, project: &str, report: &str, ty: &str, data: Value, actor: Actor) {
        self.inner.events.emit(ForgeEvent::new(project, EventSource::new(EventSourceKind::Improvement, Some(report.to_string())), ty, data).with_actor(actor));
    }

    /// The analysis agent submits its report: validate every proposal against the current state, store
    /// the report and ask the user once about all of them. Proposals that compete with open ones of an
    /// older report supersede them.
    pub fn submit_improvement_report(&self, run_id: &str, exec_id: &str, input: &Value) -> Result<Value, String> {
        let input: ReportInput = serde_json::from_value(input.clone()).map_err(|e| format!("the report is malformed: {e}"))?;
        if input.findings.len() > MAX_FINDINGS {
            return Err(format!("at most {MAX_FINDINGS} findings"));
        }
        if input.proposals.len() > MAX_PROPOSALS {
            return Err(format!("at most {MAX_PROPOSALS} proposals"));
        }
        let ident = self.exec_identity(run_id, exec_id).map_err(|e| e.to_string())?;
        let scope = ident.project.clone().unwrap_or_else(|| SCOPE_ALL.to_string());
        let mut findings: Vec<ReportFinding> = input
            .findings
            .into_iter()
            .enumerate()
            .map(|(i, f)| ReportFinding { rank: f.rank.unwrap_or(i as u32 + 1), title: f.title, kind: f.kind, evidence: f.evidence, metrics: f.metrics, savings: f.savings, confidence: f.confidence, explanation: f.explanation })
            .collect();
        findings.sort_by_key(|f| f.rank);
        let mut proposals = Vec::new();
        for (i, p) in input.proposals.into_iter().enumerate() {
            let id = format!("P{}", i + 1);
            let project = match (&p.project, scope.as_str()) {
                (None, SCOPE_ALL) => return Err(format!("{id}: a report over all projects needs `project` on every proposal")),
                (None, s) => s.to_string(),
                (Some(q), SCOPE_ALL) => q.clone(),
                (Some(q), s) if q == s => q.clone(),
                (Some(q), s) => return Err(format!("{id}: this report is about project `{s}`; a proposal can't change `{q}`")),
            };
            match self.inner.projects.get(&project) {
                Some(pr) if pr.archived_at.is_some() => return Err(format!("{id}: project `{project}` is archived")),
                Some(_) => {}
                None => return Err(format!("{id}: project `{project}` not found")),
            }
            if !p.expected.metric.is_empty() && !crate::insights::measure::known_metric(&p.expected.metric) {
                return Err(format!("{id}: unknown metric `{}` in `expected` (cost_usd, wall_ms, model_ms, tool_ms, wait_ms, turns, retries, unfinished, tool_errors, repeated_reads, repeated_read_tokens, long_outputs, input_tokens, output_tokens, max_context, cache_hit_ratio, reprompt_share, failure_rate)", p.expected.metric));
            }
            let finding = p.finding.unwrap_or_else(|| findings.first().map_or(1, |f| f.rank));
            if !findings.iter().any(|f| f.rank == finding) {
                return Err(format!("{id}: finding {finding} doesn't exist in this report"));
            }
            let (captured, copy) = self.with_apply_env(|env| apply::validate(env, &project, &p.change)).map_err(|e| format!("{id} ({}): {e}", p.title))?;
            let mut risk = p.risk;
            if copy {
                let name = match &p.change {
                    Change::Pipeline { name, .. } => name.clone(),
                    _ => String::new(),
                };
                risk = format!("Creates a project copy of the built-in pipeline `{name}`: future fixes to the shipped `{name}` won't reach this project. {risk}").trim().to_string();
            }
            proposals.push(Proposal {
                id,
                finding,
                project,
                title: p.title,
                rationale: p.rationale,
                change: p.change,
                risk,
                expected: p.expected,
                status: ProposalStatus::Proposed,
                captured,
                before: None,
                written: None,
                creates_project_copy: copy,
                error: None,
                decided_by: None,
                decided_at: None,
                applied_at: None,
                measurement: None,
            });
        }
        let now = Utc::now();
        let cost_usd = self.get_run(run_id).map(|r| r.executions.values().filter_map(|e| e.agent.as_ref()).map(|a| a.cost_usd).sum()).unwrap_or(0.0);
        let window = input.window.map(|w| (w.since, w.until)).unwrap_or((now - Duration::days(7), now));
        let report = ImprovementReport {
            id: format!("{}-{}", now.format("%Y%m%d-%H%M%S"), &crate::util::secrets::generate_hex(2)),
            scope: scope.clone(),
            window,
            run_id: run_id.to_string(),
            created_at: now,
            cost_usd,
            headline: input.headline,
            findings,
            proposals,
            question: None,
        };
        let store = self.improvements();
        store.save_new(&report).map_err(|e| format!("{e:#}"))?;
        self.supersede_older(&report);
        let open = report.proposals.len();
        let mut question_id = None;
        if open > 0 {
            let lines: Vec<String> = report
                .proposals
                .iter()
                .map(|p| {
                    let sav = report.findings.iter().find(|f| f.rank == p.finding).and_then(|f| f.savings.as_ref());
                    let sav = sav.filter(|s| s.usd_per_week > 0.0 || s.minutes_per_week > 0.0).map(|s| format!(" (saves about ${:.2} and {:.0} min per week)", s.usd_per_week, s.minutes_per_week)).unwrap_or_default();
                    format!("- {} [{}]: {}{sav}", p.id, apply::describe(&p.change), p.title)
                })
                .collect();
            let q = NewQuestion {
                question: format!("Apply {open} proposed improvement(s) from the {} analysis?", if scope == SCOPE_ALL { "all-projects".to_string() } else { format!("`{scope}`") }),
                options: vec!["Approve all".into(), "Review in the UI".into(), "Reject all".into()],
                multiple: false,
                allow_free_text: true,
                allow_details: false,
                context: Some(lines.join("\n").chars().take(18_000).collect()),
                wait: false,
                direct: true,
            };
            let (question, _) = self.ask_human_exec(run_id, exec_id, &q).map_err(|e| e.to_string())?;
            let qref = QuestionRef { scope: question.scope(), id: question.id.clone() };
            let (rscope, rid) = (report.scope.clone(), report.id.clone());
            store.update(&rscope, &rid, |r| {
                r.question = Some(qref);
                Ok(())
            })
            .map_err(|e| format!("{e:#}"))?;
            question_id = Some(question.id.clone());
            // Answered before the link existed: apply the answer now.
            if let Some(q) = self.inner.questions.get(&question.scope(), &question.id) {
                self.on_improvement_question(&q);
            }
        }
        if scope != SCOPE_ALL {
            let (usd, mins) = report.findings.iter().filter_map(|f| f.savings.as_ref()).fold((0.0, 0.0), |a, s| (a.0 + s.usd_per_week, a.1 + s.minutes_per_week));
            self.emit_improvement(
                &scope,
                &report.id,
                "improvement.report",
                json!({"report_id": report.id, "findings": report.findings.len(), "proposals": open, "estimated_savings": {"usd_per_week": usd, "minutes_per_week": mins}}),
                Actor::system(),
            );
        }
        Ok(json!({"report_id": report.id, "scope": scope, "findings": report.findings.len(), "proposals": open, "question": question_id}))
    }

    /// Open proposals of older reports of the same scope that change the same thing are superseded.
    fn supersede_older(&self, new: &ImprovementReport) {
        let keys: Vec<(String, String)> = new.proposals.iter().filter(|p| !p.change.is_advice()).map(|p| (p.project.clone(), p.change.target_key())).collect();
        if keys.is_empty() {
            return;
        }
        for s in self.improvements().list(&new.scope).into_iter().filter(|s| s.id != new.id && s.open > 0) {
            let _ = self.improvements().update(&new.scope, &s.id, |r| {
                for p in r.proposals.iter_mut().filter(|p| p.status == ProposalStatus::Proposed && !p.change.is_advice()) {
                    if keys.contains(&(p.project.clone(), p.change.target_key())) {
                        p.status = ProposalStatus::Superseded;
                    }
                }
                Ok(())
            });
        }
    }

    /// Approve a proposal (a human's decision) and apply it. Claim-once: of several callers only the first
    /// finds it `proposed`. The result says whether it was applied (`applied`), refused (`apply_failed`,
    /// with `error`, e.g. `stale: ...`) or is advice (stays `approved`).
    pub fn approve_proposal(&self, scope: &str, report: &str, proposal: &str, by: &str) -> Result<Proposal, String> {
        let store = self.improvements();
        let claimed = store.claim(scope, report, proposal, ProposalStatus::Proposed, ProposalStatus::Approved, by).map_err(|e| format!("{e:#}"))?;
        if claimed.change.is_advice() {
            return Ok(claimed);
        }
        let result = self.with_apply_env(|env| apply::apply(env, &claimed.project, &claimed.change, &claimed.captured));
        let (r, p) = store
            .update(scope, report, |r| {
                let p = r.proposals.iter_mut().find(|p| p.id == proposal).ok_or_else(|| anyhow!("proposal not found"))?;
                match &result {
                    Ok((before, written)) => {
                        p.status = ProposalStatus::Applied;
                        p.before = before.clone();
                        p.written = Some(written.clone());
                        p.applied_at = Some(Utc::now());
                        p.error = None;
                    }
                    Err(e) => {
                        p.status = ProposalStatus::ApplyFailed;
                        p.error = Some(e.clone());
                    }
                }
                Ok(p.clone())
            })
            .map_err(|e| format!("{e:#}"))?;
        let _ = r;
        if result.is_ok() {
            self.emit_improvement(
                &p.project,
                report,
                "improvement.applied",
                json!({"report_id": report, "proposal_id": p.id, "change": p.change.target_key().split(':').next().unwrap_or(""), "title": p.title}),
                Actor::new(ActorKind::User, by),
            );
        }
        Ok(p)
    }

    pub fn reject_proposal(&self, scope: &str, report: &str, proposal: &str, by: &str) -> Result<Proposal, String> {
        self.improvements().claim(scope, report, proposal, ProposalStatus::Proposed, ProposalStatus::Rejected, by).map_err(|e| format!("{e:#}"))
    }

    /// Undo an applied proposal: the writer puts the old value back (or deletes the project copy of a
    /// pipeline), refused when the target changed since. Claim-once like [`Self::approve_proposal`].
    pub fn revert_proposal(&self, scope: &str, report: &str, proposal: &str, by: &str) -> Result<Proposal, String> {
        let store = self.improvements();
        let claimed = store.claim(scope, report, proposal, ProposalStatus::Applied, ProposalStatus::Reverted, by).map_err(|e| format!("{e:#}"))?;
        let written = claimed.written.clone().unwrap_or(Captured::None);
        let result = self.with_apply_env(|env| apply::revert(env, &claimed.project, &claimed.change, &claimed.before, &written));
        let (_, p) = store
            .update(scope, report, |r| {
                let p = r.proposals.iter_mut().find(|p| p.id == proposal).ok_or_else(|| anyhow!("proposal not found"))?;
                match &result {
                    Ok(()) => p.error = None,
                    Err(e) => {
                        // Nothing was written: it is still applied.
                        p.status = ProposalStatus::Applied;
                        p.error = Some(e.clone());
                    }
                }
                Ok(p.clone())
            })
            .map_err(|e| format!("{e:#}"))?;
        if result.is_ok() {
            self.emit_improvement(
                &p.project,
                report,
                "improvement.reverted",
                json!({"report_id": report, "proposal_id": p.id, "change": p.change.target_key().split(':').next().unwrap_or(""), "title": p.title}),
                Actor::new(ActorKind::User, by),
            );
        }
        Ok(p)
    }

    /// Approve or reject every still-open proposal of a report (the answer to the batched question).
    pub fn decide_all(&self, scope: &str, report: &str, approve: bool, by: &str) -> Vec<Proposal> {
        let Some(r) = self.improvements().get(scope, report) else { return vec![] };
        r.proposals
            .iter()
            .filter(|p| p.status == ProposalStatus::Proposed)
            .filter_map(|p| if approve { self.approve_proposal(scope, report, &p.id, by) } else { self.reject_proposal(scope, report, &p.id, by) }.ok())
            .collect()
    }

    /// The user's answer to a report's question: "Approve all" / "Reject all"; "Review in the UI" (or a
    /// dismissal) changes nothing.
    pub(super) fn on_improvement_question(&self, q: &Question) {
        if q.status != QuestionStatus::Answered {
            return;
        }
        let Some((scope, report)) = self.improvements().find_by_question(&q.scope(), &q.id) else { return };
        let choices: Vec<String> = q.answer.as_ref().map(|a| a.choices.iter().map(|c| c.to_lowercase()).collect()).unwrap_or_default();
        let by = q.resolved_by.clone().unwrap_or_else(|| "user".into());
        let approve = choices.iter().any(|c| c == "approve all");
        let reject = choices.iter().any(|c| c == "reject all");
        if approve != reject {
            self.decide_all(&scope, &report, approve, &by);
        }
    }

    pub(super) fn install_improvement_observer(&self) {
        let engine = self.clone();
        self.inner.questions.add_observer(Arc::new(move |q| {
            let (e, q) = (engine.clone(), q.clone());
            crate::knowledge::run_blocking(move || e.on_improvement_question(&q));
        }));
    }

    /// The text of a log excerpt for the analysis agent: at most 1,500 characters around a link's message,
    /// redacted, at most 40 per run, only from the calling run's project (or any project for a run
    /// authorised to analyse all of them: `allow_all`).
    pub fn improvement_excerpt(&self, run_id: &str, link: &str, allow_all: bool) -> Result<Value, String> {
        let target = excerpt::parse_ref(link)?;
        let caller = self.get_run(run_id).map_err(|e| e.to_string())?.project_id;
        let (project, entries) = match &target {
            Target::Execution { run, exec, .. } => {
                let r = self.get_run(run).map_err(|_| format!("run `{run}` not found"))?;
                let exec = exec.clone().ok_or("the link needs `exec=<execution>` (an excerpt is of one execution's log)")?;
                // The link carries an encoded `#`.
                let exec = exec.replace("%23", "#").replace("%2F", "/");
                if !r.executions.contains_key(&exec) {
                    return Err(format!("execution `{exec}` not found in run `{run}`"));
                }
                (r.project_id.clone(), Source::Log(run.clone(), exec))
            }
            Target::ProjectChat { project, .. } => {
                if !self.inner.projects.exists(project) {
                    return Err(format!("project `{project}` not found"));
                }
                (Some(project.clone()), Source::Chat(self.inner.projects.chat_log_path(project)))
            }
            Target::Overseer { .. } => (None, Source::Chat(self.inner.config.data_dir.join("overseer").join("overseer.jsonl"))),
        };
        if !allow_all && project != caller {
            return Err("this link is outside the project of this analysis run".into());
        }
        {
            let mut n = self.inner.excerpts.lock().unwrap();
            let c = n.entry(run_id.to_string()).or_default();
            if *c >= excerpt::MAX_PER_RUN {
                return Err(format!("at most {} excerpts per run", excerpt::MAX_PER_RUN));
            }
            *c += 1;
        }
        let entries = match entries {
            Source::Log(run, exec) => self.inner.store.read_log(&run, &exec),
            Source::Chat(path) => excerpt::read_entries(&path),
        };
        let msg = match target {
            Target::Execution { msg, .. } | Target::ProjectChat { msg, .. } | Target::Overseer { msg } => msg,
        };
        let text = excerpt::render(&entries, msg, &crate::knowledge::guard::redact);
        Ok(json!({"ref": link, "excerpt": text}))
    }

    /// The current definition of something a proposal would change: a role, a pipeline, a setting.
    pub fn improvement_definition(&self, project: &str, kind: &str, name: &str) -> Result<Value, String> {
        let p = self.inner.projects.get(project).ok_or_else(|| format!("project `{project}` not found"))?;
        match kind {
            "role" => {
                let w = p.workers.get(name).ok_or_else(|| format!("role `{name}` not found"))?;
                let r = crate::worker_types::resolve(w, &p);
                Ok(json!({"role": w.name, "type": w.worker_type, "extras": w.role, "model": w.model, "effort": w.effort, "resolved_model": r.model, "resolved_effort": r.effort, "resolved_instructions": r.role}))
            }
            "pipeline" => {
                let d = self.project_library(project).pipeline(name).ok_or_else(|| format!("pipeline `{name}` not found"))?;
                let own = self.inner.projects.pipelines_dir(project);
                let project_copy = ["yaml", "yml", "json"].iter().any(|e| own.join(format!("{name}.{e}")).is_file());
                Ok(json!({"name": d.name, "yaml": d.yaml, "project_copy": project_copy}))
            }
            "worker_context" => Ok(json!({"worker_context": p.worker_context})),
            "prime" => Ok(json!({"model": p.prime.model, "effort": p.prime.effort})),
            "models" => Ok(json!({"models": p.models})),
            "knowledge" => Ok(json!({"knowledge": p.knowledge})),
            other => Err(format!("unknown kind `{other}` (role, pipeline, worker_context, prime, models or knowledge)")),
        }
    }

    /// Record a measurement on an applied proposal (A7).
    pub fn set_proposal_measurement(&self, scope: &str, report: &str, proposal: &str, summary: Value) -> Result<(), String> {
        self.improvements()
            .update(scope, report, |r| {
                let p = r.proposals.iter_mut().find(|p| p.id == proposal).ok_or_else(|| anyhow!("proposal not found"))?;
                p.measurement = Some(Measurement { measured_at: Utc::now(), summary });
                Ok(())
            })
            .map(|_| ())
            .map_err(|e| format!("{e:#}"))
    }
}

enum Source {
    Log(String, String),
    Chat(PathBuf),
}

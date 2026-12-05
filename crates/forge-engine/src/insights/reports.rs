//! Improvement reports and their proposals (docs/design/self-improvement.md section 5.2): the data
//! model and its store under `projects/<id>/improvements/` (scope `all`: `<data>/improvements/`).
//!
//! The store only keeps and transitions records. Checking a proposal against the current state and
//! applying it is [`super::apply`]; asking the user and the events are the engine's.

use super::findings::Savings;
use crate::projects::ProjectStore;
use crate::types::models::SelectionMode;
use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// The newest this many reports are kept per scope.
pub const KEEP_REPORTS: usize = 20;
/// The scope name of reports over every project (the overseer's).
pub const SCOPE_ALL: &str = "all";

/// A setting a proposal may change (an allowlist: nothing else can be reached this way).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingField {
    KnowledgeK,
    KnowledgeAutoRecall,
    ModelsSelection,
    ModelsAllowed,
}

/// What a proposal changes. Role names are the project's roles (`Worker` in the code).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Change {
    /// A typed role's extra instructions (replaced as a whole).
    RoleExtras { #[serde(alias = "worker")] role: String, extras: String },
    /// A role's own model and effort (`null` = inherit).
    RoleModel { #[serde(alias = "worker")] role: String, model: Option<String>, effort: Option<String> },
    /// The project's default model/effort for a built-in type.
    TypeDefault { #[serde(rename = "type", alias = "worker_type")] type_id: String, model: Option<String>, effort: Option<String> },
    /// Prime's model and effort.
    PrimeModel { model: Option<String>, effort: Option<String> },
    /// The project's `worker_context` text.
    WorkerContext { text: String },
    /// The full new text of a pipeline (validated against the project).
    Pipeline { name: String, yaml: String },
    Setting { field: SettingField, value: Value },
    /// Not applicable automatically (e.g. split a role).
    Advice { text: String },
}

impl Change {
    /// What it changes, for the superseding check and for the log: two proposals with the same key
    /// compete.
    pub fn target_key(&self) -> String {
        match self {
            Change::RoleExtras { role, .. } => format!("role_extras:{role}"),
            Change::RoleModel { role, .. } => format!("role_model:{role}"),
            Change::TypeDefault { type_id, .. } => format!("type_default:{type_id}"),
            Change::PrimeModel { .. } => "prime_model".into(),
            Change::WorkerContext { .. } => "worker_context".into(),
            Change::Pipeline { name, .. } => format!("pipeline:{name}"),
            Change::Setting { field, .. } => format!("setting:{}", serde_json::to_value(field).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default()),
            Change::Advice { .. } => String::new(),
        }
    }

    /// Advice is the one kind that is never applied.
    pub fn is_advice(&self) -> bool {
        matches!(self, Change::Advice { .. })
    }
}

/// The target's value at some moment: at submit (the stale check), and what an apply wrote.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Captured {
    None,
    RoleExtras { extras: String },
    Model { model: Option<String>, effort: Option<String> },
    Text { text: Option<String> },
    /// The project's own pipeline text; `text: None` = the project has no copy (`built_in`: a shipped
    /// pipeline of that name applies).
    Pipeline { text: Option<String>, built_in: bool },
    Setting { value: Value },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    Proposed,
    Approved,
    Rejected,
    Applied,
    ApplyFailed,
    Reverted,
    Superseded,
}

/// Which metric should move where when the proposal is applied (measured by A7).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Expected {
    /// The subject filter, e.g. `demo/coder` or `dev-loop/code`.
    pub subject: String,
    /// A field of the usage report's metrics, e.g. `cost_usd`, `retries`, `wall_ms`.
    pub metric: String,
    /// `down` or `up`.
    pub direction: String,
    /// Free text or a number as text: how much, e.g. "-20%".
    pub estimate: String,
}

/// A before/after measurement of an applied proposal (filled in by A7).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Measurement {
    pub measured_at: DateTime<Utc>,
    pub summary: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    /// `P1`, `P2`, ... within the report.
    pub id: String,
    /// The rank of the finding it addresses.
    pub finding: u32,
    /// The project it changes (the report's own project, or any project of an `all` report).
    pub project: String,
    pub title: String,
    pub rationale: String,
    pub change: Change,
    pub risk: String,
    #[serde(default)]
    pub expected: Expected,
    pub status: ProposalStatus,
    /// The target's value at submit.
    pub captured: Captured,
    /// The value an apply replaced (for revert). `None` for a pipeline: the project had no copy, so
    /// a revert deletes the one the apply created. Always set for the other kinds once applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Captured>,
    /// What an apply wrote (a revert is refused when the target no longer holds it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written: Option<Captured>,
    /// Applying creates a project copy of a built-in pipeline that shadows the shipped one from then on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub creates_project_copy: bool,
    /// Why an apply or revert failed (`stale: ...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement: Option<Measurement>,
}

/// A finding as the analysis reports it, ranked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportFinding {
    pub rank: u32,
    pub title: String,
    pub kind: String,
    #[serde(default)]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub metrics: Value,
    #[serde(default)]
    pub savings: Option<Savings>,
    #[serde(default)]
    pub confidence: f32,
    #[serde(default)]
    pub explanation: String,
}

/// The question that asks the user about the report's proposals.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuestionRef {
    /// The scope the question is stored under (`question.scope()`).
    pub scope: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImprovementReport {
    pub id: String,
    /// A project id, or `all`.
    pub scope: String,
    pub window: (DateTime<Utc>, DateTime<Utc>),
    pub run_id: String,
    pub created_at: DateTime<Utc>,
    /// What the analysis itself cost.
    pub cost_usd: f64,
    /// Totals: spend, turns, top costs.
    #[serde(default)]
    pub headline: Value,
    pub findings: Vec<ReportFinding>,
    pub proposals: Vec<Proposal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<QuestionRef>,
}

/// One line of `index.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportSummary {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub findings: usize,
    pub proposals: usize,
    /// Proposals still waiting for a decision.
    pub open: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<QuestionRef>,
}

impl ReportSummary {
    fn of(r: &ImprovementReport) -> ReportSummary {
        ReportSummary {
            id: r.id.clone(),
            created_at: r.created_at,
            findings: r.findings.len(),
            proposals: r.proposals.len(),
            open: r.proposals.iter().filter(|p| p.status == ProposalStatus::Proposed).count(),
            question: r.question.clone(),
        }
    }
}

/// Is `s` usable as a file-name part (a report id)?
fn clean_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub struct ReportStore {
    data_dir: PathBuf,
    projects: Arc<ProjectStore>,
    /// Serialises every read-modify-write: a claim (`update`) sees and changes one state at a time.
    lock: Mutex<()>,
}

impl ReportStore {
    pub fn new(projects: Arc<ProjectStore>, data_dir: impl Into<PathBuf>) -> ReportStore {
        ReportStore { data_dir: data_dir.into(), projects, lock: Mutex::new(()) }
    }

    fn dir(&self, scope: &str) -> Result<PathBuf> {
        if scope == SCOPE_ALL {
            return Ok(self.data_dir.join("improvements"));
        }
        if !crate::projects::valid_name(scope) {
            bail!("`{scope}` is not a project id");
        }
        Ok(self.projects.dir(scope).join("improvements"))
    }

    fn read_index(&self, dir: &std::path::Path) -> Vec<ReportSummary> {
        std::fs::read_to_string(dir.join("index.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    fn write_report(&self, dir: &std::path::Path, r: &ImprovementReport) -> Result<()> {
        std::fs::create_dir_all(dir)?;
        crate::util::fsx::write_atomic(&dir.join(format!("{}.json", r.id)), &serde_json::to_vec_pretty(r)?)?;
        let mut index = self.read_index(dir);
        let s = ReportSummary::of(r);
        match index.iter_mut().find(|x| x.id == r.id) {
            Some(x) => *x = s,
            None => index.push(s),
        }
        index.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        for old in index.drain(KEEP_REPORTS.min(index.len())..) {
            let _ = std::fs::remove_file(dir.join(format!("{}.json", old.id)));
        }
        crate::util::fsx::write_atomic(&dir.join("index.json"), &serde_json::to_vec_pretty(&index)?)?;
        Ok(())
    }

    /// Store a new report (and drop the oldest ones beyond [`KEEP_REPORTS`]).
    pub fn save_new(&self, r: &ImprovementReport) -> Result<()> {
        anyhow::ensure!(clean_id(&r.id), "bad report id");
        let _g = self.lock.lock().unwrap();
        self.write_report(&self.dir(&r.scope)?, r)
    }

    pub fn get(&self, scope: &str, id: &str) -> Option<ImprovementReport> {
        if !clean_id(id) {
            return None;
        }
        let _g = self.lock.lock().unwrap();
        self.read(scope, id)
    }

    fn read(&self, scope: &str, id: &str) -> Option<ImprovementReport> {
        let text = std::fs::read_to_string(self.dir(scope).ok()?.join(format!("{id}.json"))).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// The reports of a scope, newest first.
    pub fn list(&self, scope: &str) -> Vec<ReportSummary> {
        let _g = self.lock.lock().unwrap();
        self.dir(scope).map(|d| self.read_index(&d)).unwrap_or_default()
    }

    /// Change a report under the store's lock and save it. `f` sees the stored state, so of two callers
    /// racing for the same transition only the first finds the old status.
    pub fn update<R>(&self, scope: &str, id: &str, f: impl FnOnce(&mut ImprovementReport) -> Result<R>) -> Result<(ImprovementReport, R)> {
        anyhow::ensure!(clean_id(id), "bad report id");
        let _g = self.lock.lock().unwrap();
        let dir = self.dir(scope)?;
        let mut r = self.read(scope, id).ok_or_else(|| anyhow!("report `{id}` not found"))?;
        let out = f(&mut r)?;
        self.write_report(&dir, &r).context("saving the report")?;
        Ok((r, out))
    }

    /// Claim a proposal: move it from `from` to `to`; an error when it isn't in `from` (someone else
    /// decided first).
    pub fn claim(&self, scope: &str, id: &str, proposal: &str, from: ProposalStatus, to: ProposalStatus, by: &str) -> Result<Proposal> {
        let (_, p) = self.update(scope, id, |r| {
            let p = r.proposals.iter_mut().find(|p| p.id == proposal).ok_or_else(|| anyhow!("proposal `{proposal}` not found"))?;
            if p.status != from {
                bail!("proposal {proposal} is already {:?}", p.status);
            }
            p.status = to;
            p.decided_by = Some(by.to_string());
            p.decided_at = Some(Utc::now());
            Ok(p.clone())
        })?;
        Ok(p)
    }

    /// The report the question belongs to, by the question's scope and id.
    pub fn find_by_question(&self, question_scope: &str, qid: &str) -> Option<(String, String)> {
        let scope = if question_scope.starts_with("run:") { SCOPE_ALL } else { question_scope };
        self.list(scope).into_iter().find(|s| s.question.as_ref().is_some_and(|q| q.scope == question_scope && q.id == qid)).map(|s| (scope.to_string(), s.id))
    }
}

/// A setting value that must not be misread later: `models.selection` as text.
pub fn selection_name(m: SelectionMode) -> &'static str {
    match m {
        SelectionMode::Off => "off",
        SelectionMode::Advise => "advise",
        SelectionMode::Auto => "auto",
    }
}

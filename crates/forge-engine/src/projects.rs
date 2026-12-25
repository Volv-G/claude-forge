//! Projects: a workspace run by a Prime agent, with permanent workers, its own
//! pipelines, its runs and a chat.
//!
//! Layout under `<data-dir>/projects/<id>/`: `project.json`, `pipelines/*.yaml`,
//! `chat.jsonl` (see [`crate::chat`]) and `mcp.json` (Prime's MCP config).

use crate::error::ProjectError;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

/// A permanent agent of a project: its session is resumed every time a node
/// with `agent.worker: <name>` runs, so it remembers earlier work.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Worker {
    pub name: String,
    /// Appended system prompt describing the worker's job.
    #[serde(default)]
    pub role: String,
    /// Role marker: `investigator` is the only kind of worker that writes the knowledge base.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Built-in type this worker is linked to (see worker_types.rs); `None` = custom worker.
    /// For a typed worker `role` holds only extra instructions and the other fields are
    /// overrides on top of the template.
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub worker_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Effort level (`--effort`); a typed worker inherits it from the project default and the type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    #[serde(default)]
    pub disallowed_tools: Vec<String>,
    /// One session ("memory") per place the worker works, keyed by worktree id
    /// (`<worker>/<name>`) or `""` for the main workspace.
    #[serde(default)]
    pub instances: IndexMap<String, WorkerInstance>,
    pub created_at: DateTime<Utc>,
    /// Runtime only: currently running in some node (any instance).
    #[serde(default, skip_deserializing)]
    pub busy: bool,
    // Pre-worktree project.json files stored the session on the worker itself;
    // read here and moved into instance `""` when the project is loaded.
    #[serde(default, rename = "session_id", skip_serializing)]
    legacy_session_id: Option<String>,
    #[serde(default, rename = "cwd", skip_serializing)]
    legacy_cwd: Option<String>,
    #[serde(default, rename = "last_used_at", skip_serializing)]
    legacy_last_used_at: Option<DateTime<Utc>>,
}

/// A worker's session in one directory (Claude Code sessions are per directory).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkerInstance {
    /// Claude Code session to resume; `None` until it first ran there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// The session's cumulative cost as last reported by Claude Code (restored on resume);
    /// a turn's cost is the delta against it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub session_cost_usd: f64,
    /// Working directory, fixed on first use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<DateTime<Utc>>,
    /// Short tags saying what this instance is dedicated to (see [normalize_labels]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// Runtime only: running in some node right now.
    #[serde(default, skip_deserializing)]
    pub busy: bool,
    /// Messages for the worker (e.g. human answers to its questions) that arrived
    /// while it was not running; delivered at the start of its next use.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_messages: Vec<String>,
    /// How the worker's latest turn in this directory ended (see docs/turns.md).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn: Option<crate::types::turn::TurnStatus>,
}

impl Worker {
    pub(crate) fn blank(name: &str) -> Worker {
        Worker {
            name: name.to_string(),
            role: String::new(),
            kind: None,
            worker_type: None,
            model: None,
            effort: None,
            permission_mode: None,
            allowed_tools: vec![],
            disallowed_tools: vec![],
            instances: IndexMap::new(),
            created_at: Utc::now(),
            busy: false,
            legacy_session_id: None,
            legacy_cwd: None,
            legacy_last_used_at: None,
        }
    }

    /// Does any instance have a session to resume?
    pub fn has_memory(&self) -> bool {
        self.instances.values().any(|i| i.session_id.is_some())
    }

    pub fn last_used_at(&self) -> Option<DateTime<Utc>> {
        self.instances.values().filter_map(|i| i.last_used_at).max()
    }

    fn migrate(&mut self) -> bool {
        let (sid, cwd, last) = (self.legacy_session_id.take(), self.legacy_cwd.take(), self.legacy_last_used_at.take());
        if sid.is_none() && cwd.is_none() && last.is_none() {
            return false;
        }
        let i = self.instances.entry(String::new()).or_default();
        i.session_id = i.session_id.take().or(sid);
        i.cwd = i.cwd.take().or(cwd);
        i.last_used_at = i.last_used_at.or(last);
        true
    }
}

/// One entry of `worktree_seed`: copy folder `from` into `to` when a worktree is created. `to` is a path
/// template over `{{ worktree.id|name|worker|slug|path }}`; empty: the `CARGO_TARGET_DIR` template of `worktree_env`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct WorktreeSeed {
    pub from: String,
    #[serde(default)]
    pub to: String,
}

/// A git worktree owned by a worker: `<data>/projects/<project>/worktrees/<worker>/<name>`,
/// on branch `<worker>/<name>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Worktree {
    pub worker: String,
    pub name: String,
    pub branch: String,
    /// Branch it was created from and merges back into.
    pub base: String,
    pub path: String,
    pub created_at: DateTime<Utc>,
}

impl Worktree {
    pub fn id(&self) -> String {
        format!("{}/{}", self.worker, self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrimeInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// An imported Claude Code session Prime's next conversation forks from
    /// (`--resume <id> --fork-session`); cleared once Prime has its own session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_from: Option<String>,
    /// The session this conversation was forked from (informational).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumed_from: Option<String>,
    /// May Prime edit files and run commands in the workspace itself (default
    /// true); false = read-only.
    #[serde(default = "default_can_edit")]
    pub can_edit: bool,
    /// The session's cumulative cost as last reported by Claude Code (see [WorkerInstance]).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub session_cost_usd: f64,
    /// How Prime's latest turn ended (see docs/turns.md).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn: Option<crate::types::turn::TurnStatus>,
    /// A turn paused by a Claude usage limit (docs/design/usage-limits.md section 7.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_turn: Option<crate::types::usage_limit::HeldTurn>,
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

fn default_can_edit() -> bool {
    true
}

impl Default for PrimeInfo {
    fn default() -> Self {
        PrimeInfo { session_id: None, model: None, effort: None, fork_from: None, resumed_from: None, can_edit: true, session_cost_usd: 0.0, last_turn: None, held_turn: None }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub workspace: String,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    #[serde(default)]
    pub prime: PrimeInfo,
    #[serde(default)]
    pub workers: IndexMap<String, Worker>,
    /// Archived projects are read-only: no chat, no new runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<DateTime<Utc>>,
    /// Paused: no new Prime turns and no new runs (messages queue). See docs/overseer.md.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_at: Option<DateTime<Utc>>,
    /// What the project is focused on / waiting for (set by Prime, at most [MAX_STATUS_CHARS]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Git worktrees by id (`<worker>/<name>`).
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub worktrees: IndexMap<String, Worktree>,
    /// Branches Forge created for worktrees: only these are ever deleted as leftovers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created_branches: Vec<String>,
    /// Extra env vars for runs in a worktree; values are templates over
    /// `{{ worktree.id|name|worker|slug|path }}`.
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub worktree_env: IndexMap<String, String>,
    /// Folders (path templates over `{{ worktree.id|name|worker|slug|path }}`) deleted when a
    /// worktree is merged/removed. `None`: the `CARGO_TARGET_DIR` template of `worktree_env`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_cleanup: Option<Vec<String>>,
    /// Build folders of NEW worktrees seeded from a template folder (see [crate::worktree_seed]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub worktree_seed: Vec<WorktreeSeed>,
    /// Absolute folders file pins may point into besides the workspace, the attachments folder and
    /// the folders of active access grants (see [crate::pin_files]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pin_roots: Vec<String>,
    /// Root for NEW worktrees (`<worktrees_dir>/<project>/<worker>/<name>`); `None`: under the
    /// data dir. Existing worktrees keep the path recorded in `worktrees`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktrees_dir: Option<String>,
    /// Cleanup folders of removed worktrees that could not be deleted yet (retried by housekeeping).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cleanup_pending: Vec<crate::types::cleanup::PendingCleanup>,
    /// Committer identity for commits Forge makes (rebases in merge_worktree).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_identity: Option<GitIdentity>,
    /// Knowledge base settings (auto-recall).
    #[serde(default)]
    pub knowledge: crate::types::knowledge::KnowledgeConfig,
    /// Deployment/operational rules added to every worker's prompt (max [MAX_WORKER_CONTEXT_CHARS]).
    /// Readable by every user of this Forge and part of the run logs: never put keys, tokens
    /// or passwords here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_context: Option<String>,
    /// Human review policy of the project's runs (docs/design/human-review.md section 7); unset = `never`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human_review: Option<crate::types::review::ReviewPolicy>,
    /// Model settings: per-type defaults and the optimizer's mode (docs/design/self-improvement.md).
    #[serde(default, skip_serializing_if = "crate::types::models::ModelSettings::is_default")]
    pub models: crate::types::models::ModelSettings,
    /// Shared pipeline library settings: pinned shared versions (docs/design/pipeline-library.md 2.4).
    #[serde(default, skip_serializing_if = "LibrarySettings::is_default")]
    pub library: LibrarySettings,
    /// Build/test/lint/format/typecheck commands, env and wrapper that built-in pipelines read
    /// as defaults (`FORGE_CMD_*`; docs/design/pipeline-library.md section 3). Readable by every
    /// user and in run logs: never put secrets here.
    #[serde(default, skip_serializing_if = "crate::toolchain::Toolchain::is_default")]
    pub toolchain: crate::toolchain::Toolchain,
    /// File attachment limits and type lists (docs/design/file-attachments.md).
    #[serde(default, skip_serializing_if = "crate::types::attachments::AttachmentSettings::is_default")]
    pub attachments: crate::types::attachments::AttachmentSettings,
    /// How to start a throwaway instance of the project's app (docs/screenshots.md, part B).
    #[serde(default, skip_serializing_if = "crate::app_setting::AppSetting::is_default")]
    pub app: crate::app_setting::AppSetting,
}

/// A project's view of the shared pipeline scope.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LibrarySettings {
    /// Shared name -> pinned version. Unpinned names follow their latest version.
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub pins: IndexMap<String, u32>,
}

impl LibrarySettings {
    pub fn is_default(&self) -> bool {
        self.pins.is_empty()
    }
}

/// Apply a `library` patch `{pins?: {<name>: <version> | null}}`: pins are merged, `null` removes
/// one (back to following latest). Checks the shape only; whether the versions exist is the
/// engine's check ([`crate::Engine::patch_project`]).
pub fn apply_library_patch(cur: &LibrarySettings, v: &serde_json::Value) -> std::result::Result<LibrarySettings, String> {
    let o = v.as_object().ok_or("library must be an object {pins?}")?;
    if let Some(k) = o.keys().find(|k| k.as_str() != "pins") {
        return Err(format!("library: unknown field `{k}`"));
    }
    let mut out = cur.clone();
    if let Some(p) = o.get("pins") {
        let p = p.as_object().ok_or("library.pins must be an object {<name>: <version> | null}")?;
        for (name, v) in p {
            if !valid_name(name) {
                return Err(format!("library.pins: invalid name `{name}`"));
            }
            if v.is_null() {
                out.pins.shift_remove(name);
                continue;
            }
            let n = v.as_u64().filter(|n| *n >= 1 && *n <= u32::MAX as u64).ok_or_else(|| format!("library.pins.{name} must be a version number (1 or more) or null"))?;
            out.pins.insert(name.clone(), n as u32);
        }
    }
    Ok(out)
}

pub const MAX_WORKER_CONTEXT_CHARS: usize = 4000;

/// Validate a `worker_context` value: trimmed; empty = clear (`None`).
pub fn normalize_worker_context(v: &str) -> std::result::Result<Option<String>, String> {
    let v = v.trim();
    if v.chars().count() > MAX_WORKER_CONTEXT_CHARS {
        return Err(format!("worker_context is too long (max {MAX_WORKER_CONTEXT_CHARS} characters)"));
    }
    Ok(if v.is_empty() { None } else { Some(v.to_string()) })
}

/// Is `kind` a worker kind Forge knows (`None`/empty = a plain worker)?
pub fn normalize_kind(kind: Option<&str>) -> std::result::Result<Option<String>, String> {
    match kind.map(str::trim).filter(|k| !k.is_empty()) {
        None => Ok(None),
        Some(crate::types::knowledge::KIND_INVESTIGATOR) => Ok(Some(crate::types::knowledge::KIND_INVESTIGATOR.to_string())),
        Some(crate::types::knowledge::KIND_OPTIMIZER) => Ok(Some(crate::types::knowledge::KIND_OPTIMIZER.to_string())),
        Some(other) => Err(format!("unknown role kind `{other}` (the kinds are `investigator` and `optimizer`; omit it for a plain role)")),
    }
}

/// `Some(id)` of a known built-in type (error for an unknown one); `None`/empty = no type.
fn check_type(t: Option<&str>) -> Result<Option<String>> {
    match t.map(str::trim).filter(|t| !t.is_empty()) {
        None => Ok(None),
        Some(id) if crate::worker_types::worker_type(id).is_some() => Ok(Some(id.to_string())),
        Some(id) => Err(anyhow::anyhow!(crate::worker_types::unknown_type_error(id))),
    }
}

/// The `kind` a worker gets when its definition is written (the table in docs/design/builtin-workers.md 3.3).
fn resolve_kind(given: Option<&str>, new_type: Option<&str>, current: Option<&str>, detach: bool) -> Result<Option<String>> {
    if let Some(k) = given {
        return normalize_kind(Some(k)).map_err(anyhow::Error::msg);
    }
    Ok(match new_type.and_then(crate::worker_types::worker_type) {
        Some(t) => t.kind.map(str::to_string),
        None if detach => current.map(str::to_string),
        None => None,
    })
}

/// What a project patch (REST `PATCH /api/projects/{id}`, Prime's and the overseer's tools) may
/// change; `None` leaves a field alone.
#[derive(Debug, Clone, Default)]
pub struct ProjectPatch {
    pub name: Option<String>,
    pub description: Option<String>,
    /// Model for Prime; empty = default.
    pub prime_model: Option<String>,
    /// Effort for Prime; empty = default.
    pub prime_effort: Option<String>,
    pub prime_can_edit: Option<bool>,
    /// Archive or restore.
    pub archived: Option<bool>,
    /// Replaces the whole map.
    pub worktree_env: Option<IndexMap<String, String>>,
    /// Replaces the list (`[]` turns the default off).
    pub worktree_cleanup: Option<Vec<String>>,
    /// Replaces the list (`[]` turns seeding off).
    pub worktree_seed: Option<Vec<WorktreeSeed>>,
    /// Replaces the list (`[]` clears it); validated by the engine.
    pub pin_roots: Option<Vec<String>>,
    /// Absolute folder for new worktrees; empty clears it.
    pub worktrees_dir: Option<String>,
    /// `{name, email}`; `{}` clears it.
    pub git_identity: Option<serde_json::Value>,
    /// `{auto_recall?, k?}`.
    pub knowledge: Option<serde_json::Value>,
    pub worker_context: Option<String>,
    /// Human review policy (`always`, `until_waived`, `never`); empty or `inherit` clears it.
    pub human_review: Option<String>,
    /// `{type_defaults?: {<type>: {model?, effort?} | null}, selection?, allowed?}`: `type_defaults` entries
    /// are merged (`null` or `{}` removes one), `allowed` replaces the list.
    pub models: Option<serde_json::Value>,
    /// `{pins?: {<name>: <version> | null}}`: pins are merged, `null` removes one.
    pub library: Option<serde_json::Value>,
    /// `{commands?: {<key>: string | null}, env?, test_wrapper?}`: see [`crate::toolchain::apply_patch`].
    pub toolchain: Option<serde_json::Value>,
    /// File attachment limits and type lists: only the given fields change (docs/design/file-attachments.md).
    pub attachments: Option<crate::types::attachments::AttachmentSettingsPatch>,
    /// `{start?, ready_path?, env?, seed?, cwd?, …}`: see [`crate::app_setting::apply_patch`].
    pub app: Option<serde_json::Value>,
}

/// Apply a `models` patch (see [ProjectPatch::models]) to `cur`, validating everything.
pub fn apply_models_patch(cur: &crate::types::models::ModelSettings, v: &serde_json::Value) -> std::result::Result<crate::types::models::ModelSettings, String> {
    use crate::types::models::*;
    let o = v.as_object().ok_or("models must be an object {type_defaults?, selection?, allowed?}")?;
    if let Some(k) = o.keys().find(|k| !["type_defaults", "selection", "allowed"].contains(&k.as_str())) {
        return Err(format!("models: unknown field `{k}`"));
    }
    let mut out = cur.clone();
    if let Some(td) = o.get("type_defaults") {
        let td = td.as_object().ok_or("models.type_defaults must be an object {<type>: {model?, effort?}}")?;
        for (ty, c) in td {
            if crate::worker_types::worker_type(ty).is_none() {
                return Err(crate::worker_types::unknown_type_error(ty));
            }
            if c.is_null() {
                out.type_defaults.shift_remove(ty);
                continue;
            }
            let c = c.as_object().ok_or_else(|| format!("models.type_defaults.{ty} must be an object {{model?, effort?}}"))?;
            if let Some(k) = c.keys().find(|k| *k != "model" && *k != "effort" && *k != "min") {
                return Err(format!("models.type_defaults.{ty}: unknown field `{k}`"));
            }
            let field = |name: &str| -> std::result::Result<Option<&str>, String> {
                match c.get(name) {
                    None | Some(serde_json::Value::Null) => Ok(None),
                    Some(serde_json::Value::String(s)) => Ok(Some(s.as_str())),
                    Some(_) => Err(format!("models.type_defaults.{ty}.{name} must be a string")),
                }
            };
            let model = match field("model")? {
                // `auto` stays off for the investigator: knowledge writing runs on a fixed model (design 7.1).
                Some(m) => normalize_model(m, crate::types::models::auto_allowed_for(Some(ty), None)).map_err(|e| format!("models.type_defaults.{ty}: {e}"))?,
                None => None,
            };
            let effort = match field("effort")? {
                Some(e) => normalize_effort(e).map_err(|e| format!("models.type_defaults.{ty}: {e}"))?,
                None => None,
            };
            let min = match field("min")? {
                Some(m) => normalize_model(m, false).map_err(|e| format!("models.type_defaults.{ty}.min: {e}"))?,
                None => None,
            };
            // The pair is checked against the effective model (the type's shipped one when none is set).
            let eff_model = model.clone().or_else(|| crate::worker_types::worker_type(ty).and_then(|t| t.model).map(str::to_string));
            check_pair(eff_model.as_deref(), effort.as_deref()).map_err(|e| format!("models.type_defaults.{ty}: {e}"))?;
            if model.is_none() && effort.is_none() && min.is_none() {
                out.type_defaults.shift_remove(ty);
            } else {
                out.type_defaults.insert(ty.clone(), ModelChoice { model, effort, min });
            }
        }
    }
    if let Some(s) = o.get("selection") {
        out.selection = SelectionMode::parse(s.as_str().ok_or("models.selection must be a string (off, advise, auto)")?)?;
    }
    if let Some(a) = o.get("allowed") {
        let arr = a.as_array().ok_or("models.allowed must be a list of models")?;
        let mut list = Vec::new();
        for m in arr {
            let m = m.as_str().ok_or("models.allowed must be a list of strings")?;
            let m = normalize_model(m, false).map_err(|e| format!("models.allowed: {e}"))?.ok_or("models.allowed: empty model")?;
            if !list.contains(&m) {
                list.push(m);
            }
        }
        if list.is_empty() {
            return Err("models.allowed must not be empty".into());
        }
        out.allowed = list;
    }
    Ok(out)
}

/// Parse `{auto_recall?: bool, k?: 1..=10}`.
pub fn knowledge_from_json(v: &serde_json::Value) -> std::result::Result<(Option<bool>, Option<usize>), String> {
    use serde_json::Value;
    let o = v.as_object().ok_or("knowledge must be an object {auto_recall?, k?}")?;
    if let Some(k) = o.keys().find(|k| *k != "auto_recall" && *k != "k") {
        return Err(format!("knowledge: unknown field `{k}`"));
    }
    let auto = match o.get("auto_recall") {
        None => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return Err("knowledge.auto_recall must be true or false".into()),
    };
    let k = match o.get("k") {
        None => None,
        Some(n) => match n.as_u64() {
            Some(n) if (1..=crate::knowledge::MAX_AUTO_K as u64).contains(&n) => Some(n as usize),
            _ => return Err(format!("knowledge.k must be an integer from 1 to {}", crate::knowledge::MAX_AUTO_K)),
        },
    };
    Ok((auto, k))
}

/// A git identity (`Name <email>`), passed per command, never written to a git config.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitIdentity {
    pub name: String,
    pub email: String,
}

impl GitIdentity {
    /// Validate and trim: non-empty, no newlines or angle brackets, email contains `@`.
    pub fn new(name: &str, email: &str) -> std::result::Result<GitIdentity, String> {
        let (name, email) = (name.trim(), email.trim());
        for (what, v) in [("name", name), ("email", email)] {
            if v.is_empty() {
                return Err(format!("git_identity.{what} can't be empty"));
            }
            if v.contains(['\n', '\r', '<', '>', '\0']) {
                return Err(format!("git_identity.{what} can't contain newlines or angle brackets"));
            }
        }
        if !email.contains('@') {
            return Err("git_identity.email must contain `@`".into());
        }
        Ok(GitIdentity { name: name.to_string(), email: email.to_string() })
    }

    /// From a JSON value: `{name, email}` sets, `{}` clears (`Ok(None)`).
    pub fn from_json(v: &serde_json::Value) -> std::result::Result<Option<GitIdentity>, String> {
        let o = v.as_object().ok_or("git_identity must be an object {name, email} ({} clears it)")?;
        if o.is_empty() {
            return Ok(None);
        }
        if let Some(k) = o.keys().find(|k| *k != "name" && *k != "email") {
            return Err(format!("git_identity: unknown field `{k}`"));
        }
        let get = |k: &str| match o.get(k) {
            Some(serde_json::Value::String(s)) => Ok(s.as_str()),
            None => Ok(""),
            Some(_) => Err(format!("git_identity.{k} must be a string")),
        };
        Self::new(get("name")?, get("email")?).map(Some)
    }
}

/// A worker definition to store (implicitly created by a node, or `define_worker`).
#[derive(Debug, Clone, Default)]
pub struct WorkerDefaults {
    /// Typed worker: extra instructions; custom worker: the whole role.
    pub role: String,
    /// `None` = not given (see [ProjectStore::define_worker]), `Some("")` = none, `Some("investigator")`.
    pub kind: Option<String>,
    /// `None` = not given (keep the current type), `Some("")` = detach, `Some(id)` = link to a built-in type.
    pub worker_type: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub allowed_tools: Vec<String>,
    pub disallowed_tools: Vec<String>,
}

pub const MAX_STATUS_CHARS: usize = 140;

/// Ids that can't be project ids (routes of their own).
pub const RESERVED_IDS: &[&str] = &["overseer"];

pub const MAX_LABELS: usize = 12;
pub const MAX_LABEL_CHARS: usize = 40;

/// Trim, drop empties, dedupe case-insensitively (the first spelling wins) and
/// validate: at most 12 labels of 1-40 characters without control characters.
pub fn normalize_labels(labels: &[String]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for l in labels {
        let l = l.trim();
        if l.is_empty() {
            continue;
        }
        anyhow::ensure!(!l.chars().any(char::is_control), "labels can't contain control characters");
        anyhow::ensure!(l.chars().count() <= MAX_LABEL_CHARS, "label '{l}' is longer than {MAX_LABEL_CHARS} characters");
        if !out.iter().any(|o| o.to_lowercase() == l.to_lowercase()) {
            out.push(l.to_string());
        }
    }
    anyhow::ensure!(out.len() <= MAX_LABELS, "at most {MAX_LABELS} labels per worker");
    Ok(out)
}

pub struct ProjectStore {
    root: PathBuf,
    projects: RwLock<IndexMap<String, Project>>,
    worker_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    busy_workers: Mutex<HashSet<String>>,
    changes: tokio::sync::broadcast::Sender<ProjectChange>,
}

/// A project's stored state changed. `reason` is the one thing that changed, the first that
/// applies: `workers`, `worktrees`, `paused`, `status` or `settings` (a saved update), `pins`, or
/// `pipelines` (a pipeline file was saved or deleted).
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectChange {
    pub project: String,
    pub reason: &'static str,
}

/// Key of one worker instance (`worktree` is a worktree id or `""`).
fn worker_key(project: &str, worker: &str, worktree: &str) -> String {
    format!("{project}/{worker}/{worktree}")
}

/// Names usable as ids/file names: `[a-z0-9_-]`, 1..=64 chars, starting alphanumeric.
pub fn valid_name(s: &str) -> bool {
    crate::util::ids::valid_slug(s, 64, true)
}

fn slugify(name: &str) -> String {
    crate::util::ids::slugify(name, 48, "project")
}

fn write_project(dir: &Path, p: &Project) -> Result<()> {
    std::fs::create_dir_all(dir.join("pipelines"))?;
    crate::util::fsx::write_atomic_via(&dir.join("project.json"), &dir.join("project.json.tmp"), &serde_json::to_vec_pretty(p)?)?;
    Ok(())
}

impl ProjectStore {
    pub fn open(data_dir: &Path) -> Result<Self> {
        let root = data_dir.join("projects");
        std::fs::create_dir_all(&root).with_context(|| format!("creating {}", root.display()))?;
        let mut projects = Vec::new();
        for entry in std::fs::read_dir(&root)?.flatten() {
            let file = entry.path().join("project.json");
            if !file.is_file() {
                continue;
            }
            match std::fs::read_to_string(&file).map_err(anyhow::Error::from).and_then(|t| Ok(serde_json::from_str::<Project>(&t)?)) {
                Ok(mut p) => {
                    let mut migrated = false;
                    for w in p.workers.values_mut() {
                        migrated |= w.migrate();
                    }
                    if migrated {
                        if let Err(e) = write_project(&entry.path(), &p) {
                            tracing::warn!("migrating {}: {e:#}", file.display());
                        }
                    }
                    projects.push(p)
                }
                Err(e) => tracing::warn!("skipping {}: {e:#}", file.display()),
            }
        }
        projects.sort_by_key(|p| p.created_at);
        Ok(ProjectStore {
            root,
            projects: RwLock::new(projects.into_iter().map(|p| (p.id.clone(), p)).collect()),
            worker_locks: Mutex::new(HashMap::new()),
            busy_workers: Mutex::new(HashSet::new()),
            changes: tokio::sync::broadcast::channel(256).0,
        })
    }

    /// Notifications about changed projects (workers, pipelines, settings).
    pub fn subscribe_changes(&self) -> tokio::sync::broadcast::Receiver<ProjectChange> {
        self.changes.subscribe()
    }

    pub(crate) fn notify(&self, project: &str, reason: &'static str) {
        let _ = self.changes.send(ProjectChange { project: project.to_string(), reason });
    }

    pub fn dir(&self, id: &str) -> PathBuf {
        self.root.join(id)
    }
    pub fn pipelines_dir(&self, id: &str) -> PathBuf {
        self.dir(id).join("pipelines")
    }
    pub fn chat_log_path(&self, id: &str) -> PathBuf {
        self.dir(id).join("chat.jsonl")
    }

    fn with_runtime_state(&self, mut p: Project) -> Project {
        let busy = self.busy_workers.lock().unwrap();
        for w in p.workers.values_mut() {
            for (wt, i) in w.instances.iter_mut() {
                i.busy = busy.contains(&worker_key(&p.id, &w.name, wt));
            }
            let prefix = format!("{}/{}/", p.id, w.name);
            w.busy = busy.iter().any(|k| k.starts_with(&prefix));
        }
        p
    }

    pub fn list(&self) -> Vec<Project> {
        let all: Vec<Project> = self.projects.read().unwrap().values().cloned().collect();
        all.into_iter().map(|p| self.with_runtime_state(p)).collect()
    }

    pub fn get(&self, id: &str) -> Option<Project> {
        let p = self.projects.read().unwrap().get(id).cloned()?;
        Some(self.with_runtime_state(p))
    }

    fn save(&self, p: &Project) -> Result<()> {
        write_project(&self.dir(&p.id), p)
    }

    pub fn create(&self, name: &str, description: Option<String>, workspace: &Path, created_by: Option<String>) -> Result<Project> {
        let name = name.trim();
        anyhow::ensure!(!name.is_empty(), "project name is required");
        let mut projects = self.projects.write().unwrap();
        let base = slugify(name);
        let mut id = base.clone();
        let mut n = 2;
        while projects.contains_key(&id) || self.dir(&id).exists() || RESERVED_IDS.contains(&id.as_str()) {
            id = format!("{base}-{n}");
            n += 1;
        }
        let p = Project {
            id: id.clone(),
            name: name.to_string(),
            description: description.filter(|d| !d.trim().is_empty()),
            workspace: workspace.display().to_string(),
            created_at: Utc::now(),
            created_by,
            prime: PrimeInfo::default(),
            workers: IndexMap::new(),
            archived_at: None,
            paused_at: None,
            status: None,
            worktrees: IndexMap::new(),
            created_branches: Vec::new(),
            worktree_env: IndexMap::new(),
            worktree_cleanup: None,
            worktree_seed: Vec::new(),
            pin_roots: Vec::new(),
            worktrees_dir: None,
            cleanup_pending: Vec::new(),
            git_identity: None,
            knowledge: Default::default(),
            worker_context: None,
            human_review: None,
            models: Default::default(),
            library: Default::default(),
            toolchain: Default::default(),
            attachments: Default::default(),
            app: Default::default(),
        };
        self.save(&p)?;
        projects.insert(id, p.clone());
        Ok(p)
    }

    /// Does the project exist?
    pub fn exists(&self, id: &str) -> bool {
        self.projects.read().unwrap().contains_key(id)
    }

    /// Apply a patch: validate what only needs the project data (git identity, knowledge,
    /// worker context, the name) and change everything in one update. `worktrees_dir` is the
    /// already validated value (`Some(None)` clears it); the checks that need the engine (the
    /// worktree env, cleanup templates and folder, the archive guard) are
    /// [`crate::Engine::patch_project`]'s.
    pub fn apply_patch(&self, id: &str, patch: ProjectPatch, worktrees_dir: Option<Option<String>>) -> std::result::Result<Project, ProjectError> {
        let current = self.get(id).ok_or_else(|| ProjectError::NotFound(format!("project `{id}` not found")))?;
        let invalid = ProjectError::Invalid;
        let git_identity = match &patch.git_identity {
            Some(v) => Some(GitIdentity::from_json(v).map_err(invalid)?),
            None => None,
        };
        let knowledge = match &patch.knowledge {
            Some(v) => Some(knowledge_from_json(v).map_err(ProjectError::Invalid)?),
            None => None,
        };
        let worker_context = match &patch.worker_context {
            Some(c) => Some(normalize_worker_context(c).map_err(ProjectError::Invalid)?),
            None => None,
        };
        let models = match &patch.models {
            Some(v) => Some(apply_models_patch(&current.models, v).map_err(invalid)?),
            None => None,
        };
        let library = match &patch.library {
            Some(v) => Some(apply_library_patch(&current.library, v).map_err(invalid)?),
            None => None,
        };
        let toolchain = match &patch.toolchain {
            Some(v) => Some(crate::toolchain::apply_patch(&current.toolchain, v).map_err(invalid)?),
            None => None,
        };
        let attachments = match &patch.attachments {
            Some(a) => Some(current.attachments.patched(a).map_err(invalid)?),
            None => None,
        };
        let app = match &patch.app {
            Some(v) => Some(crate::app_setting::apply_patch(&current.app, v).map_err(invalid)?),
            None => None,
        };
        let prime_model = match &patch.prime_model {
            Some(m) => Some(crate::types::models::normalize_model(m, false).map_err(invalid)?),
            None => None,
        };
        let prime_effort = match &patch.prime_effort {
            Some(e) => Some(crate::types::models::normalize_effort(e).map_err(invalid)?),
            None => None,
        };
        let human_review = match &patch.human_review {
            Some(p) => Some(crate::types::review::ReviewPolicy::parse(p).map_err(invalid)?),
            None => None,
        };
        {
            let m = prime_model.clone().unwrap_or_else(|| current.prime.model.clone());
            let e = prime_effort.clone().unwrap_or_else(|| current.prime.effort.clone());
            crate::types::models::check_pair(m.as_deref(), e.as_deref()).map_err(invalid)?;
        }
        let edit_change = patch.prime_can_edit.filter(|e| *e != current.prime.can_edit);
        let archive_change = patch.archived.filter(|a| *a != current.archived_at.is_some());
        if patch.name.as_deref().is_some_and(|n| n.trim().is_empty()) {
            return Err(ProjectError::Invalid("name can't be empty".into()));
        }
        self.update(id, |proj| {
            if let Some(n) = patch.name {
                proj.name = n.trim().to_string();
            }
            if let Some(d) = patch.description {
                proj.description = Some(d).filter(|d| !d.trim().is_empty());
            }
            if let Some(m) = prime_model {
                proj.prime.model = m;
            }
            if let Some(e) = prime_effort {
                proj.prime.effort = e;
            }
            if let Some(m) = models {
                proj.models = m;
            }
            if let Some(l) = library {
                proj.library = l;
            }
            if let Some(t) = toolchain {
                proj.toolchain = t;
            }
            if let Some(a) = attachments {
                proj.attachments = a;
            }
            if let Some(a) = app {
                proj.app = a;
            }
            if let Some(e) = edit_change {
                proj.prime.can_edit = e;
            }
            if let Some(a) = archive_change {
                proj.archived_at = a.then(chrono::Utc::now);
            }
            if let Some(env) = patch.worktree_env {
                proj.worktree_env = env;
            }
            if let Some(list) = patch.worktree_cleanup {
                proj.worktree_cleanup = Some(list);
            }
            if let Some(list) = patch.worktree_seed {
                proj.worktree_seed = list;
            }
            if let Some(list) = patch.pin_roots {
                proj.pin_roots = list;
            }
            if let Some(d) = worktrees_dir {
                proj.worktrees_dir = d;
            }
            if let Some(g) = git_identity {
                proj.git_identity = g;
            }
            if let Some(c) = worker_context {
                proj.worker_context = c;
            }
            if let Some(p) = human_review {
                proj.human_review = p;
            }
            if let Some((a, k)) = knowledge {
                if let Some(a) = a {
                    proj.knowledge.auto_recall = a;
                }
                if let Some(k) = k {
                    proj.knowledge.k = k;
                }
            }
        })
        .map_err(|e| ProjectError::Invalid(format!("{e:#}")))
    }

    /// Apply `f` and persist. Returns the updated project.
    pub fn update(&self, id: &str, f: impl FnOnce(&mut Project)) -> Result<Project> {
        self.try_update(id, |p| {
            f(p);
            Ok(())
        })
        .map(|(p, ())| p)
    }

    /// Like [update], but `f` may refuse: on `Err` nothing is changed or saved. Checks done
    /// inside `f` are atomic with the change (the store's write lock is held, and workers
    /// can't become busy meanwhile, see [set_worker_busy]).
    pub fn try_update<R>(&self, id: &str, f: impl FnOnce(&mut Project) -> Result<R>) -> Result<(Project, R)> {
        let mut projects = self.projects.write().unwrap();
        let p = projects.get_mut(id).with_context(|| format!("project `{id}` not found"))?;
        let before = p.clone();
        let r = match f(p) {
            Ok(r) => r,
            Err(e) => {
                *p = before;
                return Err(e);
            }
        };
        let mut reason = None;
        if *p != before {
            if let Err(e) = self.save(p) {
                *p = before;
                return Err(e);
            }
            reason = Some(if p.workspace != before.workspace {
                "workspace"
            } else if p.workers != before.workers {
                "workers"
            } else if p.worktrees != before.worktrees {
                "worktrees"
            } else if p.paused_at.is_some() != before.paused_at.is_some() {
                "paused"
            } else if p.status != before.status {
                "status"
            } else {
                "settings"
            });
        }
        let p = p.clone();
        drop(projects);
        if let Some(why) = reason {
            self.notify(id, why);
        }
        Ok((self.with_runtime_state(p), r))
    }

    /// Set the status line (empty clears it). At most [MAX_STATUS_CHARS] characters.
    pub fn set_status(&self, id: &str, text: &str) -> Result<Project> {
        let text = text.trim();
        anyhow::ensure!(text.chars().count() <= MAX_STATUS_CHARS, "the status is longer than {MAX_STATUS_CHARS} characters");
        anyhow::ensure!(!text.contains(['\n', '\r']), "the status must be a single line");
        self.update(id, |p| p.status = Some(text.to_string()).filter(|t| !t.is_empty()))
    }

    /// Remove a project from the index; its directory is renamed (kept on disk).
    pub fn delete(&self, id: &str) -> Result<()> {
        let mut projects = self.projects.write().unwrap();
        anyhow::ensure!(projects.contains_key(id), "project `{id}` not found");
        // Attachments (possibly personal documents) are not kept in the `.deleted-…` folder.
        if let Err(e) = crate::attachments::purge_dir(&self.dir(id).join("attachments")) {
            tracing::warn!("project {id}: some attachments couldn't be removed: {e}");
        }
        let target = self.root.join(format!(".deleted-{id}-{}", Utc::now().format("%Y%m%d%H%M%S")));
        std::fs::rename(self.dir(id), &target).with_context(|| format!("moving project dir to {}", target.display()))?;
        projects.shift_remove(id);
        // The project's in-memory worker state goes with it.
        let prefix = format!("{id}/");
        self.worker_locks.lock().unwrap().retain(|k, _| !k.starts_with(&prefix));
        self.busy_workers.lock().unwrap().retain(|k| !k.starts_with(&prefix));
        Ok(())
    }

    pub fn save_pipeline(&self, id: &str, name: &str, text: &str) -> Result<PathBuf> {
        anyhow::ensure!(self.projects.read().unwrap().contains_key(id), "project `{id}` not found");
        anyhow::ensure!(valid_name(name), "pipeline name must be lowercase letters, digits, `-` or `_` (max 64)");
        let dir = self.pipelines_dir(id);
        std::fs::create_dir_all(&dir)?;
        // One file per name, whatever extension it had before.
        for ext in ["yml", "json"] {
            let _ = std::fs::remove_file(dir.join(format!("{name}.{ext}")));
        }
        let path = dir.join(format!("{name}.yaml"));
        std::fs::write(&path, text)?;
        self.notify(id, "pipelines");
        Ok(path)
    }

    pub fn delete_pipeline(&self, id: &str, name: &str) -> Result<bool> {
        anyhow::ensure!(valid_name(name), "invalid pipeline name");
        let dir = self.pipelines_dir(id);
        let mut removed = false;
        for ext in ["yaml", "yml", "json"] {
            removed |= std::fs::remove_file(dir.join(format!("{name}.{ext}"))).is_ok();
        }
        if removed {
            self.notify(id, "pipelines");
        }
        Ok(removed)
    }

    /// Get a worker, creating it from `defaults` if it doesn't exist yet. A typed new worker
    /// (`defaults.worker_type = Some(id)`) gets the template's `kind` unless `defaults.kind` is given.
    pub fn ensure_worker(&self, project: &str, name: &str, defaults: WorkerDefaults) -> Result<Worker> {
        anyhow::ensure!(valid_name(name), "role name must be lowercase letters, digits, `-` or `_`");
        let wtype = check_type(defaults.worker_type.as_deref())?;
        let kind = resolve_kind(defaults.kind.as_deref(), wtype.as_deref(), None, false)?;
        let p = self.update(project, |p| {
            p.workers.entry(name.to_string()).or_insert_with(|| Worker {
                role: defaults.role,
                kind,
                worker_type: wtype,
                model: defaults.model,
                effort: defaults.effort,
                permission_mode: defaults.permission_mode,
                allowed_tools: defaults.allowed_tools,
                disallowed_tools: defaults.disallowed_tools,
                ..Worker::blank(name)
            });
        })?;
        Ok(p.workers[name].clone())
    }

    /// Create or redefine a worker. Its memory (session) is kept.
    ///
    /// `type`: omitted keeps the current type, `""` detaches (custom worker), an id links.
    /// `kind` when omitted: a typed worker gets the template's kind, a detached worker keeps its
    /// current kind, a custom worker has none; when given (`""` = none) it always wins.
    pub fn define_worker(&self, project: &str, def: WorkerDefaults, name: &str) -> Result<Worker> {
        anyhow::ensure!(valid_name(name), "role name must be lowercase letters, digits, `-` or `_`");
        let wtype_given = check_type(def.worker_type.as_deref())?;
        let def = WorkerDefaults {
            model: crate::types::models::normalize_model(def.model.as_deref().unwrap_or(""), true).map_err(anyhow::Error::msg)?,
            effort: crate::types::models::normalize_effort(def.effort.as_deref().unwrap_or("")).map_err(anyhow::Error::msg)?,
            ..def
        };
        crate::types::models::check_pair(def.model.as_deref(), def.effort.as_deref()).map_err(anyhow::Error::msg)?;
        let detach = def.worker_type.as_deref() == Some("");
        let mut err = None;
        let p = self.update(project, |p| {
            let w = p.workers.entry(name.to_string()).or_insert_with(|| Worker::blank(name));
            let new_type = if detach { None } else { wtype_given.or_else(|| w.worker_type.clone()) };
            match resolve_kind(def.kind.as_deref(), new_type.as_deref(), w.kind.as_deref(), detach) {
                Ok(k) => w.kind = k,
                Err(e) => {
                    err = Some(e);
                    return;
                }
            }
            if def.model.as_deref() == Some(crate::types::models::AUTO_MODEL) && !crate::types::models::auto_allowed_for(new_type.as_deref(), w.kind.as_deref()) {
                err = Some(anyhow::anyhow!("model `auto` is not allowed for an investigator or an optimizer: knowledge writing and self-analysis stay on fixed models"));
                return;
            }
            w.worker_type = new_type;
            w.role = def.role;
            w.model = def.model;
            w.effort = def.effort;
            w.permission_mode = def.permission_mode;
            w.allowed_tools = def.allowed_tools;
            w.disallowed_tools = def.disallowed_tools;
        })?;
        err.map_or_else(|| Ok(p.workers[name].clone()), Err)
    }

    /// Replace the labels of one instance (`worktree` is a worktree id or `""` for the
    /// main workspace). Creates the instance entry if it has no session yet; errors if
    /// the labels are invalid or the worker/worktree is unknown. Returns the worker.
    pub fn set_instance_labels(&self, project: &str, name: &str, worktree: &str, labels: &[String]) -> Result<Worker> {
        let labels = normalize_labels(labels)?;
        let (p, ()) = self.try_update(project, |p| {
            anyhow::ensure!(worktree.is_empty() || p.worktrees.contains_key(worktree), "worktree `{worktree}` not found");
            let w = p.workers.get_mut(name).with_context(|| format!("role `{name}` not found"))?;
            if labels.is_empty() {
                // Don't leave an empty placeholder behind.
                if let Some(i) = w.instances.get_mut(worktree) {
                    i.labels.clear();
                    if *i == WorkerInstance::default() {
                        w.instances.shift_remove(worktree);
                    }
                }
            } else {
                w.instances.entry(worktree.to_string()).or_default().labels = labels;
            }
            Ok(())
        })?;
        Ok(p.workers[name].clone())
    }

    /// Adds an allow rule to a role's `allowed_tools` (merged, deduplicated). A role without its own list inherits its type's;
    /// that list is copied first so the rule extends it instead of replacing it. Broad rules are refused
    /// ([`crate::allow_rules::check_rule`]). Returns the role and whether the list changed.
    pub fn allow_tool(&self, project: &str, name: &str, rule: &str) -> Result<(Worker, bool)> {
        let rule = crate::allow_rules::check_rule(rule).map_err(anyhow::Error::msg)?;
        let (p, changed) = self.try_update(project, |p| {
            let mut tools = {
                let w = p.workers.get(name).with_context(|| format!("role `{name}` not found"))?;
                crate::worker_types::resolve(w, p).allowed_tools
            };
            let changed = crate::allow_rules::merge_rule(&mut tools, &rule);
            if changed {
                p.workers.get_mut(name).expect("checked above").allowed_tools = tools;
            }
            Ok(changed)
        })?;
        Ok((p.workers[name].clone(), changed))
    }

    pub fn update_worker(&self, project: &str, name: &str, f: impl FnOnce(&mut Worker)) -> Result<Worker> {
        let (p, ()) = self.try_update(project, |p| {
            f(p.workers.get_mut(name).with_context(|| format!("role `{name}` not found"))?);
            Ok(())
        })?;
        Ok(p.workers[name].clone())
    }

    /// Keep `text` in a worker's memory for its next use in `instance` (a worktree id, `""`
    /// for the main workspace). Dropped if that worktree no longer exists.
    pub fn queue_worker_message(&self, project: &str, worker: &str, instance: &str, text: String) {
        if instance.is_empty() || self.worktree(project, instance).is_some() {
            let _ = self.update_worker(project, worker, |w| w.instances.entry(instance.to_string()).or_default().pending_messages.push(text));
        }
    }

    /// A turn that was running when the server stopped: store `turn` (its interrupted
    /// form) as the instance's last turn, if the instance still shows a running one.
    pub fn interrupt_worker_turn(&self, project: &str, worker: &str, instance: &str, turn: crate::types::turn::TurnStatus) {
        let _ = self.update_worker(project, worker, |w| {
            if let Some(i) = w.instances.get_mut(instance) {
                if i.last_turn.as_ref().is_some_and(|x| x.status == crate::types::turn::TurnState::Running) {
                    i.last_turn = Some(turn);
                }
            }
        });
    }

    pub fn remove_worker(&self, project: &str, name: &str) -> Result<()> {
        self.try_update(project, |p| {
            anyhow::ensure!(p.workers.contains_key(name), "role `{name}` not found");
            anyhow::ensure!(!self.is_worker_busy(project, name), "role `{name}` is busy");
            let owned: Vec<String> = p.worktrees.values().filter(|w| w.worker == name).map(|w| w.id()).collect();
            anyhow::ensure!(owned.is_empty(), "role `{name}` still owns worktrees ({}); remove them first", owned.join(", "));
            p.workers.shift_remove(name);
            Ok(())
        })?;
        Ok(())
    }

    /// Serializes use of one worker (a session can't run twice at once);
    /// `worktree` is a worktree id or `""` for the main workspace.
    pub fn worker_lock(&self, project: &str, worker: &str, worktree: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.worker_locks.lock().unwrap().entry(worker_key(project, worker, worktree)).or_default().clone()
    }

    pub fn set_worker_busy(&self, project: &str, worker: &str, worktree: &str, busy: bool) {
        let key = worker_key(project, worker, worktree);
        // Shared lock on the store: busy-checks made inside [try_update] (which holds it
        // exclusively) can't race with a worker becoming busy.
        let store = self.projects.read().unwrap();
        let changed = {
            let mut set = self.busy_workers.lock().unwrap();
            if busy {
                set.insert(key)
            } else {
                set.remove(&key)
            }
        };
        drop(store);
        if changed {
            self.notify(project, "workers");
        }
    }

    /// Is the worker running anywhere (any instance)?
    pub fn is_worker_busy(&self, project: &str, worker: &str) -> bool {
        let prefix = format!("{project}/{worker}/");
        self.busy_workers.lock().unwrap().iter().any(|k| k.starts_with(&prefix))
    }

    pub fn is_instance_busy(&self, project: &str, worker: &str, worktree: &str) -> bool {
        self.busy_workers.lock().unwrap().contains(&worker_key(project, worker, worktree))
    }

    /// Forget one worker's session (`Some(worktree id or "")`) or all of them (`None`).
    /// Refused while an affected instance is running.
    pub fn reset_worker(&self, project: &str, name: &str, instance: Option<&str>) -> std::result::Result<Worker, ProjectError> {
        // Busy check and reset are one step (see [try_update]).
        let (p, ()) = self.try_update(project, |p| {
            let w = p.workers.get_mut(name).with_context(|| format!("role `{name}` not found"))?;
            let affected: Vec<String> = w.instances.keys().filter(|k| instance.is_none_or(|i| i == k.as_str())).cloned().collect();
            for k in &affected {
                if self.is_instance_busy(project, name, k) {
                    let place = if k.is_empty() { String::new() } else { format!(" in worktree `{k}`") };
                    return Err(ProjectError::Conflict(format!("a worker of role `{name}` is busy{place}")).into());
                }
            }
            // Labels describe the place, not the session: they survive a reset.
            for k in &affected {
                if let Some(i) = w.instances.get_mut(k) {
                    *i = WorkerInstance { labels: std::mem::take(&mut i.labels), ..Default::default() };
                    if i.labels.is_empty() {
                        w.instances.shift_remove(k);
                    }
                }
            }
            Ok(())
        })
        // Anything but busy: the worker (or project) isn't there.
        .map_err(|e| match e.downcast::<ProjectError>() {
            Ok(typed) => typed,
            Err(e) => ProjectError::NotFound(format!("{e:#}")),
        })?;
        Ok(p.workers[name].clone())
    }

    pub fn worktree(&self, project: &str, id: &str) -> Option<Worktree> {
        self.projects.read().unwrap().get(project)?.worktrees.get(id).cloned()
    }

    /// Record a new worktree (the git side is done by the caller).
    pub fn add_worktree(&self, project: &str, wt: Worktree) -> Result<()> {
        let id = wt.id();
        self.try_update(project, |p| {
            anyhow::ensure!(p.workers.contains_key(&wt.worker), "role `{}` not found", wt.worker);
            anyhow::ensure!(!p.worktrees.contains_key(&id), "worktree `{id}` already exists");
            p.worktrees.insert(id.clone(), wt);
            Ok(())
        })?;
        Ok(())
    }

    /// Note (or, with `created: false`, forget) a branch Forge created for a worktree.
    pub fn set_created_branch(&self, project: &str, branch: &str, created: bool) -> Result<()> {
        self.update(project, |p| {
            p.created_branches.retain(|b| b != branch);
            if created {
                p.created_branches.push(branch.to_string());
            }
        })
        .map(|_| ())
    }

    /// Forget a worktree: its record, the sessions workers had in it and their locks.
    /// Returns how many worker instances were dropped.
    pub fn remove_worktree_record(&self, project: &str, id: &str) -> Result<usize> {
        let mut found = false;
        let mut dropped = 0;
        self.update(project, |p| {
            found = p.worktrees.shift_remove(id).is_some();
            for w in p.workers.values_mut() {
                dropped += w.instances.shift_remove(id).is_some_and(|i| i.session_id.is_some()) as usize;
            }
        })?;
        anyhow::ensure!(found, "worktree `{id}` not found");
        let (prefix, suffix) = (format!("{project}/"), format!("/{id}"));
        self.worker_locks.lock().unwrap().retain(|k, _| !(k.starts_with(&prefix) && k.ends_with(&suffix)));
        Ok(dropped)
    }

    /// Drop instances that point at worktrees which no longer exist (stale
    /// entries). Returns the dropped `(worker, worktree)` pairs.
    pub fn prune_instances(&self, project: &str) -> Vec<(String, String)> {
        let mut dropped = Vec::new();
        let _ = self.update(project, |p| {
            let known: HashSet<String> = p.worktrees.keys().cloned().collect();
            for w in p.workers.values_mut() {
                let stale: Vec<String> = w.instances.keys().filter(|k| !k.is_empty() && !known.contains(*k)).cloned().collect();
                for k in stale {
                    w.instances.shift_remove(&k);
                    dropped.push((w.name.clone(), k));
                }
            }
        });
        dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_and_names() {
        assert_eq!(slugify("My Cool Project!"), "my-cool-project");
        assert_eq!(slugify("  ***  "), "project");
        assert!(valid_name("coder"));
        assert!(valid_name("code-review_2"));
        assert!(!valid_name("Coder"));
        assert!(!valid_name("-x"));
        assert!(!valid_name("../x"));
    }

    #[test]
    fn create_update_workers() {
        let dir = std::env::temp_dir().join(format!("forge-proj-test-{}", rand::random::<u32>()));
        let store = ProjectStore::open(&dir).unwrap();
        let p = store.create("Demo", None, &dir, Some("alice".into())).unwrap();
        assert_eq!(p.id, "demo");
        let p2 = store.create("Demo", None, &dir, None).unwrap();
        assert_eq!(p2.id, "demo-2");
        let w = store.ensure_worker("demo", "coder", WorkerDefaults { role: "write code".into(), ..Default::default() }).unwrap();
        assert_eq!(w.role, "write code");
        // ensure doesn't overwrite an existing definition
        let w = store.ensure_worker("demo", "coder", WorkerDefaults { role: "other".into(), ..Default::default() }).unwrap();
        assert_eq!(w.role, "write code");
        store.update_worker("demo", "coder", |w| w.instances.entry(String::new()).or_default().session_id = Some("s1".into())).unwrap();
        // reopen from disk
        let store = ProjectStore::open(&dir).unwrap();
        assert_eq!(store.get("demo").unwrap().workers["coder"].instances[""].session_id.as_deref(), Some("s1"));
        store.save_pipeline("demo", "loop", "name: loop\nnodes: {}\n").unwrap();
        assert!(store.pipelines_dir("demo").join("loop.yaml").is_file());
        assert!(store.save_pipeline("demo", "../evil", "x").is_err());
        store.delete("demo-2").unwrap();
        assert!(store.get("demo-2").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deleting_a_project_removes_its_attachments() {
        let dir = std::env::temp_dir().join(format!("forge-proj-attach-{}", rand::random::<u32>()));
        let store = ProjectStore::open(&dir).unwrap();
        store.create("Demo", None, &dir, None).unwrap();
        let attachments = crate::attachments::AttachmentStore::new(&dir);
        let a = attachments.save("demo", "cv.md", b"# CV", "ann", &Default::default()).unwrap();
        assert!(attachments.path("demo", &a.id).unwrap().is_file());
        store.delete("demo").unwrap();
        let deleted: Vec<_> = std::fs::read_dir(dir.join("projects")).unwrap().flatten().map(|e| e.path()).filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(".deleted-demo-")).collect();
        assert_eq!(deleted.len(), 1, "the project folder is kept");
        assert!(deleted[0].join("project.json").is_file());
        assert!(!deleted[0].join("attachments").exists(), "but not its attachments");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn attachment_settings_are_patched() {
        let dir = std::env::temp_dir().join(format!("forge-proj-attach-set-{}", rand::random::<u32>()));
        let store = ProjectStore::open(&dir).unwrap();
        store.create("Demo", None, &dir, None).unwrap();
        let patch = |j: serde_json::Value| ProjectPatch { attachments: Some(serde_json::from_value(j).unwrap()), ..Default::default() };
        let p = store.apply_patch("demo", patch(serde_json::json!({"max_file_mb": 5, "allow": ["ps1"]})), None).unwrap();
        assert_eq!((p.attachments.max_file_mb, p.attachments.allow.clone(), p.attachments.max_project_mb), (5, vec!["ps1".to_string()], 1024));
        assert!(store.apply_patch("demo", patch(serde_json::json!({"max_file_mb": 0})), None).is_err());
        assert_eq!(ProjectStore::open(&dir).unwrap().get("demo").unwrap().attachments.max_file_mb, 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn label_normalisation() {
        let v = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            normalize_labels(&v(&["  UI ", "", "ui", "Team-B", "team-b", "reviewer for graph work"])).unwrap(),
            v(&["UI", "Team-B", "reviewer for graph work"])
        );
        assert!(normalize_labels(&v(&["a\nb"])).is_err());
        assert!(normalize_labels(&["x".repeat(41)]).is_err());
        assert!(normalize_labels(&["x".repeat(40)]).is_ok());
        let many: Vec<String> = (0..13).map(|i| format!("l{i}")).collect();
        assert!(normalize_labels(&many).is_err());
        assert!(normalize_labels(&many[..12]).is_ok());
    }

    #[test]
    fn labels_survive_redefinition_and_clear_explicitly() {
        let dir = std::env::temp_dir().join(format!("forge-proj-test-{}", rand::random::<u32>()));
        let store = ProjectStore::open(&dir).unwrap();
        store.create("Demo", None, &dir, None).unwrap();
        let def = WorkerDefaults { role: "r".into(), ..Default::default() };
        store.define_worker("demo", def.clone(), "coder").unwrap();
        let s = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // The main instance gets an entry even without a session; labels are normalised.
        let w = store.set_instance_labels("demo", "coder", "", &s(&[" a ", "A", "b"])).unwrap();
        assert_eq!(w.instances[""].labels, ["a", "b"]);
        assert!(!w.has_memory());
        // Unknown worktree / worker, invalid labels: nothing changes.
        assert!(store.set_instance_labels("demo", "coder", "coder/nope", &s(&["x"])).is_err());
        assert!(store.set_instance_labels("demo", "nobody", "", &s(&["x"])).is_err());
        assert!(store.set_instance_labels("demo", "coder", "", &["x".repeat(41)]).is_err());
        assert_eq!(store.get("demo").unwrap().workers["coder"].instances[""].labels, ["a", "b"]);
        // A worktree instance with no session; redefining the worker keeps labels.
        let wt = Worktree {
            worker: "coder".into(),
            name: "feat".into(),
            branch: "coder/feat".into(),
            base: "main".into(),
            path: "/w/feat".into(),
            created_at: Utc::now(),
        };
        store.add_worktree("demo", wt).unwrap();
        store.set_instance_labels("demo", "coder", "coder/feat", &s(&["triggers"])).unwrap();
        store.define_worker("demo", def, "coder").unwrap();
        let w = store.get("demo").unwrap().workers["coder"].clone();
        assert_eq!(w.instances["coder/feat"].labels, ["triggers"]);
        // Reset forgets sessions but keeps labels; label-less placeholders vanish.
        store.update_worker("demo", "coder", |w| w.instances.get_mut("coder/feat").unwrap().session_id = Some("s".into())).unwrap();
        let w = store.reset_worker("demo", "coder", None).unwrap();
        assert_eq!(w.instances["coder/feat"].labels, ["triggers"]);
        assert!(w.instances["coder/feat"].session_id.is_none());
        // Clearing removes the empty placeholder; an empty label list isn't written.
        let w = store.set_instance_labels("demo", "coder", "coder/feat", &[]).unwrap();
        assert!(!w.instances.contains_key("coder/feat"));
        let json = serde_json::to_value(&store.get("demo").unwrap().workers["coder"].instances[""]).unwrap();
        assert!(json.get("labels").is_some());
        store.set_instance_labels("demo", "coder", "", &[]).unwrap();
        assert!(store.get("demo").unwrap().workers["coder"].instances.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_and_reset_check_busy_atomically() {
        let dir = std::env::temp_dir().join(format!("forge-proj-test-{}", rand::random::<u32>()));
        let store = Arc::new(ProjectStore::open(&dir).unwrap());
        store.create("Demo", None, &dir, None).unwrap();
        store.define_worker("demo", WorkerDefaults { role: "r".into(), ..Default::default() }, "coder").unwrap();
        // A worker can't become busy while a check-and-change holds the store.
        let guard = store.projects.write().unwrap();
        let s2 = store.clone();
        let t = std::thread::spawn(move || s2.set_worker_busy("demo", "coder", "", true));
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!store.is_worker_busy("demo", "coder"), "became busy in the middle of a check-and-change");
        drop(guard);
        t.join().unwrap();
        assert!(store.is_worker_busy("demo", "coder"));
        // Both refuse while busy, and change nothing.
        assert!(store.remove_worker("demo", "coder").unwrap_err().to_string().contains("busy"));
        store.update_worker("demo", "coder", |w| w.instances.entry(String::new()).or_default().session_id = Some("s".into())).unwrap();
        assert!(store.reset_worker("demo", "coder", None).unwrap_err().to_string().contains("busy"));
        assert!(store.get("demo").unwrap().workers["coder"].instances[""].session_id.is_some());
        store.set_worker_busy("demo", "coder", "", false);
        assert!(store.reset_worker("demo", "coder", None).unwrap().instances.is_empty());
        store.remove_worker("demo", "coder").unwrap();
        assert!(store.remove_worker("demo", "coder").unwrap_err().to_string().contains("not found"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn role_level_labels_are_dropped_on_load() {
        let dir = std::env::temp_dir().join(format!("forge-proj-test-{}", rand::random::<u32>()));
        let pdir = dir.join("projects").join("old");
        std::fs::create_dir_all(&pdir).unwrap();
        let old = r#"{"id":"old","name":"Old","workspace":"/w","created_at":"2025-01-01T00:00:00Z",
            "workers":{"coder":{"name":"coder","role":"r","labels":["ui","steering"],
            "instances":{"":{"session_id":"s"}},"created_at":"2025-01-01T00:00:00Z"}}}"#;
        std::fs::write(pdir.join("project.json"), old).unwrap();
        let store = ProjectStore::open(&dir).unwrap();
        let w = store.get("old").unwrap().workers["coder"].clone();
        assert!(w.instances[""].labels.is_empty());
        // Any later write has no role-level labels.
        store.set_instance_labels("old", "coder", "", &["x".to_string()]).unwrap();
        let text = std::fs::read_to_string(pdir.join("project.json")).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(json["workers"]["coder"].get("labels").is_none());
        assert_eq!(json["workers"]["coder"]["instances"][""]["labels"], serde_json::json!(["x"]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_worker_sessions_migrate_to_the_main_instance() {
        let dir = std::env::temp_dir().join(format!("forge-proj-test-{}", rand::random::<u32>()));
        let pdir = dir.join("projects").join("old");
        std::fs::create_dir_all(&pdir).unwrap();
        let old = r#"{"id":"old","name":"Old","workspace":"/w","created_at":"2025-01-01T00:00:00Z",
            "workers":{"coder":{"name":"coder","role":"r","session_id":"sess-1","cwd":"/w/sub",
            "created_at":"2025-01-01T00:00:00Z","last_used_at":"2025-02-01T00:00:00Z"},
            "fresh":{"name":"fresh","created_at":"2025-01-01T00:00:00Z"}}}"#;
        std::fs::write(pdir.join("project.json"), old).unwrap();
        let store = ProjectStore::open(&dir).unwrap();
        let w = &store.get("old").unwrap().workers["coder"];
        assert_eq!(w.instances.len(), 1);
        assert_eq!(w.instances[""].session_id.as_deref(), Some("sess-1"));
        assert_eq!(w.instances[""].cwd.as_deref(), Some("/w/sub"));
        assert!(w.instances[""].last_used_at.is_some() && w.has_memory());
        assert!(store.get("old").unwrap().workers["fresh"].instances.is_empty());
        // Rewritten in the new shape; reopening gives the same result.
        let text = std::fs::read_to_string(pdir.join("project.json")).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(json["workers"]["coder"].get("session_id").is_none() && json["workers"]["coder"].get("cwd").is_none());
        assert_eq!(json["workers"]["coder"]["instances"][""]["session_id"], "sess-1");
        let again = ProjectStore::open(&dir).unwrap();
        assert_eq!(again.get("old").unwrap().workers["coder"].instances[""].session_id.as_deref(), Some("sess-1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn locks_and_busy_are_per_worker_instance() {
        let dir = std::env::temp_dir().join(format!("forge-proj-test-{}", rand::random::<u32>()));
        let store = ProjectStore::open(&dir).unwrap();
        store.create("Demo", None, &dir, None).unwrap();
        store.define_worker("demo", WorkerDefaults { role: "r".into(), ..Default::default() }, "coder").unwrap();
        // Same worker, two worktrees: both can be held at once. Same worktree: serialized.
        let a = store.worker_lock("demo", "coder", "coder/a").try_lock_owned().expect("a");
        let b = store.worker_lock("demo", "coder", "coder/b").try_lock_owned().expect("b in parallel with a");
        let main = store.worker_lock("demo", "coder", "").try_lock_owned().expect("main in parallel");
        assert!(store.worker_lock("demo", "coder", "coder/a").try_lock_owned().is_err());
        assert!(store.worker_lock("demo", "coder", "").try_lock_owned().is_err());
        drop(a);
        assert!(store.worker_lock("demo", "coder", "coder/a").try_lock_owned().is_ok());
        drop((b, main));

        store.update_worker("demo", "coder", |w| {
            w.instances.entry(String::new()).or_default().session_id = Some("m".into());
            w.instances.entry("coder/a".into()).or_default().session_id = Some("a".into());
        })
        .unwrap();
        store.set_worker_busy("demo", "coder", "coder/a", true);
        assert!(store.is_worker_busy("demo", "coder") && store.is_instance_busy("demo", "coder", "coder/a"));
        assert!(!store.is_instance_busy("demo", "coder", ""));
        let w = store.get("demo").unwrap().workers["coder"].clone();
        assert!(w.busy && w.instances["coder/a"].busy && !w.instances[""].busy);
        // Resetting: the busy instance blocks only itself / reset-all.
        assert!(store.reset_worker("demo", "coder", Some("coder/a")).is_err());
        assert!(store.reset_worker("demo", "coder", None).is_err());
        let w = store.reset_worker("demo", "coder", Some("")).unwrap();
        assert!(w.instances.contains_key("coder/a") && !w.instances.contains_key(""));
        store.set_worker_busy("demo", "coder", "coder/a", false);
        assert!(store.reset_worker("demo", "coder", None).unwrap().instances.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn changes_are_broadcast_once() {
        let dir = std::env::temp_dir().join(format!("forge-proj-test-{}", rand::random::<u32>()));
        let store = ProjectStore::open(&dir).unwrap();
        store.create("Demo", None, &dir, None).unwrap();
        let mut rx = store.subscribe_changes();
        let ev = |reason| ProjectChange { project: "demo".into(), reason };
        let def = || WorkerDefaults { role: "r".into(), ..Default::default() };
        store.define_worker("demo", def(), "coder").unwrap();
        assert_eq!(rx.try_recv().unwrap(), ev("workers"));
        // no-op redefinition: nothing emitted
        store.define_worker("demo", def(), "coder").unwrap();
        assert!(rx.try_recv().is_err());
        store.save_pipeline("demo", "loop", "x").unwrap();
        assert_eq!(rx.try_recv().unwrap(), ev("pipelines"));
        assert!(!store.delete_pipeline("demo", "nope").unwrap());
        assert!(rx.try_recv().is_err());
        store.set_worker_busy("demo", "coder", "", true);
        store.set_worker_busy("demo", "coder", "", true);
        assert_eq!(rx.try_recv().unwrap(), ev("workers"));
        assert!(rx.try_recv().is_err());
        store.update("demo", |p| p.archived_at = Some(Utc::now())).unwrap();
        assert_eq!(rx.try_recv().unwrap(), ev("settings"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn typed(t: &str) -> WorkerDefaults {
        WorkerDefaults { worker_type: Some(t.into()), ..Default::default() }
    }

    fn store_with_project() -> (ProjectStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!("forge-proj-test-{}", rand::random::<u32>()));
        let store = ProjectStore::open(&dir).unwrap();
        store.create("Demo", None, &dir, None).unwrap();
        (store, dir)
    }

    #[test]
    fn allow_tool_extends_the_resolved_list_and_refuses_broad_rules() {
        let (store, dir) = store_with_project();
        store.define_worker("demo", typed("reviewer"), "rev").unwrap();
        let inherited = crate::worker_types::worker_type("reviewer").unwrap().allowed_tools.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (w, changed) = store.allow_tool("demo", "rev", "Bash(mkdir:*)").unwrap();
        assert!(changed);
        // The type's tools are kept, the rule is added once.
        assert_eq!(w.allowed_tools.len(), inherited.len() + 1);
        assert!(inherited.iter().all(|t| w.allowed_tools.contains(t)) && w.allowed_tools.contains(&"Bash(mkdir:*)".to_string()));
        let (w, changed) = store.allow_tool("demo", "rev", " Bash(mkdir:*) ").unwrap();
        assert!(!changed && w.allowed_tools.len() == inherited.len() + 1);
        for bad in ["Bash", "Bash(*)", "bypassPermissions"] {
            assert!(store.allow_tool("demo", "rev", bad).is_err(), "{bad}");
        }
        assert!(store.allow_tool("demo", "nope", "Write").unwrap_err().to_string().contains("not found"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn define_worker_type_semantics() {
        let (store, dir) = store_with_project();
        // type given: linked, template defaults stay empty on the worker.
        let w = store.define_worker("demo", typed("coder"), "coder").unwrap();
        assert_eq!(w.worker_type.as_deref(), Some("coder"));
        assert!(w.role.is_empty() && w.model.is_none() && w.allowed_tools.is_empty());
        assert!(store.define_worker("demo", typed("nope"), "x").unwrap_err().to_string().contains("unknown type \"nope\" (built-in types: coder, reviewer"));
        // type omitted keeps the type; the rest is replaced (override).
        let w = store.define_worker("demo", WorkerDefaults { role: "extra".into(), permission_mode: Some("bypassPermissions".into()), ..Default::default() }, "coder").unwrap();
        assert_eq!(w.worker_type.as_deref(), Some("coder"));
        assert_eq!((w.role.as_str(), w.permission_mode.as_deref()), ("extra", Some("bypassPermissions")));
        // detach: custom worker with the given role.
        let w = store.define_worker("demo", WorkerDefaults { worker_type: Some(String::new()), role: "full role".into(), ..Default::default() }, "coder").unwrap();
        assert!(w.worker_type.is_none());
        assert_eq!(w.role, "full role");
        // Memory is kept across all of it.
        store.update_worker("demo", "coder", |w| w.instances.entry(String::new()).or_default().session_id = Some("s".into())).unwrap();
        let w = store.define_worker("demo", typed("coder"), "coder").unwrap();
        assert!(w.has_memory());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn kind_on_redefinition_follows_the_table() {
        let (store, dir) = store_with_project();
        let kind = |n: &str| store.get("demo").unwrap().workers[n].kind.clone();
        let inv = Some("investigator".to_string());
        // typed, kind omitted: the template's kind (investigator -> investigator, others none).
        store.define_worker("demo", typed("investigator"), "investigator").unwrap();
        assert_eq!(kind("investigator"), inv);
        // Re-defining a typed investigator without kind (migration step 3) keeps it.
        store.define_worker("demo", WorkerDefaults { permission_mode: Some("bypassPermissions".into()), ..Default::default() }, "investigator").unwrap();
        assert_eq!(kind("investigator"), inv);
        store.define_worker("demo", WorkerDefaults { worker_type: Some("investigator".into()), permission_mode: Some("bypassPermissions".into()), ..Default::default() }, "investigator").unwrap();
        assert_eq!(kind("investigator"), inv);
        // explicit "" clears it on a typed worker.
        store.define_worker("demo", WorkerDefaults { kind: Some(String::new()), ..Default::default() }, "investigator").unwrap();
        assert_eq!(kind("investigator"), None);
        store.define_worker("demo", typed("investigator"), "investigator").unwrap();
        // detach without kind keeps it; with kind the given value wins.
        store.define_worker("demo", WorkerDefaults { worker_type: Some(String::new()), role: "r".into(), ..Default::default() }, "investigator").unwrap();
        assert_eq!(kind("investigator"), inv);
        store.define_worker("demo", WorkerDefaults { worker_type: Some(String::new()), role: "r".into(), kind: Some(String::new()), ..Default::default() }, "investigator").unwrap();
        assert_eq!(kind("investigator"), None);
        // custom (never typed): kind omitted = none, as before; given = given.
        store.define_worker("demo", WorkerDefaults { role: "r".into(), kind: inv.clone(), ..Default::default() }, "scout").unwrap();
        assert_eq!(kind("scout"), inv);
        store.define_worker("demo", WorkerDefaults { role: "r2".into(), ..Default::default() }, "scout").unwrap();
        assert_eq!(kind("scout"), None);
        // linking a custom worker to coder without kind: none; linking a custom investigator to
        // a non-investigator type without kind clears it (given kind keeps it).
        store.define_worker("demo", WorkerDefaults { role: "r".into(), kind: inv.clone(), ..Default::default() }, "scout").unwrap();
        store.define_worker("demo", WorkerDefaults { worker_type: Some("coder".into()), kind: inv.clone(), ..Default::default() }, "scout").unwrap();
        assert_eq!(kind("scout"), inv);
        store.define_worker("demo", typed("coder"), "scout").unwrap();
        assert_eq!(kind("scout"), None);
        store.define_worker("demo", WorkerDefaults { role: "r".into(), ..Default::default() }, "plain").unwrap();
        store.define_worker("demo", typed("coder"), "plain").unwrap();
        assert_eq!(kind("plain"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_worker_from_a_type_name() {
        let (store, dir) = store_with_project();
        let w = store.ensure_worker("demo", "investigator", typed("investigator")).unwrap();
        assert_eq!((w.worker_type.as_deref(), w.kind.as_deref()), (Some("investigator"), Some("investigator")));
        assert!(w.role.is_empty());
        let w = store.ensure_worker("demo", "coder", typed("coder")).unwrap();
        assert_eq!((w.worker_type.as_deref(), w.kind.as_deref()), (Some("coder"), None));
        // An existing worker is never touched.
        let w = store.ensure_worker("demo", "coder", WorkerDefaults { role: "other".into(), ..Default::default() }).unwrap();
        assert_eq!(w.worker_type.as_deref(), Some("coder"));
        assert!(w.role.is_empty());
        // Round-trips through project.json as "type".
        let again = ProjectStore::open(&dir).unwrap();
        assert_eq!(again.get("demo").unwrap().workers["coder"].worker_type.as_deref(), Some("coder"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn worker_context_is_validated() {
        assert_eq!(normalize_worker_context("  rules ").unwrap().as_deref(), Some("rules"));
        assert_eq!(normalize_worker_context("  ").unwrap(), None);
        assert!(normalize_worker_context(&"x".repeat(MAX_WORKER_CONTEXT_CHARS + 1)).is_err());
        assert!(normalize_worker_context(&"x".repeat(MAX_WORKER_CONTEXT_CHARS)).is_ok());
    }
    #[test]
    fn exists_and_delete_forgets_the_projects_worker_state() {
        let (store, dir) = store_with_project();
        assert!(store.exists("demo") && !store.exists("nope"));
        store.define_worker("demo", typed("coder"), "coder").unwrap();
        let _ = store.worker_lock("demo", "coder", "");
        store.set_worker_busy("demo", "coder", "", true);
        store.delete("demo").unwrap();
        assert!(!store.exists("demo"));
        assert!(store.worker_locks.lock().unwrap().is_empty() && store.busy_workers.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn apply_patch_changes_everything_in_one_update_and_refuses_bad_values() {
        let (store, dir) = store_with_project();
        let mut rx = store.subscribe_changes();
        let patch = ProjectPatch { name: Some("  Renamed ".into()), description: Some("d".into()), prime_model: Some("opus".into()), knowledge: Some(serde_json::json!({"k": 5})), ..Default::default() };
        let p = store.apply_patch("demo", patch, None).unwrap();
        assert_eq!((p.name.as_str(), p.description.as_deref(), p.prime.model.as_deref(), p.knowledge.k), ("Renamed", Some("d"), Some("opus"), 5));
        assert_eq!(rx.try_recv().unwrap().project, "demo");
        assert!(rx.try_recv().is_err(), "one notification");
        let bad = |patch: ProjectPatch| store.apply_patch("demo", patch, None).unwrap_err();
        assert_eq!(bad(ProjectPatch { name: Some(" ".into()), ..Default::default() }), ProjectError::Invalid("name can't be empty".into()));
        assert!(bad(ProjectPatch { knowledge: Some(serde_json::json!({"k": 99})), ..Default::default() }).message().contains("knowledge.k"));
        assert!(matches!(store.apply_patch("nope", ProjectPatch::default(), None), Err(ProjectError::NotFound(_))));
        assert_eq!(store.get("demo").unwrap().name, "Renamed", "a refused patch changes nothing");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

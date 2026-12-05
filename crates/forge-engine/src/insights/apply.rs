//! Checking, applying and reverting proposals (docs/design/self-improvement.md sections 5.2 and 5.3).
//!
//! Every write goes through the same [`ProjectStore`] methods the user's own edits use (a role
//! definition, a project patch, `save_pipeline`), never through the engine. Before a change is applied,
//! the target's current value is compared with the value captured when the report was submitted; if it
//! differs the change is refused as stale and nothing is overwritten. The same check runs before a
//! revert, against the value the apply wrote.

use super::reports::{Captured, Change, SettingField};
use crate::projects::{normalize_worker_context, valid_name, ProjectPatch, ProjectStore, MAX_WORKER_CONTEXT_CHARS};
use crate::types::models::{check_pair, normalize_effort, normalize_model};
use serde_json::{json, Value};

/// What checking needs from the engine, which this module may not import.
pub struct Env<'a> {
    pub projects: &'a ProjectStore,
    /// Can this pipeline text be saved in the project under that name? `Err` says why not.
    pub check_pipeline: &'a dyn Fn(&str, &str, &str) -> Result<(), String>,
    /// Is there a shipped pipeline of that name?
    pub is_builtin: &'a dyn Fn(&str) -> bool,
    /// The secret guard of the knowledge base: `Err(what was found)`.
    pub check_text: &'a dyn Fn(&str) -> Result<(), String>,
}

/// The project's own text of a pipeline (not a shipped one).
fn project_pipeline(projects: &ProjectStore, project: &str, name: &str) -> Option<String> {
    let dir = projects.pipelines_dir(project);
    ["yaml", "yml", "json"].iter().find_map(|ext| std::fs::read_to_string(dir.join(format!("{name}.{ext}"))).ok())
}

fn setting_value(p: &crate::projects::Project, field: SettingField) -> Value {
    match field {
        SettingField::KnowledgeK => json!(p.knowledge.k),
        SettingField::KnowledgeAutoRecall => json!(p.knowledge.auto_recall),
        SettingField::ModelsSelection => json!(super::reports::selection_name(p.models.selection)),
        SettingField::ModelsAllowed => json!(p.models.allowed),
    }
}

/// The current value of the target of `change` in `project`; `Err` when the target doesn't exist.
pub fn capture(env: &Env, project: &str, change: &Change) -> Result<Captured, String> {
    let p = env.projects.get(project).ok_or_else(|| format!("project `{project}` not found"))?;
    Ok(match change {
        Change::RoleExtras { role, .. } => {
            let w = p.workers.get(role).ok_or_else(|| format!("role `{role}` not found"))?;
            Captured::RoleExtras { extras: w.role.clone() }
        }
        Change::RoleModel { role, .. } => {
            let w = p.workers.get(role).ok_or_else(|| format!("role `{role}` not found"))?;
            Captured::Model { model: w.model.clone(), effort: w.effort.clone() }
        }
        Change::TypeDefault { type_id, .. } => {
            let c = p.models.type_defaults.get(type_id);
            Captured::Model { model: c.and_then(|c| c.model.clone()), effort: c.and_then(|c| c.effort.clone()) }
        }
        Change::PrimeModel { .. } => Captured::Model { model: p.prime.model.clone(), effort: p.prime.effort.clone() },
        Change::WorkerContext { .. } => Captured::Text { text: p.worker_context.clone() },
        Change::Pipeline { name, .. } => {
            let text = project_pipeline(env.projects, project, name);
            Captured::Pipeline { built_in: text.is_none() && (env.is_builtin)(name), text }
        }
        Change::Setting { field, .. } => Captured::Setting { value: setting_value(&p, *field) },
        Change::Advice { .. } => Captured::None,
    })
}

fn guard(env: &Env, what: &str, text: &str) -> Result<(), String> {
    (env.check_text)(text).map_err(|found| format!("{what} contains {found}: never put secrets into a proposal"))
}

/// Validate a proposed change against the current state (the role exists, the YAML validates, the setting is
/// allowlisted and well-formed, the text passes the secret guard). Returns the captured current value
/// and whether applying creates a project copy of a shipped pipeline.
pub fn validate(env: &Env, project: &str, change: &Change) -> Result<(Captured, bool), String> {
    let captured = capture(env, project, change)?;
    let p = env.projects.get(project).ok_or_else(|| format!("project `{project}` not found"))?;
    let mut copy = false;
    match change {
        Change::RoleExtras { role, extras } => {
            if p.workers[role].worker_type.is_none() {
                return Err(format!("role `{role}` has no built-in type: only the extra instructions of a typed role can change (a custom role's whole text is its own)"));
            }
            if extras.chars().count() > MAX_WORKER_CONTEXT_CHARS {
                return Err(format!("extras are too long (max {MAX_WORKER_CONTEXT_CHARS} characters)"));
            }
            guard(env, "the extras", extras)?;
        }
        Change::RoleModel { model, effort, .. } | Change::PrimeModel { model, effort } => {
            let prime = matches!(change, Change::PrimeModel { .. });
            let m = normalize_model(model.as_deref().unwrap_or(""), !prime)?;
            let e = normalize_effort(effort.as_deref().unwrap_or(""))?;
            check_pair(m.as_deref(), e.as_deref())?;
        }
        Change::TypeDefault { .. } => {
            crate::projects::apply_models_patch(&p.models, &models_patch(change)?)?;
        }
        Change::WorkerContext { text } => {
            normalize_worker_context(text)?;
            guard(env, "the text", text)?;
        }
        Change::Pipeline { name, yaml } => {
            if !valid_name(name) {
                return Err("pipeline names use lowercase letters, digits, `-` and `_`".into());
            }
            guard(env, "the pipeline", yaml)?;
            (env.check_pipeline)(project, name, yaml)?;
            copy = matches!(captured, Captured::Pipeline { text: None, built_in: true });
        }
        Change::Setting { field, value } => {
            setting_patch(*field, value, &p)?;
        }
        Change::Advice { text } => {
            if text.trim().is_empty() {
                return Err("the advice is empty".into());
            }
            guard(env, "the advice", text)?;
        }
    }
    Ok((captured, copy))
}

/// The `models` patch of a type default.
fn models_patch(change: &Change) -> Result<Value, String> {
    let Change::TypeDefault { type_id, model, effort } = change else { return Err("not a type default".into()) };
    let empty = |s: &Option<String>| s.as_deref().map_or(true, |s| s.trim().is_empty());
    let entry = if empty(model) && empty(effort) { Value::Null } else { json!({"model": model, "effort": effort}) };
    Ok(json!({"type_defaults": {type_id: entry}}))
}

/// The project patch that sets `field` to `value`, validated.
fn setting_patch(field: SettingField, value: &Value, p: &crate::projects::Project) -> Result<ProjectPatch, String> {
    let mut patch = ProjectPatch::default();
    match field {
        SettingField::KnowledgeK => {
            let k = json!({"k": value});
            crate::projects::knowledge_from_json(&k)?;
            patch.knowledge = Some(k);
        }
        SettingField::KnowledgeAutoRecall => {
            let a = json!({"auto_recall": value});
            crate::projects::knowledge_from_json(&a)?;
            patch.knowledge = Some(a);
        }
        SettingField::ModelsSelection => {
            let m = json!({"selection": value});
            crate::projects::apply_models_patch(&p.models, &m)?;
            patch.models = Some(m);
        }
        SettingField::ModelsAllowed => {
            let m = json!({"allowed": value});
            crate::projects::apply_models_patch(&p.models, &m)?;
            patch.models = Some(m);
        }
    }
    Ok(patch)
}

fn patch_project(env: &Env, project: &str, patch: ProjectPatch) -> Result<(), String> {
    env.projects.apply_patch(project, patch, None).map(|_| ()).map_err(|e| e.message().to_string())
}

/// Write `value` as the target's new state (used by apply and by revert).
fn write(env: &Env, project: &str, change: &Change, value: &Captured) -> Result<(), String> {
    let p = env.projects.get(project).ok_or_else(|| format!("project `{project}` not found"))?;
    let store_err = |e: anyhow::Error| format!("{e:#}");
    match (change, value) {
        (Change::RoleExtras { role, .. }, Captured::RoleExtras { extras }) => {
            env.projects.update_worker(project, role, |w| w.role = extras.clone()).map(|_| ()).map_err(store_err)
        }
        (Change::RoleModel { role, .. }, Captured::Model { model, effort }) => {
            env.projects.update_worker(project, role, |w| {
                w.model = model.clone();
                w.effort = effort.clone();
            })
            .map(|_| ())
            .map_err(store_err)
        }
        (Change::TypeDefault { type_id, .. }, Captured::Model { model, effort }) => {
            let c = Change::TypeDefault { type_id: type_id.clone(), model: model.clone(), effort: effort.clone() };
            patch_project(env, project, ProjectPatch { models: Some(models_patch(&c)?), ..Default::default() })
        }
        (Change::PrimeModel { .. }, Captured::Model { model, effort }) => {
            patch_project(env, project, ProjectPatch { prime_model: Some(model.clone().unwrap_or_default()), prime_effort: Some(effort.clone().unwrap_or_default()), ..Default::default() })
        }
        (Change::WorkerContext { .. }, Captured::Text { text }) => {
            patch_project(env, project, ProjectPatch { worker_context: Some(text.clone().unwrap_or_default()), ..Default::default() })
        }
        (Change::Pipeline { name, .. }, Captured::Pipeline { text, .. }) => match text {
            Some(t) => env.projects.save_pipeline(project, name, t).map(|_| ()).map_err(store_err),
            // No project copy: the shipped pipeline (if any) applies again.
            None => env.projects.delete_pipeline(project, name).map(|_| ()).map_err(store_err),
        },
        (Change::Setting { field, .. }, Captured::Setting { value }) => {
            let patch = setting_patch(*field, value, &p)?;
            patch_project(env, project, patch)
        }
        _ => Err("the change and the value don't belong together".into()),
    }
}

/// What a change writes.
fn target_value(change: &Change) -> Captured {
    match change {
        Change::RoleExtras { extras, .. } => Captured::RoleExtras { extras: extras.clone() },
        Change::RoleModel { model, effort, .. } | Change::TypeDefault { model, effort, .. } | Change::PrimeModel { model, effort } => {
            let clean = |s: &Option<String>| s.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
            Captured::Model { model: clean(model), effort: clean(effort) }
        }
        Change::WorkerContext { text } => Captured::Text { text: Some(text.trim().to_string()).filter(|t| !t.is_empty()) },
        Change::Pipeline { yaml, .. } => Captured::Pipeline { text: Some(yaml.clone()), built_in: false },
        Change::Setting { value, .. } => Captured::Setting { value: value.clone() },
        Change::Advice { .. } => Captured::None,
    }
}

/// Apply `change` to `project` if the target still holds `captured`. Returns the value it replaced
/// (`None` for a pipeline without a project copy) and the value now there.
pub fn apply(env: &Env, project: &str, change: &Change, captured: &Captured) -> Result<(Option<Captured>, Captured), String> {
    if change.is_advice() {
        return Err("advice can't be applied automatically".into());
    }
    let current = capture(env, project, change)?;
    // A shipped pipeline stays a shipped pipeline between submit and apply: `built_in` is part of the comparison.
    if &current != captured {
        return Err(format!("stale: {} changed since the report was written; nothing was overwritten", describe(change)));
    }
    validate(env, project, change)?;
    write(env, project, change, &target_value(change))?;
    let written = capture(env, project, change)?;
    let before = match current {
        Captured::Pipeline { text: None, .. } => None,
        other => Some(other),
    };
    Ok((before, written))
}

/// Undo an applied change: put `before` back (delete the project copy of a pipeline when `before` is
/// `None`), provided the target still holds `written`.
pub fn revert(env: &Env, project: &str, change: &Change, before: &Option<Captured>, written: &Captured) -> Result<(), String> {
    let current = capture(env, project, change)?;
    if &current != written {
        return Err(format!("stale: {} changed after the proposal was applied; nothing was overwritten", describe(change)));
    }
    let back = match (before, change) {
        (Some(b), _) => b.clone(),
        (None, Change::Pipeline { .. }) => Captured::Pipeline { text: None, built_in: false },
        (None, _) => return Err("nothing to restore".into()),
    };
    write(env, project, change, &back)
}

/// A short phrase for messages: what the change is about.
pub fn describe(change: &Change) -> String {
    match change {
        Change::RoleExtras { role, .. } => format!("the extra instructions of role `{role}`"),
        Change::RoleModel { role, .. } => format!("the model of role `{role}`"),
        Change::TypeDefault { type_id, .. } => format!("the project default for the `{type_id}` type"),
        Change::PrimeModel { .. } => "Prime's model".into(),
        Change::WorkerContext { .. } => "the project's worker_context".into(),
        Change::Pipeline { name, .. } => format!("pipeline `{name}`"),
        Change::Setting { field, .. } => format!("the setting {}", change_field(*field)),
        Change::Advice { .. } => "advice".into(),
    }
}

fn change_field(f: SettingField) -> &'static str {
    match f {
        SettingField::KnowledgeK => "knowledge.k",
        SettingField::KnowledgeAutoRecall => "knowledge.auto_recall",
        SettingField::ModelsSelection => "models.selection",
        SettingField::ModelsAllowed => "models.allowed",
    }
}

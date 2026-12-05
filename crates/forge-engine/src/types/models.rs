//! Model and effort settings: the allowed values, which model supports which effort, and the
//! per-project `models` setting. See docs/design/self-improvement.md section 2.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

// Source of the three lists below: the installed Claude Code CLI (`claude --help`): `--effort <level>`
// takes low, medium, high, xhigh or max; `--model` takes an alias ('fable', 'opus', 'sonnet', ...) or a
// full model name. Re-check them when Claude Code is upgraded.

/// Effort levels Claude Code's `--effort` accepts.
pub const EFFORT_LEVELS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
/// Model aliases Claude Code accepts for `--model`, cheapest first (the optimizer's default `allowed` list
/// is the first three: `fable` is a choice to make by hand).
pub const MODEL_ALIASES: &[&str] = &["haiku", "sonnet", "opus", "fable"];
/// The model value that means "let the advisor pick" (section 7). Valid for workers, type
/// defaults and pipeline nodes only.
pub const AUTO_MODEL: &str = "auto";

/// Which efforts a model supports: the first entry whose key equals the model or is a prefix of
/// it (alias or full id, matched case-insensitively). Models not listed support every level.
pub const EFFORT_SUPPORT: &[(&str, &[&str])] = &[
    ("haiku", &[]),
    ("claude-haiku", &[]),
    ("sonnet", &["low", "medium", "high"]),
    ("claude-sonnet", &["low", "medium", "high"]),
];

/// The efforts `model` supports (all levels for a model the table doesn't know).
pub fn supported_efforts(model: &str) -> Vec<&'static str> {
    let m = model.trim().to_ascii_lowercase();
    match EFFORT_SUPPORT.iter().find(|(k, _)| m == *k || m.starts_with(k)) {
        Some((_, e)) => e.to_vec(),
        None => EFFORT_LEVELS.to_vec(),
    }
}

/// Does `model` support `effort`?
pub fn effort_supported(model: &str, effort: &str) -> bool {
    supported_efforts(model).contains(&effort)
}

fn allowed_models() -> String {
    format!("{}, `{AUTO_MODEL}` or a full model id like claude-opus-4-5", MODEL_ALIASES.join(", "))
}

/// Normalise a model value: trimmed; empty = `None`. A model is an alias, `auto` (when
/// `allow_auto`) or a full id matching `^claude-[a-z0-9.-]+$`.
pub fn normalize_model(v: &str, allow_auto: bool) -> Result<Option<String>, String> {
    let v = v.trim();
    if v.is_empty() {
        return Ok(None);
    }
    let full_id = v.strip_prefix("claude-").is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-'));
    if MODEL_ALIASES.contains(&v) || full_id {
        return Ok(Some(v.to_string()));
    }
    if v == AUTO_MODEL {
        return if allow_auto { Ok(Some(v.to_string())) } else { Err(format!("model `{AUTO_MODEL}` is not allowed here (only roles, type defaults and pipeline nodes can use it)")) };
    }
    Err(format!("unknown model `{v}` (allowed: {})", allowed_models()))
}

/// May a role of this type or kind have the model `auto`? Knowledge writing (investigator) and the self-analysis
/// (optimizer) stay on fixed models (docs/design/self-improvement.md 7.1).
pub fn auto_allowed_for(type_id: Option<&str>, kind: Option<&str>) -> bool {
    use crate::types::knowledge::{KIND_INVESTIGATOR, KIND_OPTIMIZER};
    ![type_id, kind].into_iter().flatten().any(|k| k == KIND_INVESTIGATOR || k == KIND_OPTIMIZER)
}

/// Normalise an effort value: trimmed; empty = `None`.
pub fn normalize_effort(v: &str) -> Result<Option<String>, String> {
    let v = v.trim();
    if v.is_empty() {
        return Ok(None);
    }
    if EFFORT_LEVELS.contains(&v) {
        return Ok(Some(v.to_string()));
    }
    Err(format!("unknown effort `{v}` (allowed: {})", EFFORT_LEVELS.join(", ")))
}

/// Refuse a model/effort pair the model doesn't support (a pair only known when it is saved).
pub fn check_pair(model: Option<&str>, effort: Option<&str>) -> Result<(), String> {
    if let (Some(m), Some(e)) = (model, effort) {
        if m != AUTO_MODEL && !effort_supported(m, e) {
            let sup = supported_efforts(m);
            return Err(format!("effort `{e}` isn't supported by `{m}` (supported: {})", if sup.is_empty() { "none".to_string() } else { sup.join(", ") }));
        }
    }
    Ok(())
}

/// A model and/or effort choice.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelChoice {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// A floor for the model optimizer: it never chooses a model below this one (its place in `allowed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<String>,
}

/// The optimizer's mode for a project (section 7).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionMode {
    #[default]
    Off,
    Advise,
    Auto,
}

impl SelectionMode {
    pub fn parse(s: &str) -> Result<SelectionMode, String> {
        match s.trim() {
            "off" => Ok(SelectionMode::Off),
            "advise" => Ok(SelectionMode::Advise),
            "auto" => Ok(SelectionMode::Auto),
            o => Err(format!("unknown selection mode `{o}` (allowed: off, advise, auto)")),
        }
    }
}

/// Per-project settings (`Project::models`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelSettings {
    /// Per built-in type, the project's default (overrides the type's shipped model).
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub type_defaults: IndexMap<String, ModelChoice>,
    #[serde(default)]
    pub selection: SelectionMode,
    /// Models the optimizer may choose from, cheapest first.
    #[serde(default = "default_allowed")]
    pub allowed: Vec<String>,
}

fn default_allowed() -> Vec<String> {
    ["haiku", "sonnet", "opus"].iter().map(|s| s.to_string()).collect()
}

impl Default for ModelSettings {
    fn default() -> Self {
        ModelSettings { type_defaults: IndexMap::new(), selection: SelectionMode::Off, allowed: default_allowed() }
    }
}

impl ModelSettings {
    pub fn is_default(&self) -> bool {
        *self == ModelSettings::default()
    }
}

/// Where a resolved model came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelSource {
    Node,
    /// The role's own setting (the role is `Worker` in the code; the wire value is `role`).
    #[serde(rename = "role")]
    Worker,
    ProjectTypeDefault,
    Type,
    Default,
    Advisor,
}

/// The model and effort a turn runs with, and where each came from (`source` is the model's;
/// the effort follows the same chain).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelResolution {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub source: ModelSource,
    /// The effort was dropped because the model doesn't support it.
    pub effort_dropped: bool,
    /// The effort that was configured, before it was dropped for this model (the advisor may pick a model that supports it).
    pub configured_effort: Option<String>,
    /// The model was `auto` (resolved to the middle allowed model for now): the advisor may decide.
    pub auto: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_and_effort_validation() {
        assert_eq!(normalize_model(" opus ", false).unwrap().as_deref(), Some("opus"));
        assert_eq!(normalize_model("fable", false).unwrap().as_deref(), Some("fable"));
        assert_eq!(ModelSettings::default().allowed, vec!["haiku", "sonnet", "opus"]);
        assert_eq!(normalize_model("claude-opus-4-5", false).unwrap().as_deref(), Some("claude-opus-4-5"));
        assert_eq!(normalize_model("", false).unwrap(), None);
        assert!(normalize_model("gpt-4", false).is_err());
        assert!(normalize_model("claude-", false).is_err());
        assert!(normalize_model("claude-Opus", false).is_err());
        assert!(normalize_model("auto", false).is_err());
        assert_eq!(normalize_model("auto", true).unwrap().as_deref(), Some("auto"));
        assert_eq!(normalize_effort("high").unwrap().as_deref(), Some("high"));
        assert_eq!(normalize_effort("").unwrap(), None);
        let e = normalize_effort("turbo").unwrap_err();
        assert!(e.contains("low, medium, high, xhigh, max"), "{e}");
    }

    #[test]
    fn pair_compatibility() {
        assert!(check_pair(Some("opus"), Some("max")).is_ok());
        assert!(check_pair(Some("sonnet"), Some("high")).is_ok());
        assert!(check_pair(Some("claude-sonnet-4-5"), Some("max")).is_err());
        let e = check_pair(Some("haiku"), Some("high")).unwrap_err();
        assert!(e.contains("isn't supported by `haiku` (supported: none)"), "{e}");
        assert!(check_pair(Some("claude-future-9"), Some("max")).is_ok());
        assert!(check_pair(None, Some("max")).is_ok());
        assert!(check_pair(Some("auto"), Some("max")).is_ok());
    }
}

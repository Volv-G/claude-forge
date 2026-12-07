//! The project setting `app` (docs/screenshots.md, part B): how to start a throwaway instance of the
//! project's app for previews, UI checks and screenshots. Like `toolchain`, a leaf module: a serde
//! struct, its validation and patching, and the template scope of its commands.
//!
//! `start` builds nothing; it runs what is there and must listen on `{{ port }}` at `{{ host }}`.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const MAX_COMMAND_CHARS: usize = 4000;

/// Where an instance runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppCwd {
    /// The project's main workspace.
    Workspace,
    /// The caller's checkout: its execution's worktree (the workspace for Prime and main-workspace workers).
    #[default]
    Worktree,
}

impl AppCwd {
    pub fn as_str(self) -> &'static str {
        match self {
            AppCwd::Workspace => "workspace",
            AppCwd::Worktree => "worktree",
        }
    }
    pub fn parse(s: &str) -> Result<AppCwd, String> {
        match s {
            "workspace" => Ok(AppCwd::Workspace),
            "worktree" => Ok(AppCwd::Worktree),
            other => Err(format!("cwd must be \"workspace\" or \"worktree\", not {other:?}")),
        }
    }
}

fn d_ready_path() -> String {
    "/".into()
}
fn d_ready_timeout() -> u64 {
    60
}
fn d_seed_timeout() -> u64 {
    120
}
fn d_lifetime() -> u64 {
    30
}
fn d_max_instances() -> usize {
    2
}
fn is_d_ready_path(v: &String) -> bool {
    v == "/"
}
fn is_d_ready_timeout(v: &u64) -> bool {
    *v == 60
}
fn is_d_seed_timeout(v: &u64) -> bool {
    *v == 120
}
fn is_d_lifetime(v: &u64) -> bool {
    *v == 30
}
fn is_d_max_instances(v: &usize) -> bool {
    *v == 2
}
fn is_d_cwd(v: &AppCwd) -> bool {
    *v == AppCwd::Worktree
}

/// The project setting `app`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppSetting {
    /// Bash; must contain `{{ port }}`. `None`: the project defines no app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    /// GET must answer 2xx/3xx for the instance to be ready.
    #[serde(default = "d_ready_path", skip_serializing_if = "is_d_ready_path")]
    pub ready_path: String,
    #[serde(default = "d_ready_timeout", skip_serializing_if = "is_d_ready_timeout")]
    pub ready_timeout_secs: u64,
    /// Extra environment (templates allowed; `FORGE_*` allowed except the denylist).
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub env: IndexMap<String, String>,
    /// Bash, run once after ready; may use `{{ url }}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<String>,
    #[serde(default = "d_seed_timeout", skip_serializing_if = "is_d_seed_timeout")]
    pub seed_timeout_secs: u64,
    #[serde(default, skip_serializing_if = "is_d_cwd")]
    pub cwd: AppCwd,
    #[serde(default = "d_lifetime", skip_serializing_if = "is_d_lifetime")]
    pub max_lifetime_mins: u64,
    #[serde(default = "d_max_instances", skip_serializing_if = "is_d_max_instances")]
    pub max_instances: usize,
}

impl Default for AppSetting {
    fn default() -> Self {
        AppSetting {
            start: None,
            ready_path: d_ready_path(),
            ready_timeout_secs: d_ready_timeout(),
            env: IndexMap::new(),
            seed: None,
            seed_timeout_secs: d_seed_timeout(),
            cwd: AppCwd::default(),
            max_lifetime_mins: d_lifetime(),
            max_instances: d_max_instances(),
        }
    }
}

impl AppSetting {
    pub fn is_default(&self) -> bool {
        *self == AppSetting::default()
    }
}

/// Variables Forge sets for its own executions: an app instance must not get them (they would
/// let it act as a run). Plus any name containing `TOKEN` or `MCP`.
pub const DENIED_ENV: &[&str] = &[
    "FORGE_RUN_ID",
    "FORGE_EXECUTION_ID",
    "FORGE_PROJECT",
    "FORGE_WORKSPACE",
    "FORGE_WORKTREE",
    "FORGE_WORKTREE_PATH",
    "FORGE_WORKDIR",
    "FORGE_OUTPUTS_DIR",
    "FORGE_TOOLCHAIN",
    "FORGE_GRANT",
    "FORGE_PARSE_FILE",
];

/// Whether `name` may not be set in an app instance's environment.
pub fn env_denied(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    DENIED_ENV.contains(&up.as_str()) || up.starts_with("FORGE_CMD_") || up.contains("TOKEN") || up.contains("MCP")
}

/// The template scope of the commands and env values.
pub fn scope(port: u16, instance_id: &str, instance_dir: &str, cwd: &str) -> Value {
    json!({
        "port": port,
        "host": "127.0.0.1",
        "url": format!("http://127.0.0.1:{port}"),
        "instance": {"id": instance_id, "dir": instance_dir},
        "worktree": {"path": cwd},
    })
}

fn sample_scope() -> Value {
    scope(21000, "ai-00000000", "/i", "/w")
}

/// Check a whole `app` value.
pub fn validate(a: &AppSetting) -> Result<(), String> {
    let scope = sample_scope();
    if let Some(s) = &a.start {
        if !s.contains("{{ port }}") && !s.contains("{{port}}") {
            return Err("app.start must contain `{{ port }}` (the port Forge allocated)".into());
        }
        if s.chars().count() > MAX_COMMAND_CHARS {
            return Err(format!("app.start is too long (max {MAX_COMMAND_CHARS} characters)"));
        }
        forge_pipeline::template::render_str(s, &scope).map_err(|e| format!("app.start: {e}"))?;
    }
    if let Some(s) = &a.seed {
        if s.chars().count() > MAX_COMMAND_CHARS {
            return Err(format!("app.seed is too long (max {MAX_COMMAND_CHARS} characters)"));
        }
        forge_pipeline::template::render_str(s, &scope).map_err(|e| format!("app.seed: {e}"))?;
    }
    if !a.ready_path.starts_with('/') || a.ready_path.chars().any(|c| c.is_whitespace() || c.is_control()) || a.ready_path.len() > 500 {
        return Err("app.ready_path must be a path starting with `/`".into());
    }
    let range = |v: u64, lo: u64, hi: u64, what: &str| if (lo..=hi).contains(&v) { Ok(()) } else { Err(format!("app.{what} must be in {lo}..={hi}")) };
    range(a.ready_timeout_secs, 5, 300, "ready_timeout_secs")?;
    range(a.seed_timeout_secs, 5, 600, "seed_timeout_secs")?;
    range(a.max_lifetime_mins, 1, 480, "max_lifetime_mins")?;
    range(a.max_instances as u64, 1, 10, "max_instances")?;
    for (k, v) in &a.env {
        let ok = k.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !ok {
            return Err(format!("app.env: `{k}` is not a valid environment variable name"));
        }
        if env_denied(k) {
            return Err(format!("app.env: `{k}` can't be set for an app instance (Forge sets it for its own runs, or it looks like a credential)"));
        }
        forge_pipeline::template::render_str(v, &scope).map_err(|e| format!("app.env `{k}`: {e}"))?;
    }
    Ok(())
}

const FIELDS: &[&str] = &["start", "ready_path", "ready_timeout_secs", "env", "seed", "seed_timeout_secs", "cwd", "max_lifetime_mins", "max_instances"];

/// Apply a patch: every field optional; `start`/`seed`: `""` clears; `env` replaces the map;
/// `null` resets a field to its default. Validates the result.
pub fn apply_patch(cur: &AppSetting, v: &Value) -> Result<AppSetting, String> {
    let o = v.as_object().ok_or("app must be an object {start?, ready_path?, env?, seed?, cwd?, …}")?;
    if let Some(k) = o.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(format!("app: unknown field `{k}` (fields: {})", FIELDS.join(", ")));
    }
    let d = AppSetting::default();
    let mut out = cur.clone();
    let text = |k: &str| -> Result<Option<Option<String>>, String> {
        match o.get(k) {
            None => Ok(None),
            Some(Value::Null) => Ok(Some(None)),
            Some(Value::String(s)) => Ok(Some((!s.trim().is_empty()).then(|| s.trim().to_string()))),
            Some(_) => Err(format!("app.{k} must be a string (\"\" clears it)")),
        }
    };
    let num = |k: &str| -> Result<Option<Option<u64>>, String> {
        match o.get(k) {
            None => Ok(None),
            Some(Value::Null) => Ok(Some(None)),
            Some(x) => x.as_u64().map(|n| Some(Some(n))).ok_or_else(|| format!("app.{k} must be a whole number")),
        }
    };
    if let Some(s) = text("start")? {
        out.start = s;
    }
    if let Some(s) = text("seed")? {
        out.seed = s;
    }
    if let Some(s) = text("ready_path")? {
        out.ready_path = s.unwrap_or(d.ready_path.clone());
    }
    if let Some(n) = num("ready_timeout_secs")? {
        out.ready_timeout_secs = n.unwrap_or(d.ready_timeout_secs);
    }
    if let Some(n) = num("seed_timeout_secs")? {
        out.seed_timeout_secs = n.unwrap_or(d.seed_timeout_secs);
    }
    if let Some(n) = num("max_lifetime_mins")? {
        out.max_lifetime_mins = n.unwrap_or(d.max_lifetime_mins);
    }
    if let Some(n) = num("max_instances")? {
        out.max_instances = n.map(|n| n as usize).unwrap_or(d.max_instances);
    }
    match o.get("cwd") {
        None => {}
        Some(Value::Null) => out.cwd = d.cwd,
        Some(Value::String(s)) => out.cwd = AppCwd::parse(s).map_err(|e| format!("app.{e}"))?,
        Some(_) => return Err("app.cwd must be \"workspace\" or \"worktree\"".into()),
    }
    match o.get("env") {
        None => {}
        Some(Value::Null) => out.env.clear(),
        Some(Value::Object(e)) => {
            out.env = e
                .iter()
                .map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())).ok_or_else(|| format!("app.env.{k} must be a string")))
                .collect::<Result<_, _>>()?;
        }
        Some(_) => return Err("app.env must be an object {NAME: value}".into()),
    }
    validate(&out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_serialize_to_nothing() {
        let a = AppSetting::default();
        assert!(a.is_default());
        assert_eq!(serde_json::to_value(&a).unwrap(), json!({}));
        let b: AppSetting = serde_json::from_value(json!({"start": "x {{ port }}"})).unwrap();
        assert_eq!((b.ready_path.as_str(), b.max_instances, b.cwd), ("/", 2, AppCwd::Worktree));
    }

    #[test]
    fn patches_merge_validate_and_clear() {
        let a = apply_patch(&AppSetting::default(), &json!({"start": " serve --port {{ port }} ", "ready_path": "/api/health", "cwd": "workspace", "env": {"FORGE_KNOWLEDGE_MODEL_DIR": "{{ instance.dir }}/x"}})).unwrap();
        assert_eq!(a.start.as_deref(), Some("serve --port {{ port }}"));
        assert_eq!(a.cwd, AppCwd::Workspace);
        assert_eq!(serde_json::to_value(&a).unwrap()["ready_path"], "/api/health");
        let a = apply_patch(&a, &json!({"start": "", "cwd": null, "env": null})).unwrap();
        assert!(a.start.is_none() && a.env.is_empty() && a.cwd == AppCwd::Worktree);
        assert_eq!(apply_patch(&a, &json!({"max_instances": null})).unwrap().max_instances, 2);
    }

    #[test]
    fn invalid_values_name_the_field() {
        for (patch, needle) in [
            (json!({"start": "serve"}), "{{ port }}"),
            (json!({"start": "serve {{ port }} {{ nope.x"}), "app.start"),
            (json!({"ready_path": "health"}), "ready_path"),
            (json!({"ready_timeout_secs": 1}), "ready_timeout_secs"),
            (json!({"max_lifetime_mins": 1000}), "max_lifetime_mins"),
            (json!({"max_instances": 0}), "max_instances"),
            (json!({"cwd": "home"}), "cwd"),
            (json!({"env": {"FORGE_RUN_ID": "x"}}), "FORGE_RUN_ID"),
            (json!({"env": {"FORGE_CMD_TEST": "x"}}), "FORGE_CMD_TEST"),
            (json!({"env": {"GITHUB_TOKEN": "x"}}), "GITHUB_TOKEN"),
            (json!({"env": {"MY_MCP_URL": "x"}}), "MY_MCP_URL"),
            (json!({"env": {"1BAD": "x"}}), "1BAD"),
            (json!({"bogus": 1}), "bogus"),
        ] {
            let e = apply_patch(&AppSetting::default(), &patch).unwrap_err();
            assert!(e.contains(needle), "{patch}: {e}");
        }
        // Other FORGE_* names are fine (a Forge started as the app needs them).
        assert!(apply_patch(&AppSetting::default(), &json!({"env": {"FORGE_DEMO_STATE": "{{ instance.dir }}/s"}})).is_ok());
    }

    #[test]
    fn the_scope_renders_the_templates() {
        let s = scope(21005, "ai-1", "/data/instances/ai-1", "/w");
        let out = forge_pipeline::template::render_str(
            "serve --host {{ host }} --port {{ port }} {{ url }} {{ instance.id }} {{ instance.dir }} {{ worktree.path }}",
            &s,
        )
        .unwrap();
        assert_eq!(out, "serve --host 127.0.0.1 --port 21005 http://127.0.0.1:21005 ai-1 /data/instances/ai-1 /w");
    }
}

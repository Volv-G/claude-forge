//! A project's toolchain commands (build, test, lint, format, typecheck), its extra env and an
//! optional wrapper for the heavy steps; and a deterministic detector that fills in what the
//! settings leave out, per ecosystem, from the files at the repository root. No processes run,
//! no agent is asked. docs/design/pipeline-library.md, section 3.
//!
//! A leaf module: it knows nothing of projects, runs or the engine.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

/// The command keys, in display order.
/// `test` is what a loop runs every round (ideally only what the change touches); `test_full` is
/// the complete suite, run once at the end. The detector never fills `test_full`: unset, the
/// pipelines use `test` for it.
pub const COMMAND_KEYS: [&str; 6] = ["build", "test", "test_full", "lint", "format", "typecheck"];

/// The longest command (and wrapper) text.
pub const MAX_COMMAND_CHARS: usize = 2000;

/// The project setting `toolchain`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Toolchain {
    /// Per key: absent = auto-detect, `""` = explicitly none, otherwise a bash command.
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub commands: IndexMap<String, String>,
    /// Env vars for every run of the project (templates over `{{ worktree.* }}`; `FORGE_*` reserved).
    /// `worktree_env` wins where both set a variable.
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub env: IndexMap<String, String>,
    /// Wraps the `build` and `test` commands of settings or detection; must contain
    /// `{{ command }}`, which becomes the command single-quoted for bash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_wrapper: Option<String>,
}

impl Toolchain {
    pub fn is_default(&self) -> bool {
        self.commands.is_empty() && self.env.is_empty() && self.test_wrapper.is_none()
    }
}

/// Check a whole toolchain value.
pub fn validate(t: &Toolchain) -> Result<(), String> {
    for (k, v) in &t.commands {
        if !COMMAND_KEYS.contains(&k.as_str()) {
            return Err(format!("toolchain.commands: unknown key `{k}` (keys: {})", COMMAND_KEYS.join(", ")));
        }
        if v.chars().count() > MAX_COMMAND_CHARS {
            return Err(format!("toolchain.commands.{k} is too long (max {MAX_COMMAND_CHARS} characters)"));
        }
    }
    let scope = sample_scope();
    for (k, v) in &t.env {
        let ok = k.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !ok {
            return Err(format!("toolchain.env: `{k}` is not a valid environment variable name"));
        }
        if k.starts_with("FORGE_") {
            return Err(format!("toolchain.env: `{k}`: names starting with FORGE_ are reserved"));
        }
        forge_pipeline::template::render_str(v, &scope).map_err(|e| format!("toolchain.env `{k}`: {e}"))?;
    }
    if let Some(w) = &t.test_wrapper {
        if !w.contains("{{ command }}") {
            return Err("toolchain.test_wrapper must contain `{{ command }}` (where the command goes)".into());
        }
        if w.chars().count() > MAX_COMMAND_CHARS {
            return Err(format!("toolchain.test_wrapper is too long (max {MAX_COMMAND_CHARS} characters)"));
        }
    }
    Ok(())
}

fn sample_scope() -> Value {
    serde_json::json!({"worktree": {"id": "w/n", "name": "n", "worker": "w", "slug": "w-n", "path": "/p"}})
}

/// Apply a patch `{commands?: {<key>: string | null}, env?: {...}, test_wrapper?: string}`:
/// `commands` is merged (`null` removes a key: back to auto-detect), `env` replaces the map,
/// `test_wrapper: ""` clears it. Validates the result.
pub fn apply_patch(cur: &Toolchain, v: &Value) -> Result<Toolchain, String> {
    let o = v.as_object().ok_or("toolchain must be an object {commands?, env?, test_wrapper?}")?;
    if let Some(k) = o.keys().find(|k| !["commands", "env", "test_wrapper"].contains(&k.as_str())) {
        return Err(format!("toolchain: unknown field `{k}`"));
    }
    let mut out = cur.clone();
    if let Some(c) = o.get("commands") {
        let c = c.as_object().ok_or("toolchain.commands must be an object {<key>: command | null}")?;
        for (k, v) in c {
            match v {
                Value::Null => {
                    out.commands.shift_remove(k);
                }
                Value::String(s) => {
                    out.commands.insert(k.clone(), s.trim().to_string());
                }
                _ => return Err(format!("toolchain.commands.{k} must be a string (\"\" = none) or null (auto-detect)")),
            }
        }
        // Keep the display order.
        out.commands.sort_by(|a, _, b, _| key_rank(a).cmp(&key_rank(b)));
    }
    if let Some(e) = o.get("env") {
        let e = e.as_object().ok_or("toolchain.env must be an object {NAME: value}")?;
        out.env = e.iter().map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())).ok_or_else(|| format!("toolchain.env.{k} must be a string"))).collect::<Result<_, _>>()?;
    }
    if let Some(w) = o.get("test_wrapper") {
        let w = w.as_str().ok_or("toolchain.test_wrapper must be a string (\"\" clears it)")?.trim();
        out.test_wrapper = (!w.is_empty()).then(|| w.to_string());
    }
    validate(&out)?;
    Ok(out)
}

fn key_rank(k: &str) -> usize {
    COMMAND_KEYS.iter().position(|c| *c == k).unwrap_or(COMMAND_KEYS.len())
}

/// What the detector found at a repository root.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Detected {
    /// `cargo`, `npm`, `pnpm`, `yarn`, `python`, `go`, `dotnet`, `gradle`, `maven`, `make`.
    pub ecosystem: Option<&'static str>,
    /// Per key, the detected command (keys without one are absent).
    pub commands: IndexMap<String, String>,
}

fn exists(dir: &Path, f: &str) -> bool {
    dir.join(f).exists()
}

fn read(dir: &Path, f: &str) -> String {
    std::fs::read_to_string(dir.join(f)).unwrap_or_default()
}

/// The targets of a Makefile (`name:` at the start of a line, not `.PHONY` or variables).
fn make_targets(text: &str) -> Vec<String> {
    text.lines()
        .filter(|l| !l.starts_with(['\t', ' ', '#', '.']))
        .filter_map(|l| l.split_once(':'))
        .filter(|(_, rest)| !rest.starts_with('=')) // `X := y` is a variable
        .flat_map(|(targets, _)| targets.split_whitespace())
        .filter(|t| t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .map(str::to_string)
        .collect()
}

/// Detect the commands of the repository at `dir` (its root only). The first matching
/// ecosystem wins: cargo, package.json, python, go, dotnet, gradle, maven, make.
pub fn detect(dir: &Path) -> Detected {
    let mut c: IndexMap<String, String> = IndexMap::new();
    let mut set = |k: &str, v: String| {
        c.insert(k.to_string(), v);
    };
    let eco: Option<&'static str> = if exists(dir, "Cargo.toml") {
        set("build", "cargo build --workspace --tests".into());
        set("test", "cargo test --workspace".into());
        set("lint", "cargo clippy --workspace --all-targets".into());
        set("format", "cargo fmt --all".into());
        set("typecheck", "cargo check --workspace --tests".into());
        Some("cargo")
    } else if exists(dir, "package.json") {
        let pm = if exists(dir, "pnpm-lock.yaml") {
            "pnpm"
        } else if exists(dir, "yarn.lock") {
            "yarn"
        } else {
            "npm"
        };
        let pkg: Value = serde_json::from_str(&read(dir, "package.json")).unwrap_or(Value::Null);
        let script = |n: &str| pkg.get("scripts").and_then(|s| s.get(n)).and_then(Value::as_str).map(str::to_string);
        if script("build").is_some() {
            set("build", format!("{pm} run build"));
        }
        if script("test").is_some_and(|t| !t.contains("no test specified")) {
            set("test", format!("{pm} test"));
        }
        if script("lint").is_some() {
            set("lint", format!("{pm} run lint"));
        }
        if script("format").is_some() {
            set("format", format!("{pm} run format"));
        }
        if script("typecheck").is_some() {
            set("typecheck", format!("{pm} run typecheck"));
        } else if exists(dir, "tsconfig.json") {
            set("typecheck", format!("{pm} exec tsc --noEmit"));
        }
        Some(pm)
    } else if ["pyproject.toml", "setup.py", "pytest.ini", "tox.ini"].iter().any(|f| exists(dir, f)) || has_requirements(dir) {
        let run = if exists(dir, "uv.lock") {
            "uv run "
        } else if exists(dir, "poetry.lock") {
            "poetry run "
        } else {
            ""
        };
        let pyproject = read(dir, "pyproject.toml");
        set("test", format!("{run}python -m pytest"));
        let ruff = pyproject.contains("[tool.ruff") || exists(dir, "ruff.toml") || exists(dir, ".ruff.toml");
        if ruff {
            set("lint", format!("{run}ruff check ."));
            set("format", format!("{run}ruff format ."));
        } else if pyproject.contains("[tool.black") {
            set("format", format!("{run}black ."));
        }
        if pyproject.contains("[tool.mypy") || exists(dir, "mypy.ini") {
            set("typecheck", format!("{run}mypy ."));
        }
        Some("python")
    } else if exists(dir, "go.mod") {
        set("build", "go build ./...".into());
        set("test", "go test ./...".into());
        set("lint", "go vet ./...".into());
        set("format", "gofmt -w .".into());
        Some("go")
    } else if root_file_with_ext(dir, &["sln", "csproj"]) {
        set("build", "dotnet build".into());
        set("test", "dotnet test".into());
        set("format", "dotnet format".into());
        Some("dotnet")
    } else if exists(dir, "gradlew") || exists(dir, "build.gradle") || exists(dir, "build.gradle.kts") {
        let g = if exists(dir, "gradlew") { "./gradlew" } else { "gradle" };
        set("build", format!("{g} assemble"));
        set("test", format!("{g} test"));
        Some("gradle")
    } else if exists(dir, "pom.xml") {
        set("build", "mvn -q -DskipTests package".into());
        set("test", "mvn -q test".into());
        Some("maven")
    } else if exists(dir, "Makefile") {
        let targets = make_targets(&read(dir, "Makefile"));
        let has = |t: &str| targets.iter().any(|x| x == t);
        if has("build") {
            set("build", "make build".into());
        } else if has("all") {
            set("build", "make".into());
        }
        if has("test") {
            set("test", "make test".into());
        }
        if has("lint") {
            set("lint", "make lint".into());
        }
        if has("format") {
            set("format", "make format".into());
        } else if has("fmt") {
            set("format", "make fmt".into());
        }
        Some("make")
    } else {
        None
    };
    Detected { ecosystem: eco, commands: c }
}

fn has_requirements(dir: &Path) -> bool {
    std::fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
        let n = e.file_name().to_string_lossy().to_string();
        n.starts_with("requirements") && n.ends_with(".txt")
    })
}

fn root_file_with_ext(dir: &Path, exts: &[&str]) -> bool {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| e.path().is_file() && e.path().extension().and_then(|x| x.to_str()).is_some_and(|x| exts.contains(&x.to_ascii_lowercase().as_str())))
}

/// Quote `s` for bash in single quotes (`'` becomes `'\''`).
pub fn bash_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Put `command` into the wrapper: `{{ command }}` becomes the single-quoted command.
pub fn wrap(wrapper: &str, command: &str) -> String {
    wrapper.replace("{{ command }}", &bash_quote(command))
}

/// Where an effective command came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Setting,
    Detected,
    None,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EffectiveCommand {
    pub key: &'static str,
    /// The command nodes get (wrapped where the wrapper applies); `None`: no command.
    pub command: Option<String>,
    pub source: Source,
    /// The `test_wrapper` was applied.
    pub wrapped: bool,
}

/// The commands and env a run of the project gets.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EffectiveToolchain {
    pub commands: Vec<EffectiveCommand>,
    /// The detected ecosystem (also when every command comes from settings).
    pub ecosystem: Option<&'static str>,
    /// `toolchain.env`, expanded.
    pub env: Vec<(String, String)>,
}

impl EffectiveToolchain {
    pub fn command(&self, key: &str) -> Option<&str> {
        self.commands.iter().find(|c| c.key == key).and_then(|c| c.command.as_deref())
    }

    /// `FORGE_CMD_BUILD` … (empty when none), `FORGE_TOOLCHAIN`, then `toolchain.env`.
    pub fn run_env(&self) -> Vec<(String, String)> {
        let mut env: Vec<(String, String)> = self.commands.iter().map(|c| (format!("FORGE_CMD_{}", c.key.to_ascii_uppercase()), c.command.clone().unwrap_or_default())).collect();
        let all_settings = self.commands.iter().all(|c| c.source != Source::Detected);
        let label = match (self.ecosystem, all_settings) {
            (Some(e), false) => e,
            _ => "settings",
        };
        env.push(("FORGE_TOOLCHAIN".into(), label.into()));
        env.extend(self.env.iter().cloned());
        env
    }

    /// One log line: "toolchain: test = `…` (setting), build = `…` (detected: cargo), lint: none".
    pub fn log_line(&self) -> String {
        let parts: Vec<String> = self
            .commands
            .iter()
            .map(|c| match (&c.command, c.source) {
                (None, _) | (_, Source::None) => format!("{}: none", c.key),
                (Some(cmd), Source::Setting) => format!("{} = `{cmd}` (setting{})", c.key, if c.wrapped { ", wrapped" } else { "" }),
                (Some(cmd), Source::Detected) => format!("{} = `{cmd}` (detected: {}{})", c.key, self.ecosystem.unwrap_or("?"), if c.wrapped { ", wrapped" } else { "" }),
            })
            .collect();
        format!("toolchain: {}", parts.join(", "))
    }
}

/// The effective toolchain of `settings` in the repository at `dir`: per key a setting wins
/// (`""` = none), else detection fills it in; the wrapper wraps `build` and `test`; `env` is
/// rendered with `scope` (`{{ worktree.* }}`).
pub fn effective(settings: &Toolchain, dir: &Path, scope: &Value) -> Result<EffectiveToolchain, String> {
    let detected = detect(dir);
    let commands = COMMAND_KEYS
        .iter()
        .map(|key| {
            let (cmd, source) = match settings.commands.get(*key) {
                Some(s) if s.trim().is_empty() => (None, Source::None),
                Some(s) => (Some(s.clone()), Source::Setting),
                None => match detected.commands.get(*key) {
                    Some(d) => (Some(d.clone()), Source::Detected),
                    None => (None, Source::None),
                },
            };
            let wrapper = settings.test_wrapper.as_deref().filter(|_| matches!(*key, "build" | "test" | "test_full"));
            match (cmd, wrapper) {
                (Some(c), Some(w)) => EffectiveCommand { key, command: Some(wrap(w, &c)), source, wrapped: true },
                (c, _) => EffectiveCommand { key, command: c, source, wrapped: false },
            }
        })
        .collect();
    let mut env = Vec::new();
    for (k, tpl) in &settings.env {
        let v = forge_pipeline::template::render_str(tpl, scope).map_err(|e| format!("toolchain.env `{k}`: {e}"))?;
        env.push((k.clone(), v));
    }
    Ok(EffectiveToolchain { commands, ecosystem: detected.ecosystem, env })
}

#[cfg(test)]
mod tests;

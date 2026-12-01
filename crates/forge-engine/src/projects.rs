//! Projects: a workspace run by a Prime agent, with permanent workers, its own
//! pipelines, its runs and a chat.
//!
//! Layout under `<data-dir>/projects/<id>/`: `project.json`, `pipelines/*.yaml`,
//! `chat.jsonl` (see [`crate::chat`]) and `mcp.json` (Prime's MCP config).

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    #[serde(default)]
    pub disallowed_tools: Vec<String>,
    /// Short tags saying what the worker is dedicated to (see [normalize_labels]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// Claude Code session to resume; `None` until the worker first ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Working directory, fixed on first use: sessions are stored per directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<DateTime<Utc>>,
    /// Runtime only: currently running in some node.
    #[serde(default, skip_deserializing)]
    pub busy: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrimeInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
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
}

fn default_can_edit() -> bool {
    true
}

impl Default for PrimeInfo {
    fn default() -> Self {
        PrimeInfo { session_id: None, model: None, fork_from: None, resumed_from: None, can_edit: true }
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
}

/// Defaults for a worker created implicitly by the first node that uses it.
#[derive(Debug, Clone, Default)]
pub struct WorkerDefaults {
    pub role: String,
    pub model: Option<String>,
    pub permission_mode: Option<String>,
    pub allowed_tools: Vec<String>,
    pub disallowed_tools: Vec<String>,
    /// None: keep the worker's labels (none for a new worker); Some(vec![]) clears them.
    pub labels: Option<Vec<String>>,
}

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

/// A project's stored state changed (`reason`: `workers`, `pipelines` or `settings`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectChange {
    pub project: String,
    pub reason: &'static str,
}

fn worker_key(project: &str, worker: &str) -> String {
    format!("{project}/{worker}")
}

/// Names usable as ids/file names: `[a-z0-9_-]`, 1..=64 chars, starting alphanumeric.
pub fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn slugify(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').chars().take(48).collect::<String>();
    if out.is_empty() {
        "project".into()
    } else {
        out
    }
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
                Ok(p) => projects.push(p),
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

    fn notify(&self, project: &str, reason: &'static str) {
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
            w.busy = busy.contains(&worker_key(&p.id, &w.name));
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
        let dir = self.dir(&p.id);
        std::fs::create_dir_all(dir.join("pipelines"))?;
        let tmp = dir.join("project.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(p)?)?;
        std::fs::rename(&tmp, dir.join("project.json"))?;
        Ok(())
    }

    pub fn create(&self, name: &str, description: Option<String>, workspace: &Path, created_by: Option<String>) -> Result<Project> {
        let name = name.trim();
        anyhow::ensure!(!name.is_empty(), "project name is required");
        let mut projects = self.projects.write().unwrap();
        let base = slugify(name);
        let mut id = base.clone();
        let mut n = 2;
        while projects.contains_key(&id) || self.dir(&id).exists() {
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
        };
        self.save(&p)?;
        projects.insert(id, p.clone());
        Ok(p)
    }

    /// Apply `f` and persist. Returns the updated project.
    pub fn update(&self, id: &str, f: impl FnOnce(&mut Project)) -> Result<Project> {
        let mut projects = self.projects.write().unwrap();
        let p = projects.get_mut(id).with_context(|| format!("project `{id}` not found"))?;
        let before = p.clone();
        f(p);
        let mut reason = None;
        if *p != before {
            if let Err(e) = self.save(p) {
                *p = before;
                return Err(e);
            }
            reason = Some(if p.workers != before.workers { "workers" } else { "settings" });
        }
        let p = p.clone();
        drop(projects);
        if let Some(r) = reason {
            self.notify(id, r);
        }
        Ok(self.with_runtime_state(p))
    }

    /// Remove a project from the index; its directory is renamed (kept on disk).
    pub fn delete(&self, id: &str) -> Result<()> {
        let mut projects = self.projects.write().unwrap();
        anyhow::ensure!(projects.contains_key(id), "project `{id}` not found");
        let target = self.root.join(format!(".deleted-{id}-{}", Utc::now().format("%Y%m%d%H%M%S")));
        std::fs::rename(self.dir(id), &target).with_context(|| format!("moving project dir to {}", target.display()))?;
        projects.shift_remove(id);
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

    /// Get a worker, creating it from `defaults` if it doesn't exist yet.
    pub fn ensure_worker(&self, project: &str, name: &str, defaults: WorkerDefaults) -> Result<Worker> {
        anyhow::ensure!(valid_name(name), "worker name must be lowercase letters, digits, `-` or `_`");
        let labels = normalize_labels(&defaults.labels.unwrap_or_default())?;
        let p = self.update(project, |p| {
            p.workers.entry(name.to_string()).or_insert_with(|| Worker {
                name: name.to_string(),
                role: defaults.role,
                model: defaults.model,
                permission_mode: defaults.permission_mode,
                allowed_tools: defaults.allowed_tools,
                disallowed_tools: defaults.disallowed_tools,
                labels,
                session_id: None,
                cwd: None,
                created_at: Utc::now(),
                last_used_at: None,
                busy: false,
            });
        })?;
        Ok(p.workers[name].clone())
    }

    /// Create or redefine a worker. Its memory (session) is kept.
    pub fn define_worker(&self, project: &str, def: WorkerDefaults, name: &str) -> Result<Worker> {
        anyhow::ensure!(valid_name(name), "worker name must be lowercase letters, digits, `-` or `_`");
        let labels = def.labels.as_deref().map(normalize_labels).transpose()?;
        let p = self.update(project, |p| {
            let w = p.workers.entry(name.to_string()).or_insert_with(|| Worker {
                name: name.to_string(),
                role: String::new(),
                model: None,
                permission_mode: None,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                labels: vec![],
                session_id: None,
                cwd: None,
                created_at: Utc::now(),
                last_used_at: None,
                busy: false,
            });
            w.role = def.role;
            w.model = def.model;
            w.permission_mode = def.permission_mode;
            w.allowed_tools = def.allowed_tools;
            w.disallowed_tools = def.disallowed_tools;
            if let Some(l) = labels {
                w.labels = l;
            }
        })?;
        Ok(p.workers[name].clone())
    }

    /// Replace a worker's labels (normalised; errors if invalid or the worker is unknown).
    pub fn set_worker_labels(&self, project: &str, name: &str, labels: &[String]) -> Result<Worker> {
        let labels = normalize_labels(labels)?;
        self.update_worker(project, name, |w| w.labels = labels)
    }

    pub fn update_worker(&self, project: &str, name: &str, f: impl FnOnce(&mut Worker)) -> Result<Worker> {
        let mut found = false;
        let p = self.update(project, |p| {
            if let Some(w) = p.workers.get_mut(name) {
                found = true;
                f(w);
            }
        })?;
        anyhow::ensure!(found, "worker `{name}` not found");
        Ok(p.workers[name].clone())
    }

    pub fn remove_worker(&self, project: &str, name: &str) -> Result<()> {
        anyhow::ensure!(!self.is_worker_busy(project, name), "worker `{name}` is busy");
        let mut found = false;
        self.update(project, |p| found = p.workers.shift_remove(name).is_some())?;
        anyhow::ensure!(found, "worker `{name}` not found");
        Ok(())
    }

    /// Serializes use of one worker (a session can't run twice at once).
    pub fn worker_lock(&self, project: &str, worker: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.worker_locks.lock().unwrap().entry(worker_key(project, worker)).or_default().clone()
    }

    pub fn set_worker_busy(&self, project: &str, worker: &str, busy: bool) {
        let key = worker_key(project, worker);
        let changed = {
            let mut set = self.busy_workers.lock().unwrap();
            if busy {
                set.insert(key)
            } else {
                set.remove(&key)
            }
        };
        if changed {
            self.notify(project, "workers");
        }
    }

    pub fn is_worker_busy(&self, project: &str, worker: &str) -> bool {
        self.busy_workers.lock().unwrap().contains(&worker_key(project, worker))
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
        store.update_worker("demo", "coder", |w| w.session_id = Some("s1".into())).unwrap();
        // reopen from disk
        let store = ProjectStore::open(&dir).unwrap();
        assert_eq!(store.get("demo").unwrap().workers["coder"].session_id.as_deref(), Some("s1"));
        store.save_pipeline("demo", "loop", "name: loop\nnodes: {}\n").unwrap();
        assert!(store.pipelines_dir("demo").join("loop.yaml").is_file());
        assert!(store.save_pipeline("demo", "../evil", "x").is_err());
        store.delete("demo-2").unwrap();
        assert!(store.get("demo-2").is_none());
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
        let def = |labels: Option<Vec<String>>| WorkerDefaults { role: "r".into(), labels, ..Default::default() };
        let w = store.define_worker("demo", def(Some(vec![" a ".into(), "A".into(), "b".into()])), "coder").unwrap();
        assert_eq!(w.labels, ["a", "b"]);
        // No labels given: kept.
        assert_eq!(store.define_worker("demo", def(None), "coder").unwrap().labels, ["a", "b"]);
        // Invalid labels leave the worker untouched.
        assert!(store.define_worker("demo", def(Some(vec!["x".repeat(41)])), "coder").is_err());
        assert_eq!(store.get("demo").unwrap().workers["coder"].labels, ["a", "b"]);
        // set_worker_labels, unknown worker, then explicit clear.
        assert_eq!(store.set_worker_labels("demo", "coder", &["c".to_string()]).unwrap().labels, ["c"]);
        assert!(store.set_worker_labels("demo", "nobody", &[]).is_err());
        assert!(store.define_worker("demo", def(Some(vec![])), "coder").unwrap().labels.is_empty());
        // Empty labels aren't written (old project.json files stay valid both ways).
        let json = serde_json::to_value(&store.get("demo").unwrap().workers["coder"]).unwrap();
        assert!(json.get("labels").is_none());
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
        store.set_worker_busy("demo", "coder", true);
        store.set_worker_busy("demo", "coder", true);
        assert_eq!(rx.try_recv().unwrap(), ev("workers"));
        assert!(rx.try_recv().is_err());
        store.update("demo", |p| p.archived_at = Some(Utc::now())).unwrap();
        assert_eq!(rx.try_recv().unwrap(), ev("settings"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

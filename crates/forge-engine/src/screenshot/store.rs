//! Stored screenshots: one PNG per shot plus an append-only `shots.jsonl`, in one of three scopes
//! (a run, a project's chat, the overseer). Quotas are counted from `shots.jsonl`; failed captures
//! are never stored and don't count.
//!
//! A plain struct over paths: it knows where runs and project chats live, nothing of the engine.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Where a shot belongs.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ShotScope {
    /// Made by an agent of a run (`/mcp-human`).
    Run(String),
    /// Made by Prime or a REST caller of a project.
    Project(String),
    /// Made by the overseer.
    Overseer,
}

pub const OVERSEER_SCOPE: &str = "_overseer";

impl ShotScope {
    /// `run:<id>`, `<project id>` or `_overseer` (pin refs and metadata use it).
    pub fn key(&self) -> String {
        match self {
            ShotScope::Run(id) => format!("run:{id}"),
            ShotScope::Project(id) => id.clone(),
            ShotScope::Overseer => OVERSEER_SCOPE.into(),
        }
    }

    pub fn parse(key: &str) -> ShotScope {
        if let Some(id) = key.strip_prefix("run:") {
            ShotScope::Run(id.to_string())
        } else if key == OVERSEER_SCOPE {
            ShotScope::Overseer
        } else {
            ShotScope::Project(key.to_string())
        }
    }

    /// The URL path (below `/api`) of a shot's image.
    pub fn image_url(&self, id: &str) -> String {
        match self {
            ShotScope::Run(run) => format!("api/runs/{run}/screenshots/{id}.png"),
            ShotScope::Project(p) => format!("api/projects/{p}/screenshots/{id}.png"),
            ShotScope::Overseer => format!("api/overseer/screenshots/{id}.png"),
        }
    }
}

/// What a shot shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ShotTarget {
    Route { route: String },
    Instance { instance: String, path: String },
}

impl ShotTarget {
    pub fn label(&self) -> String {
        match self {
            ShotTarget::Route { route } => route.clone(),
            ShotTarget::Instance { instance, path } => format!("{instance}{path}"),
        }
    }
}

/// One stored screenshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShotMeta {
    pub id: String,
    pub created_at: DateTime<Utc>,
    /// `prime`, `overseer`, `agent:<worker or node>`, or the REST username.
    pub by: String,
    /// The scope key (`run:<id>`, a project id, `_overseer`).
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_id: Option<String>,
    /// Prime and overseer: the chat turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u64>,
    /// REST captures (they count against the daily quota).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rest: bool,
    pub target: ShotTarget,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked: Vec<String>,
}

/// What a caller gives to store a shot (the store assigns id and time).
#[derive(Debug, Clone)]
pub struct NewShot {
    pub by: String,
    pub exec_id: Option<String>,
    pub turn: Option<u64>,
    pub rest: bool,
    pub target: ShotTarget,
    pub width: u32,
    pub height: u32,
    pub title: Option<String>,
    pub blocked: Vec<String>,
}

/// The quotas: per execution or chat turn, per run, per project scope and UTC day (REST).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quotas {
    pub per_exec_or_turn: usize,
    pub per_run: usize,
    pub per_day_rest: usize,
}

impl Default for Quotas {
    fn default() -> Self {
        Quotas { per_exec_or_turn: 20, per_run: 100, per_day_rest: 200 }
    }
}

pub struct ShotStore {
    data_dir: PathBuf,
    quotas: Quotas,
    /// Serialises appends and quota checks.
    lock: Mutex<()>,
}

const INDEX: &str = "shots.jsonl";

/// A shot's file name is `<uuid>.png`; anything else is refused (no path tricks).
pub fn valid_shot_file(file: &str) -> Option<&str> {
    let id = file.strip_suffix(".png")?;
    (id.len() == 36 && uuid::Uuid::parse_str(id).is_ok()).then_some(id)
}

impl ShotStore {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        ShotStore { data_dir: data_dir.into(), quotas: Quotas::default(), lock: Mutex::new(()) }
    }

    pub fn with_quotas(mut self, quotas: Quotas) -> Self {
        self.quotas = quotas;
        self
    }

    /// The directory of a scope (it holds the PNGs, `shots.jsonl` and `tmp/`).
    pub fn dir(&self, scope: &ShotScope) -> PathBuf {
        match scope {
            ShotScope::Run(id) => self.data_dir.join("runs").join(id).join("shots"),
            ShotScope::Project(id) => self.data_dir.join("projects").join(id).join("shots"),
            ShotScope::Overseer => self.data_dir.join("overseer").join("shots"),
        }
    }

    /// Where capture browsers of this scope put their profiles.
    pub fn tmp_dir(&self, scope: &ShotScope) -> PathBuf {
        self.dir(scope).join("tmp")
    }

    pub fn png_path(&self, scope: &ShotScope, id: &str) -> PathBuf {
        self.dir(scope).join(format!("{id}.png"))
    }

    /// All shots of a scope, oldest first.
    pub fn all(&self, scope: &ShotScope) -> Vec<ShotMeta> {
        let Ok(text) = std::fs::read_to_string(self.dir(scope).join(INDEX)) else { return Vec::new() };
        text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
    }

    /// The newest `limit` shots of a scope, newest first.
    pub fn list(&self, scope: &ShotScope, limit: usize) -> Vec<ShotMeta> {
        let mut all = self.all(scope);
        all.reverse();
        all.truncate(limit);
        all
    }

    pub fn get(&self, scope: &ShotScope, id: &str) -> Option<ShotMeta> {
        self.all(scope).into_iter().find(|m| m.id == id)
    }

    /// The PNG of a shot named by its file name (`<uuid>.png`), if it exists.
    pub fn image(&self, scope: &ShotScope, file: &str) -> Option<PathBuf> {
        let id = valid_shot_file(file)?;
        let p = self.png_path(scope, id);
        p.is_file().then_some(p)
    }

    /// Refuse a capture that would exceed a quota; checked before the browser starts.
    pub fn check_quota(&self, scope: &ShotScope, exec_id: Option<&str>, turn: Option<u64>, rest: bool) -> Result<(), String> {
        let all = self.all(scope);
        let q = self.quotas;
        if let Some(e) = exec_id {
            if all.iter().filter(|m| m.exec_id.as_deref() == Some(e)).count() >= q.per_exec_or_turn {
                return Err(format!("screenshot quota reached: at most {} per agent turn", q.per_exec_or_turn));
            }
        }
        if let Some(t) = turn {
            if all.iter().filter(|m| m.turn == Some(t)).count() >= q.per_exec_or_turn {
                return Err(format!("screenshot quota reached: at most {} per chat turn", q.per_exec_or_turn));
            }
        }
        if matches!(scope, ShotScope::Run(_)) && all.len() >= q.per_run {
            return Err(format!("screenshot quota reached: at most {} per run", q.per_run));
        }
        if rest {
            let today = Utc::now().date_naive();
            if all.iter().filter(|m| m.rest && m.created_at.date_naive() == today).count() >= q.per_day_rest {
                return Err(format!("screenshot quota reached: at most {} REST captures per project and day", q.per_day_rest));
            }
        }
        Ok(())
    }

    /// Store a PNG and its metadata.
    pub fn save(&self, scope: &ShotScope, shot: NewShot, png: &[u8]) -> std::io::Result<ShotMeta> {
        let _g = self.lock.lock().unwrap();
        let dir = self.dir(scope);
        std::fs::create_dir_all(&dir)?;
        let id = uuid::Uuid::new_v4().to_string();
        let title = shot.title.map(|t| t.trim().chars().take(200).collect::<String>()).filter(|t| !t.is_empty());
        let meta = ShotMeta {
            id: id.clone(),
            created_at: Utc::now(),
            by: shot.by,
            scope: scope.key(),
            exec_id: shot.exec_id,
            turn: shot.turn,
            rest: shot.rest,
            target: shot.target,
            width: shot.width,
            height: shot.height,
            bytes: png.len() as u64,
            title,
            blocked: shot.blocked,
        };
        let tmp = dir.join(format!("{id}.png.tmp"));
        std::fs::write(&tmp, png)?;
        std::fs::rename(&tmp, self.png_path(scope, &id))?;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(INDEX))?;
        writeln!(f, "{}", serde_json::to_string(&meta).map_err(std::io::Error::other)?)?;
        Ok(meta)
    }

    /// At startup: remove profile dirs (`shot-*`) a crash left in the `tmp/` of every scope. Only
    /// `shot-*` directories directly inside a `shots/tmp` folder are touched.
    pub fn cleanup(&self) -> usize {
        let mut tmps = vec![self.tmp_dir(&ShotScope::Overseer)];
        for parent in ["runs", "projects"] {
            if let Ok(rd) = std::fs::read_dir(self.data_dir.join(parent)) {
                tmps.extend(rd.filter_map(|e| e.ok()).map(|e| e.path().join("shots").join("tmp")));
            }
        }
        let mut removed = 0;
        for tmp in tmps {
            removed += remove_profiles(&tmp);
        }
        removed
    }
}

fn remove_profiles(tmp: &Path) -> usize {
    let Ok(rd) = std::fs::read_dir(tmp) else { return 0 };
    let mut n = 0;
    for e in rd.filter_map(|e| e.ok()) {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with("shot-") && e.path().is_dir() {
            super::browser::remove_profile(&e.path());
            n += 1;
        }
    }
    n
}

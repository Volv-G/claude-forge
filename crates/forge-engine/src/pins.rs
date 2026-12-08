//! Pinned resources: a short, shared list of what matters right now, per project and for the
//! overseer (docs/design/pins.md). This is the store: `pins.json` per scope, limits, dedup,
//! ordering, the guards, and the `pin.added` / `pin.removed` events. Refs are parsed in
//! [`parse`]; live facts about a target (does it exist, its status) come from the resolver
//! (`pin_resolve`), which needs the chats and the run registry.

use crate::events::{Actor, EventSource, EventSourceKind, Events, ForgeEvent, TriggerCause};
use crate::projects::{normalize_labels, ProjectStore};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

pub mod github;
pub mod parse;

/// The chat id of the overseer (`chat::OVERSEER_ID`; a test keeps them equal: a store may not import `chat`).
pub const OVERSEER_CHAT: &str = "_overseer";

pub const MAX_PINS: usize = 200;
pub const MAX_NOTE_CHARS: usize = 1000;
pub const MAX_TITLE_CHARS: usize = 200;
pub const MAX_URL_CHARS: usize = 2048;
/// The note in `pin.added` data is clipped to this.
const EVENT_NOTE_CHARS: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinError {
    /// A bad ref, failed validation, the secret guard (400).
    Invalid(String),
    /// An unknown pin, project or target (404).
    NotFound(String),
    /// The scope is full, or the project is archived (409).
    Conflict(String),
}

impl std::fmt::Display for PinError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PinError::Invalid(m) | PinError::NotFound(m) | PinError::Conflict(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for PinError {}

/// Where a list of pins lives.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Scope {
    Project(String),
    /// The overseer's list (visible to the prime role only).
    Overseer,
}

impl Scope {
    /// The chat id of this scope's own chat (a project id, or `_overseer`).
    pub fn chat_id(&self) -> &str {
        match self {
            Scope::Project(p) => p,
            Scope::Overseer => OVERSEER_CHAT,
        }
    }
}

/// Who is asking to pin: decides what the short forms of a ref mean (design section 3.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    /// A person through REST/UI: full refs and deep links only.
    User,
    /// A project's Prime.
    Prime,
    /// The overseer.
    Overseer,
    /// A worker or pipeline agent: the run and execution its token belongs to.
    Worker { run_id: String, exec_id: String },
}

/// What a pin points at. `ts` (of messages and log entries) is filled in by the resolver and is
/// not part of the pin's identity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PinTarget {
    ChatMessage {
        /// A project id, or `_overseer`.
        chat: String,
        seq: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ts: Option<DateTime<Utc>>,
    },
    Github {
        url: String,
        owner: String,
        repo: String,
        /// `repo`, `issue`, `pr`, `commit`, `discussion`, `file`, `dir` or `release`.
        entity: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        number: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha: Option<String>,
        /// The branch/tag of a file or dir; the tag of a release.
        #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
        r#ref: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lines: Option<[u32; 2]>,
    },
    Url {
        url: String,
    },
    Run {
        run_id: String,
    },
    Execution {
        run_id: String,
        exec_id: String,
    },
    LogEntry {
        run_id: String,
        exec_id: String,
        seq: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ts: Option<DateTime<Utc>>,
    },
    /// An interactive page of a project (only its internal route is stored, never its share link).
    Page {
        project: String,
        page_id: String,
    },
    /// A knowledge note: of a project, or a global one (`scope`; `project` is then absent).
    Note {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        note_id: String,
        /// `project` or `global`; the resolver sets it from where the note was found.
        scope: String,
    },
    /// A file or folder: workspace-relative (`/`-separated, no `..`) or an absolute canonical path inside an allowed
    /// root (see [crate::pin_files]); optionally a range of lines and (workspace files) a revision.
    File {
        project: String,
        /// Workspace-relative (`/`-separated, no `..`), or absolute.
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lines: Option<[u32; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rev: Option<String>,
    },
    /// A question somebody asked the user: `scope` is its question scope (a project id, or `run:<id>`).
    Question {
        scope: String,
        question_id: String,
    },
    /// A stored screenshot (docs/screenshots.md): `scope` is its shot scope (`run:<id>`, a project id or
    /// `_overseer`), `shot_id` its uuid.
    Screenshot {
        scope: String,
        shot_id: String,
    },
}

impl PinTarget {
    pub fn kind(&self) -> &'static str {
        match self {
            PinTarget::ChatMessage { .. } => "chat_message",
            PinTarget::Github { .. } => "github",
            PinTarget::Url { .. } => "url",
            PinTarget::Run { .. } => "run",
            PinTarget::Execution { .. } => "execution",
            PinTarget::LogEntry { .. } => "log_entry",
            PinTarget::Page { .. } => "page",
            PinTarget::Note { .. } => "note",
            PinTarget::File { .. } => "file",
            PinTarget::Question { .. } => "question",
            PinTarget::Screenshot { .. } => "screenshot",
        }
    }

    /// The canonical key for dedup: the target without `ts`.
    pub fn key(&self) -> String {
        let mut v = serde_json::to_value(self).unwrap_or(Value::Null);
        if let Some(o) = v.as_object_mut() {
            o.remove("ts");
        }
        v.to_string()
    }

    /// The route (or external URL) that opens the target.
    pub fn href(&self) -> String {
        use parse::percent_encode as enc;
        match self {
            PinTarget::ChatMessage { chat, seq, .. } if chat == OVERSEER_CHAT => format!("#/overseer?msg={seq}"),
            PinTarget::ChatMessage { chat, seq, .. } => format!("#/projects/{chat}?msg={seq}"),
            PinTarget::Github { url, .. } | PinTarget::Url { url } => url.clone(),
            PinTarget::Run { run_id } => format!("#/runs/{run_id}"),
            PinTarget::Execution { run_id, exec_id } => format!("#/runs/{run_id}?exec={}", enc(exec_id)),
            PinTarget::LogEntry { run_id, exec_id, seq, .. } => format!("#/runs/{run_id}?exec={}&msg={seq}", enc(exec_id)),
            PinTarget::Page { project, page_id } => format!("#/projects/{project}/pages/{page_id}"),
            PinTarget::Note { project: Some(p), note_id, .. } => format!("#/projects/{p}/knowledge?note={}", enc(note_id)),
            PinTarget::Note { note_id, .. } => format!("#/knowledge?note={}", enc(note_id)),
            // Not a link: there is no file viewer, so the UI offers to copy the path.
            // An absolute path stays out of the link (the label of the file is enough here).
            PinTarget::File { path, .. } => format!("file:{}", file_label(path)),
            PinTarget::Question { scope, .. } => match scope.strip_prefix("run:") {
                Some(run) => format!("#/runs/{run}"),
                None => format!("#/projects/{scope}"),
            },
            // The image itself (served below the API, so a plain link opens it).
            PinTarget::Screenshot { scope, shot_id } => crate::screenshot::store::ShotScope::parse(scope).image_url(shot_id),
        }
    }

    /// A title made from the target alone (GitHub `o/r#123`, `path:10-20@ref`, ...).
    pub fn default_title(&self) -> String {
        let t = match self {
            PinTarget::ChatMessage { chat, seq, .. } if chat == OVERSEER_CHAT => format!("overseer message #{seq}"),
            PinTarget::ChatMessage { chat, seq, .. } => format!("{chat} message #{seq}"),
            PinTarget::Github { url, owner, repo, entity, number, sha, r#ref, path, lines } => {
                let base = format!("{owner}/{repo}");
                match entity.as_str() {
                    "issue" | "pr" | "discussion" => format!("{base}#{}", number.unwrap_or(0)),
                    "commit" => format!("{base}@{}", sha.as_deref().map(|s| &s[..s.len().min(7)]).unwrap_or("")),
                    "file" | "dir" => {
                        let mut s = path.clone().unwrap_or_default();
                        if let Some([a, b]) = lines {
                            s.push_str(&if a == b { format!(":{a}") } else { format!(":{a}-{b}") });
                        }
                        if s.is_empty() {
                            s = base.clone();
                        }
                        match r#ref {
                            Some(r) => format!("{s}@{r}"),
                            None => s,
                        }
                    }
                    "release" => format!("{base} {}", r#ref.as_deref().unwrap_or("release")),
                    _ => {
                        let _ = url;
                        base
                    }
                }
            }
            PinTarget::Url { url } => url.split_once("://").map(|(_, r)| r).unwrap_or(url).trim_end_matches('/').to_string(),
            PinTarget::Run { run_id } => format!("run {run_id}"),
            PinTarget::Execution { run_id, exec_id } => format!("{run_id} / {exec_id}"),
            PinTarget::LogEntry { run_id, exec_id, seq, .. } => format!("{run_id} / {exec_id} #{seq}"),
            PinTarget::Page { page_id, .. } => format!("page {page_id}"),
            PinTarget::Note { note_id, .. } => format!("note {note_id}"),
            PinTarget::File { path, lines, rev, .. } => {
                let mut t = file_label(path);
                if let Some([a, b]) = lines {
                    t.push_str(&if a == b { format!(":{a}") } else { format!(":{a}-{b}") });
                }
                match rev {
                    Some(r) => format!("{t}@{r}"),
                    None => t,
                }
            }
            PinTarget::Question { question_id, .. } => format!("question {question_id}"),
            PinTarget::Screenshot { shot_id, .. } => format!("screenshot {}", &shot_id[..shot_id.len().min(8)]),
        };
        clip_chars(&t, MAX_TITLE_CHARS)
    }

    /// Checks the store makes whatever surface built the target (URL guard, lengths).
    fn validate(&self) -> Result<(), PinError> {
        match self {
            PinTarget::Github { url, .. } | PinTarget::Url { url } => parse::check_url(url),
            _ => Ok(()),
        }
    }
}

/// What names a file pin in text that reaches prompts and links: a workspace-relative path as it is,
/// only the file name of an absolute path.
pub fn file_label(path: &str) -> String {
    if crate::util::paths::is_absolute_str(path) {
        path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or("").to_string()
    } else {
        path.to_string()
    }
}

pub fn clip_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// A cache of what GitHub says about the target (never goes into prompts; see design 9).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PinMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pin {
    /// `pin_` + 8 hex, unique per scope.
    pub id: String,
    pub target: PinTarget,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    pub pinned_by: Actor,
    pub pinned_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<PinMeta>,
}

/// What to pin.
#[derive(Debug, Clone, Default)]
pub struct NewPin {
    /// `None` is a programming error ([`Pins::add`] refuses it); kept optional for `Default`.
    pub target: Option<PinTarget>,
    pub title: Option<String>,
    pub note: Option<String>,
    pub labels: Option<Vec<String>>,
    pub position: Option<usize>,
}

/// An edit of a pin. A `note` of `""` clears it.
#[derive(Debug, Clone, Default)]
pub struct PinPatch {
    pub title: Option<String>,
    pub note: Option<String>,
    pub labels: Option<Vec<String>>,
    pub position: Option<usize>,
}

#[derive(Serialize, Deserialize)]
struct PinsFile {
    version: u32,
    pins: Vec<Pin>,
}

/// The pins service: the store plus the events of every pin and unpin.
pub struct Pins {
    projects: Arc<ProjectStore>,
    events: Arc<Events>,
    /// The data directory: `overseer/pins.json` lives under it.
    data_dir: PathBuf,
    locks: Mutex<HashMap<Scope, Arc<Mutex<()>>>>,
    quotas: Mutex<HashMap<String, u32>>,
    gh: RwLock<Arc<github::Gh>>,
}

fn guard_text(what: &str, text: &str) -> Result<(), PinError> {
    match crate::knowledge::guard::find_secret(text) {
        Some(kind) => Err(PinError::Invalid(format!("refused: the {what} looks like it contains {kind}. Never pin secrets."))),
        None => Ok(()),
    }
}

/// Validate and normalize the free text of a pin.
fn clean_title(title: &str) -> Result<String, PinError> {
    let t = title.trim();
    if t.is_empty() {
        return Err(PinError::Invalid("the title is empty".into()));
    }
    if t.chars().count() > MAX_TITLE_CHARS {
        return Err(PinError::Invalid(format!("the title is longer than {MAX_TITLE_CHARS} characters")));
    }
    guard_text("title", t)?;
    Ok(t.to_string())
}

fn clean_note(note: &str) -> Result<Option<String>, PinError> {
    let n = note.trim();
    if n.is_empty() {
        return Ok(None);
    }
    if n.chars().count() > MAX_NOTE_CHARS {
        return Err(PinError::Invalid(format!("the note is longer than {MAX_NOTE_CHARS} characters")));
    }
    guard_text("note", n)?;
    Ok(Some(n.to_string()))
}

fn clean_labels(labels: &[String]) -> Result<Vec<String>, PinError> {
    let l = normalize_labels(labels).map_err(|e| PinError::Invalid(format!("{e:#}")))?;
    for x in &l {
        guard_text("label", x)?;
    }
    Ok(l)
}

impl Pins {
    pub fn new(projects: Arc<ProjectStore>, events: Arc<Events>, data_dir: PathBuf) -> Arc<Self> {
        Arc::new(Pins { projects, events, data_dir, locks: Mutex::new(HashMap::new()), quotas: Mutex::new(HashMap::new()), gh: RwLock::new(github::Gh::new()) })
    }

    fn file(&self, scope: &Scope) -> PathBuf {
        match scope {
            Scope::Project(p) => self.projects.dir(p).join("pins.json"),
            Scope::Overseer => self.data_dir.join("overseer").join("pins.json"),
        }
    }

    fn lock(&self, scope: &Scope) -> Arc<Mutex<()>> {
        self.locks.lock().unwrap().entry(scope.clone()).or_default().clone()
    }

    /// The project must exist; for writes it must not be archived.
    fn check_scope(&self, scope: &Scope, write: bool) -> Result<(), PinError> {
        if let Scope::Project(p) = scope {
            let proj = self.projects.get(p).ok_or_else(|| PinError::NotFound(format!("project `{p}` not found")))?;
            if write && proj.archived_at.is_some() {
                return Err(PinError::Conflict(format!("project `{p}` is archived (read-only)")));
            }
        }
        Ok(())
    }

    /// A missing file is an empty list; an unreadable one is an error (never written over).
    fn load(&self, scope: &Scope) -> Result<Vec<Pin>, PinError> {
        let path = self.file(scope);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(PinError::Invalid(format!("can't read {}: {e}", path.display()))),
        };
        serde_json::from_str::<PinsFile>(&text)
            .map(|f| f.pins)
            .map_err(|e| PinError::Invalid(format!("{} is unreadable ({e}); fix or remove the file (it is not overwritten)", path.display())))
    }

    fn save(&self, scope: &Scope, pins: &[Pin]) -> Result<(), PinError> {
        let path = self.file(scope);
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let file = json!({"version": 1, "pins": pins});
        let text = serde_json::to_vec_pretty(&file).map_err(|e| PinError::Invalid(e.to_string()))?;
        crate::util::fsx::write_atomic(&path, &text).map_err(|e| PinError::Invalid(format!("can't save pins: {e}")))
    }

    /// The pins of a scope in display order.
    pub fn list(&self, scope: &Scope) -> Result<Vec<Pin>, PinError> {
        self.check_scope(scope, false)?;
        self.load(scope)
    }

    pub fn get(&self, scope: &Scope, id: &str) -> Result<Pin, PinError> {
        self.list(scope)?.into_iter().find(|p| p.id == id).ok_or_else(|| PinError::NotFound(format!("pin `{id}` not found")))
    }

    pub fn count(&self, scope: &Scope) -> usize {
        self.list(scope).map(|l| l.len()).unwrap_or(0)
    }

    /// Per-agent limits (design section 4: at most 20 pins per agent execution, 50 per Prime
    /// turn), to stop a looping agent. `key` names the execution or turn. Refuses when `limit`
    /// pins were already created under it.
    pub fn check_quota(&self, key: &str, limit: u32) -> Result<(), PinError> {
        if self.quotas.lock().unwrap().get(key).copied().unwrap_or(0) >= limit {
            return Err(PinError::Conflict(format!("pin limit reached ({limit} per run of this agent); stop pinning, or ask the user")));
        }
        Ok(())
    }

    /// Count a pin created under `key`.
    pub fn bump_quota(&self, key: &str) {
        let mut q = self.quotas.lock().unwrap();
        if q.len() > 10_000 {
            q.clear();
        }
        *q.entry(key.to_string()).or_insert(0) += 1;
    }

    /// Tell the project's watchers (the UI) that its pins changed.
    fn changed(&self, scope: &Scope) {
        if let Scope::Project(p) = scope {
            self.projects.notify(p, "pins");
        }
    }

    fn event_for(&self, scope: &Scope, ty: &str, pin: &Pin, actor: Actor, data: Value, cause: Option<TriggerCause>) {
        // The overseer's scope has no project to attach an event to.
        let Scope::Project(project) = scope else { return };
        let ev = ForgeEvent::new(project, EventSource::new(EventSourceKind::Pin, Some(pin.id.clone())), ty, data).with_actor(actor).with_cause(cause);
        self.events.emit(ev);
    }

    /// Pin a target. Returns the pin and whether it was created: pinning a target that is already
    /// pinned never duplicates it. Then `can_edit(existing)` decides whether the note and labels
    /// given here are applied; if it is false the existing pin comes back unchanged.
    pub fn add(&self, scope: &Scope, new: NewPin, by: Actor, cause: Option<TriggerCause>, can_edit: &dyn Fn(&Pin) -> bool) -> Result<(Pin, bool), PinError> {
        self.check_scope(scope, true)?;
        let target = new.target.ok_or_else(|| PinError::Invalid("nothing to pin".into()))?;
        target.validate()?;
        let title = match new.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            Some(t) => clean_title(t)?,
            None => clean_title(&target.default_title())?,
        };
        let note = match new.note.as_deref() {
            Some(n) => clean_note(n)?,
            None => None,
        };
        let labels = match new.labels.as_deref() {
            Some(l) => Some(clean_labels(l)?),
            None => None,
        };
        let lock = self.lock(scope);
        let _g = lock.lock().unwrap();
        let mut pins = self.load(scope)?;
        let key = target.key();
        if let Some(i) = pins.iter().position(|p| p.target.key() == key) {
            if !can_edit(&pins[i]) || (new.note.is_none() && labels.is_none()) {
                return Ok((pins[i].clone(), false));
            }
            if new.note.is_some() {
                pins[i].note = note;
            }
            if let Some(l) = labels {
                pins[i].labels = l;
            }
            pins[i].updated_at = Utc::now();
            let out = pins[i].clone();
            self.save(scope, &pins)?;
            self.changed(scope);
            return Ok((out, false));
        }
        if pins.len() >= MAX_PINS {
            return Err(PinError::Conflict(format!("this list is full ({MAX_PINS} pins); unpin something first")));
        }
        let now = Utc::now();
        let pin = Pin {
            id: loop {
                let id = format!("pin_{:08x}", rand::random::<u32>());
                if !pins.iter().any(|p| p.id == id) {
                    break id;
                }
            },
            target,
            title,
            note,
            labels: labels.unwrap_or_default(),
            pinned_by: by,
            pinned_at: now,
            updated_at: now,
            meta: None,
        };
        let at = new.position.unwrap_or(0).min(pins.len());
        pins.insert(at, pin.clone());
        self.save(scope, &pins)?;
        self.changed(scope);
        drop(_g);
        let note_clip = pin.note.as_deref().map(|n| clip_chars(n, EVENT_NOTE_CHARS));
        self.event_for(
            scope,
            "pin.added",
            &pin,
            pin.pinned_by.clone(),
            json!({"pin_id": pin.id, "kind": pin.target.kind(), "title": pin.title, "href": pin.target.href(), "labels": pin.labels, "note": note_clip, "target": pin.target}),
            cause,
        );
        Ok((pin, true))
    }

    /// Edit a pin's title, note or labels, or move it. Emits no event.
    pub fn update(&self, scope: &Scope, id: &str, patch: PinPatch) -> Result<Pin, PinError> {
        self.check_scope(scope, true)?;
        let title = patch.title.as_deref().map(clean_title).transpose()?;
        let note = patch.note.as_deref().map(clean_note).transpose()?;
        let labels = patch.labels.as_deref().map(clean_labels).transpose()?;
        let lock = self.lock(scope);
        let _g = lock.lock().unwrap();
        let mut pins = self.load(scope)?;
        let i = pins.iter().position(|p| p.id == id).ok_or_else(|| PinError::NotFound(format!("pin `{id}` not found")))?;
        if let Some(t) = title {
            pins[i].title = t;
        }
        if let Some(n) = note {
            pins[i].note = n;
        }
        if let Some(l) = labels {
            pins[i].labels = l;
        }
        pins[i].updated_at = Utc::now();
        if let Some(pos) = patch.position {
            let p = pins.remove(i);
            pins.insert(pos.min(pins.len()), p);
        }
        let out = pins.iter().find(|p| p.id == id).cloned().expect("the pin is still there");
        self.save(scope, &pins)?;
        self.changed(scope);
        Ok(out)
    }

    /// Replace the `gh` runner (tests use [`github::Gh::disabled`] or a fake).
    pub fn set_gh(&self, gh: Arc<github::Gh>) {
        *self.gh.write().unwrap() = gh;
    }

    /// Fetch the GitHub title and state of a pin (design 3.2) into its `meta`. At most once per 10
    /// minutes per pin (`force` still honours that); nothing happens for other kinds of pins or when
    /// `gh` isn't available. A failed call is stored as `meta.error`, keeping the old title and state.
    pub async fn refresh(&self, scope: &Scope, id: &str) -> Result<Pin, PinError> {
        let pin = self.get(scope, id)?;
        let fresh = pin.meta.as_ref().and_then(|m| m.fetched_at).is_some_and(|t| (Utc::now() - t).to_std().is_ok_and(|age| age < github::CACHE));
        if fresh {
            return Ok(pin);
        }
        let gh = self.gh.read().unwrap().clone();
        let Some(mut meta) = gh.fetch(&pin.target).await else { return Ok(pin) };
        if meta.error.is_some() {
            if let Some(old) = &pin.meta {
                meta.title = old.title.clone();
                meta.state = old.state.clone();
            }
        }
        match self.set_meta(scope, id, meta) {
            Err(PinError::NotFound(_)) => Ok(pin), // unpinned meanwhile
            r => r,
        }
    }

    /// Enrich a new GitHub pin without making the caller wait (design: "after `pin`, off the async
    /// threads"). Needs a Tokio runtime; without one nothing happens. The change notification
    /// tells watchers when the metadata arrived.
    pub fn spawn_enrich(self: &Arc<Self>, scope: &Scope, pin: &Pin) {
        if !matches!(pin.target, PinTarget::Github { .. }) {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        let (me, scope, id) = (self.clone(), scope.clone(), pin.id.clone());
        rt.spawn(async move {
            let _ = me.refresh(&scope, &id).await;
        });
    }

    /// Store what a refresh found out about the target (the GitHub cache).
    pub fn set_meta(&self, scope: &Scope, id: &str, meta: PinMeta) -> Result<Pin, PinError> {
        self.check_scope(scope, true)?;
        let lock = self.lock(scope);
        let _g = lock.lock().unwrap();
        let mut pins = self.load(scope)?;
        let p = pins.iter_mut().find(|p| p.id == id).ok_or_else(|| PinError::NotFound(format!("pin `{id}` not found")))?;
        p.meta = Some(meta);
        let out = p.clone();
        self.save(scope, &pins)?;
        self.changed(scope);
        Ok(out)
    }

    /// Unpin; the event carries `by`, who removed it, as actor.
    pub fn remove(&self, scope: &Scope, id: &str, by: Actor, cause: Option<TriggerCause>) -> Result<Pin, PinError> {
        self.check_scope(scope, true)?;
        let lock = self.lock(scope);
        let _g = lock.lock().unwrap();
        let mut pins = self.load(scope)?;
        let i = pins.iter().position(|p| p.id == id).ok_or_else(|| PinError::NotFound(format!("pin `{id}` not found")))?;
        let pin = pins.remove(i);
        self.save(scope, &pins)?;
        self.changed(scope);
        drop(_g);
        self.event_for(scope, "pin.removed", &pin, by, json!({"pin_id": pin.id, "kind": pin.target.kind(), "title": pin.title}), cause);
        Ok(pin)
    }
}

#[cfg(test)]
mod tests;

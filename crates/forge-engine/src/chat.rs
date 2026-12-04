//! Project chats: the user talks to the project's **Prime** agent.
//!
//! Each user message (or Forge notification) becomes a Prime *turn*: a
//! `claude -p` invocation that resumes Prime's session, with Forge's MCP
//! server attached so Prime can design, save and run pipelines. Messages that
//! arrive while a turn is running *steer* it (written into the live session);
//! only if the turn is already finishing are they queued for the next turn.
//! Forge's own notifications (run finished, event deliveries, answers, deploy
//! outcomes...) take the same path, keeping their `[forge]` / `[event ...]`
//! prefixes; a steered one is shown as a `notice` entry with `steer: true`.
//! Steered messages the turn never answered are queued again (see [`SteerTrack`]).
//! The transcript is appended to `<project>/chat.jsonl` as [`LogEntry`]s.
//!
//! Runs that Prime starts are followed: node completions become
//! `notice` entries (intermediate results, no tokens spent), and when the run
//! finishes Prime receives a `[forge]` message so it can report the outcome.

use crate::engine::{Engine, GlobalEvent};
use crate::events::{DeliveryOutcome, ForgeEvent, Target};
use crate::model::{AgentInfo, ChatImage, ExecKind, ExecStatus, Execution, LogBody, LogEntry, RunStatus, RunSummary};
use crate::projects::{PrimeInfo, Project, ProjectStore};
use crate::turn::{self, TurnCtx, TurnState, TurnStatus, Verdict};
use crate::runtime::{CostFold, AgentError, AgentIo, AgentMessage, AgentRequest, AgentSink, PromptImage};
use anyhow::{Context, Result};
use chrono::Utc;
use indexmap::IndexMap;
use serde::Serialize;
use crate::text::{first_line, fmt_duration, truncate};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

/// Prime's standing instructions (appended to Claude Code's system prompt).
pub const PRIME_PROMPT: &str = include_str!("prime_prompt.md");

/// Chat id of the overseer (see docs/overseer.md). Not a valid project id, so it never clashes.
pub const OVERSEER_ID: &str = "_overseer";

/// What differs between the two kinds of chat: Prime (one per project) and the overseer (one
/// for the whole server, id [`OVERSEER_ID`]). Everything that used to branch on the id asks
/// the profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatKind {
    Prime,
    Overseer,
}

impl ChatKind {
    pub fn of(chat_id: &str) -> ChatKind {
        if chat_id == OVERSEER_ID {
            ChatKind::Overseer
        } else {
            ChatKind::Prime
        }
    }

    /// The agent's name in notices ("Prime ended ...", "The overseer ended ...").
    fn who(self) -> &'static str {
        match self {
            ChatKind::Prime => "Prime",
            ChatKind::Overseer => "The overseer",
        }
    }

    /// [`Self::who`] inside a sentence.
    fn who_inline(self) -> &'static str {
        match self {
            ChatKind::Prime => "Prime",
            ChatKind::Overseer => "the overseer",
        }
    }

    /// The name of the MCP server in the agent's config.
    fn mcp_server(self) -> &'static str {
        match self {
            ChatKind::Prime => "forge",
            ChatKind::Overseer => "overseer",
        }
    }

    /// The last segment of the chat's MCP endpoint (`/mcp/<segment>`).
    fn mcp_segment(self, chat_id: &str) -> &str {
        match self {
            ChatKind::Prime => chat_id,
            ChatKind::Overseer => "overseer",
        }
    }

    /// The scope its questions are kept in.
    fn question_scope(self, chat_id: &str) -> &str {
        match self {
            ChatKind::Prime => chat_id,
            ChatKind::Overseer => crate::questions::OVERSEER_SCOPE,
        }
    }

    /// The name of the agent session in Claude Code.
    fn session_name(self, chat_id: &str) -> String {
        match self {
            ChatKind::Prime => format!("forge prime {chat_id}"),
            ChatKind::Overseer => "forge overseer".to_string(),
        }
    }

    /// Allowed tools and permission mode (Prime's depend on whether it may edit).
    fn tools(self, can_edit: bool) -> (Vec<String>, Option<String>) {
        match self {
            ChatKind::Prime => prime_access(can_edit),
            ChatKind::Overseer => (OVERSEER_TOOLS.iter().map(|s| s.to_string()).collect(), None),
        }
    }

    /// Whether the chat exists without a project behind it.
    fn is_standalone(self) -> bool {
        self == ChatKind::Overseer
    }

    /// The chat's transcript file inside its folder (Prime's is the project's own).
    fn log_file(self) -> Option<&'static str> {
        match self {
            ChatKind::Prime => None,
            ChatKind::Overseer => Some("overseer.jsonl"),
        }
    }
}

/// The overseer's standing instructions.
pub const OVERSEER_PROMPT: &str = include_str!("overseer_prompt.md");

/// The overseer's tools: its own MCP server and read-only access to the default workspace.
const OVERSEER_TOOLS: &[&str] = &["mcp__overseer", "Read", "Glob", "Grep", "WebSearch", "WebFetch", "TodoWrite"];

/// Tools Prime may use without a prompt: Forge's MCP server and read-only
/// workspace access. Everything else is denied (headless).
const PRIME_TOOLS: &[&str] = &["mcp__forge", "Read", "Glob", "Grep", "WebSearch", "WebFetch", "TodoWrite"];
/// Added when the project lets Prime edit its workspace.
const PRIME_EDIT_TOOLS: &[&str] = &["Edit", "Write", "NotebookEdit", "Bash"];

/// Allowed tools and permission mode for a Prime turn.
///
/// Editing uses `bypassPermissions`, not `acceptEdits`: on the server the
/// workspace is typically inside another Windows user's profile, which Claude
/// Code treats as sensitive under `acceptEdits`, so every edit would be denied
/// (nobody can answer a prompt headless). The tool list still bounds what
/// Prime can use.
fn prime_access(can_edit: bool) -> (Vec<String>, Option<String>) {
    let mut tools: Vec<String> = PRIME_TOOLS.iter().map(|s| s.to_string()).collect();
    if can_edit {
        tools.extend(PRIME_EDIT_TOOLS.iter().map(|s| s.to_string()));
        (tools, Some("bypassPermissions".into()))
    } else {
        (tools, None)
    }
}

/// Prime settings of a chat: a project's [PrimeInfo], or the overseer's (its own
/// file under <data>/overseer). The one place that differs between chat kinds
/// for session ids and the model.
pub struct PrimeStore {
    projects: Arc<ProjectStore>,
    overseer_path: PathBuf,
    overseer: Mutex<PrimeInfo>,
}

impl PrimeStore {
    fn open(projects: Arc<ProjectStore>, data_dir: &Path) -> Arc<Self> {
        let overseer_path = data_dir.join("overseer").join("state.json");
        let info = std::fs::read_to_string(&overseer_path)
            .ok()
            .and_then(|t| serde_json::from_str::<PrimeInfo>(&t).ok())
            .unwrap_or(PrimeInfo { can_edit: false, ..Default::default() });
        Arc::new(PrimeStore { projects, overseer_path, overseer: Mutex::new(info) })
    }

    pub fn get(&self, id: &str) -> Option<PrimeInfo> {
        if ChatKind::of(id) == ChatKind::Overseer {
            return Some(self.overseer.lock().unwrap().clone());
        }
        self.projects.get(id).map(|p| p.prime)
    }

    pub fn update(&self, id: &str, f: impl FnOnce(&mut PrimeInfo)) -> Result<()> {
        if ChatKind::of(id) == ChatKind::Overseer {
            let mut info = self.overseer.lock().unwrap();
            f(&mut info);
            if let Some(dir) = self.overseer_path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&self.overseer_path, serde_json::to_vec_pretty(&*info)?)?;
            return Ok(());
        }
        self.projects.update(id, |p| f(&mut p.prime)).map(|_| ())
    }

    /// [`Self::update`] where a failure to save is only logged.
    pub fn update_warn(&self, id: &str, f: impl FnOnce(&mut PrimeInfo)) {
        if let Err(e) = self.update(id, f) {
            tracing::warn!("saving the prime state of {id}: {e:#}");
        }
    }
}

/// What a finished Prime turn reports to whoever is interested (the overseer).
#[derive(Debug, Clone)]
pub struct TurnEnd {
    /// Chat id: a project id, or [OVERSEER_ID].
    pub project: String,
    /// The turn handled a message written by the overseer.
    pub from_overseer: bool,
    /// The last thing the agent said.
    pub reply: String,
    pub ok: bool,
}

pub type TurnHook = Arc<dyn Fn(TurnEnd) + Send + Sync>;

/// Public, minimal activity of an event target (`working` / `idle`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TargetState {
    pub target: String,
    pub state: &'static str,
    pub queued: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ChatStatus {
    pub busy: bool,
    pub queued: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// The agent's own cost (all its turns).
    pub total_cost_usd: f64,
    /// Cost of all runs of the project (every worker and agent node, deleted or not);
    /// the project total is `total_cost_usd + runs_cost_usd`.
    pub runs_cost_usd: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// How the latest turn ended (see docs/turns.md).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_turn: Option<TurnStatus>,
    /// Approximate size of the agent's context (tokens): the input of the last
    /// model call of its latest turn. Unknown after a restart, a reset or a compaction.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u64>,
    /// A `/compact` turn is running.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub compacting: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatEvent {
    Entry { entry: LogEntry },
    Status { status: ChatStatus },
    Run { run: RunSummary },
    /// The project's stored state changed (`workers` | `pipelines` | `settings`).
    Project { reason: String },
    /// A question asked of the user was opened, answered, dismissed or cancelled.
    Question { question: crate::questions::Question },
    /// An event was published on the project's event bus (JSON: `{"type": "forge_event", "event": {...}}`).
    ForgeEvent { event: ForgeEvent },
}

/// How one attempt (one runtime session) of a turn ended.
#[derive(Debug, Clone, PartialEq)]
enum AttemptOutcome {
    /// The session ran to a result that is not an error.
    Completed,
    /// The session ran and failed.
    Failed(String),
    /// The user stopped it.
    Cancelled,
    /// It could not be started (project gone, no runtime, bad config).
    NotStarted(String),
}

enum Pending {
    User { text: String, author: String, images: Vec<ChatImage> },
    Forge { text: String },
    /// A [`ForgeEvent`] delivered to Prime (text already carries the event header).
    Event { text: String, images: Vec<PromptImage> },
}

/// Largest image accepted for a chat message (Claude's own limit is ~5 MB).
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;

/// The media type of an image, from its leading bytes (uploads aren't trusted
/// to label themselves). Returns the media type and the file extension.
pub fn sniff_image(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("image/png", "png"))
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(("image/jpeg", "jpg"))
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(("image/gif", "gif"))
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(("image/webp", "webp"))
    } else {
        None
    }
}

/// `<uuid>.<png|jpg|gif|webp>` (the only file names served or attached).
pub fn valid_image_file(name: &str) -> Option<&'static str> {
    let (stem, ext) = name.rsplit_once('.')?;
    let media = match ext {
        "png" => "image/png",
        "jpg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return None,
    };
    uuid::Uuid::parse_str(stem).ok().filter(|u| u.hyphenated().to_string() == stem)?;
    Some(media)
}

/// `image-<n>` with n >= 1.
pub fn valid_image_label(label: &str) -> bool {
    label.strip_prefix("image-").is_some_and(|n| !n.is_empty() && n.len() <= 4 && n.bytes().all(|b| b.is_ascii_digit()) && !n.starts_with('0'))
}

/// What happened to a user message sent to Prime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// Prime was idle: the message starts a new turn.
    Started,
    /// Prime was busy and the message went into the running turn.
    Steered,
    /// Prime was busy but the turn could not take it: queued for the next turn.
    Queued,
}

/// Prefix that tells Prime a message arrived while it was working.
fn steer_line(author: &str, text: &str) -> String {
    format!("[{author}] (sent while you were working) {text}")
}

/// A message on its way into a chat, for [`route`].
enum Incoming<'a> {
    /// Typed by a user (or the overseer); `loaded` are its images, read for the prompt.
    User { text: &'a str, author: &'a str, images: &'a [ChatImage], loaded: Vec<PromptImage> },
    /// Written by Forge (a human answer, a notice); `event` marks a [`ForgeEvent`] message,
    /// which can carry images.
    Forge { text: String, images: Vec<PromptImage>, event: Option<String> },
}

/// Route a message under the state lock: into the running turn if there
/// is one that still accepts input, otherwise onto the queue. A failed send
/// (the runtime closed its input: turn finishing) drops the dead sender and
/// queues, so the message is delivered exactly once, in the next turn.
fn route(st: &mut ChatState, msg: Incoming) -> Delivery {
    if st.busy {
        if let Some(tx) = &st.steer {
            let (wire, tracked) = match &msg {
                Incoming::User { text, author, images, loaded } => (
                    AgentMessage { text: steer_line(author, text), images: loaded.clone() },
                    SteerMsg { text: text.to_string(), author: author.to_string(), images: images.to_vec(), forge: false, event: None },
                ),
                Incoming::Forge { text, images, event } => (
                    AgentMessage { text: format!("{text}\n(delivered while you were working)"), images: images.clone() },
                    SteerMsg { text: text.clone(), author: "forge".into(), images: vec![], forge: true, event: event.clone() },
                ),
            };
            if tx.send(wire).is_ok() {
                st.track.sent.push_back(tracked);
                if let Incoming::User { author, .. } = &msg {
                    st.overseer_steered |= *author == "overseer";
                }
                return Delivery::Steered;
            }
            st.steer = None;
        }
    }
    st.queue.push_back(match msg {
        Incoming::User { text, author, images, .. } => Pending::User { text: text.to_string(), author: author.to_string(), images: images.to_vec() },
        Incoming::Forge { text, images, event } => {
            if event.is_some() {
                Pending::Event { text, images }
            } else {
                Pending::Forge { text }
            }
        }
    });
    if st.busy { Delivery::Queued } else { Delivery::Started }
}

/// A user message delivered into a running turn.
struct SteerMsg {
    text: String,
    author: String,
    images: Vec<ChatImage>,
    /// A Forge message (e.g. a human answer), not typed by a user.
    forge: bool,
    /// The event this message delivers to Prime (its delivery record follows the turn that answers it).
    event: Option<String>,
}

/// Where the steer messages of the running turn stand, so that none is lost:
/// `sent` went into the session's input channel, `written` reached Claude
/// Code's stdin since its last result. Whatever is still in either when the
/// turn ends was never answered and is queued again.
#[derive(Default)]
struct SteerTrack {
    sent: VecDeque<SteerMsg>,
    written: Vec<SteerMsg>,
}

impl SteerTrack {
    /// The runtime wrote the oldest sent message to the session.
    fn on_written(&mut self) {
        if let Some(m) = self.sent.pop_front() {
            self.written.push(m);
        }
    }

    /// The session produced a result: what was written before it is answered.
    fn on_result(&mut self) {
        self.written.clear();
    }

    /// Unanswered messages, oldest first (and forget them).
    fn take_unanswered(&mut self) -> Vec<SteerMsg> {
        let mut out: Vec<SteerMsg> = self.written.drain(..).collect();
        out.extend(self.sent.drain(..));
        out
    }
}

/// The turn's session ended: nothing can be steered into it any more. Unless
/// it was cancelled (stop drops everything), steer messages it never answered
/// go back to the front of the queue as ordinary messages. Their transcript
/// entries already exist, so they are not logged again.
fn finish_session(st: &mut ChatState, cancelled: bool) {
    st.steer = None;
    let lost = st.track.take_unanswered();
    if cancelled {
        return;
    }
    for m in lost.iter().filter_map(|m| m.event.clone()) {
        st.requeued_events.push(m);
    }
    for m in lost.into_iter().rev() {
        st.queue.push_front(if m.forge { Pending::Forge { text: m.text } } else { Pending::User { text: m.text, author: m.author, images: m.images } });
    }
}

#[derive(Default)]
struct ChatState {
    /// Running total of the session as of the last pre-delta log entry (seeds the session's
    /// cost base when Prime's record has none yet).
    legacy_session_cost: f64,
    turn: TurnCtx,
    /// The next turn is the restart-recovery one.
    recovery_next: bool,
    busy: bool,
    queue: VecDeque<Pending>,
    /// Input of the running Prime turn (set only while a session is live).
    steer: Option<mpsc::UnboundedSender<AgentMessage>>,
    track: SteerTrack,
    /// A message by the overseer was steered into the running turn.
    overseer_steered: bool,
    /// Steered events whose turn ended before it answered them (their deliveries go back to queued).
    requeued_events: Vec<String>,
    cancel: Option<CancellationToken>,
    total_cost: f64,
    last_error: Option<String>,
    /// The running turn is a `/compact` turn (it has no `end_turn` and no verdict).
    compacting: bool,
    /// See [`ChatStatus::context_tokens`].
    context_tokens: Option<u64>,
}

/// One project's chat: transcript, live events and Prime's turn state.
pub struct ProjectChat {
    project_id: String,
    entries: Mutex<Vec<LogEntry>>,
    seq: AtomicU64,
    events: broadcast::Sender<ChatEvent>,
    state: Mutex<ChatState>,
    /// The transcript (opened per append, so the folder can be moved/renamed).
    path: PathBuf,
}

impl ProjectChat {
    fn load(project_id: &str, path: &Path) -> Self {
        let mut entries = Vec::new();
        let mut total_cost = 0.0;
        let mut fold = CostFold::default();
        if let Ok(text) = std::fs::read_to_string(path) {
            for line in text.lines().filter(|l| !l.trim().is_empty()) {
                match serde_json::from_str::<LogEntry>(line) {
                    Ok(e) => {
                        if let LogBody::AgentResult { cost_usd, cumulative_cost_usd, .. } = &e.body {
                            total_cost += fold.turn_cost(*cost_usd, *cumulative_cost_usd);
                        }
                        entries.push(e);
                    }
                    Err(e) => tracing::warn!("chat {project_id}: skipping bad line: {e}"),
                }
            }
        }
        let seq = entries.iter().map(|e| e.seq).max().unwrap_or(0);
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let (events, _) = broadcast::channel(1024);
        ProjectChat {
            project_id: project_id.to_string(),
            entries: Mutex::new(entries),
            seq: AtomicU64::new(seq),
            events,
            state: Mutex::new(ChatState { total_cost, legacy_session_cost: fold.last_legacy(), ..Default::default() }),
            path: path.to_path_buf(),
        }
    }

    /// Append an entry to the transcript and broadcast it.
    pub fn append(&self, body: LogBody) -> LogEntry {
        let mut entries = self.entries.lock().unwrap();
        let entry = LogEntry { seq: self.seq.fetch_add(1, Ordering::SeqCst) + 1, ts: Utc::now(), body };
        entries.push(entry.clone());
        match std::fs::OpenOptions::new().create(true).append(true).open(&self.path) {
            Ok(mut f) => {
                if let Ok(line) = serde_json::to_string(&entry) {
                    if let Err(e) = writeln!(f, "{line}") {
                        tracing::warn!("chat {}: cannot write {}: {e}", self.project_id, self.path.display());
                    }
                }
            }
            Err(e) => tracing::warn!("chat {}: cannot open {}: {e}", self.project_id, self.path.display()),
        }
        let _ = self.events.send(ChatEvent::Entry { entry: entry.clone() });
        drop(entries);
        entry
    }

    fn notice(&self, text: impl Into<String>, level: &str, run_id: Option<String>) {
        self.append(LogBody::Notice { text: text.into(), level: level.into(), run_id, steer: false });
    }

    /// A notice about a Forge message that went into Prime's running turn.
    fn steered_notice(&self, text: impl Into<String>) {
        self.append(LogBody::Notice { text: text.into(), level: "info".into(), run_id: None, steer: true });
    }
}

pub struct ChatManager {
    engine: Engine,
    chats: Mutex<HashMap<String, Arc<ProjectChat>>>,
    mcp_base: RwLock<Option<String>>,
    tokens: Mutex<HashMap<String, String>>,
    primes: Arc<PrimeStore>,
    turn_hook: RwLock<Option<TurnHook>>,
    /// Ids of chats whose status changed (the overseer page follows all of them).
    status_tx: broadcast::Sender<String>,
    /// Runs / executions already reported (so repeated updates don't repeat notices).
    notified: Mutex<crate::util::seen::SeenSet>,
}

impl ChatManager {
    /// Create the manager and start following engine events. Needs a Tokio runtime.
    pub fn new(engine: Engine) -> Arc<Self> {
        let mgr = Arc::new(ChatManager {
            engine: engine.clone(),
            chats: Mutex::new(HashMap::new()),
            mcp_base: RwLock::new(None),
            tokens: Mutex::new(HashMap::new()),
            primes: PrimeStore::open(engine.projects().clone(), &engine.config().data_dir),
            turn_hook: RwLock::new(None),
            status_tx: broadcast::channel(256).0,
            notified: Mutex::new(Default::default()),
        });
        let weak = Arc::downgrade(&mgr);
        let observer_weak = weak.clone();
        mgr.engine.questions().add_observer(Arc::new(move |q| {
            if let Some(m) = observer_weak.upgrade() {
                m.on_question(q);
            }
        }));
        // The watchers hold the manager weakly: they end when it is dropped.
        tokio::spawn(Self::watch_events(weak.clone(), mgr.engine.events().subscribe()));
        tokio::spawn(Self::watch_runs(weak.clone(), mgr.engine.subscribe_global()));
        tokio::spawn(Self::watch_projects(weak, mgr.projects().subscribe_changes()));
        mgr
    }

    fn projects(&self) -> &Arc<ProjectStore> {
        self.engine.projects()
    }

    pub fn primes(&self) -> &Arc<PrimeStore> {
        &self.primes
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Called when a turn ends (see [TurnEnd]).
    pub fn set_turn_hook(&self, hook: TurnHook) {
        *self.turn_hook.write().unwrap() = Some(hook);
    }

    /// Chat ids whose status changed.
    pub fn subscribe_status(&self) -> broadcast::Receiver<String> {
        self.status_tx.subscribe()
    }

    /// Is the Prime/overseer runtime there (Claude Code found, MCP endpoint known)?
    pub fn can_run_turns(&self) -> bool {
        self.mcp_base.read().unwrap().is_some() && self.engine.agent_runtime(crate::runtime::DEFAULT_RUNTIME).is_some()
    }

    /// Where a chat keeps its files: a project's folder, or <data>/overseer.
    fn dir_of(&self, id: &str) -> PathBuf {
        match ChatKind::of(id) {
            ChatKind::Overseer => self.engine.config().data_dir.join("overseer"),
            ChatKind::Prime => self.projects().dir(id),
        }
    }

    fn exists(&self, id: &str) -> bool {
        ChatKind::of(id).is_standalone() || self.projects().exists(id)
    }

    /// Base URL Prime uses to reach Forge's MCP endpoint, e.g. `http://127.0.0.1:7300`.
    pub fn set_mcp_base(&self, base: String) {
        *self.mcp_base.write().unwrap() = Some(base.trim_end_matches('/').to_string());
    }

    /// Bearer token for a project's MCP endpoint (in memory; new on every start).
    pub fn token(&self, project: &str) -> String {
        self.tokens
            .lock()
            .unwrap()
            .entry(project.to_string())
            .or_insert_with(|| (0..32).map(|_| format!("{:02x}", rand::random::<u8>())).collect())
            .clone()
    }

    pub fn verify_token(&self, project: &str, presented: &str) -> bool {
        let Some(expected) = self.tokens.lock().unwrap().get(project).cloned() else { return false };
        let (a, b) = (expected.as_bytes(), presented.as_bytes());
        a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
    }

    /// The chat of an existing project (loaded on first use).
    pub fn chat(&self, project: &str) -> Result<Arc<ProjectChat>> {
        anyhow::ensure!(self.exists(project), "project `{project}` not found");
        let mut chats = self.chats.lock().unwrap();
        if let Some(c) = chats.get(project) {
            return Ok(c.clone());
        }
        let log = match ChatKind::of(project).log_file() {
            Some(file) => self.dir_of(project).join(file),
            None => self.projects().chat_log_path(project),
        };
        let chat = Arc::new(ProjectChat::load(project, &log));
        chats.insert(project.to_string(), chat.clone());
        Ok(chat)
    }

    pub fn status(&self, project: &str) -> ChatStatus {
        let prime = self.primes.get(project);
        let session_id = prime.as_ref().and_then(|p| p.session_id.clone());
        let last_turn = prime.and_then(|p| p.last_turn);
        // Bind first: a guard in the `match` scrutinee would live through the
        // arms, and `chat()` (which loads the transcript) locks `chats` again.
        let loaded = self.chats.lock().unwrap().get(project).cloned();
        // Not loaded yet: load it so the cost comes from the transcript.
        let chat = match loaded.map(Ok).unwrap_or_else(|| self.chat(project)) {
            Ok(chat) => chat,
            Err(_) => return ChatStatus { session_id, last_turn, ..Default::default() },
        };
        let st = chat.state.lock().unwrap();
        ChatStatus {
            busy: st.busy,
            queued: st.queue.len(),
            session_id,
            total_cost_usd: st.total_cost,
            runs_cost_usd: if ChatKind::of(project).is_standalone() { 0.0 } else { runs_cost(&self.engine.list_runs(), project) },
            last_error: st.last_error.clone(),
            last_turn,
            context_tokens: st.context_tokens,
            compacting: st.compacting,
        }
    }

    /// Busy/idle (and queued messages) of event targets, for a page's activity header.
    pub fn target_states(&self, project: &str, targets: &[Target]) -> Vec<TargetState> {
        targets
            .iter()
            .map(|t| match t {
                Target::Prime => {
                    let s = self.status(project);
                    TargetState { target: t.label(), state: if s.busy { "working" } else { "idle" }, queued: s.queued }
                }
                Target::Worker { name, worktree } => {
                    let busy = self.engine.projects().is_instance_busy(project, name, worktree.as_deref().unwrap_or(""));
                    TargetState { target: t.label(), state: if busy { "working" } else { "idle" }, queued: 0 }
                }
            })
            .collect()
    }

    fn emit_status(&self, chat: &ProjectChat) {
        let status = self.status(&chat.project_id);
        let _ = chat.events.send(ChatEvent::Status { status });
        let _ = self.status_tx.send(chat.project_id.clone());
    }

    /// Transcript + status + live events (subscribe before reading so nothing is missed).
    pub fn subscribe(&self, project: &str) -> Result<(u64, Vec<LogEntry>, ChatStatus, broadcast::Receiver<ChatEvent>)> {
        let chat = self.chat(project)?;
        let rx = chat.events.subscribe();
        let entries = chat.entries.lock().unwrap().clone();
        let seq = entries.last().map(|e| e.seq).unwrap_or(0);
        Ok((seq, entries, self.status(project), rx))
    }

    pub fn entries(&self, project: &str) -> Result<(u64, Vec<LogEntry>)> {
        let chat = self.chat(project)?;
        let entries = chat.entries.lock().unwrap().clone();
        Ok((entries.last().map(|e| e.seq).unwrap_or(0), entries))
    }

    /// A user message for Prime: starts a turn, or steers the running one.
    pub fn send_user(self: &Arc<Self>, project: &str, text: &str, author: &str, images: Vec<ChatImage>) -> Result<Delivery> {
        let text = text.trim();
        anyhow::ensure!(!text.is_empty() || !images.is_empty(), "message is empty");
        anyhow::ensure!(
            self.projects().get(project).is_none_or(|p| p.archived_at.is_none()),
            "the project is archived; restore it to chat with Prime"
        );
        anyhow::ensure!(images.len() <= 20, "at most 20 images per message");
        let mut labels = HashSet::new();
        for img in &images {
            anyhow::ensure!(valid_image_label(&img.label), "invalid image label `{}`", img.label);
            anyhow::ensure!(labels.insert(img.label.clone()), "duplicate image label `{}`", img.label);
            let media = valid_image_file(&img.file).with_context(|| format!("invalid image file `{}`", img.file))?;
            anyhow::ensure!(media == img.media_type, "media type of `{}` doesn't match", img.file);
            anyhow::ensure!(self.image_path(project, &img.file).is_file(), "image `{}` not found (upload it first)", img.file);
        }
        let chat = self.chat(project)?;
        // Read the files before taking the lock: a busy turn may take the message.
        let loaded = self.load_images(&chat, images.clone());
        let delivery = {
            // Append under the state lock so the transcript order matches delivery.
            let mut st = chat.state.lock().unwrap();
            let delivery = route(&mut st, Incoming::User { text, author, images: &images, loaded });
            chat.append(LogBody::UserMessage {
                text: text.to_string(),
                author: Some(author.to_string()),
                images,
                steer: delivery == Delivery::Steered,
            });
            delivery
        };
        self.kick(&chat);
        Ok(delivery)
    }

    /// Pause or resume a project: a paused one starts no Prime turns and no runs
    /// (messages stay queued); resuming starts the queued turn.
    pub fn set_paused(self: &Arc<Self>, project: &str, paused: bool, actor: &str) -> Result<()> {
        let was = self.projects().get(project).with_context(|| format!("project `{project}` not found"))?.paused_at.is_some();
        if was == paused {
            return Ok(());
        }
        self.projects().update(project, |p| p.paused_at = paused.then(Utc::now))?;
        let chat = self.chat(project)?;
        chat.notice(if paused { format!("Project paused by {actor}: no new Prime turns or runs until it is resumed") } else { format!("Project resumed by {actor}") }, "info", None);
        self.kick(&chat);
        Ok(())
    }

    /// Spend (USD) of Prime's turns in this chat: (today, last 7 days, total).
    pub fn spend(&self, project: &str) -> (f64, f64, f64) {
        let Ok(chat) = self.chat(project) else { return (0.0, 0.0, 0.0) };
        let now = Utc::now();
        let (day, week) = (now - chrono::Duration::hours(24), now - chrono::Duration::days(7));
        let entries = chat.entries.lock().unwrap();
        let (mut d, mut w, mut t) = (0.0, 0.0, 0.0);
        let mut fold = CostFold::default();
        for e in entries.iter() {
            if let LogBody::AgentResult { cost_usd, cumulative_cost_usd, .. } = &e.body {
                let cost_usd = &fold.turn_cost(*cost_usd, *cumulative_cost_usd);
                t += cost_usd;
                if e.ts >= week {
                    w += cost_usd;
                }
                if e.ts >= day {
                    d += cost_usd;
                }
            }
        }
        (d, w, t)
    }

    /// A message from Forge to the overseer: same path as notices to Prime
    /// (steered into a running turn, else queued, else it starts a turn).
    pub fn notify_overseer(self: &Arc<Self>, text: String) {
        let Ok(chat) = self.chat(OVERSEER_ID) else { return };
        self.deliver_to_prime(&chat, text);
    }

    /// Tests: mark a chat busy without a live session, so messages queue and no turn starts.
    #[cfg(test)]
    pub(crate) fn hold_for_test(&self, id: &str) {
        self.chat(id).unwrap().state.lock().unwrap().busy = true;
    }

    /// Time of the chat's newest transcript entry.
    pub fn last_entry_at(&self, project: &str) -> Option<chrono::DateTime<Utc>> {
        let chat = self.chat(project).ok()?;
        let entries = chat.entries.lock().unwrap();
        entries.last().map(|e| e.ts)
    }

    /// A message from Forge to Prime (not shown as a user message).
    pub fn notify_prime(self: &Arc<Self>, project: &str, text: String) {
        let Ok(chat) = self.chat(project) else { return };
        self.deliver_to_prime(&chat, text);
    }

    pub fn notice(&self, project: &str, text: impl Into<String>, level: &str, run_id: Option<String>) {
        if let Ok(chat) = self.chat(project) {
            chat.notice(text, level, run_id);
        }
    }

    pub fn log_run_started(&self, project: &str, run_id: &str, pipeline: &str, label: Option<String>) {
        if let Ok(chat) = self.chat(project) {
            chat.append(LogBody::RunStarted { run_id: run_id.into(), pipeline: pipeline.into(), label });
        }
    }

    /// Stop the running turn and drop queued messages.
    pub fn stop(&self, project: &str, actor: &str) -> Result<bool> {
        let chat = self.chat(project)?;
        let (was_busy, dropped) = {
            let mut st = chat.state.lock().unwrap();
            let dropped = st.queue.len();
            st.queue.clear();
            // The turn is being cancelled: nothing may be steered into it any more.
            st.steer = None;
            if let Some(c) = &st.cancel {
                c.cancel();
            }
            (st.busy, dropped)
        };
        if was_busy || dropped > 0 {
            chat.notice(format!("Stopped by {actor}"), "warning", None);
        }
        self.emit_status(&chat);
        Ok(was_busy)
    }

    /// Start a new Prime conversation (the transcript stays, Prime forgets it).
    pub fn reset(&self, project: &str, actor: &str) -> Result<()> {
        self.stop(project, actor)?;
        self.primes.update(project, |p| {
            p.session_id = None;
            p.fork_from = None;
            p.resumed_from = None;
        })?;
        let chat = self.chat(project)?;
        let who = ChatKind::of(project).who();
        chat.notice(format!("New conversation started by {actor}: {who} no longer remembers the messages above."), "info", None);
        {
            let mut st = chat.state.lock().unwrap();
            st.last_error = None;
            st.context_tokens = None;
        }
        self.emit_status(&chat);
        Ok(())
    }

    /// Compact the chat's Claude Code session: a turn whose prompt is the
    /// `/compact` slash command (with optional focus `instructions`), which Claude
    /// Code handles in headless stream-json mode (it emits a `compact_boundary`
    /// event, logged as "context compacted"). The conversation and the transcript
    /// stay; the agent's context shrinks.
    ///
    /// Only offered when the chat is idle with nothing queued: a compaction is
    /// its own turn and must not be mixed with other messages or race a running
    /// turn that is using the session. Messages that arrive while it runs queue
    /// as usual and start the next turn afterwards.
    pub fn compact(self: &Arc<Self>, project: &str, instructions: Option<&str>, actor: &str) -> Result<()> {
        let chat = self.chat(project)?;
        anyhow::ensure!(
            self.projects().get(project).is_none_or(|p| p.archived_at.is_none()),
            "the project is archived; restore it to compact Prime's context"
        );
        let who = ChatKind::of(project).who_inline();
        anyhow::ensure!(self.primes.get(project).is_some_and(|p| p.session_id.is_some()), "{who} has no conversation to compact yet");
        let instructions = instructions.map(str::trim).filter(|s| !s.is_empty());
        if let Some(i) = instructions {
            anyhow::ensure!(i.len() <= 2000 && !i.contains('\n'), "the focus instructions must be one line of at most 2000 characters");
        }
        {
            let mut st = chat.state.lock().unwrap();
            anyhow::ensure!(!st.busy && st.queue.is_empty(), "{who} is working; compact when it is idle (or stop it first)");
            st.busy = true;
            st.compacting = true;
        }
        chat.notice(
            format!("{actor} started compacting {who}'s context{}.", instructions.map(|i| format!(" (focus: {})", truncate(i, 200))).unwrap_or_default()),
            "info",
            None,
        );
        let prompt = match instructions {
            Some(i) => format!("/compact {i}"),
            None => "/compact".to_string(),
        };
        let (this, actor) = (self.clone(), actor.to_string());
        tokio::spawn(async move {
            this.run_compact(&chat, prompt, &actor).await;
            // Whatever queued meanwhile runs now (busy is still set by `compact`).
            this.turn_loop(chat).await;
        });
        Ok(())
    }

    async fn run_compact(&self, chat: &Arc<ProjectChat>, prompt: String, actor: &str) {
        let who = ChatKind::of(&chat.project_id).who();
        let log_from = chat.entries.lock().unwrap().len();
        chat.state.lock().unwrap().turn = TurnCtx::default();
        self.emit_status(chat);
        let outcome = self.run_attempt(chat, prompt, Vec::new()).await;
        let (detail, compacted) = {
            let entries = chat.entries.lock().unwrap();
            let detail = entries.iter().skip(log_from).rev().find_map(|e| match &e.body {
                LogBody::AgentResult { result: Some(r), .. } if !r.trim().is_empty() => Some(truncate(r.trim(), 500)),
                _ => None,
            });
            let compacted = entries.iter().skip(log_from).any(|e| matches!(&e.body, LogBody::System { text } if text == "context compacted"));
            (detail, compacted)
        };
        {
            let mut st = chat.state.lock().unwrap();
            st.compacting = false;
            st.last_error = match &outcome {
                AttemptOutcome::Failed(e) | AttemptOutcome::NotStarted(e) => Some(e.clone()),
                _ => None,
            };
            if outcome == AttemptOutcome::Completed {
                st.context_tokens = None;
            }
        }
        let result = detail.map(|d| format!(" Result: {d}")).unwrap_or_default();
        match outcome {
            AttemptOutcome::Completed if compacted => chat.notice(format!("Context compacted ({actor}): {who} keeps the conversation with a shorter context.{result}"), "info", None),
            AttemptOutcome::Completed => chat.notice(format!("Compaction ended without a compaction event; the context may be unchanged.{result}"), "warning", None),
            AttemptOutcome::Cancelled => chat.notice("Compaction was stopped.", "warning", None),
            AttemptOutcome::Failed(e) | AttemptOutcome::NotStarted(e) => chat.notice(format!("Compaction failed: {e}"), "error", None),
        }
        self.emit_status(chat);
    }

    /// Where a chat image is stored: `<project>/images/<file>`.
    pub fn image_path(&self, project: &str, file: &str) -> PathBuf {
        self.dir_of(project).join("images").join(file)
    }

    /// Store an uploaded image for the project's chat. The type comes from the
    /// bytes, not from what the client claimed. Returns (file, media type).
    pub fn save_image(&self, project: &str, bytes: &[u8]) -> Result<(String, String)> {
        anyhow::ensure!(self.exists(project), "project `{project}` not found");
        anyhow::ensure!(!bytes.is_empty(), "the image is empty");
        anyhow::ensure!(bytes.len() <= MAX_IMAGE_BYTES, "the image is larger than {} MB", MAX_IMAGE_BYTES / (1024 * 1024));
        let (media, ext) = sniff_image(bytes).context("not a PNG, JPEG, GIF or WebP image")?;
        let file = format!("{}.{ext}", uuid::Uuid::new_v4());
        let path = self.image_path(project, &file);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, bytes)?;
        Ok((file, media.to_string()))
    }

    /// Forget a project's chat (the project is being deleted).
    pub fn close(&self, project: &str) {
        self.chats.lock().unwrap().remove(project);
        self.tokens.lock().unwrap().remove(project);
    }

    /// Make Prime's next conversation continue a fork of an imported Claude
    /// Code session (already installed where Claude Code finds it).
    pub fn resume_from(&self, project: &str, session_id: &str, actor: &str) -> Result<()> {
        anyhow::ensure!(!self.status(project).busy, "Prime is working; stop it first");
        let sid = session_id.to_string();
        self.primes.update(project, |p| {
            p.session_id = None;
            p.fork_from = Some(sid.clone());
            p.resumed_from = Some(sid.clone());
        })?;
        let chat = self.chat(project)?;
        chat.notice(
            format!("{actor} attached Claude Code session `{session_id}`: Prime continues that conversation from the next message (as a fork; the original session is untouched)."),
            "info",
            None,
        );
        self.emit_status(&chat);
        Ok(())
    }

    fn kick(self: &Arc<Self>, chat: &Arc<ProjectChat>) {
        {
            let mut st = chat.state.lock().unwrap();
            // A paused project keeps its messages queued until it is resumed.
            let paused = self.projects().get(&chat.project_id).is_some_and(|p| p.paused_at.is_some());
            if st.busy || st.queue.is_empty() || paused {
                drop(st);
                self.emit_status(chat);
                return;
            }
            st.busy = true;
        }
        self.emit_status(chat);
        tokio::spawn(self.clone().turn_loop(chat.clone()));
    }

    async fn turn_loop(self: Arc<Self>, chat: Arc<ProjectChat>) {
        loop {
            let batch: Vec<Pending> = {
                let mut st = chat.state.lock().unwrap();
                if st.queue.is_empty() {
                    st.busy = false;
                    st.cancel = None;
                    break;
                }
                let batch: Vec<Pending> = st.queue.drain(..).collect();
                self.engine.events().deliveries().prime_turn_started(&chat.project_id);
                batch
            };
            let mut from_overseer = batch.iter().any(|p| matches!(p, Pending::User { author, .. } if author == "overseer"));
            let log_from = chat.entries.lock().unwrap().len();
            self.emit_status(&chat);
            let mut images = Vec::new();
            let mut event_images = Vec::new();
            let prompt = batch
                .into_iter()
                .map(|p| match p {
                    Pending::User { text, author, images: imgs } => {
                        images.extend(imgs);
                        format!("[{author}] {text}")
                    }
                    Pending::Forge { text } => text,
                    Pending::Event { text, images: imgs } => {
                        event_images.extend(imgs);
                        text
                    }
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            let mut images = self.load_images(&chat, images);
            images.extend(event_images);
            let recovery = std::mem::take(&mut chat.state.lock().unwrap().recovery_next);
            let ok = self.run_turn(&chat, prompt, images, recovery).await;
            let steered = {
                let mut st = chat.state.lock().unwrap();
                std::mem::take(&mut st.overseer_steered)
            };
            from_overseer |= steered;
            self.engine.events().deliveries().prime_turn_ended(&chat.project_id, ok);
            let hook = self.turn_hook.read().unwrap().clone();
            if let Some(hook) = hook {
                let reply = chat.entries.lock().unwrap().iter().skip(log_from).rev().find_map(|e| match &e.body {
                    LogBody::AgentText { text } if !text.trim().is_empty() => Some(text.clone()),
                    _ => None,
                });
                hook(TurnEnd { project: chat.project_id.clone(), from_overseer, reply: reply.unwrap_or_default(), ok });
            }
        }
        self.emit_status(&chat);
    }

    /// Read the images of a turn's messages for Prime (base64). A missing file
    /// is reported in the chat and left out rather than failing the turn.
    fn load_images(&self, chat: &ProjectChat, images: Vec<ChatImage>) -> Vec<PromptImage> {
        use base64::Engine as _;
        images
            .into_iter()
            .filter_map(|img| match std::fs::read(self.image_path(&chat.project_id, &img.file)) {
                Ok(bytes) => Some(PromptImage {
                    label: img.label,
                    media_type: img.media_type,
                    data: base64::engine::general_purpose::STANDARD.encode(bytes),
                }),
                Err(e) => {
                    chat.notice(format!("Couldn't attach [{}] for Prime: {e}", img.label), "warning", None);
                    None
                }
            })
            .collect()
    }

    fn system_prompt(&self, project: &Project) -> String {
        let mut s = String::from(PRIME_PROMPT);
        s.push_str("\n\n## This project\n\n");
        s.push_str(&format!("- name: {} (id `{}`)\n- workspace: `{}`\n", project.name, project.id, project.workspace));
        if let Some(d) = &project.description {
            s.push_str(&format!("- description: {d}\n"));
        }
        s.push_str("- built-in worker types (define_worker(name, type)):\n");
        for t in crate::worker_types::WORKER_TYPES {
            s.push_str(&format!("  - `{}`: {}\n", t.id, t.summary));
        }
        if project.workers.is_empty() {
            s.push_str("- workers: none defined yet\n");
        } else {
            s.push_str("- workers:\n");
            for w in project.workers.values() {
                let role = crate::worker_types::summary_line(w).chars().take(240).collect::<String>();
                let memory = if w.has_memory() { "has memory" } else { "fresh" };
                let fmt_labels = |id: &str| match w.instances.get(id) {
                    Some(i) if !i.labels.is_empty() => format!(" [{}]", i.labels.join(", ")),
                    _ => String::new(),
                };
                s.push_str(&format!("  - `{}` ({memory}): {role}\n", w.name));
                let main = fmt_labels("");
                if !main.is_empty() {
                    s.push_str(&format!("    - main workspace{main}\n"));
                }
                for wt in project.worktrees.values().filter(|t| t.worker == w.name) {
                    let mem = w.instances.get(&wt.id()).is_some_and(|i| i.session_id.is_some());
                    s.push_str(&format!(
                        "    - worktree `{}`{} (branch `{}` from `{}`, {})\n",
                        wt.id(),
                        fmt_labels(&wt.id()),
                        wt.branch,
                        wt.base,
                        if mem { "worker has memory there" } else { "no memory there yet" }
                    ));
                }
            }
        }
        if project.prime.can_edit {
            s.push_str("- mode: **can edit**: you may edit files and run commands in the workspace directly (see \"Editing the workspace\"); never commit, push, deploy or restart services unless the user asks\n");
        } else {
            s.push_str("- mode: **read-only**: you can read the workspace but not edit files or run commands; pipeline nodes and workers make the changes\n");
        }
        if let Some(sid) = &project.prime.resumed_from {
            s.push_str(&format!(
                "- this conversation continues an imported Claude Code session (`{sid}`): the earlier messages are from that session, before you became this project's Prime. Its tools may differ from yours now.
"
            ));
        }
        let pipelines: Vec<String> = self.engine.project_pipelines(&project.id).list_pipelines().into_iter().map(|p| format!("`{}`", p.name)).collect();
        s.push_str(&format!(
            "- project pipelines: {}\n",
            if pipelines.is_empty() { "none yet".to_string() } else { pipelines.join(", ") }
        ));
        s
    }

    fn overseer_prompt(&self) -> String {
        let mut s = String::from(OVERSEER_PROMPT);
        s.push_str(&format!("\n\n## Now\n\n- date: {}\n", Utc::now().format("%Y-%m-%d")));
        s
    }

    fn write_mcp_config(&self, project: &str) -> Result<PathBuf> {
        let base = self.mcp_base.read().unwrap().clone().context("Prime needs the Forge server: its MCP endpoint is not available")?;
        let kind = ChatKind::of(project);
        let cfg = json!({
            "mcpServers": {
                (kind.mcp_server()): {
                    "type": "http",
                    "url": format!("{base}/mcp/{}", kind.mcp_segment(project)),
                    "headers": { "Authorization": format!("Bearer {}", self.token(project)) }
                }
            }
        });
        let path = self.dir_of(project).join("mcp.json");
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, serde_json::to_vec_pretty(&cfg)?)?;
        Ok(path)
    }

    /// One turn: attempts until the agent ended it with `end_turn` (or it is
    /// clear nothing is pending), at most [turn::MAX_RETRIES] reminders. Stores the
    /// turn status (see docs/turns.md).
    async fn run_turn(self: &Arc<Self>, chat: &Arc<ProjectChat>, prompt: String, images: Vec<PromptImage>, recovery: bool) -> bool {
        let id = chat.project_id.clone();
        let who = ChatKind::of(&id).who();
        let started = Utc::now();
        chat.state.lock().unwrap().turn = TurnCtx { started_at: Some(started), recovery, ..Default::default() };
        self.primes.update_warn(&id, |p| p.last_turn = Some(TurnStatus::running(started, recovery)));
        self.emit_status(chat);
        let (mut prompt, mut images) = (prompt, images);
        let ok = loop {
            chat.state.lock().unwrap().turn.begin_attempt();
            let outcome = self.run_attempt(chat, prompt, images).await;
            let (verdict, retries) = {
                let mut st = chat.state.lock().unwrap();
                // The one place that records how the attempt went.
                st.last_error = match &outcome {
                    AttemptOutcome::Failed(e) | AttemptOutcome::NotStarted(e) => Some(e.clone()),
                    AttemptOutcome::Completed | AttemptOutcome::Cancelled => None,
                };
                (st.turn.verdict.take(), st.turn.retries)
            };
            let verdict = if outcome == AttemptOutcome::Completed { verdict } else { None };
            match verdict {
                Some(Verdict::Reprompt) => {
                    chat.state.lock().unwrap().turn.retries += 1;
                    chat.notice(format!("{who} ended its turn without end_turn; reminding it ({}/{})", retries + 1, turn::MAX_RETRIES), "warning", None);
                    prompt = turn::REPROMPT.to_string();
                    images = Vec::new();
                }
                Some(Verdict::Final(t)) => {
                    if t.status == TurnState::Unfinished {
                        self.on_unfinished(chat, &t);
                    }
                    break true;
                }
                None => {
                    // Failed, stopped or could not start: no verdict from the agent.
                    let summary = match outcome {
                        AttemptOutcome::Cancelled => "stopped before it finished".to_string(),
                        AttemptOutcome::Failed(e) | AttemptOutcome::NotStarted(e) => e,
                        AttemptOutcome::Completed => "the turn did not run".into(),
                    };
                    let t = TurnStatus::finished(TurnState::Unfinished, summary, started, retries, recovery);
                    self.primes.update_warn(&id, |p| p.last_turn = Some(t));
                    break false;
                }
            }
        };
        self.emit_status(chat);
        ok
    }

    /// A turn ended without end_turn even after the reminders: tell the chat and the overseer.
    fn on_unfinished(self: &Arc<Self>, chat: &Arc<ProjectChat>, t: &TurnStatus) {
        let kind = ChatKind::of(&chat.project_id);
        chat.notice(
            format!("{} ended a turn without calling end_turn, even after {} reminders: its work may be unfinished.", kind.who(), t.retries),
            "error",
            None,
        );
        if kind == ChatKind::Prime {
            self.notify_overseer(format!(
                "[forge] Prime of project `{}` ended a turn without end_turn after {} reminders (status unfinished). It may have stopped in the middle of something; check the project chat.",
                chat.project_id, t.retries
            ));
        }
    }

    /// The `end_turn` tool of Prime (a project) or the overseer: validate and record
    /// what the running turn amounts to. The turn ends normally afterwards.
    pub fn end_turn(&self, chat_id: &str, args: &Value) -> Result<TurnStatus, String> {
        let chat = self.chat(chat_id).map_err(|e| e.to_string())?;
        let scope = ChatKind::of(chat_id).question_scope(chat_id);
        let end = turn::parse_end_turn(args, |given| turn::find_open_question(self.engine.questions(), scope, |q| q.asker.is_prime(), given))?;
        let mut st = chat.state.lock().unwrap();
        let started = st.turn.started_at.unwrap_or_else(Utc::now);
        st.turn.end = Some(end.clone());
        Ok(TurnStatus::from_end(end, started, st.turn.retries, st.turn.recovery))
    }

    // -- restart recovery ------------------------------------------------------------

    /// On startup: a Prime/overseer turn that was still running when the server
    /// stopped is marked `interrupted`, and the agent is re-prompted once (a turn
    /// that was itself a recovery turn is only flagged: no loop).
    pub fn recover_interrupted(self: &Arc<Self>) {
        let mut ids: Vec<String> = self.projects().list().into_iter().map(|p| p.id).collect();
        ids.push(OVERSEER_ID.to_string());
        for id in ids {
            let Some(last) = self.primes.get(&id).and_then(|p| p.last_turn) else { continue };
            if last.status != TurnState::Running {
                continue;
            }
            let Ok(chat) = self.chat(&id) else { continue };
            let mut t = last.clone();
            t.status = TurnState::Interrupted;
            t.ended_at = Some(Utc::now());
            t.summary = "interrupted by a server restart or crash".into();
            self.primes.update_warn(&id, |p| p.last_turn = Some(t.clone()));
            chat.append(LogBody::AgentResult { subtype: "interrupted".into(), is_error: true, num_turns: 0, cost_usd: 0.0, cumulative_cost_usd: None, result: None, structured_output: None, turn: Some(t.clone()) });
            if last.recovery {
                chat.notice("The recovery turn was interrupted too; not retrying again. Look at what it was doing.", "error", None);
                if ChatKind::of(&id) == ChatKind::Prime {
                    self.notify_overseer(format!("[forge] Prime of project `{id}` was interrupted twice in a row (a restart or crash); it was not re-prompted again."));
                }
                continue;
            }
            let recent = {
                let entries = chat.entries.lock().unwrap();
                let mut lines: Vec<String> = entries
                    .iter()
                    .rev()
                    .filter_map(|e| match &e.body {
                        LogBody::AgentText { text } => Some(format!("[you] {}", truncate(text.trim(), 400))),
                        LogBody::UserMessage { text, author, .. } => Some(format!("[{}] {}", author.as_deref().unwrap_or("user"), truncate(text.trim(), 400))),
                        LogBody::ToolUse { name, .. } => Some(format!("[you called {name}]")),
                        LogBody::Notice { text, .. } => Some(format!("[forge] {}", truncate(text.trim(), 200))),
                        _ => None,
                    })
                    .take(3)
                    .collect();
                lines.reverse();
                lines.join(" | ")
            };
            let text = turn::recovery_prompt(last.started_at, &recent);
            chat.notice("Restart recovery: the previous turn was interrupted; re-prompting once.", "warning", None);
            {
                let mut st = chat.state.lock().unwrap();
                st.recovery_next = true;
                st.queue.push_back(Pending::Forge { text });
            }
            self.kick(&chat);
        }
    }

    async fn run_attempt(&self, chat: &Arc<ProjectChat>, prompt: String, images: Vec<PromptImage>) -> AttemptOutcome {
        let id = chat.project_id.clone();
        let kind = ChatKind::of(&id);
        let project = self.projects().get(&id);
        if project.is_none() && kind == ChatKind::Prime {
            return AttemptOutcome::NotStarted("the project no longer exists".into());
        }
        let prime = self.primes.get(&id).unwrap_or_default();
        let Some(runtime) = self.engine.agent_runtime(crate::runtime::DEFAULT_RUNTIME) else {
            chat.notice("The Claude Code CLI was not found on the server, so Prime can't run.", "error", None);
            return AttemptOutcome::NotStarted("Claude Code CLI not found".into());
        };
        let mcp_config = match self.write_mcp_config(&id) {
            Ok(p) => p,
            Err(e) => {
                chat.notice(format!("{e:#}"), "error", None);
                return AttemptOutcome::NotStarted(format!("{e:#}"));
            }
        };
        let mut system_prompt = match &project {
            Some(project) => self.system_prompt(project),
            None => self.overseer_prompt(),
        };
        let cwd = project.as_ref().map(|p| PathBuf::from(&p.workspace)).unwrap_or_else(|| self.engine.config().default_workspace.clone());
        let who = kind.who_inline();
        {
            // Auto-recall: notes of the knowledge base that fit this turn's messages.
            let (p, text) = (id.clone(), prompt.clone());
            let compacting = chat.state.lock().unwrap().compacting;
            if let Some(found) = if compacting { None } else { self.engine.knowledge().run(move |k| k.auto_recall(&p, &text)).await } {
                system_prompt.push_str("\n\n");
                system_prompt.push_str(&found.block);
                let ids: Vec<&str> = found.ids.iter().map(|i| i.get(..8).unwrap_or(i)).collect();
                chat.notice(format!("Recalled {} knowledge note(s) for {who}: {}", ids.len(), ids.join(", ")), "info", None);
            }
        }
        let cancel = CancellationToken::new();
        chat.state.lock().unwrap().cancel = Some(cancel.clone());
        let mut resume = prime.session_id.clone();
        // No conversation yet but an imported session: fork it.
        let mut fork = false;
        if resume.is_none() {
            if let Some(src) = prime.fork_from.clone() {
                resume = Some(src);
                fork = true;
            }
        }
        let mut outcome = AttemptOutcome::Completed;
        // Ignored by the runtime unless `resume` continues that very session (not a fork).
        let prior_cost = prime.session_cost_usd;
        for attempt in 0..2 {
            let mut env = IndexMap::new();
            env.insert("FORGE_PROJECT".to_string(), id.clone());
            let (allowed_tools, permission_mode) = kind.tools(prime.can_edit);
            let req = AgentRequest {
                prompt: prompt.clone(),
                images: images.clone(),
                system_prompt: Some(system_prompt.clone()),
                model: prime.model.clone(),
                allowed_tools,
                permission_mode,
                cwd: cwd.clone(),
                resume: resume.clone(),
                fork,
                prior_cost_usd: if prior_cost > 0.0 { prior_cost } else { chat.state.lock().unwrap().legacy_session_cost },
                env,
                extra_args: vec!["--mcp-config".into(), mcp_config.display().to_string(), "--strict-mcp-config".into()],
                session_name: Some(kind.session_name(&id)),
                ..Default::default()
            };
            let sink = Arc::new(ChatSink { chat: chat.clone(), primes: self.primes.clone(), project: id.clone(), info: Mutex::new(AgentInfo::default()) });
            let (tx, rx) = mpsc::unbounded_channel();
            // A compaction takes no steered messages: everything sent meanwhile queues for the next turn.
            // (The sender is kept alive so the runtime doesn't see its input as closed.)
            let _input_guard = tx.clone();
            {
                let mut st = chat.state.lock().unwrap();
                st.track = SteerTrack::default();
                st.steer = if st.compacting { None } else { Some(tx) };
            }
            let result = runtime.run(req, AgentIo { sink, input: rx, cancel: cancel.clone() }).await;
            let requeued = {
                let mut st = chat.state.lock().unwrap();
                finish_session(&mut st, matches!(result, Err(AgentError::Cancelled)));
                std::mem::take(&mut st.requeued_events)
            };
            for ev in requeued {
                self.engine.events().deliveries().requeued(&chat.project_id, &ev, &Target::Prime);
            }
            match result {
                Ok(r) => {
                    if let Some(sid) = r.session_id.clone() {
                        self.primes.update_warn(&id, |p| {
                            p.session_id = Some(sid);
                            p.fork_from = None;
                            p.session_cost_usd = r.cumulative_cost_usd;
                        });
                    }
                    let mut st = chat.state.lock().unwrap();
                    st.total_cost += r.cost_usd;
                    st.legacy_session_cost = r.cumulative_cost_usd;
                    if r.context_tokens.is_some() {
                        st.context_tokens = r.context_tokens;
                    }
                    if r.is_error {
                        outcome = AttemptOutcome::Failed(format!("{}: {}", r.subtype, r.result.clone().unwrap_or_default()));
                    }
                    break;
                }
                Err(AgentError::MissingSession(_)) if attempt == 0 && resume.is_some() => {
                    let text = if fork {
                        "Claude Code couldn't find the imported session; starting a new conversation."
                    } else {
                        "Prime's previous session no longer exists; starting a new conversation."
                    };
                    chat.notice(text, "warning", None);
                    self.primes.update_warn(&id, |p| {
                        p.session_id = None;
                        p.fork_from = None;
                    });
                    resume = None;
                    fork = false;
                }
                Err(AgentError::Failed(msg) | AgentError::MissingSession(msg)) => {
                    chat.notice(format!("{} failed: {msg}", kind.who()), "error", None);
                    outcome = AttemptOutcome::Failed(msg);
                    break;
                }
                Err(AgentError::Cancelled) => {
                    outcome = AttemptOutcome::Cancelled;
                    break;
                }
            }
        }
        chat.state.lock().unwrap().cancel = None;
        outcome
    }

    // -- ask a human ---------------------------------------------------------

    /// A question changed: tell the chat stream, keep the record, and hand a
    /// non-blocking answer to Prime.
    fn on_question(self: &Arc<Self>, q: &crate::questions::Question) {
        use crate::questions::{status_word, QuestionStatus};
        let Some(project) = q.project.clone() else { return };
        let Ok(chat) = self.chat(&project) else { return };
        if q.status != QuestionStatus::Open {
            chat.append(LogBody::Question {
                id: q.id.clone(),
                asker: log_asker(&q.asker),
                question: q.question.clone(),
                context: q.context.clone(),
                options: q.options.clone(),
                status: status_word(q.status).into(),
                answer: match q.status {
                    QuestionStatus::Answered => q.answer.as_ref().map(|a| a.display()),
                    QuestionStatus::Dismissed => q.explanation.clone(),
                    _ => None,
                },
                by: q.resolved_by.clone(),
                run_id: q.run_id.clone(),
            });
        }
        let _ = chat.events.send(ChatEvent::Question { question: q.clone() });
        if q.asker.is_prime() && !q.wait && matches!(q.status, QuestionStatus::Answered | QuestionStatus::Dismissed) {
            self.deliver_to_prime(&chat, q.message());
        }
    }

    /// A message from the human's reply to Prime: starts a turn when Prime is idle;
    /// steered into the running turn when possible, else queued for the next turn.
    fn deliver_to_prime(self: &Arc<Self>, chat: &Arc<ProjectChat>, text: String) {
        let first = text.lines().next().unwrap_or("").chars().take(120).collect::<String>();
        if self.deliver_prime(chat, text, vec![], None) == DeliveryOutcome::Steered {
            chat.steered_notice(format!("Delivered to {} mid-turn: {first}", ChatKind::of(&chat.project_id).who_inline()));
        }
    }

    /// The one delivery path to Prime for Forge-originated messages. Idle: the
    /// message starts a turn; busy with a live session: steered into it; busy
    /// otherwise: queued. `event` marks a [`ForgeEvent`] message (which can
    /// carry images; if the turn ends before answering a steered one, it is
    /// queued again as text only).
    fn deliver_prime(self: &Arc<Self>, chat: &Arc<ProjectChat>, text: String, images: Vec<PromptImage>, event: Option<&ForgeEvent>) -> DeliveryOutcome {
        let outcome = {
            let mut st = chat.state.lock().unwrap();
            let outcome = match route(&mut st, Incoming::Forge { text, images, event: event.map(|e| e.id.clone()) }) {
                Delivery::Started => DeliveryOutcome::Started,
                Delivery::Steered => DeliveryOutcome::Steered,
                Delivery::Queued => DeliveryOutcome::Queued,
            };
            // Under the state lock, so a turn can't take the queue between delivery and tracking.
            if let Some(ev) = event {
                let how = match outcome {
                    DeliveryOutcome::Started => "started",
                    DeliveryOutcome::Steered => "steered",
                    _ => "queued",
                };
                self.engine.events().deliveries().delivered(&ev.project, &ev.id, &Target::Prime, how, outcome != DeliveryOutcome::Queued, None);
            }
            outcome
        };
        self.kick(chat);
        outcome
    }

    // -- event delivery ------------------------------------------------------------

    /// Deliver an event to one target (see docs/events.md). `message.text` is
    /// extra text for the agent; the event header and its `data` are added.
    ///
    /// EXTENSION POINT: to support a new kind of target, add a [`Target`]
    /// variant and a match arm here that returns the matching
    /// [`DeliveryOutcome`]. Worker targets are filled in by the trigger system
    /// in [`ChatManager::deliver_to_worker`].
    pub fn deliver(self: &Arc<Self>, project: &str, target: &Target, message: AgentMessage, from: &ForgeEvent) -> Result<DeliveryOutcome> {
        let chat = self.chat(project)?;
        match target {
            Target::Prime => {
                anyhow::ensure!(
                    self.projects().get(project).is_none_or(|p| p.archived_at.is_none()),
                    "the project is archived; restore it to deliver events to Prime"
                );
                Ok(self.deliver_prime(&chat, from.agent_text(&message.text), message.images, Some(from)))
            }
            Target::Worker { name, worktree } => self.deliver_to_worker(project, name, worktree.as_deref(), message, from),
        }
    }

    /// Deliver an event to a worker outside a run: a run of a one-node
    /// pipeline (see [`ChatManager::start_worker_run`]). `Queued` when the
    /// worker is busy (the node waits for its lock), else `Started`.
    fn deliver_to_worker(&self, project: &str, worker: &str, worktree: Option<&str>, message: AgentMessage, from: &ForgeEvent) -> Result<DeliveryOutcome> {
        let busy = self.engine.projects().is_instance_busy(project, worker, worktree.unwrap_or(""));
        let run = self.start_worker_run(project, worker, worktree, from.agent_text(&message.text), None, from.cause.clone(), None)?;
        let target = Target::Worker { name: worker.into(), worktree: worktree.map(String::from) };
        self.engine.events().deliveries().delivered(project, &from.id, &target, if busy { "queued" } else { "started" }, !busy, Some(run.id));
        Ok(if busy { DeliveryOutcome::Queued } else { DeliveryOutcome::Started })
    }

    /// Run a worker turn outside a pipeline as a RUN of an embedded one-node
    /// pipeline (an agent node with `worker: <name>` and `prompt` as its message),
    /// in `worktree` or the main workspace. It shows up in the runs list with
    /// logs and cost, uses the worker's memory for that place and waits for the
    /// worker's lock when it is busy. `cause` is the trigger behind it (loop guard).
    #[allow(clippy::too_many_arguments)]
    pub fn start_worker_run(
        &self,
        project: &str,
        worker: &str,
        worktree: Option<&str>,
        prompt: String,
        label: Option<String>,
        cause: Option<crate::events::TriggerCause>,
        created_by: Option<String>,
    ) -> Result<crate::model::Run> {
        self.start_worker_run_with_outputs(project, worker, worktree, prompt, label, cause, created_by, Vec::new(), None, false)
    }

    /// [`ChatManager::start_worker_run`] with declared structured `outputs` (the
    /// node's outputs, also the run's outputs) and an `origin` for the run list
    /// (default: `trigger` / `event`). With `create_from_type`, a worker that doesn't exist yet is
    /// accepted when it is named like a built-in worker type: the node creates
    /// it from the type (any other unknown name is refused).
    #[allow(clippy::too_many_arguments)]
    pub fn start_worker_run_with_outputs(
        &self,
        project: &str,
        worker: &str,
        worktree: Option<&str>,
        prompt: String,
        label: Option<String>,
        cause: Option<crate::events::TriggerCause>,
        created_by: Option<String>,
        outputs: Vec<forge_pipeline::OutputSpec>,
        origin: Option<&str>,
        create_from_type: bool,
    ) -> Result<crate::model::Run> {
        let p = self.engine.projects().get(project).with_context(|| format!("project `{project}` not found"))?;
        anyhow::ensure!(
            p.workers.contains_key(worker) || (create_from_type && crate::worker_types::worker_type(worker).is_some()),
            "worker `{worker}` not found in project `{project}` (define it with define_worker, or use a built-in type name: {})",
            crate::worker_types::type_ids()
        );
        if let Some(w) = worktree {
            anyhow::ensure!(p.worktrees.contains_key(w), "worktree `{w}` not found in project `{project}`");
        }
        anyhow::ensure!(crate::projects::valid_name(worker), "invalid worker name `{worker}`");
        // The message travels as a pipeline input so its text is never parsed as a template.
        let mut spec = json!({
            "name": "worker-turn",
            "description": format!("One turn of worker `{worker}`"),
            "inputs": [{"name": "message", "type": "string"}],
            "nodes": {"turn": {"agent": {"worker": worker, "prompt": "{{ inputs.message }}"}, "inputs": {"message": "pipeline.message"}}},
        });
        if !outputs.is_empty() {
            let wires: serde_json::Map<String, Value> = outputs.iter().map(|o| (o.name.clone(), Value::String(format!("turn.{}", o.name)))).collect();
            spec["nodes"]["turn"]["outputs"] = serde_json::to_value(&outputs)?;
            spec["output_values"] = Value::Object(wires);
        }
        let mut arguments = serde_json::Map::new();
        arguments.insert("message".into(), Value::String(prompt));
        let label = label.unwrap_or_else(|| format!("worker {worker}"));
        let run = self
            .engine
            .start_run(crate::StartRunRequest {
                yaml: Some(spec.to_string()),
                arguments,
                label: Some(label.clone()),
                project: Some(project.to_string()),
                worktree: worktree.map(String::from),
                created_by,
                origin: Some(origin.unwrap_or(if cause.is_some() { "trigger" } else { "event" }).into()),
                trigger: cause,
                ..Default::default()
            })
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        self.log_run_started(project, &run.id, &run.pipeline_name, Some(label));
        Ok(run)
    }

    /// Follow the event bus: show every event on the project's chat stream and
    /// deliver events that name targets, logging one notice per delivery.
    async fn watch_events(weak: std::sync::Weak<Self>, mut rx: broadcast::Receiver<ForgeEvent>) {
        loop {
            let ev = rx.recv().await;
            let Some(this) = weak.upgrade() else { break };
            match ev {
                Ok(ev) => this.on_event(&ev),
                Err(broadcast::error::RecvError::Lagged(n)) => tracing::warn!("event watcher lagged by {n} events"),
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    }

    fn on_event(self: &Arc<Self>, ev: &ForgeEvent) {
        let Ok(chat) = self.chat(&ev.project) else { return };
        let _ = chat.events.send(ChatEvent::ForgeEvent { event: ev.clone() });
        for target in &ev.targets {
            let text = ev.data.get("text").and_then(Value::as_str).unwrap_or("").to_string();
            let mut steered = false;
            let (line, level) = match self.deliver(&ev.project, target, AgentMessage { text, images: vec![] }, ev) {
                Ok(DeliveryOutcome::Unsupported(why)) => {
                    self.engine.events().deliveries().failed(&ev.project, &ev.id, target);
                    (format!("Event {} to {}: not delivered ({why})", ev.r#type, target.label()), "warning")
                }
                Ok(o) => {
                    steered = o == DeliveryOutcome::Steered;
                    (format!("Event {} to {}: {}", ev.r#type, target.label(), o.describe()), "info")
                }
                Err(e) => {
                    self.engine.events().deliveries().failed(&ev.project, &ev.id, target);
                    (format!("Event {} to {}: delivery failed ({e:#})", ev.r#type, target.label()), "warning")
                }
            };
            if steered {
                chat.steered_notice(line);
            } else {
                chat.notice(line, level, None);
            }
        }
    }

    // -- following Prime's runs ------------------------------------------------

    /// Forward project changes to the project's chat stream (if its chat is loaded).
    async fn watch_projects(weak: std::sync::Weak<Self>, mut rx: broadcast::Receiver<crate::projects::ProjectChange>) {
        loop {
            let ch = rx.recv().await;
            let Some(this) = weak.upgrade() else { break };
            match ch {
                Ok(ch) => {
                    let chat = this.chats.lock().unwrap().get(&ch.project).cloned();
                    if let Some(chat) = chat {
                        let _ = chat.events.send(ChatEvent::Project { reason: ch.reason.to_string() });
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    }

    async fn watch_runs(weak: std::sync::Weak<Self>, mut rx: broadcast::Receiver<GlobalEvent>) {
        loop {
            let ev = rx.recv().await;
            let Some(this) = weak.upgrade() else { break };
            match ev {
                Ok(ev) => this.on_global(ev),
                Err(broadcast::error::RecvError::Lagged(n)) => tracing::warn!("chat watcher lagged by {n} events"),
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    }

    fn first_report(&self, key: String) -> bool {
        self.notified.lock().unwrap().insert(key)
    }

    fn on_global(self: &Arc<Self>, ev: GlobalEvent) {
        match ev {
            GlobalEvent::Run(summary) => {
                let Some(pid) = summary.project_id.clone() else { return };
                if summary.status != RunStatus::Running {
                    self.engine.events().deliveries().run_ended(&summary.id, summary.status == RunStatus::Succeeded);
                }
                let Ok(chat) = self.chat(&pid) else { return };
                let _ = chat.events.send(ChatEvent::Run { run: summary.clone() });
                if summary.status != RunStatus::Running && summary.origin.as_deref() == Some("prime") && self.first_report(summary.id.clone()) {
                    self.report_run_finished(&pid, &summary);
                }
            }
            GlobalEvent::Execution { run_id, project_id: Some(pid), origin, execution } => {
                // A worker turn that ended without end_turn even after the reminders.
                if let Some(t) = execution.agent.as_ref().and_then(|a| a.last_turn.as_ref()).filter(|t| t.status == TurnState::Unfinished) {
                    if self.first_report(format!("unfinished:{run_id}/{}#{}", execution.id, execution.attempt)) {
                        let worker = execution.agent.as_ref().and_then(|a| a.worker.clone()).unwrap_or_else(|| execution.id.clone());
                        self.notice(&pid, format!("Worker `{worker}` ended a turn without calling end_turn, even after {} reminders: its work may be unfinished.", t.retries), "error", Some(run_id.clone()));
                        self.notify_overseer(format!("[forge] Worker `{worker}` of project `{pid}` (run `{run_id}`) ended a turn without end_turn after {} reminders (status unfinished).", t.retries));
                    }
                }
                if origin.as_deref() != Some("prime") {
                    return;
                }
                let e = &execution;
                let reportable = matches!(e.kind, ExecKind::Task | ExecKind::Agent | ExecKind::If)
                    && matches!(e.status, ExecStatus::Succeeded | ExecStatus::Failed);
                if !reportable || !self.first_report(format!("{run_id}/{}#{}", e.id, e.attempt)) {
                    return;
                }
                let level = if e.status == ExecStatus::Succeeded { "info" } else { "warning" };
                self.notice(&pid, progress_line(e), level, Some(run_id));
            }
            GlobalEvent::Execution { .. } => {}
        }
    }

    fn report_run_finished(self: &Arc<Self>, project: &str, summary: &RunSummary) {
        let name = summary.label.clone().unwrap_or_else(|| summary.pipeline_name.clone());
        let status = summary.status.as_str();
        let took = summary.ended_at.map(|end| fmt_duration((end - summary.created_at).num_seconds())).unwrap_or_default();
        let level = match summary.status {
            RunStatus::Succeeded => "success",
            RunStatus::Cancelled => "warning",
            _ => "error",
        };
        let mut line = format!("Run {name} {status}{}", if took.is_empty() { String::new() } else { format!(" in {took}") });
        if let Some(err) = &summary.error {
            line.push_str(&format!(": {}", first_line(err, 200)));
        }
        self.notice(project, line, level, Some(summary.id.clone()));

        let mut msg = format!("[forge] Run `{}` ({name}) finished with status **{status}**", summary.id);
        if !took.is_empty() {
            msg.push_str(&format!(" after {took}"));
        }
        msg.push_str(".\n");
        if let Ok(run) = self.engine.get_run(&summary.id) {
            if !run.outputs.is_null() {
                msg.push_str(&format!("Outputs: {}\n", truncate(&run.outputs.to_string(), 3000)));
            }
            let failed: Vec<String> = run
                .executions
                .values()
                .filter(|e| e.status == ExecStatus::Failed && matches!(e.kind, ExecKind::Task | ExecKind::Agent))
                .map(|e| format!("- `{}`: {}", e.id, first_line(e.error.as_deref().unwrap_or("failed"), 300)))
                .collect();
            if !failed.is_empty() {
                msg.push_str(&format!("Failed nodes:\n{}\n", failed.join("\n")));
            }
        }
        if let Some(err) = &summary.error {
            msg.push_str(&format!("Error: {}\n", first_line(err, 500)));
        }
        msg.push_str("Report the outcome to the user (use get_run / get_logs for details if needed).");
        self.notify_prime(project, msg);
    }
}

/// Reports Prime's transcript into its chat.
struct ChatSink {
    chat: Arc<ProjectChat>,
    primes: Arc<PrimeStore>,
    project: String,
    info: Mutex<AgentInfo>,
}

impl AgentSink for ChatSink {
    fn log(&self, body: LogBody) {
        let mut body = body;
        let mut final_turn = None;
        match &mut body {
            // User messages are logged by the chat itself (with their author);
            // the command line carries config paths; init is noise in a chat.
            LogBody::UserMessage { steer, .. } => {
                if *steer {
                    // The runtime wrote a steer message to the session: whatever was
                    // recorded with end_turn before it no longer describes the turn.
                    let mut st = self.chat.state.lock().unwrap();
                    st.track.on_written();
                    st.turn.end = None;
                }
                return;
            }
            LogBody::AgentInit { .. } => return,
            LogBody::ToolUse { name, .. } => {
                if !name.ends_with("end_turn") {
                    self.chat.state.lock().unwrap().turn.tool_calls += 1;
                }
            }
            LogBody::AgentText { text } => self.chat.state.lock().unwrap().turn.last_text = text.clone(),
            LogBody::AgentResult { is_error, turn, .. } => {
                let mut st = self.chat.state.lock().unwrap();
                st.track.on_result();
                if !*is_error && !st.compacting {
                    let verdict = st.turn.decide();
                    if let Verdict::Final(t) = &verdict {
                        *turn = Some(t.clone());
                        final_turn = Some(t.clone());
                    }
                    st.turn.verdict = Some(verdict);
                }
            }
            LogBody::System { text } if text.starts_with("$ ") => return,
            _ => {}
        }
        self.chat.append(body);
        if let Some(t) = final_turn {
            self.primes.update_warn(&self.project, |p| p.last_turn = Some(t));
        }
    }

    fn update_agent_with(&self, f: &mut dyn FnMut(&mut AgentInfo)) {
        let mut info = self.info.lock().unwrap();
        let before = info.session_id.clone();
        f(&mut info);
        if info.session_id != before {
            if let Some(id) = info.session_id.clone() {
                // Save as soon as it is known, so a crash mid-turn keeps the conversation.
                self.primes.update_warn(&self.project, |p| p.session_id = Some(id));
            }
        }
    }
}

/// `review #2 succeeded — approved: false, comments: "…"` (the number is the activation).
fn progress_line(e: &Execution) -> String {
    let path = match e.id.split_once('#') {
        Some((node, n)) if n != "1" => format!("{node} #{n}"),
        Some((node, _)) => node.to_string(),
        None => e.id.clone(),
    };
    let status = if e.status == ExecStatus::Succeeded { "succeeded" } else { "failed" };
    let mut line = format!("{path} {status}");
    let detail = match (&e.status, &e.kind) {
        (ExecStatus::Failed, _) => e.error.as_deref().map(|err| first_line(err, 200)),
        (_, ExecKind::Agent) => {
            let fields: Vec<String> = e
                .outputs
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(k, _)| !matches!(k.as_str(), "result" | "session_id" | "cost_usd" | "enabled"))
                .map(|(k, v)| match v {
                    Value::String(s) => format!("{k}: \"{}\"", first_line(s, 100)),
                    other => format!("{k}: {}", truncate(&other.to_string(), 100)),
                })
                .collect();
            (!fields.is_empty()).then(|| truncate(&fields.join(", "), 240))
        }
        (_, ExecKind::Task | ExecKind::If) => e.task.as_ref().and_then(|t| t.exit_code).map(|c| format!("exit {c}")),
        _ => None,
    };
    if let Some(d) = detail {
        line.push_str(&format!(" — {d}"));
    }
    line
}

/// How the chat transcript names the asker of a question (`run/exec (worker w)`).
fn log_asker(asker: &crate::questions::Asker) -> String {
    match (&asker.run_id, &asker.exec_id) {
        _ if asker.is_prime() => "prime".to_string(),
        (Some(r), Some(e)) => match &asker.worker {
            Some(w) => format!("{r}/{e} (worker {w})"),
            None => format!("{r}/{e}"),
        },
        _ => "agent".to_string(),
    }
}

/// Cost of all runs that belong to a project.
fn runs_cost(runs: &[RunSummary], project: &str) -> f64 {
    runs.iter().filter(|r| r.project_id.as_deref() == Some(project)).map(|r| r.cost_usd).sum()
}

#[cfg(test)]
mod tests {
    #[test]
    fn runs_cost_sums_only_the_projects_runs() {
        use crate::model::RunStatus;
        let run = |project: Option<&str>, cost: f64| RunSummary {
            id: "r".into(),
            pipeline_name: "p".into(),
            label: None,
            created_by: None,
            project_id: project.map(String::from),
            origin: None,
            worktree: None,
            status: RunStatus::Succeeded,
            paused: false,
            created_at: Utc::now(),
            ended_at: None,
            error: None,
            workspace: String::new(),
            counts: IndexMap::new(),
            cost_usd: cost,
        };
        let runs = vec![run(Some("a"), 1.25), run(Some("a"), 2.0), run(Some("b"), 100.0), run(None, 7.0)];
        assert!((super::runs_cost(&runs, "a") - 3.25).abs() < 1e-9);
        assert!((super::runs_cost(&runs, "b") - 100.0).abs() < 1e-9);
        assert_eq!(super::runs_cost(&runs, "none"), 0.0);
    }

    use super::*;

    fn route_user(st: &mut ChatState, text: &str, author: &str, images: &[ChatImage], loaded: Vec<PromptImage>) -> Delivery {
        route(st, Incoming::User { text, author, images, loaded })
    }

    fn queued_users(st: &ChatState) -> usize {
        st.queue.iter().filter(|p| matches!(p, Pending::User { .. })).count()
    }

    #[test]
    fn load_sums_deltas_of_legacy_and_new_entries() {
        let dir = std::env::temp_dir().join(format!("forge-cost-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("chat.jsonl");
        let line = |seq: u64, cost: f64, cum: Option<f64>| {
            let body = LogBody::AgentResult { subtype: "success".into(), is_error: false, num_turns: 1, cost_usd: cost, cumulative_cost_usd: cum, result: None, structured_output: None, turn: None };
            serde_json::to_string(&LogEntry { seq, ts: Utc::now(), body }).unwrap()
        };
        // Legacy running totals 1, 3, 6, then (restart after Forge upgrade) deltas 0.5 and 0.25.
        let text = [line(1, 1.0, None), line(2, 3.0, None), line(3, 6.0, None), line(4, 0.5, Some(6.5)), line(5, 0.25, Some(6.75))].join("\n");
        std::fs::write(&path, text).unwrap();
        let chat = ProjectChat::load("p", &path);
        assert!((chat.state.lock().unwrap().total_cost - 6.75).abs() < 1e-9);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prompts_tell_prime_to_delegate_and_overseer_stays_consistent() {
        assert!(PRIME_PROMPT.contains("run_worker"));
        assert!(PRIME_PROMPT.contains("## Delegate, don't do"));
        assert!(PRIME_PROMPT.contains("keep your own context lean"));
        // run_worker is also in the tools list
        let tools = PRIME_PROMPT.split("## Tools (Forge MCP)").nth(1).unwrap();
        assert!(tools.contains("`run_worker`"));
        assert!(OVERSEER_PROMPT.contains("delegates"));
        assert!(OVERSEER_PROMPT.contains("run_worker"));
    }

    #[test]
    fn route_idle_starts_and_queues() {
        let mut st = ChatState::default();
        assert_eq!(route_user(&mut st, "hi", "ann", &[], vec![]), Delivery::Started);
        assert_eq!(queued_users(&st), 1);
    }

    #[test]
    fn route_busy_without_session_queues() {
        let mut st = ChatState { busy: true, ..Default::default() };
        assert_eq!(route_user(&mut st, "hi", "ann", &[], vec![]), Delivery::Queued);
        assert_eq!(queued_users(&st), 1);
    }

    #[test]
    fn route_busy_with_live_session_steers() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut st = ChatState { busy: true, steer: Some(tx), ..Default::default() };
        assert_eq!(route_user(&mut st, "stop that", "ann", &[], vec![]), Delivery::Steered);
        assert_eq!(queued_users(&st), 0, "a steered message is not also queued");
        assert_eq!(rx.try_recv().unwrap().text, "[ann] (sent while you were working) stop that");
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn route_closed_session_falls_back_to_queue_once() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        rx.close(); // the runtime stopped accepting input (turn finishing)
        let mut st = ChatState { busy: true, steer: Some(tx), ..Default::default() };
        assert_eq!(route_user(&mut st, "late", "ann", &[], vec![]), Delivery::Queued);
        assert_eq!(queued_users(&st), 1);
        assert!(st.steer.is_none());
        assert!(rx.try_recv().is_err());
        // Later messages go straight to the queue too.
        assert_eq!(route_user(&mut st, "later", "ann", &[], vec![]), Delivery::Queued);
        assert_eq!(queued_users(&st), 2);
    }

    fn img() -> (ChatImage, PromptImage) {
        (
            ChatImage { label: "image-1".into(), file: "f.png".into(), media_type: "image/png".into() },
            PromptImage { label: "image-1".into(), media_type: "image/png".into(), data: "AAAA".into() },
        )
    }

    #[test]
    fn steered_message_carries_its_images() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut st = ChatState { busy: true, steer: Some(tx), ..Default::default() };
        let (chat_img, prompt_img) = img();
        assert_eq!(route_user(&mut st, "look [image-1]", "ann", &[chat_img], vec![prompt_img]), Delivery::Steered);
        let m = rx.try_recv().unwrap();
        assert_eq!(m.images.len(), 1);
        assert_eq!(m.images[0].label, "image-1");
        assert_eq!(st.track.sent.len(), 1);
    }

    #[test]
    fn unanswered_steers_are_requeued_once_in_order() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut st = ChatState { busy: true, steer: Some(tx), ..Default::default() };
        let (chat_img, prompt_img) = img();
        // a: written before the result (answered). b: written after it. c: never written.
        route_user(&mut st, "a", "ann", &[], vec![]);
        st.track.on_written();
        st.track.on_result();
        route_user(&mut st, "b", "ann", &[chat_img.clone()], vec![prompt_img]);
        st.track.on_written();
        route_user(&mut st, "c", "ann", &[], vec![]);
        st.queue.push_back(Pending::User { text: "later".into(), author: "bob".into(), images: vec![] });
        finish_session(&mut st, false);
        assert!(st.steer.is_none());
        let texts: Vec<_> = st.queue.iter().map(|p| match p { Pending::User { text, .. } => text.clone(), _ => String::new() }).collect();
        assert_eq!(texts, ["b", "c", "later"]);
        match &st.queue[0] {
            Pending::User { images, .. } => assert_eq!(images, &vec![chat_img]),
            _ => panic!(),
        }
        // Nothing is requeued a second time.
        finish_session(&mut st, false);
        assert_eq!(st.queue.len(), 3);
    }

    #[test]
    fn cancelled_turn_drops_steers() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut st = ChatState { busy: true, steer: Some(tx), ..Default::default() };
        route_user(&mut st, "a", "ann", &[], vec![]);
        finish_session(&mut st, true);
        assert!(st.queue.is_empty());
        assert!(st.track.sent.is_empty());
    }

    #[test]
    fn steer_flag_serialization() {
        let steered = serde_json::to_value(LogBody::UserMessage { text: "x".into(), author: None, images: vec![], steer: true }).unwrap();
        assert_eq!(steered["steer"], true);
        let plain = serde_json::to_value(LogBody::UserMessage { text: "x".into(), author: None, images: vec![], steer: false }).unwrap();
        assert!(plain.get("steer").is_none());
        let old: LogBody = serde_json::from_value(json!({"kind": "user_message", "text": "x"})).unwrap();
        assert!(matches!(old, LogBody::UserMessage { steer: false, .. }));
    }

    #[test]
    fn prime_access_modes() {
        let (tools, mode) = prime_access(true);
        assert_eq!(mode.as_deref(), Some("bypassPermissions"));
        for t in PRIME_TOOLS.iter().chain(PRIME_EDIT_TOOLS) {
            assert!(tools.iter().any(|x| x == t), "{t}");
        }
        let (tools, mode) = prime_access(false);
        assert_eq!(mode, None);
        assert_eq!(tools.len(), PRIME_TOOLS.len());
        assert!(!tools.iter().any(|t| PRIME_EDIT_TOOLS.contains(&t.as_str())));
    }

    #[tokio::test]
    async fn project_changes_reach_the_chat_stream() {
        use crate::engine::EngineConfig;
        use crate::projects::WorkerDefaults;
        let root = std::env::temp_dir().join(format!("forge-chat-proj-{}", rand::random::<u32>()));
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let engine = Engine::new(EngineConfig {
            data_dir: root.join("data"),
            pipeline_dirs: vec![],
            component_dirs: vec![],
            claude_bin: None,
            max_parallel_agents: 1,
            max_parallel_tasks: 1,
            strip_api_key: true,
            default_workspace: ws.clone(),
        })
        .unwrap();
        let store = engine.projects().clone();
        let p = store.create("Demo", None, &ws, None).unwrap();
        let mgr = ChatManager::new(engine);
        let (_, _, _, mut rx) = mgr.subscribe(&p.id).unwrap();
        let def = || WorkerDefaults { role: "r".into(), ..Default::default() };
        let next = |rx: &mut broadcast::Receiver<ChatEvent>| {
            let mut got = vec![];
            while let Ok(ev) = rx.try_recv() {
                if let ChatEvent::Project { reason } = ev {
                    got.push(reason);
                }
            }
            got
        };
        store.define_worker(&p.id, def(), "coder").unwrap();
        store.save_pipeline(&p.id, "loop", "x").unwrap();
        store.define_worker(&p.id, def(), "coder").unwrap(); // no-op
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(next(&mut rx), vec!["workers".to_string(), "pipelines".to_string()]);
        let _ = std::fs::remove_dir_all(&root);
    }


    fn question_env(tag: &str) -> (Arc<ChatManager>, Engine, String, PathBuf) {
        use crate::engine::EngineConfig;
        let root = std::env::temp_dir().join(format!("forge-chat-{tag}-{}", rand::random::<u32>()));
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let engine = Engine::new(EngineConfig {
            data_dir: root.join("data"),
            pipeline_dirs: vec![],
            component_dirs: vec![],
            // A binary that cannot start: a Prime turn begins and fails at once, deterministically.
            claude_bin: Some(root.join("no-such-claude")),
            max_parallel_agents: 1,
            max_parallel_tasks: 1,
            strip_api_key: true,
            default_workspace: ws.clone(),
        })
        .unwrap();
        let p = engine.projects().create("Demo", None, &ws, None).unwrap();
        let mgr = ChatManager::new(engine.clone());
        mgr.set_mcp_base("http://127.0.0.1:1".into());
        (mgr, engine, p.id, root)
    }

    fn nq(wait: bool) -> crate::questions::NewQuestion {
        crate::questions::NewQuestion { question: "Which one?".into(), options: vec!["a".into(), "b".into()], allow_free_text: true, wait, ..Default::default() }
    }

    fn pick(a: &str) -> crate::questions::Reply {
        crate::questions::Reply::Answer(crate::questions::Answer { choices: vec![a.into()], text: None })
    }

    #[tokio::test]
    async fn prime_question_is_announced_recorded_and_delivered_to_an_idle_prime() {
        let (mgr, engine, id, root) = question_env("idle");
        let (_, _, _, mut rx) = mgr.subscribe(&id).unwrap();
        let (q, pending) = engine.ask_human_prime(&id, &nq(false)).unwrap();
        assert!(pending.is_none());
        assert!(matches!(rx.try_recv(), Ok(ChatEvent::Question { question }) if question.id == q.id && question.status == crate::questions::QuestionStatus::Open));

        engine.questions().resolve(&id, &q.id, pick("b"), "ann").unwrap();
        // the transcript records question and answer
        let (_, entries) = mgr.entries(&id).unwrap();
        assert!(entries.iter().any(|e| matches!(&e.body, LogBody::Question { id: qid, status, answer, by, .. }
            if qid == "Q1" && status == "answered" && answer.as_deref() == Some("b") && by.as_deref() == Some("ann"))));
        // the idle Prime was started with the answer: the turn ran (and failed to spawn the fake binary)
        let mut started = false;
        for _ in 0..100 {
            let (_, entries) = mgr.entries(&id).unwrap();
            if entries.iter().any(|e| matches!(&e.body, LogBody::Notice { text, .. } if text.starts_with("Prime failed"))) {
                started = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(started, "a turn should have started for the answer");
        assert_eq!(mgr.status(&id).queued, 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn overseer_chat_lifecycle_send_steer_stop_reset() {
        let (mgr, _engine, _id, root) = question_env("overseer-chat");
        let chat = mgr.chat(OVERSEER_ID).unwrap();
        // The overseer's files live under <data>/overseer, not in a project.
        assert!(root.join("data").join("overseer").is_dir());
        // Idle: a user message starts a turn (which fails to spawn the fake binary).
        assert_eq!(mgr.send_user(OVERSEER_ID, "hello", "ann", vec![]).unwrap(), Delivery::Started);
        let mut failed = false;
        for _ in 0..100 {
            if mgr.entries(OVERSEER_ID).unwrap().1.iter().any(|e| matches!(&e.body, LogBody::Notice { text, .. } if text.starts_with("The overseer failed"))) {
                failed = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(failed, "the overseer turn should have run");
        assert!(root.join("data").join("overseer").join("overseer.jsonl").is_file());
        assert!(!mgr.status(OVERSEER_ID).busy);
        // Busy with a live session: a user message steers; a Forge message is steered with a notice.
        let (tx, mut srx) = mpsc::unbounded_channel();
        {
            let mut st = chat.state.lock().unwrap();
            st.busy = true;
            st.steer = Some(tx);
        }
        assert_eq!(mgr.send_user(OVERSEER_ID, "also this", "ann", vec![]).unwrap(), Delivery::Steered);
        assert!(srx.try_recv().unwrap().text.starts_with("[ann] (sent while you were working)"));
        mgr.notify_overseer("[project demo] run r1 succeeded".into());
        assert!(srx.try_recv().unwrap().text.starts_with("[project demo] run r1 succeeded"));
        assert!(mgr.entries(OVERSEER_ID).unwrap().1.iter().any(|e| matches!(&e.body, LogBody::Notice { text, steer: true, .. } if text.contains("the overseer"))));
        // Stop cancels and clears.
        mgr.stop(OVERSEER_ID, "ann").unwrap();
        assert!(chat.state.lock().unwrap().steer.is_none());
        // Reset forgets the session (kept in the overseer's own state file).
        chat.state.lock().unwrap().busy = false;
        mgr.primes().update(OVERSEER_ID, |p| p.session_id = Some("abc".into())).unwrap();
        assert_eq!(mgr.status(OVERSEER_ID).session_id.as_deref(), Some("abc"));
        assert!(root.join("data").join("overseer").join("state.json").is_file());
        mgr.reset(OVERSEER_ID, "ann").unwrap();
        assert_eq!(mgr.status(OVERSEER_ID).session_id, None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn paused_project_queues_messages_and_refuses_runs_until_resumed() {
        let (mgr, engine, id, root) = question_env("paused");
        mgr.set_paused(&id, true, "ann").unwrap();
        assert_eq!(mgr.send_user(&id, "work", "ann", vec![]).unwrap(), Delivery::Started);
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let st = mgr.status(&id);
        assert!((st.busy, st.queued) == (false, 1), "no turn while paused: {st:?}");
        let err = engine.start_run(crate::StartRunRequest { yaml: Some("name: x\nnodes:\n  a:\n    task:\n      command: [echo, hi]\n".into()), project: Some(id.clone()), ..Default::default() }).unwrap_err();
        assert!(err.to_string().contains("paused"), "{err}");
        mgr.set_paused(&id, false, "ann").unwrap();
        for _ in 0..100 {
            if mgr.status(&id).queued == 0 && !mgr.status(&id).busy {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(mgr.status(&id).queued, 0, "resuming starts the queued turn");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn forge_notice_is_steered_queued_or_started() {
        let (mgr, _engine, id, root) = question_env("notify");
        let chat = mgr.chat(&id).unwrap();
        let steered_notices = || {
            let (_, entries) = mgr.entries(&id).unwrap();
            entries.iter().filter(|e| matches!(&e.body, LogBody::Notice { steer: true, .. })).count()
        };
        let user_msgs = || mgr.entries(&id).unwrap().1.iter().filter(|e| matches!(e.body, LogBody::UserMessage { .. })).count();
        // Busy with a live session: steered with its prefix, not queued, no user message.
        let (tx, mut srx) = mpsc::unbounded_channel();
        {
            let mut st = chat.state.lock().unwrap();
            st.busy = true;
            st.steer = Some(tx);
        }
        mgr.notify_prime(&id, "[forge] run r1 finished".into());
        let m = srx.try_recv().unwrap();
        assert!(m.text.starts_with("[forge] run r1 finished"), "{}", m.text);
        assert!(chat.state.lock().unwrap().queue.is_empty());
        assert_eq!(steered_notices(), 1);
        assert_eq!(user_msgs(), 0);
        // Unanswered when the turn ends: queued again exactly once.
        finish_session(&mut chat.state.lock().unwrap(), false);
        finish_session(&mut chat.state.lock().unwrap(), false);
        {
            let st = chat.state.lock().unwrap();
            assert_eq!(st.queue.len(), 1);
            assert!(matches!(st.queue.front(), Some(Pending::Forge { text }) if text == "[forge] run r1 finished"));
        }
        // Turn finishing (input closed): queued once, no duplicate.
        let (tx, mut srx) = mpsc::unbounded_channel();
        srx.close();
        {
            let mut st = chat.state.lock().unwrap();
            st.queue.clear();
            st.steer = Some(tx);
        }
        mgr.notify_prime(&id, "[forge] late".into());
        assert_eq!(chat.state.lock().unwrap().queue.len(), 1);
        assert_eq!(steered_notices(), 1);
        // Idle: starts a turn (queue taken by the turn loop, which can't run without a CLI here: it is busy again).
        {
            let mut st = chat.state.lock().unwrap();
            st.queue.clear();
            st.busy = false;
            st.steer = None;
        }
        mgr.notify_prime(&id, "[forge] idle".into());
        assert_eq!(steered_notices(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn answer_to_a_busy_prime_is_steered_or_queued() {
        let (mgr, engine, id, root) = question_env("busy");
        let chat = mgr.chat(&id).unwrap();
        // Busy with a live session: steered into the running turn (not queued).
        let (tx, mut srx) = mpsc::unbounded_channel();
        {
            let mut st = chat.state.lock().unwrap();
            st.busy = true;
            st.steer = Some(tx);
        }
        let (q, _) = engine.ask_human_prime(&id, &nq(false)).unwrap();
        engine.questions().resolve(&id, &q.id, pick("a"), "ann").unwrap();
        let m = srx.try_recv().unwrap();
        assert!(m.text.starts_with("[human answer to Q1] a"), "{}", m.text);
        assert!(chat.state.lock().unwrap().queue.is_empty());
        // The turn ends before answering it: the message is queued again, as a Forge message.
        finish_session(&mut chat.state.lock().unwrap(), false);
        assert!(matches!(chat.state.lock().unwrap().queue.front(), Some(Pending::Forge { text }) if text == "[human answer to Q1] a"));

        // Busy without a steerable session: queued for the next turn.
        {
            let mut st = chat.state.lock().unwrap();
            st.queue.clear();
            st.steer = None;
        }
        let (q, _) = engine.ask_human_prime(&id, &nq(false)).unwrap();
        engine.questions().resolve(&id, &q.id, crate::questions::Reply::Dismiss("no idea".into()), "ann").unwrap();
        assert!(matches!(chat.state.lock().unwrap().queue.front(), Some(Pending::Forge { text }) if text == "[human dismissed Q2] no idea"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn blocking_prime_question_is_not_also_delivered_as_a_message() {
        let (mgr, engine, id, root) = question_env("blocking");
        let chat = mgr.chat(&id).unwrap();
        chat.state.lock().unwrap().busy = true;
        let (q, pending) = engine.ask_human_prime(&id, &nq(true)).unwrap();
        engine.questions().resolve(&id, &q.id, pick("a"), "ann").unwrap();
        assert_eq!(pending.unwrap().wait().await.answer.unwrap().display(), "a");
        assert!(chat.state.lock().unwrap().queue.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
    fn page_event(project: &str) -> ForgeEvent {
        use crate::events::{Actor, ActorKind, EventSource, EventSourceKind};
        ForgeEvent::new(project, EventSource::new(EventSourceKind::Page, Some("home".into())), "page.click", json!({"el": "ok"}))
            .with_actor(Actor::new(ActorKind::Guest, "gina"))
    }

    #[tokio::test]
    async fn prime_delivery_starts_steers_and_queues() {
        let (mgr, _engine, id, root) = question_env("deliver");
        let chat = mgr.chat(&id).unwrap();
        let ev = page_event(&id);
        let msg = |t: &str| AgentMessage { text: t.into(), images: vec![] };
        // busy, live session: steered with the event header and data
        let (tx, mut srx) = mpsc::unbounded_channel();
        {
            let mut st = chat.state.lock().unwrap();
            st.busy = true;
            st.steer = Some(tx);
        }
        assert_eq!(mgr.deliver(&id, &Target::Prime, msg("clicked"), &ev).unwrap(), DeliveryOutcome::Steered);
        let m = srx.try_recv().unwrap();
        assert!(m.text.starts_with("[event page.click from page/home by gina (guest)] clicked\n{\"el\":\"ok\"}"), "{}", m.text);
        // busy, no session: queued
        chat.state.lock().unwrap().steer = None;
        assert_eq!(mgr.deliver(&id, &Target::Prime, msg(""), &ev).unwrap(), DeliveryOutcome::Queued);
        assert!(matches!(chat.state.lock().unwrap().queue.back(), Some(Pending::Event { text, .. }) if text.starts_with("[event page.click")));
        // idle: starts a turn (which fails to spawn the fake binary)
        {
            let mut st = chat.state.lock().unwrap();
            st.busy = false;
            st.queue.clear();
        }
        assert_eq!(mgr.deliver(&id, &Target::Prime, msg("x"), &ev).unwrap(), DeliveryOutcome::Started);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn delivery_status_follows_the_prime_turn() {
        use crate::deliveries::DeliveryStatus;
        let (mgr, engine, id, root) = question_env("deliver-status");
        let chat = mgr.chat(&id).unwrap();
        let mut ev = page_event(&id);
        ev.id = "ev-1".into();
        let status = || engine.events().deliveries().recent(&id, "home").into_iter().map(|r| (r.id, r.status, r.how)).collect::<Vec<_>>();
        engine.events().deliveries().sent(&id, "home", &ev.id, &ev.r#type, &[Target::Prime]);
        // busy without a live session: queued -> "delivered", not working
        chat.state.lock().unwrap().busy = true;
        mgr.deliver(&id, &Target::Prime, AgentMessage { text: String::new(), images: vec![] }, &ev).unwrap();
        assert_eq!(status(), vec![("ev-1".into(), DeliveryStatus::Delivered, Some("queued".into()))]);
        // the next turn takes the queue: working, then done
        engine.events().deliveries().prime_turn_started(&id);
        assert_eq!(status()[0].1, DeliveryStatus::Working);
        engine.events().deliveries().prime_turn_ended(&id, true);
        assert_eq!(status()[0].1, DeliveryStatus::Done);
        // steered into a running turn: working at once
        let mut ev2 = page_event(&id);
        ev2.id = "ev-2".into();
        engine.events().deliveries().sent(&id, "home", &ev2.id, &ev2.r#type, &[Target::Prime]);
        let (tx, _srx) = mpsc::unbounded_channel();
        chat.state.lock().unwrap().steer = Some(tx);
        mgr.deliver(&id, &Target::Prime, AgentMessage { text: String::new(), images: vec![] }, &ev2).unwrap();
        assert_eq!(status()[1], ("ev-2".into(), DeliveryStatus::Working, Some("steered".into())));
        let st = mgr.target_states(&id, &[Target::Prime]);
        assert_eq!((st[0].state, st[0].queued), ("working", 1));
        // the turn ends without answering it: requeued, so the turn's end must not mark it done
        let requeued = {
            let mut s = chat.state.lock().unwrap();
            finish_session(&mut s, false);
            std::mem::take(&mut s.requeued_events)
        };
        assert_eq!(requeued, ["ev-2"]);
        for e in requeued {
            engine.events().deliveries().requeued(&id, &e, &Target::Prime);
        }
        engine.events().deliveries().prime_turn_ended(&id, true);
        assert_eq!(status()[1], ("ev-2".into(), DeliveryStatus::Delivered, Some("queued".into())));
        // the turn that handles it: working, then done
        engine.events().deliveries().prime_turn_started(&id);
        engine.events().deliveries().prime_turn_ended(&id, true);
        assert_eq!(status()[1].1, DeliveryStatus::Done);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn prime_prompt_lists_builtin_types_and_typed_worker_lines() {
        use crate::projects::WorkerDefaults;
        let (mgr, engine, id, root) = question_env("types-prompt");
        let store = engine.projects();
        store.define_worker(&id, WorkerDefaults { worker_type: Some("auditor".into()), role: "Your area: ui/\nmore".into(), ..Default::default() }, "audit-ui").unwrap();
        store.define_worker(&id, WorkerDefaults { worker_type: Some("reviewer".into()), ..Default::default() }, "reviewer").unwrap();
        store.define_worker(&id, WorkerDefaults { role: "custom first line\nsecond".into(), ..Default::default() }, "legacy").unwrap();
        let s = mgr.system_prompt(&store.get(&id).unwrap());
        let section = &s[s.find("## This project").unwrap()..];
        for t in crate::worker_types::WORKER_TYPES {
            assert!(section.contains(&format!("`{}`: {}", t.id, t.summary)), "{}", t.id);
        }
        let a = crate::worker_types::worker_type("auditor").unwrap().summary;
        assert!(section.contains(&format!("`audit-ui` (fresh): auditor: {a} — Your area: ui/\n")), "{section}");
        let r = crate::worker_types::worker_type("reviewer").unwrap().summary;
        assert!(section.contains(&format!("`reviewer` (fresh): reviewer: {r}\n")), "{section}");
        assert!(section.contains("`legacy` (fresh): custom first line\n"), "{section}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn worker_target_starts_a_worker_turn_run() {
        use crate::projects::WorkerDefaults;
        let (mgr, engine, id, root) = question_env("worker");
        let mut ev = page_event(&id);
        ev.cause = Some(crate::events::TriggerCause { trigger: "t1".into(), depth: 2 });
        let t = Target::Worker { name: "coder".into(), worktree: None };
        let msg = |t: &str| AgentMessage { text: t.into(), images: vec![] };
        // Unknown worker / worktree are errors.
        assert!(mgr.deliver(&id, &t, msg(""), &ev).unwrap_err().to_string().contains("worker `coder` not found"));
        engine.projects().define_worker(&id, WorkerDefaults { role: "r".into(), ..Default::default() }, "coder").unwrap();
        let bad = Target::Worker { name: "coder".into(), worktree: Some("coder/none".into()) };
        assert!(mgr.deliver(&id, &bad, msg(""), &ev).unwrap_err().to_string().contains("worktree `coder/none` not found"));
        // Idle worker: a run of a one-node worker pipeline, carrying the trigger cause.
        assert_eq!(mgr.deliver(&id, &t, msg("please look {{ x }}"), &ev).unwrap(), DeliveryOutcome::Started);
        let runs = engine.list_runs();
        assert_eq!(runs.len(), 1);
        let run = engine.get_run(&runs[0].id).unwrap();
        assert_eq!(run.project_id.as_deref(), Some(id.as_str()));
        assert_eq!(run.origin.as_deref(), Some("trigger"));
        assert_eq!(run.trigger, ev.cause);
        let prompt = run.arguments["message"].as_str().unwrap();
        assert!(prompt.starts_with("[event page.click from page/home") && prompt.contains("please look {{ x }}"), "{prompt}");
        let node = run.spec.as_graph().unwrap().0.get("turn").cloned().unwrap();
        assert_eq!(node.agent.unwrap().worker.as_deref(), Some("coder"));
        // A busy worker: the new run queues behind it (the node waits for the worker's lock).
        engine.projects().set_worker_busy(&id, "coder", "", true);
        assert_eq!(mgr.deliver(&id, &t, msg("again"), &ev).unwrap(), DeliveryOutcome::Queued);
        let _ = std::fs::remove_dir_all(&root);
    }
    #[tokio::test]
    async fn published_events_with_targets_are_delivered_and_streamed() {
        let (mgr, engine, id, root) = question_env("auto");
        let (_, _, _, mut rx) = mgr.subscribe(&id).unwrap();
        let chat = mgr.chat(&id).unwrap();
        {
            chat.state.lock().unwrap().busy = true; // keep the delivery as a queued message
        }
        let ev = page_event(&id).with_targets(vec![Target::Prime, Target::parse("worker:coder").unwrap()]);
        let stored = engine.events().publish(ev).unwrap();
        let mut notices = vec![];
        for _ in 0..100 {
            let (_, entries) = mgr.entries(&id).unwrap();
            notices = entries.iter().filter_map(|e| match &e.body { LogBody::Notice { text, .. } if text.starts_with("Event ") => Some(text.clone()), _ => None }).collect();
            if notices.len() == 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(notices.len(), 2, "{notices:?}");
        assert!(notices[0].contains("page.click to prime") && notices[0].contains("queued"), "{notices:?}");
        assert!(notices[1].contains("worker:coder") && notices[1].contains("delivery failed"), "{notices:?}");
        let mut streamed = false;
        while let Ok(e) = rx.try_recv() {
            streamed |= matches!(e, ChatEvent::ForgeEvent { event } if event.id == stored.id);
        }
        assert!(streamed);
        let v = serde_json::to_value(ChatEvent::ForgeEvent { event: stored }).unwrap();
        assert_eq!(v["type"], "forge_event");
        assert_eq!(v["event"]["type"], "page.click");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn project_runs_publish_finished_and_cancelled_events() {
        use crate::engine::StartRunRequest;
        use crate::events::EventFilter;
        let (_mgr, engine, id, root) = question_env("runev");
        let quick = "name: quick\nnodes:\n  a:\n    task:\n      command: [\"powershell\", \"-NoProfile\", \"-Command\", \"exit 0\"]\n";
        let slow = "name: slow\nnodes:\n  a:\n    task:\n      command: [\"powershell\", \"-NoProfile\", \"-Command\", \"Start-Sleep -Seconds 60\"]\n";
        let r1 = engine.start_run(StartRunRequest { yaml: Some(quick.into()), project: Some(id.clone()), label: Some("L".into()), ..Default::default() }).unwrap();
        let r2 = engine.start_run(StartRunRequest { yaml: Some(slow.into()), project: Some(id.clone()), ..Default::default() }).unwrap();
        let f = EventFilter { type_prefix: Some("run.".into()), source: None };
        for _ in 0..200 {
            if engine.get_run(&r1.id).unwrap().status != RunStatus::Running {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        engine.cancel_run(&r2.id, "test").unwrap();
        for _ in 0..200 {
            if engine.events().recent(&id, 10, &f).len() >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let evs = engine.events().recent(&id, 10, &f);
        let fin = evs.iter().find(|e| e.r#type == "run.finished").expect("run.finished");
        assert_eq!(fin.data["run_id"], r1.id.as_str());
        assert_eq!(fin.data["pipeline"], "quick");
        assert_eq!(fin.data["label"], "L");
        assert_eq!(fin.data["status"], "succeeded");
        assert_eq!(fin.source.id.as_deref(), Some(r1.id.as_str()));
        let can = evs.iter().find(|e| e.r#type == "run.cancelled").expect("run.cancelled");
        assert_eq!(can.data["run_id"], r2.id.as_str());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn answered_questions_publish_events() {
        use crate::events::EventFilter;
        let (_mgr, engine, id, root) = question_env("qev");
        let (q, _) = engine.ask_human_prime(&id, &nq(false)).unwrap();
        engine.questions().resolve(&id, &q.id, pick("b"), "ann").unwrap();
        let (q2, _) = engine.ask_human_prime(&id, &nq(false)).unwrap();
        engine.questions().resolve(&id, &q2.id, crate::questions::Reply::Dismiss("no".into()), "ann").unwrap();
        let evs = engine.events().recent(&id, 10, &EventFilter { type_prefix: Some("question.".into()), source: None });
        let types: Vec<_> = evs.iter().map(|e| e.r#type.as_str()).collect();
        assert_eq!(types, ["question.answered", "question.dismissed"]);
        assert_eq!(evs[0].data["answer"], "b");
        assert_eq!(evs[0].actor.as_ref().unwrap().name, "ann");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn durations_and_lines() {
        assert_eq!(fmt_duration(5), "5s");
        assert_eq!(fmt_duration(125), "2m05s");
        assert_eq!(fmt_duration(7300), "2h01m");
        assert_eq!(first_line("\n  hello\nworld", 100), "hello");
    }

    /// Golden texts: the chat's run and progress notices (byte-identical across refactors).
    #[test]
    fn golden_notice_lines() {
        assert_eq!(truncate("abc", 3), "abc");
        assert_eq!(truncate("héllo", 2), "h…");
        assert_eq!(truncate("héllo wörld", 3), "hé…");
        assert_eq!(first_line("\n\n  boom: bad\nsecond", 6), "boom: …");
        assert_eq!(fmt_duration(-4), "0s");
        assert_eq!(fmt_duration(59), "59s");
        assert_eq!(fmt_duration(60), "1m00s");
        assert_eq!(fmt_duration(3599), "59m59s");
        assert_eq!(fmt_duration(3600), "1h00m");

        let asker = |kind: &str, w: Option<&str>| crate::questions::Asker { kind: kind.into(), run_id: Some("r1".into()), exec_id: Some("dev#1".into()), worker: w.map(String::from), instance: None };
        assert_eq!(log_asker(&crate::questions::Asker::prime()), "prime");
        assert_eq!(log_asker(&asker("agent", Some("coder"))), "r1/dev#1 (worker coder)");
        assert_eq!(log_asker(&asker("agent", None)), "r1/dev#1");
        assert_eq!(log_asker(&crate::questions::Asker { kind: "agent".into(), run_id: None, exec_id: None, worker: None, instance: None }), "agent");
        for s in [RunStatus::Running, RunStatus::Succeeded, RunStatus::Failed, RunStatus::Cancelled] {
            assert_eq!(serde_json::to_value(s).unwrap(), s.as_str());
        }
        for s in [ExecStatus::Pending, ExecStatus::Running, ExecStatus::Succeeded, ExecStatus::Failed, ExecStatus::Skipped, ExecStatus::Cancelled, ExecStatus::Superseded] {
            assert_eq!(serde_json::to_value(s).unwrap(), s.as_str());
        }

        let exec = |v: serde_json::Value| -> Execution { serde_json::from_value(v).unwrap() };
        let failed = exec(json!({"id": "build#2", "node_id": "build", "name": "build", "kind": "task", "status": "failed", "error": "\ncargo failed\nmore"}));
        assert_eq!(progress_line(&failed), "build #2 failed — cargo failed");
        let ok_task = exec(json!({"id": "build#1", "node_id": "build", "name": "build", "kind": "task", "status": "succeeded", "task": {"command_line": "x", "exit_code": 0}}));
        assert_eq!(progress_line(&ok_task), "build succeeded — exit 0");
        let agent = exec(json!({"id": "review#1", "node_id": "review", "name": "review", "kind": "agent", "status": "succeeded",
            "outputs": {"result": "x", "session_id": "s", "cost_usd": 1, "approved": false, "comments": "fine\nsecond"}}));
        assert_eq!(progress_line(&agent), "review succeeded — approved: false, comments: \"fine\"");
        let bare = exec(json!({"id": "gate", "node_id": "gate", "name": "gate", "kind": "if", "status": "succeeded"}));
        assert_eq!(progress_line(&bare), "gate succeeded");
    }

    #[test]
    fn sniffs_images_from_their_bytes() {
        assert_eq!(sniff_image(b"\x89PNG\r\n\x1a\nrest"), Some(("image/png", "png")));
        assert_eq!(sniff_image(&[0xFF, 0xD8, 0xFF, 0xE0, 0]), Some(("image/jpeg", "jpg")));
        assert_eq!(sniff_image(b"GIF89a...."), Some(("image/gif", "gif")));
        assert_eq!(sniff_image(b"GIF87a...."), Some(("image/gif", "gif")));
        assert_eq!(sniff_image(b"RIFF\x10\0\0\0WEBPVP8 "), Some(("image/webp", "webp")));
        assert_eq!(sniff_image(b"RIFF\x10\0\0\0WAVEfmt "), None);
        assert_eq!(sniff_image(b"<svg xmlns='http://www.w3.org/2000/svg'/>"), None);
        assert_eq!(sniff_image(b"<html>"), None);
        assert_eq!(sniff_image(b""), None);
    }

    #[test]
    fn image_file_and_label_names_are_strict() {
        let u = "1111aaaa-2222-4333-8444-5555bbbb5555";
        assert_eq!(valid_image_file(&format!("{u}.png")), Some("image/png"));
        assert_eq!(valid_image_file(&format!("{u}.jpg")), Some("image/jpeg"));
        assert_eq!(valid_image_file(&format!("{u}.gif")), Some("image/gif"));
        assert_eq!(valid_image_file(&format!("{u}.webp")), Some("image/webp"));
        for bad in [
            format!("{u}.exe"),
            format!("{u}.PNG"),
            format!("../{u}.png"),
            format!("..\\{u}.png"),
            format!("{u}.png/../x"),
            format!("{}.png", u.to_uppercase()),
            format!("{}.png", u.replace('-', "")),
            "image.png".to_string(),
            ".png".to_string(),
            "project.json".to_string(),
            String::new(),
        ] {
            assert_eq!(valid_image_file(&bad), None, "{bad}");
        }
        for ok in ["image-1", "image-12", "image-9999"] {
            assert!(valid_image_label(ok), "{ok}");
        }
        for bad in ["image-0", "image-01", "image-", "image", "Image-1", "image-1a", "image--1", "image-12345", "../image-1", ""] {
            assert!(!valid_image_label(bad), "{bad}");
        }
    }

}

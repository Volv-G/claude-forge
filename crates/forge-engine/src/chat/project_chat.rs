use super::*;

#[derive(Default)]
pub(super) struct ChatState {
    /// Running total of the session as of the last pre-delta log entry (seeds the session's
    /// cost base when Prime's record has none yet).
    pub(super) legacy_session_cost: f64,
    pub(super) turn: TurnCtx,
    /// The next turn is the restart-recovery one.
    pub(super) recovery_next: bool,
    pub(super) busy: bool,
    pub(super) queue: VecDeque<Pending>,
    /// Input of the running Prime turn (set only while a session is live).
    pub(super) steer: Option<mpsc::UnboundedSender<AgentMessage>>,
    pub(super) track: SteerTrack,
    /// A message by the overseer was steered into the running turn.
    pub(super) overseer_steered: bool,
    /// Steered events whose turn ended before it answered them (their deliveries go back to queued).
    pub(super) requeued_events: Vec<String>,
    pub(super) cancel: Option<CancellationToken>,
    pub(super) total_cost: f64,
    pub(super) last_error: Option<String>,
    /// The running turn is a `/compact` turn (it has no `end_turn` and no verdict).
    pub(super) compacting: bool,
    /// See [`ChatStatus::context_tokens`].
    pub(super) context_tokens: Option<u64>,
    /// See [`ChatStatus::held_until`].
    pub(super) held_until: Option<chrono::DateTime<Utc>>,
}

/// One project's chat: transcript, live events and Prime's turn state.
pub struct ProjectChat {
    pub(super) project_id: String,
    pub(super) entries: Mutex<Vec<LogEntry>>,
    pub(super) seq: AtomicU64,
    pub(super) events: broadcast::Sender<ChatEvent>,
    pub(super) state: Mutex<ChatState>,
    /// The transcript (opened per append, so the folder can be moved/renamed).
    pub(super) path: PathBuf,
}

impl ProjectChat {
    pub(super) fn load(project_id: &str, path: &Path) -> Self {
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

    pub(super) fn notice(&self, text: impl Into<String>, level: impl Into<NoticeLevel>, run_id: Option<String>) {
        self.append(LogBody::Notice { text: text.into(), level: level.into(), run_id, steer: false });
    }

    /// A notice about a Forge message that went into Prime's running turn.
    pub(super) fn steered_notice(&self, text: impl Into<String>) {
        self.append(LogBody::Notice { text: text.into(), level: NoticeLevel::Info, run_id: None, steer: true });
    }
}

impl ProjectChat {
    /// The entry with this `seq`, if the transcript has it.
    pub fn entry(&self, seq: u64) -> Option<LogEntry> {
        let entries = self.entries.lock().unwrap();
        // Entries are in append order, so `seq` is increasing.
        entries.binary_search_by_key(&seq, |e| e.seq).ok().map(|i| entries[i].clone())
    }

    /// The newest agent text (`user_only` false) or user message (`user_only` true).
    pub fn latest(&self, user_only: bool) -> Option<LogEntry> {
        let entries = self.entries.lock().unwrap();
        entries.iter().rev().find(|e| if user_only { matches!(e.body, LogBody::UserMessage { .. }) } else { matches!(e.body, LogBody::AgentText { .. }) }).cloned()
    }
}

impl ProjectChat {
    /// When the running (or last) turn started: the identity of "this turn" for per-turn limits.
    pub fn turn_started_at(&self) -> Option<chrono::DateTime<Utc>> {
        self.state.lock().unwrap().turn.started_at
    }
}

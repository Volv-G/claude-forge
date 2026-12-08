use super::*;

/// At most one "access requests are being refused" notice per chat in this time.
const GRANT_LIMIT_NOTICE_EVERY: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// How one attempt (one runtime session) of a turn ended.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum AttemptOutcome {
    /// The session ran to a result that is not an error.
    Completed,
    /// The session ran and failed.
    Failed(String),
    /// The user stopped it.
    Cancelled,
    /// It could not be started (project gone, no runtime, bad config).
    NotStarted(String),
}

pub struct ChatManager {
    pub(super) engine: Engine,
    pub(super) chats: Mutex<HashMap<String, Arc<ProjectChat>>>,
    pub(super) mcp_base: RwLock<Option<String>>,
    pub(super) tokens: Mutex<HashMap<String, String>>,
    pub(super) primes: Arc<PrimeStore>,
    pub(super) turn_hook: RwLock<Option<TurnHook>>,
    pub(super) project_context: RwLock<Option<super::ProjectContext>>,
    /// Ids of chats whose status changed (the overseer page follows all of them).
    pub(super) status_tx: broadcast::Sender<String>,
    /// Runs / executions already reported (so repeated updates don't repeat notices).
    pub(super) notified: Mutex<crate::util::seen::SeenSet>,
}

/// The chat side of the shared attempt loop ([`turn::drive`]): the prompt of the next attempt and
/// the turn state kept in the chat; the sink decides the verdict while the attempt runs.
struct ChatTurn<'a> {
    mgr: &'a Arc<ChatManager>,
    chat: &'a Arc<ProjectChat>,
    who: &'static str,
    prompt: String,
    images: Vec<PromptImage>,
    /// How the last attempt ended.
    outcome: AttemptOutcome,
    /// The reminders sent before the last attempt ended.
    retries: u32,
}

impl turn::TurnHost for ChatTurn<'_> {
    async fn attempt(&mut self) -> turn::Step {
        let chat = self.chat;
        chat.state.lock().unwrap().turn.begin_attempt();
        let outcome = self.mgr.run_attempt(chat, std::mem::take(&mut self.prompt), std::mem::take(&mut self.images)).await;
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
        self.outcome = outcome;
        self.retries = retries;
        match verdict {
            Some(v) => turn::Step::Verdict(v),
            None => turn::Step::Stop,
        }
    }

    fn reprompt(&mut self) {
        self.chat.state.lock().unwrap().turn.retries += 1;
        self.chat.notice(format!("{} ended its turn without end_turn; reminding it ({}/{})", self.who, self.retries + 1, turn::MAX_RETRIES), "warning", None);
        self.prompt = turn::REPROMPT.to_string();
        self.images = Vec::new();
    }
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
            project_context: RwLock::new(None),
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
        // The result of a non-blocking access request reaches Prime or the overseer as a `[forge] access …` message;
        // requests refused for a rate limit get one notice per burst in the project's (or the overseer's) chat.
        let grant_weak = weak.clone();
        let last_limit_notice: Mutex<HashMap<String, std::time::Instant>> = Mutex::new(HashMap::new());
        mgr.engine.grants().add_observer(Arc::new(move |g, r| {
            let (Some(m), Some(g)) = (grant_weak.upgrade(), g) else { return };
            if let crate::grants::Change::AutoDenied { reason } = &r.change {
                if reason.starts_with("rate limit") {
                    let id = g.project().map(String::from).unwrap_or_else(|| super::OVERSEER_ID.to_string());
                    let mut last = last_limit_notice.lock().unwrap();
                    if last.get(&id).is_none_or(|t| t.elapsed() >= GRANT_LIMIT_NOTICE_EVERY) {
                        last.insert(id.clone(), std::time::Instant::now());
                        drop(last);
                        let text = format!(
                            "Access requests from {} are being refused ({reason}). Further refusals in the next {} minutes are not announced.",
                            g.request.requester.describe(),
                            GRANT_LIMIT_NOTICE_EVERY.as_secs() / 60
                        );
                        m.notice(&id, text, "warning", g.request.requester.run_id.clone());
                    }
                }
            }
            if !crate::engine::grant_delivers(g, r) {
                return;
            }
            let id = match g.request.requester.kind {
                forge_grants::RequesterKind::Prime => g.project().map(String::from),
                forge_grants::RequesterKind::Overseer => Some(super::OVERSEER_ID.to_string()),
                _ => None,
            };
            if let Some(chat) = id.and_then(|id| m.chat(&id).ok()) {
                m.deliver_to_prime(&chat, crate::engine::grant_message(g), vec![]);
            }
        }));
        // Every change of a review reaches the project's chat stream (the VS Code extension and the UI).
        let review_weak = weak.clone();
        mgr.engine.reviews().add_observer(Arc::new(move |r| {
            let (Some(m), Some(project)) = (review_weak.upgrade(), r.project.as_deref()) else { return };
            if let Ok(chat) = m.chat(project) {
                let _ = chat.events.send(ChatEvent::Review { review: r.clone() });
            }
        }));
        // The watchers hold the manager weakly: they end when it is dropped.
        tokio::spawn(Self::watch_events(weak.clone(), mgr.engine.events().subscribe()));
        tokio::spawn(Self::watch_runs(weak.clone(), mgr.engine.subscribe_global()));
        tokio::spawn(Self::watch_projects(weak, mgr.projects().subscribe_changes()));
        mgr
    }

    pub(super) fn projects(&self) -> &Arc<ProjectStore> {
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

    /// The system prompt Prime of `project` would start with now.
    pub fn prime_system_prompt(&self, project: &str) -> Option<String> {
        self.projects().get(project).map(|p| self.system_prompt(&p))
    }

    /// Extra lines (full `- ...` lines) for the "This project" section of the system prompt.
    pub fn set_project_context(&self, f: ProjectContext) {
        *self.project_context.write().unwrap() = Some(f);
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
    pub(super) fn dir_of(&self, id: &str) -> PathBuf {
        match ChatKind::of(id) {
            ChatKind::Overseer => self.engine.config().data_dir.join("overseer"),
            ChatKind::Prime => self.projects().dir(id),
        }
    }

    pub(super) fn exists(&self, id: &str) -> bool {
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
        if let Some(c) = self.chats.lock().unwrap().get(project) {
            return Ok(c.clone());
        }
        let log = match ChatKind::of(project).log_file() {
            Some(file) => self.dir_of(project).join(file),
            None => self.projects().chat_log_path(project),
        };
        // Read the transcript outside the lock; if another thread loaded the chat meanwhile, keep that one.
        let loaded = Arc::new(ProjectChat::load(project, &log));
        Ok(self.chats.lock().unwrap().entry(project.to_string()).or_insert(loaded).clone())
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
            held_until: st.held_until,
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

    pub(super) fn emit_status(&self, chat: &ProjectChat) {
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

    /// The images of a message: valid labels and files, matching media types, uploaded already.
    pub fn validate_images(&self, project: &str, images: &[ChatImage]) -> Result<(), ChatError> {
        self.check_images(project, images).map_err(ChatError::from)
    }

    fn check_images(&self, project: &str, images: &[ChatImage]) -> Result<()> {
        let mut labels = HashSet::new();
        for img in images {
            anyhow::ensure!(valid_image_label(&img.label), "invalid image label `{}`", img.label);
            anyhow::ensure!(labels.insert(img.label.clone()), "duplicate image label `{}`", img.label);
            let media = valid_image_file(&img.file).with_context(|| format!("invalid image file `{}`", img.file))?;
            anyhow::ensure!(media == img.media_type, "media type of `{}` doesn't match", img.file);
            anyhow::ensure!(self.image_path(project, &img.file).is_file(), "image `{}` not found (upload it first)", img.file);
        }
        Ok(())
    }

    /// A user message for Prime: starts a turn, or steers the running one.
    pub fn send_user(self: &Arc<Self>, project: &str, text: &str, author: &str, images: Vec<ChatImage>) -> Result<Delivery> {
        let msg = SendUser { text: text.to_string(), author: author.to_string(), images, ..Default::default() };
        Ok(self.send_user_with(project, msg)?.delivery)
    }

    /// [`send_user`](Self::send_user) with a code context: the entry stores the question as
    /// typed plus the context, Prime receives the text rendered from both
    /// ([`CodeContext::render_for_agent`](crate::types::code_context::CodeContext::render_for_agent)).
    pub fn send_user_with(self: &Arc<Self>, project: &str, msg: SendUser) -> Result<SentMessage> {
        let SendUser { text, author, images, files, context, place } = msg;
        let (text, author) = (text.trim(), author.as_str());
        anyhow::ensure!(!text.is_empty() || !images.is_empty() || !files.is_empty() || context.is_some(), "message is empty");
        if let Some(c) = &context {
            c.validate().map_err(anyhow::Error::msg)?;
        }
        anyhow::ensure!(
            self.projects().get(project).is_none_or(|p| p.archived_at.is_none()),
            "the project is archived; restore it to chat with Prime"
        );
        anyhow::ensure!(images.len() <= 20, "at most 20 images per message");
        self.validate_images(project, &images)?;
        // Files: checked against the chat's attachments (name, size and type from the store).
        let attachments = self.engine.attachments();
        let limits = self.projects().get(project).map(|p| p.attachments).unwrap_or_default();
        let files = attachments.validate_refs(project, &files, &limits).map_err(|e| anyhow::anyhow!("{e}"))?;
        let chat = self.chat(project)?;
        // Read the files before taking the lock: a busy turn may take the message.
        let loaded = self.load_images(&chat, images.clone());
        let rendered = context.as_ref().map(|c| c.render_for_agent(text, place.as_ref()));
        // The agent gets the files as paths and excerpts after the text, framed as untrusted data.
        let files_text = attachments.render_for_agent(project, &files);
        let sent = {
            // Append under the state lock so the transcript order matches delivery.
            let mut st = chat.state.lock().unwrap();
            let routed = format!("{}{files_text}", rendered.as_deref().unwrap_or(text));
            let delivery = route(&mut st, Incoming::User { text: &routed, author, images: &images, loaded });
            let entry = chat.append(LogBody::UserMessage {
                text: text.to_string(),
                author: Some(author.to_string()),
                images,
                files: files.clone(),
                context,
                steer: delivery == Delivery::Steered,
            });
            SentMessage { delivery, seq: entry.seq }
        };
        attachments.mark_sent(project, &files.iter().map(|f| f.id.clone()).collect::<Vec<_>>());
        self.kick(&chat);
        Ok(sent)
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
        self.deliver_to_prime(&chat, text, vec![]);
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
        self.deliver_to_prime(&chat, text, vec![]);
    }

    pub fn notice(&self, project: &str, text: impl Into<String>, level: impl Into<NoticeLevel>, run_id: Option<String>) {
        if let Ok(chat) = self.chat(project) {
            chat.notice(text, level, run_id);
        }
    }

    /// Show a screenshot Prime or the overseer took in its transcript (docs/screenshots.md).
    pub fn log_screenshot(&self, chat_id: &str, shot: &crate::screenshot::store::ShotMeta, url: String) {
        if let Ok(chat) = self.chat(chat_id) {
            chat.append(LogBody::Screenshot { shot: shot.clone(), url });
        }
    }

    /// The identity of the chat's running (or last) turn, for per-turn limits: its start time in ms.
    pub fn turn_key(&self, chat_id: &str) -> Option<u64> {
        self.chat(chat_id).ok()?.turn_started_at().map(|t| t.timestamp_millis().max(0) as u64)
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
    pub fn reset(&self, project: &str, actor: &str) -> Result<(), ChatError> {
        self.reset_chat(project, actor).map_err(ChatError::from)
    }

    fn reset_chat(&self, project: &str, actor: &str) -> Result<()> {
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

    pub(super) async fn run_compact(&self, chat: &Arc<ProjectChat>, prompt: String, actor: &str) {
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
    pub fn resume_from(&self, project: &str, session_id: &str, actor: &str) -> Result<(), ChatError> {
        self.resume_chat_from(project, session_id, actor).map_err(ChatError::from)
    }

    fn resume_chat_from(&self, project: &str, session_id: &str, actor: &str) -> Result<()> {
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

    pub(super) fn kick(self: &Arc<Self>, chat: &Arc<ProjectChat>) {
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

    pub(super) async fn turn_loop(self: Arc<Self>, chat: Arc<ProjectChat>) {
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
            // App instances a turn started end with it (docs/screenshots.md).
            self.engine.stop_chat_apps(&chat.project_id);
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
    pub(super) fn load_images(&self, chat: &ProjectChat, images: Vec<ChatImage>) -> Vec<PromptImage> {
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

    pub(super) fn system_prompt(&self, project: &Project) -> String {
        let mut s = String::from(PRIME_PROMPT);
        s.push_str("\n\n## This project\n\n");
        s.push_str(&format!("- name: {} (id `{}`)\n- workspace: `{}`\n", project.name, project.id, project.workspace));
        if let Some(d) = &project.description {
            s.push_str(&format!("- description: {d}\n"));
        }
        s.push_str("- built-in role types (define_role(name, type)):\n");
        for t in crate::worker_types::WORKER_TYPES {
            s.push_str(&format!("  - `{}`: {}\n", t.id, t.summary));
        }
        if project.workers.is_empty() {
            s.push_str("- roles: none defined yet\n");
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
                        if mem { "its worker has memory there" } else { "no memory there yet" }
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
        // Proposals of the latest improvement report that wait for the user's decision.
        let reports = self.engine.improvements().list(&project.id);
        let open: usize = reports.iter().map(|r| r.open).sum();
        if let (Some(latest), true) = (reports.first(), open > 0) {
            s.push_str(&format!("- improvements: report {}, {open} proposal(s) awaiting your user's decision (list_improvements, get_improvement_report)\n", latest.created_at.format("%Y-%m-%d")));
        }
        if let Some(block) = crate::pin_resolve::pinned_block(&self.engine, &crate::pins::Scope::Project(project.id.clone()), "- pinned", "  ") {
            s.push_str(&block);
        }
        let context = self.project_context.read().unwrap().clone();
        for line in context.map(|f| f(&project.id)).unwrap_or_default() {
            s.push_str(&line);
            s.push('\n');
        }
        s
    }

    pub(super) fn overseer_prompt(&self) -> String {
        let mut s = String::from(OVERSEER_PROMPT);
        s.push_str(&format!("\n\n## Now\n\n- date: {}\n", Utc::now().format("%Y-%m-%d")));
        if let Some(block) = crate::pin_resolve::pinned_block(&self.engine, &crate::pins::Scope::Overseer, "\n## Pinned", "") {
            s.push_str(&block);
        }
        s
    }

    pub(super) fn write_mcp_config(&self, project: &str) -> Result<PathBuf> {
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
    pub(super) async fn run_turn(self: &Arc<Self>, chat: &Arc<ProjectChat>, prompt: String, images: Vec<PromptImage>, recovery: bool) -> bool {
        let id = chat.project_id.clone();
        let who = ChatKind::of(&id).who();
        let started = Utc::now();
        chat.state.lock().unwrap().turn = TurnCtx { started_at: Some(started), recovery, ..Default::default() };
        self.primes.update_warn(&id, |p| p.last_turn = Some(TurnStatus::running(started, recovery)));
        self.emit_status(chat);
        let mut host = ChatTurn { mgr: self, chat, who, prompt, images, outcome: AttemptOutcome::Completed, retries: 0 };
        let ok = match turn::drive(&mut host).await {
            turn::Driven::Final(t) => {
                if t.status == TurnState::Unfinished {
                    self.on_unfinished(chat, &t);
                }
                true
            }
            turn::Driven::Stopped => {
                // Failed, stopped or could not start: no verdict from the agent.
                let summary = match host.outcome {
                    AttemptOutcome::Cancelled => "stopped before it finished".to_string(),
                    AttemptOutcome::Failed(e) | AttemptOutcome::NotStarted(e) => e,
                    AttemptOutcome::Completed => "the turn did not run".into(),
                };
                let t = TurnStatus::finished(TurnState::Unfinished, summary, started, host.retries, recovery);
                self.primes.update_warn(&id, |p| p.last_turn = Some(t));
                false
            }
        };
        self.emit_status(chat);
        ok
    }

    /// One attempt of a turn: wait for the usage hold, set up (system prompt, recall, MCP config) and
    /// run the session. A session that hits a usage limit waits for the hold and resumes, inside the
    /// same attempt (docs/design/usage-limits.md section 7.2).
    pub(super) async fn run_attempt(&self, chat: &Arc<ProjectChat>, prompt: String, images: Vec<PromptImage>) -> AttemptOutcome {
        let id = chat.project_id.clone();
        let kind = ChatKind::of(&id);
        if self.projects().get(&id).is_none() && kind == ChatKind::Prime {
            return AttemptOutcome::NotStarted("the project no longer exists".into());
        }
        let Some(runtime) = self.engine.agent_runtime(crate::runtime::DEFAULT_RUNTIME) else {
            chat.notice("The Claude Code CLI was not found on the server, so Prime can't run.", "error", None);
            return AttemptOutcome::NotStarted("Claude Code CLI not found".into());
        };
        let cancel = CancellationToken::new();
        chat.state.lock().unwrap().cancel = Some(cancel.clone());
        let hold = self.engine.usage_hold().clone();
        let hit_by = crate::usage_hold::HitBy { chat: Some(id.clone()), project: (kind == ChatKind::Prime).then(|| id.clone()), ..Default::default() };
        let who = kind.who_inline();
        // What the session gets: the turn's prompt, then (after a usage limit) the resume prompt.
        let (original, mut prompt, mut images) = (prompt.clone(), prompt, images);
        let mut steered_all: Vec<String> = Vec::new();
        // The session a usage limit interrupted (replaces Prime's stored one for the resume).
        let mut limited: Option<Option<String>> = None;
        let mut gate: Option<crate::usage_hold::Gate> = None;
        let mut paused = false;
        let outcome = 'turn: loop {
            // 1. Wait for the hold first: nothing of the setup below goes stale during a wait of hours.
            if gate.is_none() {
                let r = hold
                    .wait_clear(crate::usage_hold::Waiter::Chat, &cancel, |h| {
                        let before = chat.state.lock().unwrap().held_until.replace(h.until);
                        if before.is_none() && !paused {
                            chat.notice(format!("Agent sessions are paused for the Claude usage limit; this turn starts when it resets (until {}).", fmt_until(h.until, h.tz.as_deref())), "warning", None);
                        }
                        if before != Some(h.until) {
                            self.emit_status(chat);
                        }
                    })
                    .await;
                if chat.state.lock().unwrap().held_until.take().is_some() {
                    self.emit_status(chat);
                }
                match r {
                    Ok(g) => gate = Some(g),
                    Err(_) => break 'turn AttemptOutcome::Cancelled,
                }
            }
            // 2. Setup, after the wait.
            let project = self.projects().get(&id);
            if project.is_none() && kind == ChatKind::Prime {
                break 'turn AttemptOutcome::NotStarted("the project no longer exists".into());
            }
            let prime = self.primes.get(&id).unwrap_or_default();
            let mcp_config = match self.write_mcp_config(&id) {
                Ok(p) => p,
                Err(e) => {
                    chat.notice(format!("{e:#}"), "error", None);
                    break 'turn AttemptOutcome::NotStarted(format!("{e:#}"));
                }
            };
            let mut system_prompt = match &project {
                Some(project) => self.system_prompt(project),
                None => self.overseer_prompt(),
            };
            let cwd = project.as_ref().map(|p| PathBuf::from(&p.workspace)).unwrap_or_else(|| self.engine.config().default_workspace.clone());
            {
                // Auto-recall: notes of the knowledge base that fit this turn's messages.
                let (p, text) = (id.clone(), original.clone());
                let compacting = chat.state.lock().unwrap().compacting;
                if let Some(found) = if compacting { None } else { self.engine.knowledge().run(move |k| k.auto_recall(&p, &text)).await } {
                    system_prompt.push_str("\n\n");
                    system_prompt.push_str(&found.block);
                    let ids: Vec<&str> = found.ids.iter().map(|i| i.get(..8).unwrap_or(i)).collect();
                    chat.notice(format!("Recalled {} knowledge note(s) for {who}: {}", ids.len(), ids.join(", ")), "info", None);
                }
            }
            let mut resume = prime.session_id.clone();
            // No conversation yet but an imported session: fork it.
            let mut fork = false;
            if let Some(sid) = limited.clone() {
                resume = sid.or(resume);
            } else if resume.is_none() {
                if let Some(src) = prime.fork_from.clone() {
                    resume = Some(src);
                    fork = true;
                }
            }
            // Ignored by the runtime unless `resume` continues that very session (not a fork).
            let prior_cost = prime.session_cost_usd;
            // 3. The session (a second try with a new conversation if the stored one is gone).
            for attempt in 0..2 {
                let mut env = IndexMap::new();
                env.insert("FORGE_PROJECT".to_string(), id.clone());
                let (allowed_tools, permission_mode) = kind.tools(prime.can_edit);
                let req = AgentRequest {
                    prompt: prompt.clone(),
                    images: images.clone(),
                    system_prompt: Some(system_prompt.clone()),
                    model: prime.model.clone(),
                    effort: prime.effort.clone(),
                    allowed_tools,
                    permission_mode,
                    cwd: cwd.clone(),
                    resume: resume.clone(),
                    fork,
                    prior_cost_usd: if prior_cost > 0.0 { prior_cost } else { chat.state.lock().unwrap().legacy_session_cost },
                    env,
                    extra_args: vec!["--mcp-config".into(), mcp_config.display().to_string(), "--strict-mcp-config".into()],
                    session_name: Some(kind.session_name(&id)),
                    // The chat's attachments folder: the files users attach are read from there.
                    add_dirs: self.engine.attachments().ensure_dir(&id).into_iter().collect(),
                    ..Default::default()
                };
                let sink = Arc::new(ChatSink::new(chat.clone(), self.primes.clone(), id.clone()));
                let (tx, rx) = mpsc::unbounded_channel();
                // A compaction takes no steered messages: everything sent meanwhile queues for the next turn.
                // (The sender is kept alive so the runtime doesn't see its input as closed.)
                let _input_guard = tx.clone();
                {
                    let mut st = chat.state.lock().unwrap();
                    st.track = SteerTrack::default();
                    st.steer = if st.compacting { None } else { Some(tx) };
                }
                let result = runtime.run(req, AgentIo { sink: sink.clone(), input: rx, cancel: cancel.clone() }).await;
                gate = hold.report(gate.take().unwrap_or(crate::usage_hold::Gate::Open), &result, hit_by.clone());
                let (requeued, kept) = {
                    let mut st = chat.state.lock().unwrap();
                    // A usage limit answered nothing: the steered messages go into the resume prompt.
                    let kept = if matches!(result, Err(AgentError::UsageLimit { .. })) { st.track.take_for_resume() } else { Vec::new() };
                    finish_session(&mut st, matches!(result, Err(AgentError::Cancelled)));
                    (std::mem::take(&mut st.requeued_events), kept)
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
                        drop(st);
                        if paused {
                            chat.notice("Resumed after the usage limit.", "info", None);
                        }
                        if r.is_error {
                            break 'turn AttemptOutcome::Failed(format!("{}: {}", r.subtype, r.result.clone().unwrap_or_default()));
                        }
                        break 'turn AttemptOutcome::Completed;
                    }
                    Err(AgentError::UsageLimit { limit, partial }) => {
                        let paused_at = Utc::now();
                        if let Some(p) = &partial {
                            if let Some(sid) = p.session_id.clone() {
                                let total = p.cumulative_cost_usd;
                                self.primes.update_warn(&id, |pi| {
                                    pi.session_id = Some(sid);
                                    pi.fork_from = None;
                                    pi.session_cost_usd = total;
                                });
                            }
                            let mut st = chat.state.lock().unwrap();
                            st.total_cost += p.cost_usd;
                            st.legacy_session_cost = p.cumulative_cost_usd;
                        }
                        let progressed = sink.progressed.load(Ordering::SeqCst);
                        let mut steered_images = Vec::new();
                        for m in kept {
                            steered_all.push(if m.forge { m.text } else { steer_line(&m.author, &m.text) });
                            steered_images.extend(m.images);
                        }
                        let steered_images = self.load_images(chat, steered_images);
                        if progressed {
                            images = steered_images;
                        } else {
                            images.extend(steered_images);
                        }
                        prompt = turn::usage_resume_prompt(&original, &steered_all, progressed, paused_at);
                        limited = Some(partial.as_ref().and_then(|p| p.session_id.clone()).or(resume.clone()));
                        let held = crate::types::usage_limit::HeldTurn {
                            prompt: original.clone(),
                            steered: steered_all.clone(),
                            session_id: limited.clone().flatten(),
                            progressed,
                            paused_at,
                        };
                        self.primes.update_warn(&id, |p| p.held_turn = Some(held));
                        {
                            // The next session starts its turn bookkeeping afresh.
                            let mut st = chat.state.lock().unwrap();
                            st.turn.begin_attempt();
                        }
                        let until = hold.view().hold.map(|h| h.until);
                        chat.notice(
                            format!(
                                "Claude usage limit reached ({} limit). This turn is paused{} and resumes then; your message is kept.",
                                limit.scope.label(),
                                until.map(|u| format!(" until {}", fmt_until(u, limit.tz.as_deref()))).unwrap_or_default()
                            ),
                            "warning",
                            None,
                        );
                        paused = true;
                        continue 'turn;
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
                        // A resume prompt makes no sense to a new conversation: send the turn again.
                        if limited.is_some() {
                            prompt = turn::usage_resume_prompt(&original, &steered_all, false, Utc::now());
                        }
                    }
                    Err(e @ (AgentError::Failed(_) | AgentError::MissingSession(_))) => {
                        let msg = e.message();
                        chat.notice(format!("{} failed: {msg}", kind.who()), "error", None);
                        break 'turn AttemptOutcome::Failed(msg);
                    }
                    Err(AgentError::Cancelled) => break 'turn AttemptOutcome::Cancelled,
                }
            }
            break 'turn AttemptOutcome::Failed("the session could not be started".into());
        };
        chat.state.lock().unwrap().cancel = None;
        // The turn is no longer paused (it ran, failed or was stopped).
        if self.primes.get(&id).is_some_and(|p| p.held_turn.is_some()) {
            self.primes.update_warn(&id, |p| p.held_turn = None);
        }
        outcome
    }

    // -- ask a human ---------------------------------------------------------

    /// A question changed: tell the chat stream, keep the record, and hand a
    /// non-blocking answer to Prime.
    pub(super) fn on_question(self: &Arc<Self>, q: &crate::questions::Question) {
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
                images: match q.status {
                    QuestionStatus::Answered => q.answer.as_ref().map(|a| a.images.clone()).unwrap_or_default(),
                    _ => vec![],
                },
                files: match q.status {
                    QuestionStatus::Answered => q.answer.as_ref().map(|a| a.files.clone()).unwrap_or_default(),
                    _ => vec![],
                },
                by: q.resolved_by.clone(),
                run_id: q.run_id.clone(),
            });
        }
        let _ = chat.events.send(ChatEvent::Question { question: q.clone() });
        if q.asker.is_prime() && !q.wait && matches!(q.status, QuestionStatus::Answered | QuestionStatus::Dismissed) {
            // The answer's images go along as image blocks, like a chat message's.
            let (images, missing) = self.engine.questions().answer_images(q);
            for label in missing {
                chat.notice(format!("Couldn't attach [{label}] of the answer to {}: the file is missing", q.id), "warning", None);
            }
            self.deliver_to_prime(&chat, self.engine.questions().reply_text(q), images);
        }
    }
}

/// When a paused turn resumes, for notices: "1:01 PM America/Los_Angeles (21:01 UTC)" with the
/// zone the CLI named, else the UTC time.
pub(super) fn fmt_until(until: chrono::DateTime<Utc>, tz: Option<&str>) -> String {
    let utc = until.format("%Y-%m-%d %H:%M UTC").to_string();
    match tz.and_then(|t| t.parse::<chrono_tz::Tz>().ok()) {
        Some(zone) => format!("{} {} ({utc})", until.with_timezone(&zone).format("%-I:%M %p"), zone.name()),
        None => utc,
    }
}

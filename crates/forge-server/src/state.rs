//! The shared state of the HTTP handlers.

use crate::auth::Auth;
use crate::{err, ApiResult, ServerOptions};
use axum::http::StatusCode;
use forge_engine::chat::ChatManager;
use forge_engine::Engine;
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) engine: Engine,
    pub(crate) auth: Arc<Auth>,
    pub(crate) opts: Arc<ServerOptions>,
    pub(crate) chat: Arc<ChatManager>,
    pub(crate) pages: Arc<forge_engine::pages::Pages>,
    pub(crate) triggers: Arc<forge_engine::triggers::Triggers>,
    pub(crate) pin_resolver: Arc<forge_engine::pin_resolve::PinResolver>,
    pub(crate) overseer: Arc<forge_engine::overseer::Overseer>,
    pub(crate) backlogs: forge_engine::backlog::BacklogManager,
    /// Open public page streams (see `pages_api`).
    pub(crate) stream_counts: crate::pages_api::StreamCounts,
    /// Project remotes for `GET /api/workspaces/resolve`.
    pub(crate) remotes: Arc<forge_engine::worktrees::resolve::RemoteCache>,
    /// The desktop grant helper's pairing and connection (see `grants_api`).
    pub(crate) grant_helper: Arc<crate::grants_api::GrantHelper>,
}

impl AppState {
    /// The state around an engine and a chat manager. Nothing runs in the background
    /// yet (see [`start_background`]).
    pub(crate) fn new(engine: Engine, auth: Arc<Auth>, opts: ServerOptions, chat: Arc<ChatManager>) -> AppState {
        let pages = forge_engine::pages::Pages::new(engine.projects().clone(), engine.events().clone());
        let triggers = forge_engine::triggers::Triggers::new(engine.clone(), chat.clone());
        let overseer = forge_engine::overseer::Overseer::new(chat.clone());
        let pin_resolver = forge_engine::pin_resolve::PinResolver::with_pages(chat.clone(), pages.clone());
        let backlogs = forge_engine::backlog::BacklogManager::new(engine.clone());
        let grant_helper = Arc::new(crate::grants_api::GrantHelper::open(&engine.config().data_dir));
        // Files of pages that no longer exist (a crash between the page delete and its file cleanup).
        for project in engine.attachments().project_scopes() {
            pages.sweep_orphan_files(engine.attachments(), &project);
        }
        AppState { engine, auth, opts: Arc::new(opts), chat, pages, triggers, pin_resolver, overseer, backlogs, stream_counts: Default::default(), remotes: Default::default(), grant_helper }
    }
}

impl AppState {
    /// Run blocking work (password hashing, file I/O) off the async workers. A join error
    /// (a panic in `f`) becomes a 500.
    pub(crate) async fn blocking<T: Send + 'static>(&self, f: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
        tokio::task::spawn_blocking(f).await.map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))
    }
}

/// Start the background services: worktree housekeeping and sweeps, and the triggers'
/// scheduler and event watcher. Needs a Tokio runtime (without one only the triggers
/// would fail, as before: housekeeping is skipped).
pub(crate) fn start_background(s: &AppState) {
    let engine = &s.engine;
    // Fix stale worktree state left by a previous run (never deletes unmerged work).
    if let Ok(h) = tokio::runtime::Handle::try_current() {
        let e = engine.clone();
        h.spawn_blocking(move || e.worktree_housekeeping_all());
        // ...and an explicit background sweep (each project at most every 10 minutes).
        let e = engine.clone();
        h.spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(600));
            tick.tick().await;
            loop {
                tick.tick().await;
                let e = e.clone();
                let _ = tokio::task::spawn_blocking(move || e.worktree_sweep_all()).await;
            }
        });
    }
    watch_usage_hold(s);
    s.triggers.spawn_loops();
    // One coalesced message per backlog to Prime, and a line per open backlog in its prompt:
    // set before the drivers start, or their first notices would be dropped.
    let chat = s.chat.clone();
    s.backlogs.set_notifier(std::sync::Arc::new(move |project, text| chat.notify_prime(project, text)));
    let backlogs = s.backlogs.clone();
    s.chat.set_project_context(std::sync::Arc::new(move |project| backlogs.prime_lines(project)));
    // The engine has marked runs cut short by a restart as failed, so the drivers can re-queue their items.
    s.backlogs.load();
    // Runs that only waited for a human review when Forge stopped carry on (their backlog items
    // are followed, not retried: they are still running).
    s.engine.resume_parked_runs();
}

/// Tell the overseer about the usage hold (docs/design/usage-limits.md section 7.4): a notice in
/// its chat when a hold starts (a turn now would only wait), and one message when it ends, so it
/// can check on the projects.
fn watch_usage_hold(s: &AppState) {
    use forge_engine::chat::OVERSEER_ID;
    use forge_engine::usage_hold::{HoldReason, WaitCounts};
    let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
    let chat = s.chat.clone();
    let mut rx = s.engine.usage_hold().subscribe();
    // A hold that exists at startup was announced before the restart (read now, not in the task: a hold
    // recorded right after this returns must still be announced).
    let mut last = rx.borrow_and_update().hold.clone();
    rt.spawn(async move {
        let mut waited = WaitCounts::default();
        while rx.changed().await.is_ok() {
            let v = rx.borrow_and_update().clone();
            if v.hold.is_some() {
                waited.agent_nodes = waited.agent_nodes.max(v.waiting.agent_nodes);
                waited.chats = waited.chats.max(v.waiting.chats);
            }
            match (&last, &v.hold) {
                (None, Some(h)) => {
                    let until = h.until.format("%Y-%m-%d %H:%M UTC");
                    let text = match h.reason {
                        HoldReason::Manual => format!("Agent work paused by {} until {until}{}.", h.by.as_deref().unwrap_or("a user"), if h.message.is_empty() { String::new() } else { format!(": {}", h.message) }),
                        HoldReason::Limit => format!(
                            "Claude usage limit reached ({}) by {}; agent sessions are paused until {until}.",
                            h.scope.map(|s| s.label()).unwrap_or("usage"),
                            h.hit_by.as_ref().map(|b| b.describe()).unwrap_or_else(|| "an agent session".into())
                        ),
                    };
                    chat.notice(OVERSEER_ID, text, "warning", None);
                }
                (Some(h), None) => {
                    let what = match h.reason {
                        HoldReason::Manual => format!("paused by {}", h.by.as_deref().unwrap_or("a user")),
                        HoldReason::Limit => format!("{} limit", h.scope.map(|s| s.label()).unwrap_or("usage")),
                    };
                    chat.notify_overseer(format!(
                        "[forge] The Claude usage limit hold from {} to {} has ended ({what}). {} agent node(s) and {} chat turn(s) resumed.",
                        h.since.format("%Y-%m-%d %H:%M UTC"),
                        chrono::Utc::now().format("%Y-%m-%d %H:%M UTC"),
                        waited.agent_nodes,
                        waited.chats
                    ));
                    waited = WaitCounts::default();
                }
                _ => {}
            }
            last = v.hold;
        }
    });
}

//! Access grants on the engine side (docs/design/access-grants.md): the requester taken from the caller's identity,
//! blocking waits with the node's "waiting for you" flag, revocation when executions, runs and projects end, the
//! startup reconcile, events, and delivery of results to non-blocking agent requesters. Prime's and the overseer's
//! results reach their chats through the chat manager, which observes the store too.

use super::*;
use crate::events::{Actor, ActorKind, EventSource, EventSourceKind, ForgeEvent};
use crate::grants::{
    outcome_text, Change, Grant, GrantStatus, GrantStore, NewRequest, Record, Requested,
};
use forge_grants::{GrantScope, Mode, Requester, RequesterKind};

/// Who asks for access (resolved from the endpoint's token, never from tool arguments).
#[derive(Debug, Clone, Copy)]
pub enum GrantAsker<'a> {
    Prime(&'a str),
    Overseer,
    Exec(&'a str, &'a str),
    /// A user through REST, optionally for a project.
    User(&'a str, Option<&'a str>),
}

/// How often the engine checks expiry and projects of grants.
const GRANT_TICK: std::time::Duration = std::time::Duration::from_secs(5);

/// The message a non-blocking requester gets when its request is settled.
pub fn grant_message(g: &Grant) -> String {
    format!("[forge] access {}: {}", g.id(), outcome_text(g))
}

/// Should a settled grant be delivered to a non-blocking requester (once, on the record that settled it)?
pub fn delivers(g: &Grant, r: &Record) -> bool {
    !g.wait
        && matches!(
            r.change,
            Change::Applied { .. }
                | Change::Denied { .. }
                | Change::Unanswered
                | Change::Failed { .. }
        )
}

impl Engine {
    /// The grants store.
    pub fn grants(&self) -> &Arc<GrantStore> {
        &self.inner.grants
    }

    /// The requester record for a caller.
    pub fn grant_requester(&self, who: GrantAsker<'_>) -> Result<Requester, EngineError> {
        Ok(match who {
            GrantAsker::Prime(project) => {
                if self.inner.projects.get(project).is_none() {
                    return Err(EngineError::NotFound(format!(
                        "project `{project}` not found"
                    )));
                }
                Requester {
                    project: Some(project.to_string()),
                    ..Requester::new(RequesterKind::Prime)
                }
            }
            GrantAsker::Overseer => Requester::new(RequesterKind::Overseer),
            GrantAsker::User(user, project) => {
                if let Some(p) = project {
                    if self.inner.projects.get(p).is_none() {
                        return Err(EngineError::NotFound(format!("project `{p}` not found")));
                    }
                }
                Requester {
                    project: project.map(String::from),
                    user: Some(user.to_string()),
                    ..Requester::new(RequesterKind::User)
                }
            }
            GrantAsker::Exec(run_id, exec_id) => {
                let h = self.inner.registry.handle(run_id)?;
                let st = h.state.lock().unwrap();
                let e = st.executions.get(exec_id).ok_or_else(|| {
                    EngineError::NotFound(format!("execution `{exec_id}` not found"))
                })?;
                let role = e.agent.as_ref().and_then(|a| a.worker.clone());
                let worktree = st.worktree.clone().unwrap_or_default();
                let worker = role.as_ref().map(|r| {
                    if worktree.is_empty() {
                        r.clone()
                    } else {
                        format!("{r}@{worktree}")
                    }
                });
                Requester {
                    kind: RequesterKind::Exec,
                    project: st.project_id.clone(),
                    run_id: Some(run_id.to_string()),
                    exec_id: Some(exec_id.to_string()),
                    node: Some(e.name.clone()),
                    role,
                    worker,
                    user: None,
                }
            }
        })
    }

    /// Ask for access. `scope` is only accepted for executions (the store refuses it otherwise).
    #[allow(clippy::too_many_arguments)]
    pub fn request_access(
        &self,
        who: GrantAsker<'_>,
        mode: Mode,
        path: &str,
        reason: &str,
        ttl_s: Option<u32>,
        scope: GrantScope,
        wait: bool,
    ) -> Result<Requested, String> {
        let requester = self.grant_requester(who).map_err(|e| e.to_string())?;
        self.inner
            .grants
            .request(NewRequest {
                requester,
                mode,
                path: path.to_string(),
                reason: reason.to_string(),
                ttl_s,
                scope,
                wait,
            })
            .map_err(|e| e.to_string())
    }

    /// Block until a request is settled. An execution that waits shows "waiting for you" meanwhile; if the caller
    /// abandons the wait (the future is dropped) and no other call waits on the same request, it is withdrawn.
    pub async fn wait_grant(&self, id: &str, exec: Option<(&str, &str)>) -> Option<Grant> {
        struct Guard<'a> {
            engine: &'a Engine,
            id: &'a str,
            exec: Option<(&'a str, &'a str)>,
        }
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                // Withdraw only when no other call (a duplicate request of the same caller) still waits on it.
                let left = self.engine.inner.grants.end_wait(self.id);
                if left == 0
                    && self
                        .engine
                        .inner
                        .grants
                        .get(self.id)
                        .is_some_and(|g| g.status == GrantStatus::Requested)
                {
                    let _ = self
                        .engine
                        .inner
                        .grants
                        .withdraw(self.id, "the requester stopped waiting");
                }
                if let Some((run_id, exec_id)) = self.exec {
                    self.engine.set_grant_waiting(run_id, exec_id, false);
                }
            }
        }
        if let Some((run_id, exec_id)) = exec {
            self.set_grant_waiting(run_id, exec_id, true);
        }
        self.inner.grants.begin_wait(id);
        let _guard = Guard {
            engine: self,
            id,
            exec,
        };
        self.inner.grants.wait_settled(id).await
    }

    /// Flip an execution's "waiting for you" flag for a grant wait; when the wait ends the flag stays on while the
    /// execution has open blocking questions.
    fn set_grant_waiting(&self, run_id: &str, exec_id: &str, waiting: bool) {
        let Some(h) = self.inner.registry.find(run_id) else {
            return;
        };
        let waiting = waiting
            || self.inner.grants.has_waiters_for_exec(run_id, exec_id)
            || self
                .inner
                .run_questions
                .run_scope(run_id)
                .is_ok_and(|scope| self.inner.questions.open_blocking_for(&scope, exec_id) > 0);
        crate::run_questions::set_awaiting(&h, exec_id, waiting);
    }

    /// Wire the store: events, delivery to non-blocking agent requesters, the startup reconcile (decided choice 3:
    /// run-scoped grants are revoked, Timed grants keep their TTL) and the watchers.
    pub(super) fn install_grants(&self) {
        let weak = Arc::downgrade(&self.inner);
        self.inner.grants.add_observer(Arc::new(move |g, r| {
            let (Some(inner), Some(g)) = (weak.upgrade(), g) else {
                return;
            };
            emit_grant_event(&inner.events, g, r);
            if delivers(g, r) && g.request.requester.kind == RequesterKind::Exec {
                deliver_to_exec(&inner, g);
            }
        }));
        let n = self.inner.grants.reconcile_startup();
        if n > 0 {
            tracing::info!(
                "access grants: {n} run-scoped grants or pending requests ended at startup"
            );
        }
        self.watch_grants();
    }

    /// Execution, run and project ends; expiry and unanswered requests. Needs a Tokio runtime (tests without one
    /// call the store's methods directly).
    fn watch_grants(&self) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut runs = self.subscribe_global();
        let weak = Arc::downgrade(&self.inner);
        rt.spawn(async move {
            loop {
                let ev = runs.recv().await;
                let Some(inner) = weak.upgrade() else { break };
                match ev {
                    Ok(GlobalEvent::Execution {
                        run_id, execution, ..
                    }) if execution.status.is_terminal() => {
                        inner.grants.execution_ended(&run_id, &execution.id);
                    }
                    Ok(GlobalEvent::Run(s)) if s.status.is_terminal() => {
                        inner.grants.run_ended(&s.id);
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
        });
        let weak = Arc::downgrade(&self.inner);
        rt.spawn(async move {
            let mut every = tokio::time::interval(GRANT_TICK);
            loop {
                every.tick().await;
                let Some(inner) = weak.upgrade() else { break };
                grants_tick(&inner);
            }
        });
    }

    /// What the grant watcher does every few seconds: unanswered requests, expiry, ended projects, and executions
    /// that are gone (an end event can be missed while the feed lags). Public for tests.
    pub fn grants_tick(&self) {
        grants_tick(&self.inner);
    }
}

fn grants_tick(inner: &Inner) {
    inner.grants.tick();
    end_grants_of_inactive_projects(inner);
    for g in inner.grants.list().into_iter().filter(|g| {
        g.status == GrantStatus::Requested
            || (g.status.is_active() && g.request.scope == GrantScope::Run)
    }) {
        let (Some(run_id), Some(exec_id)) = (
            g.request.requester.run_id.as_deref(),
            g.request.requester.exec_id.as_deref(),
        ) else {
            continue;
        };
        let live = inner.registry.find(run_id).is_some_and(|h| {
            h.state
                .lock()
                .unwrap()
                .executions
                .get(exec_id)
                .is_some_and(|e| !e.status.is_terminal())
        });
        if !live {
            inner.grants.execution_ended(run_id, exec_id);
        }
    }
}

/// Projects that are removed, archived or paused end their grants (design 7.4).
fn end_grants_of_inactive_projects(inner: &Inner) {
    let mut projects: Vec<String> = inner
        .grants
        .list()
        .into_iter()
        .filter(|g| {
            g.status == GrantStatus::Requested
                || (g.status.is_active() && g.revoke_requested.is_none())
        })
        .filter_map(|g| g.project().map(String::from))
        .collect();
    projects.sort();
    projects.dedup();
    for p in projects {
        let trigger = match inner.projects.get(&p) {
            None => "project_removed",
            Some(proj) if proj.archived_at.is_some() => "project_archived",
            Some(proj) if proj.paused_at.is_some() => "project_paused",
            Some(_) => continue,
        };
        inner.grants.project_ended(&p, trigger);
    }
}

/// Send a settled grant's result to a running execution, or keep it in the worker's memory.
fn deliver_to_exec(inner: &Inner, g: &Grant) {
    let r = &g.request.requester;
    let (Some(run_id), Some(exec_id)) = (r.run_id.as_deref(), r.exec_id.as_deref()) else {
        return;
    };
    let text = grant_message(g);
    if let Some(h) = inner.registry.find(run_id) {
        let tx = h
            .controls
            .lock()
            .unwrap()
            .get(exec_id)
            .and_then(|c| c.input.clone());
        if let Some(tx) = tx {
            if tx.send(text.clone().into()).is_ok() {
                h.log(
                    exec_id,
                    LogBody::System {
                        text: format!("delivered the result of access request {}", g.id()),
                    },
                );
                return;
            }
        }
        // A worker keeps it for its next turn.
        let (project, worktree) = {
            let st = h.state.lock().unwrap();
            (
                st.project_id.clone(),
                st.worktree.clone().unwrap_or_default(),
            )
        };
        if let (Some(project), Some(role)) = (project, r.role.as_deref()) {
            inner
                .projects
                .queue_worker_message(&project, role, &worktree, text);
        }
    }
}

/// `grant.requested`, `grant.decided`, `grant.applied`, `grant.revoked`, `grant.cleaned`, `grant.failed` for grants
/// of a project (docs/events.md).
fn emit_grant_event(events: &crate::events::Events, g: &Grant, r: &Record) {
    let Some(project) = g.project() else { return };
    let ty = match &r.change {
        Change::Requested { .. } => "grant.requested",
        Change::AutoDenied { .. }
        | Change::Withdrawn { .. }
        | Change::Unanswered
        | Change::Denied { .. }
        | Change::Approved { .. } => "grant.decided",
        Change::Applied { .. } => "grant.applied",
        Change::Revoked { .. } => "grant.revoked",
        Change::Cleaned { .. } | Change::CleanupIncomplete { .. } => "grant.cleaned",
        Change::Failed { .. } => "grant.failed",
        Change::RevokeRequested { .. }
        | Change::ReauthFailed { .. }
        | Change::StillAccessible
        | Change::DenylistCleared { .. } => return,
    };
    let data = serde_json::json!({
        "grant_id": g.id(),
        "kind": g.request.access.kind(),
        "path": g.path(),
        "resolved_path": g.request.resolved_path,
        "scope": g.request.scope,
        "risk": g.risk(),
        "status": g.status.as_str(),
        "requester": g.request.requester.describe(),
        "run_id": g.request.requester.run_id,
        "detail": g.detail,
        "expires_at": g.expires_at,
        "trigger": g.revoked_by,
    });
    let actor = match (&r.change, g.decided_by.as_deref()) {
        (Change::Denied { .. }, Some(by)) if by != "helper" => Actor::new(ActorKind::User, by),
        _ => Actor::system(),
    };
    events.emit(
        ForgeEvent::new(
            project,
            EventSource::new(EventSourceKind::Grant, Some(g.id().to_string())),
            ty,
            data,
        )
        .with_actor(actor),
    );
}

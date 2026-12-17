//! Access grants, Forge's side (docs/design/access-grants.md): the store's lifecycle, limits and persistence, and the
//! engine's wiring (requester from the execution, revocation when executions and projects end).

use chrono::{DateTime, Duration, Utc};
use forge_engine::grants::{
    reference_from_env, Change, GrantError, GrantStatus, GrantStore, GrantsConfig, HelperReport,
    NewRequest, ReportOutcome, Requested,
};
use forge_engine::runtime::{AgentError, AgentIo, AgentRequest, AgentResult, AgentRuntime};
use forge_engine::{Engine, EngineConfig, GrantAsker, RunStatus, StartRunRequest};
use forge_grants::policy::Reference;
use forge_grants::{GrantScope, Mode, Requester, RequesterKind, Risk, WinPath};
use futures::future::BoxFuture;
use serde_json::Map;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

struct Root(PathBuf);

impl Root {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "forge-test-grants-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        Root(root)
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0); // our own unique folder
    }
}

fn p(s: &str) -> WinPath {
    WinPath::parse(s).unwrap()
}

fn reference() -> Reference {
    Reference {
        profiles_dirs: vec![p(r"C:\Users")],
        user: None,
        system_dirs: vec![
            p(r"C:\Windows"),
            p(r"C:\Program Files"),
            p(r"C:\ProgramData"),
        ],
        forge_dirs: vec![p(r"D:\ForgeData")],
        forge_profile: Some(p(r"C:\Users\forge")),
        appdata_allow: vec![],
    }
}

/// A store on its own folder with a settable clock and a probe that never finds the path accessible.
struct Fx {
    store: Arc<GrantStore>,
    now: Arc<Mutex<DateTime<Utc>>>,
    root: Root,
}

impl Fx {
    fn new(tag: &str) -> Fx {
        let root = Root::new(tag);
        let now = Arc::new(Mutex::new(Utc::now()));
        let store = open(&root, &now);
        Fx { store, now, root }
    }

    fn advance(&self, d: Duration) {
        *self.now.lock().unwrap() += d;
    }

    /// Reopen the store from disk (as after a restart).
    fn reopen(&mut self) {
        self.store = open(&self.root, &self.now);
    }
}

fn open(root: &Root, now: &Arc<Mutex<DateTime<Utc>>>) -> Arc<GrantStore> {
    let store = GrantStore::open(&root.0, GrantsConfig::new(reference()));
    let n = now.clone();
    store.set_clock(Arc::new(move || *n.lock().unwrap()));
    store.set_probe(Arc::new(|_, _| false));
    store
}

fn exec(run: &str, exec: &str) -> Requester {
    Requester {
        project: Some("demo".into()),
        run_id: Some(run.into()),
        exec_id: Some(exec.into()),
        role: Some("coder".into()),
        ..Requester::new(RequesterKind::Exec)
    }
}

fn prime() -> Requester {
    Requester {
        project: Some("demo".into()),
        ..Requester::new(RequesterKind::Prime)
    }
}

fn ask(
    store: &GrantStore,
    who: Requester,
    mode: Mode,
    path: &str,
) -> Result<Requested, GrantError> {
    store.request(NewRequest {
        requester: who,
        mode,
        path: path.into(),
        reason: "read the invoices".into(),
        ttl_s: None,
        scope: GrantScope::Timed,
        wait: false,
    })
}

fn created(r: Result<Requested, GrantError>) -> forge_engine::grants::Grant {
    match r {
        Ok(Requested::Created(g)) => g,
        other => panic!("expected a new request, got {other:?}"),
    }
}

fn auto_denied(r: Result<Requested, GrantError>) -> forge_engine::grants::Grant {
    match r {
        Ok(Requested::AutoDenied(g)) => g,
        other => panic!("expected an auto-denial, got {other:?}"),
    }
}

fn report(
    store: &GrantStore,
    id: &str,
    outcome: ReportOutcome,
) -> Result<forge_engine::grants::Grant, GrantError> {
    let digest = store.get(id).unwrap().request.digest();
    store.report(&HelperReport {
        id: id.into(),
        digest,
        outcome,
        resolved_path: None,
        duration_s: None,
        risk: None,
        detail: None,
        trigger: None,
    })
}

/// Approve and apply (as the helper would).
fn grant(store: &GrantStore, id: &str) {
    report(store, id, ReportOutcome::Approved).unwrap();
    report(store, id, ReportOutcome::Applied).unwrap();
}

const DOCS: &str = r"C:\Users\alice\Documents\taxes\2025";

#[test]
fn a_request_is_stored_and_folds_back_after_reopen() {
    let mut fx = Fx::new("fold");
    let g = created(ask(
        &fx.store,
        exec("r1", "work#1"),
        Mode::Read,
        "c:/Users/alice/Documents/taxes/2025/",
    ));
    assert_eq!(g.id(), "G1");
    assert_eq!(g.path(), DOCS, "normalised");
    assert_eq!(
        (g.status, g.request.risk, g.request.ttl_s),
        (GrantStatus::Requested, Risk::Normal, 3600)
    );
    assert_eq!(
        g.request.pending_until - g.request.created_at,
        Duration::minutes(30)
    );
    let g2 = created(ask(
        &fx.store,
        prime(),
        Mode::Write,
        r"C:\Users\alice\Documents\out",
    ));
    assert_eq!((g2.id(), g2.request.risk), ("G2", Risk::Elevated));
    grant(&fx.store, "G2");
    let before = fx.store.list();
    fx.reopen();
    assert_eq!(fx.store.list(), before);
    // Ids continue after a reopen.
    assert_eq!(
        created(ask(&fx.store, prime(), Mode::Read, r"D:\Media")).id(),
        "G3"
    );
    // The log is the audit: one record per change.
    let names: Vec<&str> = fx.store.records().iter().map(|r| r.change.name()).collect();
    assert_eq!(
        names,
        ["requested", "requested", "approved", "applied", "requested"]
    );
}

#[test]
fn invalid_arguments_store_nothing() {
    let fx = Fx::new("invalid");
    let r = fx.store.request(NewRequest {
        requester: prime(),
        mode: Mode::Read,
        path: DOCS.into(),
        reason: "x".into(),
        ttl_s: None,
        scope: GrantScope::Run,
        wait: false,
    });
    assert!(matches!(r, Err(GrantError::Invalid(m)) if m.contains("this run only")));
    let r = fx.store.request(NewRequest {
        requester: exec("r", "e"),
        mode: Mode::Read,
        path: DOCS.into(),
        reason: " \n ".into(),
        ttl_s: None,
        scope: GrantScope::Timed,
        wait: false,
    });
    assert!(matches!(r, Err(GrantError::Invalid(_))));
    assert!(fx.store.list().is_empty());
}

#[test]
fn forbidden_and_malformed_paths_are_auto_denied_with_the_reason() {
    let fx = Fx::new("forbidden");
    let g = auto_denied(ask(&fx.store, prime(), Mode::Read, r"C:\Users\alice"));
    assert_eq!(g.status, GrantStatus::AutoDenied);
    assert!(
        g.detail
            .as_deref()
            .unwrap()
            .contains("profile root; ask for one folder inside it"),
        "{g:?}"
    );
    let text = forge_engine::grants::outcome_text(&g);
    assert!(
        text.starts_with("Refused: C:\\Users\\alice is a profile root"),
        "{text}"
    );
    let g = auto_denied(ask(&fx.store, prime(), Mode::Read, r"\\server\share\x"));
    assert!(g.detail.as_deref().unwrap().contains("UNC"), "{g:?}");
    auto_denied(ask(
        &fx.store,
        prime(),
        Mode::Write,
        r"C:\Users\alice\Documents",
    ));
    auto_denied(ask(&fx.store, prime(), Mode::Read, r"D:\ForgeData\data"));
    // Nothing of it reaches the helper.
    assert!(fx.store.helper_pending().pending.is_empty());
}

#[test]
fn an_accessible_path_needs_no_request() {
    let fx = Fx::new("probe");
    fx.store.set_probe(Arc::new(|path, mode| {
        path == r"D:\Media" && mode == Mode::Read
    }));
    assert!(matches!(
        ask(&fx.store, prime(), Mode::Read, r"D:\Media"),
        Ok(Requested::AlreadyAccessible)
    ));
    created(ask(&fx.store, prime(), Mode::Write, r"D:\Media"));
    assert_eq!(fx.store.list().len(), 1);
}

#[test]
fn dedupe_and_rate_limits() {
    let fx = Fx::new("limits");
    let a = created(ask(&fx.store, exec("r1", "w#1"), Mode::Read, DOCS));
    match ask(
        &fx.store,
        exec("r1", "w#1"),
        Mode::Read,
        &DOCS.to_uppercase(),
    )
    .unwrap()
    {
        Requested::Existing(g) => assert_eq!(g.id(), a.id()),
        other => panic!("{other:?}"),
    }
    // Another mode or requester is a new request.
    created(ask(&fx.store, exec("r1", "w#1"), Mode::Write, DOCS));
    created(ask(&fx.store, exec("r1", "w#1"), Mode::Read, r"D:\a"));
    // Per requester: at most 3 pending.
    let g = auto_denied(ask(&fx.store, exec("r1", "w#1"), Mode::Read, r"D:\b"));
    assert!(g.detail.unwrap().starts_with("rate limit"));
    // Per project and hour: 10 requests (the rate-limited one doesn't count).
    for i in 0..7 {
        created(ask(
            &fx.store,
            exec("r2", &format!("n{i}#1")),
            Mode::Read,
            &format!(r"D:\p{i}"),
        ));
    }
    let g = auto_denied(ask(&fx.store, exec("r3", "x#1"), Mode::Read, r"D:\q"));
    assert!(g
        .detail
        .unwrap()
        .contains("in this project in the last hour"));
    // An hour later the project may ask again.
    fx.advance(Duration::minutes(61));
    fx.store.tick(); // the old ones are unanswered now
    created(ask(&fx.store, exec("r3", "x#1"), Mode::Read, r"D:\q"));
}

#[test]
fn forge_wide_pending_limit() {
    let fx = Fx::new("total");
    let mut cfg = fx.store.config();
    cfg.max_pending_total = 2;
    fx.store.set_config(cfg);
    created(ask(&fx.store, exec("r", "a#1"), Mode::Read, r"D:\a"));
    let other = Requester {
        project: Some("other".into()),
        ..prime()
    };
    created(ask(&fx.store, other.clone(), Mode::Read, r"D:\b"));
    let g = auto_denied(ask(
        &fx.store,
        Requester::new(RequesterKind::Overseer),
        Mode::Read,
        r"D:\c",
    ));
    assert!(g.detail.unwrap().contains("too many requests"));
}

#[test]
fn helper_reports_drive_the_lifecycle() {
    let fx = Fx::new("lifecycle");
    let g = created(ask(&fx.store, prime(), Mode::Write, r"D:\Media\out"));
    let id = g.id().to_string();
    assert_eq!(fx.store.helper_pending().pending.len(), 1);
    // A report must carry the digest of the stored request.
    let wrong = HelperReport {
        id: id.clone(),
        digest: "00".repeat(32),
        outcome: ReportOutcome::Approved,
        resolved_path: None,
        duration_s: None,
        risk: None,
        detail: None,
        trigger: None,
    };
    assert!(matches!(fx.store.report(&wrong), Err(GrantError::Invalid(m)) if m.contains("digest")));
    // Applied before approved: refused.
    assert!(matches!(
        report(&fx.store, &id, ReportOutcome::Applied),
        Err(GrantError::Conflict(_))
    ));
    // Approved with a duration over the limit: refused.
    let digest = g.request.digest();
    let long = HelperReport {
        id: id.clone(),
        digest: digest.clone(),
        outcome: ReportOutcome::Approved,
        resolved_path: Some(r"D:\Media\Out".into()),
        duration_s: Some(48 * 3600),
        risk: None,
        detail: None,
        trigger: None,
    };
    assert!(matches!(
        fx.store.report(&long),
        Err(GrantError::Invalid(_))
    ));
    // Dangerous (the helper's risk) caps at 1 h.
    let dangerous = HelperReport {
        duration_s: Some(4 * 3600),
        risk: Some(Risk::Dangerous),
        ..long.clone()
    };
    assert!(matches!(
        fx.store.report(&dangerous),
        Err(GrantError::Invalid(_))
    ));
    let ok = HelperReport {
        duration_s: Some(4 * 3600),
        ..long
    };
    let g = fx.store.report(&ok).unwrap();
    assert_eq!(
        (g.status, g.duration_s, g.request.resolved_path.as_deref()),
        (GrantStatus::Approved, Some(4 * 3600), Some(r"D:\Media\Out"))
    );
    assert_eq!(
        g.request.digest(),
        digest,
        "the resolved path is not part of the digest"
    );
    fx.advance(Duration::seconds(5));
    let g = report(&fx.store, &id, ReportOutcome::Applied).unwrap();
    assert_eq!(g.status, GrantStatus::Applied);
    assert_eq!(
        g.expires_at.unwrap() - g.applied_at.unwrap(),
        Duration::hours(4)
    );
    let hp = fx.store.helper_pending();
    assert!(hp.pending.is_empty() && hp.active == [id.clone()] && hp.revoke.is_empty());
    // Cleanup before revocation: refused. Revoke button: the helper is asked; then it reports.
    assert!(matches!(
        report(&fx.store, &id, ReportOutcome::Cleaned),
        Err(GrantError::Conflict(_))
    ));
    let g = fx.store.request_revoke(&id, "user", Some("alice")).unwrap();
    assert_eq!(g.revoke_requested.as_deref(), Some("user"));
    assert_eq!(fx.store.helper_pending().revoke[0].trigger, "user");
    let g = report(&fx.store, &id, ReportOutcome::Revoked).unwrap();
    assert_eq!(
        (g.status, g.revoked_by.as_deref()),
        (GrantStatus::Revoked, Some("user"))
    );
    assert!(fx.store.helper_pending().active.is_empty());
    let g = report(&fx.store, &id, ReportOutcome::CleanupIncomplete).unwrap();
    assert_eq!(g.status, GrantStatus::CleanupIncomplete);
    let g = report(&fx.store, &id, ReportOutcome::Cleaned).unwrap();
    assert_eq!(g.status, GrantStatus::Cleaned);
    // A read grant has no cleanup.
    let r = created(ask(&fx.store, prime(), Mode::Read, r"D:\Media\in"));
    grant(&fx.store, r.id());
    report(&fx.store, r.id(), ReportOutcome::Revoked).unwrap();
    assert!(matches!(
        report(&fx.store, r.id(), ReportOutcome::Cleaned),
        Err(GrantError::Conflict(_))
    ));
    // Approving a decided request: refused (the helper then applies nothing).
    let d = created(ask(&fx.store, prime(), Mode::Read, r"D:\Media\x"));
    fx.store.deny(d.id(), "alice").unwrap();
    assert!(matches!(
        report(&fx.store, d.id(), ReportOutcome::Approved),
        Err(GrantError::Conflict(_))
    ));
    // A forbidden classification from the helper can't be approved.
    let f = created(ask(&fx.store, prime(), Mode::Read, r"D:\Media\y"));
    let forbidden = HelperReport {
        id: f.id().into(),
        digest: f.request.digest(),
        outcome: ReportOutcome::Approved,
        resolved_path: Some(r"C:\Windows".into()),
        duration_s: None,
        risk: Some(Risk::Forbidden),
        detail: None,
        trigger: None,
    };
    assert!(matches!(
        fx.store.report(&forbidden),
        Err(GrantError::Invalid(_))
    ));
}

#[test]
fn appdata_exceptions_reach_the_helper_and_refused_paths_are_denied_here() {
    let fx = Fx::new("appdata");
    let tool = r"C:\Users\alice\AppData\Local\ExampleToolchain";
    let g = created(ask(&fx.store, prime(), Mode::Read, tool));
    assert_eq!(g.request.risk, Risk::Elevated);
    let w = created(ask(&fx.store, prime(), Mode::Write, tool));
    assert_eq!(w.request.risk, Risk::Dangerous);
    for (mode, path) in [
        (Mode::Read, r"C:\Users\alice\AppData"),
        (Mode::Read, r"C:\Users\alice\AppData\Local"),
        (Mode::Read, r"C:\Users\alice\AppData\Local\Google\Chrome"),
        (Mode::Read, r"C:\Users\alice\AppData\Local\Microsoft"),
        (Mode::Write, r"C:\Users\alice\AppData\Roaming\Microsoft\Word\STARTUP"),
        (Mode::Read, r"C:\Users\alice\APPDAT~1\Local\Google\Chrome"),
    ] {
        auto_denied(ask(&fx.store, prime(), mode, path));
    }
}

#[test]
fn an_approved_report_for_a_refused_resolved_path_is_rejected() {
    let fx = Fx::new("appdata-report");
    let g = created(ask(
        &fx.store,
        prime(),
        Mode::Read,
        r"C:\Users\alice\AppData\Local\ExampleToolchain",
    ));
    let mut r = HelperReport {
        id: g.id().into(),
        digest: g.request.digest(),
        outcome: ReportOutcome::Approved,
        resolved_path: Some(r"C:\Users\alice\AppData\Local\Google\Chrome".into()),
        duration_s: None,
        risk: Some(Risk::Elevated),
        detail: None,
        trigger: None,
    };
    match fx.store.report(&r) {
        Err(GrantError::Invalid(m)) => assert!(m.contains("never grantable"), "{m}"),
        other => panic!("{other:?}"),
    }
    r.resolved_path = Some(r"C:\Users\alice\AppData\Local\ExampleToolchain".into());
    fx.store.report(&r).unwrap();
}

#[test]
fn unanswered_requests_and_expiry() {
    let fx = Fx::new("expiry");
    let a = created(ask(&fx.store, prime(), Mode::Read, r"D:\a"));
    let b = created(ask(&fx.store, prime(), Mode::Read, r"D:\b"));
    grant(&fx.store, b.id());
    fx.advance(Duration::minutes(31));
    fx.store.tick();
    assert_eq!(
        fx.store.get(a.id()).unwrap().status,
        GrantStatus::Unanswered
    );
    assert!(matches!(
        report(&fx.store, a.id(), ReportOutcome::Approved),
        Err(GrantError::Conflict(_))
    ));
    assert!(
        fx.store.get(b.id()).unwrap().revoke_requested.is_none(),
        "1 h not over yet"
    );
    fx.advance(Duration::minutes(30));
    fx.store.tick();
    assert_eq!(
        fx.store.get(b.id()).unwrap().revoke_requested.as_deref(),
        Some("expired")
    );
    let hp = fx.store.helper_pending();
    assert_eq!(hp.revoke[0].id, b.id());
    // An approved-but-unanswered-in-time report is refused even before the tick.
    let c = created(ask(&fx.store, prime(), Mode::Read, r"D:\c"));
    fx.advance(Duration::minutes(31));
    assert!(matches!(
        report(&fx.store, c.id(), ReportOutcome::Approved),
        Err(GrantError::Conflict(_))
    ));
}

#[test]
fn two_denials_put_a_path_on_the_deny_list() {
    let fx = Fx::new("denylist");
    for _ in 0..2 {
        let g = created(ask(&fx.store, prime(), Mode::Read, r"D:\secret"));
        report(&fx.store, g.id(), ReportOutcome::Denied).unwrap();
    }
    assert_eq!(fx.store.denylist().len(), 1);
    let g = auto_denied(ask(&fx.store, prime(), Mode::Read, r"d:\SECRET"));
    assert!(g.detail.unwrap().contains("denied this path twice"));
    // Another project may still ask.
    created(ask(
        &fx.store,
        Requester {
            project: Some("other".into()),
            ..prime()
        },
        Mode::Read,
        r"D:\secret",
    ));
    // Cleared by the user, or 24 h later.
    fx.store.clear_denylist(Some("demo"), "alice");
    assert!(fx.store.denylist().is_empty());
    created(ask(&fx.store, prime(), Mode::Read, r"D:\secret"));
}

#[test]
fn ending_executions_runs_and_projects() {
    let fx = Fx::new("ends");
    let pending = created(ask(&fx.store, exec("r1", "a#1"), Mode::Read, r"D:\pending"));
    let run_scoped = created(fx.store.request(NewRequest {
        requester: exec("r1", "a#1"),
        mode: Mode::Read,
        path: r"D:\run".into(),
        reason: "r".into(),
        ttl_s: Some(48 * 3600),
        scope: GrantScope::Run,
        wait: true,
    }));
    assert_eq!(run_scoped.request.ttl_s, 2 * 3600, "run scope caps at 2 h");
    let timed = created(ask(&fx.store, exec("r1", "a#1"), Mode::Read, r"D:\timed"));
    let other = created(ask(&fx.store, exec("r1", "b#1"), Mode::Read, r"D:\other"));
    grant(&fx.store, run_scoped.id());
    grant(&fx.store, timed.id());
    assert_eq!(fx.store.execution_ended("r1", "a#1"), 2);
    assert_eq!(
        fx.store.get(pending.id()).unwrap().status,
        GrantStatus::Withdrawn
    );
    assert_eq!(
        fx.store
            .get(run_scoped.id())
            .unwrap()
            .revoke_requested
            .as_deref(),
        Some("run_ended")
    );
    assert!(
        fx.store.get(timed.id()).unwrap().revoke_requested.is_none(),
        "a timed grant outlives the execution"
    );
    assert_eq!(
        fx.store.get(other.id()).unwrap().status,
        GrantStatus::Requested
    );
    fx.store.run_ended("r1");
    assert_eq!(
        fx.store.get(other.id()).unwrap().status,
        GrantStatus::Withdrawn
    );
    // The project ends: everything of it ends.
    fx.store.project_ended("demo", "project_archived");
    assert_eq!(
        fx.store
            .get(timed.id())
            .unwrap()
            .revoke_requested
            .as_deref(),
        Some("project_archived")
    );
}

#[test]
fn release_by_the_requester_only() {
    let fx = Fx::new("release");
    let g = created(ask(&fx.store, exec("r1", "a#1"), Mode::Read, r"D:\x"));
    assert!(matches!(
        fx.store.release(g.id(), &exec("r1", "b#1")),
        Err(GrantError::Invalid(_))
    ));
    assert_eq!(
        fx.store.release(g.id(), &exec("r1", "a#1")).unwrap().status,
        GrantStatus::Withdrawn
    );
    let g = created(ask(&fx.store, prime(), Mode::Read, r"D:\y"));
    grant(&fx.store, g.id());
    assert_eq!(
        fx.store
            .release(g.id(), &prime())
            .unwrap()
            .revoke_requested
            .as_deref(),
        Some("released")
    );
}

#[test]
fn startup_reconcile_keeps_timed_grants() {
    let mut fx = Fx::new("restart");
    let timed = created(ask(&fx.store, prime(), Mode::Read, r"D:\timed"));
    grant(&fx.store, timed.id());
    let run = created(fx.store.request(NewRequest {
        requester: exec("r1", "a#1"),
        mode: Mode::Read,
        path: r"D:\run".into(),
        reason: "r".into(),
        ttl_s: None,
        scope: GrantScope::Run,
        wait: true,
    }));
    grant(&fx.store, run.id());
    let exec_pending = created(ask(&fx.store, exec("r1", "a#1"), Mode::Read, r"D:\p"));
    let prime_pending = created(ask(&fx.store, prime(), Mode::Read, r"D:\q"));
    fx.reopen();
    fx.store.reconcile_startup();
    assert!(
        fx.store.get(timed.id()).unwrap().revoke_requested.is_none(),
        "decided choice 3"
    );
    assert_eq!(
        fx.store.get(run.id()).unwrap().revoke_requested.as_deref(),
        Some("forge_restart")
    );
    assert_eq!(
        fx.store.get(exec_pending.id()).unwrap().status,
        GrantStatus::Withdrawn
    );
    assert_eq!(
        fx.store.get(prime_pending.id()).unwrap().status,
        GrantStatus::Requested
    );
}

#[test]
fn observers_run_outside_the_lock_and_see_every_change() {
    let fx = Fx::new("observer");
    let seen = Arc::new(Mutex::new(vec![]));
    let (s, store) = (seen.clone(), Arc::downgrade(&fx.store));
    fx.store.add_observer(Arc::new(move |g, r| {
        // Reading the store from an observer must not deadlock.
        let st = store.upgrade().unwrap();
        let _ = st.list();
        s.lock().unwrap().push(format!(
            "{}:{}",
            g.map(|g| g.status.as_str()).unwrap_or("-"),
            r.change.name()
        ));
    }));
    let g = created(ask(&fx.store, prime(), Mode::Read, r"D:\x"));
    grant(&fx.store, g.id());
    fx.store.clear_denylist(None, "alice");
    assert_eq!(
        *seen.lock().unwrap(),
        [
            "requested:requested",
            "approved:approved",
            "applied:applied",
            "-:denylist_cleared"
        ]
    );
    assert!(matches!(
        fx.store.records().last().unwrap().change,
        Change::DenylistCleared { .. }
    ));
}

#[tokio::test]
async fn a_blocking_wait_returns_on_the_decision_and_on_expiry() {
    let root = Root::new("wait");
    let store = GrantStore::open(&root.0, GrantsConfig::new(reference()));
    store.set_probe(Arc::new(|_, _| false));
    let g = created(ask(&store, prime(), Mode::Read, r"D:\w"));
    let s2 = store.clone();
    let id = g.id().to_string();
    let waiter = tokio::spawn(async move { s2.wait_settled(&id).await });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!waiter.is_finished());
    report(&store, g.id(), ReportOutcome::Approved).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!waiter.is_finished(), "approved is not settled yet");
    report(&store, g.id(), ReportOutcome::Applied).unwrap();
    let done = tokio::time::timeout(std::time::Duration::from_secs(5), waiter)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(done.status, GrantStatus::Applied);
    assert!(forge_engine::grants::outcome_text(&done)
        .starts_with(r"Access granted: read on D:\w until "));
    // Expiry of the pending window ends the wait as unanswered.
    let mut cfg = store.config();
    cfg.limits.pending_s = 1;
    store.set_config(cfg);
    let g = created(ask(&store, prime(), Mode::Read, r"D:\v"));
    let done = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        store.wait_settled(g.id()),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(done.status, GrantStatus::Unanswered);
}

#[test]
fn reference_from_env_blocks_the_data_dir() {
    let root = Root::new("env");
    let r = reference_from_env(&root.0);
    if cfg!(windows) {
        let data = p(&root.0.to_string_lossy());
        assert!(r.forge_dirs.iter().any(|d| d.same(&data)), "{r:?}");
        assert!(!r.system_dirs.is_empty() && !r.profiles_dirs.is_empty());
    }
}

// -- the engine's wiring ------------------------------------------------------------------------------------------

/// An agent that waits until released and records the messages delivered into its session.
#[derive(Default)]
struct Held {
    release: tokio::sync::Notify,
    inbox: Mutex<Vec<String>>,
}

impl AgentRuntime for Held {
    fn name(&self) -> &'static str {
        "held"
    }
    fn describe(&self) -> String {
        "held".into()
    }
    fn run<'a>(
        &'a self,
        _req: AgentRequest,
        mut io: AgentIo,
    ) -> BoxFuture<'a, Result<AgentResult, AgentError>> {
        Box::pin(async move {
            let released = self.release.notified();
            tokio::pin!(released);
            loop {
                tokio::select! {
                    _ = &mut released => break,
                    Some(m) = io.input.recv() => self.inbox.lock().unwrap().push(m.text),
                }
            }
            Ok(AgentResult {
                session_id: Some("s".into()),
                subtype: "success".into(),
                result: Some("done".into()),
                ..Default::default()
            })
        })
    }
}

fn engine(root: &Root) -> Engine {
    let ws = root.0.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let engine = Engine::new(EngineConfig {
        data_dir: root.0.join("data"),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: None,
        max_parallel_agents: 2,
        max_parallel_tasks: 2,
        strip_api_key: true,
        default_workspace: ws.clone(),
    })
    .expect("engine");
    engine.set_mcp_base("http://127.0.0.1:1".into());
    engine.grants().set_probe(Arc::new(|_, _| false));
    engine.projects().create("Demo", None, &ws, None).unwrap();
    engine
}

async fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    for _ in 0..1800 {
        if let Some(v) = f() {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_requester_comes_from_the_execution_and_its_end_revokes_run_grants() {
    let root = Root::new("engine");
    let engine = engine(&root);
    let held = Arc::new(Held::default());
    engine.register_runtime("claude-code", held.clone());
    let yaml = "name: one\nnodes:\n  work:\n    agent: { prompt: \"go\" }\n";
    let run_id = engine
        .start_run(StartRunRequest {
            yaml: Some(yaml.into()),
            project: Some("demo".into()),
            arguments: Map::new(),
            ..Default::default()
        })
        .unwrap()
        .id;
    let exec_id = until("the agent to run", || {
        engine.get_run(&run_id).ok().and_then(|r| {
            r.executions
                .keys()
                .find(|k| k.starts_with("work#"))
                .cloned()
        })
    })
    .await;

    let req = |path: &str, scope| {
        engine.request_access(
            GrantAsker::Exec(&run_id, &exec_id),
            Mode::Read,
            path,
            "need it",
            None,
            scope,
            true,
        )
    };
    let pending = match req(r"D:\pending", GrantScope::Timed).unwrap() {
        Requested::Created(g) => g,
        o => panic!("{o:?}"),
    };
    let r = &pending.request.requester;
    assert_eq!(
        (
            r.kind,
            r.project.as_deref(),
            r.run_id.as_deref(),
            r.exec_id.as_deref(),
            r.node.as_deref()
        ),
        (
            RequesterKind::Exec,
            Some("demo"),
            Some(run_id.as_str()),
            Some(exec_id.as_str()),
            Some("work")
        )
    );
    let run_grant = match req(r"D:\run", GrantScope::Run).unwrap() {
        Requested::Created(g) => g,
        o => panic!("{o:?}"),
    };
    grant(engine.grants(), run_grant.id());
    let timed = match engine
        .request_access(
            GrantAsker::Prime("demo"),
            Mode::Read,
            r"D:\timed",
            "for Prime",
            None,
            GrantScope::Timed,
            false,
        )
        .unwrap()
    {
        Requested::Created(g) => g,
        o => panic!("{o:?}"),
    };
    grant(engine.grants(), timed.id());
    // Prime can't ask for "this run only"; an unknown project is refused.
    assert!(engine
        .request_access(
            GrantAsker::Prime("demo"),
            Mode::Read,
            r"D:\x",
            "r",
            None,
            GrantScope::Run,
            false
        )
        .is_err());
    assert!(engine
        .request_access(
            GrantAsker::Prime("nope"),
            Mode::Read,
            r"D:\x",
            "r",
            None,
            GrantScope::Timed,
            false
        )
        .is_err());

    // A blocking wait shows "waiting for you" on the node.
    let e2 = engine.clone();
    let (rid, eid, gid) = (run_id.clone(), exec_id.clone(), pending.id().to_string());
    let waiter = tokio::spawn(async move { e2.wait_grant(&gid, Some((&rid, &eid))).await });
    until("the node to wait for the human", || {
        engine
            .get_run(&run_id)
            .ok()
            .filter(|r| r.executions[&exec_id].awaiting_human)
            .map(|_| ())
    })
    .await;

    // The execution ends: its pending request is withdrawn, its run grant revoked, Prime's grant stays.
    held.release.notify_waiters();
    until("the run to finish", || {
        engine
            .get_run(&run_id)
            .ok()
            .filter(|r| r.status != RunStatus::Running)
            .map(|_| ())
    })
    .await;
    let g = until("the request to be withdrawn", || {
        engine
            .grants()
            .get(pending.id())
            .filter(|g| g.status == GrantStatus::Withdrawn)
    })
    .await;
    assert!(g.detail.unwrap().contains("ended"));
    let done = tokio::time::timeout(std::time::Duration::from_secs(5), waiter)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(done.status, GrantStatus::Withdrawn);
    until("the run grant to be revoked", || {
        engine
            .grants()
            .get(run_grant.id())
            .and_then(|g| g.revoke_requested)
            .filter(|t| t == "run_ended")
    })
    .await;
    assert!(engine
        .grants()
        .get(timed.id())
        .unwrap()
        .revoke_requested
        .is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn archiving_a_project_ends_its_grants_and_events_are_emitted() {
    let root = Root::new("archive");
    let engine = engine(&root);
    let mut rx = engine.events().subscribe();
    let g = match engine
        .request_access(
            GrantAsker::User("alice", Some("demo")),
            Mode::Read,
            r"D:\shared",
            "import sessions",
            None,
            GrantScope::Timed,
            false,
        )
        .unwrap()
    {
        Requested::Created(g) => g,
        o => panic!("{o:?}"),
    };
    assert_eq!(g.request.requester.user.as_deref(), Some("alice"));
    let ev = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ev.r#type, "grant.requested");
    grant(engine.grants(), g.id());
    engine
        .projects()
        .update("demo", |p| p.archived_at = Some(Utc::now()))
        .unwrap();
    engine.grants_tick();
    assert_eq!(
        engine
            .grants()
            .get(g.id())
            .unwrap()
            .revoke_requested
            .as_deref(),
        Some("project_archived")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_non_blocking_agent_gets_the_result_in_its_session_and_shared_waits_keep_the_request() {
    let root = Root::new("deliver");
    let engine = engine(&root);
    let held = Arc::new(Held::default());
    engine.register_runtime("claude-code", held.clone());
    let yaml = "name: one\nnodes:\n  work:\n    agent: { prompt: \"go\" }\n";
    let run_id = engine
        .start_run(StartRunRequest {
            yaml: Some(yaml.into()),
            project: Some("demo".into()),
            arguments: Map::new(),
            ..Default::default()
        })
        .unwrap()
        .id;
    let exec_id = until("the agent to run", || {
        engine.get_run(&run_id).ok().and_then(|r| {
            r.executions
                .keys()
                .find(|k| k.starts_with("work#"))
                .cloned()
        })
    })
    .await;
    // Wait until the session is live (its input channel exists).
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    // wait=false: the result arrives as a message in the running session.
    let g = match engine
        .request_access(
            GrantAsker::Exec(&run_id, &exec_id),
            Mode::Read,
            r"D:\later",
            "need it",
            None,
            GrantScope::Timed,
            false,
        )
        .unwrap()
    {
        Requested::Created(g) => g,
        o => panic!("{o:?}"),
    };
    grant(engine.grants(), g.id());
    let text = until("the message in the session", || {
        held.inbox.lock().unwrap().first().cloned()
    })
    .await;
    assert!(
        text.starts_with(&format!(
            r"[forge] access {}: Access granted: read on D:\later until ",
            g.id()
        )),
        "{text}"
    );

    // Two calls wait on the same request (a duplicate returned `Existing`): the first one giving up keeps it.
    let w = match engine
        .request_access(
            GrantAsker::Exec(&run_id, &exec_id),
            Mode::Read,
            r"D:\shared",
            "need it",
            None,
            GrantScope::Timed,
            true,
        )
        .unwrap()
    {
        Requested::Created(g) => g,
        o => panic!("{o:?}"),
    };
    let spawn_wait = || {
        let (e, rid, eid, gid) = (
            engine.clone(),
            run_id.clone(),
            exec_id.clone(),
            w.id().to_string(),
        );
        tokio::spawn(async move { e.wait_grant(&gid, Some((&rid, &eid))).await })
    };
    let first = spawn_wait();
    let second = spawn_wait();
    until("both calls to wait", || {
        (engine.grants().waiters(w.id()) == 2).then_some(())
    })
    .await;
    until("the node to wait for the human", || {
        engine
            .get_run(&run_id)
            .ok()
            .filter(|r| r.executions[&exec_id].awaiting_human)
            .map(|_| ())
    })
    .await;
    first.abort();
    let _ = first.await;
    assert_eq!(
        engine.grants().get(w.id()).unwrap().status,
        GrantStatus::Requested,
        "the other call still waits"
    );
    assert!(
        engine.get_run(&run_id).unwrap().executions[&exec_id].awaiting_human,
        "still waiting for you"
    );
    second.abort();
    let _ = second.await;
    assert_eq!(
        engine.grants().get(w.id()).unwrap().status,
        GrantStatus::Withdrawn,
        "nobody waits any more"
    );
    until("the flag to clear", || {
        engine
            .get_run(&run_id)
            .ok()
            .filter(|r| !r.executions[&exec_id].awaiting_human)
            .map(|_| ())
    })
    .await;
    held.release.notify_waiters();
}

#[test]
fn a_reauth_failure_is_a_note_and_the_request_stays_pending() {
    let fx = Fx::new("reauth-failed");
    let g = created(ask(&fx.store, prime(), Mode::Read, r"D:\music"));
    let digest = g.request.digest();
    let note = fx
        .store
        .report(&HelperReport {
            id: g.id().into(),
            digest,
            outcome: ReportOutcome::ReauthFailed,
            resolved_path: None,
            duration_s: None,
            risk: None,
            detail: Some("approval failed on the desktop: x; try again".into()),
            trigger: None,
        })
        .unwrap();
    assert_eq!(note.status, forge_engine::grants::GrantStatus::Requested);
    assert!(note.detail.unwrap().contains("try again"));
    // Still decidable afterwards, and a note on a decided request is refused.
    report(&fx.store, g.id(), ReportOutcome::Approved).unwrap();
    assert!(report(&fx.store, g.id(), ReportOutcome::ReauthFailed).is_err());
}

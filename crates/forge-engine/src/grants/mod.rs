//! Access grants, Forge's side (docs/design/access-grants.md): the store and lifecycle of requests for temporary
//! file/folder access.
//!
//! Forge only **records** and **asks**: the decisive approval happens in the desktop grant helper, which pulls pending
//! requests over a MAC'd channel (forge-server) and reports what it did. Nothing here can make access appear; the
//! store is a convenience view and the input of the UI, the MCP tools and the events.
//!
//! The store is event-sourced: `<data>/grants/grants.jsonl` holds one [`Record`] per change, and the current state is
//! the fold of that log (so the log is Forge's audit, design section 8). A store module: it imports only `types` and
//! `util`; the engine wires it to runs, projects, events and delivery (`engine/grants.rs`).

use chrono::{DateTime, Duration, Utc};
use forge_grants::policy::{classify, Reference, TargetFacts};
use forge_grants::{
    Access, GrantRequest, GrantScope, Limits, Mode, Requester, RequesterKind, Risk, WinPath,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::watch;

/// Where a grant is in its lifecycle (design 7.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantStatus {
    /// Waiting for the user's decision in the helper.
    Requested,
    /// Refused without asking (forbidden path, rate limit, deny list, paused).
    AutoDenied,
    /// Taken back before a decision (by the agent, or its execution ended).
    Withdrawn,
    /// Nobody decided before `pending_until`.
    Unanswered,
    Denied,
    /// The user approved in the helper; the ACL is being applied.
    Approved,
    /// The access is in place.
    Applied,
    /// Approved but could not be applied.
    Failed,
    /// The access was removed.
    Revoked,
    /// Revoked write grant: what Forge created was handed back to the user.
    Cleaned,
    /// Revoked write grant: some objects need an admin to clean (design 7.5).
    CleanupIncomplete,
}

impl GrantStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            GrantStatus::Requested => "requested",
            GrantStatus::AutoDenied => "auto_denied",
            GrantStatus::Withdrawn => "withdrawn",
            GrantStatus::Unanswered => "unanswered",
            GrantStatus::Denied => "denied",
            GrantStatus::Approved => "approved",
            GrantStatus::Applied => "applied",
            GrantStatus::Failed => "failed",
            GrantStatus::Revoked => "revoked",
            GrantStatus::Cleaned => "cleaned",
            GrantStatus::CleanupIncomplete => "cleanup_incomplete",
        }
    }

    /// Approved or applied: the access exists (or is being put in place).
    pub fn is_active(self) -> bool {
        matches!(self, GrantStatus::Approved | GrantStatus::Applied)
    }

    /// Ended without access ever being given.
    pub fn is_refused(self) -> bool {
        matches!(
            self,
            GrantStatus::AutoDenied
                | GrantStatus::Withdrawn
                | GrantStatus::Unanswered
                | GrantStatus::Denied
                | GrantStatus::Failed
        )
    }
}

/// A request and what happened to it (the fold of its records).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Grant {
    #[serde(flatten)]
    pub request: GrantRequest,
    pub status: GrantStatus,
    /// The requester blocks on the decision (`wait=true`).
    pub wait: bool,
    /// The rules that set Forge's risk estimate.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub risk_reasons: Vec<String>,
    /// Why it was refused or failed, or what the helper reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Who decided: `helper` (the desktop dialog) or the user who denied in the Forge UI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<DateTime<Utc>>,
    /// The duration the user chose in the helper.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<u32>,
    /// The helper's (authoritative) risk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_risk: Option<Risk>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_at: Option<DateTime<Utc>>,
    /// When the access ends at the latest (applied + duration, capped for scope Run).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    /// Forge asked the helper to remove the access, with the trigger (`expired`, `run_ended`, `forge_restart`,
    /// `user`, `released`, `project_archived`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoke_requested: Option<String>,
    /// The trigger the helper reported when it removed the access.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
    /// After revocation Forge could still open the path through other permissions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub still_accessible: bool,
}

impl Grant {
    pub fn id(&self) -> &str {
        &self.request.id
    }

    pub fn mode(&self) -> Mode {
        self.request.access.mode()
    }

    pub fn path(&self) -> &str {
        self.request.access.path()
    }

    /// The path to show: the helper's canonical path if it reported one.
    pub fn shown_path(&self) -> &str {
        self.request.resolved_path.as_deref().unwrap_or(self.path())
    }

    /// The project of the requester.
    pub fn project(&self) -> Option<&str> {
        self.request.requester.project.as_deref()
    }

    /// The effective risk: the helper's when known, else Forge's estimate.
    pub fn risk(&self) -> Risk {
        self.helper_risk.unwrap_or(self.request.risk)
    }

    /// A blocking requester stops waiting: decided, refused, or failed.
    pub fn is_settled(&self) -> bool {
        self.status != GrantStatus::Requested && self.status != GrantStatus::Approved
    }
}

/// One change, as stored in `grants.jsonl` (design 8). `id` is absent for store-wide records (deny list cleared).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(flatten)]
    pub change: Change,
}

/// What changed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Change {
    Requested {
        request: GrantRequest,
        wait: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        risk_reasons: Vec<String>,
    },
    AutoDenied {
        reason: String,
    },
    Withdrawn {
        reason: String,
    },
    Unanswered,
    Denied {
        by: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolved_path: Option<String>,
    },
    Approved {
        duration_s: u32,
        digest: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolved_path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        risk: Option<Risk>,
    },
    Applied {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    Failed {
        detail: String,
    },
    /// The desktop approval failed at the re-authentication; the request stays pending.
    ReauthFailed {
        detail: String,
    },
    RevokeRequested {
        trigger: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    Revoked {
        trigger: String,
    },
    Cleaned {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    CleanupIncomplete {
        detail: String,
    },
    StillAccessible,
    DenylistCleared {
        by: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
    },
}

impl Change {
    /// The record's name in the audit (`requested`, `auto_denied`, …).
    pub fn name(&self) -> &'static str {
        match self {
            Change::Requested { .. } => "requested",
            Change::AutoDenied { .. } => "auto_denied",
            Change::Withdrawn { .. } => "withdrawn",
            Change::Unanswered => "unanswered",
            Change::Denied { .. } => "denied",
            Change::Approved { .. } => "approved",
            Change::Applied { .. } => "applied",
            Change::Failed { .. } => "failed",
            Change::ReauthFailed { .. } => "reauth_failed",
            Change::RevokeRequested { .. } => "revoke_requested",
            Change::Revoked { .. } => "revoked",
            Change::Cleaned { .. } => "cleaned",
            Change::CleanupIncomplete { .. } => "cleanup_incomplete",
            Change::StillAccessible => "still_accessible",
            Change::DenylistCleared { .. } => "denylist_cleared",
        }
    }
}

/// Forge-side limits (design 6.5); the helper has its own.
#[derive(Debug, Clone)]
pub struct GrantsConfig {
    pub limits: Limits,
    /// The reference folders of Forge's lexical estimate.
    pub reference: Reference,
    /// Pending requests per requester (an execution, a Prime, the overseer, a user).
    pub max_pending_per_requester: usize,
    /// Requests per project and hour.
    pub max_per_project_hour: usize,
    /// Pending requests Forge-wide.
    pub max_pending_total: usize,
    /// Denials of the same path in a project within 24 h that put it on the auto-deny list.
    pub denials_for_denylist: usize,
}

impl GrantsConfig {
    pub fn new(reference: Reference) -> GrantsConfig {
        GrantsConfig {
            limits: Limits::default(),
            reference,
            max_pending_per_requester: 3,
            max_per_project_hour: 10,
            max_pending_total: 20,
            denials_for_denylist: 2,
        }
    }
}

/// Forge's reference folders from the environment of the forge account (design 6.2, stage 1): the profiles folder,
/// the system folders, the Forge data and program folders and the forge account's own profile. Missing variables
/// fall back to the default Windows layout.
pub fn reference_from_env(data_dir: &Path) -> Reference {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let parse = |s: &str| WinPath::parse(s).ok();
    let drive = env("SystemDrive").unwrap_or_else(|| "C:".into());
    let forge_profile = env("USERPROFILE").and_then(|p| parse(&p));
    let mut profiles_dirs: Vec<WinPath> = parse(&format!("{drive}\\Users")).into_iter().collect();
    if let Some(parent) = forge_profile.as_ref().and_then(WinPath::parent) {
        if !profiles_dirs.iter().any(|d| d.same(&parent)) && !parent.is_drive_root() {
            profiles_dirs.push(parent);
        }
    }
    let mut system_dirs = vec![];
    for (var, default) in [
        ("WINDIR", "Windows"),
        ("ProgramFiles", "Program Files"),
        ("ProgramFiles(x86)", "Program Files (x86)"),
        ("ProgramData", "ProgramData"),
    ] {
        if let Some(p) = env(var)
            .and_then(|v| parse(&v))
            .or_else(|| parse(&format!("{drive}\\{default}")))
        {
            if !system_dirs.iter().any(|d: &WinPath| d.same(&p)) {
                system_dirs.push(p);
            }
        }
    }
    let mut forge_dirs: Vec<WinPath> = vec![];
    let abs = std::path::absolute(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    forge_dirs.extend(parse(&abs.to_string_lossy()));
    if let Some(app) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
    {
        forge_dirs.extend(parse(&app.to_string_lossy()));
    }
    Reference {
        profiles_dirs,
        user: None,
        system_dirs,
        forge_dirs,
        forge_profile,
        appdata_allow: vec![],
    }
}

/// A request as the requester states it (the requester itself comes from the caller's token).
#[derive(Debug, Clone)]
pub struct NewRequest {
    pub requester: Requester,
    pub mode: Mode,
    pub path: String,
    pub reason: String,
    pub ttl_s: Option<u32>,
    pub scope: GrantScope,
    pub wait: bool,
}

/// The outcome of [`GrantStore::request`].
#[derive(Debug, Clone)]
pub enum Requested {
    /// A new pending request.
    Created(Grant),
    /// The same requester already waits for the same access: that request.
    Existing(Grant),
    /// Refused without asking (stored and audited).
    AutoDenied(Grant),
    /// The forge account can already open the path in that mode: nothing stored.
    AlreadyAccessible,
}

/// What the helper reports (`POST /api/grant-helper/report`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HelperReport {
    pub id: String,
    /// The digest of the request the helper displayed and acted on.
    pub digest: String,
    pub outcome: ReportOutcome,
    #[serde(default)]
    pub resolved_path: Option<String>,
    #[serde(default)]
    pub duration_s: Option<u32>,
    /// The helper's classification.
    #[serde(default)]
    pub risk: Option<Risk>,
    /// Plain-text detail (failure reason, cleanup summary); capped and sanitised.
    #[serde(default)]
    pub detail: Option<String>,
    /// For `revoked`: the trigger (`expired`, `user`, `helper_exit`, …).
    #[serde(default)]
    pub trigger: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportOutcome {
    /// The user approved; the helper applies the ACL only after Forge accepted this report.
    Approved,
    Applied,
    Denied,
    Failed,
    /// The user approved but the re-authentication failed: only a note, the request stays pending.
    ReauthFailed,
    Revoked,
    Cleaned,
    CleanupIncomplete,
}

/// What the helper polls (`GET /api/grant-helper/pending`).
#[derive(Debug, Clone, Serialize)]
pub struct HelperPending {
    /// Requests waiting for a decision, oldest first.
    pub pending: Vec<GrantRequest>,
    /// Active grants Forge asks the helper to remove.
    pub revoke: Vec<RevokeItem>,
    /// Active grants as Forge knows them (the helper's store wins).
    pub active: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RevokeItem {
    pub id: String,
    pub trigger: String,
}

/// A path on the auto-deny list (denied twice in 24 h for a project).
#[derive(Debug, Clone, Serialize)]
pub struct DenyEntry {
    pub project: Option<String>,
    pub path: String,
    pub until: DateTime<Utc>,
}

/// Errors of the store's operations.
#[derive(Debug, Clone, PartialEq)]
pub enum GrantError {
    NotFound(String),
    Invalid(String),
    /// The operation does not fit the grant's state (e.g. approving a withdrawn request).
    Conflict(String),
}

impl std::fmt::Display for GrantError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GrantError::NotFound(m) | GrantError::Invalid(m) | GrantError::Conflict(m) => {
                f.write_str(m)
            }
        }
    }
}

impl std::error::Error for GrantError {}

/// Called after every change with the grant as it is now (`None` for store-wide records) and the record.
pub type Observer = Arc<dyn Fn(Option<&Grant>, &Record) + Send + Sync>;
/// Can the forge account already open `path` in `mode`?
pub type Probe = Arc<dyn Fn(&str, Mode) -> bool + Send + Sync>;
/// The clock (replaceable in tests).
pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

#[derive(Default)]
struct State {
    grants: BTreeMap<u64, Grant>,
    records: Vec<Record>,
    next: u64,
}

impl State {
    fn by_id(&self, id: &str) -> Option<&Grant> {
        self.grants.get(&number(id)?)
    }
}

fn number(id: &str) -> Option<u64> {
    id.strip_prefix('G')?.parse().ok()
}

/// The grants store.
pub struct GrantStore {
    file: PathBuf,
    state: Mutex<State>,
    /// Changes whose observers have not run yet.
    outbox: Mutex<Vec<(Option<Grant>, Record)>>,
    /// How many callers block on each pending grant ([`GrantStore::begin_wait`]).
    waiters: Mutex<std::collections::HashMap<String, usize>>,
    version: watch::Sender<u64>,
    observers: RwLock<Vec<Observer>>,
    config: RwLock<GrantsConfig>,
    probe: RwLock<Probe>,
    clock: RwLock<Clock>,
}

/// How long a blocking requester waits for `applied` after `approved` before it is told "being applied".
pub const APPLY_WAIT_S: i64 = 120;

impl GrantStore {
    /// Open (or create) `<data>/grants/grants.jsonl` and fold it.
    pub fn open(data_dir: &Path, config: GrantsConfig) -> Arc<GrantStore> {
        let file = data_dir.join("grants").join("grants.jsonl");
        let mut st = State::default();
        if let Ok(text) = std::fs::read_to_string(&file) {
            for (n, line) in text.lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                match serde_json::from_str::<Record>(line) {
                    Ok(r) => {
                        apply(&mut st, &r);
                        st.records.push(r);
                    }
                    Err(e) => tracing::warn!(
                        "{}:{}: skipped a malformed grant record: {e}",
                        file.display(),
                        n + 1
                    ),
                }
            }
        }
        Arc::new(GrantStore {
            file,
            state: Mutex::new(st),
            outbox: Mutex::new(vec![]),
            waiters: Mutex::new(Default::default()),
            version: watch::channel(0).0,
            observers: RwLock::new(vec![]),
            config: RwLock::new(config),
            probe: RwLock::new(Arc::new(default_probe)),
            clock: RwLock::new(Arc::new(Utc::now)),
        })
    }

    pub fn add_observer(&self, o: Observer) {
        self.observers.write().unwrap().push(o);
    }

    /// Replace the "already accessible" probe (tests).
    pub fn set_probe(&self, p: Probe) {
        *self.probe.write().unwrap() = p;
    }

    /// Replace the clock (tests).
    pub fn set_clock(&self, c: Clock) {
        *self.clock.write().unwrap() = c;
    }

    pub fn config(&self) -> GrantsConfig {
        self.config.read().unwrap().clone()
    }

    pub fn set_config(&self, c: GrantsConfig) {
        *self.config.write().unwrap() = c;
    }

    pub fn now(&self) -> DateTime<Utc> {
        (self.clock.read().unwrap())()
    }

    /// A receiver that changes after every change of the store.
    /// A caller starts blocking on `id`.
    pub fn begin_wait(&self, id: &str) {
        *self
            .waiters
            .lock()
            .unwrap()
            .entry(id.to_string())
            .or_default() += 1;
    }

    /// A caller stops blocking on `id`; how many still wait.
    pub fn end_wait(&self, id: &str) -> usize {
        let mut w = self.waiters.lock().unwrap();
        let left = w.get(id).copied().unwrap_or(1).saturating_sub(1);
        if left == 0 {
            w.remove(id);
        } else {
            w.insert(id.to_string(), left);
        }
        left
    }

    /// How many callers block on `id` now.
    pub fn waiters(&self, id: &str) -> usize {
        self.waiters.lock().unwrap().get(id).copied().unwrap_or(0)
    }

    /// Does any caller still block on a grant requested by this execution?
    pub fn has_waiters_for_exec(&self, run_id: &str, exec_id: &str) -> bool {
        let ids: Vec<String> = self.waiters.lock().unwrap().keys().cloned().collect();
        ids.iter().filter_map(|id| self.get(id)).any(|g| {
            g.request.requester.run_id.as_deref() == Some(run_id)
                && g.request.requester.exec_id.as_deref() == Some(exec_id)
        })
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.version.subscribe()
    }

    pub fn get(&self, id: &str) -> Option<Grant> {
        self.state.lock().unwrap().by_id(id).cloned()
    }

    /// Every grant, newest first.
    pub fn list(&self) -> Vec<Grant> {
        self.state
            .lock()
            .unwrap()
            .grants
            .values()
            .rev()
            .cloned()
            .collect()
    }

    /// The records, oldest first.
    pub fn records(&self) -> Vec<Record> {
        self.state.lock().unwrap().records.clone()
    }

    /// Append records under the state lock, then notify.
    fn commit(&self, st: &mut State, recs: Vec<Record>) {
        if recs.is_empty() {
            return;
        }
        if let Err(e) = append_lines(&self.file, &recs) {
            tracing::error!("writing {}: {e}", self.file.display());
        }
        let mut changed = vec![];
        for r in recs {
            apply(st, &r);
            let g = r.id.as_deref().and_then(|id| st.by_id(id)).cloned();
            st.records.push(r.clone());
            changed.push((g, r));
        }
        self.outbox.lock().unwrap().extend(changed);
        self.version.send_modify(|v| *v += 1);
    }

    /// Lock the state; observers of the changes made under the lock run after it is released.
    fn lock(&self) -> StateGuard<'_> {
        StateGuard {
            store: self,
            guard: Some(self.state.lock().unwrap()),
        }
    }

    /// Call the observers for the changes committed so far (outside the state lock).
    fn flush(&self) {
        let changed: Vec<(Option<Grant>, Record)> =
            std::mem::take(&mut *self.outbox.lock().unwrap());
        if changed.is_empty() {
            return;
        }
        let observers = self.observers.read().unwrap().clone();
        for (g, r) in &changed {
            for o in &observers {
                o(g.as_ref(), r);
            }
        }
    }

    fn rec(&self, id: Option<&str>, change: Change) -> Record {
        Record {
            at: self.now(),
            id: id.map(String::from),
            change,
        }
    }

    /// Forge's lexical estimate for a path and mode.
    pub fn estimate(&self, path: &WinPath, mode: Mode) -> forge_grants::Classification {
        classify(
            path,
            mode,
            &self.config.read().unwrap().reference,
            &TargetFacts::default(),
        )
    }

    /// Create a request (design 6.5 order: validate, dedupe, limits, deny list, policy, probe).
    pub fn request(&self, n: NewRequest) -> Result<Requested, GrantError> {
        let cfg = self.config();
        if !n.scope.allowed_for(n.requester.kind) {
            return Err(GrantError::Invalid(
                "\"this run only\" (scope `run`) is only for pipeline agents and worker turns; ask for a duration".into(),
            ));
        }
        let reason = forge_grants::text::reason(&n.reason);
        if reason.is_empty() {
            return Err(GrantError::Invalid(
                "give a short reason the user can check".into(),
            ));
        }
        let requested_path = n.path.trim().to_string();
        let now = self.now();
        let mut st = self.lock();
        let parsed = WinPath::parse(&requested_path);
        let shown = parsed.as_ref().map(|p| p.to_string()).unwrap_or_else(|_| {
            forge_grants::text::one_line(&requested_path, forge_grants::text::PATH_MAX)
        });
        let key = requester_key(&n.requester);

        // Dedupe: the same requester asking for the same access while one is pending.
        if let Some(g) = st.grants.values().find(|g| {
            g.status == GrantStatus::Requested
                && requester_key(&g.request.requester) == key
                && g.mode() == n.mode
                && same_path(g.path(), &shown)
        }) {
            return Ok(Requested::Existing(g.clone()));
        }

        let classification = parsed
            .as_ref()
            .ok()
            .map(|p| classify(p, n.mode, &cfg.reference, &TargetFacts::default()));
        let risk = classification
            .as_ref()
            .map(|c| c.risk)
            .unwrap_or(Risk::Forbidden);
        let ttl_s = cfg
            .limits
            .clamp_ttl(n.ttl_s, risk.min(Risk::Dangerous), n.scope);
        let id_num = st.next.max(1);
        let id = format!("G{id_num}");
        let mut request = GrantRequest {
            id: id.clone(),
            created_at: now,
            requester: sanitize_requester(n.requester),
            access: Access::new(n.mode, shown.clone()),
            reason,
            ttl_s,
            scope: n.scope,
            risk,
            pending_until: now + Duration::seconds(cfg.limits.pending_s as i64),
            resolved_path: None,
        };

        let auto_deny = |st: &mut State, why: String| -> Result<Requested, GrantError> {
            let recs = vec![
                Record {
                    at: now,
                    id: Some(id.clone()),
                    change: Change::Requested {
                        request: request.clone(),
                        wait: n.wait,
                        risk_reasons: classification
                            .as_ref()
                            .map(|c| c.reasons.clone())
                            .unwrap_or_default(),
                    },
                },
                Record {
                    at: now,
                    id: Some(id.clone()),
                    change: Change::AutoDenied { reason: why },
                },
            ];
            self.commit(st, recs);
            Ok(Requested::AutoDenied(
                st.by_id(&id).cloned().expect("just stored"),
            ))
        };

        // Limits.
        let pending_total = st
            .grants
            .values()
            .filter(|g| g.status == GrantStatus::Requested)
            .count();
        let pending_mine = st
            .grants
            .values()
            .filter(|g| {
                g.status == GrantStatus::Requested && requester_key(&g.request.requester) == key
            })
            .count();
        if pending_mine >= cfg.max_pending_per_requester {
            return auto_deny(
                &mut st,
                format!(
                    "rate limit: you already have {} requests waiting",
                    cfg.max_pending_per_requester
                ),
            );
        }
        if pending_total >= cfg.max_pending_total {
            return auto_deny(
                &mut st,
                "rate limit: too many requests are waiting for the user".into(),
            );
        }
        if let Some(project) = request.requester.project.as_deref() {
            let hour_ago = now - Duration::hours(1);
            let recent = st
                .grants
                .values()
                .filter(|g| {
                    g.project() == Some(project)
                        && g.request.created_at > hour_ago
                        && !g
                            .detail
                            .as_deref()
                            .is_some_and(|d| d.starts_with("rate limit"))
                })
                .count();
            if recent >= cfg.max_per_project_hour {
                return auto_deny(
                    &mut st,
                    format!(
                        "rate limit: {} requests in this project in the last hour",
                        cfg.max_per_project_hour
                    ),
                );
            }
        }
        // Lexical refusal.
        let path = match parsed {
            Ok(p) => p,
            Err(e) => return auto_deny(&mut st, format!("refused: {e}")),
        };
        if risk == Risk::Forbidden {
            let why = classification
                .as_ref()
                .map(|c| c.reason().to_string())
                .unwrap_or_default();
            return auto_deny(&mut st, format!("refused: {why}"));
        }
        // Deny list.
        if let Some(until) = denied_until(
            &st,
            request.requester.project.as_deref(),
            &path.to_string(),
            now,
            cfg.denials_for_denylist,
        ) {
            return auto_deny(
                &mut st,
                format!(
                    "the user denied this path twice; requests for it are refused until {}",
                    until.format("%Y-%m-%d %H:%M UTC")
                ),
            );
        }
        // Already accessible: nothing to ask. The probe opens the path as the forge account, outside the lock.
        drop(st);
        let probe = self.probe.read().unwrap().clone();
        if probe(&path.to_string(), n.mode) {
            return Ok(Requested::AlreadyAccessible);
        }
        let mut st = self.lock();
        // Another request may have taken the id while the lock was released.
        let id = format!("G{}", st.next.max(id_num));
        request.id = id.clone();
        let rec = Record {
            at: now,
            id: Some(id.clone()),
            change: Change::Requested {
                request,
                wait: n.wait,
                risk_reasons: classification.map(|c| c.reasons).unwrap_or_default(),
            },
        };
        self.commit(&mut st, vec![rec]);
        Ok(Requested::Created(
            st.by_id(&id).cloned().expect("just stored"),
        ))
    }

    fn change_if(
        &self,
        id: &str,
        ok: impl FnOnce(&Grant) -> Result<Vec<Change>, GrantError>,
    ) -> Result<Grant, GrantError> {
        let mut st = self.lock();
        let g = st
            .by_id(id)
            .cloned()
            .ok_or_else(|| GrantError::NotFound(format!("grant `{id}` not found")))?;
        let changes = ok(&g)?;
        let recs = changes.into_iter().map(|c| self.rec(Some(id), c)).collect();
        self.commit(&mut st, recs);
        Ok(st.by_id(id).cloned().expect("exists"))
    }

    /// Deny a pending request from the Forge UI.
    pub fn deny(&self, id: &str, by: &str) -> Result<Grant, GrantError> {
        self.change_if(id, |g| {
            if g.status != GrantStatus::Requested {
                return Err(GrantError::Conflict(format!(
                    "grant {id} is {}, not waiting for a decision",
                    g.status.as_str()
                )));
            }
            Ok(vec![Change::Denied {
                by: by.to_string(),
                detail: Some("denied in the Forge UI".into()),
                resolved_path: None,
            }])
        })
    }

    /// Withdraw a pending request (no-op error if it is no longer pending).
    pub fn withdraw(&self, id: &str, reason: &str) -> Result<Grant, GrantError> {
        self.change_if(id, |g| {
            if g.status != GrantStatus::Requested {
                return Err(GrantError::Conflict(format!(
                    "grant {id} is {}, not waiting for a decision",
                    g.status.as_str()
                )));
            }
            Ok(vec![Change::Withdrawn {
                reason: reason.to_string(),
            }])
        })
    }

    /// Ask the helper to remove an active grant. Always safe: removing access can't escalate.
    pub fn request_revoke(
        &self,
        id: &str,
        trigger: &str,
        by: Option<&str>,
    ) -> Result<Grant, GrantError> {
        self.change_if(id, |g| {
            if !g.status.is_active() {
                return Err(GrantError::Conflict(format!(
                    "grant {id} is {}, not active",
                    g.status.as_str()
                )));
            }
            if g.revoke_requested.is_some() {
                return Ok(vec![]);
            }
            Ok(vec![Change::RevokeRequested {
                trigger: trigger.to_string(),
                by: by.map(String::from),
            }])
        })
    }

    /// The requester gives a grant back: a pending request is withdrawn, an active grant revoked.
    pub fn release(&self, id: &str, requester: &Requester) -> Result<Grant, GrantError> {
        let g = self
            .get(id)
            .ok_or_else(|| GrantError::NotFound(format!("grant `{id}` not found")))?;
        if requester_key(&g.request.requester) != requester_key(requester) {
            return Err(GrantError::Invalid(format!(
                "grant {id} was not requested by you"
            )));
        }
        match g.status {
            GrantStatus::Requested => self.withdraw(id, "released by the requester"),
            s if s.is_active() => self.request_revoke(id, "released", None),
            s => Err(GrantError::Conflict(format!(
                "grant {id} is {} already",
                s.as_str()
            ))),
        }
    }

    /// Pending requests that match, withdrawn; active ones that match, revoked (with `trigger`).
    fn end_matching(
        &self,
        pending: impl Fn(&Grant) -> bool,
        active: impl Fn(&Grant) -> bool,
        withdraw_reason: &str,
        trigger: &str,
    ) -> usize {
        let mut st = self.lock();
        let now = self.now();
        let mut recs = vec![];
        for g in st.grants.values() {
            if g.status == GrantStatus::Requested && pending(g) {
                recs.push(Record {
                    at: now,
                    id: Some(g.id().to_string()),
                    change: Change::Withdrawn {
                        reason: withdraw_reason.to_string(),
                    },
                });
            } else if g.status.is_active() && g.revoke_requested.is_none() && active(g) {
                recs.push(Record {
                    at: now,
                    id: Some(g.id().to_string()),
                    change: Change::RevokeRequested {
                        trigger: trigger.to_string(),
                        by: None,
                    },
                });
            }
        }
        let n = recs.len();
        self.commit(&mut st, recs);
        n
    }

    /// An execution ended: its pending requests are withdrawn, its run-scoped grants revoked (design 7.4).
    pub fn execution_ended(&self, run_id: &str, exec_id: &str) -> usize {
        let mine = |g: &Grant| {
            g.request.requester.run_id.as_deref() == Some(run_id)
                && g.request.requester.exec_id.as_deref() == Some(exec_id)
        };
        self.end_matching(
            mine,
            |g| mine(g) && g.request.scope == GrantScope::Run,
            "the requesting execution ended",
            "run_ended",
        )
    }

    /// A run ended: as [`GrantStore::execution_ended`] for each of its executions.
    pub fn run_ended(&self, run_id: &str) -> usize {
        let mine = |g: &Grant| g.request.requester.run_id.as_deref() == Some(run_id);
        self.end_matching(
            mine,
            |g| mine(g) && g.request.scope == GrantScope::Run,
            "the requesting run ended",
            "run_ended",
        )
    }

    /// A project was paused, archived or removed: all its grants end (`trigger`: `project_paused`, …).
    pub fn project_ended(&self, project: &str, trigger: &str) -> usize {
        let mine = |g: &Grant| g.project() == Some(project);
        self.end_matching(
            mine,
            mine,
            &format!("the project ended ({trigger})"),
            trigger,
        )
    }

    /// Forge started (decided choice 3): run-scoped grants are revoked, Timed grants keep their TTL; pending requests
    /// of executions (whose callers are gone) are withdrawn.
    pub fn reconcile_startup(&self) -> usize {
        self.end_matching(
            |g| g.request.requester.kind == RequesterKind::Exec,
            |g| g.request.scope == GrantScope::Run,
            "Forge restarted",
            "forge_restart",
        )
    }

    /// Time-driven changes: unanswered requests, expired grants (also enforced by the helper's own timers).
    pub fn tick(&self) -> usize {
        let mut st = self.lock();
        let now = self.now();
        let mut recs = vec![];
        for g in st.grants.values() {
            if g.status == GrantStatus::Requested && g.request.pending_until <= now {
                recs.push(Record {
                    at: now,
                    id: Some(g.id().to_string()),
                    change: Change::Unanswered,
                });
            } else if g.status.is_active()
                && g.revoke_requested.is_none()
                && g.expires_at.is_some_and(|t| t <= now)
            {
                recs.push(Record {
                    at: now,
                    id: Some(g.id().to_string()),
                    change: Change::RevokeRequested {
                        trigger: "expired".into(),
                        by: None,
                    },
                });
            }
        }
        let n = recs.len();
        self.commit(&mut st, recs);
        n
    }

    /// What the helper polls.
    pub fn helper_pending(&self) -> HelperPending {
        let st = self.state.lock().unwrap();
        let now = self.now();
        let mut out = HelperPending {
            pending: vec![],
            revoke: vec![],
            active: vec![],
        };
        for g in st.grants.values() {
            if g.status == GrantStatus::Requested && g.request.pending_until > now {
                out.pending.push(g.request.clone());
            } else if g.status.is_active() {
                out.active.push(g.id().to_string());
                if let Some(t) = &g.revoke_requested {
                    out.revoke.push(RevokeItem {
                        id: g.id().to_string(),
                        trigger: t.clone(),
                    });
                }
            }
        }
        out
    }

    /// Record what the helper did. The digest must match the stored request; transitions must fit the state. A
    /// refused `approved` report tells the helper not to apply anything.
    pub fn report(&self, r: &HelperReport) -> Result<Grant, GrantError> {
        let cfg = self.config();
        let now = self.now();
        let detail = r
            .detail
            .as_deref()
            .map(|d| forge_grants::text::one_line(d, 1000))
            .filter(|d| !d.is_empty());
        let resolved = match r.resolved_path.as_deref() {
            None => None,
            Some(p) => Some(
                WinPath::parse(p)
                    .map_err(|e| GrantError::Invalid(format!("resolved_path: {e}")))?
                    .to_string(),
            ),
        };
        self.change_if(&r.id, |g| {
            if g.request.digest() != r.digest {
                return Err(GrantError::Invalid(format!(
                    "digest mismatch for grant {}",
                    r.id
                )));
            }
            let state = g.status;
            let conflict = || {
                GrantError::Conflict(format!(
                    "grant {} is {}; `{}` does not apply",
                    r.id,
                    state.as_str(),
                    serde_json::to_value(r.outcome)
                        .ok()
                        .and_then(|v| v.as_str().map(String::from))
                        .unwrap_or_default()
                ))
            };
            Ok(match r.outcome {
                ReportOutcome::Approved => {
                    if state != GrantStatus::Requested || g.request.pending_until <= now {
                        return Err(conflict());
                    }
                    let risk = r.risk.unwrap_or(g.request.risk);
                    if risk == Risk::Forbidden {
                        return Err(GrantError::Invalid(
                            "a Forbidden target can't be approved".into(),
                        ));
                    }
                    // Defence in depth: the path the helper says it resolved goes through the same shared policy.
                    // An AppData exception passes (only the helper knows its allow-list); a refused path doesn't.
                    if let Some(rp) = resolved.as_deref().and_then(|p| WinPath::parse(p).ok()) {
                        let c = classify(
                            &rp,
                            g.request.access.mode(),
                            &cfg.reference,
                            &TargetFacts::default(),
                        );
                        if c.risk == Risk::Forbidden {
                            return Err(GrantError::Invalid(format!(
                                "the resolved path is never grantable: {}",
                                c.reason()
                            )));
                        }
                    }
                    let max = cfg.limits.max_for(
                        risk.max(g.request.risk.min(Risk::Dangerous)),
                        g.request.scope,
                    );
                    let duration_s = r.duration_s.unwrap_or(g.request.ttl_s);
                    if duration_s == 0 || duration_s > max {
                        return Err(GrantError::Invalid(format!(
                            "duration {duration_s} s is outside 1..={max} s"
                        )));
                    }
                    vec![Change::Approved {
                        duration_s,
                        digest: r.digest.clone(),
                        resolved_path: resolved.clone(),
                        risk: r.risk,
                    }]
                }
                ReportOutcome::Applied => {
                    if state != GrantStatus::Approved {
                        return Err(conflict());
                    }
                    vec![Change::Applied {
                        detail: detail.clone(),
                    }]
                }
                ReportOutcome::Denied => {
                    if state != GrantStatus::Requested {
                        return Err(conflict());
                    }
                    vec![Change::Denied {
                        by: "helper".into(),
                        detail: detail.clone(),
                        resolved_path: resolved.clone(),
                    }]
                }
                ReportOutcome::Failed => {
                    if !matches!(state, GrantStatus::Requested | GrantStatus::Approved) {
                        return Err(conflict());
                    }
                    vec![Change::Failed {
                        detail: detail
                            .clone()
                            .unwrap_or_else(|| "could not be applied".into()),
                    }]
                }
                ReportOutcome::ReauthFailed => {
                    if state != GrantStatus::Requested || g.request.pending_until <= now {
                        return Err(conflict());
                    }
                    vec![Change::ReauthFailed {
                        detail: detail
                            .clone()
                            .unwrap_or_else(|| "re-authentication failed".into()),
                    }]
                }
                ReportOutcome::Revoked => {
                    if !state.is_active() {
                        return Err(conflict());
                    }
                    let trigger = r
                        .trigger
                        .as_deref()
                        .map(forge_grants::text::label)
                        .filter(|t| !t.is_empty())
                        .or_else(|| g.revoke_requested.clone())
                        .unwrap_or_else(|| "helper".into());
                    vec![Change::Revoked { trigger }]
                }
                ReportOutcome::Cleaned => {
                    if !matches!(state, GrantStatus::Revoked | GrantStatus::CleanupIncomplete)
                        || g.mode() != Mode::Write
                    {
                        return Err(conflict());
                    }
                    vec![Change::Cleaned {
                        detail: detail.clone(),
                    }]
                }
                ReportOutcome::CleanupIncomplete => {
                    if !matches!(state, GrantStatus::Revoked | GrantStatus::CleanupIncomplete)
                        || g.mode() != Mode::Write
                    {
                        return Err(conflict());
                    }
                    vec![Change::CleanupIncomplete {
                        detail: detail
                            .clone()
                            .unwrap_or_else(|| "objects left for an administrator".into()),
                    }]
                }
            })
        })
    }

    /// After a revocation Forge could still open the path (through other permissions).
    pub fn mark_still_accessible(&self, id: &str) -> Result<Grant, GrantError> {
        self.change_if(id, |g| {
            Ok(if g.still_accessible {
                vec![]
            } else {
                vec![Change::StillAccessible]
            })
        })
    }

    /// The paths on the auto-deny list now.
    pub fn denylist(&self) -> Vec<DenyEntry> {
        let st = self.state.lock().unwrap();
        let now = self.now();
        let n = self.config.read().unwrap().denials_for_denylist;
        let mut seen: Vec<(Option<String>, String)> = vec![];
        let mut out = vec![];
        for g in st.grants.values() {
            if g.status != GrantStatus::Denied {
                continue;
            }
            let key = (g.project().map(String::from), g.path().to_lowercase());
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            if let Some(until) = denied_until(&st, g.project(), g.path(), now, n) {
                out.push(DenyEntry {
                    project: g.project().map(String::from),
                    path: g.path().to_string(),
                    until,
                });
            }
        }
        out
    }

    /// Clear the auto-deny list (of one project, or all).
    pub fn clear_denylist(&self, project: Option<&str>, by: &str) {
        let mut st = self.lock();
        let rec = self.rec(
            None,
            Change::DenylistCleared {
                by: by.to_string(),
                project: project.map(String::from),
            },
        );
        self.commit(&mut st, vec![rec]);
    }

    /// Wait until the grant is settled ([`Grant::is_settled`]): decided, refused, unanswered or failed. An approved
    /// grant waits for `applied` at most [`APPLY_WAIT_S`]. Returns `None` if the grant is unknown.
    pub async fn wait_settled(&self, id: &str) -> Option<Grant> {
        let mut rx = self.subscribe();
        loop {
            let g = self.get(id)?;
            if g.is_settled() {
                return Some(g);
            }
            let now = self.now();
            let until = match g.status {
                GrantStatus::Approved => {
                    let since = g.decided_at.unwrap_or(now);
                    if now - since >= Duration::seconds(APPLY_WAIT_S) {
                        return Some(g);
                    }
                    since + Duration::seconds(APPLY_WAIT_S)
                }
                _ => g.request.pending_until,
            };
            let sleep =
                (until - now).to_std().unwrap_or_default() + std::time::Duration::from_millis(500);
            tokio::select! {
                r = rx.changed() => {
                    if r.is_err() {
                        return self.get(id);
                    }
                }
                _ = tokio::time::sleep(sleep) => {
                    self.tick();
                }
            }
        }
    }
}

/// Fold one record into the state.
fn apply(st: &mut State, r: &Record) {
    let Some(id) = r.id.as_deref() else { return };
    let Some(num) = number(id) else { return };
    if let Change::Requested {
        request,
        wait,
        risk_reasons,
    } = &r.change
    {
        st.next = st.next.max(num + 1);
        st.grants.insert(
            num,
            Grant {
                request: request.clone(),
                status: GrantStatus::Requested,
                wait: *wait,
                risk_reasons: risk_reasons.clone(),
                detail: None,
                decided_by: None,
                decided_at: None,
                duration_s: None,
                helper_risk: None,
                applied_at: None,
                expires_at: None,
                revoke_requested: None,
                revoked_by: None,
                ended_at: None,
                still_accessible: false,
            },
        );
        return;
    }
    let Some(g) = st.grants.get_mut(&num) else {
        return;
    };
    match &r.change {
        Change::Requested { .. } | Change::DenylistCleared { .. } => {}
        Change::AutoDenied { reason } => {
            g.status = GrantStatus::AutoDenied;
            g.detail = Some(reason.clone());
            g.decided_at = Some(r.at);
            g.ended_at = Some(r.at);
        }
        Change::Withdrawn { reason } => {
            g.status = GrantStatus::Withdrawn;
            g.detail = Some(reason.clone());
            g.ended_at = Some(r.at);
        }
        Change::Unanswered => {
            g.status = GrantStatus::Unanswered;
            g.detail = Some("not answered in time".into());
            g.ended_at = Some(r.at);
        }
        Change::Denied {
            by,
            detail,
            resolved_path,
        } => {
            g.status = GrantStatus::Denied;
            g.decided_by = Some(by.clone());
            g.decided_at = Some(r.at);
            g.detail = detail.clone();
            g.ended_at = Some(r.at);
            if resolved_path.is_some() {
                g.request.resolved_path = resolved_path.clone();
            }
        }
        Change::Approved {
            duration_s,
            resolved_path,
            risk,
            ..
        } => {
            g.status = GrantStatus::Approved;
            g.decided_by = Some("helper".into());
            g.decided_at = Some(r.at);
            g.duration_s = Some(*duration_s);
            g.helper_risk = *risk;
            if resolved_path.is_some() {
                g.request.resolved_path = resolved_path.clone();
            }
            // Until applied, the latest end counts from the decision.
            g.expires_at = Some(r.at + Duration::seconds(*duration_s as i64));
        }
        Change::Applied { detail } => {
            g.status = GrantStatus::Applied;
            g.applied_at = Some(r.at);
            if let Some(d) = g.duration_s {
                g.expires_at = Some(r.at + Duration::seconds(d as i64));
            }
            if detail.is_some() {
                g.detail = detail.clone();
            }
        }
        Change::Failed { detail } => {
            g.status = GrantStatus::Failed;
            g.detail = Some(detail.clone());
            g.ended_at = Some(r.at);
        }
        Change::ReauthFailed { detail } => g.detail = Some(detail.clone()),
        Change::RevokeRequested { trigger, .. } => {
            g.revoke_requested = Some(trigger.clone());
        }
        Change::Revoked { trigger } => {
            g.status = GrantStatus::Revoked;
            g.revoked_by = Some(trigger.clone());
            g.ended_at = Some(r.at);
        }
        Change::Cleaned { detail } => {
            g.status = GrantStatus::Cleaned;
            if detail.is_some() {
                g.detail = detail.clone();
            }
        }
        Change::CleanupIncomplete { detail } => {
            g.status = GrantStatus::CleanupIncomplete;
            g.detail = Some(detail.clone());
        }
        Change::StillAccessible => g.still_accessible = true,
    }
}

/// When the deny list stops refusing `path` for `project`, if it refuses it now: the user denied it `n` times within
/// 24 h (after the last clear), and the newest of those denials is less than 24 h old.
fn denied_until(
    st: &State,
    project: Option<&str>,
    path: &str,
    now: DateTime<Utc>,
    n: usize,
) -> Option<DateTime<Utc>> {
    let cleared = st
        .records
        .iter()
        .filter_map(|r| match &r.change {
            Change::DenylistCleared { project: p, .. }
                if p.is_none() || p.as_deref() == project =>
            {
                Some(r.at)
            }
            _ => None,
        })
        .max();
    let mut times: Vec<DateTime<Utc>> = st
        .grants
        .values()
        .filter(|g| {
            g.status == GrantStatus::Denied && g.project() == project && same_path(g.path(), path)
        })
        .filter_map(|g| g.decided_at)
        .filter(|t| cleared.is_none_or(|c| *t > c) && *t > now - Duration::hours(24))
        .collect();
    times.sort();
    if times.len() < n.max(1) {
        return None;
    }
    let last = *times.last()?;
    Some(last + Duration::hours(24))
}

fn same_path(a: &str, b: &str) -> bool {
    match (WinPath::parse(a), WinPath::parse(b)) {
        (Ok(a), Ok(b)) => a.same(&b),
        _ => a.eq_ignore_ascii_case(b),
    }
}

/// Who counts as "the same requester" for dedupe and limits.
fn requester_key(r: &Requester) -> String {
    match r.kind {
        RequesterKind::Prime => format!("prime/{}", r.project.as_deref().unwrap_or("")),
        RequesterKind::Overseer => "overseer".into(),
        RequesterKind::Exec => format!(
            "exec/{}/{}",
            r.run_id.as_deref().unwrap_or(""),
            r.exec_id.as_deref().unwrap_or("")
        ),
        RequesterKind::User => format!("user/{}", r.user.as_deref().unwrap_or("")),
    }
}

/// Labels are shown in dialogs: one line each, capped.
fn sanitize_requester(mut r: Requester) -> Requester {
    for f in [
        &mut r.project,
        &mut r.run_id,
        &mut r.exec_id,
        &mut r.node,
        &mut r.role,
        &mut r.worker,
        &mut r.user,
    ] {
        if let Some(v) = f.as_mut() {
            *v = forge_grants::text::label(v);
        }
    }
    r
}

fn append_lines(file: &Path, recs: &[Record]) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut buf = String::new();
    for r in recs {
        buf.push_str(&serde_json::to_string(r).map_err(std::io::Error::other)?);
        buf.push('\n');
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)?;
    f.write_all(buf.as_bytes())?;
    f.flush()
}

/// Can the forge account open `path` in `mode` now? Read: list a folder or open a file. Write: open a file for
/// writing (nothing is written), or create and delete a uniquely named empty file in a folder.
pub fn default_probe(path: &str, mode: Mode) -> bool {
    let p = Path::new(path);
    let Ok(meta) = std::fs::metadata(p) else {
        return false;
    };
    match (mode, meta.is_dir()) {
        (Mode::Read, true) => std::fs::read_dir(p).is_ok(),
        (Mode::Read, false) => std::fs::File::open(p).is_ok(),
        (Mode::Write, false) => std::fs::OpenOptions::new().write(true).open(p).is_ok(),
        (Mode::Write, true) => {
            let probe = p.join(format!(
                ".forge-access-probe-{:016x}",
                rand::random::<u64>()
            ));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&probe)
            {
                Ok(f) => {
                    drop(f);
                    let _ = std::fs::remove_file(&probe);
                    true
                }
                Err(_) => false,
            }
        }
    }
}

/// The result of a settled grant in plain words, for the requester (tool result or `[forge] access …` message).
pub fn outcome_text(g: &Grant) -> String {
    let id = g.id();
    let mode = g.mode().as_str();
    match g.status {
        GrantStatus::Applied => {
            let until = g.expires_at.map(|t| format!(" until {}", t.format("%Y-%m-%d %H:%M UTC"))).unwrap_or_default();
            let scope = if g.request.scope == GrantScope::Run {
                " It ends with this execution."
            } else {
                ""
            };
            format!(
                "Access granted: {mode} on {}{until} ({id}).{scope} Release it with release_access when you are done.",
                g.shown_path()
            )
        }
        GrantStatus::Approved => format!("Approved by the user ({id}); the access is still being applied. Check with access_status."),
        GrantStatus::Denied => format!("Denied by the user ({id})."),
        GrantStatus::Unanswered => format!("Not answered in time ({id})."),
        GrantStatus::AutoDenied => {
            let why = g.detail.as_deref().unwrap_or("refused");
            let why = why
                .strip_prefix("refused: ")
                .map(|w| format!("Refused: {w}"))
                .unwrap_or_else(|| format!("Refused: {why}"));
            format!("{why} ({id}).")
        }
        GrantStatus::Withdrawn => format!("Withdrawn ({id}): {}.", g.detail.as_deref().unwrap_or("withdrawn")),
        GrantStatus::Failed => format!(
            "Approved but it could not be applied ({id}): {}.",
            g.detail.as_deref().unwrap_or("unknown error")
        ),
        GrantStatus::Requested => format!("Request {id} is waiting for the user's decision on the desktop of the Forge host."),
        GrantStatus::Revoked | GrantStatus::Cleaned | GrantStatus::CleanupIncomplete => {
            format!("Access {id} has ended ({}).", g.revoked_by.as_deref().unwrap_or("revoked"))
        }
    }
}

/// A short status line (`access_status`).
pub fn status_text(g: &Grant) -> String {
    let mut s = format!(
        "{}: {} {} on {} — {}",
        g.id(),
        g.request.access.kind(),
        scope_word(g.request.scope),
        g.shown_path(),
        g.status.as_str()
    );
    if let Some(t) = g.expires_at.filter(|_| g.status.is_active()) {
        s.push_str(&format!(", until {}", t.format("%Y-%m-%d %H:%M UTC")));
    }
    if let Some(t) = &g.revoke_requested {
        s.push_str(&format!(", removal requested ({t})"));
    }
    if let Some(d) = &g.detail {
        s.push_str(&format!(". {d}"));
    }
    s
}

fn scope_word(scope: GrantScope) -> &'static str {
    match scope {
        GrantScope::Timed => "(timed)",
        GrantScope::Run => "(this run only)",
    }
}

/// The locked state; dropping it releases the lock and then runs the observers of what changed.
struct StateGuard<'a> {
    store: &'a GrantStore,
    guard: Option<std::sync::MutexGuard<'a, State>>,
}

impl std::ops::Deref for StateGuard<'_> {
    type Target = State;
    fn deref(&self) -> &State {
        self.guard.as_ref().expect("held")
    }
}

impl std::ops::DerefMut for StateGuard<'_> {
    fn deref_mut(&mut self) -> &mut State {
        self.guard.as_mut().expect("held")
    }
}

impl Drop for StateGuard<'_> {
    fn drop(&mut self) {
        drop(self.guard.take());
        self.store.flush();
    }
}

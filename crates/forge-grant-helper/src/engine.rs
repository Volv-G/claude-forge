//! The helper's state machine (design 7.1-7.4, 6.4, 6.5). Platform independent: everything it touches (ACLs, the
//! dialog, Forge, the clock, the audit) comes in through a trait, so the default tests run it against fakes.
//!
//! Threads in the real helper (`main.rs`): the poller calls [`Helper::poll_once`]; the ticker calls [`Helper::tick`]
//! every 30 s and on resume from sleep; the dialog worker calls [`Helper::dialog_step`] (the only caller that blocks on
//! the user), so an open dialog never delays an expiry or a poll.

use crate::appdata_allow::{AllowList, MemAllowList};
use crate::audit::Audit;
use crate::cleanup::{self, CleanupReport, CleanupUi};
use crate::clock::Clock;
use crate::config::Config;
use crate::dialog::{
    build_prompt, ActiveView, AppDataChoice, Decision, Notice, TrayStatus, Ui, UiCleanup,
};
use crate::inspect::{inspect_request, reference};
use crate::link::{ForgeLink, LinkError, Outcome, Pending, Report};
use crate::reauth::Reauth;
use crate::security::{Desired, Kind, SecError, Security};
use crate::store::{Cleanup, State, Store, StoredGrant};
use crate::tree::{self, ApplyOpts, PassReport};
use chrono::{DateTime, Duration, Utc};
use forge_grants::{GrantRequest, GrantScope, Mode, Reference, Risk, WinPath};
use serde_json::json;
use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex};

/// Without a verified poll for this long, run-scoped grants are removed (7.4).
pub const UNREACHABLE_S: i64 = 300;
/// A failing MAC check is reported as a pairing problem only when it has lasted this long (not during a restart).
pub const BAD_MAC_GRACE_S: i64 = 60;
/// ... and the helper starts the pairing-code flow itself after at least this many bad answers in a row.
pub const BAD_MAC_REPAIR_COUNT: u32 = 3;
/// After a pairing flow that ended without a key, the next one starts no sooner than this.
pub const REPAIR_RETRY_S: i64 = 600;
/// After a new key was stored, stale answers (from polls made with the old key) are ignored this long.
pub const REPAIR_SETTLE_S: i64 = 30;
/// How often the lockout watch scans a write target (6.4).
pub const LOCKOUT_SCAN_S: i64 = 60;
/// Targets above this many entries are scanned only at revoke (6.4).
pub const LOCKOUT_MAX_ENTRIES: u64 = 50_000;
/// The reference folders are re-read this often (6.2).
pub const REFERENCE_REFRESH_S: i64 = 3600;

pub struct Deps {
    pub cfg: Config,
    pub sec: Arc<dyn Security>,
    pub ui: Arc<dyn Ui>,
    pub link: Arc<dyn ForgeLink>,
    pub clock: Arc<dyn Clock>,
    pub audit: Arc<dyn Audit>,
    pub store: Store,
}

#[derive(Default)]
struct Runtime {
    refs: Option<(Reference, DateTime<Utc>)>,
    /// Allow-list problems already audited (once per entry and run).
    allow_noted: HashSet<String>,
    last_ok: Option<DateTime<Utc>>,
    outage_handled: bool,
    bad_mac_noted: bool,
    /// Since when every verified answer failed the MAC check (a restart answers without one for a while).
    bad_mac_since: Option<DateTime<Utc>>,
    /// Consecutive answers that failed the MAC check.
    bad_mac_count: u32,
    /// The pairing-code flow for a stale key is open (one at a time).
    repair_running: bool,
    /// After a flow that ended without a key (cancelled, expired): no new one before this.
    repair_next: Option<DateTime<Utc>>,
    stale_noted: bool,
    paused: bool,
    queue: VecDeque<GrantRequest>,
    /// Shown and deferred, or held back by the hourly cap: opened from the tray.
    later: Vec<GrantRequest>,
    seen: HashSet<String>,
    dialogs: VecDeque<DateTime<Utc>>,
    last_lockout_scan: Option<DateTime<Utc>>,
    notified: HashSet<String>,
    busy: HashSet<String>,
    connected: bool,
}

pub struct Helper {
    cfg: Config,
    sec: Arc<dyn Security>,
    ui: Arc<dyn Ui>,
    link: Arc<dyn ForgeLink>,
    clock: Arc<dyn Clock>,
    audit: Arc<dyn Audit>,
    store: Mutex<Store>,
    rt: Mutex<Runtime>,
    started_at: DateTime<Utc>,
    /// Serialises ACL changes (apply, remove).
    acl: Mutex<()>,
    /// One dialog at a time.
    dialog: Mutex<()>,
    wake: (Mutex<bool>, Condvar),
    /// Starts the pairing-code flow, given the reason for its dialog; must not block.
    repair: Mutex<Option<Arc<dyn Fn(String) + Send + Sync>>>,
    /// The AppData allow-list (read from disk for every classification).
    allow: Mutex<Arc<dyn AllowList>>,
}

/// What happened to a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Considered {
    Approved(String),
    Denied,
    AutoDenied(String),
    Later,
    /// The helper couldn't handle it (a failure was reported).
    Failed(String),
}

impl Helper {
    pub fn new(d: Deps) -> Helper {
        let now = d.clock.now();
        Helper {
            cfg: d.cfg,
            sec: d.sec,
            ui: d.ui,
            link: d.link,
            clock: d.clock,
            audit: d.audit,
            store: Mutex::new(d.store),
            rt: Mutex::new(Runtime::default()),
            started_at: now,
            acl: Mutex::new(()),
            dialog: Mutex::new(()),
            wake: (Mutex::new(false), Condvar::new()),
            repair: Mutex::new(None),
            allow: Mutex::new(Arc::new(MemAllowList::default())),
        }
    }

    /// Use this AppData allow-list (default: an empty one, so every AppData folder needs the exception step).
    pub fn set_allow_list(&self, l: Arc<dyn AllowList>) {
        *self.allow.lock().unwrap() = l;
    }

    /// The action for a key that Forge rejects (a `stale_key` answer, or persistent bad MACs): it marks the helper
    /// not paired and starts the code flow on its own thread, and must call [`Helper::repair_finished`] when done.
    pub fn set_repair_hook(&self, f: Arc<dyn Fn(String) + Send + Sync>) {
        *self.repair.lock().unwrap() = Some(f);
    }

    /// The code flow ended. With a new key the streak of rejections is over (the next poll uses the new key);
    /// without one, the next automatic flow waits [`REPAIR_RETRY_S`].
    pub fn repair_finished(&self, paired: bool) {
        let now = self.now();
        self.rt(|r| {
            r.repair_running = false;
            if paired {
                // A poll already in flight with the old key may still answer stale: ignore those for a while.
                r.repair_next = Some(now + Duration::seconds(REPAIR_SETTLE_S));
                r.bad_mac_since = None;
                r.bad_mac_count = 0;
                r.bad_mac_noted = false;
                r.stale_noted = false;
            } else {
                r.repair_next = Some(now + Duration::seconds(REPAIR_RETRY_S));
            }
        });
        self.publish_status();
    }

    /// Start the code flow now (once at a time).
    fn start_repair(&self, reason: &str, text: &str) {
        let Some(hook) = self.repair.lock().unwrap().clone() else {
            return;
        };
        let now = self.now();
        let go = self.rt(|r| {
            let go = !r.repair_running && r.repair_next.is_none_or(|t| now >= t);
            if go {
                r.repair_running = true;
            }
            go
        });
        if !go {
            return;
        }
        self.audit
            .record("auto_repair", json!({"reason": reason, "started": true}));
        hook(text.into());
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    // -- small helpers ---------------------------------------------------------------------------------------

    fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    fn with_store<R>(&self, f: impl FnOnce(&mut Store) -> R) -> R {
        let mut s = self.store.lock().unwrap();
        let r = f(&mut s);
        if let Err(e) = s.save() {
            self.audit.record("store_error", json!({"error": e}));
        }
        r
    }

    fn read_store<R>(&self, f: impl FnOnce(&Store) -> R) -> R {
        f(&self.store.lock().unwrap())
    }

    fn rt<R>(&self, f: impl FnOnce(&mut Runtime) -> R) -> R {
        f(&mut self.rt.lock().unwrap())
    }

    /// A snapshot of a stored grant.
    pub fn grant(&self, id: &str) -> Option<StoredGrant> {
        self.read_store(|s| s.get(id).cloned())
    }

    pub fn grants(&self) -> Vec<StoredGrant> {
        self.read_store(|s| s.data.grants.clone())
    }

    pub fn outbox_len(&self) -> usize {
        self.read_store(|s| s.data.outbox.len())
    }

    pub fn paused(&self) -> bool {
        self.rt(|r| r.paused)
    }

    /// The tray's "Pause requests" switch. While on, every new request is reported denied.
    pub fn set_paused(&self, on: bool) {
        self.rt(|r| r.paused = on);
        self.audit.record("pause", json!({"paused": on}));
        self.publish_status();
    }

    fn reference(&self) -> Result<Reference, String> {
        let now = self.now();
        if let Some((r, at)) = self.rt(|r| r.refs.clone()) {
            if (now - at).num_seconds() < REFERENCE_REFRESH_S {
                return Ok(r);
            }
        }
        let base = self.sec.reference_base().map_err(|e| e.to_string())?;
        let r = reference(&self.cfg, &base);
        self.rt(|rt| rt.refs = Some((r.clone(), now)));
        Ok(r)
    }

    /// The reference with the AppData allow-list read from disk right now (never cached: an `appdata-allow remove`
    /// counts from the next request on).
    fn reference_fresh(&self) -> Result<Reference, String> {
        let mut r = self.reference()?;
        let allow = self.allow.lock().unwrap().clone();
        let Some(user) = r.user.clone() else {
            return Ok(r);
        };
        match allow.load() {
            Ok(raw) => {
                let (ok, bad) = forge_grants::appdata::allow_list(&raw, &user);
                for (entry, why) in bad {
                    if self.rt(|rt| rt.allow_noted.insert(entry.clone())) {
                        self.audit.record(
                            "appdata_allow_invalid",
                            json!({"entry": entry, "reason": why}),
                        );
                    }
                }
                r.appdata_allow = ok;
            }
            Err(e) => {
                if self.rt(|rt| rt.allow_noted.insert("<load>".into())) {
                    self.audit
                        .record("appdata_allow_error", json!({"error": e}));
                }
            }
        }
        Ok(r)
    }

    // -- reporting to Forge ----------------------------------------------------------------------------------

    /// Send a report; a transient failure parks it in the outbox (sent again at the next poll), a refusal drops it.
    fn send(&self, r: Report) {
        match self.link.report(&r) {
            Ok(()) => {}
            Err(LinkError::Rejected { status, message }) => self.audit.record(
                "report_rejected",
                json!({"id": r.id, "outcome": r.outcome, "status": status, "message": message}),
            ),
            Err(e) => {
                self.audit.record(
                    "report_queued",
                    json!({"id": r.id, "outcome": r.outcome, "error": e.to_string()}),
                );
                self.with_store(|s| s.data.outbox.push(r));
            }
        }
    }

    /// Send the parked reports, oldest first, stopping at the first transient failure.
    pub fn flush_outbox(&self) {
        loop {
            let Some(next) = self.read_store(|s| s.data.outbox.first().cloned()) else {
                return;
            };
            match self.link.report(&next) {
                Ok(()) | Err(LinkError::Rejected { .. }) => {
                    self.with_store(|s| {
                        if !s.data.outbox.is_empty() {
                            s.data.outbox.remove(0);
                        }
                    });
                }
                Err(_) => return,
            }
        }
    }

    // -- the poll --------------------------------------------------------------------------------------------

    /// One poll of Forge. `true` when Forge answered with a verified, in-bounds response.
    pub fn poll_once(&self) -> bool {
        let result = self.link.pending();
        let now = self.now();
        match result {
            Err(e) => {
                let bad_mac = matches!(e, LinkError::BadMac(_));
                if matches!(e, LinkError::StaleKey(_)) {
                    // Forge says the key is not the one it holds: no grace period, the code flow starts now.
                    let first = self.rt(|r| {
                        r.connected = false;
                        !std::mem::replace(&mut r.stale_noted, true)
                    });
                    if first {
                        self.audit
                            .record("channel_unverified", json!({"error": e.to_string()}));
                    }
                    self.start_repair(
                        "stale_key",
                        "Forge no longer accepts this helper's pairing key (it was replaced in Forge).",
                    );
                    self.check_unreachable();
                    self.publish_status();
                    return false;
                }
                let (first, repair) = self.rt(|r| {
                    r.connected = false;
                    if !bad_mac {
                        // Unreachable says nothing about the pairing and doesn't break a streak of bad MACs
                        // (a restart alternates refused connections and unsigned error pages).
                        return (false, false);
                    }
                    let since = *r.bad_mac_since.get_or_insert(now);
                    r.bad_mac_count += 1;
                    let persistent = (now - since).num_seconds() >= BAD_MAC_GRACE_S;
                    let first = persistent && !r.bad_mac_noted;
                    if first {
                        r.bad_mac_noted = true;
                    }
                    let repair = persistent && r.bad_mac_count >= BAD_MAC_REPAIR_COUNT;
                    (first, repair)
                });
                if repair {
                    self.start_repair(
                        "bad_mac",
                        "Forge no longer accepts this helper's pairing key (it was replaced in Forge).",
                    );
                }
                if first {
                    self.audit
                        .record("channel_unverified", json!({"error": e.to_string()}));
                    self.ui.notify(&Notice {
                        text: "Can't verify Forge (pairing changed?). Pair the helper again from the tray."
                            .into(),
                        grant: None,
                    });
                }
                self.check_unreachable();
                self.publish_status();
                false
            }
            Ok(p) => {
                self.rt(|r| {
                    r.last_ok = Some(now);
                    r.outage_handled = false;
                    r.bad_mac_noted = false;
                    r.bad_mac_since = None;
                    r.bad_mac_count = 0;
                    r.stale_noted = false;
                    r.connected = true;
                });
                self.flush_outbox();
                self.handle_boot_id(&p);
                self.handle_revocations(&p);
                self.retry_decided();
                self.enqueue(p);
                self.publish_status();
                true
            }
        }
    }

    fn handle_boot_id(&self, p: &Pending) {
        let previous = self.read_store(|s| s.data.boot_id.clone());
        if previous.as_deref() == Some(p.boot_id.as_str()) {
            return;
        }
        self.with_store(|s| s.data.boot_id = Some(p.boot_id.clone()));
        if previous.is_some() {
            // Forge restarted: run-scoped grants belong to executions that no longer exist (7.4).
            self.audit.record("forge_restart_seen", json!({}));
            self.revoke_run_grants("forge_restart");
        }
    }

    fn handle_revocations(&self, p: &Pending) {
        for ask in &p.revoke {
            if self.read_store(|s| s.get(&ask.id).is_some_and(|g| g.holds_access())) {
                self.revoke(&ask.id, &ask.trigger);
            }
        }
    }

    /// Forge still lists these requests: keep the unseen ones, forget the ones Forge no longer lists.
    fn enqueue(&self, p: Pending) {
        let now = self.now();
        if p.dropped > 0 {
            self.audit
                .record("policy_refusal", json!({"unparsed_items": p.dropped}));
        }
        let listed: HashSet<String> = p.requests.iter().map(|r| r.id.clone()).collect();
        let paused = self.paused();
        let mut deny = vec![];
        self.rt(|rt| {
            rt.seen.retain(|id| listed.contains(id));
            rt.later.retain(|r| listed.contains(&r.id));
            rt.queue.retain(|r| listed.contains(&r.id));
        });
        for req in p.requests {
            let known = self.rt(|rt| rt.seen.contains(&req.id))
                || self.read_store(|s| s.get(&req.id).is_some());
            if known || req.pending_until <= now {
                continue;
            }
            self.rt(|rt| rt.seen.insert(req.id.clone()));
            if paused {
                deny.push(req);
            } else {
                self.rt(|rt| rt.queue.push_back(req));
            }
        }
        for req in deny {
            self.deny_auto(&req, "requests paused by the user", None);
        }
        self.notify_work();
    }

    // -- unreachable Forge -----------------------------------------------------------------------------------

    fn check_unreachable(&self) {
        let now = self.now();
        let fire = self.rt(|r| {
            let since = r.last_ok.unwrap_or(self.started_at);
            let down = (now - since).num_seconds() >= UNREACHABLE_S;
            let fire = down && !r.outage_handled;
            if fire {
                r.outage_handled = true;
            }
            fire
        });
        if fire {
            self.audit
                .record("forge_unreachable", json!({"after_s": UNREACHABLE_S}));
            self.revoke_run_grants("forge_unreachable");
        }
    }

    fn revoke_run_grants(&self, trigger: &str) {
        let ids: Vec<String> = self.read_store(|s| {
            s.active()
                .filter(|g| g.is_run())
                .map(|g| g.id.clone())
                .collect()
        });
        for id in ids {
            self.revoke(&id, trigger);
        }
    }

    // -- considering a request -------------------------------------------------------------------------------

    fn dialog_slot_free(&self) -> bool {
        let now = self.now();
        self.rt(|r| {
            while r
                .dialogs
                .front()
                .is_some_and(|t| (now - *t).num_seconds() >= 3600)
            {
                r.dialogs.pop_front();
            }
            (r.dialogs.len() as u32) < self.cfg.max_dialogs_per_hour
        })
    }

    /// Show the queued requests, one dialog at a time, at most `max_dialogs_per_hour` an hour; the rest wait in the
    /// tray. Returns how many dialogs were opened.
    pub fn process_queue(&self) -> usize {
        let Ok(_one) = self.dialog.try_lock() else {
            return 0;
        };
        let mut opened = 0;
        loop {
            let Some(req) = self.rt(|r| r.queue.pop_front()) else {
                break;
            };
            if req.pending_until <= self.now() {
                continue;
            }
            if self.paused() {
                self.deny_auto(&req, "requests paused by the user", None);
                continue;
            }
            if !self.dialog_slot_free() {
                self.rt(|r| {
                    r.later.push(req);
                    let rest: Vec<_> = r.queue.drain(..).collect();
                    r.later.extend(rest);
                });
                self.audit.record(
                    "dialog_cap",
                    json!({"max_per_hour": self.cfg.max_dialogs_per_hour}),
                );
                break;
            }
            opened += 1;
            self.consider(&req, false);
        }
        self.publish_status();
        opened
    }

    /// The user opens a waiting request from the tray (bypasses the hourly cap, never the one-dialog rule).
    pub fn open_waiting(&self) -> Option<Considered> {
        let Ok(_one) = self.dialog.try_lock() else {
            return None;
        };
        let req = self.rt(|r| {
            if r.later.is_empty() {
                None
            } else {
                Some(r.later.remove(0))
            }
        })?;
        let res = self.consider(&req, true);
        self.publish_status();
        Some(res)
    }

    pub fn waiting(&self) -> usize {
        self.rt(|r| r.later.len())
    }

    fn deny_auto(&self, req: &GrantRequest, reason: &str, resolved: Option<String>) -> Considered {
        let digest = req.digest();
        self.audit.record(
            "auto_denied",
            json!({"id": req.id, "digest": digest, "reason": reason, "path": req.access.path()}),
        );
        let mut r = Report::new(&req.id, &digest, Outcome::Denied).detail(reason);
        r.resolved_path = resolved;
        self.send(r);
        Considered::AutoDenied(reason.to_string())
    }

    /// Inspect a request and, if it passes the policy, ask the user.
    pub fn consider(&self, req: &GrantRequest, user_initiated: bool) -> Considered {
        let digest = req.digest();
        self.audit.record(
            "request_seen",
            json!({
                "id": req.id, "digest": digest, "path": req.access.path(), "mode": req.access.mode(),
                "requester": forge_grants::text::one_line(&req.requester.describe(), 300),
                "reason": forge_grants::text::reason(&req.reason), "scope": req.scope,
                "user_initiated": user_initiated,
            }),
        );
        if !req.scope.allowed_for(req.requester.kind) {
            return self.deny_auto(req, "this requester may only ask for timed grants", None);
        }
        let refs = match self.reference_fresh() {
            Ok(r) => r,
            Err(e) => {
                return self.fail_request(req, &format!("can't read the user's folders: {e}"))
            }
        };
        let insp = match inspect_request(self.sec.as_ref(), &refs, req) {
            Ok(i) => i,
            Err(e) => {
                self.audit
                    .record("policy_refusal", json!({"id": req.id, "reason": e}));
                return self.deny_auto(req, &e, None);
            }
        };
        let resolved = insp.canonical.to_string();
        if insp.risk() == Risk::Forbidden {
            self.audit.record(
                "policy_refusal",
                json!({"id": req.id, "path": resolved, "reason": insp.class.reason()}),
            );
            let why = insp.class.reason().to_string();
            return self.deny_auto(req, &why, Some(resolved));
        }
        let active = self.read_store(|s| s.active().count());
        if active >= self.cfg.limits.max_active {
            return self.deny_auto(
                req,
                &format!(
                    "{active} grants are already active (the limit is {})",
                    self.cfg.limits.max_active
                ),
                Some(resolved),
            );
        }
        // An old permanent ACE on the path would make a temporary grant meaningless (T24): refuse to manage it.
        let managed = self.read_store(|s| {
            s.data
                .grants
                .iter()
                .any(|g| g.state != State::Done && g.path.eq_ignore_ascii_case(&resolved))
        });
        if !managed {
            match self
                .sec
                .explicit_grantee_ace(&resolved, &self.cfg.grantee_sid)
            {
                Ok(true) => {
                    return self.fail_request(
                        req,
                        "Forge already has permanent access here: remove that first (forge-grant-helper legacy-scan)",
                    )
                }
                Ok(false) => {}
                Err(SecError::AccessDenied(_)) => {
                    let _ = self.deny_auto(
                        req,
                        "you don't have the right to change permissions on this folder",
                        Some(resolved.clone()),
                    );
                    self.ui.notify(&Notice {
                        text: format!(
                            "You can't change the permissions of {resolved}: the request was refused."
                        ),
                        grant: None,
                    });
                    return Considered::AutoDenied("no right to change permissions".into());
                }
                Err(e) => {
                    return self.fail_request(req, &format!("can't read the permissions: {e}"))
                }
            }
        }

        let prompt = build_prompt(req, &insp, &self.cfg.limits);
        self.rt(|r| r.dialogs.push_back(self.clock.now()));
        let decision = self.ui.decide(&prompt);
        match decision {
            Decision::Later => {
                self.audit.record(
                    "decision",
                    json!({"id": req.id, "digest": digest, "decision": "later"}),
                );
                self.rt(|r| r.later.push(req.clone()));
                Considered::Later
            }
            Decision::Deny => {
                let _ = self.audit.record_checked(
                    "decision",
                    json!({"id": req.id, "digest": digest, "decision": "deny", "path": resolved}),
                );
                let mut r =
                    Report::new(&req.id, &digest, Outcome::Denied).detail("denied by the user");
                r.resolved_path = Some(resolved);
                self.send(r);
                Considered::Denied
            }
            Decision::Approve {
                duration_s,
                run_only,
            } => {
                if run_only && !prompt.allow_run_only {
                    self.rt(|r| r.later.push(req.clone()));
                    return Considered::Later;
                }
                let scope = if run_only {
                    GrantScope::Run
                } else {
                    GrantScope::Timed
                };
                let appdata_choice = match self.appdata_steps(req, &prompt, &digest, &resolved) {
                    Ok(c) => c,
                    Err(()) => return Considered::Later,
                };
                let mut reauth = false;
                if prompt.needs_reauth {
                    let outcome = self.ui.reauth(&prompt);
                    self.audit.record(
                        "reauth",
                        json!({
                            "id": req.id,
                            "session": self.ui.session().name(),
                            "attempts": self.ui.take_reauth_trace(),
                        }),
                    );
                    match outcome {
                        Reauth::Verified(_) => reauth = true,
                        Reauth::Cancelled(m) => {
                            self.audit.record(
                                "decision",
                                json!({"id": req.id, "digest": digest, "decision": "reauth_cancelled", "method": m.name()}),
                            );
                            self.ui.notify(&Notice {
                                text: format!(
                                    "{}: verification cancelled; nothing was approved.",
                                    req.id
                                ),
                                grant: None,
                            });
                            self.rt(|r| r.later.push(req.clone()));
                            return Considered::Later;
                        }
                        Reauth::Failed(f) => {
                            let mut rec = f.audit();
                            rec["id"] = json!(req.id);
                            rec["digest"] = json!(digest);
                            rec["decision"] = json!("reauth_failed");
                            self.audit.record("decision", rec);
                            self.ui.notify(&Notice {
                                text: format!(
                                    "{}: {} Nothing was approved; the request is still waiting.",
                                    req.id,
                                    f.user_text()
                                ),
                                grant: None,
                            });
                            // Forge keeps the request pending and shows why on its card.
                            self.send(
                                Report::new(&req.id, &digest, Outcome::ReauthFailed)
                                    .detail(f.forge_note()),
                            );
                            self.rt(|r| r.later.push(req.clone()));
                            return Considered::Later;
                        }
                    }
                }
                let duration_s = self
                    .cfg
                    .limits
                    .clamp_ttl(Some(duration_s), insp.risk(), scope);
                let grant = StoredGrant {
                    id: req.id.clone(),
                    digest: digest.clone(),
                    request: req.clone(),
                    path: resolved.clone(),
                    root_id: insp.resolved.id.clone(),
                    mode: req.access.mode(),
                    scope,
                    risk: insp.risk(),
                    duration_s,
                    reauthenticated: reauth,
                    decided_at: self.now(),
                    appdata: prompt.appdata.is_some(),
                    applied_at: None,
                    expires_at: None,
                    state: State::Decided,
                    revoke_trigger: None,
                    cleanup: Cleanup::None,
                    ended_at: None,
                };
                // The decision goes to the audit before anything is applied.
                if let Err(e) = self.audit.record_checked(
                    "decision",
                    json!({
                        "id": req.id, "digest": digest, "decision": "approve", "path": resolved,
                        "requested_path": req.access.path(), "mode": req.access.mode(), "duration_s": duration_s,
                        "scope": scope, "risk": insp.risk(), "reauthenticated": reauth,
                        "appdata": prompt.appdata.is_some(), "appdata_choice": appdata_choice,
                    }),
                ) {
                    return self.fail_request(req, &format!("not applied: {e}"));
                }
                self.with_store(|s| s.put(grant));
                self.send_approved(&req.id);
                Considered::Approved(req.id.clone())
            }
        }
    }

    /// The extra AppData steps after "Approve": the exception step (not on the allow-list), then the write
    /// confirmation (every write). `Err` = cancelled: the request stays pending. `Ok` is the choice for the audit.
    fn appdata_steps(
        &self,
        req: &GrantRequest,
        prompt: &crate::dialog::Prompt,
        digest: &str,
        resolved: &str,
    ) -> Result<Option<&'static str>, ()> {
        let Some(a) = prompt.appdata else {
            return Ok(None);
        };
        let cancel = |why: &str| {
            self.audit.record(
                "decision",
                json!({"id": req.id, "digest": digest, "decision": "appdata_cancelled", "step": why}),
            );
            self.ui.notify(&Notice {
                text: format!("{}: cancelled; nothing was approved.", req.id),
                grant: None,
            });
            self.rt(|r| r.later.push(req.clone()));
        };
        let mut choice = "listed";
        if !a.allow_listed {
            match self.ui.confirm_appdata(prompt) {
                AppDataChoice::Cancel => {
                    cancel("exception");
                    return Err(());
                }
                AppDataChoice::Once => choice = "once",
                AppDataChoice::Remember => {
                    choice = "once";
                    if prompt.mode == Mode::Read && a.is_dir {
                        if let Ok(p) = WinPath::parse(resolved) {
                            let allow = self.allow.lock().unwrap().clone();
                            match allow.add(&p) {
                                Ok(()) => {
                                    choice = "remember";
                                    self.audit.record(
                                        "appdata_allow_add",
                                        json!({"path": resolved, "via": "dialog"}),
                                    );
                                }
                                Err(e) => self
                                    .audit
                                    .record("appdata_allow_error", json!({"error": e})),
                            }
                        }
                    }
                }
            }
        }
        if prompt.mode == Mode::Write && !self.ui.confirm_appdata_write(prompt) {
            cancel("write");
            return Err(());
        }
        Ok(Some(choice))
    }

    /// Classify an AppData grant's target again (apply time, start): the same object at the same canonical path,
    /// still not refused, with a freshly read allow-list.
    fn recheck_appdata(&self, g: &StoredGrant) -> Result<(), String> {
        let refs = self.reference_fresh()?;
        let insp = inspect_request(self.sec.as_ref(), &refs, &g.request)?;
        if insp.risk() == Risk::Forbidden {
            return Err(insp.class.reason().to_string());
        }
        let was = WinPath::parse(&g.path).map_err(|e| e.to_string())?;
        if !insp.canonical.same(&was) {
            return Err(format!("the path now resolves to {}", insp.canonical));
        }
        if insp.resolved.id != g.root_id {
            return Err("the folder was replaced".into());
        }
        Ok(())
    }

    fn fail_request(&self, req: &GrantRequest, why: &str) -> Considered {
        self.audit
            .record("request_failed", json!({"id": req.id, "reason": why}));
        self.send(Report::new(&req.id, &req.digest(), Outcome::Failed).detail(why));
        Considered::Failed(why.to_string())
    }

    // -- approved -> applied ---------------------------------------------------------------------------------

    /// Tell Forge about the decision; only after Forge accepted it is anything applied.
    fn send_approved(&self, id: &str) {
        let Some(g) = self.grant(id) else { return };
        if g.state != State::Decided {
            return;
        }
        let mut r = Report::new(&g.id, &g.digest, Outcome::Approved);
        r.resolved_path = Some(g.path.clone());
        r.duration_s = Some(g.duration_s);
        r.risk = Some(g.risk);
        match self.link.report(&r) {
            Ok(()) => {
                self.with_store(|s| {
                    if let Some(g) = s.get_mut(id) {
                        g.state = State::Approved;
                    }
                });
                self.apply_grant(id);
            }
            Err(LinkError::Rejected { status, message }) => {
                // Forge doesn't accept the decision (withdrawn, expired, digest mismatch): apply nothing.
                self.audit.record(
                    "decision_refused_by_forge",
                    json!({"id": id, "status": status, "message": message}),
                );
                self.end_grant(id);
            }
            Err(e) => self.audit.record(
                "approve_report_failed",
                json!({"id": id, "error": e.to_string()}),
            ),
        }
    }

    /// Decisions Forge hasn't confirmed yet are sent again (a crash or an outage between the click and the report).
    pub fn retry_decided(&self) {
        let ids: Vec<String> = self.read_store(|s| {
            s.data
                .grants
                .iter()
                .filter(|g| g.state == State::Decided)
                .map(|g| g.id.clone())
                .collect()
        });
        for id in ids {
            self.send_approved(&id);
        }
    }

    fn end_grant(&self, id: &str) {
        let now = self.now();
        self.with_store(|s| {
            if let Some(g) = s.get_mut(id) {
                g.state = State::Done;
                g.ended_at = Some(now);
            }
        });
    }

    fn try_begin(&self, id: &str) -> bool {
        self.rt(|r| r.busy.insert(id.to_string()))
    }

    fn end_busy(&self, id: &str) {
        self.rt(|r| r.busy.remove(id));
    }

    /// Apply an approved grant (also finishes one interrupted by a crash).
    fn apply_grant(&self, id: &str) {
        if !self.try_begin(id) {
            return;
        }
        self.apply_inner(id);
        self.end_busy(id);
        self.publish_status();
    }

    fn apply_inner(&self, id: &str) {
        let Some(g) = self.grant(id) else { return };
        if g.state != State::Approved {
            return;
        }
        if g.appdata {
            if let Err(e) = self.recheck_appdata(&g) {
                self.end_grant(id);
                let _ = self.reconcile_path(&g.path);
                self.audit.record(
                    "appdata_recheck_failed",
                    json!({"id": id, "path": g.path, "reason": e}),
                );
                self.send(
                    Report::new(id, &g.digest, Outcome::Failed)
                        .detail(format!("the AppData folder changed after approval: {e}")),
                );
                return;
            }
        }
        match self.reconcile_path(&g.path) {
            Ok(rep) => {
                let now = self.now();
                let exp = now + Duration::seconds(g.duration_s as i64);
                self.with_store(|s| {
                    if let Some(x) = s.get_mut(id) {
                        x.state = State::Applied;
                        x.applied_at = Some(now);
                        x.expires_at = Some(exp);
                        if x.mode == Mode::Write {
                            x.cleanup = Cleanup::Pending;
                        }
                    }
                });
                self.audit.record(
                    "applied",
                    json!({"id": id, "path": g.path, "mode": g.mode, "expires_at": exp, "result": rep.summary()}),
                );
                self.send(Report::new(id, &g.digest, Outcome::Applied).detail(rep.summary()));
            }
            Err(e) => {
                // Take back whatever was applied before the failure.
                self.end_grant(id);
                let _ = self.reconcile_path(&g.path);
                self.audit.record(
                    "apply_failed",
                    json!({"id": id, "path": g.path, "error": e.to_string()}),
                );
                self.send(
                    Report::new(id, &g.digest, Outcome::Failed)
                        .detail(format!("could not apply: {e}")),
                );
            }
        }
    }

    // -- desired state ---------------------------------------------------------------------------------------

    /// Make the grantee's ACEs on `path` (and what is inside) equal the union of the active grants on exactly that
    /// path, or nothing. Idempotent; the same call after every decision, revocation, expiry and at start (7.3).
    pub fn reconcile_path(&self, path: &str) -> Result<PassReport, SecError> {
        let _g = self.acl.lock().unwrap();
        let (write, root_id, any, appdata) = self.read_store(|s| {
            let mut write = false;
            let mut appdata = false;
            let mut any = false;
            let mut id = String::new();
            for g in s.active_on(path) {
                any = true;
                write |= g.mode == Mode::Write;
                appdata |= g.appdata;
                id = g.root_id.clone();
            }
            (write, id, any, appdata)
        });
        if any {
            tree::apply_with(
                self.sec.as_ref(),
                path,
                &root_id,
                &self.cfg.grantee_sid,
                Desired { write },
                ApplyOpts {
                    skip_hard_linked: appdata,
                },
            )
        } else {
            tree::remove(self.sec.as_ref(), path, &self.cfg.grantee_sid)
        }
    }

    /// At start: bring every managed path to its desired state; finish interrupted applications; drop what expired.
    pub fn start(&self) {
        self.audit.record(
            "helper_start",
            json!({
                "grantee": self.cfg.grantee_sid,
                "version": env!("CARGO_PKG_VERSION"),
                "session": self.ui.session().name(),
                "reauth_mode": format!("{:?}", self.cfg.reauth),
            }),
        );
        let now = self.now();
        self.with_store(|s| s.prune(now));
        // A crash between the decision and the application.
        let approved: Vec<String> = self.read_store(|s| {
            s.data
                .grants
                .iter()
                .filter(|g| g.state == State::Approved)
                .map(|g| g.id.clone())
                .collect()
        });
        for id in approved {
            self.apply_grant(&id);
        }
        // AppData grants are classified again before anything is re-applied.
        let appdata_grants: Vec<StoredGrant> = self.read_store(|s| {
            s.data
                .grants
                .iter()
                .filter(|g| g.appdata && g.state == State::Applied)
                .cloned()
                .collect()
        });
        for g in appdata_grants {
            if let Err(e) = self.recheck_appdata(&g) {
                self.audit.record(
                    "appdata_recheck_failed",
                    json!({"id": g.id, "path": g.path, "reason": e}),
                );
                self.revoke(&g.id, "appdata_recheck_failed");
            }
        }
        // Expired grants go first; live ones are re-applied below (repairs missing or extra ACEs).
        self.tick();
        let paths: Vec<String> = self.read_store(|s| {
            let mut v: Vec<String> = vec![];
            for g in &s.data.grants {
                let needs = g.holds_access()
                    || (g.state == State::Revoked && g.cleanup == Cleanup::Pending);
                if needs && !v.iter().any(|p| p.eq_ignore_ascii_case(&g.path)) {
                    v.push(g.path.clone());
                }
            }
            v
        });
        for p in paths {
            match self.reconcile_path(&p) {
                Ok(rep) => self
                    .audit
                    .record("reconcile", json!({"path": p, "result": rep.summary()})),
                Err(e) => self.audit.record(
                    "reconcile_failed",
                    json!({"path": p, "error": e.to_string()}),
                ),
            }
        }
        self.recheck_incomplete();
        self.publish_status();
        self.notify_work();
    }

    // -- revocation ------------------------------------------------------------------------------------------

    /// Revoke a grant: remove the ACEs, tell Forge, and queue the cleanup of a write grant. Safe to call twice.
    pub fn revoke(&self, id: &str, trigger: &str) -> bool {
        if !self.try_begin(id) {
            return false;
        }
        let done = self.revoke_inner(id, trigger);
        self.end_busy(id);
        self.publish_status();
        done
    }

    fn revoke_inner(&self, id: &str, trigger: &str) -> bool {
        let Some(g) = self.grant(id) else {
            return false;
        };
        if !g.holds_access() {
            return false;
        }
        // The first trigger wins; a retry after a failed removal keeps it.
        let trigger = g
            .revoke_trigger
            .clone()
            .unwrap_or_else(|| trigger.to_string());
        let was = g.state;
        // The grant stops counting before the reconcile, so the desired state no longer includes it.
        self.with_store(|s| {
            if let Some(x) = s.get_mut(id) {
                x.revoke_trigger = Some(trigger.clone());
                x.state = State::Revoked;
            }
        });
        match self.reconcile_path(&g.path) {
            Ok(rep) => {
                let now = self.now();
                let write = g.mode == Mode::Write;
                self.with_store(|s| {
                    if let Some(x) = s.get_mut(id) {
                        x.cleanup = if write {
                            Cleanup::Pending
                        } else {
                            Cleanup::None
                        };
                        if !write {
                            x.state = State::Done;
                            x.ended_at = Some(now);
                        }
                    }
                });
                self.audit.record(
                    "revoked",
                    json!({"id": id, "path": g.path, "trigger": trigger, "result": rep.summary()}),
                );
                let mut r = Report::new(id, &g.digest, Outcome::Revoked).trigger(&trigger);
                r.detail = Some(rep.summary());
                self.send(r);
                self.notify_work();
                true
            }
            Err(e) => {
                // The ACEs may still be there: the grant stays active (and is retried by the next tick).
                self.with_store(|s| {
                    if let Some(x) = s.get_mut(id) {
                        x.state = was;
                    }
                });
                self.audit.record(
                    "revoke_failed",
                    json!({"id": id, "path": g.path, "trigger": trigger, "error": e.to_string()}),
                );
                false
            }
        }
    }

    // -- cleanup (7.5) ---------------------------------------------------------------------------------------

    /// Run the pending cleanups. `interactive: false` (the helper is exiting) asks nothing and does nothing that
    /// needs a confirmation.
    pub fn run_cleanups(&self, interactive: bool) {
        let todo: Vec<StoredGrant> = self.read_store(|s| {
            s.data
                .grants
                .iter()
                .filter(|g| g.state == State::Revoked && g.cleanup == Cleanup::Pending)
                // While another write grant is active on the same path, forge is still creating objects.
                .filter(|g| !s.active_on(&g.path).any(|o| o.mode == Mode::Write))
                .cloned()
                .collect()
        });
        for g in todo {
            if !self.try_begin(&g.id) {
                continue;
            }
            let user = self.sec.user_sid();
            let adapter = UiCleanup(self.ui.as_ref());
            let ui: Option<&dyn CleanupUi> = if interactive { Some(&adapter) } else { None };
            let rep = cleanup::run(
                self.sec.as_ref(),
                &g.path,
                &self.cfg.grantee_sid,
                &user,
                &g.id,
                ui,
            );
            self.finish_cleanup(&g, &rep);
            self.end_busy(&g.id);
        }
        self.publish_status();
    }

    fn finish_cleanup(&self, g: &StoredGrant, rep: &CleanupReport) {
        if !rep.unconfirmed.is_empty() {
            // Nobody to ask (the helper is exiting): the cleanup stays pending and is resumed at the next start.
            self.audit.record(
                "cleanup_deferred",
                json!({"id": g.id, "path": g.path, "waiting_for_confirmation": rep.unconfirmed}),
            );
            return;
        }
        let now = self.now();
        let complete = rep.complete();
        self.with_store(|s| {
            if let Some(x) = s.get_mut(&g.id) {
                if complete {
                    x.cleanup = Cleanup::Finished;
                    x.state = State::Done;
                    x.ended_at = Some(now);
                } else {
                    x.cleanup = Cleanup::Incomplete {
                        folders: rep.incomplete.clone(),
                    };
                }
            }
        });
        self.audit.record(
            "cleanup",
            json!({
                "id": g.id, "path": g.path, "complete": complete, "result": rep.summary(),
                "deleted": rep.deleted, "hardlinks_skipped": rep.hardlinks_skipped,
                "incomplete": rep.incomplete, "errors": rep.errors,
            }),
        );
        if complete {
            self.send(Report::new(&g.id, &g.digest, Outcome::Cleaned).detail(rep.summary()));
        } else {
            let list: Vec<String> = rep.incomplete.iter().map(|i| i.path.clone()).collect();
            self.send(
                Report::new(&g.id, &g.digest, Outcome::CleanupIncomplete).detail(format!(
                    "{}; folders for an administrator: {}",
                    rep.summary(),
                    list.join(", ")
                )),
            );
            self.ui.notify(&Notice {
                text: format!(
                    "{} folder(s) Forge created can't be removed without an administrator: {}",
                    rep.incomplete.len(),
                    list.join(", ")
                ),
                grant: Some(g.id.clone()),
            });
        }
    }

    /// Folders left for an administrator: gone now? Then the grant is cleaned.
    pub fn recheck_incomplete(&self) {
        let todo: Vec<StoredGrant> = self.read_store(|s| {
            s.data
                .grants
                .iter()
                .filter(|g| matches!(g.cleanup, Cleanup::Incomplete { .. }))
                .cloned()
                .collect()
        });
        for g in todo {
            let Cleanup::Incomplete { folders } = &g.cleanup else {
                continue;
            };
            let left: Vec<_> = folders
                .iter()
                .filter(|f| !matches!(self.sec.inspect(&f.path), Err(SecError::NotFound(_))))
                .cloned()
                .collect();
            if left.len() == folders.len() {
                continue;
            }
            let now = self.now();
            let done = left.is_empty();
            self.with_store(|s| {
                if let Some(x) = s.get_mut(&g.id) {
                    if done {
                        x.cleanup = Cleanup::Finished;
                        x.state = State::Done;
                        x.ended_at = Some(now);
                    } else {
                        x.cleanup = Cleanup::Incomplete {
                            folders: left.clone(),
                        };
                    }
                }
            });
            self.audit
                .record("cleanup_rechecked", json!({"id": g.id, "left": left.len()}));
            if done {
                self.send(
                    Report::new(&g.id, &g.digest, Outcome::Cleaned)
                        .detail("the remaining folders are gone"),
                );
            }
        }
    }

    // -- the timer -------------------------------------------------------------------------------------------

    /// Expiry (wall clock), the run cap, retries of failed removals, the unreachable-Forge rule, the lockout watch,
    /// the hourly refresh. Called every 30 s and when the machine resumes from sleep.
    pub fn tick(&self) {
        let now = self.now();
        let due: Vec<(String, Option<String>)> = self.read_store(|s| {
            let mut v = vec![];
            for g in s.active().filter(|g| g.state == State::Applied) {
                let cap = g
                    .applied_at
                    .map(|t| t + Duration::seconds(self.cfg.limits.run_max_s as i64));
                if g.expires_at.is_some_and(|t| now >= t)
                    || (g.is_run() && cap.is_some_and(|t| now >= t))
                {
                    v.push((g.id.clone(), Some("expired".to_string())));
                } else if g.revoke_trigger.is_some() {
                    // A removal that failed earlier.
                    v.push((g.id.clone(), g.revoke_trigger.clone()));
                }
            }
            v
        });
        for (id, trigger) in due {
            self.revoke(&id, trigger.as_deref().unwrap_or("reconcile"));
        }
        // Approved but never applied (a crash).
        let stuck: Vec<String> = self.read_store(|s| {
            s.data
                .grants
                .iter()
                .filter(|g| g.state == State::Approved)
                .map(|g| g.id.clone())
                .collect()
        });
        for id in stuck {
            self.apply_grant(&id);
        }
        self.check_unreachable();
        // Requests nobody answered in time are Forge's to expire; drop them from the tray.
        self.rt(|r| {
            r.queue.retain(|q| q.pending_until > now);
            r.later.retain(|q| q.pending_until > now);
        });
        self.lockout_watch();
        self.publish_status();
    }

    /// 6.4: every 60 s, write targets of up to 50 000 entries are scanned for objects forge owns that lock the user
    /// out; the tray raises a notice once per object.
    pub fn lockout_watch(&self) {
        let now = self.now();
        let due = self.rt(|r| {
            let due = r
                .last_lockout_scan
                .map_or(true, |t| (now - t).num_seconds() >= LOCKOUT_SCAN_S);
            if due {
                r.last_lockout_scan = Some(now);
            }
            due
        });
        if !due {
            return;
        }
        let writes: Vec<(String, String)> = self.read_store(|s| {
            s.active()
                .filter(|g| g.mode == Mode::Write)
                .map(|g| (g.id.clone(), g.path.clone()))
                .collect()
        });
        for (id, path) in writes {
            for locked in self.find_lockouts(&path) {
                let key = format!("{id}|{}", locked.to_lowercase());
                if self.rt(|r| r.notified.insert(key)) {
                    self.audit
                        .record("lockout", json!({"id": id, "path": locked}));
                    self.ui.notify(&Notice {
                        text: format!("Forge created a folder or file you can't open: {locked}"),
                        grant: Some(id.clone()),
                    });
                }
            }
        }
    }

    /// Objects owned by the grantee below `root` whose DACL is protected or doesn't give the user access.
    pub fn find_lockouts(&self, root: &str) -> Vec<String> {
        let mut out = vec![];
        let mut seen = 0u64;
        let mut stack = self.sec.list_children(root).unwrap_or_default();
        while let Some(c) = stack.pop() {
            seen += 1;
            if seen > LOCKOUT_MAX_ENTRIES {
                break;
            }
            if let Ok(info) = self.sec.inspect(&c.path) {
                if info.owner == self.cfg.grantee_sid && (info.dacl_protected || !info.user_access)
                {
                    out.push(c.path.clone());
                }
            }
            if c.kind == Kind::Dir {
                if let Ok(k) = self.sec.list_children(&c.path) {
                    stack.extend(k);
                }
            }
        }
        out
    }

    // -- exit ------------------------------------------------------------------------------------------------

    /// Quit, logoff or shutdown: remove every ACE the helper manages before exiting (7.4). Cleanups that need a
    /// confirmation stay pending and are resumed at the next start.
    pub fn shutdown(&self, trigger: &str) {
        let ids: Vec<String> = self.read_store(|s| s.active().map(|g| g.id.clone()).collect());
        for id in ids {
            self.revoke(&id, trigger);
        }
        self.run_cleanups(false);
        self.audit
            .record("helper_stop", json!({"trigger": trigger}));
    }

    // -- the tray --------------------------------------------------------------------------------------------

    pub fn status(&self) -> TrayStatus {
        let (waiting, paused, connected) =
            self.rt(|r| (r.later.len() + r.queue.len(), r.paused, r.connected));
        self.read_store(|s| TrayStatus {
            active: s
                .active()
                .map(|g| ActiveView {
                    id: g.id.clone(),
                    path: g.path.clone(),
                    mode: g.mode,
                    run_only: g.is_run(),
                    expires_at: g.expires_at,
                })
                .collect(),
            waiting,
            paused,
            connected,
            incomplete: s
                .data
                .grants
                .iter()
                .filter_map(|g| match &g.cleanup {
                    Cleanup::Incomplete { folders } => Some(folders),
                    _ => None,
                })
                .flatten()
                .map(|f| format!("{}\n{}", f.path, f.commands.join("\n")))
                .collect(),
        })
    }

    fn publish_status(&self) {
        self.ui.status(&self.status());
    }

    // -- the dialog worker -----------------------------------------------------------------------------------

    fn notify_work(&self) {
        let (m, cv) = &self.wake;
        *m.lock().unwrap() = true;
        cv.notify_all();
    }

    /// Block until there may be work for the dialog worker (new requests, a pending cleanup) or `timeout` passes.
    pub fn wait_for_work(&self, timeout: std::time::Duration) {
        let (m, cv) = &self.wake;
        let mut flag = m.lock().unwrap();
        if !*flag {
            flag = cv.wait_timeout(flag, timeout).unwrap().0;
        }
        *flag = false;
    }

    /// One pass of the dialog worker: open the queued requests, run the pending cleanups.
    pub fn dialog_step(&self) {
        self.process_queue();
        self.run_cleanups(true);
    }
}

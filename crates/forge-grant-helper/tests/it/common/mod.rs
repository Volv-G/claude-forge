//! Fixtures: a helper wired to the fake security backend, a scripted dialog, a scripted Forge and a manual clock.

use chrono::{DateTime, Duration, TimeZone, Utc};
use forge_grant_helper::audit::{Audit, MemAudit};
use forge_grant_helper::clock::ManualClock;
use forge_grant_helper::config::Config;
use forge_grant_helper::appdata_allow::MemAllowList;
use forge_grant_helper::dialog::{AppDataChoice, Decision, Notice, Prompt, TrayStatus, Ui};
use forge_grant_helper::engine::{Deps, Helper};
use forge_grant_helper::fake::FakeSecurity;
use forge_grant_helper::link::{ForgeLink, LinkError, Pending, Report, RevokeAsk};
use forge_grant_helper::reauth::Reauth;
use forge_grant_helper::store::Store;
use forge_grants::GrantRequest;
use serde_json::json;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

pub const GRANTEE: &str = "S-1-5-20";
pub const USER: &str = "S-1-5-21-1-2-3-1001";

pub fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 8, 10, 0, 0).unwrap()
}

/// A scripted dialog: decisions are popped in order (`Later` when none is left).
#[derive(Default)]
pub struct FakeUi {
    pub decisions: Mutex<VecDeque<Decision>>,
    pub prompts: Mutex<Vec<Prompt>>,
    pub reauth_ok: Mutex<bool>,
    pub reauth_cancel: Mutex<bool>,
    pub reauth_calls: Mutex<usize>,
    pub confirm_delete_ok: Mutex<bool>,
    pub confirm_calls: Mutex<Vec<Vec<String>>>,
    pub quarantine_ok: Mutex<bool>,
    pub notices: Mutex<Vec<Notice>>,
    pub last_status: Mutex<Option<TrayStatus>>,
    /// Answers of the AppData exception step, popped in order (`Cancel` when none is left).
    pub appdata_choices: Mutex<VecDeque<AppDataChoice>>,
    pub appdata_calls: Mutex<usize>,
    /// The answer of the AppData write confirmation.
    pub appdata_write_ok: Mutex<bool>,
    pub appdata_write_calls: Mutex<usize>,
}

impl FakeUi {
    pub fn push(&self, d: Decision) {
        self.decisions.lock().unwrap().push_back(d);
    }

    pub fn dialogs(&self) -> usize {
        self.prompts.lock().unwrap().len()
    }
}

impl Ui for FakeUi {
    fn decide(&self, p: &Prompt) -> Decision {
        self.prompts.lock().unwrap().push(p.clone());
        self.decisions
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Decision::Later)
    }

    fn reauth(&self, _p: &Prompt) -> Reauth {
        use forge_grant_helper::reauth::{Failure, Method};
        *self.reauth_calls.lock().unwrap() += 1;
        if *self.reauth_cancel.lock().unwrap() {
            Reauth::Cancelled(Method::Consent)
        } else if *self.reauth_ok.lock().unwrap() {
            Reauth::Verified(Method::Consent)
        } else {
            Reauth::Failed(Failure {
                method: Method::Credentials,
                code: 1326,
                reason: "the user name or password is wrong".into(),
            })
        }
    }

    fn confirm_appdata(&self, _p: &Prompt) -> AppDataChoice {
        *self.appdata_calls.lock().unwrap() += 1;
        self.appdata_choices
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(AppDataChoice::Cancel)
    }

    fn confirm_appdata_write(&self, _p: &Prompt) -> bool {
        *self.appdata_write_calls.lock().unwrap() += 1;
        *self.appdata_write_ok.lock().unwrap()
    }

    fn confirm_delete(&self, _id: &str, items: &[String]) -> bool {
        self.confirm_calls.lock().unwrap().push(items.to_vec());
        *self.confirm_delete_ok.lock().unwrap()
    }

    fn offer_quarantine(&self, _id: &str, _path: &str) -> bool {
        *self.quarantine_ok.lock().unwrap()
    }

    fn notify(&self, n: &Notice) {
        self.notices.lock().unwrap().push(n.clone());
    }

    fn status(&self, s: &TrayStatus) {
        *self.last_status.lock().unwrap() = Some(s.clone());
    }
}

/// A scripted Forge.
pub struct FakeForge {
    pub boot_id: Mutex<String>,
    pub requests: Mutex<Vec<GrantRequest>>,
    pub revoke: Mutex<Vec<RevokeAsk>>,
    pub down: Mutex<bool>,
    /// While set, `pending` fails the MAC check (an unsigned or wrongly signed answer).
    pub bad_mac: Mutex<bool>,
    /// While set, `pending` answers 401 `stale_key` (Forge holds another key).
    pub stale_key: Mutex<bool>,
    pub reports: Mutex<Vec<Report>>,
    /// Outcomes whose reports Forge refuses (409).
    pub reject: Mutex<Vec<forge_grant_helper::link::Outcome>>,
    /// While set, `report` fails as unreachable.
    pub report_down: Mutex<bool>,
}

impl Default for FakeForge {
    fn default() -> FakeForge {
        FakeForge {
            boot_id: Mutex::new("boot-1".into()),
            requests: Mutex::default(),
            revoke: Mutex::default(),
            down: Mutex::default(),
            bad_mac: Mutex::default(),
            stale_key: Mutex::default(),
            reports: Mutex::default(),
            reject: Mutex::default(),
            report_down: Mutex::default(),
        }
    }
}

impl FakeForge {
    pub fn outcomes(&self) -> Vec<(String, String)> {
        self.reports
            .lock()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r.id.clone(),
                    serde_json::to_value(r.outcome)
                        .unwrap()
                        .as_str()
                        .unwrap()
                        .to_string(),
                )
            })
            .collect()
    }

    pub fn count(&self, id: &str, outcome: &str) -> usize {
        self.outcomes()
            .iter()
            .filter(|(i, o)| i == id && o == outcome)
            .count()
    }

    pub fn set_requests(&self, r: Vec<GrantRequest>) {
        *self.requests.lock().unwrap() = r;
    }
}

impl ForgeLink for FakeForge {
    fn pending(&self) -> Result<Pending, LinkError> {
        if *self.stale_key.lock().unwrap() {
            return Err(LinkError::StaleKey("stale".into()));
        }
        if *self.bad_mac.lock().unwrap() {
            return Err(LinkError::BadMac("no MAC on the response".into()));
        }
        if *self.down.lock().unwrap() {
            return Err(LinkError::Unreachable("down".into()));
        }
        Ok(Pending {
            boot_id: self.boot_id.lock().unwrap().clone(),
            server_time: None,
            requests: self.requests.lock().unwrap().clone(),
            dropped: 0,
            revoke: self.revoke.lock().unwrap().clone(),
            active: vec![],
        })
    }

    fn report(&self, r: &Report) -> Result<(), LinkError> {
        if *self.report_down.lock().unwrap() || *self.down.lock().unwrap() {
            return Err(LinkError::Unreachable("down".into()));
        }
        if self.reject.lock().unwrap().contains(&r.outcome) {
            return Err(LinkError::Rejected {
                status: 409,
                message: "no".into(),
            });
        }
        self.reports.lock().unwrap().push(r.clone());
        Ok(())
    }
}

pub struct Rig {
    pub helper: Arc<Helper>,
    pub sec: Arc<FakeSecurity>,
    pub ui: Arc<FakeUi>,
    pub forge: Arc<FakeForge>,
    pub clock: Arc<ManualClock>,
    pub audit: Arc<MemAudit>,
    pub allow: Arc<MemAllowList>,
}

pub fn config() -> Config {
    let mut c = Config::new("http://127.0.0.1:7390", GRANTEE);
    c.forge_dirs = vec!["C:\\ProgramData\\ClaudeForge".into()];
    c.forge_profile = Some("C:\\Users\\forge".into());
    c
}

pub fn rig() -> Rig {
    rig_with(config(), Store::in_memory())
}

pub fn rig_with(cfg: Config, store: Store) -> Rig {
    rig_full(cfg, store, Arc::new(MemAudit::default()))
}

pub fn rig_full(cfg: Config, store: Store, audit: Arc<MemAudit>) -> Rig {
    let sec = Arc::new(FakeSecurity::new(USER));
    rig_on(cfg, store, audit, sec)
}

pub fn rig_on(cfg: Config, store: Store, audit: Arc<MemAudit>, sec: Arc<FakeSecurity>) -> Rig {
    let ui = Arc::new(FakeUi::default());
    *ui.reauth_ok.lock().unwrap() = true;
    *ui.confirm_delete_ok.lock().unwrap() = true;
    let forge = Arc::new(FakeForge::default());
    let clock = Arc::new(ManualClock::new(t0()));
    let helper = Arc::new(Helper::new(Deps {
        cfg,
        sec: sec.clone(),
        ui: ui.clone(),
        link: forge.clone(),
        clock: clock.clone(),
        audit: audit.clone() as Arc<dyn Audit>,
        store,
    }));
    let allow = Arc::new(MemAllowList::default());
    helper.set_allow_list(allow.clone());
    Rig {
        helper,
        sec,
        ui,
        forge,
        clock,
        audit,
        allow,
    }
}

/// A request from an execution (`exec`), `kind` = `fs_read` or `fs_write`.
pub fn request(id: &str, kind: &str, path: &str) -> GrantRequest {
    request_as(id, kind, path, "exec", "timed")
}

pub fn request_as(id: &str, kind: &str, path: &str, requester: &str, scope: &str) -> GrantRequest {
    serde_json::from_value(json!({
        "id": id,
        "created_at": t0(),
        "requester": {"kind": requester, "project": "demo", "run_id": "run-1", "exec_id": "ex-1",
                      "node": "implement", "role": "coder", "worker": "coder-2"},
        "access": {"kind": kind, "path": path},
        "reason": "read the invoices",
        "ttl_s": 3600,
        "scope": scope,
        "risk": "normal",
        "pending_until": t0() + Duration::minutes(30),
    }))
    .unwrap()
}

pub fn approve(duration_s: u32) -> Decision {
    Decision::Approve {
        duration_s,
        run_only: false,
    }
}

/// A tree the tests share: `C:\Users\alice\Documents\taxes\2025\{a.txt, sub\b.txt}`.
pub fn taxes(sec: &FakeSecurity) -> &'static str {
    sec.add_dir("C:\\Users\\alice\\Documents\\taxes\\2025");
    sec.add_file("C:\\Users\\alice\\Documents\\taxes\\2025\\a.txt");
    sec.add_dir("C:\\Users\\alice\\Documents\\taxes\\2025\\sub");
    sec.add_file("C:\\Users\\alice\\Documents\\taxes\\2025\\sub\\b.txt");
    "C:\\Users\\alice\\Documents\\taxes\\2025"
}

/// Poll and run the dialog worker once.
pub fn pump(r: &Rig) {
    r.helper.poll_once();
    r.helper.dialog_step();
}

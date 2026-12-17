//! What the user is shown (design 6.5, 7.2) and the trait that shows it. The text here is plain: no markup, no
//! hyperlinks (the TaskDialog is created without `TDF_ENABLE_HYPERLINKS`), everything from Forge is stripped of control
//! and bidi characters and length-capped. The window itself is `win::dialog`; tests drive decisions through a fake `Ui`.

use crate::cleanup::CleanupUi;
use crate::inspect::Inspected;
use chrono::{DateTime, Local, Utc};
use forge_grants::limits::describe_duration;
use forge_grants::text::{one_line, LABEL_MAX, PATH_MAX, REASON_MAX};
use forge_grants::{GrantRequest, GrantScope, Limits, Mode, Risk};

/// Everything a dialog shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    pub id: String,
    pub risk: Risk,
    pub mode: Mode,
    pub title: String,
    /// The canonical path.
    pub path: String,
    /// Shown in red when the canonical path differs from the requested one.
    pub requested_path: Option<String>,
    /// Last component, emphasised in the dialog.
    pub name: String,
    /// Non-ASCII characters in the path, each as `U+XXXX`, highlighted.
    pub non_ascii: Vec<String>,
    pub access_line: String,
    pub who: String,
    pub reason: String,
    /// The rules that raised the risk.
    pub risk_reasons: Vec<String>,
    pub warnings: Vec<String>,
    /// For Dangerous: what is in scope ("your whole Downloads folder, 12431 files").
    pub scope_line: Option<String>,
    pub durations_s: Vec<u32>,
    pub default_s: u32,
    pub allow_run_only: bool,
    pub run_only_s: u32,
    pub needs_reauth: bool,
    pub exposure: String,
    /// Set for an AppData exception (the path is inside the user's AppData).
    pub appdata: Option<AppDataPrompt>,
}

/// What the dialog and the extra steps need to know about an AppData exception.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppDataPrompt {
    /// The exact folder is on the user's allow-list.
    pub allow_listed: bool,
    /// Links inside that the grant does not follow.
    pub links: u64,
    /// The target is a folder (only a folder can be remembered).
    pub is_dir: bool,
}

/// The answer of the AppData exception step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppDataChoice {
    Cancel,
    Once,
    /// Allow now and put the folder on the allow-list.
    Remember,
}

pub const EXPOSURE: &str =
    "Everything running as the Forge account (all projects and agents) can use this while it lasts.";

/// The user's choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Approve {
        duration_s: u32,
        run_only: bool,
    },
    Deny,
    /// Close without deciding (Enter/Esc/focus loss): the request stays pending.
    Later,
}

/// A line for the tray (a lockout, a refused request, an incomplete cleanup).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    /// The grant it is about (the tray offers Revoke now).
    pub grant: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveView {
    pub id: String,
    pub path: String,
    pub mode: Mode,
    pub run_only: bool,
    pub expires_at: Option<DateTime<Utc>>,
}

/// What the tray shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrayStatus {
    pub active: Vec<ActiveView>,
    /// Requests waiting that were not opened automatically (hourly cap or "Later").
    pub waiting: usize,
    pub paused: bool,
    pub connected: bool,
    /// Folders waiting for an administrator, each with its commands.
    pub incomplete: Vec<String>,
}

pub trait Ui: Send + Sync {
    /// Show the approval dialog and wait. Blocking; at most one at a time.
    fn decide(&self, p: &Prompt) -> Decision;
    /// Re-authenticate the user (Dangerous only), offering Retry / Cancel itself when a method fails.
    fn reauth(&self, p: &Prompt) -> crate::reauth::Reauth;
    /// Console or remote session (logged at start; decides whether Windows Hello is tried).
    fn session(&self) -> crate::reauth::Session {
        crate::reauth::Session::Console
    }
    /// The outcome of every method tried by the last `reauth` (availability checks included), for the audit.
    fn take_reauth_trace(&self) -> Vec<serde_json::Value> {
        vec![]
    }
    /// The extra step for an AppData folder that is not on the allow-list. Fails closed by default.
    fn confirm_appdata(&self, _p: &Prompt) -> AppDataChoice {
        AppDataChoice::Cancel
    }
    /// The extra confirmation for every AppData write. Fails closed by default.
    fn confirm_appdata_write(&self, _p: &Prompt) -> bool {
        false
    }
    fn confirm_delete(&self, grant_id: &str, items: &[String]) -> bool;
    fn offer_quarantine(&self, grant_id: &str, path: &str) -> bool;
    /// A notice in the tray. Never blocks.
    fn notify(&self, n: &Notice);
    /// The tray's content changed.
    fn status(&self, s: &TrayStatus);
}

/// `Ui` as the cleanup's question-asker.
pub struct UiCleanup<'a>(pub &'a dyn Ui);

impl CleanupUi for UiCleanup<'_> {
    fn confirm_delete(&self, grant_id: &str, items: &[String]) -> bool {
        self.0.confirm_delete(grant_id, items)
    }

    fn offer_quarantine(&self, grant_id: &str, path: &str) -> bool {
        self.0.offer_quarantine(grant_id, path)
    }
}

fn badge(r: Risk) -> &'static str {
    match r {
        Risk::Normal => "Normal",
        Risk::Elevated => "Elevated",
        Risk::Dangerous => "Dangerous",
        Risk::Forbidden => "Forbidden",
    }
}

/// Build the prompt for a request that passed inspection.
pub fn build_prompt(req: &GrantRequest, insp: &Inspected, limits: &Limits) -> Prompt {
    let mode = req.access.mode();
    let risk = insp.risk();
    let canonical = one_line(&insp.canonical.to_string(), PATH_MAX);
    let requested = one_line(&insp.requested.to_string(), PATH_MAX);
    let differs = !insp.canonical.same(&insp.requested);
    let verb = match mode {
        Mode::Read => "READ",
        Mode::Write => "WRITE",
    };
    let access_line = match mode {
        Mode::Read => "Read and run files. No changes.".to_string(),
        Mode::Write => "Read, create, change and delete files. Files Forge creates will be handed over to you when the access ends."
            .to_string(),
    };
    let mut warnings = vec![];
    if mode == Mode::Write {
        if insp.facts.has_git {
            warnings.push("Contains a git repository: its hooks and build scripts run as you when you use it.".to_string());
        }
        if insp.facts.has_scripts {
            warnings.push("Contains scripts or programs you may run later.".to_string());
        }
    }
    if differs {
        warnings.push(format!(
            "The path resolves elsewhere. Requested: {requested}"
        ));
    }
    let appdata = insp.class.appdata.map(|m| AppDataPrompt {
        allow_listed: m.allow_listed,
        links: insp.links,
        is_dir: insp.resolved.is_dir,
    });
    if let Some(a) = &appdata {
        warnings.push(format!(
            "This folder is inside your AppData, which is normally never shared. Exact path: {canonical}."
        ));
        if a.links > 0 {
            warnings.push(format!("{} links inside are not followed.", a.links));
        }
    }
    let scope_line = (risk >= Risk::Dangerous).then(|| {
        let what = insp
            .class
            .reasons
            .first()
            .cloned()
            .unwrap_or_else(|| "a very broad folder".into());
        match insp.facts.entries {
            Some(n) if n > forge_grants::policy::DANGEROUS_ENTRIES => {
                format!(
                    "{what}: more than {} files",
                    forge_grants::policy::DANGEROUS_ENTRIES
                )
            }
            Some(n) => format!("{what}: {n} files"),
            None => what,
        }
    });
    let run_only = req.scope == GrantScope::Run && GrantScope::Run.allowed_for(req.requester.kind);
    let default_s = limits.clamp_ttl(Some(req.ttl_s), risk, GrantScope::Timed);
    Prompt {
        id: req.id.clone(),
        risk,
        mode,
        title: format!(
            "Claude Forge wants {verb} access  [{}]{}",
            badge(risk),
            if appdata.is_some() {
                "  AppData exception"
            } else {
                ""
            }
        ),
        non_ascii: non_ascii(&canonical),
        name: insp.canonical.file_name().unwrap_or("").to_string(),
        path: canonical,
        requested_path: differs.then_some(requested),
        access_line,
        who: format!(
            "{} (as reported by Forge)",
            one_line(&req.requester.describe(), 3 * LABEL_MAX)
        ),
        reason: one_line(&req.reason, REASON_MAX),
        risk_reasons: insp
            .class
            .reasons
            .iter()
            .map(|r| one_line(r, 200))
            .collect(),
        warnings,
        scope_line,
        durations_s: limits.offered(risk, GrantScope::Timed),
        default_s,
        allow_run_only: run_only,
        run_only_s: limits.max_for(risk, GrantScope::Run),
        needs_reauth: risk == Risk::Dangerous,
        exposure: EXPOSURE.to_string(),
        appdata,
    }
}

fn non_ascii(s: &str) -> Vec<String> {
    let mut v: Vec<String> = vec![];
    for c in s.chars().filter(|c| !c.is_ascii()) {
        let u = format!("U+{:04X} {c}", c as u32);
        if !v.contains(&u) {
            v.push(u);
        }
    }
    v
}

impl Prompt {
    /// The dialog's main text, plain. `until` shows the end time for the default duration.
    pub fn text(&self, now: DateTime<Utc>) -> String {
        let mut s = String::new();
        let kind = "Target";
        s += &format!("{kind}   {}   (and everything in it)\n", self.path);
        if !self.name.is_empty() {
            s += &format!("Name   {}\n", self.name);
        }
        if !self.non_ascii.is_empty() {
            s += &format!(
                "Note   the path contains non-ASCII characters: {}\n",
                self.non_ascii.join(", ")
            );
        }
        s += &format!("Access   {}\n", self.access_line);
        let until = (now + chrono::Duration::seconds(self.default_s as i64))
            .with_timezone(&Local)
            .format("%H:%M");
        s += &format!(
            "For   {} (until {until}); choose below\n",
            describe_duration(self.default_s)
        );
        s += &format!("Who   {}\n", self.who);
        s += &format!(
            "Reason   \"{}\"   (the agent's own words, not checked)\n",
            self.reason
        );
        if !self.risk_reasons.is_empty() {
            s += &format!(
                "Risk   {}: {}\n",
                badge(self.risk),
                self.risk_reasons.join("; ")
            );
        }
        if let Some(sc) = &self.scope_line {
            s += &format!("In scope   {sc}\n");
        }
        for w in &self.warnings {
            s += &format!("Warning   {w}\n");
        }
        s += &format!("\n{}\n", self.exposure);
        if self.needs_reauth {
            s += "You will be asked to prove who you are before this takes effect.\n";
        }
        s
    }
}

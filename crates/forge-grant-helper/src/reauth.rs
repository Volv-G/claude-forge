//! Re-authentication logic for Dangerous requests, independent of Windows (the real prompts live in `win`).
//!
//! Order of the methods (7.2): Windows Hello / PIN through `UserConsentVerifier` first, the classic credential prompt
//! when that isn't available (or in a remote session, where Hello can't verify), and "type the folder name" last (a
//! marked departure from the brief). A method that can't work on this machine ([`Attempt::Unsupported`]) falls through
//! to the next one, and so does a Windows Hello that ran and said no (the password prompt is offered next); a later
//! method that said no ([`Attempt::Failed`]) or any cancel stops the chain. Nothing here fails silently: a failure
//! carries the method, a code and a reason for the audit, the dialog and the note on Forge's request card, and every
//! attempt's outcome goes into a trace the engine writes to the audit.

use crate::config::ReauthMode;
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// `UserConsentVerifier`: Windows Hello, PIN, fingerprint, face.
    Consent,
    /// `CredUIPromptForWindowsCredentials` verified with `LogonUserW` (passwords).
    Credentials,
    /// Type the folder's name.
    TypeName,
}

impl Method {
    pub fn name(self) -> &'static str {
        match self {
            Method::Consent => "windows_hello",
            Method::Credentials => "windows_credentials",
            Method::TypeName => "type_name",
        }
    }
}

/// Where the helper's user is sitting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Session {
    Console,
    /// Remote Desktop: Windows Hello can't verify there.
    Remote,
}

impl Session {
    pub fn name(self) -> &'static str {
        match self {
            Session::Console => "console",
            Session::Remote => "remote",
        }
    }
}

/// What one method answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attempt {
    Verified,
    /// The user closed the prompt.
    Cancelled,
    /// The method ran and the user could not prove who they are (wrong secret, retries exhausted).
    Failed {
        code: i64,
        reason: String,
    },
    /// The method can't verify this account or machine; the next method is tried.
    Unsupported {
        code: i64,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub method: Method,
    pub code: i64,
    pub reason: String,
}

impl Failure {
    /// For the dialog: what failed, in plain text.
    pub fn user_text(&self) -> String {
        format!(
            "Verification failed ({}): {} [code {}].",
            self.method.name(),
            self.reason,
            self.code
        )
    }

    /// The note Forge shows on the pending request.
    pub fn forge_note(&self) -> String {
        format!(
            "approval failed on the desktop: {} ({}, code {}); try again",
            self.reason,
            self.method.name(),
            self.code
        )
    }

    /// The audit record's fields (`decision: reauth_failed`).
    pub fn audit(&self) -> Value {
        json!({"method": self.method.name(), "code": self.code, "reason": self.reason})
    }
}

/// The result of the whole re-authentication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reauth {
    Verified(Method),
    /// The user closed the prompt (no error; nothing to report except the audit).
    Cancelled(Method),
    Failed(Failure),
}

/// The methods to try, in order. `consent_available`: the consent verifier reported itself usable. Hello is skipped in
/// a remote session whatever it reports.
pub fn plan(mode: ReauthMode, consent_available: bool, session: Session) -> Vec<Method> {
    match mode {
        ReauthMode::TypeName => vec![Method::TypeName],
        ReauthMode::Credentials => {
            let mut v = vec![];
            if consent_available && session == Session::Console {
                v.push(Method::Consent);
            }
            v.push(Method::Credentials);
            v.push(Method::TypeName);
            v
        }
    }
}

/// One line of the audit trail of a re-authentication: what was tried and what came back.
pub fn trace_entry(method: Method, a: &Attempt) -> Value {
    let (outcome, code, reason) = match a {
        Attempt::Verified => ("verified", 0, String::new()),
        Attempt::Cancelled => ("cancelled", 0, String::new()),
        Attempt::Failed { code, reason } => ("failed", *code, reason.clone()),
        Attempt::Unsupported { code, reason } => ("unsupported", *code, reason.clone()),
    };
    json!({"method": method.name(), "outcome": outcome, "code": code, "reason": reason})
}

/// Run the methods in order with `attempt`; every attempt's outcome is appended to `trace`. A Windows Hello that ran
/// and failed (retries exhausted) falls through to the password prompt like an unsupported one; the last failure is
/// reported when nothing else verifies.
pub fn run_plan(
    methods: &[Method],
    attempt: &mut dyn FnMut(Method) -> Attempt,
    trace: &mut Vec<Value>,
) -> Reauth {
    let mut last = Failure {
        method: Method::TypeName,
        code: 0,
        reason: "no verification method".into(),
    };
    for &m in methods {
        let a = attempt(m);
        trace.push(trace_entry(m, &a));
        match a {
            Attempt::Verified => return Reauth::Verified(m),
            Attempt::Cancelled => return Reauth::Cancelled(m),
            Attempt::Failed { code, reason } if m != Method::Consent => {
                return Reauth::Failed(Failure {
                    method: m,
                    code,
                    reason,
                })
            }
            Attempt::Failed { code, reason } | Attempt::Unsupported { code, reason } => {
                last = Failure {
                    method: m,
                    code,
                    reason,
                }
            }
        }
    }
    Reauth::Failed(last)
}

/// Does `typed` name the folder? The leaf name (case-insensitive, trimmed, quotes and a trailing separator ignored),
/// or the full path.
pub fn name_matches(typed: &str, path: &str) -> bool {
    fn norm(s: &str) -> String {
        s.trim()
            .trim_matches(|c| c == '"' || c == '\'')
            .trim()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    }
    let t = norm(typed);
    if t.is_empty() {
        return false;
    }
    let p = norm(path);
    let leaf = p.rsplit('\\').next().unwrap_or(&p);
    t == p || (!leaf.is_empty() && t == leaf)
}

/// The name of a `UserConsentVerificationResult` value (for the audit).
pub fn consent_result_name(v: i32) -> &'static str {
    match v {
        0 => "Verified",
        1 => "DeviceNotPresent",
        2 => "NotConfiguredForUser",
        3 => "DisabledByPolicy",
        4 => "DeviceBusy",
        5 => "RetriesExhausted",
        6 => "Canceled",
        _ => "Unknown",
    }
}

/// The name of a `UserConsentVerifierAvailability` value (for the audit).
pub fn consent_availability_name(v: i32) -> &'static str {
    match v {
        0 => "Available",
        1 => "DeviceNotPresent",
        2 => "NotConfiguredForUser",
        3 => "DisabledByPolicy",
        4 => "DeviceBusy",
        _ => "Unknown",
    }
}

/// A `UserConsentVerificationResult` value as an attempt; the reason starts with the result's name.
pub fn classify_consent(v: i32) -> Attempt {
    let name = consent_result_name(v);
    match v {
        0 => Attempt::Verified,
        6 => Attempt::Cancelled,
        5 => Attempt::Failed {
            code: 5,
            reason: format!("{name}: too many failed attempts"),
        },
        1 => unsupported(v, &format!("{name}: no Windows Hello device or PIN")),
        2 => unsupported(
            v,
            &format!("{name}: Windows Hello is not set up for this user"),
        ),
        3 => unsupported(v, &format!("{name}: Windows Hello is disabled by policy")),
        4 => unsupported(v, &format!("{name}: the Windows Hello device is busy")),
        _ => unsupported(v, &format!("{name}: unknown Windows Hello result {v}")),
    }
}

fn unsupported(code: i32, reason: &str) -> Attempt {
    Attempt::Unsupported {
        code: code as i64,
        reason: reason.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_puts_hello_first_and_the_typed_name_last() {
        assert_eq!(
            plan(ReauthMode::Credentials, true, Session::Console),
            vec![Method::Consent, Method::Credentials, Method::TypeName]
        );
        assert_eq!(
            plan(ReauthMode::Credentials, false, Session::Console),
            vec![Method::Credentials, Method::TypeName]
        );
        assert_eq!(
            plan(ReauthMode::TypeName, true, Session::Console),
            vec![Method::TypeName]
        );
    }

    #[test]
    fn a_remote_session_skips_hello_even_when_it_reports_available() {
        assert_eq!(
            plan(ReauthMode::Credentials, true, Session::Remote),
            vec![Method::Credentials, Method::TypeName]
        );
        assert_eq!(Session::Remote.name(), "remote");
        assert_eq!(Session::Console.name(), "console");
    }

    #[test]
    fn unsupported_falls_through_failed_and_cancelled_stop() {
        let mut seen = vec![];
        let mut trace = vec![];
        let r = run_plan(
            &plan(ReauthMode::Credentials, true, Session::Console),
            &mut |m| {
                seen.push(m);
                match m {
                    Method::Consent => unsupported(2, "not set up"),
                    Method::Credentials => unsupported(1327, "blank password"),
                    Method::TypeName => Attempt::Verified,
                }
            },
            &mut trace,
        );
        assert_eq!(r, Reauth::Verified(Method::TypeName));
        assert_eq!(seen.len(), 3);
        assert_eq!(trace.len(), 3);

        let r = run_plan(
            &[Method::Credentials, Method::TypeName],
            &mut |m| match m {
                Method::Credentials => Attempt::Failed {
                    code: 1326,
                    reason: "x".into(),
                },
                _ => panic!("must stop"),
            },
            &mut trace,
        );
        assert!(matches!(r, Reauth::Failed(f) if f.method == Method::Credentials));

        let r = run_plan(
            &plan(ReauthMode::Credentials, false, Session::Console),
            &mut |_| Attempt::Cancelled,
            &mut trace,
        );
        assert_eq!(r, Reauth::Cancelled(Method::Credentials));
    }

    #[test]
    fn a_failed_hello_offers_the_password_prompt_next_and_everything_is_traced() {
        let mut trace = vec![];
        let mut seen = vec![];
        let r = run_plan(
            &plan(ReauthMode::Credentials, true, Session::Console),
            &mut |m| {
                seen.push(m);
                match m {
                    Method::Consent => classify_consent(5),
                    _ => Attempt::Verified,
                }
            },
            &mut trace,
        );
        assert_eq!(r, Reauth::Verified(Method::Credentials));
        assert_eq!(seen, vec![Method::Consent, Method::Credentials]);
        assert_eq!(trace.len(), 2);
        assert_eq!(trace[0]["method"], "windows_hello");
        assert_eq!(trace[0]["outcome"], "failed");
        assert_eq!(trace[0]["code"], 5);
        assert!(trace[0]["reason"]
            .as_str()
            .unwrap()
            .starts_with("RetriesExhausted"));
        assert_eq!(trace[1]["outcome"], "verified");

        // A cancelled Hello stops the chain.
        let mut trace = vec![];
        let r = run_plan(
            &[Method::Consent, Method::Credentials],
            &mut |_| Attempt::Cancelled,
            &mut trace,
        );
        assert_eq!(r, Reauth::Cancelled(Method::Consent));
        assert_eq!(trace.len(), 1);
        assert_eq!(trace[0]["outcome"], "cancelled");
    }

    #[test]
    fn every_failure_carries_a_method_a_code_and_a_reason() {
        // `reauth_failed` can't come without detail: the only way to a Failed result is through a Failure.
        for v in 1..=5 {
            let mut trace = vec![];
            let r = run_plan(&[Method::Consent], &mut |_| classify_consent(v), &mut trace);
            let Reauth::Failed(f) = r else { panic!() };
            let a = f.audit();
            assert_eq!(a["method"], "windows_hello");
            assert_eq!(a["code"], v);
            assert!(!a["reason"].as_str().unwrap().is_empty());
        }
        let Reauth::Failed(f) = run_plan(&[], &mut |_| Attempt::Verified, &mut vec![]) else {
            panic!()
        };
        assert!(!f.audit()["reason"].as_str().unwrap().is_empty());
    }

    #[test]
    fn result_names_cover_the_documented_values() {
        assert_eq!(consent_result_name(5), "RetriesExhausted");
        assert_eq!(consent_result_name(6), "Canceled");
        assert_eq!(consent_result_name(42), "Unknown");
        assert_eq!(consent_availability_name(2), "NotConfiguredForUser");
        assert_eq!(consent_availability_name(0), "Available");
    }

    #[test]
    fn all_unsupported_ends_in_the_last_failure_with_its_code() {
        let r = run_plan(
            &[Method::Credentials, Method::TypeName],
            &mut |m| unsupported(if m == Method::TypeName { 7 } else { 8 }, "no"),
            &mut vec![],
        );
        let Reauth::Failed(f) = r else { panic!() };
        assert_eq!((f.method, f.code), (Method::TypeName, 7));
        assert!(f
            .forge_note()
            .starts_with("approval failed on the desktop: "));
        assert!(f.forge_note().ends_with("; try again"));
        assert_eq!(f.audit()["method"], "type_name");
        assert_eq!(f.audit()["code"], 7);
        assert!(
            run_plan(&[], &mut |_| Attempt::Verified, &mut vec![])
                != Reauth::Verified(Method::Consent)
        );
    }

    #[test]
    fn folder_name_comparison_is_lenient_but_not_empty() {
        let p = "C:\\Users\\alice\\Music";
        assert!(name_matches("Music", p));
        assert!(name_matches("  music  ", p));
        assert!(name_matches("\"Music\"", p));
        assert!(name_matches("MUSIC\\", p));
        assert!(name_matches("c:\\users\\alice\\music", p));
        assert!(name_matches("C:/Users/alice/Music/", p));
        assert!(!name_matches("Musi", p));
        assert!(!name_matches("", p));
        assert!(!name_matches("  ", p));
        assert!(!name_matches("alice", p));
        assert!(name_matches("Müsic", "C:\\Users\\a\\MÜSIC"));
        // A trailing separator on the path itself, and a quoted full path.
        assert!(name_matches("Music", "C:\\Users\\alice\\Music\\"));
        assert!(name_matches("'C:\\Users\\alice\\Music\\'", p));
    }

    #[test]
    fn consent_results_are_classified() {
        assert_eq!(classify_consent(0), Attempt::Verified);
        assert_eq!(classify_consent(6), Attempt::Cancelled);
        assert!(matches!(classify_consent(5), Attempt::Failed { .. }));
        for v in [1, 2, 3, 4, 99] {
            assert!(matches!(classify_consent(v), Attempt::Unsupported { .. }));
        }
    }
}

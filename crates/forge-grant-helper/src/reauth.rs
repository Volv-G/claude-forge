//! Re-authentication logic for Dangerous requests, independent of Windows (the real prompts live in `win`).
//!
//! Order of the methods (7.2): Windows Hello / PIN through `UserConsentVerifier` first, the classic credential prompt
//! when that isn't available, and "type the folder name" last (a marked departure from the brief). A method that can't
//! work on this machine ([`Attempt::Unsupported`]) falls through to the next one; a method that ran and said no
//! ([`Attempt::Failed`]) or was cancelled stops the chain. Nothing here fails silently: a failure carries the method,
//! a code and a reason for the audit, the dialog and the note on Forge's request card.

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

/// The methods to try, in order. `consent_available`: the consent verifier reported itself usable.
pub fn plan(mode: ReauthMode, consent_available: bool) -> Vec<Method> {
    match mode {
        ReauthMode::TypeName => vec![Method::TypeName],
        ReauthMode::Credentials => {
            let mut v = vec![];
            if consent_available {
                v.push(Method::Consent);
            }
            v.push(Method::Credentials);
            v.push(Method::TypeName);
            v
        }
    }
}

/// Run the methods in order with `attempt`.
pub fn run_plan(methods: &[Method], attempt: &mut dyn FnMut(Method) -> Attempt) -> Reauth {
    let mut last = Failure {
        method: Method::TypeName,
        code: 0,
        reason: "no verification method".into(),
    };
    for &m in methods {
        match attempt(m) {
            Attempt::Verified => return Reauth::Verified(m),
            Attempt::Cancelled => return Reauth::Cancelled(m),
            Attempt::Failed { code, reason } => {
                return Reauth::Failed(Failure {
                    method: m,
                    code,
                    reason,
                })
            }
            Attempt::Unsupported { code, reason } => {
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

/// A `UserConsentVerificationResult` value as an attempt.
pub fn classify_consent(v: i32) -> Attempt {
    match v {
        0 => Attempt::Verified,
        6 => Attempt::Cancelled,
        5 => Attempt::Failed {
            code: 5,
            reason: "too many failed attempts".into(),
        },
        1 => unsupported(v, "no Windows Hello device or PIN"),
        2 => unsupported(v, "Windows Hello is not set up for this user"),
        3 => unsupported(v, "Windows Hello is disabled by policy"),
        4 => unsupported(v, "the Windows Hello device is busy"),
        _ => unsupported(v, &format!("unknown Windows Hello result {v}")),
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
            plan(ReauthMode::Credentials, true),
            vec![Method::Consent, Method::Credentials, Method::TypeName]
        );
        assert_eq!(
            plan(ReauthMode::Credentials, false),
            vec![Method::Credentials, Method::TypeName]
        );
        assert_eq!(plan(ReauthMode::TypeName, true), vec![Method::TypeName]);
    }

    #[test]
    fn unsupported_falls_through_failed_and_cancelled_stop() {
        let mut seen = vec![];
        let r = run_plan(&plan(ReauthMode::Credentials, true), &mut |m| {
            seen.push(m);
            match m {
                Method::Consent => unsupported(2, "not set up"),
                Method::Credentials => unsupported(1327, "blank password"),
                Method::TypeName => Attempt::Verified,
            }
        });
        assert_eq!(r, Reauth::Verified(Method::TypeName));
        assert_eq!(seen.len(), 3);

        let r = run_plan(&plan(ReauthMode::Credentials, true), &mut |m| match m {
            Method::Consent => Attempt::Failed {
                code: 5,
                reason: "x".into(),
            },
            _ => panic!("must stop"),
        });
        assert!(matches!(r, Reauth::Failed(f) if f.method == Method::Consent));

        let r = run_plan(&plan(ReauthMode::Credentials, false), &mut |_| {
            Attempt::Cancelled
        });
        assert_eq!(r, Reauth::Cancelled(Method::Credentials));
    }

    #[test]
    fn all_unsupported_ends_in_the_last_failure_with_its_code() {
        let r = run_plan(&[Method::Credentials, Method::TypeName], &mut |m| {
            unsupported(if m == Method::TypeName { 7 } else { 8 }, "no")
        });
        let Reauth::Failed(f) = r else { panic!() };
        assert_eq!((f.method, f.code), (Method::TypeName, 7));
        assert!(f
            .forge_note()
            .starts_with("approval failed on the desktop: "));
        assert!(f.forge_note().ends_with("; try again"));
        assert_eq!(f.audit()["method"], "type_name");
        assert_eq!(f.audit()["code"], 7);
        assert!(run_plan(&[], &mut |_| Attempt::Verified) != Reauth::Verified(Method::Consent));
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

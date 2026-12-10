//! The pairing key's protection (DPAPI) and what is said when it fails. Platform independent: the Win32 calls sit
//! behind [`DpapiApi`], so the decisions and the messages are tested with a mock.
//!
//! The usual cause of `CryptProtectData failed (5)` is a helper started from an elevated (administrator) shell:
//! the elevated token cannot use the user's DPAPI master key the way the normal one does. Every failure is written to
//! the audit with the context (elevation, session, profile, flags) and shown with the one action that fixes it.

use crate::audit::Audit;
use crate::config::KeyProtector;
use serde_json::{json, Value};
use std::sync::Arc;

/// The refusal for an elevated process (install, upgrade, pair, normal start).
pub const ELEVATED_MESSAGE: &str = "Run this from a normal (not administrator) PowerShell or by double-clicking; the helper stores its key with your account's encryption.";

pub const ERROR_ACCESS_DENIED: u32 = 5;
pub const ERROR_INVALID_DATA: u32 = 13;
pub const ERROR_NO_SUCH_LOGON_SESSION: u32 = 1312;
pub const NTE_BAD_KEY_STATE: u32 = 0x8009_000B;
pub const NTE_BAD_DATA: u32 = 0x8009_0005;
pub const NTE_BAD_KEY: u32 = 0x8009_0003;
pub const ERROR_DECRYPTION_FAILED: u32 = 1692;

/// `CRYPTPROTECT_UI_FORBIDDEN`: the only flag used, user scope (no `CRYPTPROTECT_LOCAL_MACHINE`).
pub const FLAG_UI_FORBIDDEN: u32 = 0x1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOp {
    Protect,
    Unprotect,
}

impl KeyOp {
    pub fn api(self) -> &'static str {
        match self {
            KeyOp::Protect => "CryptProtectData",
            KeyOp::Unprotect => "CryptUnprotectData",
        }
    }
}

/// How elevated the process token is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elevation {
    /// A limited or standard token (what the helper needs).
    Normal,
    /// An administrator's full token (`TokenElevation` set, or `TokenElevationTypeFull`).
    Elevated,
    /// The token could not be read; counts as elevated for refusals.
    Unknown,
}

impl Elevation {
    /// From the two token queries: `elevated` is `TokenIsElevated`, `type_full` is `TokenElevationType == Full`.
    pub fn from_token(elevated: Option<bool>, type_full: Option<bool>) -> Elevation {
        match (elevated, type_full) {
            (None, None) => Elevation::Unknown,
            (Some(false), Some(false) | None) | (None, Some(false)) => Elevation::Normal,
            _ => Elevation::Elevated,
        }
    }

    pub fn refuses(self) -> bool {
        self != Elevation::Normal
    }

    pub fn name(self) -> &'static str {
        match self {
            Elevation::Normal => "normal",
            Elevation::Elevated => "elevated",
            Elevation::Unknown => "unknown",
        }
    }
}

/// The refusal for an elevated or unreadable token, `Ok` otherwise.
pub fn refuse_elevated(e: Elevation) -> Result<(), String> {
    if e.refuses() {
        Err(ELEVATED_MESSAGE.into())
    } else {
        Ok(())
    }
}

/// What is known about the process when a DPAPI call fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DpapiContext {
    pub elevation: Elevation,
    pub session_id: Option<u32>,
    /// Is the user's registry hive (`HKEY_USERS\<sid>`) loaded? `None`: not known.
    pub profile_loaded: Option<bool>,
    pub flags: u32,
    /// The process token: kind, restriction, integrity level and whether the calling thread impersonates.
    pub token: TokenInfo,
    /// Can the user's DPAPI master key folder (`%APPDATA%\Microsoft\Protect\<sid>`) be listed? `None`: not known.
    pub master_key_dir_readable: Option<bool>,
}

/// What a token query says (all `None`/default when the query failed).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TokenInfo {
    /// `"primary"` or `"impersonation"` (`TokenType` of the process token).
    pub kind: Option<&'static str>,
    /// `IsTokenRestricted` (a filtered, sandboxed token).
    pub restricted: Option<bool>,
    /// The mandatory integrity level as a name: `low`, `medium`, `high`, `system`, ...
    pub integrity: Option<&'static str>,
    /// The calling thread has its own (impersonation) token.
    pub thread_impersonating: bool,
}

/// The integrity level name of a mandatory-label RID.
pub fn integrity_name(rid: u32) -> &'static str {
    match rid {
        0x0000 => "untrusted",
        0x1000 => "low",
        0x2000 => "medium",
        0x2100 => "medium-plus",
        0x3000 => "high",
        0x4000 => "system",
        0x5000 => "protected",
        _ => "other",
    }
}

/// The two DPAPI calls and the context, as the Windows layer provides them (mocked in tests). Errors are Win32 codes.
pub trait DpapiApi: Send + Sync {
    fn protect(&self, clear: &[u8], flags: u32) -> Result<Vec<u8>, u32>;
    fn unprotect(&self, blob: &[u8], flags: u32) -> Result<Vec<u8>, u32>;
    fn context(&self, flags: u32) -> DpapiContext;
}

/// The message for a failed call: what happened, and the action that fixes it.
pub fn explain(op: KeyOp, code: u32, ctx: &DpapiContext) -> String {
    let head = format!("{} failed ({code})", op.api());
    let action = match (op, code) {
        (_, ERROR_ACCESS_DENIED) => {
            if ctx.token.restricted == Some(true) || ctx.token.thread_impersonating {
                "access denied: this process runs with a restricted or impersonating token, which can't use your DPAPI key. Start the helper from your normal desktop (double-click it, or sign out and in so the Run entry starts it), not from a sandboxed or elevated tool.".into()
            } else if ctx.master_key_dir_readable == Some(false) {
                "access denied: your DPAPI master key folder (%APPDATA%\\Microsoft\\Protect\\<your SID>) can't be read. Its permissions are damaged or the profile is broken; sign out and in again, and if that does not help, repair the profile (an administrator can reset the folder's permissions to the account and SYSTEM). Nothing was saved.".into()
            } else if ctx.elevation.refuses() {
                format!("access denied: this helper runs elevated (administrator). {ELEVATED_MESSAGE}")
            } else if ctx.profile_loaded == Some(false) {
                "access denied: your user profile is not loaded in this session. Sign out and in again (or run the helper from your own desktop session, not a service or scheduled task), then pair again.".into()
            } else {
                "access denied by Windows. Check that the helper runs as the user who installed it, from a normal (not administrator) shell, in your own signed-in session; then pair again.".into()
            }
        }
        (_, ERROR_NO_SUCH_LOGON_SESSION) => {
            "your sign-in session has no usable encryption key. Sign out and in again, then pair again.".into()
        }
        (KeyOp::Unprotect, ERROR_INVALID_DATA | NTE_BAD_KEY_STATE | NTE_BAD_DATA | NTE_BAD_KEY | ERROR_DECRYPTION_FAILED) => {
            "the stored key can't be read: it was encrypted for another account, or your Windows password was reset or the profile was recreated. Pair again with a new key from Forge (Pair again in the tray menu).".into()
        }
        (KeyOp::Protect, _) => "Windows could not encrypt the key for your account; nothing was saved. Try again from a normal (not administrator) shell.".into(),
        (KeyOp::Unprotect, _) => "the stored key can't be decrypted. Pair again with a new key from Forge (Pair again in the tray menu).".into(),
    };
    format!("{head}: {action}")
}

/// The audit fields of a failure.
pub fn audit_fields(op: KeyOp, code: u32, ctx: &DpapiContext) -> Value {
    json!({
        "api": op.api(),
        "code": code,
        "elevation": ctx.elevation.name(),
        "session_id": ctx.session_id,
        "profile_loaded": ctx.profile_loaded,
        "flags": ctx.flags,
        "flag_names": flag_names(ctx.flags),
        "scope": "user",
        "token_type": ctx.token.kind,
        "token_restricted": ctx.token.restricted,
        "integrity": ctx.token.integrity,
        "thread_impersonating": ctx.token.thread_impersonating,
        "master_key_dir_readable": ctx.master_key_dir_readable,
        "message": explain(op, code, ctx),
    })
}

fn flag_names(flags: u32) -> Vec<&'static str> {
    let mut v = vec![];
    if flags & FLAG_UI_FORBIDDEN != 0 {
        v.push("CRYPTPROTECT_UI_FORBIDDEN");
    }
    if flags & 0x4 != 0 {
        v.push("CRYPTPROTECT_LOCAL_MACHINE");
    }
    v
}

/// The [`KeyProtector`] over a [`DpapiApi`]: failures are explained, and audited when an audit is given.
pub struct DpapiProtector<A: DpapiApi> {
    api: A,
    audit: Option<Arc<dyn Audit>>,
}

impl<A: DpapiApi> DpapiProtector<A> {
    pub fn new(api: A, audit: Option<Arc<dyn Audit>>) -> Self {
        DpapiProtector { api, audit }
    }

    fn fail(&self, op: KeyOp, code: u32) -> String {
        let ctx = self.api.context(FLAG_UI_FORBIDDEN);
        if let Some(a) = &self.audit {
            a.record("dpapi_failed", audit_fields(op, code, &ctx));
        }
        explain(op, code, &ctx)
    }
}

impl<A: DpapiApi> KeyProtector for DpapiProtector<A> {
    fn protect(&self, clear: &[u8]) -> Result<Vec<u8>, String> {
        self.api
            .protect(clear, FLAG_UI_FORBIDDEN)
            .map_err(|c| self.fail(KeyOp::Protect, c))
    }

    fn unprotect(&self, blob: &[u8]) -> Result<Vec<u8>, String> {
        self.api
            .unprotect(blob, FLAG_UI_FORBIDDEN)
            .map_err(|c| self.fail(KeyOp::Unprotect, c))
    }
}

/// Whether the helper holds a usable pairing key, as the tray shows it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PairState {
    #[default]
    Paired,
    NotPaired(String),
}

impl PairState {
    pub fn is_paired(&self) -> bool {
        matches!(self, PairState::Paired)
    }

    /// The disabled status line at the top of the tray menu, if any.
    pub fn status_line(&self) -> Option<String> {
        match self {
            PairState::Paired => None,
            PairState::NotPaired(why) => {
                let short: String = why.chars().take(70).collect();
                Some(format!("Not paired: {short}"))
            }
        }
    }

    /// The text of the pairing menu item.
    pub fn menu_label(&self) -> &'static str {
        if self.is_paired() {
            "Pair with Forge..."
        } else {
            "Pair again..."
        }
    }

    /// The tray tooltip suffix.
    pub fn tip_suffix(&self) -> &'static str {
        if self.is_paired() {
            ""
        } else {
            ", NOT PAIRED"
        }
    }
}

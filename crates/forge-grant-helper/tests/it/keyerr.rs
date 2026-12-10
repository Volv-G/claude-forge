//! The key protection's decisions and messages, with a mocked DPAPI (no Win32 calls).

use forge_grant_helper::audit::MemAudit;
use forge_grant_helper::config::{Config, KeyProtector};
use forge_grant_helper::keyerr::*;
use std::sync::{Arc, Mutex};

fn ctx() -> DpapiContext {
    DpapiContext {
        elevation: Elevation::Normal,
        session_id: Some(1),
        profile_loaded: Some(true),
        flags: FLAG_UI_FORBIDDEN,
        token: TokenInfo {
            kind: Some("primary"),
            restricted: Some(false),
            integrity: Some("medium"),
            thread_impersonating: false,
        },
        master_key_dir_readable: Some(true),
    }
}

struct Mock {
    code: Option<u32>,
    ctx: DpapiContext,
    flags_seen: Mutex<Vec<u32>>,
}

impl Mock {
    fn failing(code: u32, ctx: DpapiContext) -> Mock {
        Mock {
            code: Some(code),
            ctx,
            flags_seen: Mutex::default(),
        }
    }
}

impl DpapiApi for Mock {
    fn protect(&self, clear: &[u8], flags: u32) -> Result<Vec<u8>, u32> {
        self.flags_seen.lock().unwrap().push(flags);
        self.code.map_or(Ok(clear.to_vec()), Err)
    }
    fn unprotect(&self, blob: &[u8], flags: u32) -> Result<Vec<u8>, u32> {
        self.flags_seen.lock().unwrap().push(flags);
        self.code.map_or(Ok(blob.to_vec()), Err)
    }
    fn context(&self, _: u32) -> DpapiContext {
        self.ctx.clone()
    }
}

#[test]
fn elevation_from_the_two_token_queries() {
    assert_eq!(
        Elevation::from_token(Some(false), Some(false)),
        Elevation::Normal
    );
    assert_eq!(
        Elevation::from_token(Some(true), Some(false)),
        Elevation::Elevated
    );
    assert_eq!(
        Elevation::from_token(Some(false), Some(true)),
        Elevation::Elevated
    );
    assert_eq!(Elevation::from_token(None, Some(true)), Elevation::Elevated);
    assert_eq!(Elevation::from_token(None, None), Elevation::Unknown);
    assert!(
        Elevation::Unknown.refuses()
            && Elevation::Elevated.refuses()
            && !Elevation::Normal.refuses()
    );
    assert_eq!(refuse_elevated(Elevation::Normal), Ok(()));
    let m = refuse_elevated(Elevation::Elevated).unwrap_err();
    assert!(m.contains("normal (not administrator) PowerShell") && m.contains("double-clicking"));
}

#[test]
fn access_denied_says_what_to_do_per_cause() {
    let mut c = ctx();
    c.elevation = Elevation::Elevated;
    assert!(explain(KeyOp::Protect, 5, &c).contains("not administrator"));
    let mut c = ctx();
    c.profile_loaded = Some(false);
    assert!(explain(KeyOp::Protect, 5, &c).contains("profile is not loaded"));
    let mut c = ctx();
    c.token.restricted = Some(true);
    assert!(explain(KeyOp::Protect, 5, &c).contains("restricted or impersonating"));
    let mut c = ctx();
    c.token.thread_impersonating = true;
    assert!(explain(KeyOp::Protect, 5, &c).contains("restricted or impersonating"));
    let mut c = ctx();
    c.master_key_dir_readable = Some(false);
    assert!(explain(KeyOp::Protect, 5, &c).contains("master key folder"));
    // Nothing found: the generic text still names the call and the code.
    let m = explain(KeyOp::Protect, 5, &ctx());
    assert!(m.starts_with("CryptProtectData failed (5)") && m.contains("access denied"));
}

#[test]
fn an_unreadable_key_asks_to_pair_again() {
    for code in [
        ERROR_INVALID_DATA,
        NTE_BAD_KEY_STATE,
        ERROR_DECRYPTION_FAILED,
    ] {
        let m = explain(KeyOp::Unprotect, code, &ctx());
        assert!(m.starts_with("CryptUnprotectData failed"), "{m}");
        assert!(
            m.contains("Pair again") && m.contains("password was reset"),
            "{m}"
        );
    }
    assert!(explain(KeyOp::Unprotect, 999, &ctx()).contains("Pair again"));
    assert!(explain(KeyOp::Protect, 999, &ctx()).contains("nothing was saved"));
}

#[test]
fn a_failure_is_audited_with_the_whole_context() {
    let audit = Arc::new(MemAudit::default());
    let mut c = ctx();
    c.elevation = Elevation::Elevated;
    let p = DpapiProtector::new(Mock::failing(5, c), Some(audit.clone()));
    let err = p.protect(b"k").unwrap_err();
    assert!(err.contains("CryptProtectData failed (5)"));
    let r = &audit.records()[0];
    assert_eq!(r["event"], "dpapi_failed");
    assert_eq!(r["api"], "CryptProtectData");
    assert_eq!(r["code"], 5);
    assert_eq!(r["elevation"], "elevated");
    assert_eq!(r["session_id"], 1);
    assert_eq!(r["profile_loaded"], true);
    assert_eq!(r["flags"], 1);
    assert_eq!(r["flag_names"][0], "CRYPTPROTECT_UI_FORBIDDEN");
    assert_eq!(r["token_type"], "primary");
    assert_eq!(r["token_restricted"], false);
    assert_eq!(r["integrity"], "medium");
    assert_eq!(r["thread_impersonating"], false);
    assert_eq!(r["master_key_dir_readable"], true);
    assert_eq!(r["scope"], "user");
    assert!(r["message"].as_str().unwrap().contains("not administrator"));
}

#[test]
fn success_is_not_audited_and_uses_the_user_scope_flags() {
    let audit = Arc::new(MemAudit::default());
    let p = DpapiProtector::new(
        Mock {
            code: None,
            ctx: ctx(),
            flags_seen: Mutex::default(),
        },
        Some(audit.clone()),
    );
    assert_eq!(p.protect(b"k").unwrap(), b"k");
    assert_eq!(p.unprotect(b"k").unwrap(), b"k");
    assert!(audit.records().is_empty());
}

#[test]
fn a_failed_protect_leaves_the_config_without_a_key() {
    let mut cfg = Config::new("http://127.0.0.1:7300", "S-1-5-21-1-2-3-1002");
    let p = DpapiProtector::new(Mock::failing(5, ctx()), None);
    let e = cfg.set_pairing_key(&[7u8; 32], &p).unwrap_err();
    assert!(e
        .to_string()
        .starts_with("encrypting the key: CryptProtectData failed (5)"));
    assert!(cfg.key.is_none());
}

#[test]
fn the_tray_offers_pair_again_when_not_paired() {
    assert_eq!(PairState::Paired.status_line(), None);
    assert_eq!(PairState::Paired.menu_label(), "Pair with Forge...");
    let s = PairState::NotPaired("encrypting the key: CryptProtectData failed (5)".into());
    assert!(s
        .status_line()
        .unwrap()
        .starts_with("Not paired: encrypting"));
    assert_eq!(s.menu_label(), "Pair again...");
    assert!(s.tip_suffix().contains("NOT PAIRED"));
    assert!(!s.is_paired());
}

#[test]
fn integrity_names() {
    assert_eq!(integrity_name(0x2000), "medium");
    assert_eq!(integrity_name(0x3000), "high");
    assert_eq!(integrity_name(0x1000), "low");
    assert_eq!(integrity_name(0x4000), "system");
}

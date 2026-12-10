//! DPAPI (user scope) for the pairing key in the config (7.6). The raw calls only; the messages, the audit record and
//! the decisions are in [`crate::keyerr`].

use super::install::{elevation, session_id, token_info};
use super::{acl::current_user, registry};
use crate::audit::Audit;
use crate::config::KeyProtector;
use crate::keyerr::{DpapiApi, DpapiContext, DpapiProtector};
use std::sync::Arc;
use windows_sys::Win32::Foundation::{GetLastError, LocalFree};
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB,
};

/// The real Win32 calls.
pub struct WinDpapi;

fn blob(b: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: b.len() as u32,
        pbData: b.as_ptr() as *mut u8,
    }
}

fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
    unsafe { LocalFree(out.pbData as _) };
    v
}

impl DpapiApi for WinDpapi {
    fn protect(&self, clear: &[u8], flags: u32) -> Result<Vec<u8>, u32> {
        let input = blob(clear);
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                flags,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(unsafe { GetLastError() });
        }
        Ok(take(out))
    }

    fn unprotect(&self, b: &[u8], flags: u32) -> Result<Vec<u8>, u32> {
        let input = blob(b);
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                flags,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(unsafe { GetLastError() });
        }
        Ok(take(out))
    }

    fn context(&self, flags: u32) -> DpapiContext {
        let sid = current_user().ok().map(|s| s.string());
        // The master keys live in %APPDATA%\Microsoft\Protect\<sid>; a folder the user can't list is the usual
        // cause of "access denied" for a normal, non-elevated process.
        let master_key_dir_readable = sid.as_ref().and_then(|s| {
            let appdata = std::env::var_os("APPDATA")?;
            let dir = std::path::Path::new(&appdata)
                .join("Microsoft")
                .join("Protect")
                .join(s);
            match std::fs::read_dir(&dir) {
                Ok(_) => Some(true),
                // No folder yet (first use) is not a denial.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(_) => Some(false),
            }
        });
        DpapiContext {
            elevation: elevation(),
            session_id: session_id(),
            profile_loaded: sid.as_ref().map(|s| registry::user_hive_loaded(s)),
            flags,
            token: token_info(),
            master_key_dir_readable,
        }
    }
}

/// The key protector of the helper: DPAPI with explained, audited failures.
pub struct Dpapi(DpapiProtector<WinDpapi>);

impl Dpapi {
    /// Failures are explained but not audited (no audit available).
    pub fn new() -> Dpapi {
        Dpapi(DpapiProtector::new(WinDpapi, None))
    }

    /// Failures are also written to `audit` (`dpapi_failed`, with the elevation, session, profile and flags).
    pub fn with_audit(audit: Arc<dyn Audit>) -> Dpapi {
        Dpapi(DpapiProtector::new(WinDpapi, Some(audit)))
    }
}

impl Default for Dpapi {
    fn default() -> Self {
        Dpapi::new()
    }
}

impl KeyProtector for Dpapi {
    fn protect(&self, clear: &[u8]) -> Result<Vec<u8>, String> {
        self.0.protect(clear)
    }

    fn unprotect(&self, b: &[u8]) -> Result<Vec<u8>, String> {
        self.0.unprotect(b)
    }
}

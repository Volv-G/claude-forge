//! The Windows layer (compiled on Windows only): the real [`crate::security::Security`] backend, DPAPI, the
//! self-check's ACL reader, the TaskDialog approval dialog, re-authentication and the tray.
//!
//! Everything here is a thin shell around Win32 calls; the decisions are in the platform-independent modules and are
//! tested against fakes. These calls are exercised by the ignored suites (`tests/win_acl.rs`, run with
//! `FORGE_GRANT_WIN_TESTS=1`; the ownership suite additionally elevated with `FORGE_GRANT_ADMIN_TESTS=1`) and by the
//! interactive checks in the design's "As built" notes.

pub mod acl;
pub mod consent;
pub mod dialog;
pub mod dpapi;
pub mod install;
pub mod known;
pub mod pairing;
pub mod process;
pub mod reauth;
pub mod registry;
pub mod relaunch;
pub mod repair;
pub mod security;
pub mod selfcheck;
pub mod tray;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};

/// UTF-16, NUL-terminated.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// UTF-16 up to the first NUL.
pub fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

/// A NUL-terminated wide string at `p`.
///
/// # Safety
/// `p` must point to a valid NUL-terminated UTF-16 string.
pub unsafe fn from_pwstr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut n = 0;
    while *p.add(n) != 0 {
        n += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
}

/// `\\?\C:\...` form of an absolute drive path (long paths, no `.`/`..` processing by Win32).
pub fn long(path: &str) -> String {
    if path.starts_with("\\\\?\\") {
        path.to_string()
    } else {
        format!("\\\\?\\{path}")
    }
}

/// An owned kernel handle.
pub struct Handle(pub HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        if self.0 != INVALID_HANDLE_VALUE && !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// Is this a Remote Desktop session? Windows Hello can't verify there, so the password prompt is used first.
pub fn is_remote_session() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

/// The session kind the re-authentication plans for.
pub fn session() -> crate::reauth::Session {
    if is_remote_session() {
        crate::reauth::Session::Remote
    } else {
        crate::reauth::Session::Console
    }
}

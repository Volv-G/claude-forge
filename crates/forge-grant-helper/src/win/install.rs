//! The Windows side of `install`: elevation, the account lookup and the HKCU Run entry.

use super::acl::{current_user, Sid};
use super::{registry, wide, Handle};
use crate::install::{InstallPlatform, RunEntry};
use crate::keyerr::{integrity_name, Elevation, TokenInfo};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Security::{
    GetTokenInformation, LookupAccountNameW, TokenElevation, TokenElevationType, TokenSessionId,
    SID_NAME_USE, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

pub struct WinPlatform;

/// The process token's elevation: `TokenElevation` and `TokenElevationType == Full`, both asked of the process's own
/// token. A token that can't be read is `Unknown`, which refuses like an elevated one.
pub fn elevation() -> Elevation {
    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Elevation::Unknown;
    }
    let token = Handle(token);
    let mut e = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut ret = 0u32;
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            TokenElevation,
            &mut e as *mut _ as *mut _,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret,
        )
    } != 0;
    let mut ty: i32 = 0;
    let ok_ty = unsafe {
        GetTokenInformation(
            token.0,
            TokenElevationType,
            &mut ty as *mut _ as *mut _,
            std::mem::size_of::<i32>() as u32,
            &mut ret,
        )
    } != 0;
    Elevation::from_token(
        ok.then_some(e.TokenIsElevated != 0),
        // TokenElevationTypeFull = 2
        ok_ty.then_some(ty == 2),
    )
}

/// The terminal-services session id of the process token (`None` when unreadable).
pub fn session_id() -> Option<u32> {
    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let token = Handle(token);
    let mut id = 0u32;
    let mut ret = 0u32;
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            TokenSessionId,
            &mut id as *mut _ as *mut _,
            std::mem::size_of::<u32>() as u32,
            &mut ret,
        )
    };
    (ok != 0).then_some(id)
}

/// Kind, restriction and integrity level of the process token, and whether this thread impersonates.
pub fn token_info() -> TokenInfo {
    use windows_sys::Win32::Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, IsTokenRestricted, TokenIntegrityLevel,
        TokenType, TOKEN_MANDATORY_LABEL,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};
    let mut info = TokenInfo::default();
    let mut t: HANDLE = std::ptr::null_mut();
    if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut t) } != 0 {
        info.thread_impersonating = true;
        drop(Handle(t));
    }
    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return info;
    }
    let token = Handle(token);
    info.restricted = Some(unsafe { IsTokenRestricted(token.0) } != 0);
    let mut ty: i32 = 0;
    let mut ret = 0u32;
    if unsafe {
        GetTokenInformation(
            token.0,
            TokenType,
            &mut ty as *mut _ as *mut _,
            std::mem::size_of::<i32>() as u32,
            &mut ret,
        )
    } != 0
    {
        info.kind = Some(if ty == 1 { "primary" } else { "impersonation" });
    }
    let mut len = 0u32;
    unsafe {
        GetTokenInformation(
            token.0,
            TokenIntegrityLevel,
            std::ptr::null_mut(),
            0,
            &mut len,
        )
    };
    if len > 0 {
        let mut buf = vec![0u8; len as usize];
        if unsafe {
            GetTokenInformation(
                token.0,
                TokenIntegrityLevel,
                buf.as_mut_ptr() as _,
                len,
                &mut len,
            )
        } != 0
        {
            let label = unsafe { &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL) };
            let sid = label.Label.Sid;
            let n = unsafe { *GetSidSubAuthorityCount(sid) };
            if n > 0 {
                let rid = unsafe { *GetSidSubAuthority(sid, (n - 1) as u32) };
                info.integrity = Some(integrity_name(rid));
            }
        }
    }
    info
}

impl InstallPlatform for WinPlatform {
    fn is_elevated(&self) -> bool {
        elevation().refuses()
    }

    fn user_name(&self) -> String {
        std::env::var("USERNAME").unwrap_or_default()
    }

    fn user_sid(&self) -> String {
        current_user().map(|s| s.string()).unwrap_or_default()
    }

    fn computer_name(&self) -> String {
        std::env::var("COMPUTERNAME").unwrap_or_default()
    }

    fn account_sid(&self, account: &str) -> Result<String, String> {
        let name = wide(account);
        let (mut sid_len, mut dom_len) = (0u32, 0u32);
        let mut kind: SID_NAME_USE = 0;
        unsafe {
            LookupAccountNameW(
                std::ptr::null(),
                name.as_ptr(),
                std::ptr::null_mut(),
                &mut sid_len,
                std::ptr::null_mut(),
                &mut dom_len,
                &mut kind,
            )
        };
        if sid_len == 0 {
            return Err("no such account".into());
        }
        let mut sid = vec![0u8; sid_len as usize];
        let mut dom = vec![0u16; dom_len.max(1) as usize];
        let ok = unsafe {
            LookupAccountNameW(
                std::ptr::null(),
                name.as_ptr(),
                sid.as_mut_ptr() as *mut _,
                &mut sid_len,
                dom.as_mut_ptr(),
                &mut dom_len,
                &mut kind,
            )
        };
        if ok == 0 {
            return Err("no such account".into());
        }
        Ok(Sid(sid).string())
    }
}

pub struct WinRunEntry;

impl RunEntry for WinRunEntry {
    fn get(&self) -> Option<String> {
        registry::get_string(registry::RUN_KEY, registry::RUN_VALUE)
    }
    fn set(&self, command: &str) -> bool {
        registry::set_string(registry::RUN_KEY, registry::RUN_VALUE, command)
    }
    fn delete(&self) -> bool {
        registry::delete_value(registry::RUN_KEY, registry::RUN_VALUE)
    }
}

/// One line from stdin with the console echo switched off (a key pasted into a terminal stays out of the scrollback).
/// Without a console (piped input) it is a plain line read.
pub fn read_secret_line() -> String {
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_ECHO_INPUT, STD_INPUT_HANDLE,
    };
    let h = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    let mut mode = 0u32;
    let console = unsafe { GetConsoleMode(h, &mut mode) } != 0;
    if console {
        unsafe { SetConsoleMode(h, mode & !ENABLE_ECHO_INPUT) };
    }
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    if console {
        unsafe { SetConsoleMode(h, mode) };
        println!();
    }
    line.trim().to_string()
}

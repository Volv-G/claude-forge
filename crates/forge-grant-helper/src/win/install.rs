//! The Windows side of `install`: elevation, the account lookup and the HKCU Run entry.

use super::acl::{current_user, Sid};
use super::{registry, wide, Handle};
use crate::install::{InstallPlatform, RunEntry};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Security::{
    GetTokenInformation, LookupAccountNameW, TokenElevation, SID_NAME_USE, TOKEN_ELEVATION,
    TOKEN_QUERY,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

pub struct WinPlatform;

impl InstallPlatform for WinPlatform {
    fn is_elevated(&self) -> bool {
        let mut token: HANDLE = std::ptr::null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return true;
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
        };
        ok == 0 || e.TokenIsElevated != 0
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

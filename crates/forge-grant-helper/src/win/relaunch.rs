//! Restart an elevated helper as the interactive user: the token of the desktop shell (Explorer) is duplicated and the
//! helper is started with it (`CreateProcessWithTokenW`). No password and no scheduled task; it works for an
//! administrator whose elevated token has `SeImpersonatePrivilege`. When Explorer belongs to another user (the UAC
//! prompt took another administrator's credentials) nothing is started: the helper must run as the user who approves.

use super::acl::sid_string;
use super::Handle;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Security::{
    DuplicateTokenEx, GetTokenInformation, SecurityImpersonation, TokenPrimary, TokenUser,
    TOKEN_ALL_ACCESS, TOKEN_DUPLICATE, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessWithTokenW, GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};

fn token_user(token: HANDLE) -> Option<String> {
    let mut len = 0u32;
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len) };
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    if unsafe { GetTokenInformation(token, TokenUser, buf.as_mut_ptr() as _, len, &mut len) } == 0 {
        return None;
    }
    let tu = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    Some(sid_string(tu.User.Sid))
}

/// The shell's token, when the shell runs as the same user as this process.
fn shell_token() -> Result<Handle, String> {
    let hwnd = unsafe { GetShellWindow() };
    if hwnd.is_null() {
        return Err("no desktop shell is running".into());
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    let proc = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if proc.is_null() {
        return Err("the desktop shell's process can't be opened".into());
    }
    let proc = Handle(proc);
    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(proc.0, TOKEN_DUPLICATE | TOKEN_QUERY, &mut token) } == 0 {
        return Err("the desktop shell's token can't be opened".into());
    }
    let token = Handle(token);
    let mut mine: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut mine) } == 0 {
        return Err("this process's token can't be read".into());
    }
    let mine = Handle(mine);
    if token_user(token.0).is_none() || token_user(token.0) != token_user(mine.0) {
        return Err("the desktop shell runs as another user".into());
    }
    Ok(token)
}

/// Is there a shell of this user to borrow the normal token from?
pub fn can_relaunch() -> bool {
    shell_token().is_ok()
}

/// Start this executable with `args` as the shell's user. The caller exits afterwards.
pub fn relaunch(args: &[String]) -> Result<(), String> {
    let shell = shell_token()?;
    let mut primary: HANDLE = std::ptr::null_mut();
    if unsafe {
        DuplicateTokenEx(
            shell.0,
            TOKEN_ALL_ACCESS,
            std::ptr::null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut primary,
        )
    } == 0
    {
        return Err("the shell's token can't be duplicated".into());
    }
    let primary = Handle(primary);
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe_s = exe.to_string_lossy().trim_start_matches(r"\?\").to_string();
    let mut cmd = crate::relaunch::quote_arg(&exe_s);
    for a in args {
        cmd.push(' ');
        cmd.push_str(&crate::relaunch::quote_arg(a));
    }
    let (app, mut cmdline) = (super::wide(&exe_s), super::wide(&cmd));
    let si = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..unsafe { std::mem::zeroed() }
    };
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        CreateProcessWithTokenW(
            primary.0,
            0,
            app.as_ptr(),
            cmdline.as_mut_ptr(),
            0,
            std::ptr::null(),
            std::ptr::null(),
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        return Err(format!("CreateProcessWithTokenW failed ({code})"));
    }
    drop(Handle(pi.hProcess));
    drop(Handle(pi.hThread));
    Ok(())
}

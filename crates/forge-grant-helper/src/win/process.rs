//! Stopping the running helper for an upgrade: by the PID it wrote into its own folder (never by image name), after
//! checking that this PID still runs the installed binary, first politely through a named event (the helper then
//! revokes everything and exits as with Quit), then, if it does not leave in time, by terminating that one process.

use super::{wide, Handle};
use std::path::Path;
use std::time::Duration;
use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    CreateEventW, OpenEventW, OpenMutexW, OpenProcess, QueryFullProcessImageNameW, SetEvent, TerminateProcess,
    WaitForSingleObject, INFINITE, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};

const SYNCHRONIZE: u32 = 0x0010_0000;
const EVENT_MODIFY_STATE: u32 = 0x0002;
const STOP_EVENT: &str = "Local\\ClaudeForgeGrantHelperStop";

/// In the running helper: call `on_stop` (once) when an upgrade asks it to stop. Runs on its own thread.
pub fn listen_for_stop(on_stop: impl FnOnce() + Send + 'static) {
    let name = wide(STOP_EVENT);
    // A manual-reset, initially unsignalled event; the default DACL lets only this user (and admins) open it.
    let h = unsafe { CreateEventW(std::ptr::null(), 1, 0, name.as_ptr()) };
    if h.is_null() {
        return;
    }
    // The handle lives as long as the process (a raw pointer can't move into the thread, its value can).
    let raw = h as usize;
    std::thread::spawn(move || {
        if unsafe { WaitForSingleObject(raw as _, INFINITE) } == WAIT_OBJECT_0 {
            on_stop();
        }
    });
}

fn image_path(pid: u32) -> Option<String> {
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        return None;
    }
    let h = Handle(h);
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    (unsafe { QueryFullProcessImageNameW(h.0, 0, buf.as_mut_ptr(), &mut len) } != 0)
        .then(|| String::from_utf16_lossy(&buf[..len as usize]))
}

/// Is `pid` a live process running `exe`?
pub fn runs_binary(pid: u32, exe: &Path) -> bool {
    image_path(pid).is_some_and(|p| {
        p.trim_end_matches('\\')
            .eq_ignore_ascii_case(exe.to_string_lossy().trim_end_matches('\\'))
    })
}

/// Stop the helper with this PID, which must run `exe`. `Ok(false)`: it was not running (nothing to stop).
pub fn stop_helper(pid: u32, exe: &Path, grace: Duration) -> Result<bool, String> {
    if !runs_binary(pid, exe) {
        return Ok(false);
    }
    let wait = unsafe { OpenProcess(SYNCHRONIZE | PROCESS_TERMINATE, 0, pid) };
    if wait.is_null() {
        return Err(format!("can't open the running helper (PID {pid})"));
    }
    let wait = Handle(wait);
    let name = wide(STOP_EVENT);
    let ev = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
    if !ev.is_null() {
        let ev = Handle(ev);
        unsafe { SetEvent(ev.0) };
    }
    let ms = grace.as_millis().min(u32::MAX as u128) as u32;
    match unsafe { WaitForSingleObject(wait.0, ms) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => {
            // It did not leave: the PID was checked a moment ago, end exactly this process.
            if unsafe { TerminateProcess(wait.0, 1) } == 0 {
                return Err(format!("can't stop the running helper (PID {pid})"));
            }
            unsafe { WaitForSingleObject(wait.0, 10_000) };
            Ok(true)
        }
        _ => Err(format!("waiting for the helper (PID {pid}) failed")),
    }
}

/// Is a helper of this user session running (is the single-instance mutex held)? Works for every version, also for
/// helpers that write no PID file.
pub fn helper_running() -> bool {
    let name = wide("Local\\ClaudeForgeGrantHelper");
    let h = unsafe { OpenMutexW(SYNCHRONIZE, 0, name.as_ptr()) };
    if h.is_null() {
        return false;
    }
    drop(Handle(h));
    true
}

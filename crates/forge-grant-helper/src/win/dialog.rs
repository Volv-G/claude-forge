//! The approval dialog: a Win32 TaskDialog (design 7.2, 6.5), topmost, in the user's session.
//!
//! - plain text only: created **without** `TDF_ENABLE_HYPERLINKS`;
//! - the Approve buttons are disabled for 1.5 s after the dialog appears and after any focus change (a timer
//!   callback watches the foreground window);
//! - the default button is "Later": Enter and Esc close the dialog without deciding;
//! - the durations are radio buttons.
//!
//! `TaskDialogIndirect` exists only in comctl32 v6 (the manifest of `build.rs`); it is looked up at run time so that
//! binaries without the manifest (the test binaries) still load. Without it the dialog says nothing was decided.

use super::wide;
use crate::dialog::{Decision, Prompt};
use chrono::Utc;
use forge_grants::limits::describe_duration;
use std::time::{Duration, Instant};
use windows_sys::core::HRESULT;
use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, WPARAM};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::Controls::{
    TASKDIALOGCONFIG, TASKDIALOGCONFIG_0, TASKDIALOGCONFIG_1, TASKDIALOG_BUTTON,
    TDF_ALLOW_DIALOG_CANCELLATION, TDF_CALLBACK_TIMER, TDF_SIZE_TO_CONTENT, TDM_ENABLE_BUTTON,
    TDN_CREATED, TDN_TIMER,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, MessageBoxW, SendMessageW, SetWindowPos, HWND_TOPMOST, IDYES,
    MB_DEFBUTTON2, MB_ICONWARNING, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, SWP_NOMOVE, SWP_NOSIZE,
};

const ID_APPROVE: i32 = 1001;
const ID_RUN_ONLY: i32 = 1002;
const ID_DENY: i32 = 1003;
const ID_LATER: i32 = 1004;
const RADIO_BASE: i32 = 2000;
/// The Approve buttons stay disabled this long after the dialog appears or regains focus.
const ARM_DELAY: Duration = Duration::from_millis(1500);

type TaskDialogIndirectFn =
    unsafe extern "system" fn(*const TASKDIALOGCONFIG, *mut i32, *mut i32, *mut BOOL) -> HRESULT;

struct Guard {
    created: Instant,
    focused_since: Option<Instant>,
    enabled: bool,
    run_only: bool,
}

unsafe extern "system" fn callback(
    hwnd: HWND,
    msg: i32,
    wparam: WPARAM,
    _lparam: LPARAM,
    data: isize,
) -> HRESULT {
    let g = &mut *(data as *mut Guard);
    match msg {
        TDN_CREATED => {
            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
            set_approve(hwnd, g, false);
            g.created = Instant::now();
            g.focused_since = None;
        }
        TDN_TIMER => {
            let _ = wparam;
            let foreground = GetForegroundWindow() == hwnd;
            if !foreground {
                g.focused_since = None;
                set_approve(hwnd, g, false);
            } else {
                let since = *g.focused_since.get_or_insert_with(Instant::now);
                let armed = since.elapsed() >= ARM_DELAY && g.created.elapsed() >= ARM_DELAY;
                set_approve(hwnd, g, armed);
            }
        }
        _ => {}
    }
    0
}

unsafe fn set_approve(hwnd: HWND, g: &mut Guard, on: bool) {
    if g.enabled == on {
        return;
    }
    g.enabled = on;
    SendMessageW(
        hwnd,
        TDM_ENABLE_BUTTON as u32,
        ID_APPROVE as WPARAM,
        on as LPARAM,
    );
    if g.run_only {
        SendMessageW(
            hwnd,
            TDM_ENABLE_BUTTON as u32,
            ID_RUN_ONLY as WPARAM,
            on as LPARAM,
        );
    }
}

fn task_dialog() -> Option<TaskDialogIndirectFn> {
    let lib = unsafe { LoadLibraryW(wide("comctl32.dll").as_ptr()) };
    if lib.is_null() {
        return None;
    }
    let f = unsafe { GetProcAddress(lib, b"TaskDialogIndirect\0".as_ptr()) }?;
    Some(unsafe { std::mem::transmute::<_, TaskDialogIndirectFn>(f) })
}

/// Show the approval dialog and wait for the answer.
pub fn decide(p: &Prompt) -> Decision {
    let Some(td) = task_dialog() else {
        return Decision::Later;
    };
    let title = wide("Claude Forge grant helper");
    let instruction = wide(&p.title);
    let content = wide(&p.text(Utc::now()));
    let approve_label = wide("Approve");
    let run_label = wide(&format!(
        "Approve for this run only (at most {})",
        describe_duration(p.run_only_s)
    ));
    let deny_label = wide("Deny");
    let later_label = wide("Later");
    let mut buttons = vec![TASKDIALOG_BUTTON {
        nButtonID: ID_APPROVE,
        pszButtonText: approve_label.as_ptr(),
    }];
    if p.allow_run_only {
        buttons.push(TASKDIALOG_BUTTON {
            nButtonID: ID_RUN_ONLY,
            pszButtonText: run_label.as_ptr(),
        });
    }
    buttons.push(TASKDIALOG_BUTTON {
        nButtonID: ID_DENY,
        pszButtonText: deny_label.as_ptr(),
    });
    buttons.push(TASKDIALOG_BUTTON {
        nButtonID: ID_LATER,
        pszButtonText: later_label.as_ptr(),
    });
    let radio_labels: Vec<Vec<u16>> = p
        .durations_s
        .iter()
        .map(|d| wide(&describe_duration(*d)))
        .collect();
    let radios: Vec<TASKDIALOG_BUTTON> = radio_labels
        .iter()
        .enumerate()
        .map(|(i, l)| TASKDIALOG_BUTTON {
            nButtonID: RADIO_BASE + i as i32,
            pszButtonText: l.as_ptr(),
        })
        .collect();
    let default_radio = p
        .durations_s
        .iter()
        .position(|d| *d == p.default_s)
        .unwrap_or(0) as i32;
    let mut guard = Guard {
        created: Instant::now(),
        focused_since: None,
        enabled: true,
        run_only: p.allow_run_only,
    };
    let cfg = TASKDIALOGCONFIG {
        cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: std::ptr::null_mut(),
        hInstance: std::ptr::null_mut(),
        // No TDF_ENABLE_HYPERLINKS: everything is plain text.
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_CALLBACK_TIMER | TDF_SIZE_TO_CONTENT,
        dwCommonButtons: 0,
        pszWindowTitle: title.as_ptr(),
        Anonymous1: TASKDIALOGCONFIG_0 {
            pszMainIcon: std::ptr::null(),
        },
        pszMainInstruction: instruction.as_ptr(),
        pszContent: content.as_ptr(),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: ID_LATER,
        cRadioButtons: radios.len() as u32,
        pRadioButtons: radios.as_ptr(),
        nDefaultRadioButton: RADIO_BASE + default_radio,
        pszVerificationText: std::ptr::null(),
        pszExpandedInformation: std::ptr::null(),
        pszExpandedControlText: std::ptr::null(),
        pszCollapsedControlText: std::ptr::null(),
        Anonymous2: TASKDIALOGCONFIG_1 {
            pszFooterIcon: std::ptr::null(),
        },
        pszFooter: std::ptr::null(),
        pfCallback: Some(callback),
        lpCallbackData: &mut guard as *mut Guard as isize,
        cxWidth: 0,
    };
    let mut button = 0i32;
    let mut radio = 0i32;
    let hr = unsafe { td(&cfg, &mut button, &mut radio, std::ptr::null_mut()) };
    if hr != 0 {
        return Decision::Later;
    }
    let idx = (radio - RADIO_BASE).max(0) as usize;
    match button {
        ID_APPROVE => Decision::Approve {
            duration_s: p.durations_s.get(idx).copied().unwrap_or(p.default_s),
            run_only: false,
        },
        ID_RUN_ONLY if p.allow_run_only => Decision::Approve {
            duration_s: p.run_only_s,
            run_only: true,
        },
        ID_DENY => Decision::Deny,
        // Later, Esc, closing the window, anything else.
        _ => Decision::Later,
    }
}

/// A yes/no question; the default is No.
pub fn confirm(title: &str, text: &str) -> bool {
    let (t, x) = (wide(title), wide(text));
    let r = unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            x.as_ptr(),
            t.as_ptr(),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_TOPMOST | MB_SETFOREGROUND,
        )
    };
    r == IDYES
}

/// An OK/Cancel question (the install and upgrade offers); `warn`: the warning icon and Cancel as the default.
pub fn ok_cancel(title: &str, text: &str, warn: bool) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IDOK, MB_DEFBUTTON1, MB_ICONINFORMATION, MB_OKCANCEL,
    };
    let (t, x) = (wide(title), wide(text));
    let flags = if warn {
        MB_OKCANCEL | MB_ICONWARNING | MB_DEFBUTTON2
    } else {
        MB_OKCANCEL | MB_ICONINFORMATION | MB_DEFBUTTON1
    };
    let r = unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            x.as_ptr(),
            t.as_ptr(),
            flags | MB_TOPMOST | MB_SETFOREGROUND,
        )
    };
    r == IDOK
}

/// An information box.
pub fn info(title: &str, text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK};
    let (t, x) = (wide(title), wide(text));
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            x.as_ptr(),
            t.as_ptr(),
            MB_OK | MB_ICONINFORMATION | MB_TOPMOST | MB_SETFOREGROUND,
        );
    }
}

/// A failure box with Retry and Cancel; `true` for Retry.
pub fn retry_cancel(title: &str, text: &str) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IDRETRY, MB_ICONERROR, MB_RETRYCANCEL};
    let (t, x) = (wide(title), wide(text));
    let r = unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            x.as_ptr(),
            t.as_ptr(),
            MB_RETRYCANCEL | MB_ICONERROR | MB_TOPMOST | MB_SETFOREGROUND,
        )
    };
    r == IDRETRY
}

/// Close the message box with this exact title (a dialog of this process that has to go away because its question was
/// answered elsewhere, like the pairing dialog once Forge confirmed).
pub fn close_by_title(title: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_CLOSE};
    let t = wide(title);
    let hwnd = unsafe { FindWindowW(std::ptr::null(), t.as_ptr()) };
    if !hwnd.is_null() {
        unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
    }
}

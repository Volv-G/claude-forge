//! Re-authentication for Dangerous requests (7.2, choice 4, spike S5).
//!
//! Second and third method (the first, Windows Hello / PIN through `UserConsentVerifier`, is in `consent.rs`; the
//! order and the fall-through rules are in `crate::reauth`).
//!
//! The credential prompt (`CredUIPromptForWindowsCredentialsW`, limited to the current user) with the answer verified
//! by `LogonUserW` and compared with the SID of the user the helper runs as. That works for password accounts. A PIN
//! or biometric credential does not unpack to a password `LogonUserW` accepts, and an account without a password can't
//! be verified at all: those end in [`Attempt::Unsupported`] and the next method is tried. A wrong password is a
//! [`Attempt::Failed`] with the Win32 code.

use super::acl::{current_user, sid_eq, Sid};
use super::{wide, Handle};
use crate::reauth::Attempt;
use windows_sys::Win32::Foundation::{GetLastError, HANDLE, HWND, LPARAM, WPARAM};
use windows_sys::Win32::Security::Credentials::{
    CredUIPromptForWindowsCredentialsW, CredUnPackAuthenticationBufferW,
    CREDUIWIN_ENUMERATE_CURRENT_USER, CREDUI_INFOW,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, LogonUserW, TokenUser, LOGON32_LOGON_INTERACTIVE,
    LOGON32_PROVIDER_DEFAULT, TOKEN_USER,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DialogBoxIndirectParamW, EndDialog, GetDlgItemTextW, GetForegroundWindow, SetDlgItemTextW,
    SetForegroundWindow, BS_DEFPUSHBUTTON, DLGTEMPLATE, DS_CENTER, DS_MODALFRAME, DS_SETFONT,
    ES_AUTOHSCROLL, IDCANCEL, IDOK, WM_COMMAND, WM_INITDIALOG, WS_BORDER, WS_CAPTION, WS_CHILD,
    WS_POPUP, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

fn token_sid(token: HANDLE) -> Option<Sid> {
    let mut len = 0u32;
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len) };
    let mut buf = vec![0u8; len as usize];
    if unsafe { GetTokenInformation(token, TokenUser, buf.as_mut_ptr() as _, len, &mut len) } == 0 {
        return None;
    }
    let tu = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    let n = unsafe { windows_sys::Win32::Security::GetLengthSid(tu.User.Sid) } as usize;
    Some(Sid(unsafe {
        std::slice::from_raw_parts(tu.User.Sid as *const u8, n)
    }
    .to_vec()))
}

/// The Windows credential prompt, verified with `LogonUserW`.
pub fn credentials(caption: &str, message: &str) -> Attempt {
    let unsupported = |code: u32, why: &str| Attempt::Unsupported {
        code: code as i64,
        reason: why.to_string(),
    };
    let (cap, msg) = (wide(caption), wide(message));
    let info = CREDUI_INFOW {
        cbSize: std::mem::size_of::<CREDUI_INFOW>() as u32,
        hwndParent: unsafe { GetForegroundWindow() },
        pszMessageText: msg.as_ptr(),
        pszCaptionText: cap.as_ptr(),
        hbmBanner: std::ptr::null_mut(),
    };
    let mut package = 0u32;
    let mut out: *mut std::ffi::c_void = std::ptr::null_mut();
    let mut out_len = 0u32;
    let rc = unsafe {
        CredUIPromptForWindowsCredentialsW(
            &info,
            0,
            &mut package,
            std::ptr::null(),
            0,
            &mut out,
            &mut out_len,
            std::ptr::null_mut(),
            CREDUIWIN_ENUMERATE_CURRENT_USER,
        )
    };
    if rc != 0 {
        // ERROR_CANCELLED (1223) is the user saying no; anything else is the prompt not working.
        return if rc == 1223 {
            Attempt::Cancelled
        } else {
            unsupported(
                rc,
                &format!("the Windows credential prompt could not be shown (Win32 error {rc})"),
            )
        };
    }
    let mut user = vec![0u16; 513];
    let mut domain = vec![0u16; 257];
    let mut pass = vec![0u16; 513];
    let (mut ul, mut dl, mut pl) = (user.len() as u32, domain.len() as u32, pass.len() as u32);
    let ok = unsafe {
        CredUnPackAuthenticationBufferW(
            0,
            out,
            out_len,
            user.as_mut_ptr(),
            &mut ul,
            domain.as_mut_ptr(),
            &mut dl,
            pass.as_mut_ptr(),
            &mut pl,
        )
    };
    unsafe { CoTaskMemFree(out) };
    if ok == 0 {
        let e = unsafe { GetLastError() };
        pass.iter_mut().for_each(|c| *c = 0);
        return unsupported(
            e,
            &format!(
                "the credential could not be read (PIN or biometric sign-in; Win32 error {e})"
            ),
        );
    }
    let mut token: HANDLE = std::ptr::null_mut();
    let logon = unsafe {
        LogonUserW(
            user.as_ptr(),
            if domain[0] == 0 {
                std::ptr::null()
            } else {
                domain.as_ptr()
            },
            pass.as_ptr(),
            LOGON32_LOGON_INTERACTIVE,
            LOGON32_PROVIDER_DEFAULT,
            &mut token,
        )
    };
    let err = unsafe { GetLastError() };
    pass.iter_mut().for_each(|c| *c = 0);
    if logon == 0 {
        // 1326: wrong user name or password (the user can retry). 1327 (blank password), 1385 and 1909 (logon type
        // not allowed, account locked), and anything else: this account can't be verified with a password here.
        return if err == 1326 {
            Attempt::Failed {
                code: err as i64,
                reason: "the user name or password is wrong (LogonUser Win32 error 1326; a PIN does not work here)".into(),
            }
        } else {
            unsupported(err, &format!("Windows could not verify this account's password (LogonUser Win32 error {err})"))
        };
    }
    let token = Handle(token);
    let same = match (token_sid(token.0), current_user()) {
        (Some(a), Ok(b)) => sid_eq(a.ptr(), b.ptr()),
        _ => false,
    };
    if same {
        Attempt::Verified
    } else {
        Attempt::Failed {
            code: 0,
            reason: "the credentials belong to another user".into(),
        }
    }
}

// -- "type the folder name": a modal dialog built from an in-memory template ----------------------------------------

const ID_EDIT: i32 = 100;
const ID_STATIC: u16 = 101;

static mut PROMPT_TEXT: Option<Vec<u16>> = None;
static mut TYPED: Option<String> = None;

unsafe extern "system" fn dlg_proc(hwnd: HWND, msg: u32, wparam: WPARAM, _l: LPARAM) -> isize {
    match msg {
        WM_INITDIALOG => {
            #[allow(static_mut_refs)]
            if let Some(t) = PROMPT_TEXT.as_ref() {
                SetDlgItemTextW(hwnd, ID_STATIC as i32, t.as_ptr());
            }
            SetForegroundWindow(hwnd);
            1
        }
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as i32;
            if id == IDOK {
                let mut buf = [0u16; 512];
                let n = GetDlgItemTextW(hwnd, ID_EDIT, buf.as_mut_ptr(), buf.len() as i32) as usize;
                TYPED = Some(String::from_utf16_lossy(&buf[..n]));
                EndDialog(hwnd, IDOK as isize);
                1
            } else if id == IDCANCEL {
                TYPED = None;
                EndDialog(hwnd, IDCANCEL as isize);
                1
            } else {
                0
            }
        }
        _ => 0,
    }
}

fn push_u16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn push_u32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn align4(v: &mut Vec<u8>) {
    while v.len() % 4 != 0 {
        v.push(0);
    }
}

fn push_wide(v: &mut Vec<u8>, s: &str) {
    for c in s.encode_utf16().chain(std::iter::once(0)) {
        push_u16(v, c);
    }
}

fn item(v: &mut Vec<u8>, style: u32, rect: (i16, i16, i16, i16), id: u16, class: u16, text: &str) {
    align4(v);
    push_u32(v, style | WS_CHILD | WS_VISIBLE);
    push_u32(v, 0);
    for n in [rect.0, rect.1, rect.2, rect.3] {
        push_u16(v, n as u16);
    }
    push_u16(v, id);
    push_u16(v, 0xFFFF);
    push_u16(v, class);
    push_wide(v, text);
    push_u16(v, 0); // no creation data
}

/// Ask the user for one line of text in a small modal dialog; `None` when cancelled.
pub fn ask_text(caption: &str, prompt: &str) -> Option<String> {
    let mut t: Vec<u8> = vec![];
    push_u32(
        &mut t,
        WS_POPUP
            | WS_CAPTION
            | WS_SYSMENU
            | DS_MODALFRAME as u32
            | DS_CENTER as u32
            | DS_SETFONT as u32,
    );
    push_u32(&mut t, 0);
    push_u16(&mut t, 4); // items
    for n in [0i16, 0, 240, 100] {
        push_u16(&mut t, n as u16);
    }
    push_u16(&mut t, 0); // menu
    push_u16(&mut t, 0); // class
    push_wide(&mut t, caption);
    push_u16(&mut t, 9); // font size
    push_wide(&mut t, "Segoe UI");
    item(&mut t, 0, (8, 6, 224, 46), ID_STATIC, 0x0082, "");
    item(
        &mut t,
        WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL as u32,
        (8, 56, 224, 14),
        ID_EDIT as u16,
        0x0081,
        "",
    );
    item(
        &mut t,
        WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
        (120, 78, 50, 14),
        IDOK as u16,
        0x0080,
        "OK",
    );
    item(
        &mut t,
        WS_TABSTOP,
        (178, 78, 50, 14),
        IDCANCEL as u16,
        0x0080,
        "Cancel",
    );
    #[allow(static_mut_refs)]
    unsafe {
        PROMPT_TEXT = Some(wide(prompt));
        TYPED = None;
        let rc = DialogBoxIndirectParamW(
            std::ptr::null_mut(),
            t.as_ptr() as *const DLGTEMPLATE,
            std::ptr::null_mut(),
            Some(dlg_proc),
            0,
        );
        let typed = TYPED.take();
        if rc == IDOK as isize {
            typed
        } else {
            None
        }
    }
}

/// Ask the user to type the folder's name (see [`crate::reauth::name_matches`]): the marked last-resort method.
pub fn type_name(prompt: &str, path: &str) -> Attempt {
    match ask_text("Confirm access: type the folder name", prompt) {
        None => Attempt::Cancelled,
        Some(s) if crate::reauth::name_matches(&s, path) => Attempt::Verified,
        Some(_) => Attempt::Failed {
            code: 0,
            reason: "the typed text is not the folder's name".into(),
        },
    }
}

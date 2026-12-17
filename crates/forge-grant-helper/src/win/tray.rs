//! The tray icon, its menu, and the window that receives logoff, shutdown and resume messages (design 10, 7.4).
//!
//! The tray shows the active grants with a countdown and Revoke, the number of waiting requests, a "Pause requests"
//! switch, the folders waiting for an administrator, recent notices (with Revoke now for a lockout), the audit log and
//! Quit (which revokes everything). The window procedure only forwards to the platform-independent [`Helper`].
//!
//! Spike S4 (logoff): the grants are revoked when the session ends. Removal starts at `WM_QUERYENDSESSION` (the earliest
//! signal) and is repeated at `WM_ENDSESSION`; `ShutdownBlockReasonCreate` asks Windows to wait. What can't be
//! finished in the time Windows gives is repaired by `Helper::start` at the next logon and by the optional boot task.

use super::{consent, dialog, reauth, wide};
use crate::dialog::{AppDataChoice, Decision, Notice, Prompt, TrayStatus, Ui};
use crate::engine::Helper;
use crate::keyerr::PairState;
use crate::reauth::Reauth;
use chrono::Utc;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Shutdown::{ShutdownBlockReasonCreate, ShutdownBlockReasonDestroy};
use windows_sys::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW,
    GetCursorPos, GetForegroundWindow, GetMessageW, LoadIconW, PostMessageW, PostQuitMessage,
    RegisterClassExW, SetForegroundWindow, TrackPopupMenu, TranslateMessage, IDI_SHIELD,
    MF_CHECKED, MF_DISABLED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, SW_SHOWNORMAL, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, WM_APP, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_ENDSESSION,
    WM_LBUTTONDBLCLK, WM_POWERBROADCAST, WM_QUERYENDSESSION, WM_RBUTTONUP, WNDCLASSEXW,
    WS_OVERLAPPED,
};

const TRAY_MSG: u32 = WM_APP + 1;
const REFRESH_MSG: u32 = WM_APP + 2;
const NOTICE_MSG: u32 = WM_APP + 3;
const ICON_ID: u32 = 1;
const ID_REVOKE_BASE: usize = 3000;
const ID_NOTICE_BASE: usize = 3500;
const ID_WAITING: usize = 4001;
const ID_PAUSE: usize = 4002;
const ID_INCOMPLETE: usize = 4003;
const ID_AUDIT: usize = 4004;
const ID_PAIR: usize = 4005;
const ID_QUIT: usize = 4006;
const ID_UPDATES: usize = 4007;
const PBT_APMRESUMEAUTOMATIC: usize = 0x12;
const PBT_APMRESUMESUSPEND: usize = 0x7;

/// The Windows implementation of [`Ui`]: the TaskDialog, the credential prompt, the tray.
pub struct WinUi {
    hwnd: AtomicIsize,
    status: Mutex<TrayStatus>,
    notices: Mutex<VecDeque<Notice>>,
    recent: Mutex<Vec<Notice>>,
    trace: Mutex<Vec<serde_json::Value>>,
    reauth_mode: crate::config::ReauthMode,
    pair_state: Mutex<PairState>,
}

impl WinUi {
    pub fn new(reauth_mode: crate::config::ReauthMode) -> WinUi {
        WinUi {
            hwnd: AtomicIsize::new(0),
            status: Mutex::default(),
            notices: Mutex::default(),
            recent: Mutex::default(),
            trace: Mutex::default(),
            reauth_mode,
            pair_state: Mutex::default(),
        }
    }

    /// Whether the helper holds a usable key: shown in the tooltip and the menu ("Pair again...").
    pub fn set_pair_state(&self, s: PairState) {
        *self.pair_state.lock().unwrap() = s;
        self.post(REFRESH_MSG);
    }

    fn post(&self, msg: u32) {
        let h = self.hwnd.load(Ordering::SeqCst);
        if h != 0 {
            unsafe { PostMessageW(h as HWND, msg, 0, 0) };
        }
    }
}

impl Ui for WinUi {
    fn decide(&self, p: &Prompt) -> Decision {
        dialog::decide(p)
    }

    fn session(&self) -> crate::reauth::Session {
        super::session()
    }

    fn take_reauth_trace(&self) -> Vec<serde_json::Value> {
        std::mem::take(&mut *self.trace.lock().unwrap())
    }

    fn reauth(&self, p: &Prompt) -> Reauth {
        use crate::reauth::{plan, run_plan, Method, Session};
        let folder_prompt = format!(
            "Type the name of the folder to approve (this check replaces the Windows sign-in, which can't verify this account):\n\n{}",
            p.path
        );
        let message = format!("Confirm it is you to approve access to {}", p.path);
        let session = super::session();
        let mut trace: Vec<serde_json::Value> = vec![];
        // Availability first; a remote session skips Hello without asking it.
        let consent_ok = if self.reauth_mode != crate::config::ReauthMode::Credentials {
            false
        } else if session == Session::Remote {
            trace.push(serde_json::json!({
                "method": Method::Consent.name(), "step": "availability", "available": false,
                "reason": "remote session: Windows Hello can't verify here, using the Windows password prompt"
            }));
            false
        } else {
            match consent::availability() {
                Ok(()) => {
                    trace.push(serde_json::json!({
                        "method": Method::Consent.name(), "step": "availability", "available": true,
                        "result": "Available"
                    }));
                    true
                }
                Err((code, reason)) => {
                    trace.push(serde_json::json!({
                        "method": Method::Consent.name(), "step": "availability", "available": false,
                        "code": code, "reason": reason
                    }));
                    false
                }
            }
        };
        let methods = plan(self.reauth_mode, consent_ok, session);
        let result = loop {
            let mut hello_note = String::new();
            let r = run_plan(
                &methods,
                &mut |m| match m {
                    Method::Consent => {
                        // The tray window is hidden, so the prompt is owned by whatever is in front (the dialog that
                        // was just closed hands the foreground to the user's window), else by the tray window.
                        let fg = unsafe { GetForegroundWindow() } as isize;
                        let owner = if fg != 0 {
                            fg
                        } else {
                            self.hwnd.load(Ordering::SeqCst)
                        };
                        let a = consent::verify(owner, &message);
                        if let crate::reauth::Attempt::Failed { reason, .. }
                        | crate::reauth::Attempt::Unsupported { reason, .. } = &a
                        {
                            hello_note = format!(
                                "Windows Hello did not verify you ({reason}). Enter your Windows password instead.\n\n"
                            );
                        }
                        a
                    }
                    Method::Credentials => reauth::credentials(
                        "Claude Forge grant helper",
                        &format!("{hello_note}{message}"),
                    ),
                    Method::TypeName => reauth::type_name(&folder_prompt, &p.path),
                },
                &mut trace,
            );
            match &r {
                Reauth::Failed(f)
                    if dialog::retry_cancel(
                        "Claude Forge grant helper",
                        &format!("{}\n\nNothing was approved. Retry?", f.user_text()),
                    ) =>
                {
                    continue
                }
                _ => break r,
            }
        };
        *self.trace.lock().unwrap() = trace;
        result
    }

    fn confirm_appdata(&self, p: &Prompt) -> AppDataChoice {
        let text = format!(
            "AppData exception\n\nThis folder is inside your AppData, which is normally never shared:\n\n{}\n\nReason given: \"{}\"\n\nAllow it this time?",
            p.path, p.reason
        );
        if !dialog::confirm("Claude Forge grant helper: AppData exception", &text) {
            return AppDataChoice::Cancel;
        }
        let can_remember = p.mode == forge_grants::Mode::Read && p.appdata.is_some_and(|a| a.is_dir);
        if can_remember
            && dialog::confirm(
                "Claude Forge grant helper: AppData exception",
                &format!(
                    "Also remember this folder (read access)?\n\n{}\n\nLater requests for exactly this folder then skip this step. Every grant still ends after at most 24 hours. Remove it with: forge-grant-helper appdata-allow remove <path>",
                    p.path
                ),
            )
        {
            return AppDataChoice::Remember;
        }
        AppDataChoice::Once
    }

    fn confirm_appdata_write(&self, p: &Prompt) -> bool {
        dialog::confirm(
            "Claude Forge grant helper: AppData write",
            &format!(
                "Allow WRITING in {}?\n\nPrograms may load code from AppData folders. Choose No unless you expect changes there.",
                p.path
            ),
        )
    }

    fn confirm_delete(&self, grant_id: &str, items: &[String]) -> bool {
        let mut list: Vec<String> = items.iter().take(15).cloned().collect();
        if items.len() > 15 {
            list.push(format!("... and {} more", items.len() - 15));
        }
        dialog::confirm(
            "Claude Forge grant helper",
            &format!(
                "Forge created {} item(s) you can't open during access {grant_id}. Delete them?\n\n{}",
                items.len(),
                list.join("\n")
            ),
        )
    }

    fn offer_quarantine(&self, grant_id: &str, path: &str) -> bool {
        dialog::confirm(
            "Claude Forge grant helper",
            &format!(
                "Forge created a folder you can't open ({grant_id}):\n{path}\n\nOnly an administrator can remove it. Rename it to mark and contain it? (Forge may still reach it if it kept it open.)"
            ),
        )
    }

    fn notify(&self, n: &Notice) {
        self.notices.lock().unwrap().push_back(n.clone());
        let mut r = self.recent.lock().unwrap();
        r.push(n.clone());
        if r.len() > 5 {
            r.remove(0);
        }
        drop(r);
        self.post(NOTICE_MSG);
    }

    fn status(&self, s: &TrayStatus) {
        *self.status.lock().unwrap() = s.clone();
        self.post(REFRESH_MSG);
    }
}

pub struct Ctx {
    helper: Arc<Helper>,
    ui: Arc<WinUi>,
    stop: Arc<AtomicBool>,
    audit_path: PathBuf,
    pair: Box<dyn Fn(String) -> Result<(), String> + Send + Sync>,
}

static CTX: OnceLock<Ctx> = OnceLock::new();

fn tip(ui: &WinUi) -> String {
    let s = ui.status.lock().unwrap();
    let mut t = format!("Claude Forge grants: {} active", s.active.len());
    if s.waiting > 0 {
        t += &format!(", {} waiting", s.waiting);
    }
    if !s.incomplete.is_empty() {
        t += ", cleanup incomplete";
    }
    if s.paused {
        t += " (paused)";
    }
    t += ui.pair_state.lock().unwrap().tip_suffix();
    t
}

fn copy_wide<const N: usize>(dst: &mut [u16; N], s: &str) {
    let w: Vec<u16> = s.encode_utf16().take(N - 1).collect();
    dst[..w.len()].copy_from_slice(&w);
    dst[w.len()] = 0;
}

fn nid(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut n: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    n.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    n.hWnd = hwnd;
    n.uID = ICON_ID;
    n
}

fn add_icon(hwnd: HWND, ui: &WinUi) {
    let mut n = nid(hwnd);
    n.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    n.uCallbackMessage = TRAY_MSG;
    n.hIcon = unsafe { LoadIconW(std::ptr::null_mut(), IDI_SHIELD) };
    copy_wide(&mut n.szTip, &tip(ui));
    unsafe { Shell_NotifyIconW(NIM_ADD, &n) };
}

fn refresh(hwnd: HWND, ui: &WinUi) {
    let mut n = nid(hwnd);
    n.uFlags = NIF_TIP;
    copy_wide(&mut n.szTip, &tip(ui));
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &n) };
}

fn balloon(hwnd: HWND, text: &str) {
    let mut n = nid(hwnd);
    n.uFlags = NIF_INFO;
    copy_wide(&mut n.szInfoTitle, "Claude Forge grant helper");
    copy_wide(&mut n.szInfo, text);
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &n) };
}

fn show_menu(hwnd: HWND, ctx: &Ctx) {
    let status = ctx.helper.status();
    let recent = ctx.ui.recent.lock().unwrap().clone();
    let menu = unsafe { CreatePopupMenu() };
    let add = |flags: u32, id: usize, text: &str| {
        let w = wide(text);
        unsafe { AppendMenuW(menu, flags, id, w.as_ptr()) };
    };
    add(
        MF_STRING | MF_DISABLED | MF_GRAYED,
        0,
        &format!(
            "{} · {} active grant(s)",
            if status.connected {
                "Connected to Forge"
            } else {
                "Forge not reachable"
            },
            status.active.len()
        ),
    );
    let pair_state = ctx.ui.pair_state.lock().unwrap().clone();
    if let Some(line) = pair_state.status_line() {
        add(MF_STRING | MF_GRAYED, 0, &line);
    }
    for (i, a) in status.active.iter().enumerate() {
        let left = a
            .expires_at
            .map(|t| {
                let m = (t - Utc::now()).num_minutes().max(0);
                format!("{} h {:02} min left", m / 60, m % 60)
            })
            .unwrap_or_default();
        let mode = if a.run_only { "run only" } else { "" };
        add(
            MF_STRING,
            ID_REVOKE_BASE + i,
            &format!(
                "Revoke {} {:?} {} ({left} {mode})",
                a.id,
                a.mode,
                shorten(&a.path)
            )
            .replace("  ", " "),
        );
    }
    if status.waiting > 0 {
        add(
            MF_STRING,
            ID_WAITING,
            &format!("Review {} waiting request(s)...", status.waiting),
        );
    }
    for (i, n) in recent.iter().enumerate().rev() {
        let text = shorten(&n.text);
        match &n.grant {
            Some(g) => add(
                MF_STRING,
                ID_NOTICE_BASE + i,
                &format!("Revoke now: {g} - {text}"),
            ),
            None => add(MF_STRING | MF_GRAYED, 0, &text),
        }
    }
    if !status.incomplete.is_empty() {
        add(
            MF_STRING,
            ID_INCOMPLETE,
            &format!(
                "{} folder(s) need an administrator...",
                status.incomplete.len()
            ),
        );
    }
    add(MF_SEPARATOR, 0, "");
    add(
        MF_STRING | if status.paused { MF_CHECKED } else { 0 },
        ID_PAUSE,
        "Pause requests",
    );
    add(MF_STRING, ID_PAIR, pair_state.menu_label());
    add(MF_STRING, ID_AUDIT, "Open audit log");
    add(
        MF_STRING,
        ID_UPDATES,
        &format!(
            "Version {} - Check for updates...",
            env!("CARGO_PKG_VERSION")
        ),
    );
    add(MF_STRING, ID_QUIT, "Quit (revokes everything)");

    let mut pt = POINT { x: 0, y: 0 };
    unsafe {
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
    }
    let cmd = unsafe {
        TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            std::ptr::null(),
        )
    } as usize;
    unsafe { DestroyMenu(menu) };
    match cmd {
        0 => {}
        ID_WAITING => {
            let h = ctx.helper.clone();
            std::thread::spawn(move || {
                h.open_waiting();
            });
        }
        ID_PAUSE => ctx.helper.set_paused(!status.paused),
        ID_PAIR => {
            // A pairing runs for minutes (the code is confirmed in the browser): not on the tray's message loop.
            std::thread::spawn(|| {
                if let Some(ctx) = CTX.get() {
                    pair_from_tray(ctx);
                }
            });
        }
        ID_AUDIT => {
            let (op, f) = (wide("open"), wide(&ctx.audit_path.to_string_lossy()));
            unsafe {
                ShellExecuteW(
                    std::ptr::null_mut(),
                    op.as_ptr(),
                    f.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    SW_SHOWNORMAL,
                )
            };
        }
        ID_INCOMPLETE => dialog::info(
            "Folders for an administrator",
            &format!(
                "Run these in an elevated shell:\n\n{}",
                status.incomplete.join("\n\n")
            ),
        ),
        ID_UPDATES => dialog::info(
            "Claude Forge grant helper: updates",
            &crate::upgrade::updates_text(env!("CARGO_PKG_VERSION"), env!("CARGO_PKG_REPOSITORY")),
        ),
        ID_QUIT => {
            quit(ctx);
            unsafe { PostQuitMessage(0) };
        }
        c if (ID_REVOKE_BASE..ID_REVOKE_BASE + 500).contains(&c) => {
            if let Some(a) = status.active.get(c - ID_REVOKE_BASE) {
                ctx.helper.revoke(&a.id, "user");
            }
        }
        c if (ID_NOTICE_BASE..ID_NOTICE_BASE + 100).contains(&c) => {
            if let Some(Some(g)) = recent.get(c - ID_NOTICE_BASE).map(|n| n.grant.clone()) {
                ctx.helper.revoke(&g, "lockout");
            }
        }
        _ => {}
    }
}

fn shorten(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    if c.len() <= 60 {
        s.to_string()
    } else {
        format!(
            "{}...{}",
            c[..25].iter().collect::<String>(),
            c[c.len() - 30..].iter().collect::<String>()
        )
    }
}

fn quit(ctx: &Ctx) {
    if !ctx.stop.swap(true, Ordering::SeqCst) {
        ctx.helper.shutdown("helper_exit");
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let Some(ctx) = CTX.get() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    match msg {
        TRAY_MSG => {
            let ev = (lparam & 0xFFFF) as u32;
            if ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU || ev == WM_LBUTTONDBLCLK {
                show_menu(hwnd, ctx);
            }
            0
        }
        REFRESH_MSG => {
            refresh(hwnd, &ctx.ui);
            0
        }
        NOTICE_MSG => {
            loop {
                let n = ctx.ui.notices.lock().unwrap().pop_front();
                match n {
                    Some(n) => balloon(hwnd, &shorten(&n.text)),
                    None => break,
                }
            }
            0
        }
        WM_POWERBROADCAST => {
            if wparam == PBT_APMRESUMEAUTOMATIC || wparam == PBT_APMRESUMESUSPEND {
                // Back from sleep: the wall clock may have jumped past an expiry.
                let h = ctx.helper.clone();
                std::thread::spawn(move || h.tick());
            }
            1
        }
        WM_QUERYENDSESSION => {
            let why = wide("Removing the temporary Forge access");
            ShutdownBlockReasonCreate(hwnd, why.as_ptr());
            quit(ctx);
            1
        }
        WM_ENDSESSION => {
            if wparam != 0 {
                quit(ctx);
            }
            ShutdownBlockReasonDestroy(hwnd);
            0
        }
        WM_COMMAND => 0,
        WM_DESTROY => {
            let n = nid(hwnd);
            Shell_NotifyIconW(NIM_DELETE, &n);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Create the window and the icon and run the message loop until Quit or logoff. Returns when the loop ends (the
/// helper has been shut down by then).
pub fn run(
    helper: Arc<Helper>,
    ui: Arc<WinUi>,
    stop: Arc<AtomicBool>,
    audit_path: PathBuf,
    pair: Box<dyn Fn(String) -> Result<(), String> + Send + Sync>,
) -> Result<(), String> {
    let _ = CTX.set(Ctx {
        helper,
        ui: ui.clone(),
        stop,
        audit_path,
        pair,
    });
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let class = wide("ClaudeForgeGrantHelperWindow");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };
        if RegisterClassExW(&wc) == 0 {
            return Err("RegisterClassExW failed".into());
        }
        // A hidden top-level window (not message-only: those get no session-end messages).
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            wide("Claude Forge grant helper").as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return Err("CreateWindowExW failed".into());
        }
        ui.hwnd.store(hwnd as isize, Ordering::SeqCst);
        add_icon(hwnd, &ui);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

/// Pair with Forge from the tray: the pairing code first (an empty key asks the callback to run the code flow), and
/// when that can't be done or is cancelled, the key pasted by hand (the fallback).
pub fn pair_from_tray(ctx: &Ctx) {
    let done = |r: Result<(), String>| match r {
        Ok(()) => {
            ctx.ui.set_pair_state(PairState::Paired);
            dialog::info(
                "Claude Forge grant helper",
                "Paired. Requests will now reach this helper.",
            );
            true
        }
        Err(e) => {
            ctx.ui.set_pair_state(PairState::NotPaired(e.clone()));
            dialog::info(
                "Claude Forge grant helper",
                &format!("Not paired: {e}\n\nUse \"Pair again...\" in the tray menu to try again."),
            );
            false
        }
    };
    match (ctx.pair)(String::new()) {
        Ok(()) => {
            done(Ok(()));
        }
        Err(why) => {
            // The code flow failed or was cancelled: offer the pasted key.
            if let Some(key) = reauth::ask_text(
                "Pair with Forge",
                &format!("{why}\n\nPaste the pairing key shown once in Forge (Access grants, Connect the grant helper), or cancel:"),
            ) {
                done((ctx.pair)(key));
            } else {
                ctx.ui.set_pair_state(PairState::NotPaired(why));
            }
        }
    }
}

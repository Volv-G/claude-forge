//! Finding, launching and stopping the headless browser of a capture.
//!
//! The browser is started through `process::spawn` (a job object on Windows, its own process group on
//! Unix) and stopped by that handle, never by image name. Each capture gets a fresh profile directory
//! `shot-<uuid>` under the scope's `tmp/`, deleted afterwards.

use super::CaptureError;
use crate::process;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// The flags of every capture browser (docs/screenshots.md, "Keeping the browser inside the origin").
pub const FLAGS: &[&str] = &[
    "--headless=new",
    "--disable-gpu",
    "--proxy-server=http://127.0.0.1:1",
    "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
    "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
    "--disable-background-networking",
    "--disable-component-update",
    "--disable-sync",
    "--disable-extensions",
    "--disable-default-apps",
    "--no-first-run",
    "--no-default-browser-check",
    "--mute-audio",
    "--hide-scrollbars",
    "--remote-debugging-port=0",
];

/// The places a browser is looked for, in order, on this platform.
pub fn candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    #[cfg(windows)]
    {
        let roots: Vec<PathBuf> = ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"].iter().filter_map(|v| std::env::var_os(v).map(PathBuf::from)).collect();
        for rel in [r"Microsoft\Edge\Application\msedge.exe", r"Google\Chrome\Application\chrome.exe"] {
            for root in &roots {
                out.push(root.join(rel));
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        for app in [
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
        ] {
            out.push(PathBuf::from(app));
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for name in ["microsoft-edge", "microsoft-edge-stable", "google-chrome", "google-chrome-stable", "chromium", "chromium-browser"] {
            if let Some(p) = process::which(name) {
                out.push(p);
            }
        }
    }
    out
}

/// The message when no browser is found.
pub fn no_browser_message() -> String {
    "no browser for screenshots: install Microsoft Edge or Google Chrome, or set `forge serve --browser <path>` (FORGE_BROWSER)".into()
}

/// The browser to use: the configured one (which must exist), else the first candidate that exists.
pub fn discover(configured: Option<&Path>, candidates: &[PathBuf], exists: impl Fn(&Path) -> bool) -> Result<PathBuf, CaptureError> {
    if let Some(p) = configured {
        return if exists(p) {
            Ok(p.to_path_buf())
        } else {
            Err(CaptureError::NoBrowser(format!("the configured browser {} doesn't exist; {}", p.display(), no_browser_message())))
        };
    }
    candidates.iter().find(|p| exists(p)).cloned().ok_or_else(|| CaptureError::NoBrowser(no_browser_message()))
}

static VERSIONS: Mutex<Option<HashMap<PathBuf, u32>>> = Mutex::new(None);

/// The major version of the browser at `path` (cached): on Windows the version folder next to the
/// executable, elsewhere `--version`. 130 when it can't be found (only the UA string uses it).
pub async fn major_version(path: &Path) -> u32 {
    if let Some(v) = VERSIONS.lock().unwrap().get_or_insert_with(HashMap::new).get(path) {
        return *v;
    }
    let mut found = None;
    if let Some(dir) = path.parent() {
        if let Ok(rd) = std::fs::read_dir(dir) {
            found = rd.filter_map(|e| e.ok()).filter_map(|e| parse_major(&e.file_name().to_string_lossy(), true)).max();
        }
    }
    if found.is_none() && !cfg!(windows) {
        if let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(5), process::command(path).arg("--version").output()).await {
            found = String::from_utf8_lossy(&out.stdout).split_whitespace().find_map(|w| parse_major(w, false));
        }
    }
    let v = found.unwrap_or(130);
    VERSIONS.lock().unwrap().get_or_insert_with(HashMap::new).insert(path.to_path_buf(), v);
    v
}

/// `"131.0.2903.70"` → 131. `strict`: exactly four numeric parts (a version folder).
pub fn parse_major(s: &str, strict: bool) -> Option<u32> {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() < 2 || (strict && parts.len() != 4) || !parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    parts[0].parse().ok().filter(|v| *v > 0)
}

/// The UA of a capture: a normal Chrome UA plus the capture marker `ForgeCapture/<nonce>`.
pub fn user_agent(major: u32, nonce: &str) -> String {
    let os = if cfg!(windows) {
        "Windows NT 10.0; Win64; x64"
    } else if cfg!(target_os = "macos") {
        "Macintosh; Intel Mac OS X 10_15_7"
    } else {
        "X11; Linux x86_64"
    };
    format!("Mozilla/5.0 ({os}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{major}.0.0.0 Safari/537.36 ForgeCapture/{nonce}")
}

/// A running capture browser.
pub struct Browser {
    child: tokio::process::Child,
    group: process::KillGroup,
    pub pid: Option<u32>,
    pub profile: PathBuf,
    /// `127.0.0.1:<port>` and the browser target's WebSocket path, from `DevToolsActivePort`.
    pub host: String,
    pub ws_path: String,
    cleaned: bool,
}

impl Browser {
    /// Launch `exe` headless with a fresh profile under `profile_parent`; wait for its DevTools port.
    pub async fn launch(exe: &Path, profile_parent: &Path, width: u32, height: u32, ua: &str) -> Result<Browser, CaptureError> {
        let profile = profile_parent.join(format!("shot-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&profile).map_err(|e| CaptureError::Browser(format!("can't create the browser profile dir: {e}")))?;
        let mut cmd = process::command(exe);
        cmd.args(FLAGS)
            .arg(format!("--user-agent={ua}"))
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg(format!("--window-size={width},{height}"))
            .arg("about:blank")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let (child, group) = match process::spawn(&mut cmd) {
            Ok(x) => x,
            Err(e) => {
                remove_profile(&profile);
                return Err(CaptureError::Browser(format!("can't start {}: {e}", exe.display())));
            }
        };
        let pid = child.id();
        tracing::info!("screenshot browser started (pid {pid:?}, profile {})", profile.display());
        let mut b = Browser { child, group, pid, profile, host: String::new(), ws_path: String::new(), cleaned: false };
        let port_file = b.profile.join("DevToolsActivePort");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(text) = std::fs::read_to_string(&port_file) {
                let mut lines = text.lines();
                if let (Some(port), Some(path)) = (lines.next(), lines.next()) {
                    if let Ok(port) = port.trim().parse::<u16>() {
                        b.host = format!("127.0.0.1:{port}");
                        b.ws_path = path.trim().to_string();
                        return Ok(b);
                    }
                }
            }
            if let Ok(Some(status)) = b.child.try_wait() {
                b.shutdown(None).await;
                return Err(CaptureError::Browser(format!("the browser exited at start ({status})")));
            }
            if tokio::time::Instant::now() > deadline {
                b.shutdown(None).await;
                return Err(CaptureError::Browser("the browser didn't open its DevTools port within 10 s".into()));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Stop the browser: `Browser.close` when connected, up to 2 s for it to exit, then kill the
    /// process tree by its handle; delete the profile dir.
    pub async fn shutdown(&mut self, cdp: Option<&super::cdp::Cdp>) {
        if let Some(cdp) = cdp {
            cdp.send(None, "Browser.close", serde_json::json!({}));
        }
        let exited = tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await.is_ok();
        if !exited {
            self.group.kill().await;
            let _ = tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await;
        } else {
            self.group.reap().await;
        }
        tracing::info!("screenshot browser stopped (pid {:?})", self.pid);
        let profile = self.profile.clone();
        let _ = tokio::task::spawn_blocking(move || remove_profile(&profile)).await;
        self.cleaned = true;
    }
}

impl Drop for Browser {
    /// A capture dropped mid-way (its request was cancelled): the job object and `kill_on_drop` end
    /// the process; the profile dir is removed on a thread.
    fn drop(&mut self) {
        if !self.cleaned {
            let profile = self.profile.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(500));
                remove_profile(&profile);
            });
        }
    }
}

/// Delete one profile dir, retrying while Chromium still holds its lock files.
pub fn remove_profile(dir: &Path) {
    for _ in 0..5 {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => std::thread::sleep(Duration::from_millis(200)),
        }
    }
    if dir.exists() {
        tracing::warn!("couldn't delete the screenshot profile {}", dir.display());
    }
}

//! Screenshots of Forge routes and app instances in a headless browser (docs/screenshots.md,
//! docs/design/screenshots-and-app-instances.md part A).
//!
//! Imports only `types`, `util` and `process`: callers give a URL, the one allowed origin, the extra
//! headers for that origin, the capture marker and the options. Who the caller is, which project or
//! run the shot belongs to and the capture token are the server's business.

pub mod browser;
pub mod cdp;
pub mod page;
pub mod policy;
pub mod store;
pub mod targets;
pub mod ws;

#[cfg(test)]
mod fake;
#[cfg(test)]
mod tests;

use futures::future::BoxFuture;
use policy::Origin;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use targets::{Report, Watcher};
use tokio::sync::{mpsc, Semaphore};

/// What the model sees: images are downscaled to about this, so a bigger agent copy only costs bytes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AgentImageLimits {
    pub long_side: u32,
    pub pixels: u64,
    pub bytes: usize,
}

impl Default for AgentImageLimits {
    fn default() -> Self {
        AgentImageLimits { long_side: 1568, pixels: 1_150_000, bytes: 400 * 1024 }
    }
}

/// Forge-wide capture settings (`forge serve --browser`; the rest are fixed defaults).
#[derive(Debug, Clone)]
pub struct CaptureConfig {
    /// `--browser` / `FORGE_BROWSER`; `None`: discover Edge or Chrome.
    pub browser: Option<PathBuf>,
    /// Browsers running at once, Forge-wide.
    pub max_concurrent: usize,
    /// The longest wait for a browser slot.
    pub slot_wait: Duration,
    /// Launch to close.
    pub capture_timeout: Duration,
    /// The stored artifact's limits.
    pub max_bytes: usize,
    pub max_long_side: u32,
    pub agent: AgentImageLimits,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        CaptureConfig {
            browser: None,
            max_concurrent: 2,
            slot_wait: Duration::from_secs(10),
            capture_timeout: Duration::from_secs(60),
            max_bytes: 400 * 1024,
            max_long_side: 4096,
            agent: AgentImageLimits::default(),
        }
    }
}

/// One capture.
#[derive(Debug, Clone)]
pub struct CaptureRequest {
    /// From [`policy::build_url`] (a checked route or path).
    pub url: String,
    pub allowed_origin: Origin,
    /// Added to every request to `allowed_origin` (the capture token).
    pub origin_headers: Vec<(String, String)>,
    /// Appended to the UA as `ForgeCapture/<nonce>`.
    pub marker_nonce: String,
    pub options: CaptureOptions,
    /// Also produce the copy the model sees (MCP callers).
    pub agent_copy: bool,
    /// The scope's `tmp/`; a fresh `shot-<uuid>/` profile is made in it.
    pub profile_parent: PathBuf,
}

/// A selector-based crop: the box around the matching elements, plus padding.
#[derive(Debug, Clone, PartialEq)]
pub struct Crop {
    pub selector: String,
    pub text: Option<String>,
    pub padding: u32,
}

/// A declarative step after `wait_for`.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// `optional`: no match is fine (e.g. a dialog that may or may not be open).
    Click {
        selector: String,
        text: Option<String>,
        optional: bool,
    },
    ScrollIntoView {
        selector: String,
        text: Option<String>,
        optional: bool,
    },
}

/// The caller's options (all optional; validated with ranges).
#[derive(Debug, Clone, PartialEq)]
pub struct CaptureOptions {
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    pub wait_for: Option<String>,
    pub wait_timeout_ms: u64,
    pub settle_ms: u64,
    pub actions: Vec<Action>,
    pub hide: Vec<String>,
    pub crop: Option<Crop>,
    pub full_page: bool,
    pub max_height: u32,
}

/// The option keys [`CaptureOptions::parse`] reads.
pub const OPTION_KEYS: &[&str] =
    &["width", "height", "scale", "wait_for", "wait_timeout_ms", "settle_ms", "actions", "hide", "crop", "full_page", "max_height"];

const MAX_SELECTOR: usize = 500;

fn int(v: &Value, key: &str, default: u64, lo: u64, hi: u64) -> Result<u64, String> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(x) => match x.as_u64().or_else(|| x.as_f64().filter(|f| f.fract() == 0.0 && *f >= 0.0).map(|f| f as u64)) {
            Some(n) if (lo..=hi).contains(&n) => Ok(n),
            _ => Err(format!("{key} must be a whole number in {lo}..={hi}")),
        },
    }
}

fn selector(v: &Value, what: &str) -> Result<String, String> {
    let s = v.as_str().ok_or_else(|| format!("{what} must be a CSS selector string"))?.trim();
    if s.is_empty() || s.chars().count() > MAX_SELECTOR {
        return Err(format!("{what} must be a CSS selector of 1..={MAX_SELECTOR} characters"));
    }
    Ok(s.to_string())
}

fn opt_text(v: &Value, key: &str, what: &str) -> Result<Option<String>, String> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.chars().count() <= MAX_SELECTOR => Ok(Some(s.trim().to_string())),
        _ => Err(format!("{what}.{key} must be a string of at most {MAX_SELECTOR} characters")),
    }
}

impl CaptureOptions {
    /// Parse the options out of a tool/REST argument object; `default_max_height` differs for MCP
    /// (1600) and REST (4000) callers. Unknown keys are the caller's check.
    pub fn parse(v: &Value, default_max_height: u32) -> Result<CaptureOptions, String> {
        let scale = match v.get("scale") {
            None | Some(Value::Null) => 1.0,
            Some(x) => match x.as_f64() {
                Some(f) if (0.5..=3.0).contains(&f) => f,
                _ => return Err("scale must be a number in 0.5..=3".into()),
            },
        };
        let wait_for = match v.get("wait_for") {
            None | Some(Value::Null) => None,
            Some(s) => Some(selector(s, "wait_for")?),
        };
        let mut actions = Vec::new();
        if let Some(a) = v.get("actions").filter(|a| !a.is_null()) {
            let list = a.as_array().ok_or("actions must be a list like [{\"click\": \"button\", \"text\": \"Graph\"}]")?;
            if list.len() > 5 {
                return Err("at most 5 actions".into());
            }
            for (i, item) in list.iter().enumerate() {
                let what = format!("actions[{i}]");
                let text = opt_text(item, "text", &what)?;
                let optional = match item.get("optional") {
                    None | Some(Value::Null) => false,
                    Some(Value::Bool(b)) => *b,
                    Some(_) => return Err(format!("{what}.optional must be true or false")),
                };
                let action = match (item.get("click"), item.get("scroll_into_view")) {
                    (Some(s), None) => Action::Click { selector: selector(s, &format!("{what}.click"))?, text, optional },
                    (None, Some(s)) => Action::ScrollIntoView { selector: selector(s, &format!("{what}.scroll_into_view"))?, text, optional },
                    _ => return Err(format!("{what} must have exactly one of click or scroll_into_view")),
                };
                actions.push(action);
            }
        }
        let mut hide = Vec::new();
        if let Some(h) = v.get("hide").filter(|h| !h.is_null()) {
            let list = h.as_array().ok_or("hide must be a list of CSS selectors")?;
            if list.len() > 10 {
                return Err("at most 10 hide selectors".into());
            }
            for (i, s) in list.iter().enumerate() {
                hide.push(selector(s, &format!("hide[{i}]"))?);
            }
        }
        let crop = match v.get("crop") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(Crop { selector: selector(&json!(s), "crop")?, text: None, padding: 0 }),
            Some(c @ Value::Object(_)) => Some(Crop {
                selector: selector(c.get("selector").unwrap_or(&Value::Null), "crop.selector")?,
                text: opt_text(c, "text", "crop")?,
                padding: int(c, "padding", 0, 0, 200).map_err(|e| format!("crop.{e}"))? as u32,
            }),
            Some(_) => return Err("crop must be {\"selector\": …, \"text\"?: …, \"padding\"?: …}".into()),
        };
        let full_page = match v.get("full_page") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err("full_page must be true or false".into()),
        };
        Ok(CaptureOptions {
            width: int(v, "width", 1280, 320, 4000)? as u32,
            height: int(v, "height", 800, 200, 4000)? as u32,
            scale,
            wait_for,
            wait_timeout_ms: int(v, "wait_timeout_ms", 10_000, 0, 30_000)?,
            settle_ms: int(v, "settle_ms", 500, 0, 5_000)?,
            actions,
            hide,
            crop,
            full_page,
            max_height: int(v, "max_height", default_max_height as u64, 100, 8000)? as u32,
        })
    }
}

/// A successful capture.
#[derive(Debug, Clone)]
pub struct CaptureResult {
    /// The stored artifact.
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Device pixels per CSS pixel of the stored image.
    pub scale_used: f64,
    /// The agent's copy when it had to be smaller than `png`.
    pub agent_png: Option<Vec<u8>>,
    pub agent_size: Option<(u32, u32)>,
    pub blocked: Vec<String>,
    pub closed_targets: Vec<String>,
    pub final_url: String,
    pub console_errors: Vec<String>,
}

/// The phase a capture was in (timeouts report it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Launch,
    Navigate,
    WaitFor,
    Actions,
    Capture,
}

impl std::fmt::Display for Phase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Phase::Launch => "starting the browser",
            Phase::Navigate => "loading the page",
            Phase::WaitFor => "waiting for wait_for",
            Phase::Actions => "running the actions",
            Phase::Capture => "capturing",
        })
    }
}

/// What a failed capture still learned (often why it failed).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Partial {
    pub blocked: Vec<String>,
    pub console_errors: Vec<String>,
    pub closed_targets: Vec<String>,
}

impl Partial {
    pub fn to_json(&self) -> Value {
        json!({"blocked": self.blocked, "console_errors": self.console_errors, "closed_targets": self.closed_targets})
    }
}

#[derive(Debug, Clone)]
pub enum CaptureError {
    Invalid(String),
    NoBrowser(String),
    Busy,
    Timeout { phase: Phase, partial: Partial },
    Navigation { error: String, partial: Partial },
    WaitFor { selector: String, ms: u64, partial: Partial },
    Policy { what: String, partial: Partial },
    TooLarge(String),
    Browser(String),
}

impl CaptureError {
    pub fn partial(&self) -> Option<&Partial> {
        match self {
            CaptureError::Timeout { partial, .. }
            | CaptureError::Navigation { partial, .. }
            | CaptureError::WaitFor { partial, .. }
            | CaptureError::Policy { partial, .. } => Some(partial),
            _ => None,
        }
    }
}

impl std::fmt::Display for CaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CaptureError::Invalid(m) | CaptureError::NoBrowser(m) | CaptureError::TooLarge(m) => f.write_str(m),
            CaptureError::Busy => f.write_str("screenshot capacity busy, try again in a few seconds"),
            CaptureError::Timeout { phase, .. } => write!(f, "screenshot timed out while {phase}"),
            CaptureError::Navigation { error, .. } => write!(f, "the page didn't load: {error}"),
            CaptureError::WaitFor { selector, ms, .. } => write!(f, "no element matched wait_for {selector:?} within {ms} ms"),
            CaptureError::Policy { what, .. } => write!(f, "{what}"),
            CaptureError::Browser(m) => write!(f, "browser error: {m}"),
        }
    }
}

impl std::error::Error for CaptureError {}

/// Takes captures. [`BrowserCapturer`] is the real one; server tests register a fake.
pub trait Capturer: Send + Sync {
    fn capture(&self, req: CaptureRequest) -> BoxFuture<'_, Result<CaptureResult, CaptureError>>;
    /// The settings in force (limits shown to callers).
    fn config(&self) -> CaptureConfig {
        CaptureConfig::default()
    }
}

/// Headless Edge/Chrome over the DevTools protocol.
pub struct BrowserCapturer {
    config: CaptureConfig,
    slots: Arc<Semaphore>,
}

impl BrowserCapturer {
    pub fn new(config: CaptureConfig) -> Self {
        let slots = Arc::new(Semaphore::new(config.max_concurrent.max(1)));
        BrowserCapturer { config, slots }
    }
}

impl Capturer for BrowserCapturer {
    fn capture(&self, req: CaptureRequest) -> BoxFuture<'_, Result<CaptureResult, CaptureError>> {
        Box::pin(async move {
            let exe = browser::discover(self.config.browser.as_deref(), &browser::candidates(), |p| p.is_file())?;
            let _slot = match tokio::time::timeout(self.config.slot_wait, self.slots.clone().acquire_owned()).await {
                Ok(Ok(permit)) => permit,
                _ => return Err(CaptureError::Busy),
            };
            let ua = browser::user_agent(browser::major_version(&exe).await, &req.marker_nonce);
            let state = FlowState::new();
            let cfg = self.config.clone();
            let mut launched: Option<browser::Browser> = None;
            let mut cdp_used: Option<cdp::Cdp> = None;
            let outcome = tokio::time::timeout(cfg.capture_timeout, async {
                let b = browser::Browser::launch(&exe, &req.profile_parent, req.options.width, req.options.height, &ua).await?;
                let (host, path) = (b.host.clone(), b.ws_path.clone());
                launched = Some(b);
                let (cdp, events) = cdp::Cdp::connect(&host, &path).await.map_err(|e| CaptureError::Browser(format!("DevTools connection: {e}")))?;
                cdp_used = Some(cdp.clone());
                run_flow(&cdp, events, &req, &cfg, &state).await
            })
            .await;
            if let Some(mut b) = launched {
                b.shutdown(cdp_used.as_ref()).await;
            }
            finish(outcome, &state)
        })
    }

    fn config(&self) -> CaptureConfig {
        self.config.clone()
    }
}

/// The flow against an already running DevTools endpoint (`127.0.0.1:<port>` + path), for the fake
/// endpoint of the tests: the same timeout and error handling as a real capture, minus the browser.
#[cfg(test)]
pub(crate) async fn capture_on(host: &str, path: &str, req: &CaptureRequest, cfg: &CaptureConfig) -> Result<CaptureResult, CaptureError> {
    let state = FlowState::new();
    let outcome = tokio::time::timeout(cfg.capture_timeout, async {
        let (cdp, events) = cdp::Cdp::connect(host, path).await.map_err(|e| CaptureError::Browser(format!("DevTools connection: {e}")))?;
        let r = run_flow(&cdp, events, req, cfg, &state).await;
        cdp.close();
        r
    })
    .await;
    finish(outcome, &state)
}

/// The phase and the report, shared between the flow and the timeout handler.
struct FlowState {
    phase: Mutex<Phase>,
    report: Arc<Mutex<Report>>,
}

impl FlowState {
    fn new() -> Self {
        FlowState { phase: Mutex::new(Phase::Launch), report: Arc::new(Mutex::new(Report::default())) }
    }
    fn set(&self, p: Phase) {
        *self.phase.lock().unwrap() = p;
    }
    fn partial(&self) -> Partial {
        let r = self.report.lock().unwrap();
        Partial { blocked: r.blocked.clone(), console_errors: r.console_errors.clone(), closed_targets: r.closed_targets.clone() }
    }
}

fn finish(outcome: Result<Result<CaptureResult, CaptureError>, tokio::time::error::Elapsed>, state: &FlowState) -> Result<CaptureResult, CaptureError> {
    match outcome {
        Ok(r) => r,
        Err(_) => Err(CaptureError::Timeout { phase: *state.phase.lock().unwrap(), partial: state.partial() }),
    }
}

/// Fail with the recorded policy failure, if any.
fn check_policy(state: &FlowState) -> Result<(), CaptureError> {
    let failure = state.report.lock().unwrap().policy_failure.clone();
    match failure {
        Some(what) => Err(CaptureError::Policy { what, partial: state.partial() }),
        None => Ok(()),
    }
}

fn browser_err(e: String) -> CaptureError {
    CaptureError::Browser(e)
}

async fn run_flow(
    cdp: &cdp::Cdp,
    events: mpsc::UnboundedReceiver<cdp::Event>,
    req: &CaptureRequest,
    cfg: &CaptureConfig,
    state: &FlowState,
) -> Result<CaptureResult, CaptureError> {
    let o = &req.options;
    // The browser session; our page target.
    cdp.call(None, "Browser.setDownloadBehavior", json!({"behavior": "deny"})).await.map_err(browser_err)?;
    let created = cdp.call(None, "Target.createTarget", json!({"url": "about:blank"})).await.map_err(browser_err)?;
    let target_id = created.get("targetId").and_then(Value::as_str).ok_or_else(|| browser_err("no target id".into()))?.to_string();
    let mut known: HashSet<String> = HashSet::from([target_id.clone()]);
    if let Ok(t) = cdp.call(None, "Target.getTargets", json!({})).await {
        for info in t.get("targetInfos").and_then(Value::as_array).into_iter().flatten() {
            if let Some(id) = info.get("targetId").and_then(Value::as_str) {
                known.insert(id.to_string());
            }
        }
    }
    let attached = cdp.call(None, "Target.attachToTarget", json!({"targetId": target_id, "flatten": true})).await.map_err(browser_err)?;
    let session = attached.get("sessionId").and_then(Value::as_str).ok_or_else(|| browser_err("no session id".into()))?.to_string();

    let (load_tx, mut loads) = mpsc::unbounded_channel();
    let watcher = Watcher {
        cdp: cdp.clone(),
        allowed: req.allowed_origin.clone(),
        origin_headers: req.origin_headers.clone(),
        page_session: session.clone(),
        known_targets: known,
        report: state.report.clone(),
        loads: load_tx,
    };
    let watch_task = tokio::spawn(watcher.run(events));
    let _abort = AbortOnDrop(watch_task);

    cdp.call(None, "Target.setDiscoverTargets", json!({"discover": true})).await.map_err(browser_err)?;
    let s = Some(session.as_str());
    for (method, params) in [
        ("Page.enable", json!({})),
        ("Runtime.enable", json!({})),
        ("Network.enable", json!({})),
        ("Network.setBypassServiceWorker", json!({"bypass": true})),
        ("Emulation.setDeviceMetricsOverride", json!({"width": o.width, "height": o.height, "deviceScaleFactor": o.scale, "mobile": false})),
        ("Fetch.enable", targets::fetch_enable_params()),
        ("Target.setAutoAttach", targets::auto_attach_params()),
    ] {
        cdp.call(s, method, params).await.map_err(|e| browser_err(format!("{method}: {e}")))?;
    }

    // Navigate and wait for the load event.
    state.set(Phase::Navigate);
    let nav = cdp.call(s, "Page.navigate", json!({"url": req.url})).await.map_err(browser_err)?;
    if let Some(err) = nav.get("errorText").and_then(Value::as_str).filter(|e| !e.is_empty()) {
        check_policy(state)?;
        return Err(CaptureError::Navigation { error: err.to_string(), partial: state.partial() });
    }
    match loads.recv().await {
        Some(targets::PageSignal::Load) => {}
        Some(targets::PageSignal::Gone(why)) => return Err(browser_err(format!("the page went away while loading: {why}"))),
        None => return Err(browser_err("the browser connection closed while loading".into())),
    }
    check_policy(state)?;
    let origin = page::call(cdp, &session, page::origin_fn(), json!({})).await.map_err(browser_err)?;
    let origin = origin.as_str().unwrap_or("");
    if Origin::of_url(origin).as_ref() != Some(&req.allowed_origin) {
        return Err(CaptureError::Policy {
            what: format!("the page left the allowed origin (now {})", policy::report_url(origin, false)),
            partial: state.partial(),
        });
    }

    // wait_for
    if let Some(sel) = &o.wait_for {
        state.set(Phase::WaitFor);
        let deadline = tokio::time::Instant::now() + Duration::from_millis(o.wait_timeout_ms);
        loop {
            let found = page::call(cdp, &session, &page::exists_fn(), json!({"selector": sel}))
                .await
                .map_err(|e| CaptureError::Invalid(format!("wait_for {sel:?}: {e}")))?;
            if found.as_bool() == Some(true) {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                check_policy(state)?;
                return Err(CaptureError::WaitFor { selector: sel.clone(), ms: o.wait_timeout_ms, partial: state.partial() });
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    // hide, actions, settle
    state.set(Phase::Actions);
    if !o.hide.is_empty() {
        let bad = page::call(cdp, &session, page::hide_fn(), json!({"selectors": o.hide})).await.map_err(browser_err)?;
        if let Some(sel) = bad.as_str() {
            return Err(CaptureError::Invalid(format!("hide: {sel:?} is not a valid CSS selector")));
        }
    }
    for (i, a) in o.actions.iter().enumerate() {
        let (action, sel, text, optional) = match a {
            Action::Click { selector, text, optional } => ("click", selector, text, *optional),
            Action::ScrollIntoView { selector, text, optional } => ("scroll", selector, text, *optional),
        };
        let done = page::call(cdp, &session, &page::act_fn(), json!({"action": action, "selector": sel, "text": text}))
            .await
            .map_err(|e| CaptureError::Invalid(format!("actions[{i}] {sel:?}: {e}")))?;
        if done.as_bool() != Some(true) {
            if optional {
                continue;
            }
            let with = text.as_deref().map(|t| format!(" with text {t:?}")).unwrap_or_default();
            return Err(CaptureError::Invalid(format!("actions[{i}]: no element matches {sel:?}{with}")));
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    tokio::time::sleep(Duration::from_millis(o.settle_ms)).await;
    check_policy(state)?;

    // The clip, in CSS pixels of the document.
    state.set(Phase::Capture);
    let clip = clip_of(cdp, &session, o).await?;
    let dsf = o.scale;
    let mut clip_scale = 1.0f64;
    let mut shot = capture_png(cdp, &session, &clip, clip_scale).await?;
    for _ in 0..3 {
        match next_scale(clip_scale, shot.bytes.len(), shot.width.max(shot.height), cfg.max_bytes, cfg.max_long_side) {
            None => break,
            Some(s) => {
                clip_scale = s;
                shot = capture_png(cdp, &session, &clip, clip_scale).await?;
            }
        }
    }
    if shot.bytes.len() > cfg.max_bytes || shot.width.max(shot.height) > cfg.max_long_side {
        return Err(CaptureError::TooLarge(format!(
            "the screenshot stays over {} KB / {} px even at the smallest scale; crop to an element (crop) or lower max_height",
            cfg.max_bytes / 1024,
            cfg.max_long_side
        )));
    }

    // The agent's copy.
    let mut agent_png = None;
    let mut agent_size = None;
    if req.agent_copy {
        if let Some(mut s) = agent_scale(clip_scale, &shot, &cfg.agent) {
            let mut a = capture_png(cdp, &session, &clip, s).await?;
            for _ in 0..2 {
                if a.bytes.len() <= cfg.agent.bytes {
                    break;
                }
                s = (s * (cfg.agent.bytes as f64 / a.bytes.len() as f64).sqrt() * 0.9).max(0.05);
                a = capture_png(cdp, &session, &clip, s).await?;
            }
            if a.bytes.len() > cfg.agent.bytes {
                return Err(CaptureError::TooLarge(format!(
                    "the image for you stays over {} KB; crop to an element (crop) or lower max_height",
                    cfg.agent.bytes / 1024
                )));
            }
            agent_size = Some((a.width, a.height));
            agent_png = Some(a.bytes);
        }
    }
    check_policy(state)?;

    let final_url = page::call(cdp, &session, "function forgeHref() { return location.href; }", json!({}))
        .await
        .ok()
        .and_then(|v| v.as_str().map(|s| policy::report_url(s, true)))
        .unwrap_or_default();
    let partial = state.partial();
    Ok(CaptureResult {
        png: shot.bytes,
        width: shot.width,
        height: shot.height,
        scale_used: dsf * clip_scale,
        agent_png,
        agent_size,
        blocked: partial.blocked,
        closed_targets: partial.closed_targets,
        final_url,
        console_errors: partial.console_errors,
    })
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A clip in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clip {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

async fn clip_of(cdp: &cdp::Cdp, session: &str, o: &CaptureOptions) -> Result<Clip, CaptureError> {
    let max_h = o.max_height as f64;
    if let Some(c) = &o.crop {
        let b = page::call(cdp, session, &page::box_fn(), json!({"selector": c.selector, "text": c.text}))
            .await
            .map_err(|e| CaptureError::Invalid(format!("crop {:?}: {e}", c.selector)))?;
        let num = |k: &str| b.get(k).and_then(Value::as_f64);
        let (Some(x), Some(y), Some(w), Some(h)) = (num("x"), num("y"), num("width"), num("height")) else {
            let with = c.text.as_deref().map(|t| format!(" with text {t:?}")).unwrap_or_default();
            return Err(CaptureError::Invalid(format!("crop: no visible element matches {:?}{with}", c.selector)));
        };
        return Ok(crop_clip(x, y, w, h, c.padding as f64, max_h));
    }
    if o.full_page {
        let size = page::call(cdp, session, page::size_fn(), json!({})).await.map_err(browser_err)?;
        let w = size.get("width").and_then(Value::as_f64).unwrap_or(o.width as f64).max(1.0);
        let h = size.get("height").and_then(Value::as_f64).unwrap_or(o.height as f64).max(1.0);
        return Ok(Clip { x: 0.0, y: 0.0, width: w.min(8000.0), height: h.min(max_h) });
    }
    Ok(Clip { x: 0.0, y: 0.0, width: o.width as f64, height: (o.height as f64).min(max_h) })
}

/// The box around a crop's matches, padded, clamped at 0, at most `max_h` high.
pub fn crop_clip(x: f64, y: f64, w: f64, h: f64, pad: f64, max_h: f64) -> Clip {
    let x0 = (x - pad).max(0.0).floor();
    let y0 = (y - pad).max(0.0).floor();
    let x1 = (x + w + pad).ceil();
    let y1 = (y + h + pad).ceil();
    Clip { x: x0, y: y0, width: (x1 - x0).max(1.0), height: (y1 - y0).clamp(1.0, max_h) }
}

struct Png {
    bytes: Vec<u8>,
    width: u32,
    height: u32,
}

async fn capture_png(cdp: &cdp::Cdp, session: &str, clip: &Clip, scale: f64) -> Result<Png, CaptureError> {
    use base64::Engine as _;
    let r = cdp
        .call(
            Some(session),
            "Page.captureScreenshot",
            json!({
                "format": "png",
                "captureBeyondViewport": true,
                "clip": {"x": clip.x, "y": clip.y, "width": clip.width, "height": clip.height, "scale": scale},
            }),
        )
        .await
        .map_err(browser_err)?;
    let data = r.get("data").and_then(Value::as_str).ok_or_else(|| browser_err("no screenshot data".into()))?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| browser_err(format!("screenshot data: {e}")))?;
    let (width, height) = png_size(&bytes).ok_or_else(|| browser_err("the browser returned something that isn't a PNG".into()))?;
    Ok(Png { bytes, width, height })
}

/// Width and height from a PNG's IHDR chunk (no decoding).
pub fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    const SIG: &[u8] = b"\x89PNG\r\n\x1a\n";
    if png.len() < 24 || &png[..8] != SIG || &png[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(png[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(png[20..24].try_into().ok()?);
    (w > 0 && h > 0).then_some((w, h))
}

/// The smallest clip scale tried.
pub const MIN_SCALE: f64 = 0.25;

/// The next, lower clip scale while a capture is over the stored limits; `None` when it fits or the
/// floor is reached. `scale × min(sqrt(bytes limit / bytes), long limit / long) × 0.9`, at least 0.25.
pub fn next_scale(scale: f64, bytes: usize, long_side: u32, max_bytes: usize, max_long: u32) -> Option<f64> {
    if bytes <= max_bytes && long_side <= max_long {
        return None;
    }
    if scale <= MIN_SCALE {
        return None;
    }
    let by_bytes = if bytes > max_bytes { (max_bytes as f64 / bytes as f64).sqrt() } else { 1.0 };
    let by_long = if long_side > max_long { max_long as f64 / long_side as f64 } else { 1.0 };
    Some((scale * by_bytes.min(by_long) * 0.9).max(MIN_SCALE))
}

/// The clip scale of the agent's copy, or `None` when the stored image already fits what the model
/// sees.
fn agent_scale(stored_scale: f64, shot: &Png, lim: &AgentImageLimits) -> Option<f64> {
    agent_scale_for(stored_scale, shot.width, shot.height, shot.bytes.len(), lim)
}

pub fn agent_scale_for(stored_scale: f64, w: u32, h: u32, bytes: usize, lim: &AgentImageLimits) -> Option<f64> {
    let long = w.max(h) as f64;
    let pixels = w as f64 * h as f64;
    if long <= lim.long_side as f64 && pixels <= lim.pixels as f64 && bytes <= lim.bytes {
        return None;
    }
    let mut f = (lim.long_side as f64 / long).min((lim.pixels as f64 / pixels).sqrt()).min(1.0);
    if bytes > lim.bytes {
        f = f.min((lim.bytes as f64 / bytes as f64).sqrt() * 0.9);
    }
    // A hair under the limits, so rounding of the clip doesn't land one pixel over.
    Some((stored_scale * f * 0.995).max(0.05))
}

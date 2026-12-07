//! The event side of a capture: every DevTools event of every session goes through [`Watcher`].
//!
//! - `Fetch.requestPaused` (any session): the origin policy decides; same origin continues (with the
//!   origin headers), anything else fails with `BlockedByClient` and is reported.
//! - `Target.attachedToTarget` (auto-attach): iframes and workers get interception set up on their
//!   own session **before** they may run; service workers are closed; any other type is closed and
//!   fails the capture.
//! - `Target.targetCreated` of a page that isn't ours (a popup): closed and reported.
//! - `Network.webSocketCreated` to another origin: fails the capture.
//! - `Runtime.exceptionThrown`: collected.
//! - `Page.loadEventFired` on the page session, and the page going away (a crashed renderer): handed
//!   to the flow.

use super::cdp::{Cdp, Event};
use super::policy::{self, Decision, Origin};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

/// The most blocked URLs and console errors kept.
pub const MAX_REPORTED: usize = 20;
const MAX_CONSOLE: usize = 10;

/// What the events showed so far; read by the flow (results and partial results).
#[derive(Debug, Default, Clone)]
pub struct Report {
    pub blocked: Vec<String>,
    pub closed_targets: Vec<String>,
    pub console_errors: Vec<String>,
    /// The first policy failure (unsupported target, foreign WebSocket): the capture fails with it.
    pub policy_failure: Option<String>,
}

impl Report {
    fn block(&mut self, url: &str) {
        let u = policy::report_url(url, false);
        if self.blocked.len() < MAX_REPORTED && !self.blocked.contains(&u) {
            self.blocked.push(u);
        }
    }
    fn fail(&mut self, what: String) {
        if self.policy_failure.is_none() {
            self.policy_failure = Some(what);
        }
    }
}

/// The parameters of interception, shared by the page session and every child session.
pub fn fetch_enable_params() -> Value {
    json!({"patterns": [{"urlPattern": "*", "requestStage": "Request"}]})
}

pub fn auto_attach_params() -> Value {
    json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true})
}

/// What the flow hears about its page.
#[derive(Debug, Clone, PartialEq)]
pub enum PageSignal {
    Load,
    Gone(String),
}

/// The event loop of one capture.
pub struct Watcher {
    pub cdp: Cdp,
    pub allowed: Origin,
    pub origin_headers: Vec<(String, String)>,
    pub page_session: String,
    /// Targets that may exist: ours and those open before discovery started.
    pub known_targets: HashSet<String>,
    pub report: Arc<Mutex<Report>>,
    /// What happens to the page session.
    pub loads: mpsc::UnboundedSender<PageSignal>,
}

impl Watcher {
    /// Handle events until the connection ends.
    pub async fn run(self, mut events: mpsc::UnboundedReceiver<Event>) {
        let this = Arc::new(self);
        while let Some(ev) = events.recv().await {
            this.handle(ev);
        }
    }

    fn handle(self: &Arc<Self>, ev: Event) {
        let session = ev.session.as_deref();
        match ev.method.as_str() {
            "Fetch.requestPaused" => self.request_paused(session, &ev.params),
            // Auto-attached children come on their parent's session; the browser-session event is the
            // answer to our own `attachToTarget` of the page.
            "Target.attachedToTarget" if session.is_some() => {
                let this = self.clone();
                // A task per child, so its setup (four round trips) doesn't hold up other events.
                tokio::spawn(async move { this.attached(ev.params).await });
            }
            "Target.targetCreated" => self.target_created(&ev.params),
            "Network.webSocketCreated" => {
                let url = ev.params.get("url").and_then(Value::as_str).unwrap_or("");
                let http = url.replacen("wss://", "https://", 1).replacen("ws://", "http://", 1);
                if policy::decide(&http, &self.allowed) == Decision::Block {
                    let shown = Origin::of_url(&http).map(|o| o.to_string()).unwrap_or_else(|| policy::report_url(url, false));
                    self.report.lock().unwrap().fail(format!("the page opened a WebSocket to {shown}, which screenshots don't allow"));
                }
            }
            "Runtime.exceptionThrown" => {
                let d = &ev.params["exceptionDetails"];
                let text = d.pointer("/exception/description").and_then(Value::as_str).or_else(|| d.get("text").and_then(Value::as_str)).unwrap_or("exception");
                let text: String = text.chars().take(300).collect();
                let mut r = self.report.lock().unwrap();
                if r.console_errors.len() < MAX_CONSOLE {
                    r.console_errors.push(text);
                }
            }
            "Page.loadEventFired" if session == Some(self.page_session.as_str()) => {
                let _ = self.loads.send(PageSignal::Load);
            }
            "Inspector.detached" if session == Some(self.page_session.as_str()) => {
                let reason = ev.params.get("reason").and_then(Value::as_str).unwrap_or("detached");
                let _ = self.loads.send(PageSignal::Gone(reason.to_string()));
            }
            "Target.detachedFromTarget" if ev.params.get("sessionId").and_then(Value::as_str) == Some(self.page_session.as_str()) => {
                let _ = self.loads.send(PageSignal::Gone("the page closed".into()));
            }
            _ => {}
        }
    }

    fn request_paused(&self, session: Option<&str>, p: &Value) {
        let Some(id) = p.get("requestId").and_then(Value::as_str) else { return };
        let url = p.pointer("/request/url").and_then(Value::as_str).unwrap_or("");
        if policy::decide(url, &self.allowed) == Decision::Allow {
            let mut params = json!({"requestId": id});
            if !self.origin_headers.is_empty() {
                let mut headers: Vec<Value> = p
                    .pointer("/request/headers")
                    .and_then(Value::as_object)
                    .map(|h| {
                        h.iter()
                            .filter(|(k, _)| !self.origin_headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(k)))
                            .map(|(k, v)| json!({"name": k, "value": v.as_str().unwrap_or("")}))
                            .collect()
                    })
                    .unwrap_or_default();
                headers.extend(self.origin_headers.iter().map(|(k, v)| json!({"name": k, "value": v})));
                params["headers"] = Value::Array(headers);
            }
            self.cdp.send(session, "Fetch.continueRequest", params);
        } else {
            self.report.lock().unwrap().block(url);
            self.cdp.send(session, "Fetch.failRequest", json!({"requestId": id, "errorReason": "BlockedByClient"}));
        }
    }

    async fn attached(&self, p: Value) {
        let Some(child) = p.get("sessionId").and_then(Value::as_str) else { return };
        let info = &p["targetInfo"];
        let kind = info.get("type").and_then(Value::as_str).unwrap_or("");
        let target_id = info.get("targetId").and_then(Value::as_str).unwrap_or("");
        let url = policy::report_url(info.get("url").and_then(Value::as_str).unwrap_or(""), false);
        match kind {
            "iframe" | "worker" | "shared_worker" => {
                // Interception first; the child can't send a request before it is in place.
                // A dedicated worker has no Fetch domain of its own: its requests go through the page's
                // interception (the real-browser test checks that).
                let fetch = self.cdp.call(Some(child), "Fetch.enable", fetch_enable_params()).await;
                let page_intercepts = kind == "worker" && fetch.as_ref().is_err_and(|e| e.contains("wasn't found"));
                if let (Err(e), false) = (&fetch, page_intercepts) {
                    self.report.lock().unwrap().fail(format!("couldn't intercept the requests of a {kind} target: {e}"));
                    self.cdp.send(None, "Target.closeTarget", json!({"targetId": target_id}));
                    return;
                }
                // Not every target has the Network domain (workers may not); that's fine.
                let _ = self.cdp.call(Some(child), "Network.setBypassServiceWorker", json!({"bypass": true})).await;
                let _ = self.cdp.call(Some(child), "Target.setAutoAttach", auto_attach_params()).await;
                self.cdp.send(Some(child), "Runtime.runIfWaitingForDebugger", json!({}));
            }
            "service_worker" => {
                self.cdp.send(None, "Target.closeTarget", json!({"targetId": target_id}));
                self.report.lock().unwrap().closed_targets.push(format!("service_worker {url}"));
            }
            other => {
                self.cdp.send(None, "Target.closeTarget", json!({"targetId": target_id}));
                let mut r = self.report.lock().unwrap();
                r.closed_targets.push(format!("{other} {url}"));
                r.fail(format!("the page started a {other} target, which screenshots don't support"));
            }
        }
    }

    fn target_created(&self, p: &Value) {
        let info = &p["targetInfo"];
        if info.get("type").and_then(Value::as_str) != Some("page") {
            return;
        }
        let id = info.get("targetId").and_then(Value::as_str).unwrap_or("");
        // Only pages opened by a page (popups, `target=_blank`) have an opener; the browser's own
        // tabs don't, and closing those can take our renderer down.
        let opened_by_page = info.get("openerId").and_then(Value::as_str).is_some_and(|o| !o.is_empty());
        if !opened_by_page || self.known_targets.contains(id) {
            return;
        }
        self.cdp.send(None, "Target.closeTarget", json!({"targetId": id}));
        let url = policy::report_url(info.get("url").and_then(Value::as_str).unwrap_or(""), false);
        self.report.lock().unwrap().closed_targets.push(format!("page {url}"));
    }
}

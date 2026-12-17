//! The channel to Forge (design 9.3). The helper is only a client: every request carries a nonce, the time and an
//! HMAC under the pairing key, and a response without a valid MAC is discarded, so a process that binds Forge's port
//! while Forge is down can't feed the helper requests. Responses are size-capped before anything is parsed.

use crate::clock::Clock;
use chrono::{DateTime, Utc};
use forge_grants::channel::{request_mac, verify_response, MAC_HEADER, NONCE_HEADER, TIME_HEADER};
use forge_grants::text::{LABEL_MAX, PATH_MAX, REASON_MAX};
use forge_grants::{GrantRequest, Risk};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

/// Response cap (9.3).
pub const MAX_RESPONSE: usize = 256 * 1024;
/// Pending requests per poll (9.3).
pub const MAX_PENDING: usize = 50;
/// JSON nesting (9.3).
pub const MAX_DEPTH: usize = 8;
pub const PENDING_PATH: &str = "/api/grant-helper/pending";
pub const REPORT_PATH: &str = "/api/grant-helper/report";
const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Approved,
    Applied,
    Denied,
    Failed,
    /// The desktop approval failed at the re-authentication: a note on the request, which stays pending.
    ReauthFailed,
    Revoked,
    Cleaned,
    CleanupIncomplete,
}

/// `POST /api/grant-helper/report`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub id: String,
    pub digest: String,
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<Risk>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<String>,
}

impl Report {
    pub fn new(id: &str, digest: &str, outcome: Outcome) -> Report {
        Report {
            id: id.to_string(),
            digest: digest.to_string(),
            outcome,
            resolved_path: None,
            duration_s: None,
            risk: None,
            detail: None,
            trigger: None,
        }
    }

    pub fn detail(mut self, d: impl Into<String>) -> Report {
        self.detail = Some(forge_grants::text::one_line(&d.into(), 900));
        self
    }

    pub fn trigger(mut self, t: &str) -> Report {
        self.trigger = Some(t.to_string());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RevokeAsk {
    pub id: String,
    pub trigger: String,
}

/// What a poll returned, after the caps.
#[derive(Debug, Clone)]
pub struct Pending {
    pub boot_id: String,
    pub server_time: Option<DateTime<Utc>>,
    pub requests: Vec<GrantRequest>,
    /// Items that did not parse (an unknown kind, a bad shape): refused, never shown.
    pub dropped: usize,
    pub revoke: Vec<RevokeAsk>,
    pub active: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    /// No answer (connection, timeout, a response that failed a check): counts as "Forge unreachable".
    Unreachable(String),
    /// The response's MAC did not verify (wrong key after a re-pairing, or an impostor).
    BadMac(String),
    /// Forge answered 401 with the code `stale_key`: it holds another pairing key (replaced there). The answer is
    /// unsigned, so the only consequence is the pairing-code flow, which the user confirms in Forge.
    StaleKey(String),
    TooLarge,
    /// A valid answer that is out of bounds or the wrong shape: counts as no response.
    Malformed(String),
    /// Forge refused (status, message): the caller decides what that means.
    Rejected {
        status: u16,
        message: String,
    },
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LinkError::Unreachable(m) => write!(f, "Forge is unreachable: {m}"),
            LinkError::BadMac(m) => write!(f, "can't verify Forge (pairing changed?): {m}"),
            LinkError::StaleKey(m) => {
                write!(f, "Forge no longer accepts this helper's pairing key: {m}")
            }
            LinkError::TooLarge => write!(f, "response over {MAX_RESPONSE} bytes"),
            LinkError::Malformed(m) => write!(f, "out-of-bounds response: {m}"),
            LinkError::Rejected { status, message } => {
                write!(f, "Forge answered {status}: {message}")
            }
        }
    }
}

impl std::error::Error for LinkError {}

pub trait ForgeLink: Send + Sync {
    fn pending(&self) -> Result<Pending, LinkError>;
    fn report(&self, r: &Report) -> Result<(), LinkError>;
}

fn depth(v: &Value) -> usize {
    match v {
        Value::Array(a) => 1 + a.iter().map(depth).max().unwrap_or(0),
        Value::Object(o) => 1 + o.values().map(depth).max().unwrap_or(0),
        _ => 0,
    }
}

fn over(s: &str, max: usize) -> bool {
    s.chars().count() > max
}

/// String caps of 6.5 on one request (Forge sanitises before sending; anything longer is not from Forge).
fn strings_in_bounds(r: &GrantRequest) -> bool {
    let q = &r.requester;
    ![
        (&r.id, 32),
        (&r.reason, REASON_MAX),
        (&r.access.path().to_string(), PATH_MAX),
    ]
    .iter()
    .any(|(s, m)| over(s, *m))
        && ![
            &q.project, &q.run_id, &q.exec_id, &q.node, &q.role, &q.worker, &q.user,
        ]
        .iter()
        .any(|o| o.as_deref().is_some_and(|s| over(s, LABEL_MAX)))
}

/// Parse and bound the body of a pending response. Out of bounds (too large, too deep, more than 50 pending items,
/// a string over its cap) is an error: the helper treats it as "no response".
pub fn parse_pending(body: &[u8]) -> Result<Pending, LinkError> {
    if body.len() > MAX_RESPONSE {
        return Err(LinkError::TooLarge);
    }
    let v: Value = serde_json::from_slice(body).map_err(|e| LinkError::Malformed(e.to_string()))?;
    if depth(&v) > MAX_DEPTH {
        return Err(LinkError::Malformed(format!("nesting over {MAX_DEPTH}")));
    }
    let o = v
        .as_object()
        .ok_or_else(|| LinkError::Malformed("not an object".into()))?;
    let items = o
        .get("pending")
        .and_then(Value::as_array)
        .ok_or_else(|| LinkError::Malformed("no pending list".into()))?;
    if items.len() > MAX_PENDING {
        return Err(LinkError::Malformed(format!(
            "{} pending items (at most {MAX_PENDING})",
            items.len()
        )));
    }
    let mut requests = vec![];
    let mut dropped = 0;
    for it in items {
        match serde_json::from_value::<GrantRequest>(it.clone()) {
            Ok(r) if strings_in_bounds(&r) => requests.push(r),
            Ok(_) => return Err(LinkError::Malformed("a string over its cap".into())),
            Err(_) => dropped += 1,
        }
    }
    let revoke: Vec<RevokeAsk> = match o.get("revoke") {
        None => vec![],
        Some(r) => serde_json::from_value(r.clone())
            .map_err(|e| LinkError::Malformed(format!("revoke: {e}")))?,
    };
    if revoke.len() > 4 * MAX_PENDING
        || revoke
            .iter()
            .any(|r| over(&r.id, 32) || over(&r.trigger, LABEL_MAX))
    {
        return Err(LinkError::Malformed("revoke list out of bounds".into()));
    }
    let active: Vec<String> = match o.get("active") {
        None => vec![],
        Some(a) => serde_json::from_value(a.clone())
            .map_err(|e| LinkError::Malformed(format!("active: {e}")))?,
    };
    if active.len() > 4 * MAX_PENDING || active.iter().any(|a| over(a, 32)) {
        return Err(LinkError::Malformed("active list out of bounds".into()));
    }
    Ok(Pending {
        boot_id: o
            .get("boot_id")
            .and_then(Value::as_str)
            .filter(|s| !over(s, 64))
            .ok_or_else(|| LinkError::Malformed("no boot id".into()))?
            .to_string(),
        server_time: o
            .get("server_time")
            .and_then(|t| serde_json::from_value(t.clone()).ok()),
        requests,
        dropped,
        revoke,
        active,
    })
}

/// A response without a MAC. Forge MACs every answer of the grant routes, so an answer without one did not come from
/// them: while Forge restarts, the reverse proxy (IIS) or the router before the grant routes are mounted answer 404 or
/// 5xx with an HTML or empty body. That is "Forge is not there yet", not a pairing problem; any other status without a
/// MAC stays a bad MAC.
pub fn unmaced(status: u16) -> LinkError {
    if status == 404 || (500..=599).contains(&status) {
        LinkError::Unreachable(format!(
            "HTTP {status} without a MAC (Forge or its proxy is restarting?)"
        ))
    } else {
        LinkError::BadMac(format!("no MAC on the response (HTTP {status})"))
    }
}

/// An unsigned answer with its body: a 401 whose JSON carries `"code": "stale_key"` is a stale pairing key; anything
/// else is as [`unmaced`].
pub fn unsigned_answer(status: u16, body: &[u8]) -> LinkError {
    if status == 401 {
        let v: Option<Value> = serde_json::from_slice(body).ok();
        if let Some(v) = v.filter(|v| v["code"] == "stale_key") {
            let m = v["error"].as_str().unwrap_or("stale key");
            return LinkError::StaleKey(forge_grants::text::one_line(m, 200));
        }
    }
    unmaced(status)
}

/// The real channel over loopback HTTP.
pub struct HttpLink {
    base: String,
    key: Vec<u8>,
    agent: ureq::Agent,
    clock: Arc<dyn Clock>,
}

impl HttpLink {
    pub fn new(base_url: &str, key: &[u8], clock: Arc<dyn Clock>) -> HttpLink {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(TIMEOUT))
            .timeout_per_read(Some(TIMEOUT))
            .timeout_global(Some(Duration::from_secs(15)))
            .http_status_as_error(false)
            .max_redirects(0)
            .proxy(None)
            .user_agent("forge-grant-helper")
            .build()
            .into();
        HttpLink {
            base: base_url.trim_end_matches('/').to_string(),
            key: key.to_vec(),
            agent,
            clock,
        }
    }

    /// One MAC'd round trip; returns the verified status and body.
    fn call(&self, method: &str, path: &str, body: &[u8]) -> Result<(u16, Vec<u8>), LinkError> {
        let mut nonce_bytes = [0u8; 16];
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut nonce_bytes);
        let nonce = forge_grants::request::hex(&nonce_bytes);
        let time = self.clock.now().timestamp();
        let mac = request_mac(&self.key, method, path, &nonce, time, body);
        let url = format!("{}{path}", self.base);
        let unreachable = |e: ureq::Error| LinkError::Unreachable(e.to_string());
        let mut resp = if method == "GET" {
            self.agent
                .get(&url)
                .header(NONCE_HEADER, &nonce)
                .header(TIME_HEADER, &time.to_string())
                .header(MAC_HEADER, &mac)
                .call()
        } else {
            self.agent
                .post(&url)
                .header(NONCE_HEADER, &nonce)
                .header(TIME_HEADER, &time.to_string())
                .header(MAC_HEADER, &mac)
                .header("content-type", "application/json")
                .send(body)
        }
        .map_err(unreachable)?;
        let status = resp.status().as_u16();
        let their_mac = resp
            .headers()
            .get(MAC_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        let bytes = match resp
            .body_mut()
            .with_config()
            .limit(MAX_RESPONSE as u64 + 1)
            .read_to_vec()
        {
            Ok(b) if b.len() <= MAX_RESPONSE => b,
            Ok(_) => return Err(LinkError::TooLarge),
            Err(ureq::Error::BodyExceedsLimit(_)) => return Err(LinkError::TooLarge),
            Err(e) => return Err(unreachable(e)),
        };
        let Some(their_mac) = their_mac else {
            return Err(unsigned_answer(status, &bytes));
        };
        verify_response(&self.key, &nonce, status, &bytes, &their_mac)
            .map_err(|e| LinkError::BadMac(e.to_string()))?;
        Ok((status, bytes))
    }

    fn rejected(status: u16, body: &[u8]) -> LinkError {
        let message = serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|v| v["error"].as_str().map(String::from))
            .unwrap_or_default();
        LinkError::Rejected {
            status,
            message: forge_grants::text::one_line(&message, 200),
        }
    }
}

impl ForgeLink for HttpLink {
    fn pending(&self) -> Result<Pending, LinkError> {
        let (status, body) = self.call("GET", PENDING_PATH, b"")?;
        if status != 200 {
            return Err(Self::rejected(status, &body));
        }
        parse_pending(&body)
    }

    fn report(&self, r: &Report) -> Result<(), LinkError> {
        let body = serde_json::to_vec(r).map_err(|e| LinkError::Malformed(e.to_string()))?;
        let (status, resp) = self.call("POST", REPORT_PATH, &body)?;
        if status == 200 {
            Ok(())
        } else {
            Err(Self::rejected(status, &resp))
        }
    }
}

/// A link whose key can be replaced while the helper runs (pairing again from the tray).
pub struct SwitchLink {
    inner: std::sync::RwLock<Arc<dyn ForgeLink>>,
}

impl SwitchLink {
    pub fn new(first: Arc<dyn ForgeLink>) -> SwitchLink {
        SwitchLink {
            inner: std::sync::RwLock::new(first),
        }
    }

    pub fn set(&self, next: Arc<dyn ForgeLink>) {
        *self.inner.write().unwrap() = next;
    }
}

impl ForgeLink for SwitchLink {
    fn pending(&self) -> Result<Pending, LinkError> {
        let l = self.inner.read().unwrap().clone();
        l.pending()
    }

    fn report(&self, r: &Report) -> Result<(), LinkError> {
        let l = self.inner.read().unwrap().clone();
        l.report(r)
    }
}

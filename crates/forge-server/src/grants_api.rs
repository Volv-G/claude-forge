//! Access grants over HTTP and MCP (docs/design/access-grants.md, section 9): the REST routes of the UI, the
//! MAC-authenticated endpoints of the desktop grant helper, the pairing key, and the MCP tools `request_access`,
//! `access_status` and `release_access` of the Prime, overseer and agent surfaces.
//!
//! There is deliberately **no approve route and no approve tool**: the decisive click is the helper's desktop
//! dialog. Everything here can make a request appear, deny it or ask for removal, never add access.

use crate::auth::{AuthMethod, Principal, CSRF_HEADER};
use crate::support::{opt_str, req_str, tool};
use crate::{err, ApiError, ApiResult, AppState};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use forge_engine::grants::{
    outcome_text, status_text, Grant, GrantError, GrantStatus, HelperReport, Requested,
};
use forge_engine::GrantAsker;
use forge_grants::channel::{self, NonceCache, KEY_LEN, MAC_HEADER, NONCE_HEADER, TIME_HEADER};
use forge_grants::{GrantScope, Mode};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

/// A helper that has not completed a verified poll for this long counts as not connected.
pub(crate) const HELPER_STALE: Duration = Duration::from_secs(30);
/// At most this many pending requests per poll (the helper's own cap, design 9.3).
const MAX_PENDING_PER_POLL: usize = 50;
/// The helper's report body is small; anything larger is refused.
const MAX_REPORT_BYTES: usize = 16 * 1024;

pub(crate) const PENDING_PATH: &str = "/api/grant-helper/pending";
pub(crate) const REPORT_PATH: &str = "/api/grant-helper/report";

/// Forge's side of the helper pairing: the key, whether the helper polls, replay protection.
pub(crate) struct GrantHelper {
    dir: PathBuf,
    key: RwLock<Option<[u8; KEY_LEN]>>,
    /// Unpaired while grants were still active: the key keeps working for the helper until they are revoked, but no
    /// new requests are possible (tools hidden).
    retiring: RwLock<bool>,
    last_poll: Mutex<Option<(Instant, chrono::DateTime<chrono::Utc>)>>,
    /// The last helper poll that failed verification: when, why, and when it was last logged. Cleared by a verified
    /// poll and by a new pairing.
    rejected: Mutex<Option<Rejection>>,
    nonces: Mutex<NonceCache>,
    /// New on every start: the helper sees a Forge restart.
    boot_id: String,
    /// Pairing codes in flight (docs/access-grants.md, "Install").
    pairings: crate::helper_pairing::Pairings,
}

/// A rejected helper poll (no secrets: only the reason code).
struct Rejection {
    at: chrono::DateTime<chrono::Utc>,
    reason: &'static str,
    logged: Instant,
}

/// Rejected polls are logged at most this often (the helper polls every 5 s).
const REJECTION_LOG_EVERY: Duration = Duration::from_secs(60);

/// The reason code of a failed verification. A MAC that doesn't match with a key in place means the helper holds
/// another key (the pairing key was replaced).
fn rejection_reason(e: &channel::ChannelError) -> &'static str {
    use channel::ChannelError::*;
    match e {
        BadMac => "stale_key",
        Stale => "clock_skew",
        Replayed => "replayed",
        BadKey | BadNonce => "bad_signature",
    }
}

fn random_hex(n: usize) -> String {
    (0..n)
        .map(|_| format!("{:02x}", rand::random::<u8>()))
        .collect()
}

impl GrantHelper {
    pub(crate) fn open(data_dir: &std::path::Path) -> GrantHelper {
        let dir = data_dir.join("grants");
        let read = |name: &str| {
            std::fs::read_to_string(dir.join(name))
                .ok()
                .and_then(|s| channel::parse_key(&s).ok())
        };
        let (key, retiring) = match read("helper.key") {
            Some(k) => (Some(k), false),
            None => match read("helper.key.retiring") {
                Some(k) => (Some(k), true),
                None => (None, false),
            },
        };
        for name in ["helper.key", "helper.key.retiring"] {
            warn_if_readable(&dir.join(name));
        }
        GrantHelper {
            dir,
            key: RwLock::new(key),
            retiring: RwLock::new(retiring),
            last_poll: Mutex::new(None),
            rejected: Mutex::new(None),
            nonces: Mutex::new(NonceCache::default()),
            boot_id: random_hex(8),
            pairings: Default::default(),
        }
    }

    /// A helper is paired: the tools are listed and requests can be made.
    pub(crate) fn paired(&self) -> bool {
        self.key.read().unwrap().is_some() && !*self.retiring.read().unwrap()
    }

    /// Paired, and the helper completed a verified poll recently.
    pub(crate) fn connected(&self) -> bool {
        self.paired()
            && self
                .last_poll
                .lock()
                .unwrap()
                .is_some_and(|(t, _)| t.elapsed() < HELPER_STALE)
    }

    fn key(&self) -> Option<[u8; KEY_LEN]> {
        *self.key.read().unwrap()
    }

    fn status(&self) -> Value {
        let last = self.last_poll.lock().unwrap().map(|(_, at)| at);
        let rejected = self.rejected.lock().unwrap();
        let (rejected_at, rejected_reason) = match rejected.as_ref() {
            Some(r) => (json!(r.at), json!(r.reason)),
            None => (Value::Null, Value::Null),
        };
        json!({"paired": self.paired(), "connected": self.connected(), "retiring": *self.retiring.read().unwrap(), "last_poll_at": last, "last_rejected_at": rejected_at, "last_rejected_reason": rejected_reason})
    }

    /// Remember a rejected poll; the log line is rate-limited and carries only the reason code.
    fn reject(&self, reason: &'static str) {
        let mut g = self.rejected.lock().unwrap();
        let log = g
            .as_ref()
            .is_none_or(|r| r.reason != reason || r.logged.elapsed() >= REJECTION_LOG_EVERY);
        let logged = match (log, g.as_ref()) {
            (false, Some(r)) => r.logged,
            _ => Instant::now(),
        };
        if log {
            tracing::warn!(reason, "grant helper poll rejected");
        }
        *g = Some(Rejection {
            at: chrono::Utc::now(),
            reason,
            logged,
        });
    }

    /// A new key (replacing any old one); returned once.
    fn pair(&self) -> std::io::Result<String> {
        let key: [u8; KEY_LEN] = std::array::from_fn(|_| rand::random::<u8>());
        std::fs::create_dir_all(&self.dir)?;
        let _ = std::fs::remove_file(self.dir.join("helper.key.retiring"));
        // A new temporary file is created with the restricted DACL (this account, SYSTEM, Administrators) as part of
        // the create call, the key is written into it, then it is renamed (the DACL moves with it). The file never
        // has the folder's inherited DACL, so nobody else can open it, not even before the key is in it.
        let (tmp, path) = (self.dir.join("helper.key.tmp"), self.dir.join("helper.key"));
        let _ = std::fs::remove_file(&tmp);
        let written = forge_engine::util::acl::create_private(&tmp).and_then(|mut f| {
            use std::io::Write as _;
            f.write_all(channel::key_hex(&key).as_bytes())?;
            f.sync_all()
        });
        if let Err(e) = written {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        std::fs::rename(&tmp, &path)?;
        warn_if_readable(&path);
        *self.key.write().unwrap() = Some(key);
        *self.retiring.write().unwrap() = false;
        *self.last_poll.lock().unwrap() = None;
        *self.rejected.lock().unwrap() = None;
        Ok(channel::key_hex(&key))
    }

    /// Unpair: with active grants the key keeps serving the helper (retiring) until they are revoked.
    fn unpair(&self, active: bool) -> std::io::Result<()> {
        if self.key().is_none() {
            return Ok(());
        }
        if active {
            let from = self.dir.join("helper.key");
            if from.exists() {
                std::fs::rename(from, self.dir.join("helper.key.retiring"))?;
            }
            *self.retiring.write().unwrap() = true;
        } else {
            let _ = std::fs::remove_file(self.dir.join("helper.key"));
            let _ = std::fs::remove_file(self.dir.join("helper.key.retiring"));
            *self.key.write().unwrap() = None;
            *self.retiring.write().unwrap() = false;
            *self.last_poll.lock().unwrap() = None;
        }
        Ok(())
    }

    /// Verify a helper request's MAC headers; `Ok(nonce)` on success.
    fn verify(
        &self,
        headers: &HeaderMap,
        method: &str,
        path: &str,
        body: &[u8],
    ) -> Result<([u8; KEY_LEN], String), Response> {
        let unauthorized = |m: &str| (StatusCode::UNAUTHORIZED, m.to_string()).into_response();
        if crate::auth::came_through_proxy(headers) {
            return Err((
                StatusCode::FORBIDDEN,
                "the grant helper endpoints are only available locally",
            )
                .into_response());
        }
        let Some(key) = self.key() else {
            return Err(unauthorized("no grant helper is paired"));
        };
        let h = |n: &str| {
            headers
                .get(n)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        };
        let (Some(nonce), Some(time), Some(mac)) = (h(NONCE_HEADER), h(TIME_HEADER), h(MAC_HEADER))
        else {
            self.reject("bad_signature");
            return Err(unauthorized("missing grant helper MAC headers"));
        };
        let Ok(time) = time.trim().parse::<i64>() else {
            self.reject("bad_signature");
            return Err(unauthorized("invalid time"));
        };
        let now = chrono::Utc::now().timestamp();
        channel::verify_request(
            &key,
            method,
            path,
            &nonce,
            time,
            body,
            &mac,
            now,
            &mut self.nonces.lock().unwrap(),
        )
        .map_err(|e| {
            let reason = rejection_reason(&e);
            self.reject(reason);
            if reason == "stale_key" {
                // Unsigned (the helper holds another key), but the helper recognises the code and starts the
                // pairing-code flow at once.
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({"error": e.to_string(), "code": "stale_key"})),
                )
                    .into_response();
            }
            unauthorized(&e.to_string())
        })?;
        Ok((key, nonce))
    }

    fn polled(&self) {
        *self.rejected.lock().unwrap() = None;
        *self.last_poll.lock().unwrap() = Some((Instant::now(), chrono::Utc::now()));
    }

    /// While retiring: once no grant is active any more, the key goes.
    fn finish_retiring(&self, s: &AppState) {
        if *self.retiring.read().unwrap()
            && !s
                .engine
                .grants()
                .list()
                .iter()
                .any(|g| g.status.is_active())
        {
            let _ = self.unpair(false);
        }
    }
}

/// A response whose body the helper can verify (`X-Grant-Mac` over status and body, bound to the request nonce).
fn signed(key: &[u8], nonce: &str, status: StatusCode, body: Value) -> Response {
    let bytes = body.to_string().into_bytes();
    let mac = channel::response_mac(key, nonce, status.as_u16(), &bytes);
    (
        status,
        [
            (
                axum::http::header::CONTENT_TYPE,
                "application/json".to_string(),
            ),
            (axum::http::HeaderName::from_static(MAC_HEADER), mac),
        ],
        bytes,
    )
        .into_response()
}

fn grant_err(e: GrantError) -> ApiError {
    match e {
        GrantError::NotFound(m) => err(StatusCode::NOT_FOUND, m),
        GrantError::Invalid(m) => err(StatusCode::BAD_REQUEST, m),
        GrantError::Conflict(m) => err(StatusCode::CONFLICT, m),
    }
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/grants", get(list))
        .route("/grants/audit", get(audit))
        .route("/grants/denylist/clear", post(clear_denylist))
        .route("/grants/{id}/deny", post(deny))
        .route("/grants/{id}/revoke", post(revoke))
        .route("/projects/{id}/grants", post(user_request))
        .route("/grant-helper", get(helper_status))
        .route("/grant-helper/release", get(helper_release))
        .route("/grant-helper/pairing", post(pair).delete(unpair))
        .route("/grant-helper/pair/start", post(pair_start))
        .route("/grant-helper/pair/poll", post(pair_poll))
        .route("/grant-helper/pair/confirm", post(pair_confirm))
        .route("/grant-helper/pending", get(helper_pending))
        .route("/grant-helper/report", post(helper_report))
}

// -- REST for the UI ---------------------------------------------------------------------------------------------

#[derive(Deserialize, Default)]
struct ListQuery {
    status: Option<String>,
    project: Option<String>,
}

fn status_matches(g: &Grant, want: &str) -> bool {
    match want {
        "pending" => g.status == GrantStatus::Requested,
        "active" => g.status.is_active(),
        "ended" => !g.status.is_active() && g.status != GrantStatus::Requested,
        other => g.status.as_str() == other,
    }
}

/// `GET /api/grants?status=&project=`: grants newest first (status `pending`, `active`, `ended` or an exact
/// status), the helper's state and the auto-deny list.
async fn list(State(s): State<AppState>, Query(q): Query<ListQuery>) -> Json<Value> {
    let grants: Vec<Grant> = s
        .engine
        .grants()
        .list()
        .into_iter()
        .filter(|g| q.status.as_deref().is_none_or(|w| status_matches(g, w)))
        .filter(|g| q.project.as_deref().is_none_or(|p| g.project() == Some(p)))
        .collect();
    Json(
        json!({"grants": grants, "helper": s.grant_helper.status(), "denylist": s.engine.grants().denylist()}),
    )
}

#[derive(Deserialize, Default)]
struct AuditQuery {
    project: Option<String>,
    since: Option<String>,
}

/// `GET /api/grants/audit?project=&since=`: Forge's records, oldest first (the authoritative audit is the helper's).
async fn audit(State(s): State<AppState>, Query(q): Query<AuditQuery>) -> ApiResult<Json<Value>> {
    let since = match q.since.as_deref() {
        None => None,
        Some(t) => Some(
            chrono::DateTime::parse_from_rfc3339(t)
                .map_err(|_| err(StatusCode::BAD_REQUEST, "`since` must be an RFC 3339 time"))?
                .with_timezone(&chrono::Utc),
        ),
    };
    let grants = s.engine.grants();
    let records: Vec<_> = grants
        .records()
        .into_iter()
        .filter(|r| since.is_none_or(|t| r.at >= t))
        .filter(|r| match q.project.as_deref() {
            None => true,
            Some(p) => {
                r.id.as_deref()
                    .and_then(|id| grants.get(id))
                    .is_some_and(|g| g.project() == Some(p))
            }
        })
        .collect();
    Ok(Json(json!({"records": records})))
}

/// `POST /api/grants/{id}/deny` (admin): deny a pending request.
async fn deny(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<Grant>> {
    s.engine
        .grants()
        .deny(&id, &p.username)
        .map(Json)
        .map_err(grant_err)
}

/// `POST /api/grants/{id}/revoke` (operator): ask the helper to remove an active grant.
async fn revoke(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<Grant>> {
    s.engine
        .grants()
        .request_revoke(&id, "user", Some(&p.username))
        .map(Json)
        .map_err(grant_err)
}

/// `POST /api/grants/denylist/clear` (admin), body `{project?}`.
async fn clear_denylist(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    body: Option<Json<Value>>,
) -> Json<Value> {
    let project = body
        .as_ref()
        .and_then(|b| b.get("project"))
        .and_then(Value::as_str)
        .map(String::from);
    s.engine
        .grants()
        .clear_denylist(project.as_deref(), &p.username);
    Json(json!({"cleared": true, "denylist": s.engine.grants().denylist()}))
}

/// `POST /api/projects/{id}/grants` (admin): a request by the user (e.g. the session import), still decided in the
/// helper's dialog. Body `{path, mode?, reason, minutes?}`.
async fn user_request(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(project): Path<String>,
    Json(a): Json<Value>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    if s.engine.projects().get(&project).is_none() {
        return Err(crate::error::not_found(&project));
    }
    if !s.grant_helper.connected() {
        return Err(ApiError::Coded(
            StatusCode::CONFLICT,
            "no_grant_helper",
            NO_HELPER.into(),
        ));
    }
    let args = parse_args(&a, false).map_err(|m| err(StatusCode::BAD_REQUEST, m))?;
    let who = GrantAsker::User(&p.username, Some(&project));
    let r = request_off_thread(&s, who, &args, GrantScope::Timed, false)
        .await
        .map_err(|m| err(StatusCode::BAD_REQUEST, m))?;
    Ok(match r {
        Requested::Created(g) => (
            StatusCode::CREATED,
            Json(json!({"outcome": "requested", "grant": g})),
        ),
        Requested::Existing(g) => (
            StatusCode::OK,
            Json(json!({"outcome": "pending", "grant": g})),
        ),
        Requested::AutoDenied(g) => (
            StatusCode::OK,
            Json(json!({"outcome": "auto_denied", "message": outcome_text(&g), "grant": g})),
        ),
        Requested::AlreadyAccessible => (
            StatusCode::OK,
            Json(json!({"outcome": "already_accessible", "message": ALREADY})),
        ),
    })
}

/// `GET /api/grant-helper` (operator): paired, connected, last verified poll.
async fn helper_status(State(s): State<AppState>) -> Json<Value> {
    Json(s.grant_helper.status())
}

/// `GET /api/grant-helper/release`: where to download the newest grant-helper release (resolved from the GitHub API,
/// cached; falls back to the stable asset name). Forge serves no binary.
async fn helper_release() -> ApiResult<Json<Value>> {
    let repo = crate::helper_release::configured_repo().ok_or_else(|| {
        err(
            StatusCode::NOT_FOUND,
            "this build's repository is not on GitHub; set FORGE_GRANT_HELPER_REPO=owner/repo",
        )
    })?;
    let v = tokio::task::spawn_blocking(move || crate::helper_release::resolve(&repo))
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(v))
}

/// `POST /api/grant-helper/pairing`: a new pairing key, shown once. Only an admin's browser session, or the open-mode
/// admin (no users configured), with the `X-Forge-Request` header (required in open mode too); Basic and API tokens
/// are refused.
async fn pair(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    if !matches!(p.method, AuthMethod::Session | AuthMethod::Open) {
        return Err(err(
            StatusCode::FORBIDDEN,
            "pairing the grant helper needs a browser session",
        ));
    }
    if headers.get(CSRF_HEADER).is_none() {
        return Err(err(
            StatusCode::FORBIDDEN,
            format!("missing {CSRF_HEADER} header"),
        ));
    }
    let h = s.grant_helper.clone();
    let key = s.blocking(move || h.pair()).await?.map_err(|e| {
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("writing the pairing key: {e}"),
        )
    })?;
    tracing::info!("grant helper pairing key created by {}", p.username);
    Ok(Json(
        json!({"key": key, "note": "Paste this key into the grant helper's setup now; it is not shown again."}),
    ))
}

fn pair_err(e: crate::helper_pairing::PairError) -> ApiError {
    use crate::helper_pairing::PairError as E;
    match e {
        E::BadRequest(m) => err(StatusCode::BAD_REQUEST, m),
        E::RateLimited => err(
            StatusCode::TOO_MANY_REQUESTS,
            "too many pairing attempts; wait a minute",
        ),
        E::NotFound => err(
            StatusCode::NOT_FOUND,
            "no such pairing code (wrong, expired or already used)",
        ),
        E::Unauthorized => err(StatusCode::UNAUTHORIZED, "invalid proof"),
        E::Failed(m) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("writing the pairing key: {m}"),
        ),
    }
}

fn local_only(headers: &HeaderMap) -> ApiResult<()> {
    if crate::auth::came_through_proxy(headers) {
        return Err(err(
            StatusCode::FORBIDDEN,
            "the grant helper endpoints are only available locally",
        ));
    }
    Ok(())
}

fn str_field<'a>(v: &'a Value, name: &str) -> &'a str {
    v.get(name).and_then(Value::as_str).unwrap_or("")
}

/// `POST /api/grant-helper/pair/start` (the helper, loopback, no login): body `{commit}`; answers a short code.
/// The code alone opens nothing: the key is sealed under the secret behind the commit.
async fn pair_start(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(a): Json<Value>,
) -> ApiResult<Json<Value>> {
    local_only(&headers)?;
    let random: [u8; forge_grants::pairing::CODE_LEN] =
        std::array::from_fn(|_| rand::random::<u8>());
    let (code, ttl) = s
        .grant_helper
        .pairings
        .start(str_field(&a, "commit"), random, Instant::now())
        .map_err(pair_err)?;
    Ok(Json(
        json!({"code": code, "display": forge_grants::pairing::display_code(&code), "expires_in": ttl}),
    ))
}

/// `POST /api/grant-helper/pair/poll` (the helper): body `{code, nonce, proof}`; `waiting`, or the sealed key once.
async fn pair_poll(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(a): Json<Value>,
) -> ApiResult<Json<Value>> {
    local_only(&headers)?;
    let r = s
        .grant_helper
        .pairings
        .poll(
            str_field(&a, "code"),
            str_field(&a, "nonce"),
            str_field(&a, "proof"),
            Instant::now(),
        )
        .map_err(pair_err)?;
    Ok(Json(match r {
        crate::helper_pairing::Polled::Waiting => json!({"status": "waiting"}),
        crate::helper_pairing::Polled::Key { ciphertext, mac } => {
            json!({"status": "ok", "ciphertext": ciphertext, "mac": mac})
        }
    }))
}

/// `POST /api/grant-helper/pair/confirm` (admin's browser session, like the key route): body `{code, secret}`. Makes
/// the pairing key and seals it for the helper that holds the secret. Only this session's request can release a key.
async fn pair_confirm(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Json(a): Json<Value>,
) -> ApiResult<Json<Value>> {
    if !matches!(p.method, AuthMethod::Session | AuthMethod::Open) {
        return Err(err(
            StatusCode::FORBIDDEN,
            "pairing the grant helper needs a browser session",
        ));
    }
    if headers.get(CSRF_HEADER).is_none() {
        return Err(err(
            StatusCode::FORBIDDEN,
            format!("missing {CSRF_HEADER} header"),
        ));
    }
    let h = s.grant_helper.clone();
    let (code, secret) = (
        str_field(&a, "code").to_string(),
        str_field(&a, "secret").to_string(),
    );
    s.blocking(move || {
        h.pairings.confirm(&code, &secret, Instant::now(), || {
            let hex = h.pair().map_err(|e| e.to_string())?;
            channel::parse_key(&hex).map_err(|e| e.to_string())
        })
    })
    .await?
    .map_err(pair_err)?;
    tracing::info!(
        "grant helper paired by pairing code, confirmed by {}",
        p.username
    );
    Ok(Json(json!({"confirmed": true})))
}

/// `DELETE /api/grant-helper/pairing` (admin): unpair. Active grants are asked to be revoked first; until they are,
/// the helper can still poll (to remove them) but no new requests are possible.
async fn unpair(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
) -> ApiResult<Json<Value>> {
    let store = s.engine.grants();
    let mut asked = 0;
    for g in store.list().into_iter().filter(|g| g.status.is_active()) {
        if store
            .request_revoke(g.id(), "unpaired", Some(&p.username))
            .is_ok()
        {
            asked += 1;
        }
    }
    for g in store
        .list()
        .into_iter()
        .filter(|g| g.status == GrantStatus::Requested)
    {
        let _ = store.withdraw(g.id(), "the grant helper was unpaired");
    }
    s.grant_helper.unpair(asked > 0).map_err(|e| {
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("removing the pairing key: {e}"),
        )
    })?;
    Ok(Json(json!({"unpaired": true, "revoking": asked})))
}

// -- the helper's endpoints ---------------------------------------------------------------------------------------

/// `GET /api/grant-helper/pending` (helper, MAC): pending requests, revocations, active ids, boot id, server time.
async fn helper_pending(State(s): State<AppState>, headers: HeaderMap) -> Response {
    let (key, nonce) = match s.grant_helper.verify(&headers, "GET", PENDING_PATH, b"") {
        Ok(v) => v,
        Err(r) => return r,
    };
    s.grant_helper.polled();
    s.engine.grants().tick();
    let mut p = s.engine.grants().helper_pending();
    p.pending.truncate(MAX_PENDING_PER_POLL);
    // While retiring nothing new is offered for a decision.
    if !s.grant_helper.paired() {
        p.pending.clear();
    }
    s.grant_helper.finish_retiring(&s);
    signed(
        &key,
        &nonce,
        StatusCode::OK,
        json!({"boot_id": s.grant_helper.boot_id, "server_time": chrono::Utc::now(), "pending": p.pending, "revoke": p.revoke, "active": p.active}),
    )
}

/// `POST /api/grant-helper/report` (helper, MAC): `{id, digest, outcome, resolved_path?, duration_s?, risk?,
/// detail?, trigger?}`. A refused `approved` report means: apply nothing.
async fn helper_report(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if body.len() > MAX_REPORT_BYTES {
        return (StatusCode::PAYLOAD_TOO_LARGE, "report too large").into_response();
    }
    let (key, nonce) = match s.grant_helper.verify(&headers, "POST", REPORT_PATH, &body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    s.grant_helper.polled();
    let report: HelperReport = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => {
            return signed(
                &key,
                &nonce,
                StatusCode::BAD_REQUEST,
                json!({"error": format!("invalid report: {e}")}),
            )
        }
    };
    let store = s.engine.grants().clone();
    match store.report(&report) {
        Ok(g) => {
            if report.outcome == forge_engine::grants::ReportOutcome::Revoked {
                verify_revocation(&s, &g);
            }
            s.grant_helper.finish_retiring(&s);
            signed(
                &key,
                &nonce,
                StatusCode::OK,
                json!({"id": g.id(), "status": g.status.as_str()}),
            )
        }
        Err(e) => {
            let status = match &e {
                GrantError::NotFound(_) => StatusCode::NOT_FOUND,
                GrantError::Invalid(_) => StatusCode::BAD_REQUEST,
                GrantError::Conflict(_) => StatusCode::CONFLICT,
            };
            signed(&key, &nonce, status, json!({"error": e.to_string()}))
        }
    }
}

/// After a revocation: can Forge still open the path (through other permissions)? Recorded for the UI and audit.
fn verify_revocation(s: &AppState, g: &Grant) {
    let (store, path, mode, id) = (
        s.engine.grants().clone(),
        g.shown_path().to_string(),
        g.mode(),
        g.id().to_string(),
    );
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        return;
    };
    rt.spawn_blocking(move || {
        if forge_engine::grants::default_probe(&path, mode) {
            let _ = store.mark_still_accessible(&id);
        }
    });
}

// -- MCP tools ----------------------------------------------------------------------------------------------------

pub(crate) const NO_HELPER: &str =
    "No grant helper is connected; access requests can't be approved right now.";
const ALREADY: &str = "Already accessible: no request needed.";
const TOOL_NAMES: &[&str] = &["request_access", "access_status", "release_access"];

/// `request_access`, `access_status`, `release_access`: listed only once a helper is paired. `scope` only for
/// pipeline agents and worker turns.
pub(crate) struct GrantTools {
    pub(crate) enabled: bool,
    pub(crate) exec: bool,
}

impl crate::mcp::ToolSet for GrantTools {
    fn defs(&self) -> Vec<Value> {
        if !self.enabled {
            return vec![];
        }
        let mut props = json!({
            "path": {"type": "string", "description": "absolute path of ONE folder or file, e.g. C:\\Users\\me\\Documents\\invoices\\2025: the narrowest that does the job (drive roots, profile roots, system folders and credential folders are refused)"},
            "mode": {"type": "string", "enum": ["read", "write"], "description": "read (default: read and run files) or write (create, change and delete files); ask for write only if you must write"},
            "reason": {"type": "string", "description": "one short sentence the user can check: what you need it for (shown to the user as your words)"},
            "minutes": {"type": "integer", "description": "how long you need it (default 60; at most 24 h, 1 h for very broad folders); the user may pick another duration"},
            "wait": {"type": "boolean", "description": if self.exec { "true (default): block until the user decides (up to 30 min). false: return at once; the result arrives as a message `[forge] access G<n>: …`" } else { "false (default): return at once; the result arrives as a message `[forge] access G<n>: …`. true: block until the user decides" }},
        });
        if self.exec {
            props["scope"] = json!({"type": "string", "enum": ["timed", "run"], "description": "timed (default): for the duration. run: only until this execution ends (and at most 2 h)"});
        }
        vec![
            tool(
                "request_access",
                "Ask the user for temporary access to a folder or file this Forge account can't reach. The user decides on the desktop of the Forge host; a request only appears there, it is never granted automatically. Ask for the narrowest folder, read unless you must write, give a reason the user can check, and NEVER ask the user to run commands that change permissions. While a grant lasts, everything running as the Forge account can use it. Release it with release_access when done.",
                props,
                &["path", "reason"],
            ),
            tool("access_status", "The state of an access request or grant (G<n>): pending, granted until when, denied, ended.", json!({"grant_id": {"type": "string", "description": "e.g. G17"}}), &["grant_id"]),
            tool("release_access", "Give an access grant back (or withdraw a pending request) as soon as you no longer need it.", json!({"grant_id": {"type": "string", "description": "e.g. G17"}}), &["grant_id"]),
        ]
    }

    fn handles(&self, name: &str) -> bool {
        self.enabled && TOOL_NAMES.contains(&name)
    }
}

/// Is `name` one of the grant tools (whether or not a helper is paired)?
pub(crate) fn handles(name: &str) -> bool {
    TOOL_NAMES.contains(&name)
}

struct Args {
    path: String,
    mode: Mode,
    reason: String,
    ttl_s: Option<u32>,
    scope: GrantScope,
    wait: Option<bool>,
}

fn parse_args(a: &Value, exec: bool) -> Result<Args, String> {
    let path = req_str(a, "path")?.to_string();
    let reason = req_str(a, "reason")?.to_string();
    let mode = match opt_str(a, "mode") {
        None => Mode::Read,
        Some(m) => Mode::parse(m).ok_or("`mode` must be read or write")?,
    };
    let ttl_s = match a.get("minutes") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_u64()
                .filter(|m| (1..=7 * 24 * 60).contains(m))
                .ok_or("`minutes` must be a positive number")? as u32
                * 60,
        ),
    };
    let scope = match (opt_str(a, "scope"), exec) {
        (None | Some("timed"), _) => GrantScope::Timed,
        (Some("run"), true) => GrantScope::Run,
        (Some("run"), false) => {
            return Err(
                "\"this run only\" (scope `run`) is only for pipeline agents and worker turns"
                    .into(),
            )
        }
        (Some(_), _) => return Err("`scope` must be timed or run".into()),
    };
    let wait = match a.get("wait") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return Err("`wait` must be true or false".into()),
    };
    Ok(Args {
        path,
        mode,
        reason,
        ttl_s,
        scope,
        wait,
    })
}

/// Grants the caller may see: its project's (an execution's or Prime's), all for the overseer.
fn visible(g: &Grant, who: &GrantAsker<'_>, project: Option<&str>) -> bool {
    match who {
        GrantAsker::Overseer => true,
        _ => project.is_some() && g.project() == project,
    }
}

/// Dispatch a grant tool; `None` if `name` is not one.
pub(crate) async fn mcp_call(
    s: &AppState,
    who: GrantAsker<'_>,
    name: &str,
    a: &Value,
) -> Option<Result<Value, String>> {
    if !handles(name) {
        return None;
    }
    Some(call(s, who, name, a).await)
}

async fn call(s: &AppState, who: GrantAsker<'_>, name: &str, a: &Value) -> Result<Value, String> {
    if !s.grant_helper.paired() {
        return Err(
            "access requests are not available: no grant helper is paired with this Forge".into(),
        );
    }
    let exec = matches!(who, GrantAsker::Exec(..));
    let requester = s.engine.grant_requester(who).map_err(|e| e.to_string())?;
    let project = requester.project.clone();
    match name {
        "request_access" => {
            let args = parse_args(a, exec)?;
            if !s.grant_helper.connected() {
                return Ok(Value::String(NO_HELPER.into()));
            }
            let wait = args.wait.unwrap_or(exec);
            let r = request_off_thread(s, who, &args, args.scope, wait).await?;
            let g = match r {
                Requested::AlreadyAccessible => return Ok(Value::String(ALREADY.into())),
                Requested::AutoDenied(g) => return Ok(Value::String(outcome_text(&g))),
                Requested::Created(g) | Requested::Existing(g) => g,
            };
            if !wait {
                return Ok(Value::String(format!(
                    "Request {id} is waiting for the user's decision on the desktop of the Forge host. The result will arrive as a message `[forge] access {id}: …`; carry on meanwhile.",
                    id = g.id()
                )));
            }
            let exec_ids = match who {
                GrantAsker::Exec(r, e) => Some((r, e)),
                _ => None,
            };
            // Dropping this future (the call was abandoned) withdraws the request.
            let done = s
                .engine
                .wait_grant(g.id(), exec_ids)
                .await
                .ok_or("the request disappeared")?;
            Ok(Value::String(outcome_text(&done)))
        }
        "access_status" => {
            let id = req_str(a, "grant_id")?;
            let g = s
                .engine
                .grants()
                .get(id)
                .filter(|g| visible(g, &who, project.as_deref()))
                .ok_or_else(|| format!("grant `{id}` not found"))?;
            Ok(Value::String(status_text(&g)))
        }
        "release_access" => {
            let id = req_str(a, "grant_id")?;
            let g = s
                .engine
                .grants()
                .release(id, &requester)
                .map_err(|e| e.to_string())?;
            Ok(Value::String(match g.status {
                GrantStatus::Withdrawn => format!("Request {id} withdrawn."),
                _ => format!("Access {id} is being removed."),
            }))
        }
        other => Err(format!("unknown tool `{other}`")),
    }
}

/// Design 9.3: warn when anyone besides this account, SYSTEM and Administrators can read the pairing key (another
/// local user who reads it could pose as Forge to the helper, or as the helper to Forge).
fn warn_if_readable(path: &std::path::Path) {
    if !path.exists() {
        return;
    }
    match forge_engine::util::acl::other_readers(path) {
        Ok(others) if others.is_empty() => {}
        Ok(others) => tracing::warn!(
            "{} (the grant helper's pairing key) can be read by {}: only the Forge account, SYSTEM and Administrators should; pair the helper again to rewrite it",
            path.display(),
            others.join(", ")
        ),
        Err(e) => tracing::warn!("could not check who can read {}: {e}", path.display()),
    }
}

/// Create a request off the async workers: the store probes the path as the forge account ("already accessible"),
/// which can block on a slow target (an online-only OneDrive file, a removable drive).
async fn request_off_thread(
    s: &AppState,
    who: GrantAsker<'_>,
    args: &Args,
    scope: GrantScope,
    wait: bool,
) -> Result<Requested, String> {
    let requester = s.engine.grant_requester(who).map_err(|e| e.to_string())?;
    let store = s.engine.grants().clone();
    let n = forge_engine::grants::NewRequest {
        requester,
        mode: args.mode,
        path: args.path.clone(),
        reason: args.reason.clone(),
        ttl_s: args.ttl_s,
        scope,
        wait,
    };
    match s.blocking(move || store.request(n)).await {
        Ok(r) => r.map_err(|e| e.to_string()),
        Err(_) => Err("internal error while creating the request".into()),
    }
}

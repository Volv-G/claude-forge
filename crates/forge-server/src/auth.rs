//! Access control: users, roles, sessions, and the request guard.
//!
//! * Users live in `<data_dir>/users.json` with PBKDF2-SHA256 password hashes
//!   (`pbkdf2_sha256$<iterations>$<salt_b64>$<hash_b64>`, the same format ExampleApp
//!   uses).
//! * Roles are ordered: `viewer` (observe) < `operator` (start and control
//!   runs) < `admin` (users, inline pipelines, any workspace).
//! * Browsers log in with a form and get an HttpOnly, SameSite=Strict session
//!   cookie (`forge_session`); sessions are stored hashed in
//!   `<data_dir>/sessions.json` so restarts don't log everyone out. Scripts can
//!   send HTTP Basic credentials instead.
//! * Cookie-authenticated state-changing requests must carry the
//!   `X-Forge-Request: 1` header (CSRF defence in addition to SameSite).
//! * When no users exist the server runs open for local development, but any
//!   request that arrived through a reverse proxy is refused — so a proxied
//!   deployment can never be accidentally unauthenticated.

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use subtle::ConstantTimeEq;

pub const SESSION_COOKIE: &str = "forge_session";
pub const CSRF_HEADER: &str = "x-forge-request";
const PBKDF2_ITERATIONS: u32 = 200_000;
const SESSION_TTL_DAYS: i64 = 7;
const MAX_FAILURES: u32 = 5;
const LOCKOUT_SECS: i64 = 300;

// ---------------------------------------------------------------------------
// Roles & passwords
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Viewer,
    Operator,
    Admin,
}

impl std::str::FromStr for Role {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "viewer" => Ok(Role::Viewer),
            "operator" => Ok(Role::Operator),
            "admin" => Ok(Role::Admin),
            other => Err(format!("unknown role `{other}` (viewer, operator, admin)")),
        }
    }
}

impl std::fmt::Display for Role {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Role::Viewer => "viewer",
            Role::Operator => "operator",
            Role::Admin => "admin",
        })
    }
}

pub fn hash_password(password: &str) -> String {
    let salt: [u8; 16] = rand::random();
    let mut out = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, PBKDF2_ITERATIONS, &mut out);
    format!("pbkdf2_sha256${PBKDF2_ITERATIONS}${}${}", STANDARD.encode(salt), STANDARD.encode(out))
}

pub fn verify_password(password: &str, encoded: &str) -> bool {
    let parts: Vec<&str> = encoded.split('$').collect();
    let [algo, iters, salt, hash] = parts.as_slice() else { return false };
    if *algo != "pbkdf2_sha256" {
        return false;
    }
    let (Ok(iters), Ok(salt), Ok(expected)) = (iters.parse::<u32>(), STANDARD.decode(salt), STANDARD.decode(hash)) else {
        return false;
    };
    if iters == 0 || expected.is_empty() {
        return false;
    }
    let mut out = vec![0u8; expected.len()];
    pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, iters, &mut out);
    out.ct_eq(&expected).into()
}

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn validate_username(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'));
    if ok {
        Ok(())
    } else {
        Err("usernames are 1-64 characters: letters, digits, `.`, `_`, `-`, `@`".into())
    }
}

pub fn validate_password(pw: &str) -> Result<(), String> {
    if pw.chars().count() < 8 {
        return Err("passwords must be at least 8 characters".into());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Users
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub username: String,
    pub password_hash: String,
    pub role: Role,
    #[serde(default)]
    pub disabled: bool,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_login: Option<DateTime<Utc>>,
}

/// What the API exposes about a user (never the hash).
#[derive(Debug, Clone, Serialize)]
pub struct UserInfo {
    pub username: String,
    pub role: Role,
    pub disabled: bool,
    pub created_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_login: Option<DateTime<Utc>>,
}

impl From<&User> for UserInfo {
    fn from(u: &User) -> Self {
        UserInfo {
            username: u.username.clone(),
            role: u.role,
            disabled: u.disabled,
            created_at: u.created_at,
            last_login: u.last_login,
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct UsersFile {
    users: Vec<User>,
}

fn write_json_atomic(path: &Path, value: &impl Serialize) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    std::fs::rename(&tmp, path)
}

/// File-backed user store. The file is re-read when it changes on disk, so
/// `forge user ...` edits take effect on a running server.
pub struct UserStore {
    path: PathBuf,
    cache: Mutex<(Option<std::time::SystemTime>, Vec<User>)>,
    /// Held across every load-modify-save so concurrent mutations can't lose updates.
    write: Mutex<()>,
}

impl UserStore {
    pub fn open(data_dir: &Path) -> Self {
        UserStore { path: data_dir.join("users.json"), cache: Mutex::new((None, vec![])), write: Mutex::new(()) }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn load(&self) -> Vec<User> {
        let mtime = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        let mut cache = self.cache.lock().unwrap();
        if cache.0.is_some() && cache.0 == mtime {
            return cache.1.clone();
        }
        let users = std::fs::read(&self.path)
            .ok()
            .and_then(|b| serde_json::from_slice::<UsersFile>(&b).map_err(|e| tracing::error!("{}: {e}", self.path.display())).ok())
            .map(|f| f.users)
            .unwrap_or_default();
        *cache = (mtime, users.clone());
        users
    }

    fn save(&self, users: Vec<User>) -> Result<(), String> {
        write_json_atomic(&self.path, &UsersFile { users: users.clone() }).map_err(|e| format!("saving users: {e}"))?;
        let mtime = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        *self.cache.lock().unwrap() = (mtime, users);
        Ok(())
    }

    pub fn list(&self) -> Vec<UserInfo> {
        self.load().iter().map(UserInfo::from).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.load().is_empty()
    }

    pub fn get(&self, username: &str) -> Option<User> {
        self.load().into_iter().find(|u| u.username.eq_ignore_ascii_case(username))
    }

    /// Check a password. Always runs one PBKDF2 so unknown users take as long
    /// as known ones.
    pub fn authenticate(&self, username: &str, password: &str) -> Option<User> {
        const DUMMY: &str = "pbkdf2_sha256$200000$AAAAAAAAAAAAAAAAAAAAAA==$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
        let user = self.get(username);
        let hash = user.as_ref().map(|u| u.password_hash.as_str()).unwrap_or(DUMMY);
        let ok = verify_password(password, hash);
        user.filter(|u| ok && !u.disabled)
    }

    pub fn add(&self, username: &str, password: &str, role: Role) -> Result<UserInfo, String> {
        let _w = self.write.lock().unwrap();
        validate_username(username)?;
        validate_password(password)?;
        let mut users = self.load();
        if users.iter().any(|u| u.username.eq_ignore_ascii_case(username)) {
            return Err(format!("user `{username}` already exists"));
        }
        let user = User {
            username: username.to_string(),
            password_hash: hash_password(password),
            role,
            disabled: false,
            created_at: Utc::now(),
            last_login: None,
        };
        let info = UserInfo::from(&user);
        users.push(user);
        self.save(users)?;
        Ok(info)
    }

    /// Apply changes to one user; refuses to leave the system without an
    /// enabled admin.
    pub fn update(&self, username: &str, role: Option<Role>, password: Option<&str>, disabled: Option<bool>) -> Result<UserInfo, String> {
        if let Some(pw) = password {
            validate_password(pw)?;
        }
        let _w = self.write.lock().unwrap();
        let mut users = self.load();
        let user = users
            .iter_mut()
            .find(|u| u.username.eq_ignore_ascii_case(username))
            .ok_or_else(|| format!("user `{username}` not found"))?;
        if let Some(r) = role {
            user.role = r;
        }
        if let Some(pw) = password {
            user.password_hash = hash_password(pw);
        }
        if let Some(d) = disabled {
            user.disabled = d;
        }
        let info = UserInfo::from(&*user);
        if !users.iter().any(|u| u.role == Role::Admin && !u.disabled) {
            return Err("there must be at least one enabled admin".into());
        }
        self.save(users)?;
        Ok(info)
    }

    pub fn remove(&self, username: &str) -> Result<(), String> {
        let _w = self.write.lock().unwrap();
        let mut users = self.load();
        let before = users.len();
        users.retain(|u| !u.username.eq_ignore_ascii_case(username));
        if users.len() == before {
            return Err(format!("user `{username}` not found"));
        }
        if !users.iter().any(|u| u.role == Role::Admin && !u.disabled) {
            return Err("there must be at least one enabled admin".into());
        }
        self.save(users)
    }

    fn touch_login(&self, username: &str) {
        let _w = self.write.lock().unwrap();
        let mut users = self.load();
        if let Some(u) = users.iter_mut().find(|u| u.username.eq_ignore_ascii_case(username)) {
            u.last_login = Some(Utc::now());
            let _ = self.save(users);
        }
    }
}

// ---------------------------------------------------------------------------
// Sessions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Session {
    username: String,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
}

/// Sessions keyed by SHA-256 of the cookie token (the token itself is never stored).
pub struct SessionStore {
    path: PathBuf,
    sessions: Mutex<HashMap<String, Session>>,
    /// Counts the snapshots taken (under the `sessions` lock).
    version: AtomicU64,
    /// The version last written; held while writing, so an older snapshot never overwrites a newer one.
    written: Mutex<u64>,
}

impl SessionStore {
    pub fn open(data_dir: &Path) -> Self {
        let path = data_dir.join("sessions.json");
        let mut sessions: HashMap<String, Session> =
            std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let now = Utc::now();
        sessions.retain(|_, s| s.expires_at > now);
        SessionStore { path, sessions: Mutex::new(sessions), version: AtomicU64::new(0), written: Mutex::new(0) }
    }

    /// A copy of the sessions to write, taken while the caller holds the `sessions` lock.
    fn snapshot(&self, sessions: &HashMap<String, Session>) -> (u64, HashMap<String, Session>) {
        (self.version.fetch_add(1, Ordering::SeqCst) + 1, sessions.clone())
    }

    /// Write a snapshot outside the `sessions` lock (a slow disk must not block lookups).
    fn write(&self, (version, snapshot): (u64, HashMap<String, Session>)) {
        let mut written = self.written.lock().unwrap();
        if version <= *written {
            return;
        }
        if let Err(e) = write_json_atomic(&self.path, &snapshot) {
            tracing::warn!("saving sessions: {e}");
        }
        *written = version;
    }

    pub fn create(&self, username: &str) -> String {
        let token = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
        let now = Utc::now();
        let mut s = self.sessions.lock().unwrap();
        s.retain(|_, v| v.expires_at > now);
        s.insert(
            sha256_hex(token.as_bytes()),
            Session { username: username.to_string(), created_at: now, expires_at: now + Duration::days(SESSION_TTL_DAYS) },
        );
        let snap = self.snapshot(&s);
        drop(s);
        self.write(snap);
        token
    }

    pub fn lookup(&self, token: &str) -> Option<String> {
        let s = self.sessions.lock().unwrap();
        s.get(&sha256_hex(token.as_bytes())).filter(|v| v.expires_at > Utc::now()).map(|v| v.username.clone())
    }

    pub fn revoke(&self, token: &str) {
        let mut s = self.sessions.lock().unwrap();
        if s.remove(&sha256_hex(token.as_bytes())).is_some() {
            let snap = self.snapshot(&s);
            drop(s);
            self.write(snap);
        }
    }

    pub fn revoke_user(&self, username: &str) {
        let mut s = self.sessions.lock().unwrap();
        let before = s.len();
        s.retain(|_, v| !v.username.eq_ignore_ascii_case(username));
        if s.len() != before {
            let snap = self.snapshot(&s);
            drop(s);
            self.write(snap);
        }
    }
}

// ---------------------------------------------------------------------------
// Login throttling
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct LoginLimiter {
    failures: Mutex<HashMap<String, (u32, DateTime<Utc>)>>,
}

impl LoginLimiter {
    fn key(username: &str, ip: Option<IpAddr>) -> String {
        format!("{}|{}", username.to_ascii_lowercase(), ip.map(|i| i.to_string()).unwrap_or_default())
    }

    /// Seconds until the next attempt is allowed, if currently locked out.
    pub fn locked_for(&self, username: &str, ip: Option<IpAddr>) -> Option<i64> {
        let f = self.failures.lock().unwrap();
        let (count, last) = f.get(&Self::key(username, ip))?;
        if *count < MAX_FAILURES {
            return None;
        }
        let remaining = LOCKOUT_SECS - (Utc::now() - *last).num_seconds();
        (remaining > 0).then_some(remaining)
    }

    pub fn record(&self, username: &str, ip: Option<IpAddr>, success: bool) {
        let mut f = self.failures.lock().unwrap();
        let key = Self::key(username, ip);
        if success {
            f.remove(&key);
            return;
        }
        let now = Utc::now();
        let entry = f.entry(key).or_insert((0, now));
        if (now - entry.1).num_seconds() > LOCKOUT_SECS {
            *entry = (0, now);
        }
        entry.0 += 1;
        entry.1 = now;
    }
}

// ---------------------------------------------------------------------------
// Request identity
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMethod {
    /// Auth is disabled (no users configured) and the request is local.
    Open,
    Session,
    Basic,
}

#[derive(Debug, Clone)]
pub struct Principal {
    pub username: String,
    pub role: Role,
    pub method: AuthMethod,
}

pub struct Auth {
    pub users: UserStore,
    pub sessions: SessionStore,
    pub limiter: LoginLimiter,
    /// Refuse to serve anything while no users exist.
    pub require: bool,
    /// Force the `Secure` cookie attribute (otherwise inferred from the request).
    pub secure_cookies: bool,
    /// key -> (username, password hash it was verified against, expiry). A hit is only
    /// valid while the user's stored hash is unchanged, so password changes (also
    /// via `forge user`), removal and disabling take effect immediately.
    basic_cache: Mutex<HashMap<String, (String, String, DateTime<Utc>)>>,
}

pub enum Identify {
    Ok(Principal),
    /// No (valid) credentials.
    Unauthenticated,
    /// Auth isn't configured and this request can't be served openly.
    NotConfigured,
}

/// Headers a reverse proxy (IIS ARR, nginx, ...) adds. Their presence means the
/// request did not originate on this machine.
pub fn came_through_proxy(headers: &axum::http::HeaderMap) -> bool {
    ["x-forwarded-for", "x-arr-ssl", "x-original-url", "x-forwarded-host", "x-real-ip", "forwarded"]
        .iter()
        .any(|h| headers.contains_key(*h))
}

/// The client's IP: the proxy-reported address when the peer is a local proxy.
pub fn client_ip(headers: &axum::http::HeaderMap, peer: Option<SocketAddr>) -> Option<IpAddr> {
    let peer_ip = peer.map(|p| p.ip());
    if peer_ip.is_none_or(|ip| ip.is_loopback()) {
        if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
            if let Some(ip) = xff.split(',').next_back().and_then(|s| s.trim().parse().ok()) {
                return Some(ip);
            }
        }
    }
    peer_ip
}

pub fn is_https(headers: &axum::http::HeaderMap) -> bool {
    headers.contains_key("x-arr-ssl")
        || headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()).is_some_and(|v| v.eq_ignore_ascii_case("https"))
}

pub fn cookie_value(headers: &axum::http::HeaderMap, name: &str) -> Option<String> {
    headers.get_all(axum::http::header::COOKIE).iter().filter_map(|v| v.to_str().ok()).find_map(|v| {
        v.split(';').find_map(|pair| {
            let (k, val) = pair.trim().split_once('=')?;
            (k == name).then(|| val.to_string())
        })
    })
}

impl Auth {
    pub fn new(data_dir: &Path, require: bool, secure_cookies: bool) -> Arc<Self> {
        Arc::new(Auth {
            users: UserStore::open(data_dir),
            sessions: SessionStore::open(data_dir),
            limiter: LoginLimiter::default(),
            require,
            secure_cookies,
            basic_cache: Mutex::new(HashMap::new()),
        })
    }

    pub fn enabled(&self) -> bool {
        self.require || !self.users.is_empty()
    }

    fn principal_for(&self, username: &str, method: AuthMethod) -> Option<Principal> {
        let u = self.users.get(username).filter(|u| !u.disabled)?;
        Some(Principal { username: u.username, role: u.role, method })
    }

    pub fn identify(&self, headers: &axum::http::HeaderMap) -> Identify {
        if !self.enabled() {
            if came_through_proxy(headers) {
                return Identify::NotConfigured;
            }
            return Identify::Ok(Principal { username: "local".into(), role: Role::Admin, method: AuthMethod::Open });
        }
        if let Some(token) = cookie_value(headers, SESSION_COOKIE) {
            if let Some(p) = self.sessions.lookup(&token).and_then(|u| self.principal_for(&u, AuthMethod::Session)) {
                return Identify::Ok(p);
            }
        }
        if let Some(h) = headers.get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
            if let Some(b64) = h.strip_prefix("Basic ").or_else(|| h.strip_prefix("basic ")) {
                return self.basic(b64.trim());
            }
        }
        Identify::Unauthenticated
    }

    /// Basic credentials; verified results are cached briefly so PBKDF2 doesn't
    /// run on every request.
    fn basic(&self, b64: &str) -> Identify {
        let key = sha256_hex(b64.as_bytes());
        let now = Utc::now();
        let cached = self.basic_cache.lock().unwrap().get(&key).cloned();
        if let Some((user, hash, exp)) = cached {
            if exp > now {
                let still_valid = self.users.get(&user).is_some_and(|u| !u.disabled && u.password_hash == hash);
                if still_valid {
                    return self.principal_for(&user, AuthMethod::Basic).map(Identify::Ok).unwrap_or(Identify::Unauthenticated);
                }
                self.basic_cache.lock().unwrap().remove(&key);
            }
        }
        let Some((user, pw)) = STANDARD.decode(b64).ok().and_then(|b| String::from_utf8(b).ok()).and_then(|s| {
            let (u, p) = s.split_once(':')?;
            Some((u.to_string(), p.to_string()))
        }) else {
            return Identify::Unauthenticated;
        };
        if self.limiter.locked_for(&user, None).is_some() {
            return Identify::Unauthenticated;
        }
        match self.users.authenticate(&user, &pw) {
            Some(u) => {
                self.limiter.record(&user, None, true);
                let mut cache = self.basic_cache.lock().unwrap();
                cache.retain(|_, (_, _, e)| *e > now);
                cache.insert(key, (u.username.clone(), u.password_hash.clone(), now + Duration::minutes(5)));
                Identify::Ok(Principal { username: u.username, role: u.role, method: AuthMethod::Basic })
            }
            None => {
                self.limiter.record(&user, None, false);
                Identify::Unauthenticated
            }
        }
    }

    pub fn login(&self, username: &str, password: &str, ip: Option<IpAddr>) -> Result<(User, String), LoginError> {
        if let Some(secs) = self.limiter.locked_for(username, ip) {
            return Err(LoginError::Locked(secs));
        }
        match self.users.authenticate(username, password) {
            Some(u) => {
                self.limiter.record(username, ip, true);
                self.users.touch_login(&u.username);
                let token = self.sessions.create(&u.username);
                tracing::info!("login: {} from {}", u.username, ip.map(|i| i.to_string()).unwrap_or_default());
                Ok((u, token))
            }
            None => {
                self.limiter.record(username, ip, false);
                tracing::warn!("failed login for `{username}` from {}", ip.map(|i| i.to_string()).unwrap_or_default());
                Err(LoginError::Invalid)
            }
        }
    }

    pub fn session_cookie(&self, token: &str, secure: bool) -> String {
        format!(
            "{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}{}",
            SESSION_TTL_DAYS * 86_400,
            if secure || self.secure_cookies { "; Secure" } else { "" }
        )
    }

    pub fn clear_cookie(&self, secure: bool) -> String {
        format!(
            "{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0{}",
            if secure || self.secure_cookies { "; Secure" } else { "" }
        )
    }
}

pub enum LoginError {
    Invalid,
    Locked(i64),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_roundtrip_and_exampleapp_format() {
        let h = hash_password("correct horse");
        assert!(h.starts_with("pbkdf2_sha256$200000$"));
        assert!(verify_password("correct horse", &h));
        assert!(!verify_password("wrong", &h));
        assert!(!verify_password("x", "garbage"));
    }

    #[test]
    fn roles_are_ordered() {
        assert!(Role::Admin > Role::Operator && Role::Operator > Role::Viewer);
        assert_eq!("Operator".parse::<Role>().unwrap(), Role::Operator);
    }

    #[test]
    fn user_store_keeps_an_admin() {
        let dir = std::env::temp_dir().join(format!("forge-auth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = UserStore::open(&dir);
        store.add("alice", "password1", Role::Admin).unwrap();
        store.add("bob", "password2", Role::Viewer).unwrap();
        assert!(store.add("Alice", "password3", Role::Viewer).is_err(), "case-insensitive duplicate");
        assert!(store.update("alice", Some(Role::Viewer), None, None).is_err(), "last admin can't be demoted");
        assert!(store.remove("alice").is_err(), "last admin can't be removed");
        assert!(store.authenticate("ALICE", "password1").is_some());
        assert!(store.authenticate("alice", "nope").is_none());
        store.update("bob", None, None, Some(true)).unwrap();
        assert!(store.authenticate("bob", "password2").is_none(), "disabled users can't log in");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_demotions_never_leave_zero_admins() {
        for round in 0..20 {
            let dir = std::env::temp_dir().join(format!("forge-auth-race-{}-{round}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let store = Arc::new(UserStore::open(&dir));
            store.add("alice", "password1", Role::Admin).unwrap();
            store.add("bob", "password2", Role::Admin).unwrap();
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let handles: Vec<_> = [("alice", "bob"), ("bob", "alice")]
                .into_iter()
                .map(|(me, _)| {
                    let (store, barrier) = (store.clone(), barrier.clone());
                    std::thread::spawn(move || {
                        barrier.wait();
                        store.update(me, Some(Role::Viewer), None, None).is_ok()
                    })
                })
                .collect();
            let ok = handles.into_iter().map(|h| h.join().unwrap()).filter(|b| *b).count();
            assert_eq!(ok, 1, "exactly one demotion may succeed (round {round})");
            assert!(store.list().iter().any(|u| u.role == Role::Admin && !u.disabled), "an admin must remain");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn concurrent_adds_lose_no_users() {
        let dir = std::env::temp_dir().join(format!("forge-auth-adds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Arc::new(UserStore::open(&dir));
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let store = store.clone();
                std::thread::spawn(move || store.add(&format!("user{i}"), "password1", Role::Viewer).unwrap())
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(store.list().len(), 8);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn basic_credentials_stop_working_after_password_change_or_removal() {
        let dir = std::env::temp_dir().join(format!("forge-auth-basic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let auth = Auth::new(&dir, false, false);
        auth.users.add("root", "password1", Role::Admin).unwrap();
        auth.users.add("bob", "password2", Role::Viewer).unwrap();
        let header = |pw: &str| {
            let mut h = axum::http::HeaderMap::new();
            h.insert("authorization", format!("Basic {}", STANDARD.encode(format!("bob:{pw}"))).parse().unwrap());
            h
        };
        assert!(matches!(auth.identify(&header("password2")), Identify::Ok(_)));
        assert!(matches!(auth.identify(&header("password2")), Identify::Ok(_)), "cached");
        auth.users.update("bob", None, Some("password3"), None).unwrap();
        assert!(matches!(auth.identify(&header("password2")), Identify::Unauthenticated), "old password must stop working");
        assert!(matches!(auth.identify(&header("password3")), Identify::Ok(_)));
        auth.users.remove("bob").unwrap();
        assert!(matches!(auth.identify(&header("password3")), Identify::Unauthenticated));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lockout_after_failures() {
        let l = LoginLimiter::default();
        let ip = Some("10.0.0.1".parse().unwrap());
        for _ in 0..MAX_FAILURES {
            assert!(l.locked_for("u", ip).is_none());
            l.record("u", ip, false);
        }
        assert!(l.locked_for("u", ip).is_some());
        assert!(l.locked_for("u", Some("10.0.0.2".parse().unwrap())).is_none());
    }

    #[test]
    fn proxy_detection_and_client_ip() {
        let mut h = axum::http::HeaderMap::new();
        assert!(!came_through_proxy(&h));
        h.insert("x-forwarded-for", "203.0.113.9".parse().unwrap());
        assert!(came_through_proxy(&h));
        let peer: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        assert_eq!(client_ip(&h, Some(peer)), Some("203.0.113.9".parse().unwrap()));
        let remote: SocketAddr = "198.51.100.1:5000".parse().unwrap();
        assert_eq!(client_ip(&h, Some(remote)), Some(remote.ip()), "only trust XFF from a local proxy");
    }
}

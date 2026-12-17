//! The helper's configuration (design 5, 7.6): written by the user at install, in a folder only the user can touch.
//! The grantee SID, the blocked folders and the limits live here; nothing Forge sends can change them.

use forge_grants::Limits;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How a Dangerous request is re-authenticated (7.2, choice 4, spike S5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReauthMode {
    /// The Windows credential prompt, verified with `LogonUserW` (passwords; see "As built" for PIN and Hello).
    #[default]
    Credentials,
    /// Type the folder's name: the marked fallback when the Windows prompt can't be used.
    TypeName,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    /// Where Forge listens, e.g. `http://127.0.0.1:7300`. Only loopback is accepted.
    pub forge_url: String,
    /// The grantee: the forge account's SID (`S-1-5-21-...`).
    pub grantee_sid: String,
    /// Forge's data and app folders: forbidden targets, and everything above them.
    #[serde(default)]
    pub forge_dirs: Vec<String>,
    /// The forge account's own profile folder.
    #[serde(default)]
    pub forge_profile: Option<String>,
    #[serde(default)]
    pub limits: Limits,
    /// The commit the helper was built from.
    #[serde(default)]
    pub installed_commit: Option<String>,
    /// The pairing key, protected with DPAPI (hex of the blob).
    #[serde(default)]
    pub key: Option<String>,
    /// Dialogs per hour (6.5).
    #[serde(default = "default_dialogs")]
    pub max_dialogs_per_hour: u32,
    #[serde(default)]
    pub reauth: ReauthMode,
}

fn default_dialogs() -> u32 {
    6
}

/// Why a config can't be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

impl Config {
    pub fn new(forge_url: &str, grantee_sid: &str) -> Config {
        Config {
            forge_url: forge_url.to_string(),
            grantee_sid: grantee_sid.to_string(),
            forge_dirs: vec![],
            forge_profile: None,
            limits: Limits::default(),
            installed_commit: None,
            key: None,
            max_dialogs_per_hour: default_dialogs(),
            reauth: ReauthMode::default(),
        }
    }

    /// The config an `init` or `install` writes: the existing one (limits, pairing key) with the connection, the
    /// grantee and the never-grantable Forge folders replaced. Empty `forge_dirs` and `None` keep what was there.
    pub fn configured(
        existing: Option<Config>,
        forge_url: &str,
        grantee_sid: &str,
        forge_dirs: Vec<String>,
        forge_profile: Option<String>,
    ) -> Result<Config, ConfigError> {
        let mut cfg = existing.unwrap_or_else(|| Config::new(forge_url, grantee_sid));
        cfg.forge_url = forge_url.to_string();
        cfg.grantee_sid = grantee_sid.to_string();
        if !forge_dirs.is_empty() {
            cfg.forge_dirs = forge_dirs;
        }
        if forge_profile.is_some() {
            cfg.forge_profile = forge_profile;
        }
        cfg.normalized()
    }

    /// Check the values and pull the limits inside the design's hard bounds (the user may lower them, never raise
    /// them: 24 h, 1 h for Dangerous, 2 h for Run, 20 active grants, 6 dialogs an hour).
    pub fn normalized(mut self) -> Result<Config, ConfigError> {
        if !valid_sid(&self.grantee_sid) {
            return Err(ConfigError(format!(
                "grantee_sid `{}` is not a SID",
                self.grantee_sid
            )));
        }
        loopback_host_port(&self.forge_url)?;
        let d = Limits::default();
        let l = &mut self.limits;
        l.max_ttl_s = l.max_ttl_s.clamp(60, d.max_ttl_s);
        l.dangerous_max_s = l
            .dangerous_max_s
            .clamp(60, d.dangerous_max_s)
            .min(l.max_ttl_s);
        l.run_max_s = l.run_max_s.clamp(60, d.run_max_s).min(l.max_ttl_s);
        l.default_ttl_s = l.default_ttl_s.clamp(60, l.max_ttl_s);
        l.max_active = l.max_active.clamp(1, d.max_active);
        l.pending_s = l.pending_s.clamp(60, d.pending_s);
        if l.durations_s.is_empty() {
            l.durations_s = d.durations_s;
        }
        self.max_dialogs_per_hour = self.max_dialogs_per_hour.clamp(1, default_dialogs());
        Ok(self)
    }

    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| ConfigError(format!("reading {}: {e}", path.display())))?;
        let cfg: Config = serde_json::from_str(&text)
            .map_err(|e| ConfigError(format!("parsing {}: {e}", path.display())))?;
        cfg.normalized()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        let r = std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)
            .and_then(|()| std::fs::rename(&tmp, path));
        if r.is_err() {
            // Never leave a half-written file next to the config.
            let _ = std::fs::remove_file(&tmp);
        }
        r
    }

    /// The pairing key in clear, through `protector`.
    pub fn pairing_key(
        &self,
        protector: &dyn KeyProtector,
    ) -> Result<[u8; forge_grants::channel::KEY_LEN], ConfigError> {
        let blob = self
            .key
            .as_deref()
            .ok_or_else(|| ConfigError("not paired: no pairing key in the config".into()))?;
        let bytes = unhex(blob).ok_or_else(|| ConfigError("the stored key is not hex".into()))?;
        let clear = protector
            .unprotect(&bytes)
            .map_err(|e| ConfigError(format!("the stored key can't be decrypted: {e}")))?;
        clear
            .try_into()
            .map_err(|_| ConfigError("the stored key has the wrong length".into()))
    }

    /// Store a new pairing key, protected.
    pub fn set_pairing_key(
        &mut self,
        key: &[u8; forge_grants::channel::KEY_LEN],
        protector: &dyn KeyProtector,
    ) -> Result<(), ConfigError> {
        let blob = protector
            .protect(key)
            .map_err(|e| ConfigError(format!("encrypting the key: {e}")))?;
        self.key = Some(forge_grants::request::hex(&blob));
        Ok(())
    }
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// DPAPI (user scope) on Windows; a trivial reversible stand-in in tests.
pub trait KeyProtector: Send + Sync {
    fn protect(&self, clear: &[u8]) -> Result<Vec<u8>, String>;
    fn unprotect(&self, blob: &[u8]) -> Result<Vec<u8>, String>;
}

/// Not encryption: a marker byte in front, so tests can tell protected from clear.
pub struct MarkerProtector;

impl KeyProtector for MarkerProtector {
    fn protect(&self, clear: &[u8]) -> Result<Vec<u8>, String> {
        let mut v = vec![0xD9];
        v.extend_from_slice(clear);
        Ok(v)
    }

    fn unprotect(&self, blob: &[u8]) -> Result<Vec<u8>, String> {
        match blob.split_first() {
            Some((0xD9, rest)) => Ok(rest.to_vec()),
            _ => Err("not a protected blob".into()),
        }
    }
}

/// `S-1-<authority>-<sub>...`, digits only.
pub fn valid_sid(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("S-1-") else {
        return false;
    };
    !rest.is_empty()
        && rest
            .split('-')
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// `(host, port)` of a loopback `http://` URL; anything else is refused (the channel carries no TLS and the helper
/// must never send its MACs to another machine).
pub fn loopback_host_port(url: &str) -> Result<(String, u16), ConfigError> {
    let bad = |m: &str| ConfigError(format!("forge_url `{url}`: {m}"));
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| bad("must start with http://"))?;
    let authority = rest.trim_end_matches('/');
    if authority.contains(['/', '?', '#', '@']) {
        return Err(bad("must be just host and port"));
    }
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (h, p) = v6.split_once(']').ok_or_else(|| bad("bad IPv6 address"))?;
        (h.to_string(), p.strip_prefix(':'))
    } else {
        match authority.split_once(':') {
            Some((h, p)) => (h.to_string(), Some(p)),
            None => (authority.to_string(), None),
        }
    };
    let loopback = matches!(
        host.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1"
    );
    if !loopback {
        return Err(bad("only a loopback address is accepted"));
    }
    let port = match port {
        Some(p) => p.parse::<u16>().map_err(|_| bad("bad port"))?,
        None => 80,
    };
    Ok((host, port))
}

/// The helper's files under its own folder.
#[derive(Debug, Clone)]
pub struct Paths {
    pub dir: PathBuf,
}

impl Paths {
    pub fn new(dir: PathBuf) -> Paths {
        Paths { dir }
    }

    pub fn config(&self) -> PathBuf {
        self.dir.join("config.json")
    }

    pub fn store(&self) -> PathBuf {
        self.dir.join("grants.json")
    }

    pub fn audit(&self) -> PathBuf {
        self.dir.join("audit.jsonl")
    }

    /// The AppData allow-list (its own file: the running helper rewrites `config.json`).
    pub fn appdata_allow(&self) -> PathBuf {
        self.dir.join("appdata-allow.json")
    }
}

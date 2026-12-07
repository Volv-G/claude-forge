//! The origin policy of a capture (docs/screenshots.md): which routes and paths a caller may name, how
//! Forge turns them into a URL, and the decision on every request the browser makes.
//!
//! Pure functions, no I/O. A capture has exactly one allowed origin (`scheme://host:port`); every
//! request to anything else is blocked.

use std::fmt;

/// One `scheme://host:port`, lowercased, with the default port filled in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub scheme: String,
    pub host: String,
    pub port: u16,
}

impl Origin {
    /// The loopback origin `http://127.0.0.1:<port>`.
    pub fn loopback(port: u16) -> Origin {
        Origin { scheme: "http".into(), host: "127.0.0.1".into(), port }
    }

    /// Parse the origin of an absolute `http`/`https` URL. Anything else (`file:`, `data:`,
    /// `javascript:`, user info in the authority, a bad port) is `None`.
    pub fn of_url(url: &str) -> Option<Origin> {
        let (scheme, rest) = url.split_once("://")?;
        let scheme = scheme.to_ascii_lowercase();
        let default_port = match scheme.as_str() {
            "http" => 80,
            "https" => 443,
            _ => return None,
        };
        let end = rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len());
        let authority = &rest[..end];
        if authority.is_empty() || authority.contains('@') || authority.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return None;
        }
        let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
            // IPv6 literal: [::1]:port
            let close = stripped.find(']')?;
            let host = &authority[..close + 2];
            let after = &stripped[close + 1..];
            let port = match after.strip_prefix(':') {
                Some(p) => p.parse::<u16>().ok()?,
                None if after.is_empty() => default_port,
                None => return None,
            };
            (host.to_string(), port)
        } else {
            match authority.rsplit_once(':') {
                Some((h, p)) => (h.to_string(), if p.is_empty() { default_port } else { p.parse::<u16>().ok()? }),
                None => (authority.to_string(), default_port),
            }
        };
        if host.is_empty() {
            return None;
        }
        Some(Origin { scheme, host: host.to_ascii_lowercase(), port })
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}://{}:{}", self.scheme, self.host, self.port)
    }
}

/// The longest route or path a caller may give.
pub const MAX_PATH_LEN: usize = 2000;

/// Check a Forge route or an instance path as given by a caller: it starts with `/` or `#`, doesn't
/// start with `//` or `/\`, and holds no backslash, whitespace or control characters.
pub fn check_path(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("the route/path is empty".into());
    }
    if path.len() > MAX_PATH_LEN {
        return Err(format!("the route/path is longer than {MAX_PATH_LEN} characters"));
    }
    if !(path.starts_with('/') || path.starts_with('#')) {
        return Err("the route/path must start with '/' or '#' (a path of this Forge or of the app instance, not a URL)".into());
    }
    if path.starts_with("//") {
        return Err("the route/path must not start with '//'".into());
    }
    if path.contains('\\') {
        return Err("the route/path must not contain a backslash".into());
    }
    if path.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("the route/path must not contain whitespace or control characters (percent-encode them)".into());
    }
    Ok(())
}

/// Build the URL of `path` (checked with [`check_path`]) on `origin`; `#…` becomes `<origin>/#…`.
/// The origin of the result is parsed again and must equal `origin`.
pub fn build_url(origin: &Origin, path: &str) -> Result<String, String> {
    check_path(path)?;
    let url = if path.starts_with('#') { format!("{origin}/{path}") } else { format!("{origin}{path}") };
    match Origin::of_url(&url) {
        Some(o) if &o == origin => Ok(url),
        _ => Err("the route/path changes the origin".into()),
    }
}

/// What to do with a request the browser is about to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Block,
}

/// The decision on one request: the exact allowed origin passes, everything else is blocked
/// (another port, `localhost` for `127.0.0.1`, `https` for `http`, `file:`, `ws:`, ...).
pub fn decide(url: &str, allowed: &Origin) -> Decision {
    match Origin::of_url(url) {
        Some(o) if &o == allowed => Decision::Allow,
        _ => Decision::Block,
    }
}

/// A URL as reported (blocked requests, the final URL): without query, capped at 300 characters.
/// `keep_hash` keeps the fragment (the route of Forge's hash router).
pub fn report_url(url: &str, keep_hash: bool) -> String {
    let (before_hash, hash) = match url.find('#') {
        Some(i) => (&url[..i], &url[i..]),
        None => (url, ""),
    };
    let no_query = before_hash.split('?').next().unwrap_or("");
    let mut out = no_query.to_string();
    if keep_hash {
        out.push_str(hash.split('?').next().unwrap_or(""));
    }
    if out.chars().count() > 300 {
        out = out.chars().take(300).collect::<String>() + "…";
    }
    out
}

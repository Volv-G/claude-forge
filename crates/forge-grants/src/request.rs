//! The request object (design 6.1) and its digest.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

/// Who asks. Filled by Forge from the caller's token, never from tool arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequesterKind {
    /// A project's Prime chat.
    Prime,
    /// The Forge-wide overseer.
    Overseer,
    /// A pipeline agent node or a worker turn (a one-node run).
    Exec,
    /// A user through REST or the UI (e.g. the session import).
    User,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Requester {
    pub kind: RequesterKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    /// [`RequesterKind::User`]: the authenticated username.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
}

impl Requester {
    pub fn new(kind: RequesterKind) -> Requester {
        Requester {
            kind,
            project: None,
            run_id: None,
            exec_id: None,
            node: None,
            role: None,
            worker: None,
            user: None,
        }
    }

    /// The requester in plain words, as the dialog and the UI show it ("as reported by Forge").
    pub fn describe(&self) -> String {
        let project = self
            .project
            .as_deref()
            .map(|p| format!(", project {p}"))
            .unwrap_or_default();
        match self.kind {
            RequesterKind::Prime => format!(
                "Prime{}",
                self.project
                    .as_deref()
                    .map(|p| format!(" of project {p}"))
                    .unwrap_or_default()
            ),
            RequesterKind::Overseer => "the overseer".to_string(),
            RequesterKind::User => format!(
                "user {} (from the Forge UI){project}",
                self.user.as_deref().unwrap_or("?")
            ),
            RequesterKind::Exec => {
                let mut s = match (&self.role, &self.worker) {
                    (Some(r), Some(w)) => format!("role \"{r}\" (worker {w})"),
                    (Some(r), None) => format!("role \"{r}\""),
                    (None, Some(w)) => format!("worker {w}"),
                    (None, None) => "an agent".to_string(),
                };
                s.push_str(&project);
                if let Some(r) = &self.run_id {
                    s.push_str(&format!(", run {r}"));
                }
                if let Some(n) = &self.node {
                    s.push_str(&format!(", node {n}"));
                }
                s
            }
        }
    }
}

/// The access mode of a filesystem request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Read and run (`RX`).
    Read,
    /// Modify (`M`, includes delete; never `WRITE_DAC`/`WRITE_OWNER`). Implies read.
    Write,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "read" => Some(Mode::Read),
            "write" => Some(Mode::Write),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Read => "read",
            Mode::Write => "write",
        }
    }

    /// What the mode allows, in plain words (the dialog's "Access" line).
    pub fn describe(self) -> &'static str {
        match self {
            Mode::Read => "Read and run files. No changes.",
            Mode::Write => "Read, create, change and delete files. Files Forge creates will be handed over to you when the access ends.",
        }
    }
}

/// What is asked for. Unknown kinds are refused when deserialising (no `#[serde(other)]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Access {
    /// `RX` on the target (a folder: inherited to its subtree).
    FsRead { path: String },
    /// Modify on the target; implies read.
    FsWrite { path: String },
}

impl Access {
    pub fn new(mode: Mode, path: String) -> Access {
        match mode {
            Mode::Read => Access::FsRead { path },
            Mode::Write => Access::FsWrite { path },
        }
    }

    /// The requested path, as given.
    pub fn path(&self) -> &str {
        match self {
            Access::FsRead { path } | Access::FsWrite { path } => path,
        }
    }

    pub fn mode(&self) -> Mode {
        match self {
            Access::FsRead { .. } => Mode::Read,
            Access::FsWrite { .. } => Mode::Write,
        }
    }

    /// The wire name of the kind (`fs_read`, `fs_write`).
    pub fn kind(&self) -> &'static str {
        match self {
            Access::FsRead { .. } => "fs_read",
            Access::FsWrite { .. } => "fs_write",
        }
    }
}

/// How risky a target is (design 6.2). Forge's value is a lexical estimate; the helper's is authoritative.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    Normal,
    Elevated,
    /// Needs re-authentication in the helper; at most 1 h.
    Dangerous,
    /// Never shown for approval: auto-denied.
    Forbidden,
}

/// How long a grant lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantScope {
    /// Until its TTL ends (or it is revoked).
    #[default]
    Timed,
    /// Until the requesting execution ends, and at most the run cap. Only for [`RequesterKind::Exec`].
    Run,
}

impl GrantScope {
    /// May a requester of this kind ask for this scope?
    pub fn allowed_for(self, kind: RequesterKind) -> bool {
        self == GrantScope::Timed || kind == RequesterKind::Exec
    }
}

/// A request for access (design 6.1). `resolved_path` and the authoritative risk come from the helper.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GrantRequest {
    /// `G17`, per Forge instance.
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub requester: Requester,
    pub access: Access,
    /// One line, at most 200 characters, sanitised.
    pub reason: String,
    /// Requested duration in seconds, clamped to the policy maximum.
    pub ttl_s: u32,
    pub scope: GrantScope,
    /// Forge's lexical estimate.
    pub risk: Risk,
    /// Unanswered requests expire at this time.
    pub pending_until: DateTime<Utc>,
    /// Canonical path as reported by the helper (display and audit only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<String>,
}

impl GrantRequest {
    /// The digest that binds a decision to this exact request.
    pub fn digest(&self) -> String {
        digest(
            &self.id,
            &self.access,
            self.ttl_s,
            self.scope,
            &self.requester,
        )
    }
}

/// `sha256` (lower-case hex) of the canonical JSON (object keys sorted, no whitespace) of
/// `{id, access, ttl_s, scope, requester}`.
pub fn digest(
    id: &str,
    access: &Access,
    ttl_s: u32,
    scope: GrantScope,
    requester: &Requester,
) -> String {
    let v = serde_json::json!({
        "id": id,
        "access": access,
        "ttl_s": ttl_s,
        "scope": scope,
        "requester": requester,
    });
    let mut out = String::new();
    canonical_json(&v, &mut out);
    hex(&Sha256::digest(out.as_bytes()))
}

/// Canonical JSON: object keys sorted by their UTF-8 bytes, no whitespace, strings escaped by `serde_json`.
pub fn canonical_json(v: &Value, out: &mut String) {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String((*k).clone()).to_string());
                out.push(':');
                canonical_json(&m[k.as_str()], out);
            }
            out.push('}');
        }
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical_json(x, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// Lower-case hex.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

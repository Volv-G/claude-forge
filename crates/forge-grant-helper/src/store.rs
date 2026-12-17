//! The helper's own store (design 7.3): what was decided and what was actually applied. When it disagrees with
//! Forge's store the helper wins for "is there an ACE". Written atomically; forge can neither read nor write it
//! (the self-check of 7.6 insists on that).

use crate::cleanup::Incomplete;
use crate::link::Report;
use chrono::{DateTime, Utc};
use forge_grants::{GrantRequest, GrantScope, Mode, Risk};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// The user decided (written to the audit first); Forge has not accepted the `approved` report yet. Nothing
    /// is applied.
    Decided,
    /// Forge accepted the decision; the ACEs are applied next (a crash here is finished at the next start).
    Approved,
    /// The ACEs are in place until `expires_at`.
    Applied,
    /// The ACEs are removed; the cleanup (write grants) may still be pending.
    Revoked,
    /// Nothing left to do.
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cleanup {
    /// No cleanup needed (read grant) or nothing started.
    #[default]
    None,
    Pending,
    /// Finished with folders left for an administrator.
    Incomplete {
        folders: Vec<Incomplete>,
    },
    Finished,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredGrant {
    pub id: String,
    pub digest: String,
    /// The request as Forge sent it (the digest is computed over it; the dialog showed it).
    pub request: GrantRequest,
    /// The canonical path the grant applies to.
    pub path: String,
    /// The identity of that object when it was checked.
    pub root_id: String,
    pub mode: Mode,
    pub scope: GrantScope,
    pub risk: Risk,
    pub duration_s: u32,
    pub reauthenticated: bool,
    pub decided_at: DateTime<Utc>,
    #[serde(default)]
    pub applied_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
    pub state: State,
    #[serde(default)]
    pub revoke_trigger: Option<String>,
    #[serde(default)]
    pub cleanup: Cleanup,
    #[serde(default)]
    pub ended_at: Option<DateTime<Utc>>,
    /// The target is inside the user's AppData (an exception): classified again before every apply.
    #[serde(default)]
    pub appdata: bool,
}

impl StoredGrant {
    /// Do ACEs of this grant exist (or are about to)?
    pub fn holds_access(&self) -> bool {
        matches!(self.state, State::Approved | State::Applied)
    }

    pub fn is_run(&self) -> bool {
        self.scope == GrantScope::Run
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StoreData {
    #[serde(default)]
    pub grants: Vec<StoredGrant>,
    /// Reports Forge hasn't accepted yet (it was unreachable): sent again at the next poll, oldest first.
    #[serde(default)]
    pub outbox: Vec<Report>,
    /// The boot id Forge reported last: a change means Forge restarted.
    #[serde(default)]
    pub boot_id: Option<String>,
}

#[derive(Debug)]
pub struct Store {
    path: Option<PathBuf>,
    pub data: StoreData,
}

/// Finished grants are kept this long for the tray's history.
const KEEP_DONE_DAYS: i64 = 7;

impl Store {
    pub fn in_memory() -> Store {
        Store {
            path: None,
            data: StoreData::default(),
        }
    }

    /// Open the store at `path` (a missing file is an empty store; a damaged one is an error: the helper doesn't
    /// guess what it applied).
    pub fn open(path: PathBuf) -> Result<Store, String> {
        let data = match std::fs::read_to_string(&path) {
            Ok(t) => serde_json::from_str(&t)
                .map_err(|e| format!("the grant store {} is damaged: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => StoreData::default(),
            Err(e) => return Err(format!("reading {}: {e}", path.display())),
        };
        Ok(Store {
            path: Some(path),
            data,
        })
    }

    pub fn save(&self) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension("json.tmp");
        let bytes = serde_json::to_vec_pretty(&self.data).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, bytes).map_err(|e| format!("writing the grant store: {e}"))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("replacing the grant store: {e}"))
    }

    pub fn get(&self, id: &str) -> Option<&StoredGrant> {
        self.data.grants.iter().find(|g| g.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut StoredGrant> {
        self.data.grants.iter_mut().find(|g| g.id == id)
    }

    pub fn put(&mut self, g: StoredGrant) {
        match self.data.grants.iter().position(|x| x.id == g.id) {
            Some(i) => self.data.grants[i] = g,
            None => self.data.grants.push(g),
        }
    }

    /// Grants that hold access.
    pub fn active(&self) -> impl Iterator<Item = &StoredGrant> {
        self.data.grants.iter().filter(|g| g.holds_access())
    }

    /// Other grants that hold access on exactly this path (case-insensitive).
    pub fn active_on<'a>(&'a self, path: &'a str) -> impl Iterator<Item = &'a StoredGrant> {
        self.active()
            .filter(move |g| g.path.eq_ignore_ascii_case(path))
    }

    /// Drop finished grants older than a week.
    pub fn prune(&mut self, now: DateTime<Utc>) {
        self.data.grants.retain(|g| {
            !(g.state == State::Done
                && g.ended_at
                    .is_some_and(|t| (now - t).num_days() >= KEEP_DONE_DAYS))
        });
    }
}

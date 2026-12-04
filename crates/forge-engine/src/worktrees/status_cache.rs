//! The briefly cached git status of worktrees.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone)]
pub(super) struct Status {
    pub(super) exists: bool,
    pub(super) ahead: Option<usize>,
    pub(super) behind: Option<usize>,
    pub(super) dirty: Option<usize>,
    pub(super) identity: String,
}

const CACHE_TTL: Duration = Duration::from_secs(3);

/// Status by worktree path; an entry is good for [`CACHE_TTL`].
#[derive(Default)]
pub(super) struct StatusCache {
    map: Mutex<HashMap<String, (Instant, Status)>>,
}

impl StatusCache {
    pub(super) fn fresh(&self, path: &str) -> Option<Status> {
        let map = self.map.lock().unwrap();
        map.get(path).filter(|(at, _)| at.elapsed() < CACHE_TTL).map(|(_, s)| s.clone())
    }

    pub(super) fn put(&self, path: &str, status: Status) {
        self.map.lock().unwrap().insert(path.to_string(), (Instant::now(), status));
    }

    pub(super) fn invalidate(&self, path: &str) {
        self.map.lock().unwrap().remove(path);
    }
}

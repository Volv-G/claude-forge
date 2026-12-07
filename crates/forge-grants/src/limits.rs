//! Durations and caps (design 6.3, decided choice 2). The helper reads its own copy from its user-only config; Forge
//! uses the defaults for its estimate and its own limits.

use crate::request::{GrantScope, Risk};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    /// Duration when the requester names none.
    pub default_ttl_s: u32,
    /// Hard maximum for every grant.
    pub max_ttl_s: u32,
    /// Maximum for a Dangerous grant.
    pub dangerous_max_s: u32,
    /// Hard cap of a scope-Run grant (if Forge never reports the end of the execution).
    pub run_max_s: u32,
    /// The durations the dialog offers (each clamped by the maxima above).
    pub durations_s: Vec<u32>,
    /// How long a request waits for a decision.
    pub pending_s: u32,
    /// Active grants at a time.
    pub max_active: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            default_ttl_s: 3600,
            max_ttl_s: 24 * 3600,
            dangerous_max_s: 3600,
            run_max_s: 2 * 3600,
            durations_s: vec![15 * 60, 3600, 4 * 3600, 24 * 3600],
            pending_s: 30 * 60,
            max_active: 20,
        }
    }
}

impl Limits {
    /// The longest duration allowed for a grant of this risk and scope.
    pub fn max_for(&self, risk: Risk, scope: GrantScope) -> u32 {
        let mut max = self.max_ttl_s;
        if risk >= Risk::Dangerous {
            max = max.min(self.dangerous_max_s);
        }
        if scope == GrantScope::Run {
            max = max.min(self.run_max_s);
        }
        max
    }

    /// The duration of a request: the requested one (or the default), at least one minute, at most [`Limits::max_for`].
    pub fn clamp_ttl(&self, requested_s: Option<u32>, risk: Risk, scope: GrantScope) -> u32 {
        requested_s
            .unwrap_or(self.default_ttl_s)
            .clamp(60, self.max_for(risk, scope).max(60))
    }

    /// The durations the dialog offers for this risk and scope (clamped, deduplicated, ascending).
    pub fn offered(&self, risk: Risk, scope: GrantScope) -> Vec<u32> {
        let max = self.max_for(risk, scope);
        let mut v: Vec<u32> = self.durations_s.iter().map(|d| (*d).min(max)).collect();
        v.sort_unstable();
        v.dedup();
        v
    }
}

/// A duration in plain words: `15 min`, `1 hour`, `4 hours`, `1 h 30 min`.
pub fn describe_duration(s: u32) -> String {
    let (h, m) = (s / 3600, (s % 3600) / 60);
    match (h, m) {
        (0, m) => format!("{m} min"),
        (1, 0) => "1 hour".to_string(),
        (h, 0) => format!("{h} hours"),
        (h, m) => format!("{h} h {m} min"),
    }
}

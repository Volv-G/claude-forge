//! A sliding-window rate limiter.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// At most `limit` hits per `window` for each key.
pub struct RateLimiter<K> {
    window: Duration,
    /// Forget idle keys when more than this many are tracked.
    gc_above: Option<usize>,
    hits: Mutex<HashMap<K, VecDeque<Instant>>>,
}

impl<K: Hash + Eq> RateLimiter<K> {
    pub fn new(window: Duration) -> Self {
        RateLimiter { window, gc_above: None, hits: Mutex::new(HashMap::new()) }
    }

    /// Drop the keys with no recent hit once more than `n` keys are tracked.
    pub fn gc_above(mut self, n: usize) -> Self {
        self.gc_above = Some(n);
        self
    }

    /// Record a hit of `key` at `now`; `false` (and nothing recorded) when it is over `limit`.
    pub fn hit(&self, key: K, limit: usize, now: Instant) -> bool {
        let mut m = self.hits.lock().unwrap();
        if self.gc_above.is_some_and(|n| m.len() > n) {
            m.retain(|_, q| q.back().is_some_and(|t| now.duration_since(*t) < self.window));
        }
        let q = m.entry(key).or_default();
        while q.front().is_some_and(|t| now.duration_since(*t) >= self.window) {
            q.pop_front();
        }
        if q.len() >= limit {
            return false;
        }
        q.push_back(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_per_key_and_window() {
        let r = RateLimiter::new(Duration::from_secs(60));
        let t = Instant::now();
        for _ in 0..3 {
            assert!(r.hit(("home", "1.2.3.4"), 3, t));
        }
        assert!(!r.hit(("home", "1.2.3.4"), 3, t), "over the limit");
        assert!(r.hit(("home", "5.6.7.8"), 3, t), "another client");
        assert!(r.hit(("other", "1.2.3.4"), 3, t), "another page");
        assert!(r.hit(("home", "1.2.3.4"), 3, t + Duration::from_secs(61)), "the window slid");
    }

    #[test]
    fn idle_keys_are_forgotten_above_the_threshold() {
        let r = RateLimiter::new(Duration::from_secs(60)).gc_above(2);
        let t = Instant::now();
        for i in 0..3 {
            assert!(r.hit(i, 1, t));
        }
        assert!(r.hit(10, 1, t + Duration::from_secs(120)));
        assert!(r.hits.lock().unwrap().len() <= 2);
    }
}

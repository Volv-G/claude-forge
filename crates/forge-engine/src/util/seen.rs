//! A set of ids already handled, bounded: when it is full the oldest ids are forgotten.

use std::collections::{HashSet, VecDeque};

/// How many ids the dedupe sets keep (far more than runs that report within one session).
pub const SEEN_LIMIT: usize = 20_000;

/// The last `limit` distinct ids inserted.
pub struct SeenSet {
    set: HashSet<String>,
    order: VecDeque<String>,
    limit: usize,
}

impl SeenSet {
    pub fn new() -> Self {
        Self::with_limit(SEEN_LIMIT)
    }

    pub fn with_limit(limit: usize) -> Self {
        SeenSet { set: HashSet::new(), order: VecDeque::new(), limit: limit.max(1) }
    }

    /// Remember `id`; `false` if it was already remembered.
    pub fn insert(&mut self, id: String) -> bool {
        if self.set.contains(&id) {
            return false;
        }
        if self.order.len() >= self.limit {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
        self.order.push_back(id.clone());
        self.set.insert(id);
        true
    }

    pub fn len(&self) -> usize {
        self.set.len()
    }

    pub fn is_empty(&self) -> bool {
        self.set.is_empty()
    }
}

impl Default for SeenSet {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedupes_and_forgets_the_oldest() {
        let mut s = SeenSet::with_limit(2);
        assert!(s.insert("a".into()));
        assert!(!s.insert("a".into()));
        assert!(s.insert("b".into()));
        assert!(s.insert("c".into()), "evicts a");
        assert_eq!(s.len(), 2);
        assert!(!s.insert("b".into()));
        assert!(s.insert("a".into()), "a was forgotten");
    }
}

//! A byte-budgeted LRU cache used for rendered page previews and tiles.
//!
//! Keys can be pinned before (or after) insertion, so items that are currently
//! visible on screen are never evicted by background/off-screen inserts.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

struct Entry<V> {
    value: V,
    bytes: usize,
    last_used: u64,
}

pub struct ByteLru<K, V> {
    cap_bytes: usize,
    used_bytes: usize,
    clock: u64,
    entries: HashMap<K, Entry<V>>,
    pinned: HashSet<K>,
}

impl<K: Eq + Hash + Clone, V> ByteLru<K, V> {
    pub fn new(cap_bytes: usize) -> Self {
        Self {
            cap_bytes,
            used_bytes: 0,
            clock: 0,
            entries: HashMap::new(),
            pinned: HashSet::new(),
        }
    }

    pub fn cap_bytes(&self) -> usize {
        self.cap_bytes
    }

    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear_pins(&mut self) {
        self.pinned.clear();
    }

    pub fn pin(&mut self, key: K, pinned: bool) {
        if pinned {
            self.pinned.insert(key);
        } else {
            self.pinned.remove(&key);
        }
    }

    pub fn is_pinned(&self, key: &K) -> bool {
        self.pinned.contains(key)
    }

    pub fn contains_key(&self, key: &K) -> bool {
        self.entries.contains_key(key)
    }

    /// Looks up a value and marks it as most recently used.
    pub fn get(&mut self, key: &K) -> Option<&V> {
        let tick = self.next_tick();
        let entry = self.entries.get_mut(key)?;
        entry.last_used = tick;
        Some(&entry.value)
    }

    /// Looks up a value without updating recency (useful for snapshot/painting).
    pub fn peek(&self, key: &K) -> Option<&V> {
        self.entries.get(key).map(|e| &e.value)
    }

    /// Inserts a value, evicting least-recently-used unpinned entries if needed.
    ///
    /// Returns `false` if the value is larger than the budget and could not be
    /// kept (pinned entries are never dropped to make room for a new entry).
    pub fn insert(&mut self, key: K, value: V, bytes: usize) -> bool {
        if let Some(old) = self.entries.remove(&key) {
            self.used_bytes -= old.bytes;
        }

        if bytes > self.cap_bytes {
            return false;
        }

        let tick = self.next_tick();
        self.entries.insert(
            key.clone(),
            Entry {
                value,
                bytes,
                last_used: tick,
            },
        );
        self.used_bytes += bytes;

        while self.used_bytes > self.cap_bytes {
            let victim = self
                .entries
                .iter()
                .filter(|(k, _)| !self.pinned.contains(*k))
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| k.clone());

            match victim {
                Some(victim_key) => {
                    if victim_key == key {
                        // The new entry is the least recently used unpinned one
                        // (possible when everything else is pinned).
                        self.entries.remove(&victim_key);
                        self.used_bytes -= bytes;
                        return false;
                    }
                    if let Some(removed) = self.entries.remove(&victim_key) {
                        self.used_bytes -= removed.bytes;
                    }
                }
                None => {
                    // Everything is pinned: reject the new entry (even when the
                    // new key itself is pinned) so the budget is never exceeded.
                    self.entries.remove(&key);
                    self.used_bytes -= bytes;
                    return false;
                }
            }
        }

        true
    }

    pub fn remove(&mut self, key: &K) -> Option<V> {
        let entry = self.entries.remove(key)?;
        self.used_bytes -= entry.bytes;
        Some(entry.value)
    }

    fn next_tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_least_recently_used() {
        let mut cache: ByteLru<u32, &str> = ByteLru::new(100);
        assert!(cache.insert(1, "a", 40));
        assert!(cache.insert(2, "b", 40));
        assert!(cache.get(&1).is_some()); // 1 is now more recent than 2
        assert!(cache.insert(3, "c", 40));
        assert!(cache.contains_key(&1));
        assert!(!cache.contains_key(&2));
        assert!(cache.contains_key(&3));
        assert_eq!(cache.used_bytes(), 80);
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn peek_does_not_touch_recency() {
        let mut cache: ByteLru<u32, u32> = ByteLru::new(80);
        cache.insert(1, 1, 40);
        cache.insert(2, 2, 40);
        assert_eq!(cache.peek(&1), Some(&1));
        assert!(cache.insert(3, 3, 40));
        assert!(!cache.contains_key(&1));
        assert!(cache.contains_key(&2));
    }

    #[test]
    fn pinned_entries_survive_pressure() {
        let mut cache: ByteLru<u32, &str> = ByteLru::new(100);
        cache.pin(1, true); // pin before insert
        assert!(cache.insert(1, "visible", 50));
        assert!(cache.insert(2, "other", 40));
        assert!(cache.insert(3, "third", 40)); // must evict 2, not 1
        assert!(cache.contains_key(&1));
        assert!(!cache.contains_key(&2));
        assert!(cache.contains_key(&3));
        assert_eq!(cache.used_bytes(), 90);
    }

    #[test]
    fn rejects_entries_that_cannot_fit() {
        let mut cache: ByteLru<u32, &str> = ByteLru::new(100);
        cache.pin(1, true);
        cache.insert(1, "visible", 60);
        // Larger than the whole budget.
        assert!(!cache.insert(2, "huge", 120));
        // Fits budget, but only by evicting the pinned entry.
        assert!(!cache.insert(3, "over", 50));
        assert!(cache.contains_key(&1));
        assert!(!cache.contains_key(&2));
        assert!(!cache.contains_key(&3));
        assert_eq!(cache.used_bytes(), 60);
    }

    #[test]
    fn rejects_pinned_entry_that_cannot_fit() {
        let mut cache: ByteLru<u32, &str> = ByteLru::new(100);
        cache.pin(1, true);
        cache.insert(1, "visible", 60);
        cache.pin(2, true);
        assert!(!cache.insert(2, "pinned-over", 50));
        assert!(cache.contains_key(&1));
        assert!(!cache.contains_key(&2));
        assert_eq!(cache.used_bytes(), 60);
    }

    #[test]
    fn replacing_a_key_updates_the_byte_count() {
        let mut cache: ByteLru<u32, u32> = ByteLru::new(100);
        cache.insert(1, 10, 60);
        assert!(cache.insert(1, 20, 80));
        assert_eq!(cache.used_bytes(), 80);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.peek(&1), Some(&20));
    }

    #[test]
    fn remove_and_clear_pins_work() {
        let mut cache: ByteLru<u32, u32> = ByteLru::new(100);
        cache.pin(1, true);
        cache.insert(1, 10, 30);
        assert_eq!(cache.remove(&1), Some(10));
        assert_eq!(cache.used_bytes(), 0);
        assert!(cache.is_empty());
        cache.pin(1, true);
        cache.clear_pins();
        assert!(!cache.is_pinned(&1));
    }
}

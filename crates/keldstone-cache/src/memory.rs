//! Bounded in-memory cache store.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::{CacheRecord, CacheStore, CacheStoreFuture};

/// State of the in-memory store. The order map implements LRU eviction and is
/// independent of wall-clock time so eviction is deterministic in tests.
#[derive(Debug)]
struct MemoryState {
    entries: HashMap<String, MemoryEntry>,
    order: BTreeMap<u64, String>,
    next_order: u64,
    max_entries: usize,
}

#[derive(Debug)]
struct MemoryEntry {
    record: CacheRecord,
    order: u64,
}

impl MemoryState {
    fn new(max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: BTreeMap::new(),
            next_order: 0,
            max_entries,
        }
    }

    fn get(&mut self, key: &str) -> Option<CacheRecord> {
        let entry = self.entries.get_mut(key)?;
        let previous = entry.order;
        let record = entry.record.clone();
        let next = self.next_order.wrapping_add(1);
        self.next_order = next;
        entry.order = next;
        self.order.remove(&previous);
        self.order.insert(next, key.to_owned());
        Some(record)
    }

    fn set(&mut self, key: String, record: CacheRecord) {
        if let Some(existing) = self.entries.remove(&key) {
            self.order.remove(&existing.order);
        }
        while self.entries.len() >= self.max_entries {
            let Some((_, oldest)) = self.order.pop_first() else {
                break;
            };
            self.entries.remove(&oldest);
        }
        let order = self.next_order.wrapping_add(1);
        self.next_order = order;
        self.order.insert(order, key.clone());
        self.entries.insert(key, MemoryEntry { record, order });
    }

    fn remove(&mut self, key: &str) -> bool {
        let Some(entry) = self.entries.remove(key) else {
            return false;
        };
        self.order.remove(&entry.order);
        true
    }

    fn remove_matching(&mut self, mut matches: impl FnMut(&str, &CacheRecord) -> bool) {
        let keys = self
            .entries
            .iter()
            .filter(|(key, entry)| matches(key, &entry.record))
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in keys {
            self.remove(&key);
        }
    }
}

/// A bounded in-memory [`CacheStore`].
///
/// Entries are evicted least-recently-used when the configured capacity is
/// reached. Tag and prefix invalidation scan at most `max_entries` entries,
/// which keeps invalidation bounded by the same limit.
#[derive(Clone)]
pub struct MemoryCacheStore {
    state: Arc<Mutex<MemoryState>>,
}

impl MemoryCacheStore {
    /// Create a store bounded to `max_entries` entries.
    pub fn new(max_entries: usize) -> Self {
        Self {
            state: Arc::new(Mutex::new(MemoryState::new(max_entries.max(1)))),
        }
    }

    fn lock(&self) -> MutexGuard<'_, MemoryState> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

impl Default for MemoryCacheStore {
    fn default() -> Self {
        Self::new(1024)
    }
}

impl CacheStore for MemoryCacheStore {
    fn get<'a>(&'a self, key: &'a str) -> CacheStoreFuture<'a, Option<CacheRecord>> {
        let record = self.lock().get(key);
        Box::pin(std::future::ready(Ok(record)))
    }

    fn set<'a>(&'a self, key: &'a str, record: CacheRecord) -> CacheStoreFuture<'a, ()> {
        self.lock().set(key.to_owned(), record);
        Box::pin(std::future::ready(Ok(())))
    }

    fn delete<'a>(&'a self, key: &'a str) -> CacheStoreFuture<'a, ()> {
        self.lock().remove(key);
        Box::pin(std::future::ready(Ok(())))
    }

    fn invalidate_tag<'a>(&'a self, tag: &'a str) -> CacheStoreFuture<'a, ()> {
        self.lock()
            .remove_matching(|_, record| record.tags.iter().any(|candidate| candidate == tag));
        Box::pin(std::future::ready(Ok(())))
    }

    fn invalidate_prefix<'a>(&'a self, prefix: &'a str) -> CacheStoreFuture<'a, ()> {
        self.lock()
            .remove_matching(|key, _| key.starts_with(prefix));
        Box::pin(std::future::ready(Ok(())))
    }
}

impl MemoryCacheStore {
    /// Number of stored entries, including stale entries. Useful for tests
    /// and diagnostics.
    pub fn len(&self) -> usize {
        self.lock().entries.len()
    }

    /// Whether the store currently holds no entries.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

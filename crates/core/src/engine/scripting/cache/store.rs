//! The script cache in a [`UserStorage`] (the browser, where there is no synchronous disk):
//! entries are read once at boot and handed over, lookups answer from memory, and changes are
//! written back without waiting.

use std::collections::BTreeMap;
use std::sync::Arc;

use efeengine_platform::{Bytes, Request, fs::Key, fs::UserStorage, time};

use super::{CACHE_FORMAT, STORE_PREFIX};

/// Every value starts with its write time (milliseconds, little endian): the eviction order.
const STAMP: usize = 8;

pub(super) struct StoreCache {
    store: Arc<dyn UserStorage>,
    /// Stamped values by store key.
    entries: BTreeMap<String, Bytes>,
    total: u64,
    max_bytes: u64,
    last_stamp: u64,
    writes: Vec<(String, Request<()>)>,
}

fn dir() -> String {
    format!("{STORE_PREFIX}/v{CACHE_FORMAT}/")
}

/// `<key>.efvm` and `<key>.deps` live and die together.
fn stem(key: &str) -> &str {
    key.rsplit_once('.').map_or(key, |(stem, _)| stem)
}

fn stamp(value: &[u8]) -> u64 {
    value.first_chunk::<STAMP>().map_or(0, |s| u64::from_le_bytes(*s))
}

impl StoreCache {
    /// Takes the prewarmed `entries`, deletes those of other formats and enforces `max_bytes`.
    /// Returns the cache and the number of programs evicted.
    pub(super) fn new(store: Arc<dyn UserStorage>, prewarmed: Vec<(Key, Bytes)>, max_bytes: u64) -> (Self, u64) {
        let mut this = StoreCache { store, entries: BTreeMap::new(), total: 0, max_bytes, last_stamp: 0, writes: Vec::new() };
        let dir = dir();
        for (key, value) in prewarmed {
            if key.as_str().starts_with(&dir) {
                this.last_stamp = this.last_stamp.max(stamp(&value));
                this.total += value.len() as u64;
                this.entries.insert(key.as_str().to_string(), value);
            } else if key.as_str().split('/').next() == Some(STORE_PREFIX) {
                this.delete(key.as_str());
            }
        }
        let evicted = this.evict(None);
        (this, evicted)
    }

    /// The content of `name` (`xx/<key>.<ext>`); `None` when there is no entry.
    pub(super) fn read(&self, name: &str) -> Option<Bytes> {
        let value = self.entries.get(&format!("{}{name}", dir()))?;
        // A value too short for its stamp reads as empty, which no verification accepts.
        Some(value.get(STAMP..).unwrap_or_default().into())
    }

    /// Queues a write and returns the number of programs evicted to make room, or `None` when
    /// the value can never fit.
    pub(super) fn write(&mut self, name: &str, data: &[u8]) -> Option<u64> {
        let path = format!("{}{name}", dir());
        let size = (STAMP + data.len()) as u64;
        if size > self.max_bytes {
            return None;
        }
        self.last_stamp = time::unix_millis().unwrap_or(0).max(self.last_stamp + 1);
        let value: Bytes = [&self.last_stamp.to_le_bytes()[..], data].concat().into();
        self.total += size;
        if let Some(old) = self.entries.insert(path.clone(), value.clone()) {
            self.total -= old.len() as u64;
        }
        let evicted = self.evict(Some(stem(&path)));
        self.submit(path, |store, key| store.write(key, value));
        Some(evicted)
    }

    pub(super) fn remove(&mut self, name: &str) {
        let path = format!("{}{name}", dir());
        if let Some(old) = self.entries.remove(&path) {
            self.total -= old.len() as u64;
            self.delete(&path);
        }
    }

    /// Deletes every entry. Only keys below the cache's own prefix are ever touched.
    pub(super) fn clear(&mut self) {
        for path in std::mem::take(&mut self.entries).into_keys() {
            self.delete(&path);
        }
        self.total = 0;
    }

    /// Removes the oldest programs (never `keep`) until the total fits.
    fn evict(&mut self, keep: Option<&str>) -> u64 {
        if self.total <= self.max_bytes {
            return 0;
        }
        let mut programs: BTreeMap<&str, (u64, Vec<&String>)> = BTreeMap::new();
        for (path, value) in &self.entries {
            let program = programs.entry(stem(path)).or_default();
            program.0 = program.0.max(stamp(value));
            program.1.push(path);
        }
        let mut order: Vec<_> = programs.into_iter().filter(|(s, _)| Some(*s) != keep).map(|(_, p)| p).collect();
        order.sort_by_key(|p| p.0);
        let mut excess = self.total - self.max_bytes;
        let mut doomed = Vec::new();
        let mut evicted = 0;
        for (_, paths) in order {
            if excess == 0 {
                break;
            }
            for path in paths {
                excess = excess.saturating_sub(self.entries[path].len() as u64);
                doomed.push(path.clone());
            }
            evicted += 1;
        }
        for path in doomed {
            if let Some(old) = self.entries.remove(&path) {
                self.total -= old.len() as u64;
            }
            self.delete(&path);
        }
        evicted
    }

    fn delete(&mut self, path: &str) {
        self.submit(path.to_string(), |store, key| store.delete(key));
    }

    /// Nobody waits for the result; failures are logged the next time something is queued.
    fn submit(&mut self, path: String, op: impl FnOnce(&dyn UserStorage, &Key) -> efeengine_platform::Result<Request<()>>) {
        self.writes.retain_mut(|(path, request)| match request.try_take() {
            None => true,
            Some(Ok(())) => false,
            Some(Err(e)) => {
                log::warn!("script cache: cannot update {path}: {e}");
                false
            }
        });
        match Key::parse(&path).and_then(|key| op(&*self.store, &key)) {
            Ok(request) => self.writes.push((path, request)),
            Err(e) => log::warn!("script cache: cannot update {path}: {e}"),
        }
    }
}

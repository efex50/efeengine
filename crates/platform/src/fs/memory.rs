//! In-memory stores: the browser's last-resort user storage, and fakes for tests.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
};

use super::{AssetStore, ByteStream, Entry, Estimate, Key, UserStorage};
use crate::{Bytes, Error, ErrorKind, Request, Result, sync::lock_nb};

fn entries(map: &BTreeMap<Key, Bytes>, prefix: Option<&Key>) -> Vec<Entry> {
    map.iter()
        .filter(|(k, _)| prefix.is_none_or(|p| k.starts_with(p)))
        .map(|(k, v)| Entry { key: k.clone(), size: Some(v.len() as u64) })
        .collect()
}

/// A fixed set of assets held in memory.
#[derive(Default)]
pub struct MemoryAssets(BTreeMap<Key, Bytes>);

impl MemoryAssets {
    pub fn new(assets: impl IntoIterator<Item = (Key, Bytes)>) -> Self {
        Self(assets.into_iter().collect())
    }
}

impl AssetStore for MemoryAssets {
    fn get_bytes(&self, key: &Key) -> Result<Bytes> {
        self.0.get(key).cloned().ok_or_else(|| Error::new(ErrorKind::NotFound, "fs.get", key.as_str()))
    }
    fn get_str(&self, key: &Key) -> Result<Arc<str>> {
        utf8(key, self.get_bytes(key)?)
    }
    fn list(&self, prefix: Option<&Key>) -> Result<Vec<Entry>> {
        Ok(entries(&self.0, prefix))
    }
    fn fetch(&self, key: &Key) -> Result<Request<Bytes>> {
        Ok(Request::ready(Ok(self.get_bytes(key)?)))
    }
    fn stream(&self, key: &Key) -> Result<Box<dyn ByteStream>> {
        Ok(Box::new(Chunks(VecDeque::from([self.get_bytes(key)?]))))
    }
}

pub(crate) fn utf8(key: &Key, bytes: Bytes) -> Result<Arc<str>> {
    std::str::from_utf8(&bytes).map(Arc::from).map_err(|e| Error::new(ErrorKind::InvalidData, "fs.get_str", format!("{key}: {e}")))
}

/// A stream over data that is already in memory.
pub(crate) struct Chunks(pub(crate) VecDeque<Bytes>);

impl ByteStream for Chunks {
    fn try_next(&mut self) -> Result<Option<Bytes>> {
        Ok(self.0.pop_front())
    }
    fn cancel(&mut self) {
        self.0.clear();
    }
}

/// User storage that lives as long as the process or page.
#[derive(Default)]
pub struct MemoryStorage {
    map: Mutex<BTreeMap<Key, Bytes>>,
    quota: Option<u64>,
}

impl MemoryStorage {
    pub fn new() -> Self {
        Self::default()
    }
    /// Writes beyond `quota` total bytes fail with `QuotaExceeded` (for failure tests).
    pub fn with_quota(quota: u64) -> Self {
        Self { map: Mutex::default(), quota: Some(quota) }
    }

    fn put(&self, key: &Key, data: Bytes) -> Result<()> {
        let mut map = lock_nb(&self.map);
        let below = |k: &Key| k != key && (k.starts_with(key) || key.starts_with(k));
        if map.keys().any(below) {
            return Err(Error::new(ErrorKind::InvalidPath, "fs.write", format!("{key} collides with a directory or file")));
        }
        if let Some(quota) = self.quota {
            let used: u64 = map.iter().filter(|(k, _)| *k != key).map(|(_, v)| v.len() as u64).sum();
            if used + data.len() as u64 > quota {
                return Err(Error::new(ErrorKind::QuotaExceeded, "fs.write", format!("{key}: over the {quota} byte quota")));
            }
        }
        map.insert(key.clone(), data);
        Ok(())
    }
}

impl UserStorage for MemoryStorage {
    fn read(&self, key: &Key) -> Result<Request<Bytes>> {
        let found = lock_nb(&self.map).get(key).cloned();
        Ok(Request::ready(found.ok_or_else(|| Error::new(ErrorKind::NotFound, "fs.read", key.as_str()))))
    }
    fn write(&self, key: &Key, data: Bytes) -> Result<Request<()>> {
        Ok(Request::ready(self.put(key, data)))
    }
    fn delete(&self, key: &Key) -> Result<Request<()>> {
        lock_nb(&self.map).remove(key);
        Ok(Request::ready(Ok(())))
    }
    fn list(&self, prefix: Option<&Key>) -> Result<Request<Vec<Entry>>> {
        Ok(Request::ready(Ok(entries(&lock_nb(&self.map), prefix))))
    }
    fn estimate(&self) -> Result<Request<Estimate>> {
        let used = lock_nb(&self.map).values().map(|v| v.len() as u64).sum();
        Ok(Request::ready(Ok(Estimate { used, quota: self.quota })))
    }
    fn request_persistence(&self) -> Result<Request<bool>> {
        Ok(Request::ready(Ok(false)))
    }
    fn flush(&self) -> Result<Request<()>> {
        Ok(Request::ready(Ok(())))
    }
}

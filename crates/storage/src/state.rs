//! The in-memory copy of the player's saved files: loaded at startup, changed only when the
//! storage acknowledges a write.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

use efeengine_core::ecs::Scene;
use efeengine_core::engine::prefab::Prefab;
use efeengine_platform::{Bytes, Completer, Error, ErrorKind, Request, Result, fs::Entry, fs::Key, fs::Mounts};

use crate::status::{StorageEvent, Target};

const OVERLAY: &str = "overlay";
const SAVES: &str = "saves";
pub(crate) const MODS: &str = "mods";

struct Pending {
    key: Key,
    /// `None` for a delete.
    data: Option<Bytes>,
    request: Request<()>,
    notify: Option<Completer<()>>,
}

#[derive(Default)]
struct State {
    /// Acknowledged content of the user store, by user-store key.
    entries: BTreeMap<Key, Bytes>,
    registered: BTreeMap<Key, Arc<str>>,
    pending: VecDeque<Pending>,
    /// Keys stored or deleted while loading: the startup load must not put older content over them.
    superseded: BTreeSet<Key>,
    lists: Vec<Request<Vec<Entry>>>,
    reads: Vec<(Key, Request<Bytes>)>,
    ready: bool,
    events: Vec<StorageEvent>,
    /// Counts the stored changes below `mods/`.
    mods_revision: u64,
}

/// Shared by the resources and the scene file source of one game.
pub(crate) struct Shared {
    pub(crate) mounts: Mounts,
    /// The content root: paths below it are bundle keys. `None` in the browser.
    pub(crate) root: Option<PathBuf>,
    state: Mutex<State>,
    /// Acknowledged writes and deletes so far.
    pub(crate) saved: AtomicU64,
    pub(crate) deleted: AtomicU64,
}

/// Never waits with `Atomics.wait`, which throws on the browser main thread.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    loop {
        match mutex.try_lock() {
            Ok(guard) => return guard,
            Err(TryLockError::Poisoned(e)) => return e.into_inner(),
            Err(TryLockError::WouldBlock) => std::hint::spin_loop(),
        }
    }
}

fn namespace(prefix: &str) -> Key {
    Key::parse(prefix).expect("a valid key")
}

pub(crate) fn overlay_key(path: &Key) -> Result<Key> {
    namespace(OVERLAY).join(path.as_str())
}

pub(crate) fn mod_key(file: &str) -> Result<Key> {
    namespace(MODS).join(file)
}

pub(crate) fn slot_key(name: &str) -> Result<Key> {
    if name.contains('/') {
        return Err(Error::new(ErrorKind::InvalidPath, "storage.saves", format!("a slot name has no `/`: {name:?}")));
    }
    namespace(SAVES).join(name)
}

fn target(key: &Key) -> Target {
    let (space, rest) = key.as_str().split_once('/').unwrap_or(("", key.as_str()));
    match Key::parse(rest) {
        Ok(path) if space == OVERLAY => Target::File(path),
        _ if space == MODS => Target::Mod(rest.into()),
        _ => Target::Slot(rest.into()),
    }
}

/// Only scenes and prefabs are written to the overlay, so anything else there is damaged.
fn check_overlay(data: &[u8]) -> std::result::Result<(), String> {
    let text = std::str::from_utf8(data).map_err(|e| e.to_string())?;
    match Scene::from_ron(text) {
        Ok(_) => Ok(()),
        Err(scene) => Prefab::from_ron(text).map(drop).map_err(|_| scene.to_string()),
    }
}

impl Shared {
    pub(crate) fn new(mounts: Mounts, root: Option<PathBuf>) -> Arc<Self> {
        let mut state = State::default();
        for prefix in [OVERLAY, SAVES, MODS] {
            match mounts.user.list(Some(&namespace(prefix))) {
                Ok(request) => state.lists.push(request),
                Err(e) => state.events.push(StorageEvent::LoadFailed { target: None, reason: e.to_string() }),
            }
        }
        Arc::new(Self { mounts, root, state: Mutex::new(state), saved: AtomicU64::new(0), deleted: AtomicU64::new(0) })
    }

    /// `path` as a bundle key, or `None` when it lies outside the content root.
    pub(crate) fn logical(&self, path: &Path) -> Option<Key> {
        let relative = match &self.root {
            Some(root) if path.is_absolute() => path.strip_prefix(root).ok()?,
            _ => path,
        };
        let mut parts = Vec::new();
        for component in relative.components() {
            match component {
                Component::CurDir => {}
                Component::Normal(part) => parts.push(part.to_str()?),
                _ => return None,
            }
        }
        Key::parse(&parts.join("/")).ok()
    }

    /// Takes whatever has completed. Call once per frame.
    pub(crate) fn poll(&self) {
        let mut state = lock(&self.state);
        let state = &mut *state;
        if !state.ready {
            self.poll_load(state);
        }
        // In order of issue, so that the last write of a key wins.
        while let Some(front) = state.pending.front_mut() {
            let Some(result) = front.request.try_take() else { break };
            let Some(done) = state.pending.pop_front() else { break };
            let target = target(&done.key);
            if result.is_ok() && !state.ready {
                state.superseded.insert(done.key.clone());
            }
            if result.is_ok() && matches!(target, Target::Mod(_)) {
                state.mods_revision += 1;
            }
            if let Some(notify) = done.notify {
                notify.complete(result.clone());
            }
            state.events.push(match (result, done.data) {
                (Ok(()), Some(data)) => {
                    state.entries.insert(done.key, data);
                    self.saved.fetch_add(1, Ordering::Relaxed);
                    StorageEvent::Saved(target)
                }
                (Ok(()), None) => {
                    state.entries.remove(&done.key);
                    self.deleted.fetch_add(1, Ordering::Relaxed);
                    StorageEvent::Deleted(target)
                }
                (Err(e), _) => {
                    log::warn!("{target} was not saved: {e}");
                    StorageEvent::Failed { target, kind: e.kind, reason: e.to_string() }
                }
            });
        }
    }

    fn poll_load(&self, state: &mut State) {
        let mut found = Vec::new();
        state.lists.retain_mut(|request| {
            let Some(result) = request.try_take() else { return true };
            match result {
                Ok(entries) => found.extend(entries),
                Err(e) => state.events.push(StorageEvent::LoadFailed { target: None, reason: e.to_string() }),
            }
            false
        });
        for entry in found {
            match self.mounts.user.read(&entry.key) {
                Ok(request) => state.reads.push((entry.key, request)),
                Err(e) => state.events.push(StorageEvent::LoadFailed { target: Some(target(&entry.key)), reason: e.to_string() }),
            }
        }
        state.reads.retain_mut(|(key, request)| {
            let Some(result) = request.try_take() else { return true };
            let target = target(key);
            let checked = match result {
                Ok(data) if matches!(target, Target::File(_)) => check_overlay(&data).map(|()| Some(data)),
                Ok(data) => Ok(Some(data)),
                // Deleted while loading.
                Err(e) if e.kind == ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.to_string()),
            };
            match checked {
                Ok(Some(data)) if !state.superseded.contains(key) => drop(state.entries.insert(key.clone(), data)),
                Ok(_) => {}
                Err(reason) => {
                    log::error!("saved {target} is not usable: {reason}");
                    state.events.push(StorageEvent::LoadFailed { target: Some(target), reason });
                }
            }
            false
        });
        if state.lists.is_empty() && state.reads.is_empty() {
            state.ready = true;
            state.events.push(StorageEvent::Ready);
        }
    }

    pub(crate) fn is_ready(&self) -> bool {
        lock(&self.state).ready
    }

    pub(crate) fn pending(&self) -> usize {
        lock(&self.state).pending.len()
    }

    pub(crate) fn take_events(&self) -> Vec<StorageEvent> {
        std::mem::take(&mut lock(&self.state).events)
    }

    pub(crate) fn push_event(&self, event: StorageEvent) {
        lock(&self.state).events.push(event);
    }

    /// Queues a write (`Some`) or delete (`None`) of a user-store key.
    pub(crate) fn submit(&self, key: Key, data: Option<Bytes>) -> Result<Target> {
        self.queue(key, data, None)
    }

    /// Like [`submit`](Self::submit), plus a request that completes when the store answered
    /// (noticed by [`poll`](Self::poll)).
    pub(crate) fn submit_tracked(&self, key: Key, data: Option<Bytes>) -> Result<Request<()>> {
        let (done, request) = Request::pending();
        self.queue(key, data, Some(done))?;
        Ok(request)
    }

    fn queue(&self, key: Key, data: Option<Bytes>, notify: Option<Completer<()>>) -> Result<Target> {
        let mut state = lock(&self.state);
        let request = match &data {
            Some(data) => self.mounts.user.write(&key, data.clone())?,
            None => self.mounts.user.delete(&key)?,
        };
        let target = target(&key);
        state.pending.push_back(Pending { key, data, request, notify });
        state.events.push(StorageEvent::Saving(target.clone()));
        Ok(target)
    }

    pub(crate) fn mods_revision(&self) -> u64 {
        lock(&self.state).mods_revision
    }

    /// The files directly below `mods/`, as acknowledged.
    pub(crate) fn mod_files(&self) -> Result<BTreeMap<Key, Bytes>> {
        let state = lock(&self.state);
        Self::loaded(&state)?;
        let mods = namespace(MODS);
        Ok(state.entries.iter().filter(|(k, _)| k.starts_with(&mods)).map(|(k, v)| (k.clone(), v.clone())).collect())
    }

    /// Like [`mod_files`](Self::mod_files) with the queued writes and deletes applied, for
    /// decisions that must count what was just asked for.
    pub(crate) fn mod_files_queued(&self) -> Result<BTreeMap<Key, Bytes>> {
        let mut files = self.mod_files()?;
        let mods = namespace(MODS);
        for p in lock(&self.state).pending.iter().filter(|p| p.key.starts_with(&mods)) {
            match &p.data {
                Some(data) => files.insert(p.key.clone(), data.clone()),
                None => files.remove(&p.key),
            };
        }
        Ok(files)
    }

    fn loaded(state: &State) -> Result<()> {
        if state.ready { Ok(()) } else { Err(Error::new(ErrorKind::NotReady, "storage", "saved files are still loading")) }
    }

    pub(crate) fn entry(&self, key: &Key) -> Result<Option<Bytes>> {
        let state = lock(&self.state);
        Self::loaded(&state)?;
        Ok(state.entries.get(key).cloned())
    }

    pub(crate) fn slot_names(&self) -> Result<Vec<String>> {
        let state = lock(&self.state);
        Self::loaded(&state)?;
        let slots = namespace(SAVES);
        Ok(state.entries.keys().filter(|k| k.starts_with(&slots)).map(|k| k.as_str()[SAVES.len() + 1..].into()).collect())
    }

    pub(crate) fn register(&self, path: Key, text: Arc<str>) {
        lock(&self.state).registered.insert(path, text);
    }

    /// A content file: explicit registration, then the player's saved copy, then the bundle.
    pub(crate) fn read_file(&self, path: &Key) -> Result<Arc<str>> {
        {
            let state = lock(&self.state);
            if let Some(text) = state.registered.get(path) {
                return Ok(text.clone());
            }
            Self::loaded(&state)?;
            if let Some(data) = state.entries.get(&overlay_key(path)?) {
                let text = std::str::from_utf8(data).map_err(|e| Error::new(ErrorKind::InvalidData, "storage.read", e.to_string()))?;
                return Ok(text.into());
            }
        }
        self.mounts.assets.get_str(path)
    }

    /// The names of the files directly in `dir`, from every layer.
    pub(crate) fn file_names(&self, dir: &Key) -> Vec<String> {
        let child = |key: &Key, dir: &Key| {
            let rest = key.as_str().strip_prefix(dir.as_str())?.strip_prefix('/')?;
            (!rest.contains('/')).then(|| rest.to_string())
        };
        let mut names: BTreeSet<String> = match self.mounts.assets.list(Some(dir)) {
            Ok(entries) => entries.iter().filter_map(|e| child(&e.key, dir)).collect(),
            Err(_) => BTreeSet::new(),
        };
        let state = lock(&self.state);
        names.extend(state.registered.keys().filter_map(|k| child(k, dir)));
        if let Ok(overlay) = overlay_key(dir) {
            names.extend(state.entries.keys().filter_map(|k| child(k, &overlay)));
        }
        names.into_iter().collect()
    }
}

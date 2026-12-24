//! The persistent cache of compiled programs: verification and layout, shared by the native files
//! and the [`StoreCache`](super::store::StoreCache) backend.

use super::*;

#[cfg(not(target_family = "wasm"))]
pub(super) mod files;

#[cfg(feature = "efa")]
fn names(key: &str) -> (String, String) {
    (format!("{}/{key}.efvm", &key[..2]), format!("{}/{key}.deps", &key[..2]))
}

impl ScriptCache {
    /// Choose the backend (once). Natively: the base directory, deleting old format directories
    /// and enforcing the size cap. In the browser nothing is chosen until a store is attached.
    pub(super) fn resolve(&mut self, game: Option<&str>) {
        #[cfg(not(target_family = "wasm"))]
        self.resolve_files(game);
        #[cfg(target_family = "wasm")]
        let _ = game;
    }

    fn persistent(&self) -> bool {
        match &self.disk {
            #[cfg(not(target_family = "wasm"))]
            Disk::Files(_) => true,
            Disk::Store(_) => true,
            Disk::Unresolved | Disk::Off => false,
        }
    }

    /// `Ok(None)`: no such entry.
    #[cfg(feature = "efa")]
    fn entry(&self, name: &str, limit: u64) -> efeengine_platform::Result<Option<Bytes>> {
        match &self.disk {
            #[cfg(not(target_family = "wasm"))]
            Disk::Files(base) => files::read(base, name, limit),
            Disk::Store(store) => match store.read(name) {
                Some(data) if data.len() as u64 > limit => {
                    Err(efeengine_platform::Error::new(efeengine_platform::ErrorKind::TooLarge, "cache.read", name))
                }
                data => Ok(data),
            },
            Disk::Unresolved | Disk::Off => Ok(None),
        }
    }

    #[cfg(feature = "efa")]
    fn remove_entry(&mut self, name: &str) {
        match &mut self.disk {
            #[cfg(not(target_family = "wasm"))]
            Disk::Files(base) => files::remove(base, name),
            Disk::Store(store) => store.remove(name),
            Disk::Unresolved | Disk::Off => {}
        }
    }

    /// A verified hit: the module bytes, or `None` (a stale pair is deleted).
    #[cfg(feature = "efa")]
    fn lookup(&mut self, key: &str, root: &str, files: &dyn efa::asm::FileSource, api_hash: u64) -> Option<(Module, Vec<u8>)> {
        let (efvm, deps) = names(key);
        let result = match self.entry(&deps, MAX_DEPS_BYTES) {
            // No entry at all: nothing to delete.
            Ok(None) => return None,
            Ok(Some(d)) => std::str::from_utf8(&d).ok().and_then(|d| self.verify(&efvm, d, root, files, api_hash)),
            Err(_) => None,
        };
        if result.is_none() {
            self.remove_entry(&efvm);
            self.remove_entry(&deps);
        }
        result
    }

    #[cfg(feature = "efa")]
    fn verify(
        &mut self,
        efvm: &str,
        deps_text: &str,
        root: &str,
        files: &dyn efa::asm::FileSource,
        api_hash: u64,
    ) -> Option<(Module, Vec<u8>)> {
        let mut lines = deps_text.lines();
        let stored = lines.next()?.strip_prefix("efa-deps 2 ")?;
        // The compile reads the root first: a list without it (truncated or forged) is no
        // proof that the files of the use graph are unchanged.
        let mut first = true;
        for line in lines {
            let (h, path) = line.split_once(' ')?;
            if std::mem::take(&mut first) && path != root {
                return None;
            }
            let bytes = files.read_bytes(path).ok()?;
            if hex(blake3::hash(&bytes).as_bytes()) != h {
                return None;
            }
        }
        if first {
            return None;
        }
        let bytes = self.entry(efvm, MAX_MODULE_BYTES).ok()??;
        // Damage that still decodes and verifies would otherwise run as the program.
        if hex(blake3::hash(&bytes).as_bytes()) != stored {
            return None;
        }
        let module = self.decode(&bytes).ok()?;
        if module.data().api.as_ref().map(|a| a.hash) != Some(api_hash) {
            return None;
        }
        Some((module, bytes.to_vec()))
    }

    #[cfg(feature = "efa")]
    pub(super) fn compile_disk(
        &mut self,
        game: &str,
        key: Option<&str>,
        root: &str,
        files: &dyn efa::asm::FileSource,
        api_hash: u64,
    ) -> Option<(Module, Vec<u8>)> {
        self.resolve(Some(game));
        let key = key?;
        if !self.persistent() {
            return None;
        }
        let hit = self.lookup(key, root, files, api_hash);
        match &hit {
            Some(_) => self.stats.disk_hits += 1,
            None => self.stats.disk_misses += 1,
        }
        hit
    }

    #[cfg(feature = "efa")]
    pub(super) fn compile_store(&mut self, key: &str, bytes: &[u8], deps: &str) {
        let (efvm, depsp) = names(key);
        let deps = format!("efa-deps 2 {}\n{deps}", hex(blake3::hash(bytes).as_bytes()));
        // An entry that could never be read back is not worth writing.
        if bytes.len() as u64 > MAX_MODULE_BYTES || deps.len() as u64 > MAX_DEPS_BYTES {
            return;
        }
        match &mut self.disk {
            #[cfg(not(target_family = "wasm"))]
            Disk::Files(base) => match files::write(base, &efvm, bytes).and_then(|()| files::write(base, &depsp, deps.as_bytes())) {
                Ok(()) => self.stats.disk_writes += 1,
                Err(e) => log::warn!("script cache: cannot write {efvm}: {e}"),
            },
            Disk::Store(store) => {
                if let Some(first) = store.write(&efvm, bytes)
                    && let Some(second) = store.write(&depsp, deps.as_bytes())
                {
                    self.stats.disk_writes += 1;
                    self.stats.disk_evicted += first + second;
                }
            }
            Disk::Unresolved | Disk::Off => {}
        }
    }
}

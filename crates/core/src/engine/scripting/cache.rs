//! The engine-owned script cache (E10, `crates/efescript/docs/e10-design.md` section 3).
//!
//! - A memory cache over `Module::decode` and `Package::read` (key: blake3 of the bytes, a hit is
//!   confirmed by comparing the full bytes).
//! - A persistent cache of compiled `.efa` programs (feature `efa`): `<base>/efa/v{N}/<xx>/<key>.efvm`
//!   next to `<key>.deps`, the files the compile read with their blake3 hashes. Natively these are
//!   files; in the browser they live in a [`UserStorage`] handed over with
//!   [`use_store`](ScriptCache::use_store), which the storage crate calls.
//! - Every key covers [`COMPILER_ID`], so a changed compiler never answers with an old program.
//!
//! The cache is best effort: whatever goes wrong with it is a miss.

mod disk;
mod store;

use std::collections::HashMap;
use std::sync::Arc;

use efeengine_platform::{Bytes, fs::Key, fs::UserStorage};
use efemod::{Package, PackageError, ReadLimits};
use efevm::{LoadError, Module};

/// Version of the disk layout and key derivation. Older `efa/v*` directories are deleted.
pub const CACHE_FORMAT: u32 = 5;

/// Hash of the compiler sources (`efa`, `buke`, `efevm`, ...), computed by `build.rs`.
const COMPILER_ID: &str = env!("EFE_COMPILER_ID");

/// First key segment of the entries in a [`UserStorage`]; whoever prewarms the cache lists this.
pub const STORE_PREFIX: &str = "efa";

/// Largest cached module and `.deps` list read from (or written to) the persistent cache.
#[cfg(feature = "efa")]
const MAX_MODULE_BYTES: u64 = ReadLimits::HARD.module_size;
#[cfg(feature = "efa")]
const MAX_DEPS_BYTES: u64 = 1024 * 1024;

/// Total bytes the memory cache holds before it is cleared.
const MEMORY_CAP: usize = 64 * 1024 * 1024;

/// Where compiled programs are cached on disk.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum CacheDir {
    /// The platform cache directory, `efeengine/<game>` under it (resolved on first use).
    #[default]
    Platform,
    /// No disk cache.
    Off,
    /// This directory is the base (`<dir>/efa/v{N}` is created in it).
    Path(std::path::PathBuf),
}

/// Configuration of the [`ScriptCache`] (`EngineConfig::script_cache`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheConfig {
    pub disk: CacheDir,
    /// Keep decoded modules / packages in memory.
    pub memory: bool,
    /// Size cap of the disk cache, enforced once when the directory is first resolved.
    pub max_disk_bytes: u64,
}

impl Default for CacheConfig {
    fn default() -> Self {
        CacheConfig { disk: CacheDir::Platform, memory: true, max_disk_bytes: 64 * 1024 * 1024 }
    }
}

/// Counters of what the cache did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub mem_hits: u64,
    pub mem_misses: u64,
    /// `Module::decode` / `Package::read` calls actually made (a memory hit makes none).
    pub decodes: u64,
    pub disk_hits: u64,
    pub disk_misses: u64,
    pub disk_writes: u64,
    pub disk_evicted: u64,
    /// Compiles actually run (a disk hit runs none).
    pub compiles: u64,
}

/// Where compiled programs persist.
enum Disk {
    Unresolved,
    /// Off, or no platform directory.
    Off,
    /// The base directory.
    #[cfg(not(target_family = "wasm"))]
    Files(std::path::PathBuf),
    Store(store::StoreCache),
}

pub struct ScriptCache {
    config: CacheConfig,
    stats: CacheStats,
    /// [`COMPILER_ID`]; a field so that tests can stand in for another build.
    #[cfg(any(feature = "efa", feature = "buke"))]
    compiler: &'static str,
    modules: HashMap<[u8; 32], (Vec<u8>, Module)>,
    packages: HashMap<[u8; 32], (Vec<u8>, Package)>,
    /// Compiled Buke programs, memory only. See [`ScriptCache::compile_buke_with`].
    #[cfg(feature = "buke")]
    buke: HashMap<[u8; 32], std::sync::Arc<buke::CompiledBuke>>,
    mem_bytes: usize,
    disk: Disk,
}

impl ScriptCache {
    pub fn new(config: CacheConfig) -> ScriptCache {
        ScriptCache {
            config,
            stats: CacheStats::default(),
            #[cfg(any(feature = "efa", feature = "buke"))]
            compiler: COMPILER_ID,
            modules: HashMap::new(),
            packages: HashMap::new(),
            #[cfg(feature = "buke")]
            buke: HashMap::new(),
            mem_bytes: 0,
            disk: Disk::Unresolved,
        }
    }

    pub fn config(&self) -> &CacheConfig {
        &self.config
    }

    pub fn stats(&self) -> CacheStats {
        self.stats
    }

    /// The resolved disk directory (`<dir>/efa/v{CACHE_FORMAT}` lives under it), if any yet.
    pub fn disk_dir(&self) -> Option<&std::path::Path> {
        #[cfg(not(target_family = "wasm"))]
        if let Disk::Files(p) = &self.disk {
            return Some(p.as_path());
        }
        None
    }

    /// Persists compiled programs in `store` instead of files. `prewarmed` is what the store holds
    /// below [`STORE_PREFIX`], read ahead because compiles cannot wait for it; later changes are
    /// written back in the background. [`CacheConfig::max_disk_bytes`] bounds the total, and
    /// `CacheDir::Off` keeps the cache off.
    pub fn use_store(&mut self, store: Arc<dyn UserStorage>, prewarmed: Vec<(Key, Bytes)>) {
        if self.config.disk == CacheDir::Off {
            return;
        }
        let (store, evicted) = store::StoreCache::new(store, prewarmed, self.config.max_disk_bytes);
        self.stats.disk_evicted += evicted;
        self.disk = Disk::Store(store);
    }

    pub fn clear_memory(&mut self) {
        self.modules.clear();
        self.packages.clear();
        #[cfg(feature = "buke")]
        self.buke.clear();
        self.mem_bytes = 0;
    }

    /// Delete every cached program on disk (the `efa` directory of the resolved base, or the
    /// `efa/` entries of the store).
    pub fn clear_disk(&mut self) -> efeengine_platform::Result<()> {
        // A `Path` base needs no game name, so it can be resolved here.
        if matches!(self.disk, Disk::Unresolved) {
            self.resolve(None);
        }
        if let Disk::Store(store) = &mut self.disk {
            store.clear();
        }
        #[cfg(not(target_family = "wasm"))]
        if let Some(base) = self.disk_dir() {
            match efeengine_platform::fs::native::remove_dir_all(&base.join(STORE_PREFIX)) {
                Ok(()) => {}
                Err(e) if e.kind == efeengine_platform::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn charge(&mut self, n: usize) {
        if self.mem_bytes + n > MEMORY_CAP {
            self.clear_memory();
        }
        self.mem_bytes += n;
    }

    /// Memory cache over `Module::decode` (decode + verify).
    pub fn decode(&mut self, bytes: &[u8]) -> Result<Module, LoadError> {
        if !self.config.memory {
            self.stats.decodes += 1;
            return Module::decode(bytes);
        }
        let key = *blake3::hash(bytes).as_bytes();
        if let Some((stored, m)) = self.modules.get(&key)
            && stored.as_slice() == bytes
        {
            self.stats.mem_hits += 1;
            return Ok(m.clone());
        }
        self.stats.mem_misses += 1;
        self.stats.decodes += 1;
        let m = Module::decode(bytes)?;
        self.charge(bytes.len());
        self.modules.insert(key, (bytes.to_vec(), m.clone()));
        Ok(m)
    }

    /// Memory cache over `Package::read(bytes, &ReadLimits::default())`.
    pub fn read_package(&mut self, bytes: &[u8]) -> Result<Package, PackageError> {
        if !self.config.memory {
            self.stats.decodes += 1;
            return Package::read(bytes, &ReadLimits::default());
        }
        let key = *blake3::hash(bytes).as_bytes();
        if let Some((stored, p)) = self.packages.get(&key)
            && stored.as_slice() == bytes
        {
            self.stats.mem_hits += 1;
            return Ok(p.clone());
        }
        self.stats.mem_misses += 1;
        self.stats.decodes += 1;
        let p = Package::read(bytes, &ReadLimits::default())?;
        self.charge(bytes.len());
        self.packages.insert(key, (bytes.to_vec(), p.clone()));
        Ok(p)
    }
}

#[cfg(feature = "buke")]
impl ScriptCache {
    /// [`compile_buke_with`](Self::compile_buke_with) for a game script (no mod id): the
    /// verified module and its complete runtime metadata.
    pub fn compile_buke_meta(
        &mut self,
        name: &str,
        src: &str,
        api: &efevm::api::ApiIndex,
    ) -> Result<(Module, std::sync::Arc<buke::metadata::RuntimeMeta>), buke::BukeError> {
        let c = self.compile_buke_with(name, src, api, None)?;
        Ok((c.module.clone(), c.metadata.clone()))
    }

    /// [`compile_buke_with`](Self::compile_buke_with) for a game script (no mod id): the
    /// verified module and its GC root maps.
    pub fn compile_buke(
        &mut self,
        name: &str,
        src: &str,
        api: &efevm::api::ApiIndex,
    ) -> Result<(Module, std::sync::Arc<buke::abi::RootMaps>), buke::BukeError> {
        let c = self.compile_buke_with(name, src, api, None)?;
        Ok((c.module.clone(), std::sync::Arc::new(c.roots.clone())))
    }

    /// Memory-cached compile of the Buke program `src` (module name `name`) against `api`, as
    /// part of the mod `mod_id` if given. The whole [`buke::CompiledBuke`] is cached, so a hit
    /// keeps the `@component` declarations.
    ///
    /// The key is blake3 over a `buke-cache` prefix, [`CACHE_FORMAT`], the compiler id,
    /// `name`, the mod id, the text and `api.hash()`. There is deliberately no disk entry: a
    /// Buke compile is fast, so a `.roots` sidecar would only add a second file to keep in step
    /// with the `.efvm` and to account in the size-cap eviction (which scans the
    /// `.efvm`/`.deps` pairs). With `CacheConfig::memory == false` every call compiles.
    pub fn compile_buke_with(
        &mut self,
        name: &str,
        src: &str,
        api: &efevm::api::ApiIndex,
        mod_id: Option<&str>,
    ) -> Result<std::sync::Arc<buke::CompiledBuke>, buke::BukeError> {
        let key = if self.config.memory {
            let mut h = blake3::Hasher::new();
            h.update(b"buke-cache\0");
            h.update(&CACHE_FORMAT.to_le_bytes());
            h.update(self.compiler.as_bytes());
            h.update(b"\0");
            h.update(name.as_bytes());
            h.update(b"\0");
            // a mod id is never empty, so "no mod" has its own spelling
            h.update(mod_id.unwrap_or("").as_bytes());
            h.update(b"\0");
            h.update(src.as_bytes());
            h.update(&api.hash().to_le_bytes());
            let key = *h.finalize().as_bytes();
            if let Some(c) = self.buke.get(&key) {
                self.stats.mem_hits += 1;
                return Ok(c.clone());
            }
            self.stats.mem_misses += 1;
            Some(key)
        } else {
            None
        };
        self.stats.compiles += 1;
        let opts = buke::CompileOptions { mod_id: mod_id.map(str::to_string) };
        let compiled = std::sync::Arc::new(buke::compile_with(src, &format!("{name}.buke"), api, &opts)?);
        if let Some(key) = key {
            self.charge(src.len() * 16 + 4096);
            self.buke.insert(key, compiled.clone());
        }
        Ok(compiled)
    }
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(DIGITS[(b >> 4) as usize] as char);
        s.push(DIGITS[(b & 15) as usize] as char);
    }
    s
}

#[cfg(feature = "efa")]
mod compile {
    use super::*;
    use efa::asm::{AsmOptions, Diagnostics, FileSource, assemble_program};
    use std::cell::RefCell;

    /// Records every successful `read` (path and blake3 of the contents).
    struct Recording<'a> {
        inner: &'a dyn FileSource,
        seen: RefCell<Vec<(String, String)>>,
    }

    impl FileSource for Recording<'_> {
        fn read(&self, path: &str) -> Result<String, String> {
            let text = self.inner.read(path)?;
            let mut seen = self.seen.borrow_mut();
            if !seen.iter().any(|(p, _)| p == path) {
                seen.push((path.to_string(), hex(blake3::hash(text.as_bytes()).as_bytes())));
            }
            Ok(text)
        }
        fn read_bytes(&self, path: &str) -> Result<Vec<u8>, String> {
            self.inner.read_bytes(path)
        }
        fn display_name(&self, path: &str) -> String {
            self.inner.display_name(path)
        }
    }

    fn key(compiler: &str, root: &str, files: &dyn FileSource, api: &efevm::api::ApiIndex, opts: &AsmOptions) -> Option<String> {
        let text = files.read(root).ok()?;
        let mut h = blake3::Hasher::new();
        h.update(b"efa-cache\0");
        h.update(&CACHE_FORMAT.to_le_bytes());
        h.update(compiler.as_bytes());
        h.update(b"\0");
        h.update(files.display_name(root).as_bytes());
        h.update(b"\0");
        h.update(text.as_bytes());
        h.update(&api.hash().to_le_bytes());
        // a program built under looser limits must not answer a stricter request
        h.update(format!("{:?} {:?}", opts.max_use_depth, opts.max_nesting).as_bytes());
        Some(hex(h.finalize().as_bytes()))
    }

    impl ScriptCache {
        /// Disk-cached assemble of `root` in `files` against `api`. Returns the module and its
        /// bytes. `game` names the default directory. A hit still has to go through link and
        /// policy (the caller does that).
        pub fn compile(
            &mut self,
            game: &str,
            root: &str,
            files: &dyn FileSource,
            api: &efevm::api::ApiIndex,
            opts: &AsmOptions,
        ) -> Result<(Module, Vec<u8>), Diagnostics> {
            let key = key(self.compiler, root, files, api, opts);
            if let Some(hit) = self.compile_disk(game, key.as_deref(), root, files, api.hash()) {
                return Ok(hit);
            }
            self.stats.compiles += 1;
            let rec = Recording { inner: files, seen: RefCell::new(Vec::new()) };
            let opts = AsmOptions { api: Some(api), ..*opts };
            let module = assemble_program(root, &rec, &opts)?;
            let bytes = module.encode();
            if let Some(key) = &key {
                let mut deps = String::new();
                for (path, h) in rec.seen.borrow().iter() {
                    deps.push_str(&format!("{h} {path}\n"));
                }
                self.compile_store(key, &bytes, &deps);
            }
            Ok((module, bytes))
        }

        /// Disk-cached translation of a `.wasm` mod entry `root` in `files` against `api`
        /// (feature `wasm-mods`, native only). Returns the decoded module and its bytes.
        #[cfg(all(feature = "wasm-mods", not(target_family = "wasm")))]
        pub fn translate_wasm(
            &mut self,
            game: &str,
            root: &str,
            files: &dyn FileSource,
            api: &efevm::api::ApiIndex,
            opts: &efe_wasm::TranslateOptions,
        ) -> Result<(Module, Vec<u8>), String> {
            let wasm = files.read_bytes(root).map_err(|e| format!("{}: {e}", files.display_name(root)))?;
            let mut h = blake3::Hasher::new();
            h.update(b"efa-wasm-cache\0");
            h.update(&CACHE_FORMAT.to_le_bytes());
            h.update(self.compiler.as_bytes());
            h.update(&efe_wasm::TRANSLATOR_VERSION.to_le_bytes());
            h.update(files.display_name(root).as_bytes());
            h.update(b"\0");
            h.update(&wasm);
            h.update(&api.hash().to_le_bytes());
            h.update(format!("{opts:?}").as_bytes());
            let key = hex(h.finalize().as_bytes());
            if let Some(hit) = self.compile_disk(game, Some(&key), root, files, api.hash()) {
                return Ok(hit);
            }
            self.stats.compiles += 1;
            let module = efe_wasm::translate(&wasm, api, opts).map_err(|e| format!("{}: {e}", files.display_name(root)))?;
            let bytes = module.encode();
            let deps = format!("{} {root}\n", hex(blake3::hash(&wasm).as_bytes()));
            self.compile_store(&key, &bytes, &deps);
            Ok((module, bytes))
        }
    }
}

#[cfg(all(test, feature = "efa", not(target_family = "wasm")))]
mod tests;

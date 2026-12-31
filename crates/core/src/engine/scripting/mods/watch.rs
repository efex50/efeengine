//! Native file watching and periodic hot-reload polling for raw modules, sources and packages.

#[cfg(not(target_family = "wasm"))]
use std::path::Path;

#[cfg(not(target_family = "wasm"))]
use efeengine_platform::fs::native;
#[cfg(not(target_family = "wasm"))]
use efemod::ReadLimits;

use super::super::Scripting;
#[cfg(not(target_family = "wasm"))]
use super::super::stamp;
use super::super::types::ModuleId;
#[cfg(not(target_family = "wasm"))]
use super::super::types::{LogLevel, ScriptError};
use crate::engine::resources::Resources;

impl Scripting {
    /// Every 0.25 s of engine time or of wall-clock time (`now`), whichever passes first: reload the
    /// watched files (native) and the mods whose source reports a change. Returns the reloaded
    /// modules.
    pub(crate) fn check_reload(&mut self, now: f64, game_time: f64, res: &mut Resources) -> Vec<ModuleId> {
        // Game time stands still in a frozen editor; wall time barely moves in a headless or
        // fast-forwarded run.
        if now < self.next_watch_check.0 && game_time < self.next_watch_check.1 {
            return Vec::new();
        }
        self.next_watch_check = (now + 0.25, game_time + 0.25);
        let mut reloaded = Vec::new();
        #[cfg(not(target_family = "wasm"))]
        self.check_watches(&mut reloaded, res);
        self.check_sources(&mut reloaded, res);
        reloaded
    }
}

#[cfg(not(target_family = "wasm"))]
impl Scripting {
    /// Hot reload: whenever the modification time or length of `path` changes (or
    /// its content, right after a write), the script system
    /// (checking at most every 0.25 s of engine time) decodes and links the new file, swaps it
    /// in (the old module keeps running if that fails; the failure is logged), re-runs
    /// `init`, updates the module's provides and resets the `state` of its `Script`s to 0. The
    /// reload is refused (the old module keeps running, the reason is logged) when it would
    /// break loaded dependents; see [`reload_module`](Self::reload_module) for the rules.
    ///
    /// Packages must use [`watch_package`](Self::watch_package); watching a package slot here is
    /// refused so package metadata is never silently discarded.
    pub fn watch(&mut self, id: ModuleId, path: impl AsRef<Path>) -> Result<(), ScriptError> {
        if self.package(id).is_some() {
            return Err(ScriptError::Io(format!("module {} is a package; use watch_package", id.0)));
        }
        self.watch_inner(id, path, false)
    }

    pub(crate) fn watch_inner(&mut self, id: ModuleId, path: impl AsRef<Path>, package: bool) -> Result<(), ScriptError> {
        let path = path.as_ref().to_path_buf();
        native::metadata(&path).map_err(|e| ScriptError::Io(format!("{}: {e}", path.display())))?;
        let stamp = stamp::file(&path, &[]);
        let slot = self.modules.get_mut(id.0 as usize).filter(|m| m.loaded).ok_or(ScriptError::NoSuchModule(id))?;
        slot.watch = Some(super::super::host::Watch { package, source: false, path, stamp });
        Ok(())
    }

    /// Hot reload of a game script from source: whenever a `.efa` file under the directory of
    /// `path` (the root file and the files it `use`s live there) changes, the script system
    /// (checking at most every 0.25 s of engine time) recompiles `path` through the cache and
    /// swaps the module in place, like [`watch`](Self::watch): the module id stays, `init` runs
    /// again and the `state` of its `Script`s resets to 0. A compile or link error is logged and
    /// the old version keeps running.
    ///
    /// A `.buke` path (feature `buke`) works the same way over the `.buke` files of that
    /// directory tree: the file is recompiled through `compile_buke_game`, swapped in with
    /// `reload_buke_game` (regenerating its `SystemPlan` from source decorators) and its new GC
    /// root maps are set; on any failure the old module (with its plan and maps) keeps running.
    ///
    /// Packages must use [`watch_package`](Self::watch_package).
    #[cfg(any(feature = "efa", feature = "buke"))]
    pub fn watch_source(&mut self, id: ModuleId, path: impl AsRef<Path>) -> Result<(), ScriptError> {
        if self.package(id).is_some() {
            return Err(ScriptError::Io(format!("module {} is a package; use watch_package", id.0)));
        }
        let path = path.as_ref().to_path_buf();
        let stamp = source_stamp(&path, &[]);
        if stamp.is_empty() {
            return Err(ScriptError::Io(format!("{}: not readable", path.display())));
        }
        let slot = self.modules.get_mut(id.0 as usize).filter(|m| m.loaded).ok_or(ScriptError::NoSuchModule(id))?;
        slot.watch = Some(super::super::host::Watch { package: false, source: true, path, stamp });
        Ok(())
    }

    /// Check the watched files.
    fn check_watches(&mut self, reloaded: &mut Vec<ModuleId>, res: &mut Resources) {
        for idx in 0..self.modules.len() {
            let slot = &mut self.modules[idx];
            let Some(w) = slot.watch.as_mut().filter(|_| slot.loaded) else { continue };
            let path = w.path.clone();
            let is_source = w.source;
            let is_package = w.package;
            let now = if is_source { source_stamp(&path, &w.stamp) } else { stamp::file(&path, &w.stamp) };
            // A missing file is waited for, not reloaded.
            if now.is_empty() || !stamp::update(&mut w.stamp, now) {
                continue;
            }
            let name = self.modules[idx].name.clone();
            let ok = if is_source {
                match self.reload_source(idx, &path) {
                    Ok(()) => {
                        self.log(LogLevel::Info, format!("[{name}] recompiled and reloaded from {}", path.display()));
                        true
                    }
                    Err(e) => {
                        self.log(LogLevel::Error, format!("[{name}] reload failed, keeping the old version: {e}"));
                        false
                    }
                }
            } else if is_package {
                let r = self.reload_package(idx, &path, res);
                self.log_package_reload(&name, &path, r)
            } else {
                match self.reload(idx, &path) {
                    Ok(()) => {
                        self.log(LogLevel::Info, format!("[{name}] reloaded from {}", path.display()));
                        true
                    }
                    Err(e) => {
                        self.log(LogLevel::Error, format!("[{name}] reload failed, keeping the old version: {e}"));
                        false
                    }
                }
            };
            if ok {
                let id = ModuleId(idx as u32);
                reloaded.push(id);
                if is_package {
                    self.rebuild_dependents(id, reloaded, res);
                }
            }
        }
    }

    fn reload_source(&mut self, idx: usize, path: &Path) -> Result<(), ScriptError> {
        #[cfg(feature = "buke")]
        if path.extension().is_some_and(|e| e == "buke") {
            return self.reload_buke_source(idx, path);
        }
        self.reload_efa_source(idx, path)
    }

    #[cfg(feature = "buke")]
    fn reload_buke_source(&mut self, idx: usize, path: &Path) -> Result<(), ScriptError> {
        let display = path.display().to_string();
        let src = native::read(path, ReadLimits::default().module_size).map_err(|e| ScriptError::Io(format!("{display}: {e}")))?;
        let src = std::str::from_utf8(&src).map_err(|e| ScriptError::Io(format!("{display}: {e}")))?;
        let name = self.modules[idx].name.clone();
        let compiled = self.compile_buke_game(&name, src).map_err(|e| ScriptError::Io(format!("{display}: {e}")))?;
        self.reload_buke_game(idx, &compiled)
    }

    #[cfg(feature = "efa")]
    fn reload_efa_source(&mut self, idx: usize, path: &Path) -> Result<(), ScriptError> {
        let display = path.display().to_string();
        let (files, root) = efa::asm::FsSource::for_file(&display);
        let index = self.registry().index();
        let game = self.registry().game().to_string();
        let (module, _) = self
            .cache
            .compile(&game, &root, &files, &index, &efa::asm::AsmOptions::default())
            .map_err(|d| ScriptError::Io(format!("{display}: {d}")))?;
        let version = self.modules[idx].version;
        self.reload_module(idx, module, version)
    }

    #[cfg(not(feature = "efa"))]
    fn reload_efa_source(&mut self, _idx: usize, _path: &Path) -> Result<(), ScriptError> {
        Err(ScriptError::Io("the efa feature is off".into()))
    }

    fn reload(&mut self, idx: usize, path: &Path) -> Result<(), ScriptError> {
        let bytes =
            native::read(path, ReadLimits::default().module_size).map_err(|e| ScriptError::Io(format!("{}: {e}", path.display())))?;
        let module = self.cache.decode(&bytes).map_err(ScriptError::Load)?;
        let version = self.modules[idx].version;
        self.reload_module(idx, module, version)
    }
}

/// The source files (`.efa`, or `.buke` when `path` is one) under the directory of `path`.
#[cfg(not(target_family = "wasm"))]
fn source_stamp(path: &Path, seen: &[stamp::FileStamp]) -> stamp::Stamp {
    let want = if path.extension().is_some_and(|e| e == "buke") { "buke" } else { "efa" };
    let Some(dir) = path.parent() else { return Vec::new() };
    // `parent` of a bare file name is empty.
    let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
    stamp::tree(dir, true, &|p| p.extension().is_some_and(|x| x == want), seen)
}

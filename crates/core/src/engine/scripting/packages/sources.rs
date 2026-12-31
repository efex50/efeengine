//! Mod-source hot reload, transitive dependent folder rebuilds, and native `.efmod` watching.

#[cfg(feature = "efa")]
use std::collections::{BTreeMap, BTreeSet};

use super::super::Scripting;
use super::super::load::{FolderKept, ModBody, ModItem};
#[cfg(not(target_family = "wasm"))]
use super::super::types::ScriptError;
use super::super::types::{LogLevel, ModError, ModuleId};
use crate::engine::resources::Resources;

/// Where a loaded mod came from (a source registered with `add_mod_source`).
pub(crate) struct Origin {
    pub id: ModuleId,
    pub source: usize,
    pub label: String,
    /// Directory containing the `.efmod` (or the mod folder itself), when from the filesystem.
    pub package_dir: Option<std::path::PathBuf>,
    /// The files and asset list of a folder mod, to rebuild it when a dependency reloads.
    pub folder: FolderKept,
}

impl Scripting {
    /// Reload module `idx` from a source item. Returns what to keep of a folder.
    fn reload_body(
        &mut self,
        idx: usize,
        item: ModItem,
        package_dir: Option<std::path::PathBuf>,
        res: &mut Resources,
    ) -> Result<FolderKept, ModError> {
        let ModItem { label, body, user_provided } = item;
        match body {
            ModBody::Package(bytes) => {
                let mut b = self.read_built_at(&label, &bytes, package_dir)?;
                b.user_provided = user_provided;
                self.reload_package_parsed(idx, b, res)?;
                Ok(None)
            }
            #[cfg(feature = "efa")]
            ModBody::Folder { files, assets } => {
                let mut b = self.build_folder(&label, &*files, &assets, None)?;
                b.user_provided = user_provided;
                b.package_dir = package_dir;
                self.reload_package_parsed(idx, b, res)?;
                Ok(Some((files, assets)))
            }
        }
    }

    fn log_reload(&mut self, name: &str, what: &str, r: &Result<(), ModError>) {
        match r {
            Ok(()) => self.log(LogLevel::Info, format!("[{name}] reloaded from {what}")),
            Err(e) => self.log(LogLevel::Error, format!("[{name}] reload failed, keeping the old version: {e}")),
        }
    }

    /// Hot reload of mods that came from sources: ask each source what changed, reload the
    /// changed ones that are loaded in place, then rebuild the loaded folder mods that depend
    /// on a reloaded one (when their behavioral fingerprint or effective grant changed). Reloaded
    /// modules are appended to `reloaded`.
    pub(crate) fn check_sources(&mut self, reloaded: &mut Vec<ModuleId>, res: &mut Resources) {
        if self.sources.is_empty() {
            return;
        }
        let mut sources = std::mem::take(&mut self.sources);
        for (si, src) in sources.iter_mut().enumerate() {
            let changed = src.changed();
            if changed.is_empty() {
                continue;
            }
            let targets: Vec<(ModuleId, String)> = self
                .origins
                .iter()
                .filter(|o| o.source == si && changed.contains(&o.label) && self.is_loaded(o.id))
                .map(|o| (o.id, o.label.clone()))
                .collect();
            if targets.is_empty() {
                continue;
            }
            let mut items = src.list();
            for (id, label) in targets {
                let Some(pos) = items.iter().position(|i| i.label == label) else { continue };
                let item = items.swap_remove(pos);
                let package_dir = src.package_dir(&label);
                let name = self.modules[id.0 as usize].name.clone();
                match self.reload_body(id.0 as usize, item, package_dir, res) {
                    Ok(kept) => {
                        if let Some(o) = self.origins.iter_mut().find(|o| o.id == id) {
                            o.folder = kept;
                        }
                        self.log_reload(&name, &label, &Ok(()));
                        reloaded.push(id);
                        self.rebuild_dependents(id, reloaded, res);
                    }
                    Err(e) => {
                        // Changed component declarations cannot be hot reloaded in place: ask
                        // the engine for a full reload (the mod is replaced, with migration).
                        if matches!(e, ModError::Component { .. }) {
                            self.pending.reload_mods();
                        }
                        self.log_reload(&name, &label, &Err(e));
                    }
                }
            }
        }
        sources.append(&mut self.sources);
        self.sources = sources;
    }

    /// After `root` reloaded: recompile each loaded folder mod that depends on it (transitively,
    /// to a fixed point independent of module slot order) and reload it only when its behavioral
    /// fingerprint or effective grant changed.
    #[cfg(feature = "efa")]
    pub(crate) fn rebuild_dependents(&mut self, root: ModuleId, reloaded: &mut Vec<ModuleId>, res: &mut Resources) {
        let mut changed_ids = vec![self.modules[root.0 as usize].name.clone()];
        let mut reloaded_set: BTreeSet<usize> = BTreeSet::from([root.0 as usize]);
        let mut checked_len: BTreeMap<usize, usize> = BTreeMap::new();
        loop {
            let mut progress = false;
            for idx in 0..self.modules.len() {
                if reloaded_set.contains(&idx) {
                    continue;
                }
                let start = checked_len.get(&idx).copied().unwrap_or(0);
                if start >= changed_ids.len() {
                    continue;
                }
                let slot = &self.modules[idx];
                let Some(p) = slot.package.as_ref().filter(|_| slot.loaded) else { continue };
                if !p.manifest.dependencies.iter().any(|d| changed_ids[start..].contains(&d.id)) {
                    continue;
                }
                checked_len.insert(idx, changed_ids.len());
                let id = ModuleId(idx as u32);
                let name = slot.name.clone();
                let Some(oi) = self.origins.iter().position(|o| o.id == id && o.folder.is_some()) else { continue };
                let Some((files, assets)) = self.origins[oi].folder.take() else { continue };
                let label = self.origins[oi].label.clone();
                let package_dir = self.origins[oi].package_dir.clone();
                let built = self.build_folder(&label, &*files, &assets, None).map(|mut b| {
                    b.package_dir = package_dir;
                    b
                });
                self.origins[oi].folder = Some((files, assets));
                match built {
                    Ok(b) => match self.reload_package_inner(idx, b, res, true) {
                        Ok(false) => {}
                        Ok(true) => {
                            self.log_reload(&name, &format!("{label} (a dependency changed)"), &Ok(()));
                            changed_ids.push(name);
                            reloaded_set.insert(idx);
                            reloaded.push(id);
                            progress = true;
                        }
                        Err(e) => {
                            if matches!(e, ModError::Component { .. }) {
                                self.pending.reload_mods();
                            }
                            self.log_reload(&name, &format!("{label} (a dependency changed)"), &Err(e));
                        }
                    },
                    Err(e) => self.log_reload(&name, "its folder", &Err(e)),
                }
            }
            if !progress {
                break;
            }
        }
    }

    #[cfg(not(feature = "efa"))]
    pub(crate) fn rebuild_dependents(&mut self, _root: ModuleId, _reloaded: &mut Vec<ModuleId>, _res: &mut Resources) {}
}

#[cfg(not(target_family = "wasm"))]
impl Scripting {
    /// Hot reload of a package: whenever `path` changes, the script
    /// system re-reads the package (the id must be unchanged, the dependencies must still
    /// resolve against loaded packages, the policy is asked again, and every loaded dependent
    /// must still accept the version), then reloads in place and replaces the [`PackageInfo`]
    /// (and [`SystemPlan`], cancelling old tasks and resetting `Script.state`). Folder dependents
    /// are rebuilt when their behavioral fingerprint or effective grant changes. A failure is
    /// logged and the old version keeps running.
    pub fn watch_package(&mut self, id: ModuleId, path: impl AsRef<std::path::Path>) -> Result<(), ScriptError> {
        if self.package(id).is_none() {
            return if self.is_loaded(id) {
                Err(ScriptError::Io(format!("module {} is not a package", id.0)))
            } else {
                Err(ScriptError::NoSuchModule(id))
            };
        }
        self.watch_inner(id, path, true)
    }

    pub(crate) fn reload_package(&mut self, idx: usize, path: &std::path::Path, res: &mut Resources) -> Result<(), ModError> {
        let bytes = efeengine_platform::fs::native::read(path, efemod::ReadLimits::default().file_size)
            .map_err(|e| ScriptError::Io(format!("{}: {e}", path.display())))?;
        let label = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let package_dir = super::super::external_provider::normalize_package_dir(path.parent());
        let b = self.read_built_at(&label, &bytes, package_dir)?;
        self.reload_package_parsed(idx, b, res)
    }

    /// Log helper for the watcher.
    pub(crate) fn log_package_reload(&mut self, name: &str, path: &std::path::Path, r: Result<(), ModError>) -> bool {
        match r {
            Ok(()) => {
                self.log(LogLevel::Info, format!("[{name}] reloaded from {}", path.display()));
                true
            }
            Err(e) => {
                self.log(LogLevel::Error, format!("[{name}] reload failed, keeping the old version: {e}"));
                false
            }
        }
    }
}

//! Syncing, reloading and unloading mods (the "mod update" half of E10).
//!
//! `load_mods` / `reload_mods` read every source, classify each item by the content hash of
//! the loaded mod with the same id (new, unchanged, changed), then do one dependency resolve.
//! A changed mod is *swapped* ([`Scripting::swap_mods`]): it and every loaded dependent are
//! unloaded (asset handlers get `unload`), the new version is loaded, then each dependent is
//! loaded again (a folder dependent is recompiled against the new version, a package
//! dependent is loaded from the retained module). If anything fails, everything that was
//! loaded in the attempt is unloaded and the previous versions are loaded again from what the
//! engine retained. Module ids change on a swap or a restore (an id is never reused), and
//! `init` runs again for every module that was loaded again. When even the restore fails the
//! mod stays unloaded and the error says so (`ModError::ReloadFailed { restored: false }`).
//!
//! A game module (`load_module`, `.efa`) that depends on a swapped mod cannot be put back
//! (the engine keeps no source for it), so such a reload is refused before anything changes.

use std::collections::{BTreeMap, BTreeSet};

use efemod::{Manifest, ResolveProblem};

use super::Scripting;
use super::load::{FolderKept, ModBody, ModItem};
use super::packages::{Built, LoadReport, Origin, Reloaded, UnloadReport, rebuilt};
use super::types::{LogLevel, ModError, ModuleId, Script, ScriptError, SpawnedBy};
use crate::engine::resources::Resources;
use crate::engine::types::TypeRegistry;
use hecs::{Entity, World};

/// Builds the new version of a mod that is being replaced (compiles a folder, or just hands
/// over the read package) and what a source keeps of a folder.
type Build<'a> = Box<dyn FnOnce(&mut Scripting) -> Result<(Built, FolderKept), ModError> + 'a>;

/// One mod to replace in `swap_mods`.
pub(crate) struct Target<'a> {
    /// The loaded module being replaced.
    pub idx: usize,
    pub label: String,
    /// Ids of the dependencies of the new version.
    pub deps: Vec<String>,
    /// `Some(source index)`: the new version comes from that source and gets an origin;
    /// `None`: keep the origin the mod had (without its folder).
    pub source: Option<usize>,
    pub build: Build<'a>,
}

#[allow(clippy::large_enum_variant)] // short-lived, a few per reload; boxing buys nothing
enum Kind {
    Pkg(Built),
    #[cfg(feature = "efa")]
    Folder {
        files: Box<dyn efa::asm::FileSource>,
        assets: Vec<String>,
        hash: String,
        user_provided: bool,
        package_dir: Option<std::path::PathBuf>,
    },
}

struct Cand {
    source: usize,
    label: String,
    manifest: Manifest,
    hash: String,
    package_dir: Option<std::path::PathBuf>,
    kind: Kind,
}

/// A loaded mod as it was before a swap: to load it again, and its origin.
struct Saved {
    idx: usize,
    name: String,
    built: Built,
    consent: Option<super::packages::BoundConsent>,
    origin: Option<Origin>,
}

/// Rebinds surviving game-owned `Script` components to replacement module ids and resets `state`.
/// Entries whose logical package is missing from `new_ids` (e.g. a failed restore) have `state`
/// reset and keep their dead, never-reused old id so they never target an unrelated module.
fn rebind_scripts(world: &mut World, rebind: &[(Entity, String)], new_ids: &BTreeMap<String, ModuleId>) {
    for (entity, mod_name) in rebind {
        if let Ok(mut s) = world.get::<&mut Script>(*entity) {
            s.state = 0;
            if let Some(&new_id) = new_ids.get(mod_name.as_str()) {
                s.module = new_id;
            }
        }
    }
}

impl Scripting {
    /// Every loaded module that depends on `root`, transitively (not `root`).
    fn dependents_closure(&self, root: usize) -> BTreeSet<usize> {
        let mut set = BTreeSet::new();
        let mut todo = vec![root];
        while let Some(i) = todo.pop() {
            for d in self.direct_dependents(i) {
                if d != root && set.insert(d) {
                    todo.push(d);
                }
            }
        }
        set
    }

    /// Unload module `idx` for good: its instance, registrations, asset handlers and origin,
    /// and the component types it owned.
    ///
    /// Also despawns the entities its scripts spawned and handles its components: with `keep`
    /// (a swap) their world registration and data are stashed for the new version, else they
    /// are unregistered.
    fn unload_swap(
        &mut self,
        idx: usize,
        res: &mut Resources,
        types: &mut TypeRegistry,
        world: &mut World,
        keep: bool,
    ) -> Result<String, ScriptError> {
        let name = self.unload_now(idx)?;
        self.release_module(ModuleId(idx as u32), res);
        self.release_module_state(ModuleId(idx as u32), &name, world, types, keep);
        Ok(name)
    }

    /// Unload `idx` and its dependents (dependents first). Refused, with nothing unloaded,
    /// when a game module is among the dependents. Returns the unloaded mod ids.
    fn unload_closure(
        &mut self,
        idx: usize,
        res: &mut Resources,
        types: &mut TypeRegistry,
        world: &mut World,
    ) -> Result<Vec<String>, ModError> {
        let mut all: Vec<usize> = self.dependents_closure(idx).into_iter().collect();
        all.push(idx);
        all.sort_unstable_by(|a, b| b.cmp(a));
        let games: Vec<String> =
            all.iter().filter(|&&i| self.modules[i].package.is_none()).map(|&i| self.modules[i].name.clone()).collect();
        if !games.is_empty() {
            return Err(ScriptError::Needed { module: self.modules[idx].name.clone(), by: games }.into());
        }
        let mut out = Vec::new();
        for i in all {
            out.push(self.unload_swap(i, res, types, world, false)?);
        }
        Ok(out)
    }

    /// `Engine::unload_mods`: every loaded mod, dependents before dependencies. A mod that a
    /// game module (or a mod that could not be unloaded) still depends on stays loaded and is
    /// reported in `failed`.
    pub(crate) fn unload_mods(&mut self, res: &mut Resources, types: &mut TypeRegistry, world: &mut World) -> UnloadReport {
        let mut report = UnloadReport::default();
        for idx in (0..self.modules.len()).rev() {
            let slot = &self.modules[idx];
            if !slot.loaded || slot.package.is_none() {
                continue;
            }
            let by = self.direct_dependents(idx);
            if !by.is_empty() {
                let e = ScriptError::Needed { module: slot.name.clone(), by: by.iter().map(|&j| self.modules[j].name.clone()).collect() };
                report.failed.push((slot.name.clone(), e.into()));
                continue;
            }
            match self.unload_swap(idx, res, types, world, false) {
                Ok(name) => report.unloaded.push(name),
                Err(e) => report.failed.push((self.modules[idx].name.clone(), e.into())),
            }
        }
        report
    }

    /// A folder dependent is recompiled from the files its source kept.
    #[cfg(feature = "efa")]
    fn rebuild_origin(&mut self, o: &Origin) -> Option<Result<Built, ModError>> {
        let (files, assets) = o.folder.as_ref()?;
        let package_dir = o.package_dir.clone();
        Some(self.build_folder(&o.label, &**files, assets, None).map(|mut b| {
            b.package_dir = package_dir;
            b
        }))
    }

    #[cfg(not(feature = "efa"))]
    fn rebuild_origin(&mut self, _o: &Origin) -> Option<Result<Built, ModError>> {
        None
    }

    /// Replace the loaded mods `targets` (see the module doc). Returns every mod that was
    /// loaded again, in load order, as `(id, new module)`; on failure the cause and whether
    /// the previous versions are back.
    pub(crate) fn swap_mods(
        &mut self,
        targets: Vec<Target<'_>>,
        res: &mut Resources,
        types: &mut TypeRegistry,
        world: &mut World,
    ) -> Result<Vec<(String, ModuleId)>, (String, bool)> {
        let r = self.swap_mods_inner(targets, res, types, world);
        // Success or rollback: run the component migrations, drop unclaimed components.
        self.finish_swap(world, types);
        r
    }

    fn swap_mods_inner(
        &mut self,
        targets: Vec<Target<'_>>,
        res: &mut Resources,
        types: &mut TypeRegistry,
        world: &mut World,
    ) -> Result<Vec<(String, ModuleId)>, (String, bool)> {
        let mut affected: BTreeSet<usize> = BTreeSet::new();
        for t in &targets {
            affected.insert(t.idx);
            affected.extend(self.dependents_closure(t.idx));
        }
        if let Some(&i) = affected.iter().find(|&&i| self.modules[i].package.is_none()) {
            let target = targets.first().map(|t| self.modules[t.idx].name.clone()).unwrap_or_default();
            let name = self.modules[i].name.clone();
            return Err((format!("`{name}` is a game module that depends on `{target}` and cannot be reloaded with it"), true));
        }
        let names: BTreeMap<usize, String> = affected.iter().map(|&i| (i, self.modules[i].name.clone())).collect();
        let affected_names: BTreeSet<&String> = names.values().collect();

        // Targets that need nothing that is being replaced are built now: a broken new
        // version fails before anything is touched.
        let target_idxs: BTreeSet<usize> = targets.iter().map(|t| t.idx).collect();
        let mut pending: BTreeMap<usize, Target<'_>> = BTreeMap::new();
        let mut prepared: BTreeMap<usize, (Built, FolderKept)> = BTreeMap::new();
        let target_info: BTreeMap<usize, (Option<usize>, String)> = targets.iter().map(|t| (t.idx, (t.source, t.label.clone()))).collect();
        for mut t in targets {
            if t.deps.iter().all(|d| !affected_names.contains(d)) {
                let build = std::mem::replace(&mut t.build, Box::new(|_| Err(ModError::Build("already built".into()))));
                match build(self) {
                    Ok((mut b, kept)) => {
                        let consent = match self.preflight_consent_and_native(&b, None, true) {
                            Ok(c) => c,
                            Err(e) => return Err((e.to_string(), true)),
                        };
                        if self.external_factory.is_some() && super::packages::consent_is_native(&b.pkg.manifest, b.pkg.native.is_some()) {
                            let old_if = self.modules[t.idx].module.data().interface.as_ref();
                            let new_if = b.pkg.module.data().interface.as_ref();
                            let pname = &self.modules[t.idx].name;
                            for &d in &self.dependents_of(t.idx) {
                                if target_idxs.contains(&d) {
                                    continue;
                                }
                                let dm = &self.modules[d];
                                for imp in dm.module.data().imports.iter().filter(|i| i.namespace == *pname) {
                                    if let Some(msg) =
                                        super::external_provider::check_dependent_provide_compat(old_if, new_if, pname, &dm.name, &imp.name)
                                    {
                                        return Err((msg, true));
                                    }
                                }
                            }
                            if matches!(consent.as_ref().map(|c| c.native_mode), Some(super::packages::NativeMode::InProcess)) {
                                match self.prepare_or_refuse_external(
                                    &b.pkg,
                                    &b.hash,
                                    consent.as_ref(),
                                    b.package_dir.as_deref(),
                                    b.prepared.take(),
                                ) {
                                    Ok(prep) => b.prepared = prep,
                                    Err(e) => return Err((e.to_string(), true)),
                                }
                            }
                        }
                        prepared.insert(t.idx, (b, kept));
                    }
                    Err(e) => return Err((e.to_string(), true)),
                }
            }
            pending.insert(t.idx, t);
        }

        // Capture surviving game-owned `Script` components before unloading; entities spawned by
        // an affected module are despawned by `release_module_state`.
        let rebind: Vec<(Entity, String)> = world
            .query::<(Entity, &Script, Option<&SpawnedBy>)>()
            .iter()
            .filter_map(|(e, s, sb)| {
                let old_idx = s.module.0 as usize;
                if !affected.contains(&old_idx) {
                    return None;
                }
                if sb.is_some_and(|by| affected.contains(&(by.module().0 as usize))) {
                    return None;
                }
                Some((e, names[&old_idx].clone()))
            })
            .collect();
        let mut saved: Vec<Saved> = Vec::new();
        for &i in &affected {
            let id = ModuleId(i as u32);
            let pkg_info = self.modules[i].package.as_ref().expect("checked: a package");
            let built = rebuilt(pkg_info);
            let consent = pkg_info.approved_consent.clone();
            let origin = self.origins.iter().position(|o| o.id == id).map(|p| self.origins.remove(p));
            saved.push(Saved { idx: i, name: names[&i].clone(), built, consent, origin });
        }
        for &i in affected.iter().rev() {
            if let Err(e) = self.unload_swap(i, res, types, world, true) {
                let cause = format!("unloading `{}`: {e}", names[&i]);
                let (restored, restored_ids) = self.restore(saved, res, world, types);
                rebind_scripts(world, &rebind, &restored_ids);
                return Err((cause, restored));
            }
        }

        // Load again, a mod after the mods it depends on.
        let mut remaining: Vec<usize> = affected.iter().copied().collect();
        let mut done: Vec<(usize, ModuleId)> = Vec::new();
        // without `efa` nothing is a folder, and the value kept for one is empty
        #[cfg_attr(not(feature = "efa"), expect(clippy::zero_sized_map_values, reason = "`FolderKept` carries data with `efa`"))]
        let mut kept: BTreeMap<usize, FolderKept> = BTreeMap::new();
        let mut failure: Option<String> = None;
        while !remaining.is_empty() {
            let blocked = |me: usize, deps: &[String]| deps.iter().any(|d| remaining.iter().any(|&o| o != me && names[&o] == *d));
            let pos = remaining.iter().position(|&i| match pending.get(&i) {
                Some(t) => !blocked(i, &t.deps),
                None => {
                    let s = saved.iter().find(|s| s.idx == i).expect("saved");
                    let deps: Vec<String> = s.built.pkg.manifest.dependencies.iter().map(|d| d.id.clone()).collect();
                    !blocked(i, &deps)
                }
            });
            let Some(pos) = pos else {
                failure = Some("the mods being reloaded depend on each other in a cycle".to_string());
                break;
            };
            let old = remaining.remove(pos);
            let step = (|| -> Result<(ModuleId, FolderKept), ModError> {
                let (mut built, folder) = match pending.remove(&old) {
                    Some(t) => match prepared.remove(&old) {
                        Some(b) => b,
                        None => (t.build)(self)?,
                    },
                    None => {
                        let s = saved.iter().find(|s| s.idx == old).expect("saved");
                        let rebuilt = match &s.origin {
                            Some(o) => self.rebuild_origin(o),
                            None => None,
                        };
                        match rebuilt {
                            Some(r) => (Built { user_provided: s.built.user_provided, ..r? }, None),
                            None => (
                                Built {
                                    pkg: s.built.pkg.clone(),
                                    label: s.built.label.clone(),
                                    hash: s.built.hash.clone(),
                                    user_provided: s.built.user_provided,
                                    package_dir: s.built.package_dir.clone(),
                                    prepared: None,
                                },
                                None,
                            ),
                        }
                    }
                };
                // A version from a source says itself who provided it; one handed to
                // `reload_mod_input` does not, so it keeps what the replaced mod was.
                if matches!(target_info.get(&old), Some((None, _))) {
                    built.user_provided |= saved.iter().any(|s| s.idx == old && s.built.user_provided);
                }
                let id = self.load_package_item(built, res, world, types)?;
                Ok((id, folder))
            })();
            match step {
                Ok((id, folder)) => {
                    done.push((old, id));
                    kept.insert(old, folder);
                }
                Err(e) => {
                    failure = Some(format!("loading `{}`: {e}", names[&old]));
                    break;
                }
            }
        }
        if let Some(cause) = failure {
            for &(_, id) in done.iter().rev() {
                if let Err(e) = self.unload_swap(id.0 as usize, res, types, world, true) {
                    self.log(LogLevel::Error, format!("reload: undoing the load of module {} failed: {e}", id.0));
                }
            }
            let (restored, restored_ids) = self.restore(saved, res, world, types);
            rebind_scripts(world, &rebind, &restored_ids);
            return Err((cause, restored));
        }

        // Success: origins and surviving `Script`s follow their mods to the new ids.
        let mut out = Vec::new();
        let mut new_ids = BTreeMap::new();
        for (old, id) in &done {
            let s = saved.iter_mut().find(|s| s.idx == *old).expect("saved");
            let folder = kept.remove(old).flatten();
            match target_info.get(old) {
                Some((Some(source), label)) => self.origins.push(Origin {
                    id: *id,
                    source: *source,
                    label: label.clone(),
                    package_dir: self.modules[id.0 as usize].package.as_ref().and_then(|p| p.package_dir.clone()),
                    folder,
                }),
                Some((None, _)) => {
                    if let Some(mut o) = s.origin.take() {
                        o.id = *id;
                        o.folder = None;
                        self.origins.push(o);
                    }
                }
                None => {
                    if let Some(mut o) = s.origin.take() {
                        o.id = *id;
                        self.origins.push(o);
                    }
                }
            }
            new_ids.insert(s.name.clone(), *id);
            out.push((s.name.clone(), *id));
        }
        rebind_scripts(world, &rebind, &new_ids);
        Ok(out)
    }

    /// Load the saved mods again, in load order, with their origins. Returns whether all are back
    /// and the new [`ModuleId`] for every mod that was restored.
    fn restore(
        &mut self,
        saved: Vec<Saved>,
        res: &mut Resources,
        world: &mut World,
        types: &mut TypeRegistry,
    ) -> (bool, BTreeMap<String, ModuleId>) {
        let mut ok = true;
        let mut restored_ids = BTreeMap::new();
        for Saved { idx, name, built, consent, origin } in saved {
            let id = match self.loaded_mod_idx(&name) {
                Some(i) => Ok(ModuleId(i as u32)),
                None => self.load_package_item_with_consent(built, consent.as_ref(), res, world, types),
            };
            match id {
                Ok(id) => {
                    if let Some(mut o) = origin {
                        o.id = id;
                        self.origins.push(o);
                    }
                    restored_ids.insert(name, id);
                }
                Err(e) => {
                    ok = false;
                    self.log(
                        LogLevel::Error,
                        format!("[{name}] restoring the previous version (module {idx}) failed, the mod is left unloaded: {e}"),
                    );
                }
            }
        }
        (ok, restored_ids)
    }
}

impl Scripting {
    /// Load one candidate that is not loaded yet.
    fn load_cand(
        &mut self,
        c: Cand,
        report: &mut LoadReport,
        failed_ids: &mut Vec<String>,
        res: &mut Resources,
        world: &mut World,
        types: &mut TypeRegistry,
    ) {
        let Cand { source, label, manifest, package_dir, kind, .. } = c;
        if let Some(dep) = manifest.dependencies.iter().find(|d| failed_ids.contains(&d.id)) {
            failed_ids.push(manifest.id.clone());
            report.failed.push((label, ModError::Resolve(ResolveProblem::DependencyFailed { dep: dep.id.clone() })));
            return;
        }
        let r: Result<(ModuleId, FolderKept), ModError> = match kind {
            Kind::Pkg(b) => self.load_package_item(b, res, world, types).map(|id| (id, None)),
            #[cfg(feature = "efa")]
            Kind::Folder { files, assets, hash, user_provided, package_dir } => {
                match self.build_folder(&label, &*files, &assets, Some(hash)) {
                    Ok(b) => self
                        .load_package_item(Built { user_provided, package_dir, ..b }, res, world, types)
                        .map(|id| (id, Some((files, assets)))),
                    Err(e) => Err(e),
                }
            }
        };
        match r {
            Ok((id, folder)) => {
                self.origins.push(Origin { id, source, label: label.clone(), package_dir, folder });
                report.loaded.push((label, id));
            }
            Err(e) => {
                failed_ids.push(manifest.id);
                report.failed.push((label, e));
            }
        }
    }

    /// `Engine::load_mods` (`reload == false`) and `Engine::reload_mods` (`true`): list every
    /// source in registration order, read the manifests and hash the content, classify each
    /// item by the loaded mod with the same id (unchanged: `skipped`; changed: `AlreadyLoaded`
    /// in `failed`, or with `reload` replaced; absent: new), with `reload` unload the mods
    /// whose source no longer lists them, then one `efemod::resolve` over the items and the
    /// mods that stay loaded. New mods load in resolution order; changed mods are swapped
    /// together after the new mods they do not depend on, and the new mods that depend on a
    /// changed one load after the swap. `init`s are pending; the engine runs them after.
    pub(crate) fn load_mods(&mut self, res: &mut Resources, types: &mut TypeRegistry, world: &mut World, reload: bool) -> LoadReport {
        let mut report = LoadReport::default();
        if self.sources.is_empty() {
            return report;
        }
        let mut sources = std::mem::take(&mut self.sources);
        let mut listed: Vec<BTreeSet<String>> = Vec::new();
        let mut read: Vec<Cand> = Vec::new();
        for (si, src) in sources.iter_mut().enumerate() {
            let mut labels = BTreeSet::new();
            for ModItem { label, body, user_provided } in src.list() {
                labels.insert(label.clone());
                let package_dir = src.package_dir(&label);
                match body {
                    ModBody::Package(bytes) => match self.read_built_at(&label, &bytes, package_dir.clone()) {
                        Ok(b) => read.push(Cand {
                            source: si,
                            label,
                            manifest: b.pkg.manifest.clone(),
                            hash: b.hash.clone(),
                            package_dir,
                            kind: Kind::Pkg(Built { user_provided, ..b }),
                        }),
                        Err(e) => report.failed.push((label, e)),
                    },
                    #[cfg(feature = "efa")]
                    ModBody::Folder { files, assets } => match Self::peek_folder(&*files) {
                        Ok((manifest, hash)) => {
                            let kind = Kind::Folder { files, assets, hash: hash.clone(), user_provided, package_dir: package_dir.clone() };
                            read.push(Cand { source: si, label, manifest, hash, package_dir, kind });
                        }
                        Err(e) => report.failed.push((label, e)),
                    },
                }
            }
            listed.push(labels);
        }

        // Classify against what is loaded.
        let mut fresh: Vec<Cand> = Vec::new();
        let mut changed: Vec<Cand> = Vec::new();
        for c in read {
            let Some(idx) = self.loaded_mod_idx(&c.manifest.id) else {
                fresh.push(c);
                continue;
            };
            let module = ModuleId(idx as u32);
            let same_hash = self.modules[idx].package.as_ref().is_some_and(|p| p.hash == c.hash);
            if same_hash && !self.native_selection_differs(idx, &c.manifest) {
                report.skipped.push((c.label, module));
            } else if reload {
                changed.push(c);
            } else {
                report.failed.push((c.label, ModError::AlreadyLoaded { id: c.manifest.id, module, same_contents: false }));
            }
        }

        // Mods of a source that no longer lists them.
        let mut removed: Vec<(usize, String)> = Vec::new();
        if reload {
            for o in &self.origins {
                let id = &self.modules[o.id.0 as usize].name;
                let relisted = changed.iter().chain(&fresh).any(|c| c.manifest.id == *id);
                if self.is_loaded(o.id) && !relisted && listed.get(o.source).is_some_and(|l| !l.contains(&o.label)) {
                    removed.push((o.id.0 as usize, o.label.clone()));
                }
            }
            removed.sort_unstable_by_key(|r| std::cmp::Reverse(r.0));
        }

        // One resolve over the candidates and the mods that stay as they are.
        let n_changed = changed.len();
        let all: Vec<Cand> = changed.into_iter().chain(fresh).collect();
        let leaving: BTreeSet<String> = removed.iter().map(|(i, _)| self.modules[*i].name.clone()).collect();
        let loaded = self.loaded_packages();
        let loaded_refs: Vec<(&str, &efemod::Version)> = loaded
            .iter()
            .filter(|(id, _)| !leaving.contains(id) && !all[..n_changed].iter().any(|c| c.manifest.id == *id))
            .map(|(i, v)| (i.as_str(), v))
            .collect();
        let cands: Vec<efemod::Candidate<'_>> = all
            .iter()
            .map(|c| efemod::Candidate { id: &c.manifest.id, version: &c.manifest.version, dependencies: &c.manifest.dependencies })
            .collect();
        let resolution = efemod::resolve(&cands, &loaded_refs);
        drop(cands);
        drop(loaded_refs);
        let mut slots: Vec<Option<Cand>> = all.into_iter().map(Some).collect();
        for (i, problem) in resolution.problems {
            if let Some(c) = slots[i].take() {
                report.failed.push((c.label, ModError::Resolve(problem)));
            }
        }

        for (idx, label) in removed {
            if !self.is_loaded(ModuleId(idx as u32)) {
                continue;
            }
            match self.unload_closure(idx, res, types, world) {
                Ok(ids) => {
                    for id in &ids {
                        self.log(LogLevel::Info, format!("[{id}] unloaded: its source `{label}` no longer lists it"));
                    }
                    report.unloaded.extend(ids);
                }
                Err(e) => report.failed.push((label, e)),
            }
        }

        let target_ids: BTreeSet<String> = slots[..n_changed].iter().flatten().map(|c| c.manifest.id.clone()).collect();
        let mut failed_ids: Vec<String> = Vec::new();
        let mut deferred: Vec<Cand> = Vec::new();
        let mut deferred_ids: BTreeSet<String> = BTreeSet::new();
        let mut swap_order: Vec<usize> = Vec::new();
        for &i in &resolution.order {
            if i < n_changed {
                swap_order.push(i);
                continue;
            }
            let Some(c) = slots[i].take() else { continue };
            if c.manifest.dependencies.iter().any(|d| target_ids.contains(&d.id) || deferred_ids.contains(&d.id)) {
                deferred_ids.insert(c.manifest.id.clone());
                deferred.push(c);
            } else {
                self.load_cand(c, &mut report, &mut failed_ids, res, world, types);
            }
        }

        // The changed mods, swapped together.
        let mut targets: Vec<Target<'_>> = Vec::new();
        let mut target_names: Vec<(String, String)> = Vec::new();
        for i in swap_order {
            let Some(c) = slots[i].take() else { continue };
            let Some(idx) = self.loaded_mod_idx(&c.manifest.id) else { continue };
            let Cand { source, label, manifest, kind, .. } = c;
            target_names.push((manifest.id.clone(), label.clone()));
            #[cfg_attr(not(feature = "efa"), allow(unused_variables))]
            let blabel = label.clone();
            let build: Build<'_> = Box::new(move |s: &mut Scripting| match kind {
                Kind::Pkg(b) => Ok((b, None)),
                #[cfg(feature = "efa")]
                Kind::Folder { files, assets, hash, user_provided, package_dir } => {
                    let b = Built { user_provided, package_dir, ..s.build_folder(&blabel, &*files, &assets, Some(hash))? };
                    Ok((b, Some((files, assets))))
                }
            });
            targets.push(Target {
                idx,
                label,
                deps: manifest.dependencies.iter().map(|d| d.id.clone()).collect(),
                source: Some(source),
                build,
            });
        }
        if !targets.is_empty() {
            match self.swap_mods(targets, res, types, world) {
                Ok(done) => {
                    for (name, id) in done {
                        let label = self.origins.iter().find(|o| o.id == id).map_or_else(|| name.clone(), |o| o.label.clone());
                        self.log(LogLevel::Info, format!("[{name}] reloaded from {label}"));
                        report.reloaded.push((label, id));
                    }
                }
                Err((cause, restored)) => {
                    for (id, label) in target_names {
                        self.log(LogLevel::Error, format!("[{id}] reload failed: {cause}"));
                        failed_ids.push(id.clone());
                        report.failed.push((label, ModError::ReloadFailed { id, cause: cause.clone(), restored }));
                    }
                }
            }
        }
        for c in deferred {
            self.load_cand(c, &mut report, &mut failed_ids, res, world, types);
        }

        sources.append(&mut self.sources);
        self.sources = sources;
        report
    }

    /// `Engine::reload_mod_input` after the input was read: replace the loaded mod with
    /// manifest id `manifest.id`, load it when none is loaded, or report it unchanged.
    #[allow(clippy::too_many_arguments)] // internal plumbing: the input plus the engine parts
    pub(crate) fn reload_one(
        &mut self,
        manifest: &Manifest,
        hash: &str,
        label: &str,
        build: Build<'_>,
        res: &mut Resources,
        types: &mut TypeRegistry,
        world: &mut World,
    ) -> Result<Reloaded, ModError> {
        let Some(idx) = self.loaded_mod_idx(&manifest.id) else {
            let (b, _) = build(self)?;
            return Ok(Reloaded::Loaded(self.load_package_item(b, res, world, types)?));
        };
        let same_hash = self.modules[idx].package.as_ref().is_some_and(|p| p.hash == hash);
        if same_hash && !self.native_selection_differs(idx, manifest) {
            return Ok(Reloaded::Unchanged(ModuleId(idx as u32)));
        }
        let target = Target {
            idx,
            label: label.to_string(),
            deps: manifest.dependencies.iter().map(|d| d.id.clone()).collect(),
            source: None,
            build,
        };
        match self.swap_mods(vec![target], res, types, world) {
            Ok(done) => {
                let id = done.iter().find(|(n, _)| *n == manifest.id).map(|d| d.1).expect("the target is loaded again");
                let dependents = done.into_iter().map(|d| d.0).filter(|n| *n != manifest.id).collect();
                self.log(LogLevel::Info, format!("[{}] reloaded from {label}", manifest.id));
                Ok(Reloaded::Replaced { id, dependents })
            }
            Err((cause, restored)) => {
                self.log(LogLevel::Error, format!("[{}] reload failed: {cause}", manifest.id));
                Err(ModError::ReloadFailed { id: manifest.id.clone(), cause, restored })
            }
        }
    }
}

pub(crate) type BuildFn<'a> = Build<'a>;

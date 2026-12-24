//! The game's mods: what is listed, and importing, removing and disabling them. The packages that
//! ship with the game plus the ones the player imported into user storage (`mods/<id>.efmod`);
//! `mods_source.rs` hands them to the engine (docs/STORAGE.md, "Mods").
//!
//! A mod that ships with the game always wins over a user mod of the same id: the import is
//! refused, and a stored one that a game update made a duplicate is not listed. A user mod can
//! therefore never obtain the grant a policy gives a bundled id by replacing it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

use efeengine_core::efemod::{Candidate, Manifest, Package, ReadLimits, Version, resolve};
use efeengine_core::mods::{Grant, ModPolicy, ModRequest};
use efeengine_core::prelude::{Engine, global_info, global_warn};
use efeengine_platform::{Bytes, Error, ErrorKind, Request, Result, fs::Key};

use crate::state::{Shared, mod_key};

const DISABLED: &str = "disabled.ron";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModOrigin {
    Bundled,
    User,
}

/// One mod of [`Mods::list`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModInfo {
    /// The manifest id; the file name without `.efmod` for a package that cannot be read.
    pub id: String,
    pub version: Option<String>,
    pub origin: ModOrigin,
    pub enabled: bool,
    /// Why it is not offered to the engine: unreadable, or hidden by a bundled mod.
    pub problem: Option<String>,
}

/// An accepted import.
pub struct Import {
    pub id: String,
    pub version: String,
    /// Completes when the store answered; the mod is listed and loads from then on. It is noticed
    /// at the start of a frame, so do not block on it from the game thread.
    pub stored: Request<()>,
}

#[derive(Clone)]
pub(crate) struct Listed {
    pub(crate) label: String,
    pub(crate) manifest: std::result::Result<Manifest, String>,
}

#[derive(Default)]
pub(crate) struct Catalog {
    pub(crate) bundled: Vec<Listed>,
    /// Manifests of user packages, so that a package is read once.
    user: HashMap<Key, (Bytes, std::result::Result<Manifest, String>)>,
}

impl Catalog {
    pub(crate) fn bundled_ids(&self) -> BTreeSet<&str> {
        self.bundled.iter().filter_map(|l| l.manifest.as_ref().ok()).map(|m| m.id.as_str()).collect()
    }

    pub(crate) fn manifest_of(&mut self, key: &Key, data: &Bytes) -> std::result::Result<Manifest, String> {
        if let Some((stored, manifest)) = self.user.get(key)
            && Arc::ptr_eq(stored, data)
        {
            return manifest.clone();
        }
        let manifest = read_manifest(data, &ReadLimits::default());
        self.user.insert(key.clone(), (data.clone(), manifest.clone()));
        manifest
    }
}

pub(crate) fn read_manifest(bytes: &[u8], limits: &ReadLimits) -> std::result::Result<Manifest, String> {
    Package::read(bytes, limits).map(|p| p.manifest).map_err(|e| e.to_string())
}

/// `mods/<name>.efmod` keys, with their file name.
pub(crate) fn packages(files: BTreeMap<Key, Bytes>) -> impl Iterator<Item = (Key, String, Bytes)> {
    files.into_iter().filter_map(|(key, data)| {
        let file = key.as_str().strip_prefix("mods/")?.to_string();
        (!file.contains('/') && file.ends_with(".efmod")).then_some((key, file, data))
    })
}

pub(crate) fn disabled_of(files: &BTreeMap<Key, Bytes>) -> BTreeSet<String> {
    let Some(data) = mod_key(DISABLED).ok().and_then(|k| files.get(&k)) else { return BTreeSet::new() };
    let parsed = std::str::from_utf8(data).map_err(|e| e.to_string()).and_then(|t| ron::from_str(t).map_err(|e| e.to_string()));
    parsed.unwrap_or_else(|e| {
        log::warn!("the list of disabled mods is unusable, every mod is enabled: {e}");
        BTreeSet::new()
    })
}

pub(crate) fn error(kind: ErrorKind, operation: &'static str, message: impl Into<String>) -> Error {
    Error::new(kind, operation, message.into())
}

struct Inner {
    shared: Arc<Shared>,
    limits: ReadLimits,
    catalog: Mutex<Catalog>,
}

/// Resource: the game's mods.
#[derive(Clone)]
pub struct Mods(Arc<Inner>);

impl Mods {
    pub(crate) fn new(shared: Arc<Shared>, limits: ReadLimits) -> Self {
        Mods(Arc::new(Inner { shared, limits: limits.clamped(), catalog: Mutex::default() }))
    }

    pub(crate) fn shared(&self) -> &Shared {
        &self.0.shared
    }

    /// Never waits with `Atomics.wait` (the browser main thread must not).
    pub(crate) fn catalog(&self) -> MutexGuard<'_, Catalog> {
        loop {
            match self.0.catalog.try_lock() {
                Ok(guard) => return guard,
                Err(TryLockError::Poisoned(e)) => return e.into_inner(),
                Err(TryLockError::WouldBlock) => std::hint::spin_loop(),
            }
        }
    }

    /// Bundled mods in source order, then user mods by id.
    pub fn list(&self) -> Result<Vec<ModInfo>> {
        let files = self.0.shared.mod_files()?;
        let disabled = disabled_of(&files);
        let mut catalog = self.catalog();
        let info = |manifest: &std::result::Result<Manifest, String>, fallback: &str, origin| {
            let (id, version, problem) = match manifest {
                Ok(m) => (m.id.clone(), Some(m.version.to_string()), None),
                Err(e) => (fallback.trim_end_matches(".efmod").to_string(), None, Some(e.clone())),
            };
            ModInfo { enabled: !disabled.contains(&id), id, version, origin, problem }
        };
        let mut out: Vec<ModInfo> = catalog.bundled.iter().map(|l| info(&l.manifest, &l.label, ModOrigin::Bundled)).collect();
        let bundled: BTreeSet<String> = catalog.bundled_ids().into_iter().map(str::to_string).collect();
        for (key, file, data) in packages(files) {
            let mut item = info(&catalog.manifest_of(&key, &data), &file, ModOrigin::User);
            if bundled.contains(&item.id) {
                item.problem = Some("hidden by the mod of the same id that ships with the game".into());
            }
            out.push(item);
        }
        Ok(out)
    }

    /// Whether `id` is a mod the player imported (and no bundled one hides it).
    pub fn is_user_mod(&self, id: &str) -> bool {
        let Ok(files) = self.0.shared.mod_files() else { return false };
        let mut catalog = self.catalog();
        !catalog.bundled_ids().contains(id)
            && packages(files).any(|(key, _, data)| catalog.manifest_of(&key, &data).is_ok_and(|m| m.id == id))
    }

    /// `policy`, with the guarantee that imported mods never run on the JIT, whatever it answers.
    pub fn restrict<P: ModPolicy>(&self, mut policy: P) -> impl FnMut(&ModRequest<'_>) -> std::result::Result<Grant, String> + use<P> {
        let mods = self.clone();
        move |request: &ModRequest<'_>| {
            let mut grant = policy.grant(request)?;
            grant.jit &= !mods.is_user_mod(&request.manifest.id);
            Ok(grant)
        }
    }

    /// Deletes an imported mod. A bundled one cannot be removed, only disabled.
    pub fn remove(&self, id: &str) -> Result<Request<()>> {
        const OP: &str = "storage.remove_mod";
        let files = self.0.shared.mod_files_queued()?;
        let mut disabled = disabled_of(&files);
        let found = {
            let mut catalog = self.catalog();
            let found: Vec<Key> = packages(files)
                .filter(|(key, file, data)| match catalog.manifest_of(key, data) {
                    Ok(m) => m.id == id,
                    Err(_) => file.trim_end_matches(".efmod") == id,
                })
                .map(|(key, ..)| key)
                .collect();
            if found.is_empty() && catalog.bundled_ids().contains(id) {
                return Err(error(ErrorKind::PermissionDenied, OP, format!("`{id}` ships with the game; disable it instead")));
            }
            found
        };
        let mut done = None;
        for key in found {
            done = Some(self.0.shared.submit_tracked(key, None)?);
        }
        let done = done.ok_or_else(|| error(ErrorKind::NotFound, OP, format!("no imported mod `{id}`")))?;
        if disabled.remove(id) {
            drop(self.write_disabled(&disabled)?);
        }
        Ok(done)
    }

    /// Enables or disables a bundled or imported mod; kept across restarts. Mods that depend on a
    /// disabled one fail to load.
    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<Request<()>> {
        let files = self.0.shared.mod_files_queued()?;
        let mut disabled = disabled_of(&files);
        let known = {
            let mut catalog = self.catalog();
            catalog.bundled_ids().contains(id)
                || packages(files).any(|(key, _, data)| catalog.manifest_of(&key, &data).is_ok_and(|m| m.id == id))
        };
        if !known {
            return Err(error(ErrorKind::NotFound, "storage.set_mod_enabled", format!("no mod `{id}`")));
        }
        if enabled {
            disabled.remove(id);
        } else {
            disabled.insert(id.to_string());
        }
        self.write_disabled(&disabled)
    }

    fn write_disabled(&self, disabled: &BTreeSet<String>) -> Result<Request<()>> {
        let text = ron::to_string(disabled).map_err(|e| error(ErrorKind::InvalidData, "storage.mods", e.to_string()))?;
        self.0.shared.submit_tracked(mod_key(DISABLED)?, Some(text.into_bytes().into()))
    }

    /// The new package's dependencies must be there, and it must not break a mod that loads now.
    fn check_dependencies(&self, engine: &Engine, new: &Manifest) -> std::result::Result<(), String> {
        let files = self.0.shared.mod_files_queued().map_err(|e| e.message)?;
        let disabled = disabled_of(&files);
        let mut set: Vec<Manifest> = {
            let mut catalog = self.catalog();
            let mut set: Vec<Manifest> = catalog.bundled.iter().filter_map(|l| l.manifest.clone().ok()).collect();
            let bundled: BTreeSet<String> = set.iter().map(|m| m.id.clone()).collect();
            set.extend(packages(files).filter_map(|(k, _, d)| catalog.manifest_of(&k, &d).ok()).filter(|m| !bundled.contains(&m.id)));
            set
        };
        set.retain(|m| !disabled.contains(&m.id));
        // Mods the game loaded by other means satisfy dependencies too.
        let loaded: Vec<(String, Version)> = new
            .dependencies
            .iter()
            .filter(|d| d.id != new.id && !disabled.contains(&d.id) && !set.iter().any(|m| m.id == d.id))
            .filter_map(|d| {
                let package = engine.package(engine.scripting().module_id(&d.id)?)?;
                Some((d.id.clone(), package.manifest.version.clone()))
            })
            .collect();
        let loaded: Vec<(&str, &Version)> = loaded.iter().map(|(i, v)| (i.as_str(), v)).collect();
        let problems = |set: &[Manifest]| {
            let candidates: Vec<Candidate<'_>> =
                set.iter().map(|m| Candidate { id: &m.id, version: &m.version, dependencies: &m.dependencies }).collect();
            resolve(&candidates, &loaded).problems
        };
        let broken: BTreeSet<String> = problems(&set).into_iter().map(|(i, _)| set[i].id.clone()).collect();
        // The new package takes the place of an earlier version.
        set.retain(|m| m.id != new.id);
        set.push(new.clone());
        for (i, problem) in problems(&set) {
            let id = &set[i].id;
            if *id == new.id {
                let hint = new.dependencies.iter().find(|d| disabled.contains(&d.id));
                return Err(match hint {
                    Some(d) => format!("{problem} (`{}` is disabled)", d.id),
                    None => problem.to_string(),
                });
            }
            if !broken.contains(id) {
                return Err(format!("it would break the mod `{id}`: {problem}"));
            }
        }
        Ok(())
    }
}

/// Validates `bytes` like a load would (package reader and limits, game, id clash, policy, asset
/// handlers, dependencies) and, if that passes, queues it into the player's storage. Importing an
/// id again replaces the earlier version and enables it. `name` is only used in messages.
pub fn import_mod(engine: &mut Engine, bytes: &[u8], name: &str) -> Result<Import> {
    const OP: &str = "storage.import_mod";
    let result = (|| {
        let mods = mods_of(engine)?;
        let files = mods.0.shared.mod_files_queued()?;
        let refuse = |kind, reason: String| error(kind, OP, format!("{name} was not imported: {reason}"));
        let limit = mods.0.limits.file_size;
        if bytes.len() as u64 > limit {
            return Err(refuse(ErrorKind::TooLarge, format!("{} bytes, the limit is {limit}", bytes.len())));
        }
        let manifest = read_manifest(bytes, &mods.0.limits).map_err(|e| refuse(ErrorKind::InvalidData, e))?;
        let id = manifest.id.clone();
        if mods.catalog().bundled_ids().contains(id.as_str()) {
            let reason = format!("`{id}` ships with the game, an imported mod cannot replace it");
            return Err(refuse(ErrorKind::AlreadyExists, reason));
        }
        engine.scripting_mut().check_package(bytes).map_err(|e| refuse(ErrorKind::InvalidData, e.to_string()))?;
        mods.check_dependencies(engine, &manifest).map_err(|e| refuse(ErrorKind::InvalidData, e))?;
        let key = mod_key(&format!("{id}.efmod"))?;
        let stored = mods.0.shared.submit_tracked(key, Some(bytes.into()))?;
        let mut disabled = disabled_of(&files);
        if disabled.remove(&id) {
            drop(mods.write_disabled(&disabled)?);
        }
        Ok(Import { id, version: manifest.version.to_string(), stored })
    })();
    match &result {
        Ok(i) => global_info(&format!("mods: imported {name}: {} {}", i.id, i.version)),
        Err(e) => global_warn(&format!("mods: {}", e.message)),
    }
    result
}

/// [`import_mod`] of a file the player chose (native).
#[cfg(not(target_arch = "wasm32"))]
pub fn import_mod_file(engine: &mut Engine, path: impl AsRef<std::path::Path>) -> Result<Import> {
    let path = path.as_ref();
    let limit = mods_of(engine)?.0.limits.file_size;
    let bytes = efeengine_platform::fs::native::read(path, limit)?;
    let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    import_mod(engine, &bytes, &name)
}

fn mods_of(engine: &Engine) -> Result<Mods> {
    let mods = engine.resources().get::<Mods>().map(|m| m.clone());
    mods.ok_or_else(|| error(ErrorKind::NotReady, "storage.mods", "call add_mods first"))
}

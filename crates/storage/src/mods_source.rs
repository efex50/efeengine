//! The game's mod source over the platform stores, and its registration.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use efeengine_core::efemod::ReadLimits;
use efeengine_core::mods::{ModBody, ModItem, ModSource};
use efeengine_core::prelude::{Engine, Stage};
use efeengine_platform::{Bytes, ErrorKind, Result, fs::AssetStore, fs::Key};

use crate::mods::{Listed, Mods, disabled_of, error, packages, read_manifest};

/// The bundle directory of the mods that ship with a game.
pub const BUNDLED_MODS: &str = "mods";
/// Labels of user mods in load reports are `user/<file>`.
const USER_LABEL: &str = "user/";

/// How [`add_mods_with`] sets the game's mods up.
pub struct ModsConfig {
    /// The mods that ship with the game. `None`: `mods/*.efmod` of the asset store. A native game
    /// that wants the hot reload of a directory passes a `DirSource`.
    pub bundled: Option<Box<dyn ModSource>>,
    /// Limits of an imported package; never above the engine's [`ReadLimits::HARD`].
    pub limits: ReadLimits,
    /// Queue `reload_mods` when a stored import, removal or enable change arrives.
    pub auto_reload: bool,
}

impl Default for ModsConfig {
    fn default() -> Self {
        Self { bundled: None, limits: ReadLimits::default(), auto_reload: true }
    }
}

/// The bundled mods of the asset store.
struct AssetMods {
    assets: Arc<dyn AssetStore>,
}

impl ModSource for AssetMods {
    fn list(&mut self) -> Vec<ModItem> {
        let Ok(dir) = Key::parse(BUNDLED_MODS) else { return Vec::new() };
        let entries = self.assets.list(Some(&dir)).unwrap_or_else(|e| {
            log::warn!("mods: cannot list the bundled mods: {e}");
            Vec::new()
        });
        let mut out = Vec::new();
        for entry in entries {
            let Some(file) = entry.key.as_str().strip_prefix("mods/") else { continue };
            if file.contains('/') || !file.ends_with(".efmod") {
                continue;
            }
            match self.assets.get_bytes(&entry.key) {
                Ok(bytes) => out.push(ModItem { label: file.to_string(), body: ModBody::Package(bytes.to_vec()), user_provided: false }),
                Err(e) => log::warn!("mods: skipping {}: {e}", entry.key),
            }
        }
        out
    }
}

struct Source {
    mods: Mods,
    bundled: Box<dyn ModSource>,
    /// The user packages as of the last `list` / `changed`, by label.
    seen: BTreeMap<String, Bytes>,
}

impl Source {
    fn user_packages(&self) -> Vec<(Key, String, Bytes)> {
        let files = self.mods.shared().mod_files().unwrap_or_default();
        packages(files).map(|(key, file, data)| (key, format!("{USER_LABEL}{file}"), data)).collect()
    }
}

impl ModSource for Source {
    fn list(&mut self) -> Vec<ModItem> {
        let items = self.bundled.list();
        let disabled = disabled_of(&self.mods.shared().mod_files().unwrap_or_default());
        let user = self.user_packages();
        let mut catalog = self.mods.catalog();
        catalog.bundled.clear();
        let mut out = Vec::new();
        for item in items {
            // Folder mods of a developer's directory are passed through, the engine reads them.
            #[allow(clippy::match_wildcard_for_single_variants)] // the other variant is feature-gated
            let manifest = match &item.body {
                ModBody::Package(bytes) => Some(read_manifest(bytes, &ReadLimits::default())),
                // Only there with the compiler (`efa` feature).
                #[allow(unreachable_patterns)]
                _ => None,
            };
            let off = matches!(&manifest, Some(Ok(m)) if disabled.contains(&m.id));
            if let Some(manifest) = manifest {
                catalog.bundled.push(Listed { label: item.label.clone(), manifest });
            }
            if !off {
                out.push(item);
            }
        }
        let bundled: BTreeSet<String> = catalog.bundled_ids().into_iter().map(str::to_string).collect();
        self.seen.clear();
        for (key, label, data) in user {
            self.seen.insert(label.clone(), data.clone());
            // An unreadable package is listed, so that the load report says so.
            match catalog.manifest_of(&key, &data) {
                Ok(m) if disabled.contains(&m.id) => continue,
                Ok(m) if bundled.contains(&m.id) => {
                    log::warn!("mods: {label}: `{}` ships with the game, the imported one is ignored", m.id);
                    continue;
                }
                _ => {}
            }
            out.push(ModItem { label, body: ModBody::Package(data.to_vec()), user_provided: true });
        }
        out
    }

    fn changed(&mut self) -> Vec<String> {
        let mut out = self.bundled.changed();
        for (_, label, data) in self.user_packages() {
            if !self.seen.get(&label).is_some_and(|old| Arc::ptr_eq(old, &data)) {
                out.push(label.clone());
                self.seen.insert(label, data);
            }
        }
        out
    }
}

/// [`add_mods_with`] the default [`ModsConfig`].
pub fn add_mods(engine: &mut Engine) -> Result<Mods> {
    add_mods_with(engine, ModsConfig::default())
}

/// Registers the game's mod source (after [`StoragePlugin`](crate::StoragePlugin), before
/// `load_mods`) and inserts the [`Mods`] resource. The policy and asset handlers stay the game's;
/// imported mods are listed as [`ModItem::user_provided`], so no policy can put them on the JIT.
pub fn add_mods_with(engine: &mut Engine, config: ModsConfig) -> Result<Mods> {
    let shared = engine.resources().get::<crate::Storage>().map(|s| s.0.clone());
    let shared = shared.ok_or_else(|| error(ErrorKind::NotReady, "storage.mods", "add StoragePlugin first"))?;
    let mods = Mods::new(shared.clone(), config.limits);
    let assets = shared.mounts.assets.clone();
    let bundled = config.bundled.unwrap_or_else(|| Box::new(AssetMods { assets }));
    let mut source = Source { mods: mods.clone(), bundled, seen: BTreeMap::new() };
    // Fills the catalog, so that imports and `list` know the bundled mods before `load_mods`.
    source.list();
    engine.add_mod_source(source);
    engine.insert_resource(mods.clone());
    #[cfg(target_arch = "wasm32")]
    crate::mods_web::enable(mods.clone());
    let auto_reload = config.auto_reload;
    let mut last = (shared.is_ready(), shared.mods_revision());
    engine
        .add_system(Stage::PreUpdate, move |ctx| {
            #[cfg(target_arch = "wasm32")]
            crate::mods_web::run_imports(ctx.commands);
            let now = (shared.is_ready(), shared.mods_revision());
            if now != last {
                last = now;
                if auto_reload {
                    ctx.commands.reload_mods();
                }
            }
        })
        .name("efeengine-storage-mods");
    Ok(mods)
}

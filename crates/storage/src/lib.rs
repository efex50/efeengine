//! Saved scenes, prefabs, save slots and imported mods in the player's storage, natively and in
//! the browser (docs/STORAGE.md).
//!
//! ```ignore
//! engine.add_plugin(efeengine_storage::plugin!()?)?;
//! engine.load_scene_file("scenes/level.ron")?;        // the player's copy, else the bundled one
//! efeengine_storage::save_scene(&mut engine, "scenes/level.ron")?;   // queued
//! ```

// Host access only through `efeengine_platform` (docs/PLATFORM.md, "Boundary").
#![cfg_attr(not(test), deny(clippy::disallowed_methods, clippy::disallowed_types))]
// A panic takes the game down: handle the case, or `expect` with the invariant named.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

mod files;
mod info;
mod mods;
mod mods_source;
#[cfg(target_arch = "wasm32")]
mod mods_web;
mod save;
mod saves;
mod state;
mod status;
#[cfg(target_arch = "wasm32")]
mod web;

use std::path::Path;
use std::sync::Arc;

use efeengine_core::ecs::{Scene, SceneFileSource};
use efeengine_core::prelude::{Engine, Plugin, Stage, global_warn};
use efeengine_platform::{Error, ErrorKind, Result, fs, fs::Capabilities, fs::Mounts};

#[cfg(not(target_arch = "wasm32"))]
pub use mods::import_mod_file;
pub use mods::{Import, ModInfo, ModOrigin, Mods, import_mod};
pub use mods_source::{BUNDLED_MODS, ModsConfig, add_mods, add_mods_with};
pub use save::{delete_overlay, save_prefab, save_scene, save_scene_data};
pub use saves::Saves;
pub use status::{SaveState, StorageEvent, StorageStatus, Target};
#[cfg(target_arch = "wasm32")]
#[doc(hidden)]
pub use wasm_bindgen;

use state::Shared;

/// The [`StoragePlugin`] of the calling crate, with the crate's name as the game id (the web
/// page's default too).
#[macro_export]
macro_rules! plugin {
    () => {
        $crate::StoragePlugin::new(env!("CARGO_CRATE_NAME"))
    };
}

/// Tells the web page the game id when it is not the crate name; use it once, with the same id as
/// [`StoragePlugin::new`].
#[macro_export]
macro_rules! web_game_id {
    ($id:expr) => {
        #[cfg(target_arch = "wasm32")]
        #[$crate::wasm_bindgen::prelude::wasm_bindgen(js_name = efeGameId, wasm_bindgen = $crate::wasm_bindgen)]
        pub fn __efe_game_id() -> String {
            $id.into()
        }
    };
}

/// Resource: the game's stores.
#[derive(Clone)]
pub struct Storage(pub(crate) Arc<Shared>);

impl Storage {
    pub fn capabilities(&self) -> Capabilities {
        self.0.mounts.capabilities
    }

    /// The raw stores (assets, user data, cache). Keys below `overlay/`, `saves/` and `mods/` of
    /// the user store belong to this crate.
    pub fn mounts(&self) -> &Mounts {
        &self.0.mounts
    }

    pub fn is_ready(&self) -> bool {
        self.0.is_ready()
    }

    /// Serves `scene` for `path` ahead of saved and bundled files. (Prefabs: use
    /// [`Engine::register_prefab`].)
    pub fn register_scene(&self, path: impl AsRef<Path>, scene: &Scene) -> Result<()> {
        let key = self.0.logical(path.as_ref()).ok_or_else(|| {
            Error::new(ErrorKind::InvalidPath, "storage.register", format!("{}: not a content path", path.as_ref().display()))
        })?;
        self.0.register(key, scene.to_ron().into());
        Ok(())
    }
}

/// Mounts the stores and makes `load_scene_file` and the prefab directory read the player's saved
/// copies over the bundled files. In the browser it also gives the script cache its store.
///
/// On Android the bundled files are the APK's assets. On a desktop
/// the content root is the current directory (or [`with_root`](Self::with_root)) and the
/// synchronous `Engine::save_scene` / `save_prefab` keep writing those trusted files. In the
/// browser they fail; use [`save_scene`] and [`save_prefab`].
pub struct StoragePlugin {
    shared: Arc<Shared>,
    /// The script cache's entries, when the web boot read them.
    scripts: Option<Vec<(fs::Key, efeengine_platform::Bytes)>>,
}

impl StoragePlugin {
    /// `game_id` names the player's data directory: one path segment (see [`plugin!`]).
    pub fn new(game_id: &str) -> Result<Self> {
        #[cfg(target_arch = "wasm32")]
        {
            if let Some((shared, scripts)) = web::take_loaded(game_id) {
                return Ok(Self { shared, scripts });
            }
            Ok(Self { shared: Shared::new(fs::mount(game_id, None)?, None), scripts: None })
        }
        // the bundled files are inside the APK, there is no content directory
        #[cfg(target_os = "android")]
        return Ok(Self::loaded(Shared::new(fs::mount(game_id, None)?, None)));
        #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
        Self::with_root(game_id, ".")
    }

    /// Native only: bundled files are below `root`. The saved files are loaded before this returns.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_root(game_id: &str, root: impl AsRef<Path>) -> Result<Self> {
        let root = std::path::absolute(root.as_ref()).map_err(|e| Error::io("storage.root", e))?;
        Ok(Self::loaded(Shared::new(fs::mount(game_id, Some(&root))?, Some(root))))
    }

    /// Waits (at most 10 s) until the saved files are read.
    #[cfg(not(target_arch = "wasm32"))]
    fn loaded(shared: Arc<Shared>) -> Self {
        let start = efeengine_platform::time::Instant::now();
        loop {
            shared.poll();
            if shared.is_ready() {
                return Self { shared, scripts: None };
            }
            if start.elapsed().as_secs() >= 10 {
                log::warn!("the saved files are still loading; scene loads report NotReady until then");
                return Self { shared, scripts: None };
            }
            efeengine_platform::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// For tools and tests: any stores. Loading goes on in the background.
    pub fn with_mounts(mounts: Mounts) -> Self {
        Self { shared: Shared::new(mounts, None), scripts: None }
    }
}

impl Plugin for StoragePlugin {
    fn name(&self) -> &str {
        "efeengine-storage"
    }

    fn build(&self, engine: &mut Engine) {
        let shared = self.shared.clone();
        shared.poll();
        let persistence = shared.mounts.capabilities.persistence;
        if persistence == fs::Persistence::Memory {
            global_warn("storage: nothing persistent is available, saves are lost when the game closes");
            shared.push_event(StorageEvent::MemoryOnly);
        }
        let mut status = StorageStatus::default();
        status.persistence = Some(persistence);
        status.ready = shared.is_ready();
        engine.insert_resource(status);
        if let Some(scripts) = &self.scripts {
            engine.cache().use_store(shared.mounts.cache.clone(), scripts.clone());
        }
        info::add(engine, shared.clone());
        engine.insert_resource(Storage(shared.clone()));
        engine.insert_resource(Saves(shared.clone()));
        engine.insert_resource(SceneFileSource::new(files::Files(shared.clone())));
        engine.add_event::<StorageEvent>();
        if engine.prefab_dir().is_none() {
            engine.set_prefab_dir("prefabs");
        }
        engine
            .add_system(Stage::PreUpdate, move |ctx| {
                shared.poll();
                let events = shared.take_events();
                let pending = shared.pending();
                let stale = ctx.resources.get::<StorageStatus>().is_some_and(|s| s.pending != pending);
                if events.is_empty() && !stale {
                    return;
                }
                if let Some(status) = ctx.resources.get_mut::<StorageStatus>() {
                    events.iter().for_each(|e| status.apply(e));
                    status.pending = pending;
                }
                events.into_iter().for_each(|e| ctx.send(e));
            })
            .name("efeengine-storage");
    }
}

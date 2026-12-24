//! What the engine keeps about scenes, and the types scene switches hand out.

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use crate::engine::resources::Resources;
use crate::engine::scene_format::Prefab;
use crate::engine::schedule::Stage;

/// One registered system, as [`Engine::registered_systems`](crate::engine::Engine::registered_systems) lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemInfo {
    pub name: String,
    /// The plugin that added it (`None`: added outside any plugin, a built-in).
    pub owner: Option<String>,
    pub stage: Stage,
    pub enabled: bool,
    /// Marked with `Engine::set_global_system`: scenes never toggle it.
    pub global: bool,
    /// Listed by the active scene (directly or through a `plugin:` entry).
    pub in_scene: bool,
}

/// Marks an entity spawned by a scene (the same pattern as `SpawnedBy` for mods). Engine
/// bookkeeping: not in the `TypeRegistry`, so scripts never see it and scene files never
/// contain it. Switching scenes despawns the entities of the old scene.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneOwned {
    pub(super) id: u32,
    pub(super) name: Arc<str>,
}

impl SceneOwned {
    /// The id the engine gave the scene when it was loaded (unique per load).
    pub fn scene_id(&self) -> u32 {
        self.id
    }

    /// The scene's name.
    pub fn scene_name(&self) -> &str {
        &self.name
    }
}

/// Sent when a scene finished loading (after its entities are spawned); readable next frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneLoaded {
    /// Position in the engine's scene event order, shared with [`SceneUnloaded`]: a larger
    /// `seq` was sent later (events of two types are separate queues, so this is how to tell).
    pub seq: u64,
    pub id: u32,
    pub name: String,
}

/// Sent when a scene is unloaded (its entities are gone), before the next `SceneLoaded` of a
/// switch; readable next frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneUnloaded {
    /// See [`SceneLoaded::seq`].
    pub seq: u64,
    pub id: u32,
    pub name: String,
}

/// The scene that is active and the systems it switched on.
#[derive(Debug, Clone)]
pub(crate) struct ActiveScene {
    pub(super) id: u32,
    pub(super) name: Arc<str>,
    /// The entries of the scene's `systems` list as written (`plugin:` entries not expanded).
    pub(super) listed: Vec<String>,
    /// The scene's `requires`.
    pub(super) requires: Vec<String>,
    /// `listed` expanded to system names.
    pub(super) systems: BTreeSet<String>,
}

/// A resource the game opted in to snapshots (E0.4). Resources have no byte layout, so they
/// cannot go through the type registry like components. Instead the game registers a resource
/// type `T: Clone` with [`Engine::register_snapshot_resource`](crate::engine::Engine::register_snapshot_resource); a snapshot then keeps a clone
/// of the value in memory (never in scene files) and `restore` puts the clone back, replacing
/// the current value. The cost of a snapshot is therefore visible and opt-in per resource.
/// Resources not registered are untouched by restore and listed by [`Engine::snapshot_gaps`].
pub(crate) struct SnapResource {
    pub(super) id: TypeId,
    pub(super) name: &'static str,
    pub(super) capture: fn(&Resources) -> Option<ResourceCopy>,
    pub(super) put_back: fn(&mut Resources, &ResourceCopy),
}

impl fmt::Debug for SnapResource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name)
    }
}

/// One cloned resource value inside a [`Snapshot`].
#[derive(Clone)]
pub struct ResourceCopy {
    pub(super) id: TypeId,
    pub(super) value: Arc<dyn Any + Send + Sync>,
}

impl fmt::Debug for ResourceCopy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ResourceCopy")
    }
}

#[derive(Debug, Default)]
pub(crate) struct SceneState {
    pub(in crate::engine) snap_resources: Vec<SnapResource>,
    pub(in crate::engine) active: Option<ActiveScene>,
    pub(in crate::engine) next_id: u32,
    pub(in crate::engine) global: BTreeSet<String>,
    pub(in crate::engine) event_seq: u64,
    /// Where prefab files live (`Engine::set_prefab_dir`).
    pub(in crate::engine) prefab_dir: Option<std::path::PathBuf>,
    /// Prefabs registered in memory (`Engine::register_prefab`); they win over files.
    pub(in crate::engine) prefabs: BTreeMap<String, Arc<Prefab>>,
}

impl SceneState {
    pub(super) fn next_seq(&mut self) -> u64 {
        self.event_seq += 1;
        self.event_seq
    }
}

pub(super) const ALL_STAGES: [Stage; 7] =
    [Stage::Startup, Stage::PreUpdate, Stage::FixedUpdate, Stage::Update, Stage::PostUpdate, Stage::RenderExtract, Stage::Shutdown];

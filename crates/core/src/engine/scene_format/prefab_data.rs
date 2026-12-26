//! The prefab file and the link a placed entity keeps to it.

use std::sync::Arc;

use hecs::Entity;
use serde::{Deserialize, Serialize};

use super::{SceneEntity, SceneError, SceneValue};

/// The prefab file format this engine reads and writes.
pub const PREFAB_FORMAT: u32 = 1;

/// The default directory of prefab files (relative to the current directory).
pub const PREFABS_DIR: &str = "prefabs";

/// A prefab in memory. `entities[0]` is the root.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prefab {
    /// File format version (required); this engine reads [`PREFAB_FORMAT`].
    pub format: u32,
    /// The name scenes use (`prefab: "Crate"`): the file's stem.
    pub name: String,
    pub entities: Vec<SceneEntity>,
}

impl Prefab {
    /// Parse RON text (nothing is checked against the registry here, see [`Engine::register_prefab`](crate::engine::Engine::register_prefab)).
    pub fn from_ron(text: &str) -> Result<Prefab, SceneError> {
        ron::from_str(text).map_err(|e| SceneError::Parse { scene: "<prefab>".into(), msg: e.to_string() })
    }

    /// The RON text of the prefab (stable: the same prefab gives the same text).
    pub fn to_ron(&self) -> String {
        let cfg = ron::ser::PrettyConfig::new().struct_names(true);
        ron::ser::to_string_pretty(self, cfg).expect("a prefab always serialises") + "\n"
    }

    /// The local id of the root entity.
    pub fn root_id(&self) -> Option<u64> {
        self.entities.first().and_then(|e| e.id)
    }

    /// The entity with local id `local`.
    pub fn entity(&self, local: u64) -> Option<&SceneEntity> {
        self.entities.iter().find(|e| e.id == Some(local))
    }
}

/// A prefab name that can be a file name: ASCII letters, digits, `_` and `-`.
pub fn valid_prefab_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Marks an entity placed from a prefab: the prefab as it was read when the entity was placed (the
/// reference its overrides are measured against) and the entity's local id in it. Engine
/// bookkeeping: not in the type registry, never written to scene files as such (a scene writes a
/// `prefab:` entry instead).
#[derive(Clone, Debug)]
pub struct PrefabInstance {
    pub(in crate::engine) base: Arc<Prefab>,
    pub(in crate::engine) local: u64,
}

impl PartialEq for PrefabInstance {
    fn eq(&self, o: &Self) -> bool {
        self.local == o.local && (Arc::ptr_eq(&self.base, &o.base) || self.base == o.base)
    }
}

impl PrefabInstance {
    /// The prefab's name.
    pub fn prefab(&self) -> &str {
        &self.base.name
    }
    /// The entity's local id in the prefab.
    pub fn local(&self) -> u64 {
        self.local
    }
    /// The prefab as it was when this entity was placed or last refreshed.
    pub fn base(&self) -> &Prefab {
        &self.base
    }
    /// The entity is the prefab's root.
    pub fn is_root(&self) -> bool {
        self.base.root_id() == Some(self.local)
    }
}

/// What [`Engine::apply_prefab_to_world`](crate::engine::Engine::apply_prefab_to_world) changed, so a tool can undo it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PrefabApplyReport {
    /// Entities whose [`PrefabInstance`] was replaced, with the one they had (`None`: none).
    pub tags: Vec<(Entity, Option<PrefabInstance>)>,
    /// Fields of other instances that followed the prefab: entity, component, field, the old value.
    pub values: Vec<(Entity, String, String, SceneValue)>,
    /// Instances of the prefab whose structure (entities or parents) differs from the new
    /// version: left as they are until the scene is loaded again.
    pub stale: usize,
}

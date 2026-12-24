//! World to scene file.

use std::collections::BTreeMap;
use std::path::Path;

use efevm::Prim;
use hecs::Entity;

use super::SceneOwned;
use crate::engine::Engine;
use crate::engine::scene_format::{SCENE_FORMAT, Scene, SceneEntity, SceneError, encode_component, renumber_entities};

impl Engine {
    /// Entities a scene or snapshot covers: those owned by a scene when `owned_only`, else also
    /// every entity with at least one registered, writable component.
    pub(crate) fn captured_entities(&self, owned_only: bool) -> Vec<Entity> {
        let world = self.world();
        let types = self.types();
        world
            .iter()
            .map(|r| r.entity())
            .filter(|&e| {
                world.get::<&crate::engine::components::EditorOnly>(e).is_err()
                    && (world.get::<&SceneOwned>(e).is_ok()
                        || (!owned_only && types.entries().iter().any(|t| t.is_component() && !t.readonly() && t.has(world, e))))
            })
            .collect()
    }

    pub(in crate::engine) fn capture_entity(&self, e: Entity) -> SceneEntity {
        let world = self.world();
        let name = world.get::<&crate::engine::components::Name>(e).ok().map(|n| n.0.clone()).filter(|n| !n.is_empty());
        let mut ent = SceneEntity { name, ..Default::default() };
        for entry in self.types().entries() {
            if !entry.is_component() || entry.readonly() || !entry.has(world, e) {
                continue;
            }
            let mut buf = vec![0u8; entry.size() as usize];
            if entry.read(world, e, &mut buf).is_ok() {
                ent.components.insert(entry.name().to_string(), encode_component(entry, &buf));
            }
        }
        ent
    }

    /// Capture the scene-owned entities (those with [`SceneOwned`], that is, what
    /// [`load_scene`](Self::load_scene) spawned) as a scene named `name` (no requires, no
    /// systems; set those on the result). Entities spawned by other means are not part of the
    /// scene. Use [`snapshot`](Self::snapshot) to capture the whole world.
    ///
    /// Read-only components (derived data such as `GlobalTransform`) and Rust components
    /// without a registered layout are not written, and an owned entity left with no written
    /// component is skipped. Entities are sorted by their written content, components and
    /// fields by name, so the same world always gives the same file, whatever the entity ids
    /// are. The file carries no entity ids, so Entity-typed fields are written as the raw bits
    /// they have now and are not remapped on load; snapshots keep references intact.
    pub fn capture_scene(&self, name: &str) -> Scene {
        let mut ents: Vec<(String, SceneEntity)> = Vec::new();
        let items: Vec<(Entity, SceneEntity)> = self.captured_entities(true).into_iter().map(|e| (e, self.capture_entity(e))).collect();
        for (_, ent) in self.collapse_prefab_instances(items) {
            if !ent.components.is_empty() || ent.prefab.is_some() {
                let key = ron::to_string(&ent).unwrap_or_default();
                ents.push((key, ent));
            }
        }
        ents.sort_by(|a, b| a.0.cmp(&b.0));
        Scene {
            format: SCENE_FORMAT,
            name: name.to_string(),
            requires: Vec::new(),
            systems: Vec::new(),
            entities: ents.into_iter().map(|(_, e)| e).collect(),
        }
    }

    /// Capture every entity an editor sees (what [`snapshot`](Self::snapshot) covers: scene-owned
    /// or holding a registered, writable component), owned by the active scene or not, as a
    /// scene named `name`. Unlike [`capture_scene`](Self::capture_scene) the entities carry ids
    /// (their entity bits), so `Parent` and other entity fields are remapped when the file is
    /// loaded (ids are 1, 2, ... in file order), and the order is by `EditorId` (entities without one last, then by entity bits),
    /// not by content. Loading the result with [`load_scene`](Self::load_scene) gives the
    /// same world, owned by the new scene.
    pub fn capture_world_scene(&self, name: &str) -> Scene {
        let mut list: Vec<(u64, u64, Entity)> = self
            .captured_entities(false)
            .into_iter()
            .map(|e| {
                let id = self.world().get::<&crate::engine::components::EditorId>(e).map_or(u64::MAX, |i| i.id);
                (id, crate::engine::types::entity_to_bits(e), e)
            })
            .collect();
        list.sort_by_key(|(id, bits, _)| (*id, *bits));
        let mut items = Vec::with_capacity(list.len());
        for (_, bits, e) in list {
            let mut ent = self.capture_entity(e);
            if !ent.components.is_empty() {
                ent.id = Some(bits);
                items.push((e, ent));
            }
        }
        // Complete prefab instances become one `prefab:` entry each (members and overrides).
        let mut entities: Vec<SceneEntity> = self.collapse_prefab_instances(items).into_iter().map(|(_, e)| e).collect();
        // Ids 1, 2, ... in file order instead of raw entity bits; entity fields follow.
        let map: BTreeMap<u64, u64> = entities.iter().enumerate().filter_map(|(i, e)| e.id.map(|b| (b, i as u64 + 1))).collect();
        for ent in &mut entities {
            ent.id = ent.id.and_then(|b| map.get(&b).copied());
            for (key, fields) in &mut ent.overrides {
                let cname = key.split_once(':').filter(|_| key.starts_with('#')).map_or(key.as_str(), |(_, c)| c);
                let Some(entry) = self.types().by_name(cname) else { continue };
                for f in entry.desc().fields.iter().filter(|f| f.ty == Prim::Entity) {
                    if let Some(v) = fields.get_mut(&f.name) {
                        renumber_entities(v, &map);
                    }
                }
            }
            for (cname, fields) in &mut ent.components {
                let Some(entry) = self.types().by_name(cname) else { continue };
                for f in entry.desc().fields.iter().filter(|f| f.ty == Prim::Entity) {
                    if let Some(v) = fields.get_mut(&f.name) {
                        renumber_entities(v, &map);
                    }
                }
            }
        }
        let (requires, systems) = self.scene_state.active.as_ref().map(|a| (a.requires.clone(), a.listed.clone())).unwrap_or_default();
        Scene { format: SCENE_FORMAT, name: name.to_string(), requires, systems, entities }
    }

    /// [`capture_world_scene`](Self::capture_world_scene) written to a file, named after the
    /// file stem.
    pub fn save_world_scene(&self, path: impl AsRef<Path>) -> Result<(), SceneError> {
        let path = path.as_ref();
        let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("scene");
        let text = self.capture_world_scene(name).to_ron();
        self.scene_files().write(path, text.as_bytes()).map_err(|e| SceneError::Io { path: path.display().to_string(), msg: e.to_string() })
    }

    /// Write the current scene's [`SceneOwned`] entities as a scene file (see
    /// [`capture_scene`](Self::capture_scene)); the scene is named after the file stem.
    pub fn save_scene(&self, path: impl AsRef<Path>) -> Result<(), SceneError> {
        let path = path.as_ref();
        let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("scene");
        let text = self.capture_scene(name).to_ron();
        self.scene_files().write(path, text.as_bytes()).map_err(|e| SceneError::Io { path: path.display().to_string(), msg: e.to_string() })
    }
}

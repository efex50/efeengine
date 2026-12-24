//! In-memory copies of the world's scene state.

use std::any::TypeId;
use std::sync::Arc;

use hecs::Entity;

use super::state::{ALL_STAGES, ActiveScene, SnapResource};
use super::{ResourceCopy, SceneOwned};
use crate::engine::Engine;
use crate::engine::scene_format::{PrefabInstance, SCENE_FORMAT, Scene, SceneError};
use crate::engine::schedule::Stage;

/// An in-memory copy of the world's scene state (docs/SCENES.md, phase S3): the same data as a
/// scene file, plus ownership, the system enabled flags, the world's tick and the current-scene
/// bookkeeping. Made by [`Engine::snapshot`], applied by [`Engine::restore`].
///
/// Identity: every captured entity carries its raw entity bits as `scene.entities[i].id`. On
/// restore all entities are respawned first, which gives a map old bits to new entity, and every
/// Entity-typed field that holds an old id is rewritten to the new entity. Two entities that
/// referred to each other still do. Entity values that are not ids of the snapshot (a reference
/// to a despawned entity, or to a live entity the snapshot does not cover) are left as they are.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// The captured entities (with ids) and the names of the systems the current scene listed.
    pub scene: Scene,
    /// Per entity of `scene`: the `(scene id, scene name)` of its `SceneOwned`, if it has one.
    pub owners: Vec<Option<(u32, String)>>,
    /// `(stage, name, enabled)` of every system, disabled ones included.
    pub systems: Vec<(Stage, String, bool)>,
    /// The world's change tick when the snapshot was taken (informational: change ticks only
    /// move forward, so restore does not rewind them).
    pub tick: u32,
    /// Clones of the resources registered with [`Engine::register_snapshot_resource`] that were
    /// present at snapshot time. In memory only.
    pub resources: Vec<ResourceCopy>,
    /// Type names of resources that were present but not registered: restore leaves them as
    /// they are, so they are not part of the play-mode fidelity (docs/EDITOR.md).
    pub gaps: Vec<String>,
    /// Per entity of `scene`: its prefab link, if it had one (in memory only).
    pub(super) tags: Vec<Option<PrefabInstance>>,
    pub(super) active: Option<ActiveScene>,
    pub(super) next_id: u32,
}

impl Engine {
    /// Opt resource `T` in to snapshots: `snapshot()` clones it, `restore()` puts the clone
    /// back (replacing the current value, or inserting it if it was removed). Registering twice
    /// is a no-op. A resource that is absent at snapshot time is not recorded, and restore then
    /// leaves the current one alone.
    pub fn register_snapshot_resource<T: Clone + Send + Sync + 'static>(&mut self) -> &mut Self {
        let id = TypeId::of::<T>();
        if self.scene_state.snap_resources.iter().any(|r| r.id == id) {
            return self;
        }
        self.scene_state.snap_resources.push(SnapResource {
            id,
            name: std::any::type_name::<T>(),
            capture: |res| res.get::<T>().map(|v| ResourceCopy { id: TypeId::of::<T>(), value: Arc::new((*v).clone()) }),
            put_back: |res, copy| {
                if let Some(v) = copy.value.downcast_ref::<T>() {
                    res.insert(v.clone());
                }
            },
        });
        self
    }

    /// Type names of the resources present now that are not registered for snapshots: what
    /// `restore` will not rewind. Includes the engine's own resources. Sorted.
    pub fn snapshot_gaps(&self) -> Vec<String> {
        let mut gaps: Vec<String> = self
            .state
            .resources
            .type_names()
            .filter(|(id, _)| !self.scene_state.snap_resources.iter().any(|r| r.id == *id))
            .map(|(_, n)| n.to_string())
            .collect();
        gaps.sort();
        gaps
    }

    /// The entity whose [`EditorId`](crate::engine::components::EditorId) is `id`, if any. O(n) over
    /// the entities that have the component (editors call it on selection changes, not per
    /// frame). If a world holds duplicates (scene loading rejects them) the first found wins.
    pub fn entity_by_editor_id(&self, id: u64) -> Option<Entity> {
        self.world().query::<(Entity, &crate::engine::components::EditorId)>().iter().find(|(_, e)| e.id == id).map(|(e, _)| e)
    }

    /// Capture the scene state of the world in memory (see [`Snapshot`]): every entity with a
    /// registered, writable component or a [`SceneOwned`] tag, the enabled flag of every system,
    /// the world's tick and which scene is current.
    ///
    /// Resources are captured only when registered with
    /// [`register_snapshot_resource`](Self::register_snapshot_resource).
    ///
    /// Not captured: other resources, read-only components, Rust components without a registered
    /// layout, the global-system set and event queues.
    pub fn snapshot(&self) -> Snapshot {
        let mut list: Vec<(u64, Entity)> =
            self.captured_entities(false).into_iter().map(|e| (crate::engine::types::entity_to_bits(e), e)).collect();
        list.sort_by_key(|(bits, _)| *bits);
        let mut entities = Vec::with_capacity(list.len());
        let mut owners = Vec::with_capacity(list.len());
        let mut tags = Vec::with_capacity(list.len());
        for (bits, e) in list {
            let mut ent = self.capture_entity(e);
            ent.id = Some(bits);
            entities.push(ent);
            owners.push(self.world().get::<&SceneOwned>(e).ok().map(|o| (o.id, o.name.to_string())));
            tags.push(self.world().get::<&PrefabInstance>(e).ok().map(|t| (*t).clone()));
        }
        let active = self.scene_state.active.clone();
        let mut systems = Vec::new();
        for st in ALL_STAGES {
            for (n, en) in self.system_states(st) {
                systems.push((st, n.to_string(), en));
            }
        }
        Snapshot {
            scene: Scene {
                format: SCENE_FORMAT,
                name: active.as_ref().map(|a| a.name.to_string()).unwrap_or_else(|| "<snapshot>".into()),
                requires: active.as_ref().map(|a| a.requires.clone()).unwrap_or_default(),
                systems: active.as_ref().map(|a| a.systems.iter().cloned().collect()).unwrap_or_default(),
                entities,
            },
            owners,
            systems,
            tick: self.change_tick().get(),
            resources: self.scene_state.snap_resources.iter().filter_map(|r| (r.capture)(&self.state.resources)).collect(),
            gaps: self.snapshot_gaps(),
            tags,
            active,
            next_id: self.scene_state.next_id,
        }
    }

    /// Put the world back as `snap` was: every entity [`snapshot`](Self::snapshot) would
    /// capture now is despawned, the snapshot's entities are respawned (references between
    /// them remapped, see [`Snapshot`]) with their ownership, the system enabled flags and the
    /// current scene are reinstated. Entities are new (new ids), their order is the snapshot's.
    /// No events are sent. Rust-side handles to captured entities are stale afterwards.
    ///
    /// The snapshot is validated completely first (format, systems, components, fields, ids,
    /// recorded systems still exist); on error the world is untouched. Systems added since
    /// the snapshot keep their flag.
    pub fn restore(&mut self, snap: &Snapshot) -> Result<(), SceneError> {
        let (decoded, _) = self.decode_scene_full(&snap.scene)?;
        if snap.owners.len() != snap.scene.entities.len() {
            return Err(SceneError::Snapshot(format!("{} owner entries for {} entities", snap.owners.len(), snap.scene.entities.len())));
        }
        for (st, n, _) in &snap.systems {
            if !self.system_names(*st).contains(&n.as_str()) {
                return Err(SceneError::System { scene: snap.scene.name.clone(), name: n.clone() });
            }
        }
        let owners: Vec<Option<SceneOwned>> =
            snap.owners.iter().map(|o| o.as_ref().map(|(id, name)| SceneOwned { id: *id, name: Arc::from(name.as_str()) })).collect();

        // From here on nothing can fail but an insert that validation already covered.
        for e in self.captured_entities(false) {
            let _ = self.state.world.despawn(e);
        }
        self.spawn_decoded(&snap.scene, &decoded, &owners, &snap.tags)?;
        for (st, n, en) in &snap.systems {
            self.schedule.set_enabled_in(*st, n, *en);
        }
        let tick = self.state.world.increment_change_tick();
        self.state.resources.set_tick(tick);
        for copy in &snap.resources {
            if let Some(r) = self.scene_state.snap_resources.iter().find(|r| r.id == copy.id) {
                (r.put_back)(&mut self.state.resources, copy);
            }
        }
        self.scene_state.active = snap.active.clone();
        self.scene_state.next_id = self.scene_state.next_id.max(snap.next_id);
        Ok(())
    }
}

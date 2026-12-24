//! Scene file to world: validation, switching and the scene's system list.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use hecs::Entity;

use super::state::{ALL_STAGES, ActiveScene};
use super::{SceneLoaded, SceneOwned, SceneUnloaded, SystemInfo};
use crate::engine::Engine;
use crate::engine::scene_format::{PrefabInstance, SCENE_FORMAT, Scene, SceneError, decode_component, int_of, remap_entities};

/// One entity ready to spawn: `(type id, component bytes)` pairs.
pub(in crate::engine) type DecodedEntity = Vec<(u32, Vec<u8>)>;

impl Engine {
    /// Parse, validate and spawn a scene from RON text; returns the spawned entities in file
    /// order. Nothing is spawned unless the whole scene is valid. The scene's `systems` are
    /// checked but not toggled (switching is phase S2).
    pub fn load_scene_str(&mut self, text: &str) -> Result<Vec<Entity>, SceneError> {
        let scene = Scene::from_ron(text)?;
        self.load_scene(&scene)
    }

    /// [`load_scene_str`](Self::load_scene_str) for a file.
    pub fn load_scene_file(&mut self, path: impl AsRef<Path>) -> Result<Vec<Entity>, SceneError> {
        let path = path.as_ref();
        let text =
            self.scene_files().read_to_string(path).map_err(|e| SceneError::Io { path: path.display().to_string(), msg: e.to_string() })?;
        self.load_scene_str(&text)
    }

    /// Check `scene` against the engine without changing anything: format, `requires`,
    /// `systems` and every component and field.
    pub fn validate_scene(&self, scene: &Scene) -> Result<(), SceneError> {
        let expanded = self.expand_prefabs(scene)?;
        match &expanded {
            Some(x) => self.decode_scene(&x.scene).map(|_| ()).map_err(|e| e.remap_entity(&x.origin)),
            None => self.decode_scene(scene).map(|_| ()),
        }
    }

    /// Mark `name` as a global system: scene switches never enable or disable it, even when a
    /// scene lists it. (Stands in for the `global` list of `project.toml`, roadmap 7.1.)
    /// Errors if no system has that name.
    pub fn set_global_system(&mut self, name: &str) -> Result<(), crate::engine::schedule::ScheduleError> {
        if self.is_system_enabled(name).is_none() {
            return Err(crate::engine::schedule::ScheduleError::UnknownSystem(name.to_string()));
        }
        self.scene_state.global.insert(name.to_string());
        Ok(())
    }

    /// Whether `name` was marked with [`set_global_system`](Self::set_global_system).
    pub fn is_global_system(&self, name: &str) -> bool {
        self.scene_state.global.contains(name)
    }

    /// The type registry and the world (mutable) together, for byte-level edits that cannot
    /// borrow both through `types()` and `world_mut()`.
    pub fn types_and_world_mut(&mut self) -> (&crate::engine::types::TypeRegistry, &mut hecs::World) {
        (&self.state.types, &mut self.state.world)
    }

    /// Spawn an empty entity tagged [`SceneOwned`] by the active scene (so
    /// [`capture_scene`](Self::capture_scene) and [`save_scene`](Self::save_scene) include it
    /// and a scene switch despawns it). Without an active scene the tag has scene id 0 and an
    /// empty name. Used by the editor link; add components with the registry afterwards.
    pub fn spawn_scene_owned(&mut self) -> Entity {
        let owned = match &self.scene_state.active {
            Some(a) => SceneOwned { id: a.id, name: a.name.clone() },
            None => SceneOwned { id: 0, name: Arc::from("") },
        };
        self.state.world.spawn((owned,))
    }

    /// The [`SceneOwned`] tag of the active scene (`None` without one).
    pub(in crate::engine) fn active_owner(&self) -> Option<SceneOwned> {
        self.scene_state.active.as_ref().map(|a| SceneOwned { id: a.id, name: a.name.clone() })
    }

    /// `true` if `e` is alive and tagged [`SceneOwned`].
    pub fn is_scene_owned(&self, e: Entity) -> bool {
        self.state.world.get::<&SceneOwned>(e).is_ok()
    }

    /// Name of the active scene, if one is loaded.
    pub fn current_scene(&self) -> Option<&str> {
        self.scene_state.active.as_ref().map(|a| &*a.name)
    }

    /// The system names the active scene lists (`plugin:` entries expanded), sorted; empty
    /// without an active scene.
    pub fn scene_systems(&self) -> Vec<String> {
        self.scene_state.active.as_ref().map(|a| a.systems.iter().cloned().collect()).unwrap_or_default()
    }

    /// Switch to `scene` (docs/SCENES.md, "Switching rules"):
    ///
    /// 1. the scene is validated completely and its entities are spawned (tagged
    ///    [`SceneOwned`]); on any error everything spawned is removed again and the current
    ///    scene, its entities and its systems are untouched;
    /// 2. the entities of the current scene are despawned;
    /// 3. the systems the current scene listed and the new one does not are disabled, then
    ///    the new scene's systems are enabled (global systems are never touched);
    /// 4. [`SceneUnloaded`] (if there was a scene) and [`SceneLoaded`] are sent.
    ///
    /// The new entities are spawned before the old ones are despawned only so that a failure
    /// can still roll back; nothing can observe the difference. Call it from outside the
    /// frame loop (before it starts, or between frames). From a system, queue
    /// [`Commands::load_scene`](crate::engine::commands::Commands::load_scene) instead: it runs this
    /// at the end of the stage. Returns the spawned entities in file order.
    pub fn load_scene(&mut self, scene: &Scene) -> Result<Vec<Entity>, SceneError> {
        let expanded = self.expand_prefabs(scene)?;
        let (plain, tags, origin): (&Scene, &[Option<PrefabInstance>], &[usize]) = match &expanded {
            Some(x) => (&x.scene, &x.tags, &x.origin),
            None => (scene, &[], &[]),
        };
        let (decoded, systems) = self.decode_scene_full(plain).map_err(|e| e.remap_entity(origin))?;
        let id = self.scene_state.next_id + 1;
        let name: Arc<str> = Arc::from(scene.name.as_str());
        let owned = SceneOwned { id, name: name.clone() };
        let owners = vec![Some(owned); decoded.len()];
        let spawned = self.spawn_decoded(plain, &decoded, &owners, tags).map_err(|e| e.remap_entity(origin))?;
        self.scene_state.next_id = id;
        // The point of no return: the new scene is fully built.
        let old = self.scene_state.active.take();
        if let Some(old) = &old {
            self.despawn_owned(old.id);
            for n in old.systems.difference(&systems) {
                if !self.scene_state.global.contains(n) {
                    self.schedule.set_enabled(n, false);
                }
            }
            let seq = self.scene_state.next_seq();
            self.events.get_mut::<SceneUnloaded>().send(SceneUnloaded { seq, id: old.id, name: old.name.to_string() });
        }
        for n in &systems {
            if !self.scene_state.global.contains(n) {
                self.schedule.set_enabled(n, true);
            }
        }
        self.scene_state.active = Some(ActiveScene { id, name, listed: scene.systems.clone(), requires: scene.requires.clone(), systems });
        let seq = self.scene_state.next_seq();
        self.events.get_mut::<SceneLoaded>().send(SceneLoaded { seq, id, name: scene.name.clone() });
        Ok(spawned)
    }

    /// Unload the active scene: despawn its entities, disable the systems it listed (except
    /// global ones) and send [`SceneUnloaded`]. Does nothing without an active scene.
    pub fn unload_scene(&mut self) {
        let Some(old) = self.scene_state.active.take() else { return };
        self.despawn_owned(old.id);
        for n in &old.systems {
            if !self.scene_state.global.contains(n) {
                self.schedule.set_enabled(n, false);
            }
        }
        let seq = self.scene_state.next_seq();
        self.events.get_mut::<SceneUnloaded>().send(SceneUnloaded { seq, id: old.id, name: old.name.to_string() });
    }

    fn despawn_owned(&mut self, id: u32) {
        let victims: Vec<Entity> =
            self.state.world.query::<(Entity, &SceneOwned)>().iter().filter(|(_, o)| o.id == id).map(|(e, _)| e).collect();
        for e in victims {
            let _ = self.state.world.despawn(e);
        }
    }

    /// Spawn the decoded entities, tagged with their `owners` entry; on failure despawn them
    /// all. Entities are spawned first, then their components are inserted, so an Entity-typed
    /// field holding the `id` of a scene entity can be remapped to the entity it became (the
    /// stable-id scheme of snapshots, docs/SCENES.md S3.2). Values that are no scene id are left
    /// as they are (they may name an entity outside the scene).
    pub(in crate::engine) fn spawn_decoded(
        &mut self,
        scene: &Scene,
        decoded: &[DecodedEntity],
        owners: &[Option<SceneOwned>],
        tags: &[Option<PrefabInstance>],
    ) -> Result<Vec<Entity>, SceneError> {
        let mut spawned = Vec::with_capacity(decoded.len());
        let mut map: BTreeMap<u64, u64> = BTreeMap::new();
        for (i, owner) in owners.iter().enumerate() {
            let e = match owner {
                Some(o) => self.state.world.spawn((o.clone(),)),
                None => self.state.world.spawn(()),
            };
            spawned.push(e);
            if let Some(id) = scene.entities[i].id {
                map.insert(id, crate::engine::types::entity_to_bits(e));
            }
            if let Some(n) = &scene.entities[i].name {
                let _ = self.state.world.insert_one(e, crate::engine::components::Name::new(n.clone()));
            }
            if let Some(Some(t)) = tags.get(i) {
                let _ = self.state.world.insert_one(e, t.clone());
            }
        }
        for (i, comps) in decoded.iter().enumerate() {
            let e = spawned[i];
            for (id, bytes) in comps {
                let entry = self.state.types.get(*id).expect("validated");
                let mut bytes = bytes.clone();
                if !map.is_empty() {
                    remap_entities(entry, &mut bytes, &map);
                }
                if let Err(err) = entry.insert(&mut self.state.world, e, &bytes) {
                    let component = entry.name().to_string();
                    for e in spawned {
                        let _ = self.state.world.despawn(e);
                    }
                    return Err(SceneError::Insert { scene: scene.name.clone(), entity: i, component, msg: err.to_string() });
                }
            }
        }
        Ok(spawned)
    }

    /// The system names of `entries` (`plugin:<name>` expanded); an unknown system or plugin is
    /// an error naming `scene`.
    fn expand_systems(&self, scene: &str, entries: &[String]) -> Result<BTreeSet<String>, SceneError> {
        let mut systems = BTreeSet::new();
        for s in entries {
            match s.strip_prefix("plugin:") {
                Some(p) if self.has_plugin(p) => {
                    for st in ALL_STAGES {
                        for (n, o) in self.system_names(st).into_iter().zip(self.system_owners(st)) {
                            if o == Some(p) {
                                systems.insert(n.to_string());
                            }
                        }
                    }
                }
                Some(_) => return Err(SceneError::System { scene: scene.to_string(), name: s.clone() }),
                None if ALL_STAGES.iter().any(|st| self.system_names(*st).contains(&s.as_str())) => {
                    systems.insert(s.clone());
                }
                None => return Err(SceneError::System { scene: scene.to_string(), name: s.clone() }),
            }
        }
        Ok(systems)
    }

    /// Every registered system once (the first stage it is in), in stage order: name, owning plugin,
    /// whether it is enabled, global ([`set_global_system`](Self::set_global_system)) and listed by
    /// the active scene. For tools that edit a scene's system list.
    pub fn registered_systems(&self) -> Vec<SystemInfo> {
        let listed = self.scene_state.active.as_ref().map(|a| &a.systems);
        let mut out: Vec<SystemInfo> = Vec::new();
        for st in ALL_STAGES {
            let owners = self.system_owners(st);
            for ((name, enabled), owner) in self.system_states(st).into_iter().zip(owners) {
                if out.iter().any(|s| s.name == name) {
                    continue;
                }
                out.push(SystemInfo {
                    name: name.to_string(),
                    owner: owner.map(str::to_string),
                    stage: st,
                    enabled,
                    global: self.scene_state.global.contains(name),
                    in_scene: listed.is_some_and(|l| l.contains(name)),
                });
            }
        }
        out
    }

    /// The active scene's `systems` list as written (`plugin:<name>` entries not expanded), in
    /// file order; empty without a scene.
    pub fn scene_system_entries(&self) -> Vec<String> {
        self.scene_state.active.as_ref().map(|a| a.listed.clone()).unwrap_or_default()
    }

    /// The list [`scene_system_entries`](Self::scene_system_entries) would become with system
    /// `name` listed (`on`) or not. Listing adds the name; unlisting removes it, and a name that
    /// is only covered by a `plugin:<p>` entry replaces that entry by the plugin's other systems.
    pub fn scene_entries_with(&self, name: &str, on: bool) -> Vec<String> {
        let mut entries = self.scene_system_entries();
        let covered = self.scene_state.active.as_ref().is_some_and(|a| a.systems.contains(name));
        if on {
            if !covered {
                entries.push(name.to_string());
            }
            return entries;
        }
        entries.retain(|x| x != name);
        let owner = self.registered_systems().into_iter().find(|s| s.name == name).and_then(|s| s.owner);
        if let Some(p) = owner {
            let tag = format!("plugin:{p}");
            if let Some(at) = entries.iter().position(|x| *x == tag) {
                entries.remove(at);
                let others: Vec<String> = self
                    .registered_systems()
                    .into_iter()
                    .filter(|s| s.owner.as_deref() == Some(p.as_str()) && s.name != name)
                    .map(|s| s.name)
                    .collect();
                for (i, o) in others.into_iter().enumerate() {
                    entries.insert(at + i, o);
                }
            }
        }
        entries
    }

    /// Replace the active scene's `systems` list (what [`capture_world_scene`](Self::capture_world_scene)
    /// and a save write). Every entry is checked first (an unknown system or plugin is an error, nothing changes).
    /// With `apply_flags` the enabled flags follow like a scene switch: systems that were listed
    /// and no longer are get disabled, newly listed ones enabled (global systems never); without
    /// it only the list changes (an editor that froze the game keeps it frozen). Errors without
    /// an active scene.
    pub fn set_scene_system_entries(&mut self, entries: Vec<String>, apply_flags: bool) -> Result<(), SceneError> {
        let Some(active) = &self.scene_state.active else { return Err(SceneError::NoScene) };
        let scene = active.name.to_string();
        let old = active.systems.clone();
        let systems = self.expand_systems(&scene, &entries)?;
        if apply_flags {
            for n in old.difference(&systems) {
                if !self.scene_state.global.contains(n) {
                    self.schedule.set_enabled(n, false);
                }
            }
            for n in systems.difference(&old) {
                if !self.scene_state.global.contains(n) {
                    self.schedule.set_enabled(n, true);
                }
            }
        }
        if let Some(a) = &mut self.scene_state.active {
            a.listed = entries;
            a.systems = systems;
        }
        Ok(())
    }

    fn decode_scene(&self, scene: &Scene) -> Result<Vec<DecodedEntity>, SceneError> {
        self.decode_scene_full(scene).map(|(d, _)| d)
    }

    /// Everything that can fail, before the world is touched: per entity, `(type id, bytes)`,
    /// and the system names the scene lists (`plugin:` entries expanded).
    pub(in crate::engine) fn decode_scene_full(&self, scene: &Scene) -> Result<(Vec<DecodedEntity>, BTreeSet<String>), SceneError> {
        let name = &scene.name;
        if scene.format != SCENE_FORMAT {
            return Err(SceneError::Format { scene: name.clone(), found: scene.format });
        }
        for r in &scene.requires {
            if !self.has_plugin(r) && self.scripting().module_id(r).is_none() {
                return Err(SceneError::Requires { scene: name.clone(), name: r.clone() });
            }
        }
        let systems = self.expand_systems(name, &scene.systems)?;
        let mut out = Vec::with_capacity(scene.entities.len());
        let mut ids = BTreeSet::new();
        let mut editor_ids = BTreeSet::new();
        for (i, ent) in scene.entities.iter().enumerate() {
            let editor_id = ent.components.get("EditorId").and_then(|f| f.get("id")).and_then(int_of);
            if let Some(id) = editor_id.filter(|id| !editor_ids.insert(*id)) {
                return Err(SceneError::DuplicateEditorId { scene: name.clone(), entity: i, id: id as u64 });
            }
            if let Some(id) = ent.id.filter(|id| !ids.insert(*id)) {
                return Err(SceneError::DuplicateId { scene: name.clone(), entity: i, id });
            }
            let mut comps = Vec::with_capacity(ent.components.len());
            for (cname, fields) in &ent.components {
                let entry = self.types().by_name(cname).ok_or_else(|| SceneError::UnknownComponent {
                    scene: name.clone(),
                    entity: i,
                    component: cname.clone(),
                })?;
                if !entry.is_component() {
                    return Err(SceneError::NotComponent { scene: name.clone(), entity: i, component: cname.clone() });
                }
                let bytes = decode_component(entry, fields).map_err(|(field, msg)| SceneError::Field {
                    scene: name.clone(),
                    entity: i,
                    component: cname.clone(),
                    field,
                    msg,
                })?;
                comps.push((entry.id(), bytes));
            }
            out.push(comps);
        }
        Ok((out, systems))
    }
}

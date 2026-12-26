//! Client side: the server's state as of the newest applied snapshot (wire form), and writing
//! it into the client world.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use efe_net_protocol::{Limits, Snapshot, WireError};
use efeengine_core::engine::types::{TypeRegistry, entity_to_bits};
use efeengine_core::hecs::{Entity, World};

use super::{NetId, Replicated, Replication};

pub(crate) type Components = BTreeMap<u32, Vec<u8>>;

#[derive(Default)]
pub(crate) struct Mirror {
    pub entities: BTreeMap<u64, Components>,
    local: HashMap<u64, Entity>,
}

/// What one snapshot changed in the mirror.
#[derive(Default)]
pub(crate) struct Changes {
    pub components: Vec<(u64, u32)>,
    pub removed: Vec<(u64, u32)>,
    pub despawned: Vec<u64>,
}

impl Mirror {
    /// Check every component of a snapshot before any of it is applied.
    fn validate(snapshot: &Snapshot, replication: &Replication) -> Result<(), WireError> {
        for c in snapshot.entities.iter().flat_map(|e| &e.components) {
            let entry = replication.entry(c.schema).ok_or(WireError::Invalid("unknown component schema"))?;
            entry.schema.decode(&c.data, |_| 0)?;
        }
        Ok(())
    }

    /// Update the mirror from a full snapshot or a delta.
    pub fn apply(&mut self, full: bool, snapshot: &Snapshot, replication: &Replication) -> Result<Changes, WireError> {
        Self::validate(snapshot, replication)?;
        let mut changes = Changes::default();
        let mut gone: Vec<u64> = snapshot.despawned.clone();
        if full {
            let present: BTreeSet<u64> = snapshot.entities.iter().map(|e| e.id).collect();
            gone.extend(self.entities.keys().filter(|id| !present.contains(id)));
        }
        for id in gone {
            if self.entities.remove(&id).is_some() {
                changes.despawned.push(id);
            }
        }
        for e in &snapshot.entities {
            let have = self.entities.entry(e.id).or_default();
            let mut removed = e.removed.clone();
            if full {
                removed.extend(have.keys().filter(|k| e.components.iter().all(|c| c.schema != **k)));
            }
            for schema in removed {
                if have.remove(&schema).is_some() {
                    changes.removed.push((e.id, schema));
                }
            }
            for c in &e.components {
                have.insert(c.schema, c.data.clone());
                changes.components.push((e.id, c.schema));
            }
        }
        if self.entities.len() > Limits::default().max_entities {
            return Err(WireError::Limit("entities"));
        }
        Ok(changes)
    }

    pub fn despawn_all(&self, world: &mut World) {
        for &e in self.local.values() {
            let _ = world.despawn(e);
        }
    }

    pub fn entity(&self, id: u64) -> Option<Entity> {
        self.local.get(&id).copied()
    }

    pub fn id_of(&self, e: Entity) -> Option<u64> {
        self.local.iter().find(|&(_, &v)| v == e).map(|(&id, _)| id)
    }

    /// Write a wire value into the component of the local entity of `id`.
    pub fn write(&self, world: &mut World, types: &TypeRegistry, replication: &Replication, id: u64, schema: u32, wire: &[u8]) {
        let (Some(e), Some(entry), Some(ty)) = (self.entity(id), replication.entry(schema), types.get(schema)) else { return };
        let local = |net: u64| self.entity(net).map_or(0, entity_to_bits);
        if let Ok(value) = entry.schema.decode(wire, local)
            && let Err(err) = ty.insert(world, e, &value)
        {
            log::debug!("apply `{}`: {err}", entry.schema.name);
        }
    }

    /// Bring the world in line with `changes`. `keep(id, schema)` says that an existing value
    /// is owned by prediction or interpolation and must not be overwritten here.
    pub fn sync_world(
        &mut self,
        changes: &Changes,
        world: &mut World,
        types: &TypeRegistry,
        replication: &Replication,
        keep: impl Fn(u64, u32) -> bool,
    ) {
        for id in &changes.despawned {
            if let Some(e) = self.local.remove(id) {
                let _ = world.despawn(e);
            }
        }
        let mut spawned = false;
        for (&id, components) in &self.entities {
            if self.local.get(&id).is_none_or(|&e| !world.contains(e)) {
                let e = world.spawn((NetId(id), Replicated));
                self.local.insert(id, e);
                spawned = true;
                // a respawn needs the whole entity, not only what this snapshot carries
                for &schema in components.keys() {
                    if !changes.components.contains(&(id, schema)) {
                        self.write(world, types, replication, id, schema, &components[&schema]);
                    }
                }
            }
        }
        for &(id, schema) in &changes.removed {
            if let (Some(e), Some(ty)) = (self.entity(id), types.get(schema)) {
                let _ = ty.remove(world, e);
            }
        }
        for &(id, schema) in &changes.components {
            let exists = self.entity(id).zip(types.get(schema)).is_some_and(|(e, ty)| ty.has(world, e));
            if !(exists && keep(id, schema)) {
                self.write(world, types, replication, id, schema, &self.entities[&id][&schema]);
            }
        }
        // references to entities that only now exist
        if spawned || !changes.despawned.is_empty() {
            for (&id, components) in &self.entities {
                for (&schema, wire) in components {
                    if replication.entry(schema).is_some_and(|e| e.schema.has_entities()) && !keep(id, schema) {
                        self.write(world, types, replication, id, schema, wire);
                    }
                }
            }
        }
    }
}

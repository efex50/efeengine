//! Server side: keeps the wire form of every replicated component with the simulation tick it
//! last changed at, so a delta against any baseline is a filter. Change ticks find the
//! candidates; comparing the encoded bytes decides.

use std::collections::{BTreeMap, HashMap};

use efe_net_protocol::{ComponentData, EntityDelta, seq_newer};
use efeengine_core::engine::types::{TypeRegistry, entity_to_bits};
use efeengine_core::hecs::{Entity, Tick, World};

use super::{NetId, Replicated, Replication};

struct Cached {
    data: Vec<u8>,
    changed: u32,
}

pub(crate) struct Tracked {
    pub entity: Entity,
    spawned: u32,
    components: BTreeMap<u32, Cached>,
    /// Removed component ids and when. Bounded by the number of replicated types, so kept for
    /// as long as the entity lives: a client may be behind by more than the expiry.
    removed: BTreeMap<u32, u32>,
}

impl Tracked {
    /// The newest tick at which anything of this entity changed.
    pub fn latest(&self) -> u32 {
        self.components
            .values()
            .map(|c| c.changed)
            .chain(self.removed.values().copied())
            .fold(self.spawned, |a, b| if seq_newer(b, a) { b } else { a })
    }

    /// Everything (`baseline == None`) or what changed after `baseline`; `None` if nothing.
    pub fn delta(&self, id: u64, baseline: Option<u32>) -> Option<EntityDelta> {
        let newer = |t: u32| baseline.is_none_or(|b| seq_newer(t, b));
        let components: Vec<_> = self
            .components
            .iter()
            .filter(|(_, c)| newer(c.changed))
            .map(|(&schema, c)| ComponentData { schema, data: c.data.clone() })
            .collect();
        let removed: Vec<u32> = match baseline {
            Some(_) => self.removed.iter().filter(|&(_, &at)| newer(at)).map(|(&c, _)| c).collect(),
            None => Vec::new(),
        };
        (newer(self.spawned) || !components.is_empty() || !removed.is_empty()).then_some(EntityDelta { id, removed, components })
    }

    /// Encoded size of [`delta`](Self::delta) for an entity that has something to send, found
    /// without building it.
    pub fn wire_len(&self, baseline: Option<u32>) -> usize {
        let newer = |t: u32| baseline.is_none_or(|b| seq_newer(t, b));
        let components: usize = self.components.values().filter(|c| newer(c.changed)).map(|c| 4 + 2 + c.data.len()).sum();
        let removed = baseline.map_or(0, |_| self.removed.values().filter(|&&at| newer(at)).count());
        8 + 2 + 4 * removed + 2 + components
    }

    pub fn has(&self, schema: u32) -> bool {
        self.components.contains_key(&schema)
    }
}

#[derive(Default)]
pub(crate) struct Capture {
    next_id: u64,
    entities: BTreeMap<u64, Tracked>,
    ids: HashMap<Entity, u64>,
    despawned: Vec<(u64, u32)>,
    last: Tick,
}

impl Capture {
    /// Record the state of the world after simulation tick `tick`.
    pub fn run(&mut self, world: &mut World, types: &TypeRegistry, replication: &Replication, tick: u32) {
        let now = world.change_tick();
        let ids_changed = self.sync_entities(world, tick);
        let ids = &self.ids;
        let lookup = |bits: u64| efeengine_core::engine::types::entity_from_bits(bits).and_then(|e| ids.get(&e).copied()).unwrap_or(0);
        for tracked in self.entities.values_mut() {
            for entry in &replication.entries {
                let Some(ty) = types.get(entry.id) else { continue };
                if !ty.has(world, tracked.entity) {
                    if tracked.components.remove(&entry.id).is_some() {
                        tracked.removed.insert(entry.id, tick);
                    }
                    continue;
                }
                let cached = tracked.components.get(&entry.id);
                if cached.is_some() && !(ids_changed && entry.schema.has_entities()) {
                    let ticks = ty.component_id(world).and_then(|c| world.component_ticks(tracked.entity, c).ok().flatten());
                    if ticks.is_some_and(|t| !t.changed.is_newer_than(self.last, now)) {
                        continue;
                    }
                }
                let mut value = vec![0; entry.schema.size];
                if ty.read(world, tracked.entity, &mut value).is_err() {
                    continue;
                }
                let Ok(data) = entry.schema.encode(&value, lookup) else { continue };
                if cached.is_none_or(|c| c.data != data) {
                    tracked.removed.remove(&entry.id);
                    tracked.components.insert(entry.id, Cached { data, changed: tick });
                }
            }
        }
        self.last = now;
        // writes after this capture must look newer than it
        world.increment_change_tick();
    }

    /// Assign ids to new replicated entities and leave tombstones for gone ones.
    fn sync_entities(&mut self, world: &mut World, tick: u32) -> bool {
        let gone: Vec<u64> = self.entities.iter().filter(|(_, t)| !world.satisfies::<&Replicated>(t.entity)).map(|(&id, _)| id).collect();
        for &id in &gone {
            if let Some(t) = self.entities.remove(&id) {
                self.ids.remove(&t.entity);
                self.despawned.push((id, tick));
            }
        }
        let new: Vec<Entity> =
            world.query::<(Entity, &Replicated)>().iter().map(|(e, _)| e).filter(|e| !self.ids.contains_key(e)).collect();
        let changed = !gone.is_empty() || !new.is_empty();
        for e in new {
            self.next_id += 1;
            let id = self.next_id;
            self.ids.insert(e, id);
            let t = Tracked { entity: e, spawned: tick, components: BTreeMap::new(), removed: BTreeMap::new() };
            self.entities.insert(id, t);
            let _ = world.insert_one(e, NetId(id));
        }
        changed
    }

    pub fn id_of(&self, e: Entity) -> Option<NetId> {
        self.ids.get(&e).copied().map(NetId)
    }

    /// Everything (`baseline == None`), or what changed after tick `baseline`.
    pub fn delta(&self, baseline: Option<u32>) -> (Vec<u64>, Vec<EntityDelta>) {
        let newer = |t: u32| baseline.is_none_or(|b| seq_newer(t, b));
        let despawned = match baseline {
            Some(_) => self.despawned.iter().filter(|&&(_, t)| newer(t)).map(|&(id, _)| id).collect(),
            None => Vec::new(),
        };
        let entities = self.entities.iter().filter_map(|(&id, t)| t.delta(id, baseline)).collect();
        (despawned, entities)
    }

    /// Forget tombstones that no live baseline needs (older than `tick`).
    pub fn prune(&mut self, tick: u32) {
        self.despawned.retain(|&(_, t)| seq_newer(t, tick));
    }

    /// Every tracked entity by network id.
    pub fn tracked(&self) -> &BTreeMap<u64, Tracked> {
        &self.entities
    }

    /// Entity bits of every tracked entity, for tests and tools.
    pub fn entity_bits(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.entities.iter().map(|(&id, t)| (id, entity_to_bits(t.entity)))
    }
}

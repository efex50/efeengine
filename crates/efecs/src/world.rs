//! Entity-component [`World`] container and its supporting types.

mod access;
mod archetype_set;
mod mutate;
#[cfg(test)]
mod tests;
mod types;

use spin::Mutex;

use hashbrown::hash_map::HashMap;

pub(crate) use self::archetype_set::ArchetypeSet;
use self::archetype_set::{IndexTypeIdMap, InsertTarget};
use crate::archetype::{ComponentId, TypeIdMap};
use crate::dynamic::DynamicSlot;
use crate::entities::Entities;
#[cfg(feature = "std")]
use crate::query::QueryCache;
use crate::tick::Tick;
use crate::{DynamicBundle, EntityRef};

pub(crate) use self::types::index2;
pub use self::types::{ArchetypesGeneration, Component, ComponentError, Iter, QueryOneError, SpawnBatchIter, SpawnColumnBatchIter};

/// An unordered collection of entities, each having any number of distinctly typed components
///
/// Similar to `HashMap<Entity, Vec<Box<dyn Any>>>` where each `Vec` never contains two of the same
/// type, but far more efficient to traverse.
///
/// The components of entities who have the same set of component types are stored in contiguous
/// runs, allowing for extremely fast, cache-friendly iteration.
///
/// There is a maximum number of unique entity IDs, which means that there is a maximum number of live
/// entities. When old entities are despawned, their IDs will be reused on a future entity, and
/// old `Entity` values with that ID will be invalidated.
///
/// ### Collisions
///
/// If an entity is despawned and its `Entity` handle is preserved over the course of billions of
/// following spawns and despawns, that handle may, in rare circumstances, collide with a
/// newly-allocated `Entity` handle. Very long-lived applications should therefore limit the period
/// over which they may retain handles of despawned entities.
pub struct World {
    pub(crate) entities: Entities,
    pub(crate) archetypes: ArchetypeSet,
    /// Maps statically-typed bundle types to archetypes
    bundle_to_archetype: TypeIdMap<u32>,
    /// Maps source archetype and static bundle types to the archetype that an entity is moved to
    /// after inserting the components from that bundle.
    insert_edges: IndexTypeIdMap<InsertTarget>,
    /// Maps source archetype and static bundle types to the archetype that an entity is moved to
    /// after removing the components from that bundle.
    remove_edges: IndexTypeIdMap<u32>,
    #[cfg(feature = "std")]
    query_cache: QueryCache,
    id: u64,
    /// The world's current change tick; see [`World::change_tick`]
    pub(crate) change_tick: Tick,
    /// The change tick at the last [`World::check_change_ticks`]
    last_check_tick: Tick,
    /// Runtime-registered component layouts, by user id; see [`World::register_dynamic`]
    pub(crate) dynamic: HashMap<u32, DynamicSlot>,
    /// Target archetype of adding dynamic component `.1` to archetype `.0`
    pub(crate) dyn_insert_edges: HashMap<(u32, ComponentId), u32>,
    /// Target archetype of removing dynamic component `.1` from archetype `.0`
    pub(crate) dyn_remove_edges: HashMap<(u32, ComponentId), u32>,
}

impl World {
    /// Create an empty world
    pub fn new() -> Self {
        // AtomicU64 is unsupported on 32-bit MIPS and PPC architectures
        // For compatibility, use Mutex<u64>
        static ID: Mutex<u64> = Mutex::new(1);
        let id = {
            let mut id = ID.lock();
            let next = id.checked_add(1).unwrap();
            *id = next;
            next
        };
        Self {
            entities: Entities::default(),
            archetypes: ArchetypeSet::new(),
            bundle_to_archetype: HashMap::default(),
            insert_edges: HashMap::default(),
            remove_edges: HashMap::default(),
            #[cfg(feature = "std")]
            query_cache: QueryCache::default(),
            id,
            change_tick: Tick::new(1),
            last_check_tick: Tick::new(1),
            dynamic: HashMap::default(),
            dyn_insert_edges: HashMap::default(),
            dyn_remove_edges: HashMap::default(),
        }
    }
}

unsafe impl Send for World {}
unsafe impl Sync for World {}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

impl<'a> IntoIterator for &'a World {
    type IntoIter = Iter<'a>;
    type Item = EntityRef<'a>;
    fn into_iter(self) -> Iter<'a> {
        self.iter()
    }
}

impl<A: DynamicBundle> Extend<A> for World {
    fn extend<T>(&mut self, iter: T)
    where
        T: IntoIterator<Item = A>,
    {
        for x in iter {
            self.spawn(x);
        }
    }
}

impl<A: DynamicBundle> core::iter::FromIterator<A> for World {
    fn from_iter<I: IntoIterator<Item = A>>(iter: I) -> Self {
        let mut world = World::new();
        world.extend(iter);
        world
    }
}

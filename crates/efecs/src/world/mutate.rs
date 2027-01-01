//! Entity lifecycle and component mutation methods on [`World`].

use core::any::TypeId;
use core::convert::TryFrom;
use core::ptr;

use hashbrown::hash_map::Entry;

use super::archetype_set::{ArchetypeSet, IndexTypeIdMap, InsertTarget};
use super::types::{index2, Component, ComponentError, SpawnBatchIter, SpawnColumnBatchIter};
use super::World;
use crate::alloc::boxed::Box;
use crate::alloc::vec::Vec;
use crate::archetype::Archetype;
use crate::entities::{Entities, Location, ReserveEntitiesIterator};
use crate::tick::Tick;
use crate::{Bundle, ColumnBatch, DynamicBundle, Entity, NoSuchEntity, TakenEntity};

impl World {
    /// Create an entity with certain components
    ///
    /// Returns the ID of the newly created entity.
    ///
    /// Arguments can be tuples, structs annotated with [`#[derive(Bundle)]`](macro@Bundle), or the
    /// result of calling [`build`](crate::EntityBuilder::build) on an
    /// [`EntityBuilder`](crate::EntityBuilder), which is useful if the set of components isn't
    /// statically known. To spawn an entity with only one component, use a one-element tuple like
    /// `(x,)`.
    ///
    /// Any type that satisfies `Send + Sync + 'static` can be used as a component.
    ///
    /// # Example
    /// ```
    /// # use hecs::*;
    /// let mut world = World::new();
    /// let a = world.spawn((123, "abc"));
    /// let b = world.spawn((456, true));
    /// ```
    pub fn spawn(&mut self, components: impl DynamicBundle) -> Entity {
        self.check_dynamic_bundle(&components);
        // Ensure all entity allocations are accounted for so `self.entities` can realloc if
        // necessary
        self.flush();

        let entity = self.entities.alloc();

        self.spawn_inner(entity, components);

        entity
    }

    /// Create an entity with certain components and a specific [`Entity`] handle.
    ///
    /// See [`spawn`](Self::spawn).
    ///
    /// Despawns any existing entity with the same [`Entity::id`].
    ///
    /// Useful for easy handle-preserving deserialization. Be cautious resurrecting old `Entity`
    /// handles in already-populated worlds as it vastly increases the likelihood of collisions.
    ///
    /// # Example
    /// ```
    /// # use hecs::*;
    /// let mut world = World::new();
    /// let a = world.spawn((123, "abc"));
    /// let b = world.spawn((456, true));
    /// world.despawn(a);
    /// assert!(!world.contains(a));
    /// // all previous Entity values pointing to 'a' will be live again, instead pointing to the new entity.
    /// world.spawn_at(a, (789, "ABC"));
    /// assert!(world.contains(a));
    /// ```
    pub fn spawn_at(&mut self, handle: Entity, components: impl DynamicBundle) {
        self.check_dynamic_bundle(&components);
        // Ensure all entity allocations are accounted for so `self.entities` can realloc if
        // necessary
        self.flush();

        let loc = self.entities.alloc_at(handle);
        if let Some(loc) = loc {
            if let Some(moved) = unsafe { self.archetypes.archetypes[loc.archetype as usize].remove(loc.index, true) } {
                self.entities.meta[moved as usize].location.index = loc.index;
            }
        }

        self.spawn_inner(handle, components);
    }

    fn spawn_inner(&mut self, entity: Entity, components: impl DynamicBundle) {
        let archetype_id = match components.key() {
            Some(k) => {
                let archetypes = &mut self.archetypes;
                *self
                    .bundle_to_archetype
                    .entry(k)
                    .or_insert_with(|| components.with_ids(|ids| archetypes.get(ids, || components.type_info())))
            }
            None => components.with_ids(|ids| self.archetypes.get(ids, || components.type_info())),
        };

        let now = self.change_tick;
        let archetype = &mut self.archetypes.archetypes[archetype_id as usize];
        unsafe {
            let index = archetype.allocate(entity.id, now);
            components.put(|ptr, ty| {
                archetype.put_raw(ptr, ty.id(), ty.layout().size(), index);
            });
            self.entities.meta[entity.id as usize].location = Location { archetype: archetype_id, index };
        }
    }

    /// Efficiently spawn a large number of entities with the same statically-typed components
    ///
    /// Faster than calling [`spawn`](Self::spawn) repeatedly with the same components, but requires
    /// that component types are known at compile time.
    ///
    /// # Example
    /// ```
    /// # use hecs::*;
    /// let mut world = World::new();
    /// let entities = world.spawn_batch((0..1_000).map(|i| (i, "abc"))).collect::<Vec<_>>();
    /// for i in 0..1_000 {
    ///     assert_eq!(*world.get::<&i32>(entities[i]).unwrap(), i as i32);
    /// }
    /// ```
    pub fn spawn_batch<I>(&mut self, iter: I) -> SpawnBatchIter<'_, I::IntoIter>
    where
        I: IntoIterator,
        I::Item: Bundle + 'static,
    {
        // Ensure all entity allocations are accounted for so `self.entities` can realloc if
        // necessary
        self.flush();

        let iter = iter.into_iter();
        let (lower, upper) = iter.size_hint();
        let archetype_id = self.reserve_inner::<I::Item>(u32::try_from(upper.unwrap_or(lower)).expect("iterator too large"));

        SpawnBatchIter {
            inner: iter,
            entities: &mut self.entities,
            archetype_id,
            archetype: &mut self.archetypes.archetypes[archetype_id as usize],
            now: self.change_tick,
        }
    }

    /// Super-efficiently spawn the contents of a [`ColumnBatch`]
    ///
    /// The fastest, but most specialized, way to spawn large numbers of entities. Useful for high
    /// performance deserialization. Supports dynamic component types.
    pub fn spawn_column_batch(&mut self, batch: ColumnBatch) -> SpawnColumnBatchIter<'_> {
        self.check_dynamic_types(batch.0.types());
        self.flush();

        let archetype = batch.0;
        let entity_count = archetype.len();
        // Store component data
        let (archetype_id, base) = self.archetypes.insert_batch(archetype, self.change_tick);

        let archetype = &mut self.archetypes.archetypes[archetype_id as usize];
        let id_alloc = self.entities.alloc_many(entity_count, archetype_id, base);

        // Fix up entity IDs
        let mut id_alloc_clone = id_alloc.clone();
        let mut index = base as usize;
        while let Some(id) = id_alloc_clone.next(&self.entities) {
            archetype.set_entity_id(index, id);
            index += 1;
        }

        // Return iterator over new IDs
        SpawnColumnBatchIter { pending_end: id_alloc.pending_end, id_alloc, entities: &mut self.entities }
    }

    /// Hybrid of [`spawn_column_batch`](Self::spawn_column_batch) and [`spawn_at`](Self::spawn_at)
    pub fn spawn_column_batch_at(&mut self, handles: &[Entity], batch: ColumnBatch) {
        self.check_dynamic_types(batch.0.types());
        let archetype = batch.0;
        assert_eq!(
            handles.len(),
            archetype.len() as usize,
            "number of entity IDs {} must match number of entities {}",
            handles.len(),
            archetype.len()
        );

        // Drop components of entities that will be replaced
        for &handle in handles {
            let loc = self.entities.alloc_at(handle);
            if let Some(loc) = loc {
                if loc.archetype != u32::MAX {
                    if let Some(moved) = unsafe { self.archetypes.archetypes[loc.archetype as usize].remove(loc.index, true) } {
                        self.entities.meta[moved as usize].location.index = loc.index;
                    }
                }
            }
            self.entities.meta[handle.id as usize].location.archetype = u32::MAX;
        }

        // Store components
        let (archetype_id, base) = self.archetypes.insert_batch(archetype, self.change_tick);

        // Fix up entity IDs and drop duplicates, working backwards so we can remove duplicate
        // entities we just inserted
        let archetype = &mut self.archetypes.archetypes[archetype_id as usize];
        for (&handle, index) in handles.iter().zip(base as usize..base as usize + handles.len()).rev() {
            if self.entities.meta[handle.id() as usize].location.archetype != u32::MAX {
                // This entity ID was already assigned
                unsafe {
                    if let Some(moved) = archetype.remove(index as u32, true) {
                        self.entities.meta[moved as usize].location.index = index as u32;
                    }
                }
                continue;
            }

            archetype.set_entity_id(index, handle.id());
            self.entities.meta[handle.id() as usize].location = Location { archetype: archetype_id, index: index as u32 };
        }
    }

    /// Allocate many entities ID concurrently
    ///
    /// Unlike [`spawn`](Self::spawn), this can be called concurrently with other operations on the
    /// [`World`] such as queries, but does not immediately create the entities. Reserved entities
    /// are not visible to queries or world iteration, but can be otherwise operated on
    /// freely. Operations that add or remove components or entities, such as `insert` or `despawn`,
    /// will cause all outstanding reserved entities to become real entities before proceeding. This
    /// can also be done explicitly by calling [`flush`](Self::flush).
    ///
    /// Useful for reserving an ID that will later have components attached to it with `insert`.
    pub fn reserve_entities(&self, count: u32) -> ReserveEntitiesIterator<'_> {
        self.entities.reserve_entities(count)
    }

    /// Allocate an entity ID concurrently
    ///
    /// See [`reserve_entities`](Self::reserve_entities).
    pub fn reserve_entity(&self) -> Entity {
        self.entities.reserve_entity()
    }

    /// Destroy an entity and all its components
    ///
    /// See also [`take`](Self::take).
    pub fn despawn(&mut self, entity: Entity) -> Result<(), NoSuchEntity> {
        self.flush();
        let loc = self.entities.free(entity)?;
        if let Some(moved) = unsafe { self.archetypes.archetypes[loc.archetype as usize].remove(loc.index, true) } {
            self.entities.meta[moved as usize].location.index = loc.index;
        }
        Ok(())
    }

    /// Ensure at least `additional` entities with exact components `T` can be spawned without reallocating
    pub fn reserve<T: Bundle + 'static>(&mut self, additional: u32) {
        self.reserve_inner::<T>(additional);
    }

    fn reserve_inner<T: Bundle + 'static>(&mut self, additional: u32) -> u32 {
        self.flush();
        self.entities.reserve(additional);

        let archetypes = &mut self.archetypes;
        let archetype_id = *self
            .bundle_to_archetype
            .entry(TypeId::of::<T>())
            .or_insert_with(|| T::with_static_ids(|ids| archetypes.get(ids, || T::with_static_type_info(|info| info.to_vec()))));

        self.archetypes.archetypes[archetype_id as usize].reserve(additional);
        archetype_id
    }

    /// Despawn all entities
    ///
    /// Preserves allocated storage for reuse but clears metadata so that [`Entity`] values will repeat (in contrast to [`despawn`][Self::despawn]).
    pub fn clear(&mut self) {
        for x in &mut self.archetypes.archetypes {
            x.clear();
        }
        self.entities.clear();
    }

    /// Add `components` to `entity`
    ///
    /// Computational cost is proportional to the number of components `entity` has. If an entity
    /// already has a component of a certain type, it is dropped and replaced.
    ///
    /// When inserting a single component, see [`insert_one`](Self::insert_one) for convenience.
    ///
    /// # Example
    /// ```
    /// # use hecs::*;
    /// let mut world = World::new();
    /// let e = world.spawn((123, "abc"));
    /// world.insert(e, (456, true));
    /// assert_eq!(*world.get::<&i32>(e).unwrap(), 456);
    /// assert_eq!(*world.get::<&bool>(e).unwrap(), true);
    /// ```
    pub fn insert(&mut self, entity: Entity, components: impl DynamicBundle) -> Result<(), NoSuchEntity> {
        self.check_dynamic_bundle(&components);
        self.flush();

        let loc = self.entities.get(entity)?;
        self.insert_inner(entity, components, loc.archetype, loc);
        Ok(())
    }

    /// The implementation backing [`insert`](Self::insert) exposed so that it can also be used by [`exchange`](Self::exchange).
    ///
    /// Note that `graph_origin` is always equal to `loc.archetype` during insertion. Only for exchange, `graph_origin` identifies
    /// the intermediate archetype which would be reached after removal and before insertion even though
    /// the actual component data still resides in `loc.archetype`.
    fn insert_inner(&mut self, entity: Entity, components: impl DynamicBundle, graph_origin: u32, loc: Location) {
        /// Guard object to ensure that we finish creating the new entity, and cleaning up the old
        /// one, even if a component's drop panics
        struct Guard<'a, T: DynamicBundle> {
            archetypes: &'a mut ArchetypeSet,
            entities: &'a mut Entities,
            /// `entity`'s previous location
            loc: Location,
            /// `entity`'s new archetype, and information about components affected
            target: &'a InsertTarget,
            /// `entity`'s new ID, if moved
            target_index: u32,
            /// Components being updated
            components: Option<T>,
            /// The world's change tick when the insertion began
            now: Tick,
        }

        impl<T: DynamicBundle> Drop for Guard<'_, T> {
            fn drop(&mut self) {
                if self.target.index == self.loc.archetype {
                    // Update components in the current archetype
                    let arch = &mut self.archetypes.archetypes[self.loc.archetype as usize];
                    let (loc, target, now) = (self.loc, self.target, self.now);
                    unsafe {
                        self.components.take().unwrap().put(|ptr, ty| {
                            arch.put_raw(ptr, ty.id(), ty.layout().size(), loc.index);
                            if arch.has_tracked() {
                                // A component not in `replaced` can only occur for `exchange`,
                                // where it was removed and is re-added: it counts as added.
                                let is_new = !target.replaced.iter().any(|r| r.id() == ty.id());
                                arch.stamp_in_place(ty.id(), loc.index, now, is_new);
                            }
                        });
                    }

                    return;
                }

                let (source_arch, target_arch) =
                    index2(&mut self.archetypes.archetypes, self.loc.archetype as usize, self.target.index as usize);

                unsafe {
                    // Move the new components
                    self.components.take().unwrap().put(|ptr, ty| {
                        target_arch.put_raw(ptr, ty.id(), ty.layout().size(), self.target_index);
                    });

                    // Move the components we're keeping
                    for &ty in &self.target.retained {
                        let src = source_arch.get_ptr(ty.id(), ty.layout().size(), self.loc.index).unwrap();
                        target_arch.put_raw(src.as_ptr(), ty.id(), ty.layout().size(), self.target_index)
                    }

                    // Ticks: `allocate` stamped the new row as all-new. Kept components carry
                    // their ticks over; replaced ones keep `added` and get `changed = now`.
                    if target_arch.has_tracked() {
                        Archetype::copy_ticks_from(
                            target_arch,
                            self.target_index,
                            source_arch,
                            self.loc.index,
                            Some(&self.target.retained),
                            self.now,
                        );
                        Archetype::copy_ticks_from(
                            target_arch,
                            self.target_index,
                            source_arch,
                            self.loc.index,
                            Some(&self.target.replaced),
                            self.now,
                        );
                        for &ty in &self.target.replaced {
                            target_arch.stamp_in_place(ty.id(), self.target_index, self.now, false);
                        }
                    }

                    // Free storage in the old archetype
                    if let Some(moved) = source_arch.remove(self.loc.index, false) {
                        self.entities.meta[moved as usize].location.index = self.loc.index;
                    }
                }
            }
        }

        let target_storage;
        let target = match components.key() {
            None => {
                target_storage = self.archetypes.get_insert_target(graph_origin, &components);
                &target_storage
            }
            Some(key) => match self.insert_edges.entry((graph_origin, key)) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let target = self.archetypes.get_insert_target(graph_origin, &components);
                    entry.insert(target)
                }
            },
        };

        let now = self.change_tick;
        let mut target_index = 0;
        if target.index != loc.archetype {
            // Allocate storage in the archetype and update the entity's location to address it
            target_index = unsafe { self.archetypes.archetypes[target.index as usize].allocate(entity.id, now) };
            let meta = &mut self.entities.meta[entity.id as usize];
            meta.location.archetype = target.index;
            meta.location.index = target_index;
        }

        let guard = Guard {
            archetypes: &mut self.archetypes,
            entities: &mut self.entities,
            loc,
            target,
            target_index,
            components: Some(components),
            now,
        };

        let source_arch = &mut guard.archetypes.archetypes[loc.archetype as usize];
        unsafe {
            // Drop the components we're overwriting
            for &ty in &target.replaced {
                let ptr = source_arch.get_ptr(ty.id(), ty.layout().size(), loc.index).unwrap();
                ty.drop(ptr.as_ptr());
            }
        }
    }

    /// Add `component` to `entity`
    ///
    /// See [`insert`](Self::insert).
    pub fn insert_one(&mut self, entity: Entity, component: impl Component) -> Result<(), NoSuchEntity> {
        self.insert(entity, (component,))
    }

    /// Remove components from `entity`
    ///
    /// Computational cost is proportional to the number of components `entity` has. The entity
    /// itself is not removed, even if no components remain; use `despawn` for that. If any
    /// component in `T` is not present in `entity`, no components are removed and an error is
    /// returned.
    ///
    /// When removing a single component, see [`remove_one`](Self::remove_one) for convenience.
    ///
    /// # Example
    /// ```
    /// # use hecs::*;
    /// let mut world = World::new();
    /// let e = world.spawn((123, "abc", true));
    /// assert_eq!(world.remove::<(i32, &str)>(e), Ok((123, "abc")));
    /// assert!(world.get::<&i32>(e).is_err());
    /// assert!(world.get::<&&str>(e).is_err());
    /// assert_eq!(*world.get::<&bool>(e).unwrap(), true);
    /// ```
    pub fn remove<T: Bundle + 'static>(&mut self, entity: Entity) -> Result<T, ComponentError> {
        self.flush();

        // Gather current metadata
        let loc = self.entities.get_mut(entity)?;
        let old_index = loc.index;
        let source_arch = &self.archetypes.archetypes[loc.archetype as usize];

        // Move out of the source archetype, or bail out if a component is missing
        let bundle = unsafe { T::get(|ty| source_arch.get_ptr(ty.id(), ty.layout().size(), old_index))? };

        // Find the target archetype ID
        let target = Self::remove_target::<T>(&mut self.archetypes, &mut self.remove_edges, loc.archetype);

        // Store components to the target archetype and update metadata
        if loc.archetype != target {
            // If we actually removed any components, the entity needs to be moved into a new archetype
            let (source_arch, target_arch) = index2(&mut self.archetypes.archetypes, loc.archetype as usize, target as usize);
            let target_index = unsafe { target_arch.allocate(entity.id, self.change_tick) };
            loc.archetype = target;
            loc.index = target_index;
            // SAFETY: `old_index` is the entity's row in `source_arch`, `target_index` was just
            // allocated in `target_arch`; the target's components are a subset of the source's.
            unsafe {
                Archetype::copy_ticks_from(target_arch, target_index, source_arch, old_index, None, self.change_tick);
            }
            if let Some(moved) = unsafe {
                source_arch.move_to(old_index, |src, ty, size| {
                    // Only move the components present in the target archetype, i.e. the non-removed ones.
                    if let Some(dst) = target_arch.get_ptr(ty, size, target_index) {
                        ptr::copy_nonoverlapping(src, dst.as_ptr(), size);
                    }
                })
            } {
                self.entities.meta[moved as usize].location.index = old_index;
            }
        }

        Ok(bundle)
    }

    fn remove_target<T: Bundle + 'static>(
        archetypes: &mut ArchetypeSet,
        remove_edges: &mut IndexTypeIdMap<u32>,
        old_archetype: u32,
    ) -> u32 {
        match remove_edges.entry((old_archetype, TypeId::of::<T>())) {
            Entry::Occupied(entry) => *entry.into_mut(),
            Entry::Vacant(entry) => {
                let info = T::with_static_type_info(|removed| {
                    archetypes.archetypes[old_archetype as usize]
                        .types()
                        .iter()
                        .filter(|x| removed.binary_search(x).is_err())
                        .cloned()
                        .collect::<Vec<_>>()
                });
                let elements = info.iter().map(|x| x.id()).collect::<Box<_>>();
                let index = archetypes.get(&*elements, move || info);
                *entry.insert(index)
            }
        }
    }

    /// Remove the `T` component from `entity`
    ///
    /// See [`remove`](Self::remove).
    pub fn remove_one<T: Component>(&mut self, entity: Entity) -> Result<T, ComponentError> {
        self.remove::<(T,)>(entity).map(|(x,)| x)
    }

    /// Remove `S` components from `entity` and then add `components`
    ///
    /// This has the same effect as calling [`remove::<S>`](Self::remove) and then [`insert::<T>`](Self::insert),
    /// but is more efficient as the intermediate archetype after removal but before insertion is skipped.
    pub fn exchange<S: Bundle + 'static, T: DynamicBundle>(&mut self, entity: Entity, components: T) -> Result<S, ComponentError> {
        self.check_dynamic_bundle(&components);
        self.flush();

        // Gather current metadata
        let loc = self.entities.get(entity)?;

        // Move out of the source archetype, or bail out if a component is missing
        let source_arch = &self.archetypes.archetypes[loc.archetype as usize];

        let bundle = unsafe { S::get(|ty| source_arch.get_ptr(ty.id(), ty.layout().size(), loc.index))? };

        // Find the intermediate archetype ID
        let intermediate = Self::remove_target::<S>(&mut self.archetypes, &mut self.remove_edges, loc.archetype);

        self.insert_inner(entity, components, intermediate, loc);

        Ok(bundle)
    }

    /// Remove the `S` component from `entity` and then add `component`
    ///
    /// See [`exchange`](Self::exchange).
    pub fn exchange_one<S: Component, T: Component>(&mut self, entity: Entity, component: T) -> Result<S, ComponentError> {
        self.exchange::<(S,), (T,)>(entity, (component,)).map(|(x,)| x)
    }

    /// Convert all reserved entities into empty entities that can be iterated and accessed
    ///
    /// Invoked implicitly by operations that add or remove components or entities, i.e. all
    /// variations of `spawn`, `despawn`, `insert`, and `remove`.
    pub fn flush(&mut self) {
        let now = self.change_tick;
        let arch = &mut self.archetypes.archetypes[0];
        self.entities.flush(|id, location| location.index = unsafe { arch.allocate(id, now) });
    }

    /// Despawn `entity`, yielding a [`DynamicBundle`] of its components
    ///
    /// Useful for moving entities between worlds.
    pub fn take(&mut self, entity: Entity) -> Result<TakenEntity<'_>, NoSuchEntity> {
        self.flush();
        let loc = self.entities.get(entity)?;
        let archetype = &mut self.archetypes.archetypes[loc.archetype as usize];
        unsafe { Ok(TakenEntity::new(&mut self.entities, entity, archetype, loc.index)) }
    }
}

//! Read-only inspection, querying, change ticks, and entity access methods on [`World`].

use super::types::{ArchetypesGeneration, Component, ComponentError, Iter, QueryOneError};
use super::World;
use crate::archetype::{Archetype, ComponentId};
use crate::entities::EntityMeta;
#[cfg(feature = "std")]
use crate::query::QueryCache;
use crate::query::{assert_borrow, assert_distinct, CachedQuery};
use crate::tick::{ComponentTicks, QueryTicks, Tick, CHECK_TICK_THRESHOLD};
use crate::{
    ComponentRef, Entity, EntityRef, Fetch, MissingComponent, NoSuchEntity, Query, QueryBorrow, QueryMut, QueryOne, View, ViewBorrow,
};

impl World {
    /// Whether `entity` still exists
    pub fn contains(&self, entity: Entity) -> bool {
        self.entities.contains(entity)
    }

    /// Efficiently iterate over all entities that have certain components, using dynamic borrow
    /// checking
    ///
    /// Prefer [`query_mut`](Self::query_mut) when concurrent access to the [`World`] is not required.
    ///
    /// Calling `iter` on the returned value yields values of type `Q`, where `Q` is some query
    /// type. A query type is any type which implements [`Query`], e.g. `Entity`, `&T`, `&mut T`, a
    /// tuple of query types, or an `Option` wrapping a query type, where `T` is any component type.
    /// Components queried with `&mut` must only appear once. Entities which do not have a component
    /// type referenced outside of an `Option` will be skipped.
    ///
    /// Both `Entity` and `&Entity` are valid queries, but they have different meaning: `Entity`
    /// selects an entity's ID, whereas `&Entity` yields any `Entity` value that might have been
    /// explicitly inserted as a component, which is usually not desirable.
    ///
    /// Entities are yielded in arbitrary order.
    ///
    /// The returned [`QueryBorrow`] can be further transformed with combinator methods; see its
    /// documentation for details.
    ///
    /// Iterating a query will panic if it would violate an existing unique reference or construct
    /// an invalid unique reference. This occurs when two simultaneously-active queries could alias
    /// a mutable reference to the same component of the same entity. Simultaneous queries which
    /// refer to the same component type, where at least one takes a mutable reference, can coexist
    /// if and only if the world contains no entities that have all components required by both
    /// queries.
    ///
    /// Iterating a query yields references with lifetimes bound to the [`QueryBorrow`] returned
    /// here. This allows the [`QueryBorrow`] to safely implement dynamic borrow checks.
    ///
    /// # Example
    /// ```
    /// # use hecs::*;
    /// let mut world = World::new();
    /// let a = world.spawn((123, true, "abc"));
    /// let b = world.spawn((456, false));
    /// let c = world.spawn((42, "def"));
    /// let entities = world.query::<(Entity, &i32, &bool)>()
    ///     .iter()
    ///     .map(|(e, &i, &b)| (e, i, b)) // Copy out of the world
    ///     .collect::<Vec<_>>();
    /// assert_eq!(entities.len(), 2);
    /// assert!(entities.contains(&(a, 123, true)));
    /// assert!(entities.contains(&(b, 456, false)));
    /// ```
    pub fn query<Q: Query>(&self) -> QueryBorrow<'_, Q> {
        QueryBorrow::new(self)
    }

    /// Provide random access to any entity for a given Query.
    pub fn view<Q: Query>(&self) -> ViewBorrow<'_, Q> {
        ViewBorrow::new(self)
    }

    /// Provide random access to any entity for a given Query on a uniquely
    /// borrowed world. Like [`view`](Self::view), but faster because dynamic borrow checks can be skipped.
    pub fn view_mut<Q: Query>(&mut self) -> View<'_, Q> {
        assert_borrow::<Q>();
        let cache = CachedQuery::get(self);
        let ticks = self.default_ticks();
        unsafe { View::<Q>::new(self.entities_meta(), self.archetypes_inner(), cache, ticks) }
    }

    /// Query a uniquely borrowed world
    ///
    /// Like [`query`](Self::query), but faster because dynamic borrow checks can be skipped. Note
    /// that, unlike [`query`](Self::query), this returns an `IntoIterator` which can be passed
    /// directly to a `for` loop.
    pub fn query_mut<Q: Query>(&mut self) -> QueryMut<'_, Q> {
        QueryMut::new(self)
    }

    /// Like [`query`](Self::query), with change filters (`Changed`, `Added`, `Mut::is_changed`)
    /// evaluated against `last_run` and the world's current [`change_tick`](Self::change_tick)
    pub fn query_since<Q: Query>(&self, last_run: Tick) -> QueryBorrow<'_, Q> {
        QueryBorrow::new(self).with_ticks(last_run, self.change_tick)
    }

    /// The tick window used by queries that were not given one explicitly
    pub(crate) fn default_ticks(&self) -> QueryTicks {
        QueryTicks { last_run: Tick::new(0), this_run: self.change_tick }
    }

    /// The world's current change tick
    ///
    /// New components and mutable accesses made through the world are stamped with this tick. It
    /// starts at 1 and only changes in [`increment_change_tick`](Self::increment_change_tick).
    #[inline]
    pub fn change_tick(&self) -> Tick {
        self.change_tick
    }

    /// Advance the change tick by one (wrapping) and return the new tick
    ///
    /// Call this once per frame/system run. Wrapping is handled by comparing ticks relative to the
    /// current one, as long as [`check_change_ticks`](Self::check_change_ticks) runs often enough
    /// (see [`maybe_check_change_ticks`](Self::maybe_check_change_ticks)).
    pub fn increment_change_tick(&mut self) -> Tick {
        self.change_tick = Tick::new(self.change_tick.get().wrapping_add(1));
        self.change_tick
    }

    /// Clamp every stored change tick that has become too old to compare reliably
    ///
    /// See [`MAX_CHANGE_AGE`](crate::MAX_CHANGE_AGE). Visits every row of every tracked column.
    pub fn check_change_ticks(&mut self) {
        let now = self.change_tick;
        for archetype in &mut self.archetypes.archetypes {
            archetype.check_ticks(now);
        }
        self.last_check_tick = now;
    }

    /// Run [`check_change_ticks`](Self::check_change_ticks) if the change tick has advanced by at
    /// least [`CHECK_TICK_THRESHOLD`] since the previous check; cheap otherwise
    pub fn maybe_check_change_ticks(&mut self) {
        let elapsed = self.change_tick.get().wrapping_sub(self.last_check_tick.get());
        if elapsed >= CHECK_TICK_THRESHOLD {
            self.check_change_ticks();
        }
    }

    /// Start recording change ticks for components of type `T`
    ///
    /// See [`track_changes_id`](Self::track_changes_id).
    pub fn track_changes<T: Component>(&mut self) {
        self.track_changes_id(ComponentId::of::<T>());
    }

    /// Start recording change ticks for the component `id`
    ///
    /// Untracked components have no tick storage at all. Components that already exist in the
    /// world when tracking is enabled get both their `added` and `changed` tick set to the current
    /// [`change_tick`](Self::change_tick), so they look added and changed once. Tracking cannot be
    /// turned off. Does nothing if `id` is already tracked.
    pub fn track_changes_id(&mut self, id: ComponentId) {
        if !self.archetypes.tracked.insert(id) {
            return;
        }
        let now = self.change_tick;
        for archetype in &mut self.archetypes.archetypes {
            archetype.track_id(id, now);
        }
    }

    /// Whether change ticks are recorded for `id`
    pub fn is_tracked(&self, id: ComponentId) -> bool {
        self.archetypes.tracked.contains(&id)
    }

    /// The change ticks of `entity`'s `id` component
    ///
    /// `Ok(None)` means the entity has the component but it is not tracked. Panics if the column
    /// is currently uniquely borrowed.
    pub fn component_ticks(&self, entity: Entity, id: ComponentId) -> Result<Option<ComponentTicks>, ComponentError> {
        let loc = self.entities.get(entity)?;
        let archetype = &self.archetypes.archetypes[loc.archetype as usize];
        let state = archetype.state_of(id).ok_or_else(MissingComponent::unnamed)?;
        // Hold a shared borrow so a concurrent unique borrow (which may stamp ticks) cannot race.
        // SAFETY: `state` is a valid column index, released below.
        unsafe { archetype.borrow_raw(state) };
        // SAFETY: `loc.index < len`; the shared borrow is held
        let ticks = unsafe { archetype.ticks_at(id, loc.index) };
        // SAFETY: balances `borrow_raw` above
        unsafe { archetype.release_raw(state) };
        Ok(ticks)
    }

    /// Whether `entity`'s `T` component changed (or was added) after `since`, judged at the
    /// world's current tick
    ///
    /// Untracked components report `true`.
    pub fn is_changed<T: Component>(&self, entity: Entity, since: Tick) -> Result<bool, ComponentError> {
        Ok(self.component_ticks(entity, ComponentId::of::<T>())?.map_or(true, |t| t.changed.is_newer_than(since, self.change_tick)))
    }

    /// Whether `entity`'s `T` component was added after `since`, judged at the world's current
    /// tick
    ///
    /// Untracked components report `true`.
    pub fn is_added<T: Component>(&self, entity: Entity, since: Tick) -> Result<bool, ComponentError> {
        Ok(self.component_ticks(entity, ComponentId::of::<T>())?.map_or(true, |t| t.added.is_newer_than(since, self.change_tick)))
    }

    pub(crate) fn memo(&self) -> (u64, u32) {
        (self.id, self.archetypes.generation())
    }

    #[inline(always)]
    pub(crate) fn entities_meta(&self) -> &[EntityMeta] {
        &self.entities.meta
    }

    #[inline(always)]
    pub(crate) fn archetypes_inner(&self) -> &[Archetype] {
        &self.archetypes.archetypes
    }

    #[cfg(feature = "std")]
    pub(crate) fn query_cache(&self) -> &QueryCache {
        &self.query_cache
    }

    /// Prepare a query against a single entity, using dynamic borrow checking
    ///
    /// Prefer [`query_one_mut`](Self::query_one_mut) when concurrent access to the [`World`] is not
    /// required.
    ///
    /// Call [`get`](QueryOne::get) on the resulting [`QueryOne`] to actually execute the query. The
    /// [`QueryOne`] value is responsible for releasing the dynamically-checked borrow made by
    /// `get`, so it can't be dropped while references returned by `get` are live.
    ///
    /// Handy for accessing multiple components simultaneously.
    ///
    /// # Example
    /// ```
    /// # use hecs::*;
    /// let mut world = World::new();
    /// let a = world.spawn((123, true, "abc"));
    /// // The returned query must outlive the borrow made by `get`
    /// let mut query = world.query_one::<(&mut i32, &bool)>(a);
    /// let (number, flag) = query.get().unwrap();
    /// if *flag { *number *= 2; }
    /// assert_eq!(*number, 246);
    /// ```
    pub fn query_one<Q: Query>(&self, entity: Entity) -> QueryOne<'_, Q> {
        let Ok(loc) = self.entities.get(entity) else {
            return QueryOne::default();
        };
        unsafe { QueryOne::new(&self.entities.meta, &self.archetypes.archetypes[loc.archetype as usize], loc.index, self.change_tick) }
    }

    /// Query a single entity in a uniquely borrowed world
    ///
    /// Like [`query_one`](Self::query_one), but faster because dynamic borrow checks can be
    /// skipped. Note that, unlike [`query_one`](Self::query_one), on success this returns the
    /// query's results directly.
    pub fn query_one_mut<Q: Query>(&mut self, entity: Entity) -> Result<Q::Item<'_>, QueryOneError> {
        assert_borrow::<Q>();
        let ticks = self.default_ticks();

        let loc = self.entities.get(entity)?;
        let archetype = &self.archetypes.archetypes[loc.archetype as usize];
        let state = Q::Fetch::prepare(archetype).ok_or(QueryOneError::Unsatisfied)?;
        let fetch = Q::Fetch::execute(archetype, state, ticks);
        // SAFETY: `loc.index` is in bounds; `&mut self` gives exclusive access to all components
        unsafe {
            if Q::Fetch::HAS_FILTER && !fetch.filter(loc.index as usize) {
                return Err(QueryOneError::Unsatisfied);
            }
            Ok(Q::get(&self.entities.meta, &fetch, loc.index as usize))
        }
    }

    /// Query a fixed number of distinct entities in a uniquely borrowed world
    ///
    /// Like [`query_one_mut`](Self::query_one_mut), but for multiple entities, which would
    /// otherwise be forbidden by the unique borrow. Panics if the same entity occurs more than
    /// once.
    pub fn query_disjoint_mut<Q: Query, const N: usize>(&mut self, entities: [Entity; N]) -> [Result<Q::Item<'_>, QueryOneError>; N] {
        assert_borrow::<Q>();
        assert_distinct(&entities);
        let ticks = self.default_ticks();

        entities.map(|entity| {
            let loc = self.entities.get(entity)?;
            let archetype = &self.archetypes.archetypes[loc.archetype as usize];
            let state = Q::Fetch::prepare(archetype).ok_or(QueryOneError::Unsatisfied)?;
            let fetch = Q::Fetch::execute(archetype, state, ticks);
            // SAFETY: `loc.index` is in bounds; the entities are distinct and `&mut self` gives
            // exclusive access, so the items never alias.
            unsafe {
                if Q::Fetch::HAS_FILTER && !fetch.filter(loc.index as usize) {
                    return Err(QueryOneError::Unsatisfied);
                }
                Ok(Q::get(&self.entities.meta, &fetch, loc.index as usize))
            }
        })
    }

    #[doc(hidden)]
    #[deprecated(since = "0.11.0", note = "renamed to `query_disjoint_mut`")]
    pub fn query_many_mut<Q: Query, const N: usize>(&mut self, entities: [Entity; N]) -> [Result<Q::Item<'_>, QueryOneError>; N] {
        self.query_disjoint_mut::<Q, _>(entities)
    }

    /// Short-hand for [`entity`](Self::entity) followed by [`EntityRef::get`]
    pub fn get<'a, T: ComponentRef<'a>>(&'a self, entity: Entity) -> Result<T::Ref, ComponentError> {
        Ok(self.entity(entity)?.get::<T>().ok_or_else(MissingComponent::new::<T::Component>)?)
    }

    /// Like [`get`](Self::get), but a unique borrow of a tracked component stamps `now` instead of
    /// the world's change tick
    pub fn get_at<'a, T: ComponentRef<'a>>(&'a self, entity: Entity, now: Tick) -> Result<T::Ref, ComponentError> {
        Ok(self.entity(entity)?.with_tick(now).get::<T>().ok_or_else(MissingComponent::new::<T::Component>)?)
    }

    /// Short-hand for [`entity`](Self::entity) followed by [`EntityRef::satisfies`]
    ///
    /// Returns `true` if `entity` exists and satisfies the query `Q`.
    pub fn satisfies<Q: Query>(&self, entity: Entity) -> bool {
        self.entity(entity).is_ok_and(|e| e.satisfies::<Q>())
    }

    /// Access an entity regardless of its component types
    ///
    /// Does not immediately borrow any component.
    pub fn entity(&self, entity: Entity) -> Result<EntityRef<'_>, NoSuchEntity> {
        let loc = self.entities.get(entity)?;
        unsafe { Ok(EntityRef::new(&self.entities.meta, &self.archetypes.archetypes[loc.archetype as usize], loc.index, self.change_tick)) }
    }

    /// Given an id obtained from [`Entity::id`], reconstruct the still-live [`Entity`].
    ///
    /// # Safety
    ///
    /// `id` must correspond to a currently live [`Entity`]. A despawned or never-allocated `id`
    /// will produce undefined behavior.
    pub unsafe fn find_entity_from_id(&self, id: u32) -> Entity {
        self.entities.resolve_unknown_gen(id)
    }

    /// Iterate over all entities in the world
    ///
    /// Entities are yielded in arbitrary order. Prefer [`query`](Self::query) for better
    /// performance when components will be accessed in predictable patterns.
    ///
    /// # Example
    /// ```
    /// # use hecs::*;
    /// let mut world = World::new();
    /// let a = world.spawn(());
    /// let b = world.spawn(());
    /// let ids = world.iter().map(|entity_ref| entity_ref.entity()).collect::<Vec<_>>();
    /// assert_eq!(ids.len(), 2);
    /// assert!(ids.contains(&a));
    /// assert!(ids.contains(&b));
    /// ```
    pub fn iter(&self) -> Iter<'_> {
        Iter::new(&self.archetypes.archetypes, &self.entities, self.change_tick)
    }

    /// Borrow a single component of `entity` without safety checks
    ///
    /// `T` must be a shared or unique reference to a component type.
    ///
    /// Should only be used as a building block for safe abstractions.
    ///
    /// # Safety
    ///
    /// `entity` must have been previously obtained from this [`World`], and no unique borrow of the
    /// same component of `entity` may be live simultaneous to the returned reference.
    pub unsafe fn get_unchecked<'a, T: ComponentRef<'a>>(&'a self, entity: Entity) -> Result<T, ComponentError> {
        let loc = self.entities.get(entity)?;
        let archetype = &self.archetypes.archetypes[loc.archetype as usize];
        let state = archetype.get_state::<T::Component>().ok_or_else(MissingComponent::new::<T::Component>)?;
        Ok(T::from_raw(archetype.get_base::<T::Component>(state).as_ptr().add(loc.index as usize)))
    }

    /// Inspect the archetypes that entities are organized into
    ///
    /// Useful for dynamically scheduling concurrent queries by checking borrows in advance, and for
    /// efficient serialization.
    #[inline(always)]
    pub fn archetypes(&self) -> impl ExactSizeIterator<Item = &'_ Archetype> + '_ {
        self.archetypes_inner().iter()
    }

    /// Returns a distinct value after `archetypes` is changed
    ///
    /// Store the current value after deriving information from [`archetypes`](Self::archetypes),
    /// then check whether the value returned by this function differs before attempting an
    /// operation that relies on its correctness. Useful for determining whether e.g. a concurrent
    /// query execution plan is still correct.
    ///
    /// The generation may be, but is not necessarily, changed as a result of adding or removing any
    /// entity or component.
    ///
    /// # Example
    /// ```
    /// # use hecs::*;
    /// let mut world = World::new();
    /// let initial_gen = world.archetypes_generation();
    /// world.spawn((123, "abc"));
    /// assert_ne!(initial_gen, world.archetypes_generation());
    /// ```
    pub fn archetypes_generation(&self) -> ArchetypesGeneration {
        ArchetypesGeneration(self.archetypes.generation())
    }

    /// Number of currently live entities
    #[inline]
    pub fn len(&self) -> u32 {
        self.entities.len()
    }

    /// Whether no entities are live
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Entity handles that will be yielded by future spawns
    ///
    /// [`Entity`] handles will be allocated deterministically between different
    /// worlds (e.g. across serialization) if they have the same live entities
    /// and the same freelist.
    ///
    /// To deserialize a world that will match the entity allocation behavior of
    /// a previously serialized world, first create a new world, then use
    /// [`spawn_at`](Self::spawn_at) or similar to reconstruct the serialized
    /// world's entities in place, then call
    /// [`set_freelist`](Self::set_freelist) with the serialized world's
    /// freelist.
    pub fn freelist(&self) -> impl ExactSizeIterator<Item = Entity> + '_ {
        self.entities.freelist()
    }

    /// Designate entity IDs to be reused by future spawns
    ///
    /// See [`freelist`](Self::freelist). May only be called when the set of
    /// live entity IDs exactly matches those that were live when the supplied
    /// freelist was captured. For example, spawning, despawning, or reserving
    /// an entity ID would invalidate a previously captured freelist.
    pub fn set_freelist(&mut self, freelist: &[Entity]) {
        self.entities.set_freelist(freelist);
    }
}

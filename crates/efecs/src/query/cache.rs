//! Query borrow checks, archetype caches, and chunk iteration helpers.

#[cfg(feature = "std")]
use core::any::{Any, TypeId};
#[cfg(not(feature = "std"))]
use core::marker::PhantomData;
#[cfg(feature = "std")]
use std::sync::{Arc, RwLock};

use crate::alloc::boxed::Box;
#[cfg(feature = "std")]
use hashbrown::hash_map;

use super::fetch::{Fetch, Query};
use crate::archetype::Archetype;
use crate::entities::EntityMeta;
use crate::tick::QueryTicks;
#[cfg(feature = "std")]
use crate::TypeIdMap;
use crate::{Entity, World};

/// Check that Q doesn't alias a `&mut T` on its own. Currently over-conservative for `Or` queries.
pub(crate) fn assert_borrow<Q: Query>() {
    // This looks like an ugly O(n^2) loop, but everything's constant after inlining, so in
    // practice LLVM optimizes it out entirely.
    let mut i = 0;
    Q::Fetch::for_each_borrow(|a, unique| {
        if unique {
            let mut j = 0;
            Q::Fetch::for_each_borrow(|b, _| {
                if i != j {
                    core::assert!(a != b, "query violates a unique borrow");
                }
                j += 1;
            })
        }
        i += 1;
    });
}

pub(super) struct ChunkIter<Q: Query> {
    fetch: Q::Fetch,
    pub(super) position: usize,
    pub(super) len: usize,
}

impl<Q: Query> ChunkIter<Q> {
    pub(super) fn new(archetype: &Archetype, fetch: Q::Fetch) -> Self {
        Self { fetch, position: 0, len: archetype.len() as usize }
    }

    pub(super) fn empty() -> Self {
        Self { fetch: Q::Fetch::dangling(), position: 0, len: 0 }
    }

    #[inline]
    pub(super) unsafe fn next<'a>(&mut self, meta: &[EntityMeta]) -> Option<Q::Item<'a>> {
        loop {
            if self.position == self.len {
                return None;
            }
            let n = self.position;
            self.position += 1;
            // `HAS_FILTER` is a constant, so plain queries compile to the unfiltered loop.
            if Q::Fetch::HAS_FILTER && !self.fetch.filter(n) {
                continue;
            }
            return Some(Q::get(meta, &self.fetch, n));
        }
    }

    #[inline]
    pub(super) unsafe fn fold<'a, B, F>(&mut self, meta: &[EntityMeta], mut init: B, mut f: F) -> B
    where
        F: FnMut(B, Q::Item<'a>) -> B,
    {
        let start = self.position;
        // Fold should consume the iterator, even if F panics.
        self.position = self.len;

        for i in start..self.len {
            if Q::Fetch::HAS_FILTER && !unsafe { self.fetch.filter(i) } {
                continue;
            }
            let components = unsafe { Q::get(meta, &self.fetch, i) };

            init = f(init, components);
        }

        init
    }

    /// Number of items this will still yield
    pub(super) fn remaining(&self) -> usize {
        if Q::Fetch::HAS_FILTER {
            // SAFETY: rows `position..len` are in bounds; the iterator's borrows are in effect
            (self.position..self.len).filter(|&n| unsafe { self.fetch.filter(n) }).count()
        } else {
            self.len - self.position
        }
    }
}

pub(crate) fn assert_distinct<const N: usize>(entities: &[Entity; N]) {
    match N {
        1 => (),
        2 => assert_ne!(entities[0], entities[1]),
        3 => {
            assert_ne!(entities[0], entities[1]);
            assert_ne!(entities[1], entities[2]);
            assert_ne!(entities[2], entities[0]);
        }
        _ => {
            let mut entities = *entities;
            entities.sort_unstable();
            for index in 0..N - 1 {
                assert_ne!(entities[index], entities[index + 1]);
            }
        }
    }
}

#[cfg(feature = "std")]
pub(crate) type QueryCache = RwLock<TypeIdMap<Arc<dyn Any + Send + Sync>>>;

#[cfg(feature = "std")]
struct CachedQueryInner<F: Fetch> {
    state: Box<[(usize, F::State)]>,
    // In theory we could drop the cache eagerly when invalidated rather than tracking this, but
    // this is harder to screw up.
    archetypes_generation: crate::ArchetypesGeneration,
}

#[cfg(feature = "std")]
impl<F: Fetch> CachedQueryInner<F> {
    fn new(world: &World) -> Self {
        Self {
            state: world.archetypes().enumerate().filter_map(|(idx, x)| F::prepare(x).map(|state| (idx, state))).collect(),
            archetypes_generation: world.archetypes_generation(),
        }
    }
}

pub(crate) struct CachedQuery<F: Fetch> {
    #[cfg(feature = "std")]
    inner: Arc<CachedQueryInner<F>>,
    #[cfg(not(feature = "std"))]
    _marker: PhantomData<F>,
}

impl<F: Fetch> CachedQuery<F> {
    pub(crate) fn get(world: &World) -> Self {
        #[cfg(feature = "std")]
        {
            let existing_cache = world
                .query_cache()
                .read()
                .unwrap()
                .get(&TypeId::of::<F>())
                .map(|x| Arc::downcast::<CachedQueryInner<F>>(x.clone()).unwrap())
                .filter(|x| x.archetypes_generation == world.archetypes_generation());
            let inner = existing_cache.unwrap_or_else(
                #[cold]
                || {
                    let mut cache = world.query_cache().write().unwrap();
                    let entry = cache.entry(TypeId::of::<F>());
                    let cached = match entry {
                        hash_map::Entry::Vacant(e) => {
                            let fresh = Arc::new(CachedQueryInner::<F>::new(world));
                            e.insert(fresh.clone());
                            fresh
                        }
                        hash_map::Entry::Occupied(mut e) => {
                            let value = Arc::downcast::<CachedQueryInner<F>>(e.get().clone()).unwrap();
                            match value.archetypes_generation == world.archetypes_generation() {
                                false => {
                                    let fresh = Arc::new(CachedQueryInner::<F>::new(world));
                                    e.insert(fresh.clone());
                                    fresh
                                }
                                true => value,
                            }
                        }
                    };
                    cached
                },
            );
            Self { inner }
        }
        #[cfg(not(feature = "std"))]
        {
            _ = world;
            Self { _marker: PhantomData }
        }
    }

    pub(super) fn archetype_count(&self, archetypes: &[Archetype]) -> usize {
        #[cfg(feature = "std")]
        {
            _ = archetypes;
            self.inner.state.len()
        }
        #[cfg(not(feature = "std"))]
        {
            archetypes.len()
        }
    }

    /// Returns `None` if this index should be skipped.
    ///
    /// # Safety
    /// - `index` must be <= the value returned by `archetype_count`
    /// - `archetypes` must match that passed to `archetype_count` and the world passed to `get`
    pub(super) unsafe fn get_state<'a>(&self, archetypes: &'a [Archetype], index: usize) -> Option<(&'a Archetype, F::State)> {
        #[cfg(feature = "std")]
        unsafe {
            let &(archetype, state) = self.inner.state.get_unchecked(index);
            let archetype = archetypes.get_unchecked(archetype);
            Some((archetype, state))
        }
        #[cfg(not(feature = "std"))]
        {
            let archetype = unsafe { archetypes.get_unchecked(index) };
            let state = F::prepare(archetype)?;
            Some((archetype, state))
        }
    }

    /// Returns `None` if this index should be skipped.
    ///
    /// # Safety
    /// - `index` must be <= the value returned by `archetype_count`
    /// - `archetypes` must match that passed to `archetype_count` and the world passed to `get`
    unsafe fn get_archetype<'a>(&self, archetypes: &'a [Archetype], index: usize) -> Option<&'a Archetype> {
        #[cfg(feature = "std")]
        unsafe {
            let &(archetype, _) = self.inner.state.get_unchecked(index);
            let archetype = archetypes.get_unchecked(archetype);
            Some(archetype)
        }
        #[cfg(not(feature = "std"))]
        {
            let x = unsafe { archetypes.get_unchecked(index) };
            if F::access(x).is_none() {
                return None;
            }
            Some(x)
        }
    }

    pub(super) fn borrow(&self, archetypes: &[Archetype]) {
        #[cfg(feature = "std")]
        {
            for &(archetype, state) in &self.inner.state {
                let archetype = unsafe { archetypes.get_unchecked(archetype) };
                if archetype.is_empty() {
                    continue;
                }
                F::borrow(archetype, state);
            }
        }

        #[cfg(not(feature = "std"))]
        {
            for x in archetypes {
                if x.is_empty() {
                    continue;
                }
                // TODO: Release prior borrows on failure?
                if let Some(state) = F::prepare(x) {
                    F::borrow(x, state);
                }
            }
        }
    }

    pub(super) fn release_borrow(&self, archetypes: &[Archetype]) {
        #[cfg(feature = "std")]
        {
            for &(archetype, state) in &self.inner.state {
                let archetype = unsafe { archetypes.get_unchecked(archetype) };
                if archetype.is_empty() {
                    continue;
                }
                F::release(archetype, state);
            }
        }

        #[cfg(not(feature = "std"))]
        {
            for x in archetypes {
                if x.is_empty() {
                    continue;
                }
                if let Some(state) = F::prepare(x) {
                    F::release(x, state);
                }
            }
        }
    }

    pub(super) fn fetch_all(&self, archetypes: &[Archetype], ticks: QueryTicks) -> Box<[Option<F>]> {
        #[cfg(feature = "std")]
        {
            let mut fetch = (0..archetypes.len()).map(|_| None).collect::<Box<[_]>>();
            for &(archetype_index, state) in &self.inner.state {
                let archetype = &archetypes[archetype_index];
                fetch[archetype_index] = Some(F::execute(archetype, state, ticks));
            }
            fetch
        }
        #[cfg(not(feature = "std"))]
        {
            archetypes.iter().map(|archetype| F::prepare(archetype).map(|state| F::execute(archetype, state, ticks))).collect()
        }
    }
}

impl<F: Fetch> Clone for CachedQuery<F> {
    fn clone(&self) -> Self {
        Self {
            #[cfg(feature = "std")]
            inner: self.inner.clone(),
            #[cfg(not(feature = "std"))]
            _marker: PhantomData,
        }
    }
}

pub(super) struct ArchetypeIter<Q: Query> {
    archetypes: core::ops::Range<usize>,
    cache: CachedQuery<Q::Fetch>,
    ticks: QueryTicks,
}

impl<Q: Query> ArchetypeIter<Q> {
    pub(super) fn new(world: &World, cache: CachedQuery<Q::Fetch>, ticks: QueryTicks) -> Self {
        Self { archetypes: 0..cache.archetype_count(world.archetypes_inner()), cache, ticks }
    }

    /// Safety: `world` must be the same as passed to `new`
    pub(super) unsafe fn next(&mut self, world: &World) -> Option<ChunkIter<Q>> {
        loop {
            let Some((archetype, state)) = self.cache.get_state(world.archetypes_inner(), self.archetypes.next()?) else {
                continue;
            };
            let fetch = Q::Fetch::execute(archetype, state, self.ticks);
            return Some(ChunkIter::new(archetype, fetch));
        }
    }

    pub(super) fn entity_len(&self, world: &World) -> usize {
        if Q::Fetch::HAS_FILTER {
            // Row filters decide membership, so every row of the remaining archetypes must be
            // inspected.
            return self
                .archetypes
                .clone()
                .filter_map(|x| unsafe { self.cache.get_state(world.archetypes_inner(), x) })
                .map(|(archetype, state)| count_filtered::<Q>(archetype, state, self.ticks))
                .sum();
        }
        self.archetypes
            .clone()
            .filter_map(|x| unsafe { self.cache.get_archetype(world.archetypes_inner(), x) })
            .map(|x| x.len() as usize)
            .sum()
    }
}

/// Fetch the item at row `n`, unless `Q`'s row filter rejects it
///
/// # Safety
/// Same as [`Query::get`]; additionally `n` must be in bounds.
#[inline(always)]
pub(super) unsafe fn get_filtered<'a, Q: Query>(meta: &[EntityMeta], fetch: &Q::Fetch, n: usize) -> Option<Q::Item<'a>> {
    if Q::Fetch::HAS_FILTER && !fetch.filter(n) {
        return None;
    }
    Some(Q::get(meta, fetch, n))
}

/// Number of rows of `archetype` that pass `Q`'s row filter
///
/// Only reads change ticks. The caller must hold the borrows of `Q` on `archetype` (the query
/// iterator does), so tick arrays are not being written.
pub(super) fn count_filtered<Q: Query>(archetype: &Archetype, state: <Q::Fetch as Fetch>::State, ticks: QueryTicks) -> usize {
    let fetch = Q::Fetch::execute(archetype, state, ticks);
    // SAFETY: `n < archetype.len()`; borrows are held by the caller (see above)
    (0..archetype.len() as usize).filter(|&n| unsafe { fetch.filter(n) }).count()
}

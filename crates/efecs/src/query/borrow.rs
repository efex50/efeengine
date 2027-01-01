//! World query borrows, iterators, mutable queries, and batched iteration.

use core::marker::PhantomData;

use super::cache::{assert_borrow, ArchetypeIter, CachedQuery, ChunkIter};
use super::combinators::{With, Without};
use super::fetch::{Fetch, Query};
use super::view::View;
use crate::archetype::Archetype;
use crate::entities::EntityMeta;
use crate::tick::{QueryTicks, Tick};
use crate::World;

/// A borrow of a [`World`](crate::World) sufficient to execute the query `Q`
///
/// Note that borrows are not released until this object is dropped.
pub struct QueryBorrow<'w, Q: Query> {
    world: &'w World,
    cache: Option<CachedQuery<Q::Fetch>>,
    ticks: QueryTicks,
}

impl<'w, Q: Query> QueryBorrow<'w, Q> {
    pub(crate) fn new(world: &'w World) -> Self {
        Self { world, cache: None, ticks: world.default_ticks() }
    }

    /// Set the tick window for change filters (`Changed`, `Added`, `Mut::is_changed`) and the
    /// tick stamped by mutable access
    ///
    /// Defaults to `(Tick::new(0), world.change_tick())`, i.e. everything counts as new.
    pub fn with_ticks(mut self, last_run: Tick, this_run: Tick) -> Self {
        self.ticks = QueryTicks { last_run, this_run };
        self
    }

    /// Execute the query
    // The lifetime narrowing here is required for soundness.
    pub fn iter(&mut self) -> QueryIter<'_, Q> {
        let cache = self.borrow().clone();
        unsafe { QueryIter::new(self.world, cache, self.ticks) }
    }

    /// Provide random access to the query results
    pub fn view(&mut self) -> View<'_, Q> {
        let cache = self.borrow().clone();
        unsafe { View::new(self.world.entities_meta(), self.world.archetypes_inner(), cache, self.ticks) }
    }

    /// Like `iter`, but returns child iterators of at most `batch_size` elements
    ///
    /// Useful for distributing work over a threadpool. `batch_size` must be greater than 0.
    // The lifetime narrowing here is required for soundness.
    pub fn iter_batched(&mut self, batch_size: u32) -> BatchedIter<'_, Q> {
        assert!(batch_size > 0, "batch size must be greater than 0");
        let cache = self.borrow().clone();
        unsafe { BatchedIter::new(self.world.entities_meta(), self.world.archetypes_inner(), batch_size, cache, self.ticks) }
    }

    fn borrow(&mut self) -> &CachedQuery<Q::Fetch> {
        self.cache.get_or_insert_with(|| {
            let cache = CachedQuery::get(self.world);
            cache.borrow(self.world.archetypes_inner());
            cache
        })
    }

    /// Transform the query into one that requires another query be satisfied
    ///
    /// Convenient when the values of the components in the other query are not of interest.
    ///
    /// Equivalent to using a query type wrapped in `With`.
    ///
    /// # Example
    /// ```
    /// # use hecs::*;
    /// let mut world = World::new();
    /// let a = world.spawn((123, true, "abc"));
    /// let b = world.spawn((456, false));
    /// let c = world.spawn((42, "def"));
    /// let entities = world.query::<(Entity, &i32)>()
    ///     .with::<&bool>()
    ///     .iter()
    ///     .map(|(e, &i)| (e, i)) // Copy out of the world
    ///     .collect::<Vec<_>>();
    /// assert_eq!(entities.len(), 2);
    /// assert!(entities.contains(&(a, 123)));
    /// assert!(entities.contains(&(b, 456)));
    /// ```
    pub fn with<R: Query>(self) -> QueryBorrow<'w, With<Q, R>> {
        self.transform()
    }

    /// Transform the query into one that skips entities satisfying another
    ///
    /// Equivalent to using a query type wrapped in `Without`.
    ///
    /// # Example
    /// ```
    /// # use hecs::*;
    /// let mut world = World::new();
    /// let a = world.spawn((123, true, "abc"));
    /// let b = world.spawn((456, false));
    /// let c = world.spawn((42, "def"));
    /// let entities = world.query::<(Entity, &i32)>()
    ///     .without::<&bool>()
    ///     .iter()
    ///     .map(|(e, &i)| (e, i)) // Copy out of the world
    ///     .collect::<Vec<_>>();
    /// assert_eq!(entities, &[(c, 42)]);
    /// ```
    pub fn without<R: Query>(self) -> QueryBorrow<'w, Without<Q, R>> {
        self.transform()
    }

    /// Helper to change the type of the query
    fn transform<R: Query>(self) -> QueryBorrow<'w, R> {
        QueryBorrow { world: self.world, cache: None, ticks: self.ticks }
    }
}

unsafe impl<Q: Query> Send for QueryBorrow<'_, Q> where for<'a> Q::Item<'a>: Send {}
unsafe impl<Q: Query> Sync for QueryBorrow<'_, Q> where for<'a> Q::Item<'a>: Send {}

impl<Q: Query> Drop for QueryBorrow<'_, Q> {
    fn drop(&mut self) {
        if let Some(cache) = &self.cache {
            cache.release_borrow(self.world.archetypes_inner());
        }
    }
}

impl<'q, Q: Query> IntoIterator for &'q mut QueryBorrow<'_, Q> {
    type Item = Q::Item<'q>;
    type IntoIter = QueryIter<'q, Q>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// Iterator over the set of entities with the components in `Q`
pub struct QueryIter<'q, Q: Query> {
    world: &'q World,
    archetypes: ArchetypeIter<Q>,
    iter: ChunkIter<Q>,
}

impl<'q, Q: Query> QueryIter<'q, Q> {
    /// # Safety
    ///
    /// `'q` must be sufficient to guarantee that `Q` cannot violate borrow safety, either with
    /// dynamic borrow checks or by representing exclusive access to the `World`. `cache` must be
    /// from `world`.
    unsafe fn new(world: &'q World, cache: CachedQuery<Q::Fetch>, ticks: QueryTicks) -> Self {
        Self { world, archetypes: ArchetypeIter::new(world, cache, ticks), iter: ChunkIter::empty() }
    }
}

unsafe impl<Q: Query> Send for QueryIter<'_, Q> where for<'a> Q::Item<'a>: Send {}
unsafe impl<Q: Query> Sync for QueryIter<'_, Q> where for<'a> Q::Item<'a>: Send {}

impl<'q, Q: Query> Iterator for QueryIter<'q, Q> {
    type Item = Q::Item<'q>;

    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            match unsafe { self.iter.next(self.world.entities_meta()) } {
                None => {
                    // Safety: `self.world` is the same one we passed to `ArchetypeIter::new` just above
                    unsafe {
                        self.iter = self.archetypes.next(self.world)?;
                    }
                    continue;
                }
                Some(components) => {
                    return Some(components);
                }
            }
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = self.len();
        (n, Some(n))
    }

    // We're implementing this because some `Iterator`-consuming methods are
    // implemented using `Iterator::fold`. With an optmized version implemented
    // without actually calling `Iterator::next`, they all benefit from
    // improved performance. See `for_each_100k` bench.
    //
    // TODO: Once `Try` is stable, implement `Iterator::try_fold` instead. This
    // will make *all* `Iterator`-consuming methods rely on that
    // implementation. Also implement it for `PreparedQueryIter` and `Batch`
    fn fold<B, F>(mut self, mut init: B, mut f: F) -> B
    where
        Self: Sized,
        F: FnMut(B, Self::Item) -> B,
    {
        // Each chunk is a local of its own. Kept in `self`, its column pointers could alias the rows
        // that `f` writes, and the loop would reload them for every row instead of vectorizing.
        let meta = self.world.entities_meta();
        init = unsafe { self.iter.fold(meta, init, &mut f) };
        while let Some(mut chunk) = unsafe { self.archetypes.next(self.world) } {
            init = unsafe { chunk.fold(meta, init, &mut f) };
        }
        init
    }
}

impl<Q: Query> ExactSizeIterator for QueryIter<'_, Q> {
    fn len(&self) -> usize {
        self.archetypes.entity_len(self.world) + self.iter.remaining()
    }
}

/// A query builder that's convertible directly into an iterator
pub struct QueryMut<'q, Q: Query> {
    world: &'q mut World,
    ticks: QueryTicks,
    _marker: PhantomData<fn() -> Q>,
}

impl<'q, Q: Query> QueryMut<'q, Q> {
    pub(crate) fn new(world: &'q mut World) -> Self {
        assert_borrow::<Q>();
        let ticks = world.default_ticks();
        Self { world, ticks, _marker: PhantomData }
    }

    /// Set the tick window for change filters and the tick stamped by mutable access
    ///
    /// See [`QueryBorrow::with_ticks`].
    pub fn with_ticks(mut self, last_run: Tick, this_run: Tick) -> Self {
        self.ticks = QueryTicks { last_run, this_run };
        self
    }

    /// Provide random access to the query results
    pub fn view(&mut self) -> View<'_, Q> {
        let cache = CachedQuery::get(self.world);
        unsafe { View::new(self.world.entities_meta(), self.world.archetypes_inner(), cache, self.ticks) }
    }

    /// Transform the query into one that requires another query be satisfied
    ///
    /// See `QueryBorrow::with`
    pub fn with<R: Query>(self) -> QueryMut<'q, With<Q, R>> {
        self.transform()
    }

    /// Transform the query into one that skips entities satisfying another
    ///
    /// See `QueryBorrow::without`
    pub fn without<R: Query>(self) -> QueryMut<'q, Without<Q, R>> {
        self.transform()
    }

    /// Helper to change the type of the query
    fn transform<R: Query>(self) -> QueryMut<'q, R> {
        QueryMut { world: self.world, ticks: self.ticks, _marker: PhantomData }
    }

    /// Like `into_iter`, but returns child iterators of at most `batch_size` elements
    ///
    /// Useful for distributing work over a threadpool.
    pub fn into_iter_batched(self, batch_size: u32) -> BatchedIter<'q, Q> {
        let cache = CachedQuery::get(self.world);
        unsafe { BatchedIter::new(self.world.entities_meta(), self.world.archetypes_inner(), batch_size, cache, self.ticks) }
    }
}

impl<'q, Q: Query> IntoIterator for QueryMut<'q, Q> {
    type Item = <QueryIter<'q, Q> as Iterator>::Item;
    type IntoIter = QueryIter<'q, Q>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        let cache = CachedQuery::get(self.world);
        unsafe { QueryIter::new(self.world, cache, self.ticks) }
    }
}

/// Batched version of [`QueryIter`]
pub struct BatchedIter<'q, Q: Query> {
    _marker: PhantomData<&'q Q>,
    meta: &'q [EntityMeta],
    archetypes: &'q [Archetype],
    index_iter: core::ops::Range<usize>,
    batch_size: u32,
    cache: CachedQuery<Q::Fetch>,
    batch: u32,
    ticks: QueryTicks,
}

impl<'q, Q: Query> BatchedIter<'q, Q> {
    /// # Safety
    ///
    /// `'q` must be sufficient to guarantee that `Q` cannot violate borrow safety, either with
    /// dynamic borrow checks or by representing exclusive access to the `World`.
    unsafe fn new(
        meta: &'q [EntityMeta],
        archetypes: &'q [Archetype],
        batch_size: u32,
        cache: CachedQuery<Q::Fetch>,
        ticks: QueryTicks,
    ) -> Self {
        Self {
            _marker: PhantomData,
            meta,
            archetypes,
            index_iter: (0..cache.archetype_count(archetypes)),
            batch_size,
            cache,
            batch: 0,
            ticks,
        }
    }
}

unsafe impl<Q: Query> Send for BatchedIter<'_, Q> where for<'a> Q::Item<'a>: Send {}
unsafe impl<Q: Query> Sync for BatchedIter<'_, Q> where for<'a> Q::Item<'a>: Send {}

impl<'q, Q: Query> Iterator for BatchedIter<'q, Q> {
    type Item = Batch<'q, Q>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let mut indices = self.index_iter.clone();
            let index = indices.next()?;
            let Some((archetype, state)) = (unsafe { self.cache.get_state(self.archetypes, index) }) else {
                // Skip this archetype entirely
                self.index_iter = indices;
                continue;
            };
            let offset = self.batch_size * self.batch;
            if offset >= archetype.len() {
                // We've yielded the contents of this archetype already
                self.index_iter = indices;
                self.batch = 0;
                continue;
            }
            let fetch = Q::Fetch::execute(archetype, state, self.ticks);
            self.batch += 1;
            let mut state = ChunkIter::new(archetype, fetch);
            state.position = offset as usize;
            state.len = (offset + self.batch_size.min(archetype.len() - offset)) as usize;
            return Some(Batch { meta: self.meta, state });
        }
    }
}

/// A sequence of entities yielded by [`BatchedIter`]
pub struct Batch<'q, Q: Query> {
    meta: &'q [EntityMeta],
    state: ChunkIter<Q>,
}

impl<'q, Q: Query> Iterator for Batch<'q, Q> {
    type Item = Q::Item<'q>;

    fn next(&mut self) -> Option<Self::Item> {
        unsafe { self.state.next(self.meta) }
    }

    fn fold<B, F>(mut self, init: B, f: F) -> B
    where
        Self: Sized,
        F: FnMut(B, Self::Item) -> B,
    {
        unsafe { self.state.fold(self.meta, init, f) }
    }
}

unsafe impl<Q: Query> Send for Batch<'_, Q> where for<'a> Q::Item<'a>: Send {}
unsafe impl<Q: Query> Sync for Batch<'_, Q> where for<'a> Q::Item<'a>: Send {}

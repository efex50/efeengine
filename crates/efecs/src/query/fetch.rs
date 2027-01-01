//! Core query traits and primitive, tick, and optional fetches.

use core::marker::PhantomData;
use core::ptr::NonNull;

use crate::archetype::{Archetype, ComponentId};
use crate::entities::EntityMeta;
use crate::tick::{ComponentTicks, QueryTicks, Tick};
use crate::{Component, Entity};

/// A collection of component types to fetch from a [`World`](crate::World)
///
/// See [`World::query`] for detailed discussion.
///
/// The interface of this trait is a private implementation detail.
pub trait Query {
    /// Type of results yielded by the query
    ///
    /// This is usually the same type as the query itself, except with an appropriate lifetime.
    type Item<'a>;

    #[doc(hidden)]
    type Fetch: Fetch;

    #[doc(hidden)]
    /// Access the `n`th item in this archetype, an entity with generation `generation`, without bounds checking
    ///
    /// # Safety
    /// - Must only be called after [`Fetch::borrow`] or with exclusive access to the archetype
    /// - [`Fetch::release`] must not be called while `'a` is still live
    /// - Bounds-checking must be performed externally
    /// - Any resulting borrows must be legal (e.g. no &mut to something another iterator might access)
    unsafe fn get<'a>(meta: &[EntityMeta], fetch: &Self::Fetch, n: usize) -> Self::Item<'a>;
}

/// Marker trait indicating whether a given [`Query`] will not produce unique references
#[allow(clippy::missing_safety_doc)]
pub unsafe trait QueryShared {}

/// Streaming iterators over contiguous homogeneous ranges of components
#[allow(clippy::missing_safety_doc)]
pub unsafe trait Fetch: Clone + Sized + 'static {
    /// The type of the data which can be cached to speed up retrieving
    /// the relevant type states from a matching [`Archetype`]
    type State: Copy + Send + Sync;

    /// A value on which `get` may never be called
    fn dangling() -> Self;

    /// How this query will access `archetype`, if at all
    fn access(archetype: &Archetype) -> Option<Access>;

    /// Acquire dynamic borrows from `archetype`
    fn borrow(archetype: &Archetype, state: Self::State);
    /// Look up state for `archetype` if it should be traversed
    fn prepare(archetype: &Archetype) -> Option<Self::State>;
    /// Construct a `Fetch` for `archetype` based on the associated state
    ///
    /// `ticks` is the window that change filters are evaluated in, and the tick that mutable
    /// access to tracked components is stamped with.
    fn execute(archetype: &Archetype, state: Self::State, ticks: QueryTicks) -> Self;
    /// Release dynamic borrows acquired by `borrow`
    fn release(archetype: &Archetype, state: Self::State);

    /// Whether [`filter`](Self::filter) can ever return `false`
    ///
    /// Lets iteration skip the per-row check entirely for queries without change filters.
    const HAS_FILTER: bool = false;

    /// Whether the entity at row `n` of the archetype this was executed for is accepted
    ///
    /// Only meaningful, and only called, when `HAS_FILTER` is true.
    ///
    /// # Safety
    /// `n` must be in bounds for the archetype, and the dynamic borrows from `borrow` (or
    /// exclusive access) must be in effect.
    #[inline(always)]
    unsafe fn filter(&self, n: usize) -> bool {
        let _ = n;
        true
    }

    /// Invoke `f` for every component type that may be borrowed and whether the borrow is unique
    fn for_each_borrow(f: impl FnMut(ComponentId, bool));
}

/// Type of access a [`Query`] may have to an [`Archetype`]
#[derive(Debug, Copy, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub enum Access {
    /// Read entity IDs only, no components
    Iterate,
    /// Read components
    Read,
    /// Read and write components
    Write,
}

impl Query for Entity {
    type Item<'q> = Entity;
    type Fetch = FetchEntity;

    unsafe fn get<'q>(meta: &[EntityMeta], fetch: &Self::Fetch, n: usize) -> Self::Item<'q> {
        let id = fetch.0.as_ptr().add(n).read();
        Entity { id, generation: meta.get_unchecked(id as usize).generation }
    }
}
unsafe impl QueryShared for Entity {}

#[doc(hidden)]
#[derive(Clone)]
pub struct FetchEntity(NonNull<u32>);

unsafe impl Fetch for FetchEntity {
    type State = ();

    fn dangling() -> Self {
        Self(NonNull::dangling())
    }

    fn access(_: &Archetype) -> Option<Access> {
        Some(Access::Iterate)
    }

    fn borrow(_: &Archetype, (): Self::State) {}

    fn prepare(_: &Archetype) -> Option<Self::State> {
        Some(())
    }

    fn execute(archetype: &Archetype, (): Self::State, _: QueryTicks) -> Self {
        Self(archetype.entities())
    }

    fn release(_: &Archetype, (): Self::State) {}

    fn for_each_borrow(_: impl FnMut(ComponentId, bool)) {}
}

impl<T: Component> Query for &'_ T {
    type Item<'q> = &'q T;

    type Fetch = FetchRead<T>;

    unsafe fn get<'q>(_: &[EntityMeta], fetch: &FetchRead<T>, n: usize) -> &'q T {
        &*fetch.0.as_ptr().add(n)
    }
}

unsafe impl<T> QueryShared for &'_ T {}

#[doc(hidden)]
pub struct FetchRead<T>(NonNull<T>);

unsafe impl<T: Component> Fetch for FetchRead<T> {
    type State = usize;

    fn dangling() -> Self {
        Self(NonNull::dangling())
    }

    fn access(archetype: &Archetype) -> Option<Access> {
        if archetype.has::<T>() {
            Some(Access::Read)
        } else {
            None
        }
    }

    fn borrow(archetype: &Archetype, state: Self::State) {
        archetype.borrow::<T>(state);
    }
    fn prepare(archetype: &Archetype) -> Option<Self::State> {
        archetype.get_state::<T>()
    }
    fn execute(archetype: &Archetype, state: Self::State, _: QueryTicks) -> Self {
        unsafe { Self(archetype.get_base(state)) }
    }
    fn release(archetype: &Archetype, state: Self::State) {
        archetype.release::<T>(state);
    }

    fn for_each_borrow(mut f: impl FnMut(ComponentId, bool)) {
        f(ComponentId::of::<T>(), false);
    }
}

impl<T> Clone for FetchRead<T> {
    #[inline]
    fn clone(&self) -> Self {
        Self(self.0)
    }
}

impl<T: Component> Query for &'_ mut T {
    type Item<'q> = &'q mut T;

    type Fetch = FetchWrite<T>;

    unsafe fn get<'q>(_: &[EntityMeta], fetch: &FetchWrite<T>, n: usize) -> &'q mut T {
        if let Some(ticks) = fetch.ticks {
            // SAFETY: the caller guarantees `n` is in bounds and that the column is uniquely
            // borrowed (see `Query::get`), which covers its tick array; slots `0..len` of a
            // tracked column are initialized.
            (*ticks.as_ptr().add(n)).changed = fetch.this_run;
        }
        &mut *fetch.base.as_ptr().add(n)
    }
}

#[doc(hidden)]
pub struct FetchWrite<T> {
    base: NonNull<T>,
    /// Tick array of the column, if tracked
    ticks: Option<NonNull<ComponentTicks>>,
    this_run: Tick,
}

unsafe impl<T: Component> Fetch for FetchWrite<T> {
    type State = usize;

    fn dangling() -> Self {
        Self { base: NonNull::dangling(), ticks: None, this_run: Tick::new(0) }
    }

    fn access(archetype: &Archetype) -> Option<Access> {
        if archetype.has::<T>() {
            Some(Access::Write)
        } else {
            None
        }
    }

    fn borrow(archetype: &Archetype, state: Self::State) {
        archetype.borrow_mut::<T>(state);
    }
    #[allow(clippy::needless_question_mark)]
    fn prepare(archetype: &Archetype) -> Option<Self::State> {
        Some(archetype.get_state::<T>()?)
    }
    fn execute(archetype: &Archetype, state: Self::State, ticks: QueryTicks) -> Self {
        unsafe { Self { base: archetype.get_base::<T>(state), ticks: archetype.get_ticks_base(state), this_run: ticks.this_run } }
    }
    fn release(archetype: &Archetype, state: Self::State) {
        archetype.release_mut::<T>(state);
    }

    fn for_each_borrow(mut f: impl FnMut(ComponentId, bool)) {
        f(ComponentId::of::<T>(), true);
    }
}

impl<T> Clone for FetchWrite<T> {
    #[inline]
    fn clone(&self) -> Self {
        Self { base: self.base, ticks: self.ticks, this_run: self.this_run }
    }
}

/// Mutable access to a component that stamps its change tick only when actually written through
///
/// `Mut<T>` is a query item: `world.query::<(Entity, Mut<Pos>)>()`. Unlike `&mut T`, which stamps
/// the component as changed as soon as it is fetched, `Mut<T>` stamps only when it is mutably
/// dereferenced (or [`set_changed`](Self::set_changed) /
/// [`into_inner`](Self::into_inner) is called). It also exposes whether the component was added
/// or changed since the query's `last_run`.
///
/// If the component's column is not tracked (see
/// [`World::track_changes`](crate::World::track_changes)), nothing is stamped and
/// [`is_added`](Self::is_added)/[`is_changed`](Self::is_changed) return `true`.
pub struct Mut<'a, T> {
    value: &'a mut T,
    ticks: Option<&'a mut ComponentTicks>,
    last_run: Tick,
    this_run: Tick,
}

impl<'a, T> Mut<'a, T> {
    /// Whether the component was added since the query's `last_run`
    pub fn is_added(&self) -> bool {
        self.ticks.as_ref().map_or(true, |t| t.added.is_newer_than(self.last_run, self.this_run))
    }

    /// Whether the component was changed (or added) since the query's `last_run`
    pub fn is_changed(&self) -> bool {
        self.ticks.as_ref().map_or(true, |t| t.changed.is_newer_than(self.last_run, self.this_run))
    }

    /// Mark the component as changed at the query's `this_run` without dereferencing it mutably
    pub fn set_changed(&mut self) {
        if let Some(t) = self.ticks.as_mut() {
            t.changed = self.this_run;
        }
    }

    /// Access the component mutably without marking it as changed
    pub fn bypass_change_detection(&mut self) -> &mut T {
        self.value
    }

    /// Consume this, marking the component changed and returning the plain reference
    pub fn into_inner(mut self) -> &'a mut T {
        self.set_changed();
        self.value
    }
}

impl<T> core::ops::Deref for Mut<'_, T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &T {
        self.value
    }
}

impl<T> core::ops::DerefMut for Mut<'_, T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut T {
        self.set_changed();
        self.value
    }
}

impl<T: core::fmt::Debug> core::fmt::Debug for Mut<'_, T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.value.fmt(f)
    }
}

impl<T: Component> Query for Mut<'_, T> {
    type Item<'q> = Mut<'q, T>;

    type Fetch = FetchMut<T>;

    unsafe fn get<'q>(_: &[EntityMeta], fetch: &FetchMut<T>, n: usize) -> Mut<'q, T> {
        Mut {
            value: &mut *fetch.base.as_ptr().add(n),
            // SAFETY: the caller guarantees `n` is in bounds and the column is uniquely borrowed,
            // which covers the tick array; slots `0..len` of a tracked column are initialized.
            ticks: fetch.ticks.map(|t| &mut *t.as_ptr().add(n)),
            last_run: fetch.last_run,
            this_run: fetch.this_run,
        }
    }
}

#[doc(hidden)]
pub struct FetchMut<T> {
    base: NonNull<T>,
    ticks: Option<NonNull<ComponentTicks>>,
    last_run: Tick,
    this_run: Tick,
}

unsafe impl<T: Component> Fetch for FetchMut<T> {
    type State = usize;

    fn dangling() -> Self {
        Self { base: NonNull::dangling(), ticks: None, last_run: Tick::new(0), this_run: Tick::new(0) }
    }

    fn access(archetype: &Archetype) -> Option<Access> {
        if archetype.has::<T>() {
            Some(Access::Write)
        } else {
            None
        }
    }

    fn borrow(archetype: &Archetype, state: Self::State) {
        archetype.borrow_mut::<T>(state);
    }
    fn prepare(archetype: &Archetype) -> Option<Self::State> {
        archetype.get_state::<T>()
    }
    fn execute(archetype: &Archetype, state: Self::State, ticks: QueryTicks) -> Self {
        unsafe {
            Self {
                base: archetype.get_base::<T>(state),
                ticks: archetype.get_ticks_base(state),
                last_run: ticks.last_run,
                this_run: ticks.this_run,
            }
        }
    }
    fn release(archetype: &Archetype, state: Self::State) {
        archetype.release_mut::<T>(state);
    }

    fn for_each_borrow(mut f: impl FnMut(ComponentId, bool)) {
        f(ComponentId::of::<T>(), true);
    }
}

impl<T> Clone for FetchMut<T> {
    #[inline]
    fn clone(&self) -> Self {
        Self { base: self.base, ticks: self.ticks, last_run: self.last_run, this_run: self.this_run }
    }
}

/// Filter matching entities whose `T` component was changed (or added) since the query's
/// `last_run`
///
/// Like [`With`], requires `T` to be present; the query item is `()`. Takes a shared borrow of the
/// `T` column (it reads the column's change ticks), so it cannot be combined with `&mut T` or
/// `Mut<T>` in one query; use [`Mut::is_changed`] for that.
///
/// If `T` is not tracked (see [`World::track_changes`](crate::World::track_changes)), this matches
/// every entity that has a `T`. Not applied inside `Option`, `Satisfies`, or the right-hand side
/// of `With`/`Without`; inside [`Or`], a side that is present contributes its filter.
///
/// Queries with change filters do not know their length cheaply: `len()`/`size_hint()` on their
/// iterators count the matching rows.
///
/// ```
/// # use hecs::*;
/// let mut world = World::new();
/// world.track_changes::<i32>();
/// let a = world.spawn((1,));
/// world.increment_change_tick();
/// let b = world.spawn((2,));
/// let since = world.change_tick();
/// let seen: Vec<_> = world
///     .query::<(Entity, Added<i32>)>()
///     .with_ticks(Tick::new(1), since)
///     .iter()
///     .map(|(e, ())| e)
///     .collect();
/// assert_eq!(seen, [b]);
/// # let _ = a;
/// ```
pub struct Changed<T>(PhantomData<fn() -> T>);

/// Filter matching entities whose `T` component was added since the query's `last_run`
///
/// See [`Changed`].
pub struct Added<T>(PhantomData<fn() -> T>);

impl<T: Component> Query for Changed<T> {
    type Item<'q> = ();
    type Fetch = FetchTickFilter<T, false>;

    unsafe fn get<'q>(_: &[EntityMeta], _: &Self::Fetch, _: usize) -> Self::Item<'q> {}
}

unsafe impl<T> QueryShared for Changed<T> {}

impl<T: Component> Query for Added<T> {
    type Item<'q> = ();
    type Fetch = FetchTickFilter<T, true>;

    unsafe fn get<'q>(_: &[EntityMeta], _: &Self::Fetch, _: usize) -> Self::Item<'q> {}
}

unsafe impl<T> QueryShared for Added<T> {}

#[doc(hidden)]
pub struct FetchTickFilter<T, const ADDED: bool> {
    ticks: Option<NonNull<ComponentTicks>>,
    last_run: Tick,
    this_run: Tick,
    _marker: PhantomData<fn() -> T>,
}

unsafe impl<T: Component, const ADDED: bool> Fetch for FetchTickFilter<T, ADDED> {
    type State = usize;

    const HAS_FILTER: bool = true;

    fn dangling() -> Self {
        Self { ticks: None, last_run: Tick::new(0), this_run: Tick::new(0), _marker: PhantomData }
    }

    fn access(archetype: &Archetype) -> Option<Access> {
        if archetype.has::<T>() {
            Some(Access::Read)
        } else {
            None
        }
    }

    fn borrow(archetype: &Archetype, state: Self::State) {
        archetype.borrow::<T>(state);
    }
    fn prepare(archetype: &Archetype) -> Option<Self::State> {
        archetype.get_state::<T>()
    }
    fn execute(archetype: &Archetype, state: Self::State, ticks: QueryTicks) -> Self {
        Self { ticks: archetype.get_ticks_base(state), last_run: ticks.last_run, this_run: ticks.this_run, _marker: PhantomData }
    }
    fn release(archetype: &Archetype, state: Self::State) {
        archetype.release::<T>(state);
    }

    fn for_each_borrow(mut f: impl FnMut(ComponentId, bool)) {
        f(ComponentId::of::<T>(), false);
    }

    #[inline(always)]
    unsafe fn filter(&self, n: usize) -> bool {
        match self.ticks {
            // Untracked columns carry no history: everything counts as new.
            None => true,
            Some(ticks) => {
                // SAFETY: `n < len`, so the slot is initialized; the shared borrow taken by
                // `borrow` excludes writers of the tick array.
                let t = &*ticks.as_ptr().add(n);
                let tick = if ADDED { t.added } else { t.changed };
                tick.is_newer_than(self.last_run, self.this_run)
            }
        }
    }
}

impl<T, const ADDED: bool> Clone for FetchTickFilter<T, ADDED> {
    #[inline]
    fn clone(&self) -> Self {
        Self { ticks: self.ticks, last_run: self.last_run, this_run: self.this_run, _marker: PhantomData }
    }
}

/// Query item returning the [`ComponentTicks`] of `T` for each matching entity
/// (`None` if `T` is not tracked).
///
/// Reads directly from the archetype's tick column without per-entity lookups.
pub struct Ticks<T>(PhantomData<fn() -> T>);

impl<T: Component> Query for Ticks<T> {
    type Item<'q> = Option<ComponentTicks>;
    type Fetch = FetchTicks<T>;

    #[inline(always)]
    unsafe fn get<'q>(_: &[EntityMeta], fetch: &Self::Fetch, n: usize) -> Self::Item<'q> {
        fetch.ticks.map(|ticks| {
            // SAFETY: `n < len`, so the slot is initialized; the shared borrow taken by
            // `borrow` excludes writers of the tick array.
            unsafe { ticks.as_ptr().add(n).read() }
        })
    }
}

unsafe impl<T> QueryShared for Ticks<T> {}

#[doc(hidden)]
pub struct FetchTicks<T> {
    ticks: Option<NonNull<ComponentTicks>>,
    _marker: PhantomData<fn() -> T>,
}

unsafe impl<T: Component> Fetch for FetchTicks<T> {
    type State = usize;

    fn dangling() -> Self {
        Self { ticks: None, _marker: PhantomData }
    }

    fn access(archetype: &Archetype) -> Option<Access> {
        if archetype.has::<T>() {
            Some(Access::Read)
        } else {
            None
        }
    }

    fn borrow(archetype: &Archetype, state: Self::State) {
        archetype.borrow::<T>(state);
    }

    fn prepare(archetype: &Archetype) -> Option<Self::State> {
        archetype.get_state::<T>()
    }

    fn execute(archetype: &Archetype, state: Self::State, _ticks: QueryTicks) -> Self {
        Self { ticks: archetype.get_ticks_base(state), _marker: PhantomData }
    }

    fn release(archetype: &Archetype, state: Self::State) {
        archetype.release::<T>(state);
    }

    fn for_each_borrow(mut f: impl FnMut(ComponentId, bool)) {
        f(ComponentId::of::<T>(), false);
    }
}

impl<T> Clone for FetchTicks<T> {
    #[inline]
    fn clone(&self) -> Self {
        Self { ticks: self.ticks, _marker: PhantomData }
    }
}

impl<T: Query> Query for Option<T> {
    type Item<'q> = Option<T::Item<'q>>;

    type Fetch = TryFetch<T::Fetch>;

    unsafe fn get<'q>(meta: &[EntityMeta], fetch: &TryFetch<T::Fetch>, n: usize) -> Option<T::Item<'q>> {
        Some(T::get(meta, fetch.0.as_ref()?, n))
    }
}

unsafe impl<T: QueryShared> QueryShared for Option<T> {}

#[doc(hidden)]
#[derive(Clone)]
pub struct TryFetch<T>(Option<T>);

unsafe impl<T: Fetch> Fetch for TryFetch<T> {
    type State = Option<T::State>;

    fn dangling() -> Self {
        Self(None)
    }

    fn access(archetype: &Archetype) -> Option<Access> {
        Some(T::access(archetype).unwrap_or(Access::Iterate))
    }

    fn borrow(archetype: &Archetype, state: Self::State) {
        if let Some(state) = state {
            T::borrow(archetype, state);
        }
    }
    fn prepare(archetype: &Archetype) -> Option<Self::State> {
        Some(T::prepare(archetype))
    }
    fn execute(archetype: &Archetype, state: Self::State, ticks: QueryTicks) -> Self {
        Self(state.map(|state| T::execute(archetype, state, ticks)))
    }
    fn release(archetype: &Archetype, state: Self::State) {
        if let Some(state) = state {
            T::release(archetype, state);
        }
    }

    fn for_each_borrow(f: impl FnMut(ComponentId, bool)) {
        T::for_each_borrow(f);
    }
}

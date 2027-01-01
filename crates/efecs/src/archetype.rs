//! Archetype storage, component metadata, tick columns, and column views.

mod columns;
mod ticks;
mod types;

use crate::alloc::alloc::{alloc, dealloc, Layout};
use crate::alloc::boxed::Box;
use crate::alloc::{vec, vec::Vec};
use core::any::type_name;
use core::ptr::{self, NonNull};

pub use self::columns::{ArchetypeColumn, ArchetypeColumnMut, DynColumn};
use self::ticks::{alloc_ticks, free_ticks};
use self::types::OrderedTypeIdMap;
pub use self::types::{ComponentId, DynamicId, TypeIdMap, TypeInfo};
use crate::borrow::AtomicBorrow;
use crate::query::Fetch;
use crate::tick::{ComponentTicks, Tick};
use crate::{Access, Component, ComponentRef, Query};

/// A collection of entities having the same component types
///
/// Accessing `Archetype`s is only required in niche cases. Typical use should go through the
/// [`World`](crate::World).
pub struct Archetype {
    types: Vec<TypeInfo>,
    type_ids: Box<[ComponentId]>,
    index: OrderedTypeIdMap<ComponentId, usize>,
    len: u32,
    entities: Box<[u32]>,
    /// One allocation per type, in the same order as `types`
    data: Box<[Data]>,
    /// Number of columns in `data` that have a tick array
    tracked: usize,
}

impl Archetype {
    fn assert_type_info(types: &[TypeInfo]) {
        types.windows(2).for_each(|x| match x[0].cmp(&x[1]) {
            core::cmp::Ordering::Less => (),
            #[cfg(debug_assertions)]
            core::cmp::Ordering::Equal => panic!(
                "attempted to allocate entity with duplicate {} components; \
                 each type must occur at most once!",
                x[0].type_name
            ),
            #[cfg(not(debug_assertions))]
            core::cmp::Ordering::Equal => panic!(
                "attempted to allocate entity with duplicate components; \
                 each type must occur at most once!"
            ),
            core::cmp::Ordering::Greater => panic!("type info is unsorted"),
        });
    }

    pub(crate) fn new(types: Vec<TypeInfo>) -> Self {
        let max_align = types.first().map_or(1, |ty| ty.layout.align());
        Self::assert_type_info(&types);
        let component_count = types.len();
        Self {
            index: OrderedTypeIdMap::new(types.iter().enumerate().map(|(i, ty)| (ty.id, i))),
            type_ids: types.iter().map(|ty| ty.id()).collect(),
            types,
            entities: Box::new([]),
            len: 0,
            data: (0..component_count)
                .map(|_| Data { state: AtomicBorrow::new(), storage: NonNull::new(max_align as *mut u8).unwrap(), ticks: None })
                .collect(),
            tracked: 0,
        }
    }

    pub(crate) fn clear(&mut self) {
        // Take the length before running any destructor. `Drop for Archetype`
        // calls this function, so if a component's `Drop` unwinds and the
        // length is still set, every component is destroyed a second time.
        // Components not reached before the unwind are leaked instead.
        let len = self.len;
        self.len = 0;
        for (ty, data) in self.types.iter().zip(&*self.data) {
            for index in 0..len {
                unsafe {
                    let removed = data.storage.as_ptr().add(index as usize * ty.layout.size());
                    (ty.drop)(removed);
                }
            }
        }
    }

    /// Whether this archetype contains `T` components
    pub fn has<T: Component>(&self) -> bool {
        self.has_component(ComponentId::of::<T>())
    }

    /// Whether this archetype contains components identified by `id`
    pub fn has_component(&self, id: ComponentId) -> bool {
        self.index.contains_key(&id)
    }

    /// Find the state index associated with `T`, if present
    pub(crate) fn get_state<T: Component>(&self) -> Option<usize> {
        self.index.get(&ComponentId::of::<T>()).copied()
    }

    /// Get the address of the first `T` component using an index from `get_state::<T>`
    ///
    /// # Safety
    /// - `state` must be associated with a component of type `T`
    pub(crate) unsafe fn get_base<T: Component>(&self, state: usize) -> NonNull<T> {
        debug_assert_eq!(self.types[state].id, ComponentId::of::<T>());

        unsafe { NonNull::new_unchecked(self.data.get_unchecked(state).storage.as_ptr().cast::<T>()) }
    }

    /// Pointer to the first element of the tick array of column `state`, if it is tracked
    ///
    /// The array has [`capacity`](Self::capacity) slots, of which the first `len` are
    /// initialized. It may only be accessed while holding the column's dynamic borrow (shared to
    /// read, unique to write) or with exclusive access to the archetype.
    #[inline]
    pub(crate) fn get_ticks_base(&self, state: usize) -> Option<NonNull<ComponentTicks>> {
        self.data[state].ticks
    }

    /// The column index of `id`, if present
    pub(crate) fn state_of(&self, id: ComponentId) -> Option<usize> {
        self.index.get(&id).copied()
    }

    /// Whether any column of this archetype is tracked
    #[inline]
    pub(crate) fn has_tracked(&self) -> bool {
        self.tracked != 0
    }

    /// Copy row `si` of `src` into row `di` of `dst` (component data and ticks) for every
    /// component that both have
    ///
    /// Components only in `dst` are left untouched; components only in `src` are neither dropped
    /// nor moved, so the caller must account for them.
    ///
    /// # Safety
    /// `si < src.len`, `di < dst.len`, components must be moved (not duplicated) by the caller
    /// afterwards, e.g. by removing row `si` from `src` without dropping.
    pub(crate) unsafe fn move_shared_row(src: &Archetype, si: u32, dst: &mut Archetype, di: u32, now: Tick) {
        for (info, dst_data) in dst.types.iter().zip(&*dst.data) {
            let Some(&src_state) = src.index.get(&info.id) else {
                continue;
            };
            let size = info.layout.size();
            // SAFETY: both rows are in bounds of columns with identical layout for `info.id`
            // (the same id always has the same layout within a world), and distinct archetypes
            // never alias.
            unsafe {
                ptr::copy_nonoverlapping(
                    src.data[src_state].storage.as_ptr().add(si as usize * size),
                    dst_data.storage.as_ptr().add(di as usize * size),
                    size,
                );
            }
        }
        // SAFETY: same bounds contract as above
        unsafe { Self::copy_ticks_from(dst, di, src, si, None, now) };
    }

    /// Move every row of `self` into `dst`, which must have a subset of the components of `self`
    ///
    /// Rows keep their order and are appended to `dst`; returns the index of the first appended
    /// row. Components of `self` that `dst` lacks are discarded without being dropped, so the
    /// caller must ensure they need no drop. Entity IDs are moved along; the caller must fix up
    /// entity locations.
    ///
    /// # Safety
    /// Every type of `dst` must also be in `self` with an identical layout, and `self` must not
    /// hold droppable components that `dst` lacks.
    pub(crate) unsafe fn drain_into(&mut self, dst: &mut Archetype, now: Tick) -> u32 {
        let n = self.len;
        let base = dst.len;
        dst.reserve(n);
        for (info, dst_data) in dst.types.iter().zip(&*dst.data) {
            let src_state = *self.index.get(&info.id).expect("drain target is not a subset");
            let size = info.layout.size();
            // SAFETY: `dst` has capacity for `base + n` rows after `reserve`; `self` has `n`
            // initialized rows; the archetypes are distinct.
            unsafe {
                ptr::copy_nonoverlapping(
                    self.data[src_state].storage.as_ptr(),
                    dst_data.storage.as_ptr().add(base as usize * size),
                    n as usize * size,
                );
            }
        }
        dst.entities[base as usize..(base + n) as usize].copy_from_slice(&self.entities[0..n as usize]);
        dst.len = base + n;
        // Tick arrays: copy where both sides are tracked, stamp `now` otherwise.
        for (info, dst_data) in dst.types.iter().zip(&*dst.data) {
            let Some(dst_ticks) = dst_data.ticks else {
                continue;
            };
            let src_ticks = self.index.get(&info.id).and_then(|&s| self.data[s].ticks);
            for i in 0..n as usize {
                let value = match src_ticks {
                    // SAFETY: `i < n = self.len`: initialized
                    Some(t) => unsafe { t.as_ptr().add(i).read() },
                    None => ComponentTicks { added: now, changed: now },
                };
                // SAFETY: `base + i < dst.len <= capacity`
                unsafe { dst_ticks.as_ptr().add(base as usize + i).write(value) };
            }
        }
        self.len = 0;
        base
    }

    /// Whole-column byte view of a dynamic component, with a shared dynamic borrow
    ///
    /// Returns `None` if `id` is not a [`ComponentId::Dynamic`] present in this archetype.
    /// Panics if the column is already uniquely borrowed.
    pub fn dynamic_column(&self, id: ComponentId) -> Option<DynColumn<'_>> {
        if !matches!(id, ComponentId::Dynamic(_)) {
            return None;
        }
        let state = *self.index.get(&id)?;
        if !self.data[state].state.borrow() {
            panic!("dynamic component {:?} already borrowed uniquely", id);
        }
        let size = self.types[state].layout.size();
        Some(DynColumn { archetype: self, state, ptr: self.data[state].storage, len: self.len as usize * size })
    }

    /// Borrow all components of a single type from these entities, if present
    ///
    /// `T` must be a shared or unique reference to a component type.
    ///
    /// Useful for efficient serialization.
    pub fn get<'a, T: ComponentRef<'a>>(&'a self) -> Option<T::Column> {
        T::get_column(self)
    }

    pub(crate) fn borrow<T: Component>(&self, state: usize) {
        assert_eq!(self.types[state].id, ComponentId::of::<T>());

        if !self.data[state].state.borrow() {
            panic!("{} already borrowed uniquely", type_name::<T>());
        }
    }

    pub(crate) unsafe fn borrow_raw(&self, state: usize) {
        if !self.data[state].state.borrow() {
            panic!("state index {} already borrowed uniquely", state);
        }
    }

    pub(crate) fn borrow_mut<T: Component>(&self, state: usize) {
        assert_eq!(self.types[state].id, ComponentId::of::<T>());

        if !self.data[state].state.borrow_mut() {
            panic!("{} already borrowed", type_name::<T>());
        }
    }

    pub(crate) fn release<T: Component>(&self, state: usize) {
        assert_eq!(self.types[state].id, ComponentId::of::<T>());
        self.data[state].state.release();
    }

    pub(crate) fn release_mut<T: Component>(&self, state: usize) {
        assert_eq!(self.types[state].id, ComponentId::of::<T>());
        self.data[state].state.release_mut();
    }

    /// Try to take the unique borrow of column `state`; returns whether it succeeded
    pub(crate) unsafe fn borrow_mut_raw(&self, state: usize) -> bool {
        self.data[state].state.borrow_mut()
    }

    pub(crate) unsafe fn release_raw(&self, state: usize) {
        self.data[state].state.release();
    }

    pub(crate) unsafe fn release_raw_mut(&self, state: usize) {
        self.data[state].state.release_mut();
    }

    /// Number of entities in this archetype
    #[inline]
    pub fn len(&self) -> u32 {
        self.len
    }

    /// Whether this archetype contains no entities
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub(crate) fn entities(&self) -> NonNull<u32> {
        unsafe { NonNull::new_unchecked(self.entities.as_ptr() as *mut _) }
    }

    pub(crate) fn entity_id(&self, index: u32) -> u32 {
        self.entities[index as usize]
    }

    #[inline]
    pub(crate) fn set_entity_id(&mut self, index: usize, id: u32) {
        self.entities[index] = id;
    }

    pub(crate) fn types(&self) -> &[TypeInfo] {
        &self.types
    }

    pub(crate) fn type_ids(&self) -> &[ComponentId] {
        &self.type_ids
    }

    /// Enumerate the types of the components of entities stored in this archetype.
    ///
    /// Convenient for dispatching logic which needs to be performed on sets of type ids.  For
    /// example, suppose you're building a scripting system, and you want to integrate the scripting
    /// language with your ECS. This functionality allows you to iterate through all of the
    /// archetypes of the world with [`World::archetypes()`](crate::World::archetypes()) and extract
    /// all possible combinations of component types which are currently stored in the `World`.
    /// From there, you can then create a mapping of archetypes to wrapper objects for your
    /// scripting language that provide functionality based off of the components of any given
    /// [`Entity`], and bind them onto an [`Entity`] when passed into your scripting language by
    /// looking up the [`Entity`]'s archetype using
    /// [`EntityRef::component_types`](crate::EntityRef::component_types).
    ///
    /// [`Entity`]: crate::Entity
    pub fn component_types(&self) -> impl ExactSizeIterator<Item = ComponentId> + '_ {
        self.types.iter().map(|typeinfo| typeinfo.id)
    }

    /// `index` must be in-bounds or just past the end
    pub(crate) unsafe fn get_ptr(&self, ty: ComponentId, size: usize, index: u32) -> Option<NonNull<u8>> {
        debug_assert!(index <= self.len);
        Some(NonNull::new_unchecked(
            self.data.get_unchecked(*self.index.get(&ty)?).storage.as_ptr().add(size * index as usize).cast::<u8>(),
        ))
    }

    /// Every type must be written immediately after this call
    ///
    /// The ticks of every tracked column in the new row are set to `now` (added and changed).
    pub(crate) unsafe fn allocate(&mut self, id: u32, now: Tick) -> u32 {
        if self.len as usize == self.entities.len() {
            self.grow(64);
        }

        let index = self.len;
        self.entities[index as usize] = id;
        self.len += 1;
        self.stamp_new_row(index, now);
        index
    }

    pub(crate) unsafe fn set_len(&mut self, len: u32) {
        debug_assert!(len <= self.capacity());
        self.len = len;
    }

    pub(crate) fn reserve(&mut self, additional: u32) {
        if additional > (self.capacity() - self.len()) {
            let increment = additional - (self.capacity() - self.len());
            self.grow(increment.max(64));
        }
    }

    pub(crate) fn capacity(&self) -> u32 {
        self.entities.len() as u32
    }

    /// Increase capacity by at least `min_increment`
    fn grow(&mut self, min_increment: u32) {
        // Double capacity or increase it by `min_increment`, whichever is larger.
        self.grow_exact(self.capacity().max(min_increment))
    }

    /// Increase capacity by exactly `increment`
    fn grow_exact(&mut self, increment: u32) {
        let old_count = self.len as usize;
        let old_cap = self.entities.len();
        let new_cap = self.entities.len() + increment as usize;
        let mut new_entities = vec![!0; new_cap].into_boxed_slice();
        new_entities[0..old_count].copy_from_slice(&self.entities[0..old_count]);
        // `self.entities.len()` is the capacity `Drop` frees the columns with, so it is only
        // replaced together with `self.data` below: if building the new columns panics
        // (capacity overflow), the archetype still describes the old allocations.

        let new_data = self
            .types
            .iter()
            .zip(&*self.data)
            .map(|(info, old)| {
                let storage = if info.layout.size() == 0 {
                    NonNull::new(info.layout.align() as *mut u8).unwrap()
                } else {
                    let layout = info
                        .layout
                        .size()
                        .checked_mul(new_cap)
                        .and_then(|size| Layout::from_size_align(size, info.layout.align()).ok())
                        .expect("capacity overflow");
                    unsafe {
                        let mem = alloc(layout);
                        let mem = NonNull::new(mem).unwrap_or_else(|| alloc::alloc::handle_alloc_error(layout));
                        ptr::copy_nonoverlapping(old.storage.as_ptr(), mem.as_ptr(), info.layout.size() * old_count);
                        mem
                    }
                };
                let ticks = old.ticks.map(|old_ticks| unsafe {
                    // SAFETY: `old_ticks` is a tick array of `old_cap` slots whose first
                    // `old_count <= old_cap` entries are initialized (tracked-column invariant);
                    // the new array has `new_cap >= old_count` slots and does not overlap.
                    let new_ticks = alloc_ticks(new_cap);
                    ptr::copy_nonoverlapping(old_ticks.as_ptr(), new_ticks.as_ptr(), old_count);
                    new_ticks
                });
                Data {
                    state: AtomicBorrow::new(), // &mut self guarantees no outstanding borrows
                    storage,
                    ticks,
                }
            })
            .collect::<Box<[_]>>();

        // Now that we've successfully constructed a replacement, we can
        // deallocate the old column data without risking `self.data` being left
        // partially deallocated on OOM.
        if old_cap > 0 {
            for (info, data) in self.types.iter().zip(&*self.data) {
                if let Some(ticks) = data.ticks {
                    // SAFETY: allocated with `old_cap` slots by `alloc_ticks`
                    unsafe { free_ticks(ticks, old_cap) };
                }
                if info.layout.size() == 0 {
                    continue;
                }
                unsafe {
                    dealloc(data.storage.as_ptr(), Layout::from_size_align(info.layout.size() * old_cap, info.layout.align()).unwrap());
                }
            }
        }

        self.entities = new_entities;
        self.data = new_data;
    }

    /// Returns the ID of the entity moved into `index`, if any
    pub(crate) unsafe fn remove(&mut self, index: u32, drop: bool) -> Option<u32> {
        let last = self.len - 1;
        // The guard backfills every type from `last` and commits the length, on
        // both the straight-line path and on unwind. Destructors run before it,
        // so if one unwinds, the components of the removed entity that were not
        // reached are overwritten by the backfill and leaked, which is safe.
        struct Guard<'a> {
            archetype: &'a mut Archetype,
            index: u32,
            last: u32,
        }
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                if self.index != self.last {
                    for (ty, data) in self.archetype.types.iter().zip(&*self.archetype.data) {
                        unsafe {
                            let removed = data.storage.as_ptr().add(self.index as usize * ty.layout.size());
                            let moved = data.storage.as_ptr().add(self.last as usize * ty.layout.size());
                            ptr::copy_nonoverlapping(moved, removed, ty.layout.size());
                            if let Some(ticks) = data.ticks {
                                // SAFETY: `index < last < len <= capacity`, so both slots are
                                // initialized and distinct.
                                ptr::copy_nonoverlapping(
                                    ticks.as_ptr().add(self.last as usize),
                                    ticks.as_ptr().add(self.index as usize),
                                    1,
                                );
                            }
                        }
                    }
                    self.archetype.entities[self.index as usize] = self.archetype.entities[self.last as usize];
                }
                self.archetype.len = self.last;
            }
        }
        {
            let guard = Guard { archetype: self, index, last };
            if drop {
                for (ty, data) in guard.archetype.types.iter().zip(&*guard.archetype.data) {
                    let removed = data.storage.as_ptr().add(index as usize * ty.layout.size());
                    (ty.drop)(removed);
                }
            }
        }

        if index != last {
            Some(self.entities[last as usize])
        } else {
            None
        }
    }

    /// Returns the ID of the entity moved into `index`, if any
    pub(crate) unsafe fn move_to(&mut self, index: u32, mut f: impl FnMut(*mut u8, ComponentId, usize)) -> Option<u32> {
        let last = self.len - 1;
        for (ty, data) in self.types.iter().zip(&*self.data) {
            let moved_out = data.storage.as_ptr().add(index as usize * ty.layout.size());
            f(moved_out, ty.id(), ty.layout().size());
            if index != last {
                let moved = data.storage.as_ptr().add(last as usize * ty.layout.size());
                ptr::copy_nonoverlapping(moved, moved_out, ty.layout.size());
                if let Some(ticks) = data.ticks {
                    // SAFETY: `index < last < len <= capacity`: both slots initialized, distinct.
                    ptr::copy_nonoverlapping(ticks.as_ptr().add(last as usize), ticks.as_ptr().add(index as usize), 1);
                }
            }
        }
        self.len -= 1;
        if index != last {
            self.entities[index as usize] = self.entities[last as usize];
            Some(self.entities[last as usize])
        } else {
            None
        }
    }

    pub(crate) unsafe fn put_raw(&mut self, component: *mut u8, ty: ComponentId, size: usize, index: u32) {
        let ptr = self.get_ptr(ty, size, index).unwrap().as_ptr().cast::<u8>();
        ptr::copy_nonoverlapping(component, ptr, size);
    }

    /// How, if at all, `Q` will access entities in this archetype
    pub fn access<Q: Query>(&self) -> Option<Access> {
        Q::Fetch::access(self)
    }

    /// Determine whether this archetype would satisfy the query `Q`
    pub fn satisfies<Q: Query>(&self) -> bool {
        self.access::<Q>().is_some()
    }

    /// Add components from another archetype with identical components
    ///
    /// # Safety
    ///
    /// Component types must match exactly.
    ///
    /// Tracked columns of `self` get `now` as added and changed tick for the merged rows,
    /// regardless of any ticks `other` may have.
    pub(crate) unsafe fn merge(&mut self, mut other: Archetype, now: Tick) {
        self.reserve(other.len);
        let base = self.len;
        for ((info, dst), src) in self.types.iter().zip(&*self.data).zip(&*other.data) {
            dst.storage
                .as_ptr()
                .add(self.len as usize * info.layout.size())
                .copy_from_nonoverlapping(src.storage.as_ptr(), other.len as usize * info.layout.size())
        }
        // Capacity now covers `base + other.len`, so the stamped rows are in bounds.
        for i in 0..other.len {
            self.stamp_new_row(base + i, now);
        }
        self.len += other.len;
        other.len = 0;
    }

    /// Raw IDs of the entities in this archetype
    ///
    /// Convertible into [`Entity`](crate::Entity)s with
    /// [`World::find_entity_from_id()`](crate::World::find_entity_from_id). Useful for efficient
    /// serialization.
    #[inline]
    pub fn ids(&self) -> &[u32] {
        &self.entities[0..self.len as usize]
    }
}

impl Drop for Archetype {
    fn drop(&mut self) {
        self.clear();
        if self.entities.is_empty() {
            return;
        }
        for (info, data) in self.types.iter().zip(&*self.data) {
            if let Some(ticks) = data.ticks {
                // SAFETY: tick arrays always have exactly `entities.len()` slots
                unsafe { free_ticks(ticks, self.entities.len()) };
            }
            if info.layout.size() != 0 {
                unsafe {
                    dealloc(
                        data.storage.as_ptr(),
                        Layout::from_size_align_unchecked(info.layout.size() * self.entities.len(), info.layout.align()),
                    );
                }
            }
        }
    }
}

struct Data {
    state: AtomicBorrow,
    storage: NonNull<u8>,
    /// Added/changed ticks, one per row, if this column is tracked. When present, always has
    /// exactly `Archetype::capacity()` slots (dangling if that is zero) and slots `0..len` are
    /// initialized. Unique access to the column (via `state`) implies unique access to these.
    ticks: Option<NonNull<ComponentTicks>>,
}

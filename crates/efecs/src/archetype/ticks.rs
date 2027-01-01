//! Per-column change tick allocation, copying, stamping, and clamping for [`Archetype`].

use crate::alloc::alloc::{alloc, dealloc, Layout};
use core::ptr::NonNull;

use super::types::{ComponentId, TypeInfo};
use super::Archetype;
use crate::tick::{ComponentTicks, Tick};

impl Archetype {
    /// Give column `state` a tick array if it lacks one, with `now` for all existing rows
    pub(crate) fn track_column(&mut self, state: usize, now: Tick) {
        if self.data[state].ticks.is_some() {
            return;
        }
        let cap = self.entities.len();
        // SAFETY: freed in `grow_exact`/`Drop` with the then-current capacity, which always
        // equals the capacity at allocation time because both change together.
        let ticks = unsafe { alloc_ticks(cap) };
        for i in 0..self.len as usize {
            // SAFETY: `i < len <= cap`, the array has `cap` slots
            unsafe {
                ticks.as_ptr().add(i).write(ComponentTicks { added: now, changed: now });
            }
        }
        self.data[state].ticks = Some(ticks);
        self.tracked += 1;
    }

    /// Start tracking the column of `id`, if this archetype has one
    pub(crate) fn track_id(&mut self, id: ComponentId, now: Tick) {
        if let Some(&state) = self.index.get(&id) {
            self.track_column(state, now);
        }
    }

    /// The ticks of the `id` component at `index`, if the column is tracked
    ///
    /// # Safety
    /// `index < len`, and the column must not be uniquely borrowed.
    pub(crate) unsafe fn ticks_at(&self, id: ComponentId, index: u32) -> Option<ComponentTicks> {
        debug_assert!(index < self.len);
        let state = *self.index.get(&id)?;
        let ticks = self.data[state].ticks?;
        // SAFETY: `index < len`, so the slot is initialized; no unique borrow per the contract
        Some(unsafe { ticks.as_ptr().add(index as usize).read() })
    }

    /// Set `changed` of the `id` component at `index` to `now`, if the column is tracked
    ///
    /// # Safety
    /// `index < len`, and the caller must hold the column's unique borrow or `&mut` access.
    pub(crate) unsafe fn stamp_changed(&self, state: usize, index: u32, now: Tick) {
        debug_assert!(index < self.len);
        if let Some(ticks) = self.data[state].ticks {
            // SAFETY: `index < len`, so the slot is initialized; uniqueness per the contract
            unsafe { (*ticks.as_ptr().add(index as usize)).changed = now };
        }
    }

    /// Copy the ticks of every column `dst` has in common with `src` from row `si` of `src` to
    /// row `di` of `dst`, for the columns listed by `only` (all shared columns if `None`)
    ///
    /// Columns that `dst` does not track are skipped; if `dst` tracks a column that `src` does
    /// not, the destination is stamped with `now`.
    ///
    /// # Safety
    /// `si < src.len`, `di < dst.len`, neither archetype's relevant columns may be borrowed.
    pub(crate) unsafe fn copy_ticks_from(dst: &mut Archetype, di: u32, src: &Archetype, si: u32, only: Option<&[TypeInfo]>, now: Tick) {
        if dst.tracked == 0 {
            return;
        }
        debug_assert!(si < src.len && di < dst.len);
        let copy = |id: ComponentId| {
            let Some(&dst_state) = dst.index.get(&id) else {
                return;
            };
            let Some(dst_ticks) = dst.data[dst_state].ticks else {
                return;
            };
            let value = match src.index.get(&id).and_then(|&state| src.data[state].ticks) {
                // SAFETY: `si < src.len`: initialized
                Some(src_ticks) => unsafe { src_ticks.as_ptr().add(si as usize).read() },
                None => ComponentTicks { added: now, changed: now },
            };
            // SAFETY: `di < dst.len <= capacity`
            unsafe { dst_ticks.as_ptr().add(di as usize).write(value) };
        };
        match only {
            Some(list) => list.iter().for_each(|ty| copy(ty.id)),
            None => dst.types.iter().for_each(|ty| copy(ty.id)),
        }
    }

    /// Stamp `changed = now` (and `added = now` if `is_new`) for the `id` component at `index`
    ///
    /// # Safety
    /// `index < len`; no borrow of the column may be live (`&mut self` ensures exclusivity).
    pub(crate) unsafe fn stamp_in_place(&mut self, id: ComponentId, index: u32, now: Tick, is_new: bool) {
        debug_assert!(index < self.len);
        let Some(&state) = self.index.get(&id) else {
            return;
        };
        if let Some(ticks) = self.data[state].ticks {
            // SAFETY: `index < len`: initialized slot; `&mut self` is exclusive
            let t = unsafe { &mut *ticks.as_ptr().add(index as usize) };
            t.changed = now;
            if is_new {
                t.added = now;
            }
        }
    }

    /// Clamp every stored tick to at most `MAX_CHANGE_AGE` old relative to `now`
    pub(crate) fn check_ticks(&mut self, now: Tick) {
        let len = self.len as usize;
        for data in &*self.data {
            if let Some(ticks) = data.ticks {
                for i in 0..len {
                    // SAFETY: `i < len`: initialized; `&mut self` gives exclusive access
                    unsafe {
                        let t = &mut *ticks.as_ptr().add(i);
                        t.added.check_tick(now);
                        t.changed.check_tick(now);
                    }
                }
            }
        }
    }

    /// Set added and changed of every tracked column at `index` to `now`
    #[inline]
    pub(super) fn stamp_new_row(&mut self, index: u32, now: Tick) {
        if self.tracked == 0 {
            return;
        }
        debug_assert!(index < self.capacity());
        for data in &*self.data {
            if let Some(ticks) = data.ticks {
                // SAFETY: `index < capacity` (the entities array was grown by the caller if
                // necessary) and a tick array always has `capacity` slots; `&mut self` gives
                // exclusive access.
                unsafe {
                    ticks.as_ptr().add(index as usize).write(ComponentTicks { added: now, changed: now });
                }
            }
        }
    }
}

fn ticks_layout(cap: usize) -> Layout {
    Layout::array::<ComponentTicks>(cap).expect("capacity overflow")
}

/// Allocate an uninitialized tick array of `cap` slots
///
/// # Safety
/// Must be released with `free_ticks` using the same `cap`.
pub(super) unsafe fn alloc_ticks(cap: usize) -> NonNull<ComponentTicks> {
    if cap == 0 {
        return NonNull::dangling();
    }
    let layout = ticks_layout(cap);
    // SAFETY: `cap != 0` and `ComponentTicks` is not zero-sized, so `layout.size() != 0`
    let mem = unsafe { alloc(layout) };
    NonNull::new(mem.cast::<ComponentTicks>()).unwrap_or_else(|| alloc::alloc::handle_alloc_error(layout))
}

/// # Safety
/// `ptr` must come from `alloc_ticks(cap)`
pub(super) unsafe fn free_ticks(ptr: NonNull<ComponentTicks>, cap: usize) {
    if cap != 0 {
        // SAFETY: caller contract
        unsafe { dealloc(ptr.as_ptr().cast(), ticks_layout(cap)) };
    }
}

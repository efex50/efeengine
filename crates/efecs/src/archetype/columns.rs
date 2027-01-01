//! Borrow-checked typed and dynamic column views over an [`Archetype`].

use core::fmt;
use core::ops::{Deref, DerefMut};
use core::ptr::NonNull;

use super::Archetype;
use crate::Component;

/// Shared reference to a single column of component data in an [`Archetype`]
pub struct ArchetypeColumn<'a, T: Component> {
    archetype: &'a Archetype,
    column: &'a [T],
}

impl<'a, T: Component> ArchetypeColumn<'a, T> {
    pub(crate) fn new(archetype: &'a Archetype) -> Option<Self> {
        let state = archetype.get_state::<T>()?;
        let ptr = unsafe { archetype.get_base::<T>(state) };
        // Borrow first: creating the slice while the column is uniquely borrowed would alias it.
        archetype.borrow::<T>(state);
        let column = unsafe { core::slice::from_raw_parts(ptr.as_ptr(), archetype.len() as usize) };
        Some(Self { archetype, column })
    }
}

impl<T: Component> Deref for ArchetypeColumn<'_, T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        self.column
    }
}

impl<T: Component> Drop for ArchetypeColumn<'_, T> {
    fn drop(&mut self) {
        let state = self.archetype.get_state::<T>().unwrap();
        self.archetype.release::<T>(state);
    }
}

impl<T: Component> Clone for ArchetypeColumn<'_, T> {
    fn clone(&self) -> Self {
        let state = self.archetype.get_state::<T>().unwrap();
        self.archetype.borrow::<T>(state);
        Self { archetype: self.archetype, column: self.column }
    }
}

impl<T: Component + fmt::Debug> fmt::Debug for ArchetypeColumn<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.column.fmt(f)
    }
}

/// Unique reference to a single column of component data in an [`Archetype`]
pub struct ArchetypeColumnMut<'a, T: Component> {
    archetype: &'a Archetype,
    column: &'a mut [T],
}

impl<'a, T: Component> ArchetypeColumnMut<'a, T> {
    pub(crate) fn new(archetype: &'a Archetype) -> Option<Self> {
        let state = archetype.get_state::<T>()?;
        let ptr = unsafe { archetype.get_base::<T>(state) };
        // Borrow first: creating the slice while the column is borrowed would alias it.
        archetype.borrow_mut::<T>(state);
        let column = unsafe { core::slice::from_raw_parts_mut(ptr.as_ptr(), archetype.len() as usize) };
        Some(Self { archetype, column })
    }
}

impl<T: Component> Deref for ArchetypeColumnMut<'_, T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        self.column
    }
}

impl<T: Component> DerefMut for ArchetypeColumnMut<'_, T> {
    fn deref_mut(&mut self) -> &mut [T] {
        self.column
    }
}

impl<T: Component> Drop for ArchetypeColumnMut<'_, T> {
    fn drop(&mut self) {
        let state = self.archetype.get_state::<T>().unwrap();
        self.archetype.release_mut::<T>(state);
    }
}

impl<T: Component + fmt::Debug> fmt::Debug for ArchetypeColumnMut<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.column.fmt(f)
    }
}

/// Shared, borrow-checked byte view of a whole dynamic component column of an [`Archetype`]
///
/// Contains `archetype.len() * size` bytes; row `i` starts at `i * size` and is aligned to the
/// component's registered alignment.
pub struct DynColumn<'a> {
    pub(super) archetype: &'a Archetype,
    pub(super) state: usize,
    pub(super) ptr: NonNull<u8>,
    pub(super) len: usize,
}

impl Deref for DynColumn<'_> {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        // SAFETY: `ptr` is the column storage (non-null, aligned for u8); `len = rows * size`
        // bytes of it are initialized (every row was written on insert/move) and the shared
        // dynamic borrow held by `self` prevents unique access for the lifetime of `self`.
        unsafe { core::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }
}

impl Drop for DynColumn<'_> {
    fn drop(&mut self) {
        // SAFETY: balances the `borrow` in `dynamic_column`
        unsafe { self.archetype.release_raw(self.state) };
    }
}

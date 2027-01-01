//! Storage of the ground baker that grows and shrinks in bounded pieces.
//!
//! [`ChunkVec`] keeps its elements in chunks of at most [`CHUNK_BYTES`]: growing never copies an
//! element, and the memory is given back one chunk at a time.

use std::ops::{Index, IndexMut};

use crate::bake::ground3d::memory::check_scratch;
use crate::bake::types::{BakeError, BakeLimits};

/// Largest size of one chunk, and of one piece of [`release_vec_step`].
pub const CHUNK_BYTES: usize = 64 * 1024;

/// A growable array of chunks with a power-of-two element count.
pub struct ChunkVec<T> {
    chunks: Vec<Vec<T>>,
    len: usize,
}

impl<T> Default for ChunkVec<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> ChunkVec<T> {
    const SHIFT: u32 = (CHUNK_BYTES / size_of::<T>()).ilog2();
    /// Elements of one chunk.
    pub const CHUNK_LEN: usize = 1 << Self::SHIFT;

    /// An empty array without any allocation.
    pub const fn new() -> Self {
        Self { chunks: Vec::new(), len: 0 }
    }

    /// Number of elements.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` without elements.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Element `index`, if there is one.
    pub fn get(&self, index: usize) -> Option<&T> {
        (index < self.len).then(|| &self.chunks[index >> Self::SHIFT][index & (Self::CHUNK_LEN - 1)])
    }

    /// Append `value`. `scratch` is the scratch memory in use, this array included; a new chunk
    /// is only allocated when it still fits into `limits.max_scratch_bytes`.
    pub fn push(&mut self, value: T, scratch: u64, limits: BakeLimits) -> Result<(), BakeError> {
        let chunk = self.len >> Self::SHIFT;
        if chunk == self.chunks.len() {
            self.add_chunk(scratch, limits)?;
        }
        self.chunks[chunk].push(value);
        self.len += 1;
        Ok(())
    }

    fn add_chunk(&mut self, scratch: u64, limits: BakeLimits) -> Result<(), BakeError> {
        let full = self.chunks.len() == self.chunks.capacity();
        let more = if full { self.chunks.capacity().max(4) } else { 0 };
        let value = scratch.saturating_add((Self::CHUNK_LEN * size_of::<T>() + more * size_of::<Vec<T>>()) as u64);
        check_scratch(value, limits)?;
        let error = |_| BakeError::Limit { what: "scratch_bytes", value, limit: limits.max_scratch_bytes };
        if full {
            self.chunks.try_reserve_exact(more).map_err(error)?;
        }
        let mut chunk = Vec::new();
        chunk.try_reserve_exact(Self::CHUNK_LEN).map_err(error)?;
        self.chunks.push(chunk);
        Ok(())
    }

    /// Empty the array but keep its first chunk for reuse. Each call frees at most one chunk;
    /// returns `true` once the array is empty. Until then only the last elements are gone.
    pub fn clear_keep_one(&mut self) -> bool {
        if self.chunks.len() > 1 {
            self.chunks.pop();
            self.len = self.len.min(self.chunks.len() << Self::SHIFT);
        }
        if self.chunks.len() > 1 {
            return false;
        }
        if let Some(first) = self.chunks.first_mut() {
            first.clear();
        }
        self.len = 0;
        true
    }

    /// Free at most one chunk and the elements in it. Returns `true` once there was no chunk
    /// left to free, so a chain of these calls never frees two in one.
    pub fn release_step(&mut self) -> bool {
        if self.chunks.pop().is_some() {
            self.len = self.len.min(self.chunks.len() << Self::SHIFT);
            return false;
        }
        self.chunks = Vec::new();
        true
    }

    /// Exact heap bytes reserved: all chunks and the list of them.
    pub fn memory_bytes(&self) -> u64 {
        (self.chunks.len() * Self::CHUNK_LEN * size_of::<T>() + self.chunks.capacity() * size_of::<Vec<T>>()) as u64
    }
}

impl<T> Index<usize> for ChunkVec<T> {
    type Output = T;

    #[inline]
    fn index(&self, index: usize) -> &T {
        &self.chunks[index >> Self::SHIFT][index & (Self::CHUNK_LEN - 1)]
    }
}

impl<T> IndexMut<usize> for ChunkVec<T> {
    #[inline]
    fn index_mut(&mut self, index: usize) -> &mut T {
        &mut self.chunks[index >> Self::SHIFT][index & (Self::CHUNK_LEN - 1)]
    }
}

/// Give back at most [`CHUNK_BYTES`] of a big plain vector, from its end. Returns `true` once
/// no memory is held.
pub fn release_vec_step<T>(vec: &mut Vec<T>) -> bool {
    let piece = (CHUNK_BYTES / size_of::<T>().max(1)).max(1);
    if vec.capacity() <= piece {
        *vec = Vec::new();
        return true;
    }
    // The capacity, not the length, is what is allocated.
    let keep = vec.capacity() - piece;
    vec.truncate(keep);
    vec.shrink_to(keep);
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unlimited() -> BakeLimits {
        BakeLimits { max_scratch_bytes: u64::MAX, ..BakeLimits::default() }
    }

    #[test]
    fn chunks_hold_a_power_of_two_and_never_move_elements() {
        assert_eq!(ChunkVec::<u32>::CHUNK_LEN, 16 * 1024);
        assert_eq!(ChunkVec::<[u8; 56]>::CHUNK_LEN, 1024);
        let mut v = ChunkVec::<u32>::new();
        assert_eq!(v.memory_bytes(), 0);
        v.push(0, 0, unlimited()).unwrap();
        let first = std::ptr::from_ref(&v[0]);
        let n = 3 * ChunkVec::<u32>::CHUNK_LEN as u32 + 1;
        for i in 1..n {
            v.push(i, v.memory_bytes(), unlimited()).unwrap();
        }
        assert_eq!(v.len(), n as usize);
        assert_eq!(std::ptr::from_ref(&v[0]), first);
        assert!((0..n).all(|i| v[i as usize] == i));
        assert_eq!(v.get(n as usize), None);
        v[5] = 99;
        assert_eq!(v.get(5), Some(&99));
        assert_eq!(v.memory_bytes(), (4 * CHUNK_BYTES + 4 * size_of::<Vec<u32>>()) as u64);
    }

    #[test]
    fn push_respects_the_scratch_limit_before_allocating() {
        let mut v = ChunkVec::<u32>::new();
        let limits = BakeLimits { max_scratch_bytes: 1000, ..BakeLimits::default() };
        let error = v.push(1, 0, limits).unwrap_err();
        assert!(matches!(error, BakeError::Limit { what: "scratch_bytes", limit: 1000, value } if value > CHUNK_BYTES as u64));
        assert_eq!((v.len(), v.memory_bytes()), (0, 0));
    }

    #[test]
    fn release_frees_one_chunk_per_step() {
        let mut v = ChunkVec::<u32>::new();
        for i in 0..3 * ChunkVec::<u32>::CHUNK_LEN as u32 {
            v.push(i, 0, unlimited()).unwrap();
        }
        assert!(!v.clear_keep_one());
        assert_eq!(v.len(), 2 * ChunkVec::<u32>::CHUNK_LEN);
        assert!(v.clear_keep_one());
        assert_eq!(v.len(), 0);
        assert_eq!(v.memory_bytes(), (CHUNK_BYTES + 4 * size_of::<Vec<u32>>()) as u64);
        for i in 0..2 * ChunkVec::<u32>::CHUNK_LEN as u32 {
            v.push(i, 0, unlimited()).unwrap();
        }
        assert!(!v.release_step());
        assert_eq!(v.len(), ChunkVec::<u32>::CHUNK_LEN);
        assert!(!v.release_step());
        assert_eq!(v.len(), 0);
        assert!(v.release_step());
        assert_eq!(v.memory_bytes(), 0);
    }

    #[test]
    fn a_vector_is_released_in_pieces() {
        let piece = CHUNK_BYTES / 4;
        let mut v: Vec<u32> = Vec::with_capacity(3 * piece);
        v.extend(0..10);
        assert!(!release_vec_step(&mut v));
        assert_eq!((v.len(), v.capacity()), (10, 2 * piece));
        assert!(!release_vec_step(&mut v));
        assert!(release_vec_step(&mut v));
        assert_eq!(v.capacity(), 0);
    }
}

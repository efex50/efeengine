//! Fixed-capacity indexed binary min-heap with a total deterministic ordering key.

use crate::error::NavError;

/// Sentinel indicating a state slot is not currently stored in the heap.
pub const NOT_IN_HEAP: u32 = u32::MAX;

/// Total deterministic heap key: `(f_cost, h_cost, g_cost, region_id, incoming_tid)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct HeapKey {
    pub f_cost: u64,
    pub h_cost: u64,
    pub g_cost: u64,
    pub region_id: u32,
    pub incoming_tid: u32,
}

#[derive(Clone, Copy, Debug)]
struct HeapEntry {
    key: HeapKey,
    slot: u32,
}

/// Pre-allocated indexed binary min-heap supporting O(log n) `decrease_key` without reallocation.
#[derive(Debug)]
pub struct IndexedMinHeap {
    entries: Vec<HeapEntry>,
}

impl Clone for IndexedMinHeap {
    fn clone(&self) -> Self {
        let mut entries = Vec::with_capacity(self.entries.capacity());
        entries.extend_from_slice(&self.entries);
        Self { entries }
    }
}

impl IndexedMinHeap {
    /// Allocate storage for up to `capacity` queued states.
    pub fn with_capacity(capacity: usize) -> Self {
        Self { entries: Vec::with_capacity(capacity) }
    }

    /// Clear all elements while keeping allocated capacity.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Returns `true` if no entries remain in the heap.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Current element count.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Push a slot with `key` into the heap without exceeding its pre-allocated capacity.
    pub fn push(&mut self, slot: u32, key: HeapKey, heap_pos: &mut [u32]) -> Result<(), NavError> {
        if self.entries.len() == self.entries.capacity() {
            return Err(NavError::Limit);
        }
        let pos = self.entries.len();
        self.entries.push(HeapEntry { key, slot });
        heap_pos[slot as usize] = pos as u32;
        self.sift_up(pos, heap_pos);
        Ok(())
    }

    /// Remove and return the minimum-key `(slot, key)` entry.
    pub fn pop(&mut self, heap_pos: &mut [u32]) -> Option<(u32, HeapKey)> {
        if self.entries.is_empty() {
            return None;
        }
        let min = self.entries[0];
        heap_pos[min.slot as usize] = NOT_IN_HEAP;
        let last = self.entries.pop()?;
        if !self.entries.is_empty() {
            self.entries[0] = last;
            heap_pos[last.slot as usize] = 0;
            self.sift_down(0, heap_pos);
        }
        Some((min.slot, min.key))
    }

    /// Decrease the key of an element already present at `pos` and restore heap order.
    pub fn decrease_key(&mut self, pos: usize, new_key: HeapKey, heap_pos: &mut [u32]) {
        debug_assert!(new_key <= self.entries[pos].key);
        self.entries[pos].key = new_key;
        self.sift_up(pos, heap_pos);
    }

    fn sift_up(&mut self, mut pos: usize, heap_pos: &mut [u32]) {
        let entry = self.entries[pos];
        while pos > 0 {
            let parent = (pos - 1) / 2;
            if entry.key >= self.entries[parent].key {
                break;
            }
            let moved = self.entries[parent];
            self.entries[pos] = moved;
            heap_pos[moved.slot as usize] = pos as u32;
            pos = parent;
        }
        self.entries[pos] = entry;
        heap_pos[entry.slot as usize] = pos as u32;
    }

    fn sift_down(&mut self, mut pos: usize, heap_pos: &mut [u32]) {
        let len = self.entries.len();
        let entry = self.entries[pos];
        loop {
            let left = pos * 2 + 1;
            if left >= len {
                break;
            }
            let right = left + 1;
            let smallest = if right < len && self.entries[right].key < self.entries[left].key { right } else { left };
            if self.entries[smallest].key >= entry.key {
                break;
            }
            let moved = self.entries[smallest];
            self.entries[pos] = moved;
            heap_pos[moved.slot as usize] = pos as u32;
            pos = smallest;
        }
        self.entries[pos] = entry;
        heap_pos[entry.slot as usize] = pos as u32;
    }
}

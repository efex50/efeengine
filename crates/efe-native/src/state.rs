//! Generation-tagged opaque `u64` handle table for native mod instances.
//!
//! Guarantees:
//! - Handle `0` is never returned.
//! - Destroyed or unknown handles always return [`Status::InvalidState`] (never UB or double-free).
//! - During a call, state is temporarily moved out of the slot so user code never holds the mutex;
//!   if user code panics or traps, the state is dropped inside `catch_unwind` and the slot is
//!   marked poisoned (subsequent calls fail with [`Status::InvalidState`] until `destroy` frees
//!   the slot).
//! - During `destroy`, the entry is removed before dropping so no reference remains after return.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;

use crate::__private::{classify_panic, decode_input_checked};
use crate::abi::{ABI_VERSION, CallOutput, CallValue, Status};

/// Maximum number of concurrent live instances per loaded native module.
pub const MAX_LIVE_INSTANCES: usize = 4096;

enum SlotState<T> {
    Empty,
    Ready(T),
    Busy,
    Poisoned,
}

struct Slot<T> {
    generation: u32,
    state: SlotState<T>,
}

/// Thread-safe handle table backing `efe_native_create_v1`, `efe_native_call_v1`, and `efe_native_destroy_v1`.
pub struct StateTable<T> {
    slots: Mutex<Vec<Slot<T>>>,
}

impl<T> Default for StateTable<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> StateTable<T> {
    /// Creates an empty state handle table.
    pub fn new() -> Self {
        StateTable { slots: Mutex::new(Vec::new()) }
    }

    fn make_handle(generation: u32, index: usize) -> Result<u64, Status> {
        let idx = u32::try_from(index).map_err(|_| Status::Internal)?;
        let low = idx.checked_add(1).ok_or(Status::Internal)?;
        Ok((u64::from(generation) << 32) | u64::from(low))
    }

    fn split_handle(handle: u64) -> Option<(u32, usize)> {
        if handle == 0 {
            return None;
        }
        let generation = u32::try_from(handle >> 32).ok()?;
        let low = u32::try_from(handle & 0xffff_ffff).ok()?;
        if generation == 0 || low == 0 {
            return None;
        }
        Some((generation, (low - 1) as usize))
    }

    fn bump_gen(generation: u32) -> u32 {
        let next = generation.wrapping_add(1);
        if next == 0 { 1 } else { next }
    }

    /// Creates one instance after checking `abi_version == ABI_VERSION`.
    pub fn create(&self, abi_version: u32, init: impl FnOnce() -> T) -> Result<u64, Status> {
        if abi_version != ABI_VERSION {
            return Err(Status::VersionMismatch);
        }
        let value = match catch_unwind(AssertUnwindSafe(init)) {
            Ok(v) => v,
            Err(p) => return Err(classify_panic(p)),
        };
        let mut slots = match self.slots.lock() {
            Ok(g) => g,
            Err(_) => return Err(Status::Internal),
        };
        if let Some((index, slot)) = slots.iter_mut().enumerate().find(|(_, s)| matches!(s.state, SlotState::Empty)) {
            slot.state = SlotState::Ready(value);
            return Self::make_handle(slot.generation, index);
        }
        if slots.len() >= MAX_LIVE_INSTANCES {
            return Err(Status::CreateFailed);
        }
        let index = slots.len();
        slots.push(Slot { generation: 1, state: SlotState::Ready(value) });
        Self::make_handle(1, index)
    }

    /// Removes and drops the instance behind `handle`. Returns `InvalidState` on `0`, unknown, or double-destroy.
    pub fn destroy(&self, handle: u64) -> Result<(), Status> {
        let Some((generation, index)) = Self::split_handle(handle) else {
            return Err(Status::InvalidState);
        };
        let taken = {
            let mut slots = self.slots.lock().map_err(|_| Status::Internal)?;
            let Some(slot) = slots.get_mut(index) else {
                return Err(Status::InvalidState);
            };
            if slot.generation != generation {
                return Err(Status::InvalidState);
            }
            match core::mem::replace(&mut slot.state, SlotState::Empty) {
                SlotState::Empty => return Err(Status::InvalidState),
                SlotState::Busy => {
                    // Reject destroying an instance actively executing on another thread.
                    slot.state = SlotState::Busy;
                    return Err(Status::InvalidState);
                }
                SlotState::Poisoned => {
                    slot.generation = Self::bump_gen(slot.generation);
                    None
                }
                SlotState::Ready(val) => {
                    slot.generation = Self::bump_gen(slot.generation);
                    Some(val)
                }
            }
        };
        // Drop outside the mutex so panicking destructors never deadlock or poison the table.
        if let Some(val) = taken
            && let Err(p) = catch_unwind(AssertUnwindSafe(move || drop(val)))
        {
            return Err(classify_panic(p));
        }
        Ok(())
    }

    /// Decodes `input_bytes`, invokes `f` against the live state behind `handle`, and contains panics.
    pub fn call_mut(
        &self,
        handle: u64,
        input_bytes: &[u8],
        f: impl FnOnce(&mut T, &[CallValue]) -> Result<CallOutput, Status>,
    ) -> Result<CallOutput, Status> {
        let Some((generation, index)) = Self::split_handle(handle) else {
            return Err(Status::InvalidState);
        };
        let args = decode_input_checked(input_bytes)?;
        let mut value = {
            let mut slots = self.slots.lock().map_err(|_| Status::Internal)?;
            let Some(slot) = slots.get_mut(index) else {
                return Err(Status::InvalidState);
            };
            if slot.generation != generation {
                return Err(Status::InvalidState);
            }
            match core::mem::replace(&mut slot.state, SlotState::Busy) {
                SlotState::Ready(v) => v,
                prev => {
                    slot.state = prev;
                    return Err(Status::InvalidState);
                }
            }
        };

        let result = catch_unwind(AssertUnwindSafe(|| f(&mut value, &args)));
        match result {
            Ok(out) => {
                let mut slots = self.slots.lock().map_err(|_| Status::Internal)?;
                if let Some(slot) = slots.get_mut(index)
                    && slot.generation == generation
                {
                    slot.state = SlotState::Ready(value);
                }
                out
            }
            Err(panic_payload) => {
                // Drop possibly half-mutated state outside the lock, then mark slot poisoned.
                let _ = catch_unwind(AssertUnwindSafe(move || drop(value)));
                if let Ok(mut slots) = self.slots.lock()
                    && let Some(slot) = slots.get_mut(index)
                    && slot.generation == generation
                {
                    slot.state = SlotState::Poisoned;
                }
                Err(classify_panic(panic_payload))
            }
        }
    }
}

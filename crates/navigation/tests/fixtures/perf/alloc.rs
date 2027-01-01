#![allow(dead_code)]
//! Thread-scoped counting global allocator for release benchmark binaries.
//!
//! Include via `#[path = "fixtures/perf/alloc.rs"] mod alloc_count;` in a test binary.
//! Tracks requested allocation count, cumulative bytes, live bytes and peak live bytes on the
//! current thread only, without allocating itself.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct CountingAlloc;

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
    static BYTES: Cell<u64> = const { Cell::new(0) };
    static LIVE: Cell<usize> = const { Cell::new(0) };
    static PEAK: Cell<usize> = const { Cell::new(0) };
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

#[inline]
fn active() -> bool {
    ACTIVE.try_with(Cell::get).unwrap_or(false)
}

// SAFETY: forwards every call with unchanged pointer/layout to `std::alloc::System`; counters are
// thread-local `Cell`s without destructors and never allocate.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if active() {
            let sz = layout.size();
            ALLOCS.with(|c| c.set(c.get() + 1));
            BYTES.with(|b| b.set(b.get() + sz as u64));
            let live = LIVE.with(|l| {
                let next = l.get() + sz;
                l.set(next);
                next
            });
            PEAK.with(|p| p.set(p.get().max(live)));
        }
        // SAFETY: delegated verbatim to `System`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if active() {
            let sz = layout.size();
            LIVE.with(|l| l.set(l.get().saturating_sub(sz)));
        }
        // SAFETY: delegated verbatim to `System`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if active() {
            ALLOCS.with(|c| c.set(c.get() + 1));
            BYTES.with(|b| b.set(b.get() + new_size as u64));
            let old = layout.size();
            if new_size > old {
                let live = LIVE.with(|l| {
                    let next = l.get() + new_size;
                    l.set(next);
                    next
                });
                PEAK.with(|p| p.set(p.get().max(live)));
                LIVE.with(|l| l.set(l.get().saturating_sub(old)));
            } else {
                LIVE.with(|l| l.set(l.get().saturating_sub(old - new_size)));
            }
        }
        // SAFETY: delegated verbatim to `System`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

/// Snapshot of allocations performed inside [`measure`].
#[derive(Clone, Copy, Debug, Default)]
pub struct AllocStats {
    pub allocs: u64,
    pub bytes: u64,
    pub live_end: usize,
    pub peak_live: usize,
}

/// Measure thread-local allocations performed while running `f`.
pub fn measure<R>(f: impl FnOnce() -> R) -> (R, AllocStats) {
    ALLOCS.with(|c| c.set(0));
    BYTES.with(|b| b.set(0));
    LIVE.with(|l| l.set(0));
    PEAK.with(|p| p.set(0));
    ACTIVE.with(|a| a.set(true));
    let out = f();
    ACTIVE.with(|a| a.set(false));
    let stats = AllocStats {
        allocs: ALLOCS.with(Cell::get),
        bytes: BYTES.with(Cell::get),
        live_end: LIVE.with(Cell::get),
        peak_live: PEAK.with(Cell::get),
    };
    (out, stats)
}

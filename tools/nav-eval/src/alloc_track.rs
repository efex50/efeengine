//! Lightweight global allocation tracker for per-fixture peak heap delta on native builds.

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    pub struct TrackingAlloc;

    static CURRENT: AtomicUsize = AtomicUsize::new(0);
    static PEAK: AtomicUsize = AtomicUsize::new(0);
    static BASELINE: AtomicUsize = AtomicUsize::new(0);
    static ALLOCS: AtomicU64 = AtomicU64::new(0);
    static LARGEST: AtomicUsize = AtomicUsize::new(0);

    #[global_allocator]
    static GLOBAL: TrackingAlloc = TrackingAlloc;

    fn update_peak(cur: usize) {
        let mut p = PEAK.load(Ordering::Relaxed);
        while cur > p {
            match PEAK.compare_exchange_weak(p, cur, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => break,
                Err(actual) => p = actual,
            }
        }
    }

    // SAFETY: delegates directly to `System` while tracking live bytes via relaxed atomics.
    unsafe impl GlobalAlloc for TrackingAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            // SAFETY: caller upholds `GlobalAlloc::alloc` contract.
            let ptr = unsafe { System.alloc(layout) };
            if !ptr.is_null() {
                let cur = CURRENT.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
                update_peak(cur);
                ALLOCS.fetch_add(1, Ordering::Relaxed);
                LARGEST.fetch_max(layout.size(), Ordering::Relaxed);
            }
            ptr
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            CURRENT.fetch_sub(layout.size(), Ordering::Relaxed);
            // SAFETY: caller upholds `GlobalAlloc::dealloc` contract.
            unsafe { System.dealloc(ptr, layout) };
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            // SAFETY: caller upholds `GlobalAlloc::realloc` contract.
            let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
            if !new_ptr.is_null() {
                if new_size >= layout.size() {
                    let delta = new_size - layout.size();
                    let cur = CURRENT.fetch_add(delta, Ordering::Relaxed) + delta;
                    update_peak(cur);
                } else {
                    CURRENT.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
                }
                ALLOCS.fetch_add(1, Ordering::Relaxed);
                LARGEST.fetch_max(new_size, Ordering::Relaxed);
            }
            new_ptr
        }
    }

    pub fn reset() {
        let cur = CURRENT.load(Ordering::Relaxed);
        BASELINE.store(cur, Ordering::Relaxed);
        PEAK.store(cur, Ordering::Relaxed);
        ALLOCS.store(0, Ordering::Relaxed);
        LARGEST.store(0, Ordering::Relaxed);
    }

    /// Largest single allocation or reallocation requested since `reset`.
    pub fn largest() -> usize {
        LARGEST.load(Ordering::Relaxed)
    }

    pub fn stats() -> (usize, u64) {
        let base = BASELINE.load(Ordering::Relaxed);
        let peak = PEAK.load(Ordering::Relaxed);
        (peak.saturating_sub(base), ALLOCS.load(Ordering::Relaxed))
    }

    pub fn vm_hwm_bytes() -> Option<usize> {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmHWM:") {
                let kb: usize = rest.split_whitespace().next()?.parse().ok()?;
                return Some(kb * 1024);
            }
        }
        None
    }
}

#[cfg(target_arch = "wasm32")]
mod imp {
    pub fn reset() {}
    pub fn largest() -> usize {
        0
    }
    pub fn stats() -> (usize, u64) {
        (0, 0)
    }
    pub fn vm_hwm_bytes() -> Option<usize> {
        None
    }
}

pub use imp::{largest, reset, stats, vm_hwm_bytes};

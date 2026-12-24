//! The harness of the `harness = false` benches of efevm and efeengine-core (included there with
//! `#[path]`).
//!
//! `cargo bench` prints timings. With `-- --check` (CI, `.github/workflows/bench.yml`) every
//! measurement is also held to two limits and the process fails when one is broken:
//!
//! - heap allocations per operation, counted by the global allocator, which do not depend on how
//!   busy the machine is;
//! - time per operation as a multiple of a native calibration loop timed in the same process, so
//!   that a slow runner slows both sides. The limits are about three times the value measured
//!   when they were written: they catch a lost fast path, not a few percent.
//!
//! Without `--bench` (`cargo test --all-targets`) each case runs once and nothing is checked.

use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

struct Counting;

static ALLOCS: AtomicU64 = AtomicU64::new(0);

// SAFETY: every method forwards its arguments unchanged to `System`, which upholds the
// `GlobalAlloc` contract; the counter does not touch the allocation.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the caller's contract is the one of `System::alloc`.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the caller's contract is the one of `System::realloc`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

const SAMPLES: usize = 15;

/// Limits of one case under `--check`.
pub struct Limit {
    /// Heap allocations per operation.
    pub allocs: f64,
    /// Time per operation in calibration iterations.
    pub ratio: f64,
}

pub struct Bench {
    timed: bool,
    check: bool,
    filter: Option<String>,
    failures: Vec<String>,
}

impl Bench {
    pub fn from_args() -> Self {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let timed = args.iter().any(|a| a == "--bench");
        let check = timed && args.iter().any(|a| a == "--check");
        let filter = args.iter().find(|a| !a.starts_with('-')).cloned();
        if timed {
            println!("{:<34} {:>10} {:>10} {:>10} {:>9} {:>11}", "case", "median ns", "min ns", "max ns", "x calib", "allocs/op");
        }
        Bench { timed, check, filter, failures: Vec::new() }
    }

    /// Whether a case whose name contains `group` is selected, to skip expensive setup.
    #[allow(dead_code, reason = "not every bench has expensive setup")]
    pub fn runs(&self, group: &str) -> bool {
        self.filter.as_deref().is_none_or(|w| group.contains(w) || w.contains(group))
    }

    /// Runs `f`, which performs `ops` operations, several times and reports the cost of one.
    pub fn case(&mut self, name: &str, ops: u64, limit: Limit, mut f: impl FnMut()) {
        if self.filter.as_deref().is_some_and(|w| !name.contains(w)) {
            return;
        }
        // Warm-up: caches, lazy tables, buffers that grow once.
        f();
        if !self.timed {
            return;
        }
        let mut ns = Vec::with_capacity(SAMPLES);
        let mut calib = Vec::with_capacity(SAMPLES);
        let mut allocs = 0;
        for _ in 0..SAMPLES {
            // Calibration and case alternate, so a change of load or clock hits both.
            calib.push(calibrate());
            let before = ALLOCS.load(Ordering::Relaxed);
            let t = Instant::now();
            f();
            ns.push(t.elapsed().as_secs_f64() * 1e9 / ops as f64);
            allocs = ALLOCS.load(Ordering::Relaxed) - before;
        }
        ns.sort_by(f64::total_cmp);
        calib.sort_by(f64::total_cmp);
        let (median, min, max) = (ns[SAMPLES / 2], ns[0], ns[SAMPLES - 1]);
        // Both minima: the least disturbed run of each.
        let ratio = min / calib[0];
        let per_op = allocs as f64 / ops as f64;
        println!("{name:<34} {median:>10.2} {min:>10.2} {max:>10.2} {ratio:>9.2} {per_op:>11.4}");
        if self.check {
            if per_op > limit.allocs {
                self.failures.push(format!("{name}: {per_op:.4} allocations per operation, limit {}", limit.allocs));
            }
            if ratio > limit.ratio {
                self.failures.push(format!("{name}: {ratio:.2} x calibration, limit {}", limit.ratio));
            }
        }
    }

    pub fn finish(self) {
        if !self.failures.is_empty() {
            eprintln!("\nperformance limits broken:\n  {}", self.failures.join("\n  "));
            std::process::exit(1);
        }
    }
}

/// Nanoseconds per iteration of a dependent multiply-add chain.
#[inline(never)]
fn calibrate() -> f64 {
    const N: u64 = 2_000_000;
    let t = Instant::now();
    let mut x = black_box(1u64);
    for i in 0..N {
        x = black_box(x.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(i));
    }
    black_box(x);
    t.elapsed().as_secs_f64() * 1e9 / N as f64
}

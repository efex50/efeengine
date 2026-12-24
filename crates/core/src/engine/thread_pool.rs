//! The engine's face of the global job pool in `efeengine_platform::thread` (native OS threads, or
//! Web Workers on wasm32), plus the engine's sizing policy.
//!
//! wgpu objects, SDL windows and the event pump, and DOM objects (`web_sys` handles, closures) must
//! stay on the main thread and must never be moved into pool jobs. Only `Send` data crosses.

use efeengine_platform::{env, thread};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::wasm_bindgen;

/// Runs a job on the global pool. `Err` when there is no pool (a browser page without workers).
pub use thread::pool::{JobHandle, spawn_job as spawn_global};

/// Creates the global pool with `workers` workers (at least 1), or resizes it. In the browser call
/// it on the main thread; on a page that cannot start workers it warns and leaves no pool.
pub fn init_global_pool(workers: usize) {
    if let Err(e) = thread::init_pool(workers, crate::config::wasm_js_path()) {
        crate::global_warn(&format!("no thread pool, running single-threaded: {e}"));
    }
}

/// [`init_global_pool`] sized from the core count, or `EFE_THREADS`.
pub fn init_global_pool_auto() {
    let cores = thread::available_parallelism();
    let workers = env::var("EFE_THREADS").ok().flatten().and_then(|s| s.parse().ok()).unwrap_or_else(|| thread::pool::worker_count(cores));
    init_global_pool(workers);
    crate::debug_info(&format!("cores: {cores}, pool workers: {}", global_pool_size()));
}

/// Changes the number of global pool workers (clamped to >= 1). Before the pool exists this only
/// records the size. Call from the main thread; running jobs finish first and wasm never blocks.
pub fn set_global_pool_size(workers: usize) {
    if let Err(e) = thread::resize_pool(workers) {
        crate::global_warn(&format!("cannot resize the thread pool: {e}"));
    }
}

/// The number of workers the global pool has, or was asked to have. It is not a sign that a pool
/// exists.
pub fn global_pool_size() -> usize {
    thread::pool_size()
}

/// Exported to JS.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub fn __init_thread_pool(workers: usize) {
    init_global_pool(workers);
}

/// Starts a worker that runs `f` once and then returns to its JS event loop (timers, MessagePort
/// and WebCodecs callbacks work in it), unlike pool workers that block in a job loop. Stop it
/// cooperatively and call [`close_current_worker`] from inside it; never `terminate()` it.
/// `None` (with a warning) when it cannot start.
#[cfg(target_arch = "wasm32")]
pub fn spawn_event_worker(f: Box<dyn FnOnce() + Send>) -> Option<web_sys::Worker> {
    if let Some(path) = crate::config::wasm_js_path() {
        thread::set_wasm_js(path);
    }
    thread::spawn_event_worker(f).map_err(|e| crate::global_warn(&format!("cannot start a worker: {e}"))).ok()
}

#[cfg(target_arch = "wasm32")]
pub use thread::close_current_worker;

/// Lock a std `Mutex` without ever waiting in the OS: spin on `try_lock`. A contended std `Mutex`
/// waits with `Atomics.wait` on wasm, which throws on the browser main thread. Use this for locks
/// the main thread can take while another thread holds them (held only for very short sections).
/// A poisoned lock is recovered.
pub(crate) fn lock_nb<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    loop {
        match m.try_lock() {
            Ok(g) => return g,
            Err(std::sync::TryLockError::Poisoned(e)) => return e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => std::hint::spin_loop(),
        }
    }
}

/// Tests that assert the exact global pool size hold this; `Executor::new` takes it while it grows the pool.
#[cfg(test)]
pub(crate) static POOL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn global_size_api() {
        // Uses the global pool; `Executor::new` (which may grow it) takes the same lock in tests.
        let _g = POOL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        init_global_pool(2);
        set_global_pool_size(2); // the pool may already exist (and be larger) from other tests
        assert_eq!(global_pool_size(), 2);
        set_global_pool_size(0);
        assert_eq!(global_pool_size(), 1);
        set_global_pool_size(3);
        assert_eq!(global_pool_size(), 3);
        let count = Arc::new(AtomicUsize::new(0));
        let jobs: Vec<_> = (0..20)
            .map(|_| {
                let c = count.clone();
                spawn_global(move || {
                    c.fetch_add(1, Ordering::SeqCst);
                })
                .unwrap()
            })
            .collect();
        set_global_pool_size(2);
        for job in jobs {
            job.join();
        }
        assert_eq!(count.load(Ordering::SeqCst), 20);
        assert_eq!(global_pool_size(), 2);
    }
}

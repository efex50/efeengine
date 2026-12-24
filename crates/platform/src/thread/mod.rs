//! Threads and the global job pool: OS threads natively, Web Workers (shared memory) in the browser.
//! Only `Send` data crosses into a job; DOM objects and windows stay on their own thread.
//!
//! A wasm build without atomics (`target_feature = "atomics"` off) has unshared memory and no
//! threads: see [`BUILT_WITH_THREADS`].

pub mod pool;

#[cfg(not(target_family = "wasm"))]
mod native;
#[cfg(all(target_family = "wasm", target_feature = "atomics"))]
mod web;
#[cfg(all(target_family = "wasm", not(target_feature = "atomics")))]
#[path = "web_single.rs"]
mod web;

#[cfg(not(target_family = "wasm"))]
pub use native::{available_parallelism, is_main_thread, sleep, spawn_named, yield_now};
#[cfg(target_family = "wasm")]
pub use web::{available_parallelism, close_current_worker, is_main_thread, set_wasm_js, spawn_event_worker, yield_now};

pub use pool::{init_pool, pool_size, resize_pool, spawn};

/// `false` only in a wasm build without atomics, which cannot start any thread.
pub const BUILT_WITH_THREADS: bool = cfg!(any(not(target_family = "wasm"), target_feature = "atomics"));

/// Whether a worker can be started here: a build with threads and, in the browser, a cross-origin
/// isolated page.
pub fn can_spawn() -> bool {
    #[cfg(target_family = "wasm")]
    return BUILT_WITH_THREADS && web::available_to_page();
    #[cfg(not(target_family = "wasm"))]
    true
}

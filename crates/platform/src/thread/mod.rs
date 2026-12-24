//! Threads and the global job pool: OS threads natively, Web Workers (shared memory) in the browser.
//! Only `Send` data crosses into a job; DOM objects and windows stay on their own thread.

pub mod pool;

#[cfg(not(target_family = "wasm"))]
mod native;
#[cfg(target_family = "wasm")]
mod web;

#[cfg(not(target_family = "wasm"))]
pub use native::{available_parallelism, is_main_thread, sleep, spawn_named, yield_now};
#[cfg(target_family = "wasm")]
pub use web::{available_parallelism, close_current_worker, is_main_thread, set_wasm_js, spawn_event_worker, yield_now};

pub use pool::{init_pool, pool_size, resize_pool, spawn};

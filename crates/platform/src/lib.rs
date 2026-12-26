//! The engine's own std-like library: everything that talks to the host (files, network, clocks,
//! threads, environment, processes) goes through here and is done natively with `std`, or in the
//! browser with web APIs.
//!
//! Operations that can take time return a [`Request`]; nothing here blocks the browser main thread.
//! See `docs/PLATFORM.md`.

// A panic takes the game down: handle the case, or `expect` with the invariant named.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]
mod error;
mod request;
mod sync;
#[cfg(target_arch = "wasm32")]
mod web_rt;

#[cfg(target_os = "android")]
pub mod android;
pub mod env;
pub mod fs;
pub mod net;
pub mod process;
mod random;
pub mod thread;
pub mod time;

pub use error::{Error, ErrorKind, Result};
pub use random::random_bytes;
pub use request::{Completer, Request};

/// Immutable shared bytes.
pub type Bytes = std::sync::Arc<[u8]>;

//! Opt-in in-process loader for approved native mods (ABI v1, package D4).
//!
//! A game opts in visibly by adding [`NativeHostPlugin`] to its `Engine` and explicitly
//! approving each format 3 mod with `BoundConsent` (`NativeMode::InProcess`). Games that do
//! not depend on this crate link no dynamic-loading code, and on `wasm32` this crate compiles
//! empty with zero native dependencies.
//!
//! # Dynamic-loading choice
//! This crate uses `libloading` `0.8.9` (already in `Cargo.lock`, ISC licence, allowed in
//! `deny.toml`) through its OS-specific entry points (`RTLD_NOW | RTLD_LOCAL` on Unix and
//! `LOAD_LIBRARY_SEARCH_SYSTEM32` on Windows), paired with `rustix` on Unix and `windows-sys`
//! on Windows for symlink-safe single-read staging and owner-only private directories.
//!
//! # Trust and failure boundaries
//! In-process native mods execute with the same OS permissions and memory access as the game.
//! The following **cannot** be caught or undone in-process:
//! - Rust panics in mods built with `panic = "abort"` (including Cargo's `optimize` profile).
//! - C++ exceptions that escape `EFE_NATIVE_GUARD_BEGIN` / `EFE_NATIVE_GUARD_END`.
//! - Hardware faults and undefined behaviour (segfaults, illegal instructions, stack overflow,
//!   heap corruption, out-of-bounds memory writes).
//! - Infinite loops or blocking calls (there is no preemption inside a C call).
//! - Side effects of library constructors (`.init_array` / `DllMain`) once an approved image is
//!   opened, and process-wide state mutated before logical unload.
//! - Background threads or retained callbacks that violate ABI v1.
//! - Transitive dependencies resolved by the OS loader (`DT_NEEDED` / `RPATH` / `LD_LIBRARY_PATH`
//!   on Unix, `System32` / KnownDLLs on Windows) beyond the approved image itself.

// A panic takes the game down: handle the case, or `expect` with the invariant named.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

#[cfg(not(target_arch = "wasm32"))]
mod ffi;
#[cfg(not(target_arch = "wasm32"))]
mod image;
#[cfg(not(target_arch = "wasm32"))]
mod loader;
#[cfg(not(target_arch = "wasm32"))]
mod platform;
#[cfg(not(target_arch = "wasm32"))]
mod plugin;
#[cfg(not(target_arch = "wasm32"))]
mod target;

#[cfg(not(target_arch = "wasm32"))]
pub use image::MappedImageStats;
#[cfg(not(target_arch = "wasm32"))]
pub use loader::{DEFAULT_MAX_MAPPED_BYTES, DEFAULT_MAX_MAPPED_IMAGES, NativeHost, NativeHostConfig, StagingMode};
#[cfg(not(target_arch = "wasm32"))]
pub use plugin::NativeHostPlugin;
#[cfg(not(target_arch = "wasm32"))]
pub use target::{HOST_TARGET, host_target};

//! Minimal 4-counter guest mod in Rust/Wasm for the mod-sides acceptance suite (A6).
//!
//! Build (needs the `wasm32-unknown-unknown` target):
//!
//!   RUSTFLAGS=-Cdebuginfo=0 cargo build --offline --release --target wasm32-unknown-unknown \
//!     --manifest-path crates/core/tests/mod_sides/fixtures/rust_src/Cargo.toml \
//!     --target-dir target/mod_sides_rust_wasm
//!   cp target/mod_sides_rust_wasm/wasm32-unknown-unknown/release/mod_sides_rust_counter.wasm \
//!     crates/core/tests/mod_sides/fixtures/rust_counter.wasm

#![no_std]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    core::arch::wasm32::unreachable()
}

#[link(wasm_import_module = "test@1")]
unsafe extern "C" {
    fn hit(tag: i64);
}

#[unsafe(no_mangle)]
pub extern "C" fn server_tick(_dt: f32) {
    unsafe { hit(1) };
}

#[unsafe(no_mangle)]
pub extern "C" fn client_tick(_dt: f32) {
    unsafe { hit(2) };
}

#[unsafe(no_mangle)]
pub extern "C" fn hybrid_tick(_dt: f32) {
    unsafe { hit(3) };
}

#[unsafe(no_mangle)]
pub extern "C" fn frame(_dt: f32) {
    unsafe { hit(4) };
}

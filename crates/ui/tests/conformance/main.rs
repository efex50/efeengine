//! Behaviour both native backends must show, one scenario for both. Each runs on the fallback
//! backend (no GPU needed) and, `#[ignore]`d, on the iced backend:
//! `cargo test -p efeengine-ui --features fallback,iced --test conformance -- --include-ignored`.
//! Scenarios use fixed sizes, so positions are known without asking a backend for its layout.
#![cfg(all(any(feature = "fallback", feature = "iced"), not(target_arch = "wasm32")))]

mod focus;
mod harness;
mod ime;
mod opacity;

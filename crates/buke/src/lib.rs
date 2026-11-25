//! Buke: a small Python/GDScript-flavoured scripting language that compiles to efevm bytecode
//! (see `buke/buke_lang_en.md`).
//!
//! The crate is lean on purpose: it depends on `efevm` only, never touches the file system
//! (sources come in as strings) and builds for `wasm32-unknown-unknown`. It contains no
//! `unsafe` code.
//!
//! [`abi`] is the single source of truth for the value representation (NaN-boxing), the type
//! codes, the operator codes, the GC root maps and the lowered signatures of the `buke.*` host
//! functions. The engine side (`efeengine-core`) re-exports it.
#![forbid(unsafe_code)]

pub mod abi;

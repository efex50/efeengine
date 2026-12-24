//! The lean `.efa` compiler: assembler, linker and mod-folder builder. No file system or
//! package writer is needed (the native helpers are `cfg`-gated), so it builds for wasm.

// Source text, `.efapi` files and paths are untrusted: no panics, no unchecked arithmetic.
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::wildcard_enum_match_arm
    ),
    warn(clippy::pedantic)
)]
// Pedantic lints that do not help here.
#![allow(
    clippy::many_single_char_names, // operands are `a`, `b`, `l`, `r`
    clippy::wildcard_imports,       // `ast::*` and the `use super::*` of split modules
    clippy::too_many_lines,         // dispatch over every node kind
    clippy::single_match_else,      // style only
    clippy::must_use_candidate,     // getters all over the public AST and diagnostics
    clippy::missing_errors_doc,     // errors are diagnostics; the doc says what is checked
    clippy::return_self_not_must_use, // builders
    clippy::case_sensitive_file_extension_comparisons, // `.efa` and `.buke` are case-sensitive
    clippy::match_same_arms,        // arms are kept apart where their reasons differ
    clippy::unused_self             // methods of the compiler state read better as methods
)]

pub mod asm;
pub mod link;
pub mod mod_folder;
mod num;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

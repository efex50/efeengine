#![forbid(unsafe_code)]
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
    warn(clippy::pedantic),
    // Pedantic lints that only ask for churn here:
    allow(
        clippy::must_use_candidate,      // nearly every getter and pure query
        clippy::missing_errors_doc,      // the error types and messages name the reasons
        clippy::too_many_lines,          // command, protocol and code generation tables
        clippy::many_single_char_names,  // indices, spans and LSP positions
        clippy::similar_names,           // `args`/`argv`, `sc`/`ec`
        clippy::match_same_arms          // arms are listed per case on purpose
    )
)]
// A lexer test uses an identifier outside the common Unicode profile on purpose (crate level only).
#![allow(uncommon_codepoints)] // the lint sees the source even in non-test builds
pub mod prelude;

pub mod compiler;
pub mod debugger;
pub use efa::{asm, link};
pub mod bindmodel;
pub mod bundle;
pub mod cgen;
pub mod disasm;
pub mod escape;
pub mod host;
pub mod host_std;
pub mod lsp;
pub mod native_cgen;
pub mod native_desc;
pub mod native_rustgen;
mod num;
pub mod pack;
pub mod read;
pub mod run_buke;
pub mod run_v2;
pub mod rustgen;

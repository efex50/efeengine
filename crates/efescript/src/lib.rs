// A lexer test uses an identifier outside the common Unicode profile on purpose (crate level only).
#![allow(uncommon_codepoints)] // the lint sees the source even in non-test builds
pub mod prelude;

pub mod compiler;
pub mod debugger;
pub use efa::{asm, link};
pub mod host;
pub mod host_std;
pub mod disasm;
pub mod run_v2;
pub mod bundle;
pub mod lsp;
pub mod pack;
pub mod bindmodel;
pub mod rustgen;
pub mod cgen;

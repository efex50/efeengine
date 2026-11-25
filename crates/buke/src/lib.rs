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
pub mod ast;
pub mod check;
pub mod codegen;
pub mod compile;
pub mod diag;
pub mod lexer;
pub mod parser;
pub mod repl;

pub use check::{Checked, SessionEnv};
pub use compile::{compile, CompiledBuke};
pub use diag::{BukeError, Diagnostic, Span};
pub use repl::{ReplCompiler, ReplHost, ReplUnit};

use efevm::ApiIndex;

/// Parse and check result without failing: `checked` is `None` when there were syntax errors
/// (the checker only runs on a clean parse, to avoid cascades).
pub struct Analysis {
    pub checked: Option<Checked>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Parses and checks `src`; `session` selects REPL session mode.
pub fn analyze(src: &str, api: &ApiIndex, session: Option<&SessionEnv>) -> Analysis {
    let parsed = parser::parse(src);
    if parsed.diagnostics.iter().any(Diagnostic::is_error) {
        return Analysis { checked: None, diagnostics: parsed.diagnostics };
    }
    let (checked, mut diagnostics) = check::check_program(parsed.program, api, session);
    let mut all = parsed.diagnostics;
    all.append(&mut diagnostics);
    Analysis { checked: Some(checked), diagnostics: all }
}

fn finish(src: &str, a: Analysis) -> Result<Checked, BukeError> {
    if a.diagnostics.iter().any(Diagnostic::is_error) {
        return Err(BukeError::compile(src, a.diagnostics));
    }
    a.checked.ok_or_else(|| BukeError::Runtime("internal error: no checked program".into()))
}

/// Parses and type-checks a file module.
pub fn check_source(src: &str, api: &ApiIndex) -> Result<Checked, BukeError> {
    finish(src, analyze(src, api, None))
}

/// Parses and type-checks one REPL input against the names defined by earlier inputs.
pub fn check_session(src: &str, api: &ApiIndex, env: &SessionEnv) -> Result<Checked, BukeError> {
    finish(src, analyze(src, api, Some(env)))
}

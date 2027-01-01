//! Buke: a small Python/GDScript-flavoured scripting language that compiles to efevm bytecode
//! (see `buke/buke_lang_en.md`).
//!
//! The crate is lean on purpose: it depends on `efevm` only, never touches the file system
//! (sources come in as strings) and builds for `wasm32-unknown-unknown`. It contains no
//! `unsafe` code.
//!
//! Source text is untrusted: nothing panics or recurses without bound on it. The limits, each
//! reported as a diagnostic: blocks, brackets, prefix operators, `**` and type arguments nest at
//! most 96 deep; an expression tree (`a + b + ...`, `a.b.c`, `f()()`, `x[0][0]`) is at most 200
//! high; the folded string constants of a program take at most 8 MiB. A compile error renders
//! the first 100 diagnostics.
//!
//! [`abi`] is the single source of truth for the value representation (NaN-boxing), the type
//! codes, the operator codes, the GC root maps and the lowered signatures of the `buke.*` host
//! functions. The engine side (`efeengine-core`) re-exports it.
#![forbid(unsafe_code)]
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

pub mod abi;
pub mod analysis;
pub mod ast;
pub mod check;
pub mod class;
pub mod codegen;
pub mod compile;
pub mod completeness;
pub mod diag;
pub mod fmt_spec;
pub mod lexer;
pub mod metadata;
mod mod_decls;
mod num;
pub mod parser;
mod prelude;
pub mod repl;
pub mod standalone;
mod static_type;
pub mod structs;

pub use check::{Checked, SessionEnv};
pub use compile::{
    CompileOptions, CompiledBuke, CompiledSide, CompiledSystem, CompiledSystemKind, ComponentDecl, ComponentFieldDecl, compile,
    compile_standalone, compile_with,
};
pub use completeness::{INDENT_WIDTH, InputStatus, check_input};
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
    analyze_in(src, api, session, None).0
}

/// [`analyze`] for a file module of the mod `mod_id` (`None`: a game script), for tools: it sees
/// the module's own `@component`, `@event` and `@provide` declarations. The second value is the
/// index the module was checked against when that differs from `api`.
pub fn analyze_module(src: &str, api: &ApiIndex, mod_id: Option<&str>) -> (Analysis, Option<ApiIndex>) {
    analyze_in(src, api, None, mod_id)
}

/// [`analyze`] for a module of the mod `mod_id`. The second value is the API index the module
/// was checked against when it differs from `api` (a mod: plus its own declarations).
fn analyze_in(src: &str, api: &ApiIndex, session: Option<&SessionEnv>, mod_id: Option<&str>) -> (Analysis, Option<ApiIndex>) {
    let mut parsed = parser::parse(src);
    let failed = |diagnostics| (Analysis { checked: None, diagnostics }, None);
    if parsed.diagnostics.iter().any(Diagnostic::is_error) {
        return failed(parsed.diagnostics);
    }
    let mut diagnostics = class::lower(&mut parsed.program, mod_id);
    let mut local = None;
    if let Some(id) = mod_id
        && !diagnostics.iter().any(Diagnostic::is_error)
    {
        match mod_decls::augment(api, &parsed.program, id) {
            Ok(ix) => {
                diagnostics.extend(mod_decls::validate_provides(&parsed.program, &ix, id));
                local = Some(ix);
            }
            Err(d) => diagnostics.extend(d),
        }
    }
    let mut all = parsed.diagnostics;
    if diagnostics.iter().any(Diagnostic::is_error) {
        all.extend(diagnostics);
        return failed(all);
    }
    let (checked, mut diagnostics) = check::check_program(parsed.program, local.as_ref().unwrap_or(api), session);
    all.append(&mut diagnostics);
    (Analysis { checked: Some(checked), diagnostics: all }, local)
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

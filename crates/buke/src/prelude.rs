//! Embedded Buke prelude (`prelude.buke`) and reachability-based linking helpers (§5.3).
//!
//! File modules link only the transitive closure of prelude functions actually referenced so
//! modules that do not use the prelude emit byte-for-byte identical output. REPL sessions install
//! the complete prelude once under `<prelude>`.

use crate::ast::{FuncDecl, StmtKind};
use crate::diag::{Diagnostic, Span};
use crate::parser;

/// Synthetic line-table file name assigned to embedded prelude functions.
pub const PRELUDE_FILE_NAME: &str = "<prelude>";
/// Source text of the standard Buke prelude (`map`, `filter`, `sorted`, list `sort`).
pub const PRELUDE_SRC: &str = include_str!("prelude.buke");
/// Private prelude helper invoked by `items.sort(key = null)`.
pub const PRELUDE_SORT_HELPER: &str = "__buke_list_sort";

/// Public prelude functions: `(name, min_args, max_args)`.
pub const PRELUDE_PUBLIC: &[(&str, usize, usize)] = &[("map", 2, 2), ("filter", 2, 2), ("sorted", 1, 2)];

/// Returns true when `name` is one of the public prelude functions (`map`, `filter`, `sorted`).
pub fn is_public(name: &str) -> bool {
    PRELUDE_PUBLIC.iter().any(|(n, _, _)| *n == name)
}

/// Returns direct prelude dependencies of `name` (in link order).
pub fn deps_of(name: &str) -> &'static [&'static str] {
    match name {
        "sorted" | "__buke_list_sort" => &["__buke_merge_sort_keys"],
        _ => &[],
    }
}

/// Parses `prelude.buke` assigning AST node IDs starting at `base_id`.
pub(crate) fn parse_decls(base_id: u32) -> Result<(Vec<FuncDecl>, u32), Diagnostic> {
    let parsed = parser::parse_from(PRELUDE_SRC, base_id);
    if let Some(d) = parsed.diagnostics.into_iter().find(Diagnostic::is_error) {
        return Err(Diagnostic::error(Span::default(), format!("internal compiler error in prelude: {}", d.message)));
    }
    let mut decls = Vec::new();
    for s in parsed.program.stmts {
        if let StmtKind::Func(f) = s.kind {
            decls.push(f);
        }
    }
    Ok((decls, parsed.program.node_count))
}

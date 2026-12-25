//! The Büke adapter of the language server: per-document state backed by the compiler-owned
//! [`buke::analysis::SemanticIndex`], diagnostics, completion, hover, definition, signature help
//! and document symbols.

mod completion;
mod format;
mod query;
mod resolve;

use super::text;
use buke::analysis::{self, SemanticIndex};
use buke::diag::{Severity, Span};
use efevm::api::ApiIndex;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::OnceLock;

pub use completion::completion;
pub use format::document_symbols;
pub use query::{definition, hover, signature_help};

/// Lazily constructed standalone `std.*` API index used when no engine `.efapi` is supplied.
fn standalone_api() -> &'static ApiIndex {
    static STANDALONE: OnceLock<ApiIndex> = OnceLock::new();
    STANDALONE.get_or_init(|| crate::run_buke::standalone_api(None).unwrap_or_default())
}

/// What is kept of the last analysis of a document.
#[derive(Default)]
pub struct State {
    semantic: SemanticIndex,
    /// The API index plus the module's own declarations, when the two differ.
    local_api: Option<ApiIndex>,
    /// True when `local_api` was derived from a server-supplied engine `.efapi` index.
    used_server_api: bool,
    /// The semantic index comes from the current text (else from the last one that parsed).
    fresh: bool,
    parsed_once: bool,
}

pub fn is_buke(uri: &str, language: Option<&str>) -> bool {
    language == Some("buke") || uri.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("buke"))
}

/// `[mod] id` of the nearest `mod.toml` above `file`: the file is then compiled as that mod.
pub fn mod_id_of(file: &Path) -> Option<String> {
    let manifest = file.ancestors().skip(1).map(|d| d.join("mod.toml")).find(|p| p.is_file())?;
    manifest_id(&crate::read::text(manifest).ok()?)
}

fn manifest_id(text: &str) -> Option<String> {
    let mut in_mod = false;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if let Some(sec) = line.strip_prefix('[') {
            in_mod = sec.trim_end_matches(']').trim() == "mod";
        } else if let Some((k, v)) = line.split_once('=').filter(|_| in_mod) {
            if k.trim() == "id" {
                let v = v.trim();
                return ['"', '\''].iter().find_map(|&q| v.strip_prefix(q)?.strip_suffix(q).map(str::to_string));
            }
        }
    }
    None
}

impl State {
    /// Analyses `text` against the engine API index (or the standalone `std.*` index when none
    /// is supplied, suppressing cascading unresolved-engine diagnostics).
    pub fn update(&mut self, text: &str, api: Option<&ApiIndex>, mod_id: Option<&str>) -> Vec<Value> {
        let active = match api {
            Some(a) => a,
            None => standalone_api(),
        };
        let res = analysis::analyze_module(text, active, mod_id);
        let parses = !res.has_parse_error;
        let diagnostics = if api.is_none() {
            analysis::filter_missing_engine_diagnostics(res.diagnostics, &res.index.engine_aliases)
        } else {
            res.diagnostics
        };
        self.fresh = parses;
        if parses || !self.parsed_once {
            self.semantic = res.index;
            self.local_api = res.local_api;
            self.used_server_api = api.is_some();
            self.parsed_once |= parses;
        }
        let lines = text::lines(text);
        diagnostics
            .iter()
            .map(|d| {
                let severity = if d.severity == Severity::Error { 1 } else { 2 };
                json!({"range": range(&lines, d.span), "severity": severity, "source": "buke", "message": d.message})
            })
            .collect()
    }

    pub(super) fn api<'a>(&'a self, server: Option<&'a ApiIndex>) -> &'a ApiIndex {
        match server {
            Some(s) => {
                if self.used_server_api {
                    self.local_api.as_ref().unwrap_or(s)
                } else {
                    s
                }
            }
            None => {
                if self.used_server_api {
                    standalone_api()
                } else {
                    match self.local_api.as_ref() {
                        Some(a) => a,
                        None => standalone_api(),
                    }
                }
            }
        }
    }
}

/// The LSP range of a Büke span (columns count characters).
pub(super) fn range(lines: &[&str], s: Span) -> Value {
    if s.line == 0 {
        return text::range_json(0, 0, 0, 0);
    }
    let li = s.line.saturating_sub(1);
    let line = lines.get(text::to_usize(li)).copied().unwrap_or("");
    let n = line.chars().count();
    let start = text::to_usize(s.col.saturating_sub(1)).min(n);
    let end = start.saturating_add(text::to_usize(s.len.max(1))).min(n);
    text::range_json(li, text::utf16_col(line, start), li, text::utf16_col(line, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mod_ids() {
        assert_eq!(manifest_id("[mod]\nid = \"a\" # c\n[build]\n"), Some("a".into()));
        assert_eq!(manifest_id("[build]\nid = \"a\"\n"), None);
    }

    #[test]
    fn hover_and_completion_inside_fstring() {
        let src = "var alpha: int = 7\nvar msg := f\"value={alpha:d}\"\n";
        let mut st = State::default();
        let diags = st.update(src, None, None);
        assert!(diags.is_empty(), "{diags:?}");
        // Hover over `alpha` inside `{alpha:d}` (line 1, col 21).
        let h = hover(&st, None, src, 1, 21);
        assert!(h.to_string().contains("alpha"), "{h}");
        // Completion inside `{...}` offers `alpha`.
        let c = completion(&st, None, "var alpha: int = 7\nvar msg := f\"value={al}\"\n", 1, 22);
        assert!(c.to_string().contains("alpha"), "{c}");
        // Completion inside literal text and format spec is suppressed.
        assert_eq!(completion(&st, None, src, 1, 15), json!([]));
        assert_eq!(completion(&st, None, src, 1, 26), json!([]));
    }
}

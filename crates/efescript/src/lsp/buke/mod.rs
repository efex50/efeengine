//! The Büke adapter of the language server: per-document state (kept from the last text that
//! parsed), diagnostics, and the queries of [`query`].

mod index;
mod query;

use super::text;
use buke::diag::{Diagnostic, Severity, Span};
use efevm::api::ApiIndex;
use index::Index;
use serde_json::{json, Value};
use std::path::Path;

pub use query::{completion, definition, document_symbols, hover, signature_help};

/// What is kept of the last analysis of a document.
#[derive(Default)]
pub struct State {
    index: Index,
    /// The API index plus the module's own declarations, when the two differ.
    local_api: Option<ApiIndex>,
    /// The index comes from the current text (else from the last one that parsed).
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
    /// Analyses `text` and returns its diagnostics. Without an API index only syntax is
    /// reported: every engine name would be unknown.
    pub fn update(&mut self, text: &str, api: Option<&ApiIndex>, mod_id: Option<&str>) -> Vec<Value> {
        let parsed = buke::parser::parse(text);
        let parses = !parsed.diagnostics.iter().any(Diagnostic::is_error);
        let (diagnostics, checked, local_api) = match api {
            Some(api) => {
                let (a, local) = buke::analyze_module(text, api, mod_id);
                (a.diagnostics, a.checked, local)
            }
            None => (parsed.diagnostics, None, None),
        };
        self.fresh = parses;
        if parses || !self.parsed_once {
            self.index = Index::build(text, &parsed.program, checked.as_ref());
            self.local_api = local_api;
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

    fn api<'a>(&'a self, server: Option<&'a ApiIndex>) -> Option<&'a ApiIndex> {
        // `server` first decides availability: a removed index must not stay in use.
        server.map(|s| self.local_api.as_ref().unwrap_or(s))
    }
}

/// The LSP range of a Büke span (columns count characters).
fn range(lines: &[&str], s: Span) -> Value {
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

//! Source positions, diagnostics and their rendering with a source line and carets.

use std::fmt::{self, Write as _};

/// A region of the source. `line` and `col` are 1-based and `col`/`len` count characters (not
/// bytes) on the first line of the region; `lo..hi` is the byte range in the source. The
/// default span (line 0) means "no position".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Span {
    pub line: u32,
    pub col: u32,
    pub len: u32,
    pub lo: u32,
    pub hi: u32,
}

impl Span {
    pub fn new(line: u32, col: u32, len: u32, lo: u32, hi: u32) -> Span {
        Span { line, col, len, lo, hi }
    }

    /// The span from the start of `self` to the end of `other`. When both are on one line the
    /// character length covers both; otherwise `len` stays that of `self` (the first token).
    pub fn join(self, other: Span) -> Span {
        if self.line == 0 {
            return other;
        }
        if other.line == 0 {
            return self;
        }
        let len =
            if other.line == self.line { other.col.saturating_add(other.len).saturating_sub(self.col).max(self.len) } else { self.len };
        Span { line: self.line, col: self.col, len, lo: self.lo, hi: other.hi.max(self.hi) }
    }

    pub fn is_empty_pos(&self) -> bool {
        self.line == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub span: Span,
    pub message: String,
    pub severity: Severity,
}

impl Diagnostic {
    pub fn error(span: Span, message: impl Into<String>) -> Diagnostic {
        Diagnostic { span, message: message.into(), severity: Severity::Error }
    }

    pub fn warning(span: Span, message: impl Into<String>) -> Diagnostic {
        Diagnostic { span, message: message.into(), severity: Severity::Warning }
    }

    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

/// Renders diagnostics, one block each, separated by a blank line:
///
/// ```text
/// error: mismatched types: expected `int`, found `str`
///  --> 3:14
///   |
/// 3 | var x: int = "a"
///   |              ^^^
/// ```
///
/// The gutter is as wide as the line number. A diagnostic without a position prints only its
/// first line. Carets cover the span on its first line (at least one, never past the line end).
pub fn render(source: &str, diagnostics: &[Diagnostic]) -> String {
    let lines: Vec<&str> = source.lines().collect();
    let mut out = String::new();
    for (n, d) in diagnostics.iter().enumerate() {
        if n > 0 {
            out.push('\n');
        }
        out.push_str(d.severity.label());
        out.push_str(": ");
        out.push_str(&d.message);
        out.push('\n');
        if d.span.line == 0 {
            continue;
        }
        let line_no = d.span.line.to_string();
        let pad = " ".repeat(line_no.len());
        let text = lines.get(crate::num::usize_of(d.span.line.saturating_sub(1))).copied().unwrap_or("");
        let _ = writeln!(out, "{pad}--> {}:{}", d.span.line, d.span.col);
        let _ = writeln!(out, "{pad} |");
        let _ = writeln!(out, "{line_no} | {text}");
        // Same prefix characters as the source line so tabs keep the carets aligned.
        let before: String = text
            .chars()
            .take(crate::num::usize_of(d.span.col.max(1).saturating_sub(1)))
            .map(|c| if c == '\t' { '\t' } else { ' ' })
            .collect();
        let line_chars = crate::num::u32_of(text.chars().count());
        let remaining = line_chars.saturating_sub(d.span.col.max(1).saturating_sub(1));
        let carets = d.span.len.max(1).min(remaining.max(1));
        let _ = writeln!(out, "{pad} | {before}{}", "^".repeat(crate::num::usize_of(carets)));
    }
    out
}

/// What a Buke entry point returns on failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BukeError {
    /// Compile-time diagnostics (errors and possibly warnings) and their rendered text.
    Compile { diagnostics: Vec<Diagnostic>, rendered: String },
    /// A failure while running (a trap, a missing function, ...).
    Runtime(String),
}

impl BukeError {
    /// Builds a compile error, rendering the diagnostics against `source`.
    pub fn compile(source: &str, diagnostics: Vec<Diagnostic>) -> BukeError {
        let rendered = render(source, &diagnostics);
        BukeError::Compile { diagnostics, rendered }
    }

    /// The diagnostics of a compile error (empty for a runtime error).
    pub fn diagnostics(&self) -> &[Diagnostic] {
        match self {
            BukeError::Compile { diagnostics, .. } => diagnostics,
            BukeError::Runtime(_) => &[],
        }
    }
}

impl fmt::Display for BukeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BukeError::Compile { rendered, .. } => f.write_str(rendered.trim_end_matches('\n')),
            BukeError::Runtime(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for BukeError {}

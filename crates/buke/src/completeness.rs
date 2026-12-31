//! Completeness check for interactive REPL input.
//!
//! Built directly on [`crate::lexer::lex`] so strings, comments and escapes are handled the same
//! way the compiler handles them (no string-guessing heuristics).

use std::borrow::Cow;

use crate::diag::Diagnostic;
use crate::lexer::{Tok, lex};

/// Spaces added per nesting level when auto-indenting a continuation line.
pub const INDENT_WIDTH: usize = 4;

/// Whether a REPL input buffer is ready to evaluate or needs another line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputStatus {
    /// Complete (including definite syntax errors such as an unterminated plain string or a
    /// mismatched bracket, so the REPL evaluates the input and displays the error).
    Complete,
    /// Needs more input; `indent` is the suggested number of leading spaces for the next line.
    NeedsMore { indent: usize },
}

/// Checks whether `src` is a complete REPL input or needs continuation lines.
///
/// Follows Python-like rules:
/// - Unclosed `(`, `[` or `{` -> [`InputStatus::NeedsMore`].
/// - Unterminated triple-quoted string (`"""` or `'''`) -> [`InputStatus::NeedsMore`] with
///   `indent: 0` so continuation lines are not auto-indented inside the literal.
/// - Definite lexer errors (unterminated plain string, mismatched/unmatched brackets, tab
///   indentation, invalid unindent, bad escape/token) -> [`InputStatus::Complete`], so the REPL
///   surfaces the error immediately.
/// - A line ending with `:` (excluding single-line suites like `for q in xs: print(q)`) or a
///   still-open indented block -> [`InputStatus::NeedsMore`], until closed by a trailing blank
///   line (or dedented back to column 0 with a complete statement).
///
/// Never panics on untrusted input.
pub fn check_input(src: &str) -> InputStatus {
    let norm = normalize_newlines(src);
    if norm.trim().is_empty() {
        return InputStatus::Complete;
    }

    let lexed = lex(&norm);
    let mut unclosed_bracket = false;
    let mut unterminated_triple = false;
    for d in &lexed.diagnostics {
        match classify_diag(&norm, d) {
            DiagKind::DefiniteError => return InputStatus::Complete,
            DiagKind::UnclosedBracket => unclosed_bracket = true,
            DiagKind::UnterminatedTripleQuote => unterminated_triple = true,
        }
    }

    if unterminated_triple {
        return InputStatus::NeedsMore { indent: 0 };
    }

    let (indent_stack, last_sig) = scan_tokens(&lexed.tokens, norm.len());

    if unclosed_bracket {
        let block_indent = indent_stack.last().copied().unwrap_or(0);
        let suggested = block_indent.saturating_add(INDENT_WIDTH);
        let last_indent = last_nonempty_line_indent(&norm);
        let indent = last_indent.max(suggested);
        return InputStatus::NeedsMore { indent };
    }

    let Some(last_is_colon) = last_sig else {
        // Comment-only input.
        return InputStatus::Complete;
    };

    if ends_with_blank_line(&norm) {
        return InputStatus::Complete;
    }

    let block_indent = indent_stack.last().copied().unwrap_or(0);
    if last_is_colon {
        return InputStatus::NeedsMore { indent: block_indent.saturating_add(INDENT_WIDTH) };
    }
    if block_indent > 0 {
        return InputStatus::NeedsMore { indent: block_indent };
    }
    InputStatus::Complete
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiagKind {
    DefiniteError,
    UnclosedBracket,
    UnterminatedTripleQuote,
}

fn classify_diag(norm: &str, d: &Diagnostic) -> DiagKind {
    if d.message.starts_with("unclosed `") {
        return DiagKind::UnclosedBracket;
    }
    if matches!(d.message.as_str(), "unterminated string literal" | "unterminated f-string literal") {
        let lo = usize::try_from(d.span.lo).unwrap_or(norm.len());
        // An f-string's span starts at its `f` prefix.
        let open = norm.get(lo..).map(|rest| rest.strip_prefix('f').unwrap_or(rest));
        if open.is_some_and(|rest| rest.starts_with("\"\"\"") || rest.starts_with("'''")) {
            return DiagKind::UnterminatedTripleQuote;
        }
    }
    DiagKind::DefiniteError
}

/// Walks the token stream to reconstruct the active indentation stack (ignoring synthetic EOF
/// dedents) and reports whether a significant token was seen and whether the last one was `:`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "only structure tokens and `:` affect completeness; future `Tok` variants are regular tokens"
)]
fn scan_tokens(tokens: &[crate::lexer::Token], src_len: usize) -> (Vec<usize>, Option<bool>) {
    let mut indents = vec![0usize];
    let mut last_is_colon = None;
    for t in tokens {
        match &t.tok {
            Tok::Eof => break,
            Tok::Newline => {}
            Tok::Indent => {
                // `col` is 1-based, so the leading whitespace width is `col - 1`.
                let width = usize::try_from(t.span.col.saturating_sub(1)).unwrap_or(0);
                indents.push(width);
            }
            Tok::Dedent => {
                // Synthetic dedents emitted at EOF share `lo == src_len` and do not mean the user
                // actually returned to an outer column.
                let lo = usize::try_from(t.span.lo).unwrap_or(src_len);
                if lo < src_len && indents.len() > 1 {
                    indents.pop();
                }
            }
            Tok::Colon => last_is_colon = Some(true),
            _ => last_is_colon = Some(false),
        }
    }
    (indents, last_is_colon)
}

fn normalize_newlines(src: &str) -> Cow<'_, str> {
    if !src.contains('\r') {
        return Cow::Borrowed(src);
    }
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// True when `norm` ends with a newline whose preceding line contains only whitespace
/// (not a `#` comment, which does not terminate an indented block in Python).
fn ends_with_blank_line(norm: &str) -> bool {
    let Some(without_final) = norm.strip_suffix('\n') else {
        return false;
    };
    let last_line = without_final.rsplit('\n').next().unwrap_or(without_final);
    last_line.bytes().all(|b| matches!(b, b' ' | b'\t' | b'\x0c'))
}

fn last_nonempty_line_indent(norm: &str) -> usize {
    for line in norm.split('\n').rev() {
        if !line.trim().is_empty() {
            return line.bytes().take_while(|b| *b == b' ').count();
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_comments_and_simple_statements_are_complete() {
        for s in ["", "   ", "\n\n", "# comment:", "# unclosed (", "1 + 2", "var x = 1", "print(\"hi\")", "a & b == c", "x |= 1 << 2", "~x"]
        {
            assert_eq!(check_input(s), InputStatus::Complete, "input: {s:?}");
        }
        assert_eq!(check_input("(a << 2"), InputStatus::NeedsMore { indent: 4 });
        assert_eq!(check_input("var m := (\n    a & b\n    | c\n)"), InputStatus::Complete);
    }

    #[test]
    fn strings_and_comments_with_colons_and_brackets_do_not_trick_it() {
        for s in [
            "var s = \"hello: (world [1, {2}])\"",
            "var s = 'func f():'",
            "var t = \"\"\"unclosed ( here: [\"\"\"",
            "var x = 1 # trailing colon:",
            "var x = 1 # unclosed (",
            "var d = {\"a\": 1, \"b\": 2}",
            "if true: print(\"a: b\") # comment:",
        ] {
            assert_eq!(check_input(s), InputStatus::Complete, "input: {s:?}");
        }
    }

    #[test]
    fn unicode_identifiers_strings_and_comments() {
        assert_eq!(check_input("var selam = \"merhaba: 世界 [🦀]\""), InputStatus::Complete);
        assert_eq!(check_input("func selam(isim: str): # Türkçe: (yorum)"), InputStatus::NeedsMore { indent: 4 });
        assert_eq!(check_input("func selam(isim: str):\n    print(\"merhaba \" + isim)\n\n"), InputStatus::Complete);
        assert_eq!(check_input("var café = \"☕"), InputStatus::Complete);
        assert_eq!(check_input("var café = \"\"\"☕"), InputStatus::NeedsMore { indent: 0 });
    }

    #[test]
    fn open_brackets_need_more_and_mismatched_are_complete() {
        assert_eq!(check_input("foo(1, 2"), InputStatus::NeedsMore { indent: 4 });
        assert_eq!(check_input("var xs = [\n    1,\n    2,"), InputStatus::NeedsMore { indent: 4 });
        assert_eq!(check_input("var d = {"), InputStatus::NeedsMore { indent: 4 });
        assert_eq!(check_input("func f():\n    var xs = ["), InputStatus::NeedsMore { indent: 8 });
        assert_eq!(check_input("func f():\n    var xs = [\n        1,"), InputStatus::NeedsMore { indent: 8 });
        assert_eq!(check_input("var xs = [\n    1,\n    2\n]"), InputStatus::Complete);
        assert_eq!(check_input("foo(1, 2\n\n"), InputStatus::NeedsMore { indent: 4 });
        // Definite errors complete immediately so the REPL prints them.
        assert_eq!(check_input("(]"), InputStatus::Complete);
        assert_eq!(check_input("1 + 2)"), InputStatus::Complete);
    }

    #[test]
    fn triple_quotes_need_more_and_plain_unterminated_is_complete() {
        assert_eq!(check_input("var s = \"\"\""), InputStatus::NeedsMore { indent: 0 });
        assert_eq!(check_input("var s = \"\"\"hello\n\n"), InputStatus::NeedsMore { indent: 0 });
        assert_eq!(check_input("var s = '''hello\nworld"), InputStatus::NeedsMore { indent: 0 });
        assert_eq!(check_input("var s = \"\"\"hello\nworld\"\"\""), InputStatus::Complete);
        // Plain unterminated strings are definite errors -> Complete.
        assert_eq!(check_input("\"hello"), InputStatus::Complete);
        assert_eq!(check_input("'hello"), InputStatus::Complete);
        assert_eq!(check_input("print(\"hello"), InputStatus::Complete);
        assert_eq!(check_input("var s = \"hello\\\"world"), InputStatus::Complete);
        assert_eq!(check_input("\""), InputStatus::Complete);
        assert_eq!(check_input("\"\""), InputStatus::Complete);
        assert_eq!(check_input("\"\"\"\""), InputStatus::NeedsMore { indent: 0 });
        assert_eq!(check_input("var a = \"oops\n\"\"\"still open"), InputStatus::Complete);
    }

    #[test]
    fn f_strings_follow_the_same_rules() {
        assert_eq!(check_input("print(f\"a: {x:>4} [\")"), InputStatus::Complete);
        assert_eq!(check_input("var s = f\"\"\"hello {x}"), InputStatus::NeedsMore { indent: 0 });
        assert_eq!(check_input("var s = f'''a {foo(1,"), InputStatus::NeedsMore { indent: 0 });
        assert_eq!(check_input("var s = f\"\"\"hello\n{x}\"\"\""), InputStatus::Complete);
        assert_eq!(check_input("f\"hello {x"), InputStatus::Complete);
        assert_eq!(check_input("f\"hello"), InputStatus::Complete);
    }

    #[test]
    fn single_line_suites_complete_immediately() {
        assert_eq!(check_input("for q in xs: print(q)"), InputStatus::Complete);
        assert_eq!(check_input("if true: pass"), InputStatus::Complete);
        assert_eq!(check_input("func f() -> int: return 1"), InputStatus::Complete);
        // Inside an open block, a single-line suite keeps the outer block open.
        assert_eq!(check_input("if true:\n    for q in xs: print(q)"), InputStatus::NeedsMore { indent: 4 });
        assert_eq!(check_input("if true:\n    for q in xs: print(q)\n\n"), InputStatus::Complete);
    }

    #[test]
    fn blocks_nested_blocks_else_elif_and_comments() {
        assert_eq!(check_input("if true:"), InputStatus::NeedsMore { indent: 4 });
        assert_eq!(check_input("if true:\n    var x = 1"), InputStatus::NeedsMore { indent: 4 });
        assert_eq!(check_input("if true:\n    var x = 1\n"), InputStatus::NeedsMore { indent: 4 });
        assert_eq!(check_input("if true:\n    var x = 1\n    # comment"), InputStatus::NeedsMore { indent: 4 });
        assert_eq!(check_input("if true:\n    var x = 1\n# outer comment"), InputStatus::NeedsMore { indent: 4 });
        assert_eq!(check_input("if true:\n    var x = 1\n\n"), InputStatus::Complete);
        assert_eq!(check_input("if true:\n    var x = 1\n    \n"), InputStatus::Complete);
        // Blank line right after header completes so parser reports missing body.
        assert_eq!(check_input("if true:\n\n"), InputStatus::Complete);
        // elif / else continue.
        assert_eq!(check_input("if a:\n    x = 1\nelif b:"), InputStatus::NeedsMore { indent: 4 });
        assert_eq!(check_input("if a:\n    x = 1\nelse:"), InputStatus::NeedsMore { indent: 4 });
        assert_eq!(check_input("if a:\n    x = 1\nelse:\n    x = 2"), InputStatus::NeedsMore { indent: 4 });
        assert_eq!(check_input("if a:\n    x = 1\nelse:\n    x = 2\n\n"), InputStatus::Complete);
        // Nested blocks.
        assert_eq!(check_input("func f():\n    if true:"), InputStatus::NeedsMore { indent: 8 });
        assert_eq!(check_input("func f():\n    if true:\n        return 1"), InputStatus::NeedsMore { indent: 8 });
        assert_eq!(check_input("func f():\n    if true:\n        return 1\n    else:"), InputStatus::NeedsMore { indent: 8 });
        assert_eq!(check_input("func f():\n    if true:\n        return 1\n    var y = 2"), InputStatus::NeedsMore { indent: 4 });
        assert_eq!(check_input("func f():\n    if true:\n        return 1\n    var y = 2\n\n"), InputStatus::Complete);
        // Complete pasted multi-line code dedented back to 0.
        assert_eq!(check_input("func f():\n    return 1\nf()"), InputStatus::Complete);
        assert_eq!(check_input("var a = 1\nvar b = 2\na + b"), InputStatus::Complete);
        // CRLF normalization.
        assert_eq!(check_input("if true:\r\n    var x = 1\r\n\r\n"), InputStatus::Complete);
        assert_eq!(check_input("if true:\r\n    var x = 1\r\n"), InputStatus::NeedsMore { indent: 4 });
    }

    #[test]
    fn bad_indentation_completes_so_error_is_shown() {
        assert_eq!(check_input("if true:\n\tpass"), InputStatus::Complete);
        assert_eq!(check_input("if true:\n    x = 1\n  y = 2"), InputStatus::Complete);
    }

    #[test]
    fn deep_nesting_does_not_panic() {
        let deep = "(".repeat(256);
        assert_eq!(check_input(&deep), InputStatus::NeedsMore { indent: 4 });
    }

    #[test]
    fn nested_functions_and_fn_suites() {
        assert_eq!(check_input("var f = fn(x: int) -> int: x + 1"), InputStatus::Complete);
        assert_eq!(check_input("var f = fn(x: int): return x"), InputStatus::Complete);
        assert_eq!(check_input("var f = fn(x):"), InputStatus::NeedsMore { indent: 4 });
        assert_eq!(check_input("var f = fn(x) -> int:"), InputStatus::NeedsMore { indent: 4 });
        assert_eq!(check_input("var f = fn(x):\n    return x + 1"), InputStatus::NeedsMore { indent: 4 });
        assert_eq!(check_input("var f = fn(x):\n    return x + 1\n\n"), InputStatus::Complete);
        assert_eq!(check_input("var f = fn(x:\n"), InputStatus::NeedsMore { indent: 4 });
        assert_eq!(check_input("var f = fn"), InputStatus::Complete);
        assert_eq!(check_input("var f = fn(x) -> int"), InputStatus::Complete);
        assert_eq!(check_input("func outer():\n    func inner():"), InputStatus::NeedsMore { indent: 8 });
        assert_eq!(check_input("func outer():\n    func inner():\n        return 1"), InputStatus::NeedsMore { indent: 8 });
        assert_eq!(
            check_input("func outer():\n    func inner():\n        return 1\n    return inner"),
            InputStatus::NeedsMore { indent: 4 }
        );
        assert_eq!(check_input("func outer():\n    func inner():\n        return 1\n    return inner\n\n"), InputStatus::Complete);
        assert_eq!(check_input("var f = fn():\n    var g = fn(x):"), InputStatus::NeedsMore { indent: 8 });
        assert_eq!(check_input("var f = fn():\n    var g = fn(x):\n        return x\n    return g\n\n"), InputStatus::Complete);
    }
}

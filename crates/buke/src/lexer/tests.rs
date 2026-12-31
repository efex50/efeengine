use super::*;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

fn kinds(src: &str) -> Vec<Tok> {
    lex(src).tokens.into_iter().map(|t| t.tok).collect()
}

fn errs(src: &str) -> Vec<(u32, u32, u32, String)> {
    lex(src).diagnostics.into_iter().map(|d| (d.span.line, d.span.col, d.span.len, d.message)).collect()
}

#[test]
fn simple_statement() {
    assert_eq!(kinds("var x = 1"), vec![Tok::Var, Tok::Ident("x".into()), Tok::Assign, Tok::Int(1), Tok::Newline, Tok::Eof]);
}

#[test]
fn indent_and_dedent() {
    let k = kinds("if x:\n    a\nb\n");
    assert_eq!(
        k,
        vec![
            Tok::If,
            Tok::Ident("x".into()),
            Tok::Colon,
            Tok::Newline,
            Tok::Indent,
            Tok::Ident("a".into()),
            Tok::Newline,
            Tok::Dedent,
            Tok::Ident("b".into()),
            Tok::Newline,
            Tok::Eof
        ]
    );
}

#[test]
fn dedent_multiple_levels() {
    let k = kinds("a:\n  b:\n    c:\n      d\ne\n");
    let dedents = k.iter().filter(|t| **t == Tok::Dedent).count();
    let indents = k.iter().filter(|t| **t == Tok::Indent).count();
    assert_eq!((indents, dedents), (3, 3));
    // The three dedents come right before `e`.
    let e = k.iter().position(|t| *t == Tok::Ident("e".into())).unwrap();
    assert!(k[e - 3..e].iter().all(|t| *t == Tok::Dedent));
}

#[test]
fn dedents_at_eof_without_trailing_newline() {
    let k = kinds("a:\n  b:\n    c");
    assert_eq!(&k[k.len() - 4..], &[Tok::Newline, Tok::Dedent, Tok::Dedent, Tok::Eof]);
}

#[test]
fn blank_and_comment_lines_are_invisible() {
    let k = kinds("a\n\n   # note\n    \n# x\nb # tail\n");
    assert_eq!(k, vec![Tok::Ident("a".into()), Tok::Newline, Tok::Ident("b".into()), Tok::Newline, Tok::Eof]);
}

#[test]
fn brackets_span_lines() {
    let k = kinds("x = [1,\n  2,\n        3]\ny");
    assert!(!k.contains(&Tok::Indent));
    assert_eq!(k.iter().filter(|t| **t == Tok::Newline).count(), 2);
    let k = kinds("f(\n  a,\n  b\n)\n");
    assert_eq!(k.iter().filter(|t| **t == Tok::Newline).count(), 1);
}

#[test]
fn comment_inside_brackets() {
    let k = kinds("x = (1 + # one\n 2)\n");
    assert_eq!(k.iter().filter(|t| **t == Tok::Newline).count(), 1);
    assert!(lex("x = (1 + # one\n 2)\n").diagnostics.is_empty());
}

#[test]
fn numbers() {
    assert_eq!(
        kinds("1_000 0xFF 0b101 3.25 1e3 2.5e-2 0")[..7].to_vec(),
        vec![Tok::Int(1000), Tok::Int(255), Tok::Int(5), Tok::Float(3.25), Tok::Float(1000.0), Tok::Float(0.025), Tok::Int(0),]
    );
}

#[test]
fn range_is_not_a_float() {
    assert_eq!(kinds("0..10")[..3].to_vec(), vec![Tok::Int(0), Tok::DotDot, Tok::Int(10)]);
}

#[test]
fn int_out_of_range_has_position() {
    let e = errs("x = 99999999999999999999");
    assert_eq!(e, vec![(1, 5, 20, "integer literal is out of range".to_string())]);
    assert!(errs("x = 9223372036854775807").is_empty());
}

#[test]
fn bad_numbers() {
    assert_eq!(errs("12abc")[0].3, "invalid number literal `12abc`");
    assert_eq!(errs("0b102")[0].3, "invalid digit `2` in binary literal");
    assert_eq!(errs("0x")[0].3, "expected digits in hexadecimal literal");
    assert_eq!(errs("1e999")[0].3, "float literal is out of range");
}

#[test]
fn string_escapes() {
    let k = kinds(r#""a\n\t\\\"\'\r\0\u{41}\u{1F600}""#);
    assert_eq!(k[0], Tok::Str("a\n\t\\\"'\r\0A\u{1F600}".into()));
    assert_eq!(kinds("'it\\'s'")[0], Tok::Str("it's".into()));
}

#[test]
fn triple_quoted_strings() {
    let k = kinds("\"\"\"a \"b\" ''\r\n  c\"\"\"");
    assert_eq!(k[0], Tok::Str("a \"b\" ''\n  c".into()));
    assert_eq!(kinds("''''''")[0], Tok::Str(String::new()));
    assert_eq!(kinds("\"\"")[0], Tok::Str(String::new()));
    assert_eq!(kinds("\"\"\"never closed\n")[0], Tok::Error);
}

#[test]
fn string_errors() {
    let e = errs("x = \"abc\ny = 1");
    assert_eq!(e[0], (1, 5, 4, "unterminated string literal".to_string()));
    let e = errs(r#"x = "a\qb""#);
    assert_eq!(e[0], (1, 7, 2, "unknown escape sequence `\\q`".to_string()));
    assert!(errs(r#""\u{110000}""#)[0].3.contains("invalid unicode scalar"));
    assert!(errs(r#""\u41""#)[0].3.contains("expected `{`"));
}

#[test]
fn unicode_columns_count_chars() {
    // `ç` is two bytes but one column.
    let l = lex("var çok = $");
    let d = &l.diagnostics[0];
    assert_eq!((d.span.line, d.span.col), (1, 11));
    let ident = &l.tokens[1];
    assert_eq!(ident.tok, Tok::Ident("çok".into()));
    assert_eq!((ident.span.col, ident.span.len), (5, 3));
    assert_eq!(ident.span.hi - ident.span.lo, 4);
}

#[test]
fn turkish_identifiers() {
    assert_eq!(kinds("ığüşöç")[0], Tok::Ident("ığüşöç".into()));
}

#[test]
fn operators_longest_match() {
    let k = kinds("a //= b ** c // d := e -> f .. g != h <= i >= j");
    let ops: Vec<Tok> = k.into_iter().filter(|t| !matches!(t, Tok::Ident(_))).collect();
    assert_eq!(
        ops[..9].to_vec(),
        vec![Tok::SlashSlashEq, Tok::StarStar, Tok::SlashSlash, Tok::ColonEq, Tok::Arrow, Tok::DotDot, Tok::NotEq, Tok::Le, Tok::Ge]
    );
    let k = kinds("a <<= b >>= c << d >> e &= f |= g ^= h & i | j ^ k ~ l <= m >= n");
    let ops: Vec<Tok> = k.into_iter().filter(|t| !matches!(t, Tok::Ident(_))).collect();
    assert_eq!(
        ops[..13].to_vec(),
        vec![
            Tok::ShlEq,
            Tok::ShrEq,
            Tok::Shl,
            Tok::Shr,
            Tok::AmpEq,
            Tok::PipeEq,
            Tok::CaretEq,
            Tok::Amp,
            Tok::Pipe,
            Tok::Caret,
            Tok::Tilde,
            Tok::Le,
            Tok::Ge,
        ]
    );
}

#[test]
fn keywords_and_reserved() {
    assert_eq!(
        kinds("true false null and or not is in fn")[..9].to_vec(),
        vec![Tok::True, Tok::False, Tok::Null, Tok::And, Tok::Or, Tok::Not, Tok::Is, Tok::In, Tok::Fn]
    );
    let l = lex("class Foo:\n    pass\n");
    assert!(l.diagnostics.is_empty());
    assert_eq!(l.tokens[0].tok, Tok::Class);
    assert_eq!(kinds("self")[0], Tok::Ident("self".into()));
    assert_eq!(kinds("super")[0], Tok::Super);
    assert_eq!(kinds("await")[0], Tok::Await);
    for w in ["yield", "lambda"] {
        assert_eq!(errs(w).len(), 1, "{w}");
    }
}

#[test]
fn fstring_tokens() {
    let l = lex("x = f\"a{b}\"");
    assert!(l.diagnostics.is_empty(), "{:?}", l.diagnostics);
    assert_eq!(
        l.tokens.into_iter().map(|t| t.tok).collect::<Vec<_>>(),
        vec![
            Tok::Ident("x".into()),
            Tok::Assign,
            Tok::FStrStart,
            Tok::FStrText("a".into()),
            Tok::FStrExprStart,
            Tok::Ident("b".into()),
            Tok::FStrExprEnd,
            Tok::FStrEnd,
            Tok::Newline,
            Tok::Eof,
        ]
    );
    // A plain identifier `f` is fine.
    assert!(errs("f(1)").is_empty());
}

#[test]
fn tab_indentation_is_an_error_but_lexing_continues() {
    let l = lex("if x:\n\ta\nb\n");
    assert_eq!(l.diagnostics.len(), 1);
    assert_eq!(l.diagnostics[0].message, "tabs are not allowed for indentation");
    assert_eq!((l.diagnostics[0].span.line, l.diagnostics[0].span.col), (2, 1));
    assert!(l.tokens.iter().any(|t| t.tok == Tok::Indent));
    assert!(l.tokens.iter().any(|t| t.tok == Tok::Dedent));
}

#[test]
fn inconsistent_dedent() {
    let e = errs("a:\n    b\n  c\n");
    assert_eq!(e.len(), 1);
    assert_eq!((e[0].0, e[0].1), (3, 1));
    assert_eq!(e[0].3, "unindent does not match any outer indentation level");
}

#[test]
fn bracket_errors() {
    assert_eq!(errs("f(1, 2"), vec![(1, 2, 1, "unclosed `(`".to_string())]);
    assert_eq!(errs("a)")[0].3, "unmatched `)`");
    assert!(errs("(]")[0].3.starts_with("mismatched closing `]`"));
}

#[test]
fn unexpected_characters() {
    let e = errs("a = 1 $ 2\nb = `x`");
    assert_eq!(e[0], (1, 7, 1, "unexpected character `$`".to_string()));
    assert_eq!(e[1].0, 2);
}

#[test]
fn crlf_line_endings() {
    let k = kinds("a:\r\n    b\r\nc\r\n");
    assert_eq!(k.iter().filter(|t| **t == Tok::Newline).count(), 3);
    assert!(lex("a:\r\n    b\r\nc\r\n").diagnostics.is_empty());
}

#[test]
fn never_panics_on_garbage() {
    for src in ["", "\n\n", "\"", "'\\", "0x", "  ", "(((", ")))", "\u{0}\u{1}", "a\\\nb", "1.", ".5", "é\"\\u{", "if:\n\t\n  \n x"] {
        let l = lex(src);
        assert_eq!(l.tokens.last().map(|t| &t.tok), Some(&Tok::Eof), "{src:?}");
    }
}

#[test]
fn spans_are_byte_accurate() {
    let src = "var α = 'β'";
    let l = lex(src);
    for t in &l.tokens {
        if matches!(t.tok, Tok::Ident(_) | Tok::Str(_)) {
            assert!(src.is_char_boundary(t.span.lo as usize) && src.is_char_boundary(t.span.hi as usize));
        }
    }
    assert_eq!(&src[l.tokens[3].span.lo as usize..l.tokens[3].span.hi as usize], "'β'");
}

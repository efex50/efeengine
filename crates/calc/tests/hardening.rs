//! Regression tests: hostile source text is an error, not a panic or a stack overflow.

#![allow(clippy::disallowed_methods)] // a test may start a thread

use calc::*;

/// Runs on a small stack, so unbounded recursion shows.
fn on_small_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().stack_size(2 << 20).spawn(f).unwrap().join().unwrap();
}

fn too_deep(src: String) {
    on_small_stack(move || assert_eq!(parse(&src).map_err(|e| e.kind), Err(CalcErrorKind::TooDeep), "{}...", &src[..20]));
}

#[test]
fn long_chains_are_errors() {
    too_deep(format!("1{}", "+1".repeat(200_000)));
    too_deep(format!("1{}", "*1".repeat(200_000)));
    too_deep(format!("a{}", ".b".repeat(200_000)));
    too_deep(format!("{}1", "-".repeat(200_000)));
    too_deep(format!("{}1{}", "(".repeat(200_000), ")".repeat(200_000)));
    too_deep(format!("{}1{}", "f(".repeat(200_000), ")".repeat(200_000)));
}

/// Chains inside brackets add up, although no single one is long and the nesting is shallow.
#[test]
fn chains_nested_in_brackets_add_up() {
    let mut src = "1".to_string();
    for _ in 0..50 {
        src = format!("({src}{})", "+1".repeat(100));
    }
    too_deep(src);
    // the same through call arguments and field access
    let mut src = "x".to_string();
    for _ in 0..50 {
        src = format!("f({src}{}).a", "+1".repeat(100));
    }
    too_deep(src);
}

/// The tallest accepted trees can be walked, printed, compared and dropped.
#[test]
fn the_tallest_accepted_trees_are_usable() {
    on_small_stack(|| {
        let mut vars = Vars::new();
        vars.set("a", 1i128);
        for src in [format!("a{}", " + a".repeat(999)), format!("x{}", ".y".repeat(999))] {
            let e = parse(&src).unwrap();
            assert_eq!(e.to_string(), src);
            assert_eq!(e, e.clone());
            assert!(format!("{e:?}").len() > 1000);
            let _ = eval(&e, &vars);
            let _ = simplify(&e, &vars);
        }
        assert_eq!(parse(&format!("a{}", " + a".repeat(1000))).map_err(|e| e.kind), Err(CalcErrorKind::TooDeep));
    });
}

/// Call arguments are siblings, not nesting.
#[test]
fn a_wide_call_is_not_deep() {
    let e = parse(&format!("f({}1)", "1,".repeat(100_000))).unwrap();
    assert!(matches!(e.kind, ExprKind::Call(_, args) if args.len() == 100_001));
}

/// Errors in and around multi-byte characters: slicing stays on boundaries.
#[test]
fn multi_byte_text_renders() {
    for src in ["é@", "1é", "0xé", "1e+é", "\"ü\"", "a.ç + €", "12ß34", "𝛼 +"] {
        for end in (0..=src.len()).filter(|i| src.is_char_boundary(*i)) {
            if let Err(e) = parse(&src[..end]) {
                assert!(e.render(&src[..end]).starts_with("error: "));
            }
        }
        // a span that does not come from this text, or cuts a character
        let _ = CalcError::new(CalcErrorKind::Overflow, Span::new(1, 2)).render(src);
        let _ = CalcError::new(CalcErrorKind::Overflow, Span::new(usize::MAX, 0)).render(src);
    }
}

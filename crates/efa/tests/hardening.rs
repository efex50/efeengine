//! Regression tests: hostile source text gives diagnostics, not a stack overflow or unbounded memory.

/// Runs on a small stack, so unbounded recursion shows.
fn errors(src: String) -> String {
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || efa::asm::assemble(&src, "t.efa").expect_err("must not assemble").to_string())
        .unwrap()
        .join()
        .unwrap()
}

#[test]
fn a_long_forward_const_chain_is_a_diagnostic() {
    let mut src: String = (0..100_000).map(|i| format!("const C{i} = C{}\n", i + 1)).collect();
    src.push_str("const C100000 = 1\n");
    let e = errors(src);
    assert!(e.contains("chain"), "{}", &e[..e.len().min(400)]);
}

#[test]
fn a_long_chain_through_struct_and_data_sizes_is_a_diagnostic() {
    let mut src: String = (0..50_000).map(|i| format!("struct S{i} {{\n    a: u8[S{}.size]\n}}\n", i + 1)).collect();
    src.push_str("struct S50000 {\n    a: u8\n}\n");
    let e = errors(src);
    assert!(e.contains("chain"), "{}", &e[..e.len().min(600)]);
    let mut src: String = (0..50_000).map(|i| format!("d{i} resb d{}.len\n", i + 1)).collect();
    src.push_str("d50000 resb 1\n");
    let e = errors(src);
    assert!(e.contains("chain"), "{}", &e[..e.len().min(600)]);
}

#[test]
fn many_errors_are_capped() {
    let one_line = format!("fn f() {{\n{}\n}}\n", "$ ".repeat(500_000));
    assert!(errors(one_line).len() < 2_000_000);

    let src = format!("fn f() {{\n{}}}\n", "    ???\n".repeat(50_000));
    assert!(errors(src).len() < 1_000_000);
}

#[test]
fn an_error_far_along_a_huge_line_shows_the_text_around_it() {
    let e = errors(format!("fn f() {{\n    {}zzz $\n}}\n", " ".repeat(500_000)));
    assert!(e.contains("zzz $") && e.len() < 2_000, "{} bytes", e.len());
}

/// Comparing every unknown name with every declared one would take hours here.
#[test]
fn many_unknown_names_against_many_known_ones_finish() {
    let funcs: String = (0..20_000).map(|i| format!("fn known_{i}() {{\n    ret\n}}\n")).collect();
    let calls: String = (0..20_000).map(|i| format!("    call knovn_{i}()\n")).collect();
    let e = errors(format!("{funcs}export fn main() {{\n{calls}    ret\n}}\n"));
    assert!(e.contains("did you mean `known_0`?"), "{}", &e[..e.len().min(600)]);
}

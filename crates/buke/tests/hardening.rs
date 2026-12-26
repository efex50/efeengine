//! Regression tests: hostile source text gives diagnostics, not a stack overflow or unbounded memory.

#![allow(clippy::disallowed_methods)] // a test may start a thread

use efevm::ApiIndex;

fn compile(src: &str) -> Result<(), String> {
    buke::compile(src, "t.buke", &ApiIndex::default()).map(|_| ()).map_err(|e| e.to_string())
}

fn check(src: &str) -> Result<(), String> {
    buke::check_source(src, &ApiIndex::default()).map(|_| ()).map_err(|e| e.to_string())
}

/// Runs on a small stack, so unbounded recursion shows.
fn on_small_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().stack_size(2 << 20).spawn(f).unwrap().join().unwrap();
}

fn rejected(src: String, what: &'static str) {
    on_small_stack(move || {
        let e = check(&src).expect_err("must not compile");
        assert!(e.contains(what), "{}", &e[..e.len().min(400)]);
    });
}

#[test]
fn long_operator_and_postfix_chains_are_diagnostics() {
    rejected(format!("var a = 1{}\n", " + 1".repeat(200_000)), "nested too deeply");
    rejected(format!("var a = 1{}\n", " and 1".repeat(200_000)), "nested too deeply");
    rejected(format!("var a = 1\nvar b = a{}\n", ".x".repeat(200_000)), "nested too deeply");
    rejected(format!("var a = 1\na{}\n", "()".repeat(200_000)), "nested too deeply");
    rejected(format!("var a = 1\na{}\n", "[0]".repeat(200_000)), "nested too deeply");
    rejected(format!("var a = 2{}\n", " ** 2".repeat(200_000)), "nested too deeply");
    rejected(format!("var a: {}int{}\n", "List[".repeat(200_000), "]".repeat(200_000)), "nested too deeply");
    rejected(format!("var a: {}int{}\n", "Dict[int, ".repeat(200_000), "]".repeat(200_000)), "nested too deeply");
}

#[test]
fn deep_prefix_operators_and_brackets_are_diagnostics() {
    for (open, close) in [("not ", ""), ("- ", ""), ("(", ")"), ("[", "]"), ("{1: ", "}"), ("f(", ")")] {
        let src = format!("var a = {}1{}\n", open.repeat(200_000), close.repeat(200_000));
        rejected(src, "nested too deeply");
    }
}

/// The language server analyses what `compile` would reject; a long `elif` chain is a list,
/// not a nesting.
#[test]
fn analysis_of_a_long_elif_chain_does_not_recurse() {
    on_small_stack(|| {
        let src = format!("var x = 0\nif x == 1:\n    pass\n{}", "elif x == 2:\n    pass\n".repeat(200_000));
        buke::analyze_module(&src, &ApiIndex::default(), Some("m"));
    });
}

/// The tallest trees the parser accepts must get through every later stage, code generation too.
#[test]
fn the_tallest_accepted_expressions_compile() {
    on_small_stack(|| {
        for tail in [" + a", " * a", " and a", " == a or a"] {
            let src = format!("var a := 1\nvar b = a{}\nprint(b)\n", tail.repeat(if tail.len() > 5 { 90 } else { 190 }));
            compile(&src).unwrap_or_else(|e| panic!("{tail}: {e}"));
        }
        compile(&format!("var a := 1\nvar b = a{}\nprint(b)\n", " ** a".repeat(60))).unwrap();
        let nested: String = (0..90).map(|i| format!("{}if x > 0:\n", "    ".repeat(i))).collect();
        let src = format!("var x := 1\n{nested}{}x = x{}\n", "    ".repeat(90), " + x".repeat(190));
        compile(&src).unwrap();
    });
}

/// Large programs end in a result, whatever it is.
#[test]
fn huge_programs_do_not_panic() {
    on_small_stack(|| {
        let vars: String = (0..6000).map(|i| format!("    var v{i} = {i}\n")).collect();
        let _ = compile(&format!("func f():\n{vars}"));
        let _ = compile(&format!("var a = [{}]\n", "1,".repeat(70_000)));
        let _ = compile(&format!("var a = {{{}}}\n", (0..70_000).map(|i| format!("{i}: {i},")).collect::<String>()));
        let _ = compile(&format!("func f(x):\n    pass\nf({})\n", "1,".repeat(70_000)));
        let params: String = (0..5000).map(|i| format!("p{i},")).collect();
        let _ = compile(&format!("func f({params}):\n    pass\n"));
        let _ = compile(&format!("var x = 0\nif x == 1:\n    pass\n{}", "elif x == 2:\n    pass\n".repeat(20_000)));
        let _ = compile(&"print(1)\n".repeat(30_000));
        let funcs: String = (0..3000).map(|i| format!("func f{i}():\n    pass\n")).collect();
        let _ = compile(&funcs);
    });
}

#[test]
fn doubling_string_constants_are_a_diagnostic() {
    let mut src = String::from("const s0 = \"xxxxxxxxxxxxxxxx\"\n");
    for i in 1..60 {
        src.push_str(&format!("const s{i} = s{p} + s{p}\n", p = i - 1));
    }
    rejected(src, "string constants");
}

#[test]
fn many_errors_are_capped() {
    let src = format!("var a = {}\n", "$ ".repeat(100_000));
    let e = check(&src).unwrap_err();
    assert!(e.len() < 100_000_000, "{} bytes of diagnostics", e.len());
}

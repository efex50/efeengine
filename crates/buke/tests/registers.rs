//! Register limits: the largest function that compiles computes the right values, the next
//! one is a diagnostic. Two values must never share a register because a number saturated.
//!
//! The sizes are the exact limits of the current code generator; a change to how it allocates
//! registers moves them.

mod common;
use common::{out, run};

const TOO_LARGE: &str = "too large (too many registers)";
const OVER_LIMIT: &str = "registers, the limit is 4096";

fn list(n: usize, item: impl Fn(usize) -> String) -> String {
    (0..n).map(item).collect::<Vec<_>>().join(",")
}

/// `n` locals with distinct values (`=`: boxed, `:=`: raw), each compared afterwards.
fn locals(n: usize, assign: &str) -> String {
    let decls: String = (0..n).map(|i| format!("    var v{i} {assign} {}\n", i + 7)).collect();
    let checks: String = (0..n).map(|i| format!("    if v{i} != {}:\n        bad = bad + 1\n", i + 7)).collect();
    format!("func f():\n    var bad := 0\n{decls}{checks}    print(bad)\nf()\n")
}

/// A function of `n` parameters called with `n` distinct arguments, each compared inside.
fn params(n: usize) -> String {
    let checks: String = (0..n).map(|i| format!("    if p{i} != {i}:\n        bad = bad + 1\n")).collect();
    format!("func f({}):\n    var bad := 0\n{checks}    print(bad)\nf({})\n", list(n, |i| format!("p{i}")), list(n, |i| i.to_string()))
}

fn print_args(n: usize) -> String {
    format!("print({})\n", list(n, |i| i.to_string()))
}

fn rejected(src: &str, what: &str) {
    let e = run(src).err().expect("must not compile");
    assert!(e.contains(what), "{}", e.lines().next().unwrap_or_default());
}

#[test]
fn boxed_locals_up_to_the_limit() {
    assert_eq!(out(&locals(3896, "=")), "0\n");
    rejected(&locals(3897, "="), TOO_LARGE);
}

#[test]
fn raw_locals_up_to_the_limit() {
    assert_eq!(out(&locals(3883, ":=")), "0\n");
    rejected(&locals(3884, ":="), TOO_LARGE);
}

#[test]
fn call_arguments_up_to_the_limit() {
    let expected: Vec<String> = (0..681).map(|i| i.to_string()).collect();
    assert_eq!(out(&print_args(681)), format!("{}\n", expected.join(" ")));
    rejected(&print_args(682), OVER_LIMIT);
}

#[test]
fn parameters_up_to_the_limit() {
    assert_eq!(out(&params(2047)), "0\n");
    rejected(&params(2048), OVER_LIMIT);
}

/// Each pool fits on its own, the sum with the call window does not.
#[test]
fn locals_and_a_wide_call_together() {
    let decls: String = (0..1500).map(|i| format!("    var a{i} = {i}\n    var r{i} := {i}\n")).collect();
    let src = |args: usize| format!("func f():\n{decls}    print({})\nf()\n", list(args, |i| format!("a{i}")));
    rejected(&src(600), OVER_LIMIT);
    assert!(run(&src(10)).is_ok());
}

/// Wider than a `u16` register number, or than the bases of the measuring run.
#[test]
fn very_wide_calls_are_diagnostics() {
    for n in [25_536, 30_000, 70_000] {
        rejected(&print_args(n), TOO_LARGE);
        rejected(&params(n), TOO_LARGE);
    }
}

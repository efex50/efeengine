//! Interpreter against ahead-of-time code in every `cargo test`: the differential programs and
//! the fuzz cases, with the objects `efevm-aot` emits (loaded by `efevm-aot-harness`).
//! `EFEVM_TEST_BACKEND=aot` additionally runs the whole suite, here and in `efevm`, on them.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod common;
use common::*;
use efevm::Exit;
use efevm_aot_harness::{Tamper, aot_module, tampered_aot_module};
use efevm_jit::{AotMismatch, JitOptions, load_aot};

fn cfg() -> Cfg {
    Cfg { aot: true, ..Cfg::default() }
}

#[test]
fn program_matches_interpreter_with_traps_budgets_yields_and_host_calls() {
    let m = prog::module();
    let reg = prog::registry();
    let mut p = Pair::new(&m, &reg, &cfg());
    let before = efevm_jit::native_runs();
    let mut traps = std::collections::HashSet::new();
    for n in [0u64, 1, 4, 7, 13] {
        for sel in 0..4u64 {
            for budgets in budget_sets() {
                if let Exit::Trap(t) = p.run("main", &[n, sel], &budgets).exit {
                    traps.insert(format!("{t:?}"));
                }
            }
        }
    }
    assert!(efevm_jit::native_runs() > before, "the AOT code ran");
    assert!(!traps.is_empty(), "the arguments reach traps");
}

#[test]
fn suspended_fibers_move_between_aot_and_interpreter() {
    let m = prog::module();
    let reg = prog::registry();
    let cfg = cfg();
    let code = native_code(&m, &cfg.jit, true).unwrap();
    assert_eq!(code.code_bytes(), 0, "linked code, nothing compiled into memory");
    for b in [vec![1], vec![7], vec![1, 100, 2], vec![u64::MAX]] {
        for pattern in [vec![true], vec![true, false], vec![false, true, true]] {
            cross(&code, &m, &reg, "main", &[7, 1], &b, &pattern, &cfg);
        }
    }
}

#[test]
fn fuzz_cases_match() {
    for seed in 1..=120 {
        fuzz_case_on(seed, true).unwrap_or_else(|e| panic!("{e}"));
    }
}

#[test]
fn a_mismatched_artifact_is_refused() {
    let m = prog::module();
    let opts = JitOptions::default();
    let good = aot_module("m", &m).unwrap();
    assert!(load_aot(&m, good, &opts).is_ok());

    let other = common::randmod::gen_case(5).module;
    assert_eq!(load_aot(&other, good, &opts).unwrap_err(), AotMismatch::Bytes);
    for (what, expected) in [
        (Tamper::Abi, AotMismatch::Abi { found: efevm_jit::HELPER_ABI + 1 }),
        (Tamper::HelperTable, AotMismatch::HelperTable),
        (Tamper::CpuFeature, AotMismatch::CpuFeature("no-such-feature")),
        (Tamper::Functions, AotMismatch::Functions),
    ] {
        assert_eq!(load_aot(&m, tampered_aot_module("m", &m, what), &opts).unwrap_err(), expected, "{what:?}");
    }
}

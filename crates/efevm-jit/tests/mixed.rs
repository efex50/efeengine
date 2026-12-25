//! Modules where some functions are compiled and others are interpreted
//! (`JitOptions::max_registers`), against the interpreter.
mod common;
use common::*;
use efevm::*;
use efevm_jit::{JitError, JitOptions, compile, native_runs};

/// Compiles only functions with at most `max_registers` registers. Always the JIT: an AOT
/// build refuses such modules.
fn mixed(max_registers: u32) -> Cfg {
    Cfg { aot: false, jit: JitOptions { verify: true, max_registers, ..JitOptions::default() }, ..Cfg::default() }
}

/// Function indices left to the interpreter.
fn interpreted(m: &Module, cfg: &Cfg) -> Vec<u32> {
    compile(m, &cfg.jit).unwrap().interpreted().iter().map(|e| e.func().unwrap()).collect()
}

/// `outer(n)` calls `inner(n)`, which counts `n` down, yielding each time, then traps if it was
/// given 7 and calls itself for `n & 3` levels. The larger of the two is `big` registers.
fn two(outer_regs: u16, inner_regs: u16, indirect: bool) -> Module {
    let mut mb = ModuleBuilder::new();
    let t = mb.add_type(ty64(1, 1));
    let outer = mb.declare_func(ty64(1, 1));
    let inner = mb.declare_func(ty64(1, 1));
    mb.table(vec![Some(inner)]);

    let mut f = FunctionBuilder::new(outer_regs);
    f.const_i64(1, 0x55);
    f.mov(2, 0);
    if indirect {
        f.const_i32(3, 0);
        f.call_indirect(t, 3, 2);
    } else {
        f.call(inner, 2);
    }
    f.op3(Op::I64Add, 2, 2, 1);
    f.ret(2);
    mb.define(outer, f);

    let mut f = FunctionBuilder::new(inner_regs);
    let (top, end, fine) = (f.new_label(), f.new_label(), f.new_label());
    f.const_i64(1, 1);
    f.mov(2, 0);
    f.bind(top);
    f.br_ifz(2, end);
    f.yield_();
    f.op3(Op::I64Sub, 2, 2, 1);
    f.op3(Op::I64Add, 3, 3, 0);
    f.jmp(top);
    f.bind(end);
    f.const_i64(4, 7);
    f.op3(Op::I64Ne, 4, 0, 4);
    f.br_if(4, fine);
    f.unreachable();
    f.bind(fine);
    f.ret(3);
    mb.define(inner, f);
    mb.export_func("main", outer);
    mb.finish().unwrap()
}

/// Both directions across the border, direct and indirect: results, yields, a trap with its
/// backtrace, and the budget running out on every block.
#[test]
fn calls_across_the_border_match() {
    for (outer, inner, left) in [(8, 40, 1u32), (40, 8, 0)] {
        for indirect in [false, true] {
            let m = two(outer, inner, indirect);
            let cfg = mixed(16);
            assert_eq!(interpreted(&m, &cfg), [left]);
            let mut p = Pair::new(&m, &HostRegistry::new(), &cfg);
            for n in [0u64, 1, 5, 7, 12] {
                for b in budget_sets() {
                    let s = p.run("main", &[n], &b);
                    if n == 7 {
                        assert_eq!(s.exit, Exit::Trap(Trap::Unreachable));
                        assert_eq!(s.backtrace.as_ref().unwrap().len(), 2);
                        assert_eq!(s.trap_loc.unwrap().0, 1);
                    }
                }
            }
        }
    }
}

/// A fiber suspended by the interpreter resumes in mixed or compiled code, and back.
#[test]
fn suspended_fibers_move_between_the_backends() {
    let reg = prog::registry();
    let m = prog::module();
    for limit in [3u32, 8, 11] {
        let cfg = mixed(limit);
        assert!(!interpreted(&m, &cfg).is_empty());
        for max_registers in [limit, 4096] {
            // The same fiber under the interpreter and under mixed or fully compiled code.
            let code = native_code(&m, &mixed(max_registers).jit, false).unwrap();
            for n in [1u64, 4, 9] {
                for b in [vec![1u64], vec![3, 7], vec![u64::MAX]] {
                    for pattern in [&[true, false][..], &[false, true, true][..]] {
                        cross(&code, &m, &reg, "main", &[n, 2], &b, pattern, &cfg);
                    }
                }
            }
        }
    }
}

/// The test program (host calls, host yields, traps, indirect calls, recursion) with its
/// functions split every way: `helper` has 3 registers, `main` 8, `rec` 12.
#[test]
fn program_with_every_split_matches() {
    let reg = prog::registry();
    let m = prog::module();
    for limit in [3u32, 8] {
        let cfg = mixed(limit);
        assert!(!interpreted(&m, &cfg).is_empty());
        let mut p = Pair::new(&m, &reg, &cfg);
        for n in [0u64, 1, 2, 3, 6, 13, 14, 25] {
            for sel in [0u64, 1, 2, 3, 4, 5, 6, 7] {
                for b in budget_sets() {
                    p.run("main", &[n, sel], &b);
                }
            }
        }
    }
}

/// The depth and register limits count the activations of both sides.
#[test]
fn limits_count_both_sides() {
    // even(n) calls odd(n - 1) and back, with 6 and 20 registers.
    let mut mb = ModuleBuilder::new();
    let ids = [mb.declare_func(ty64(1, 1)), mb.declare_func(ty64(1, 1))];
    for (k, nregs) in [6u16, 20].into_iter().enumerate() {
        let mut f = FunctionBuilder::new(nregs);
        let base = f.new_label();
        f.br_ifz(0, base);
        f.const_i64(1, 1);
        f.op3(Op::I64Sub, 2, 0, 1);
        f.call(ids[1 - k], 2);
        f.op3(Op::I64Add, 2, 2, 1);
        f.ret(2);
        f.bind(base);
        f.yield_();
        f.const_i64(2, 0);
        f.ret(2);
        mb.define(ids[k], f);
    }
    mb.export_func("even", ids[0]);
    mb.export_func("odd", ids[1]);
    let m = mb.finish().unwrap();
    let limits = [(1u32, 1000u32), (2, 1000), (5, 1000), (100, 26), (100, 27), (100, 71), (100, 1000)];
    for limit in [6u32, 4096] {
        for (depth, regs) in limits {
            let mut cfg = mixed(limit);
            cfg.limits = Limits { max_call_depth: depth, max_registers: regs, ..Limits::default() };
            for entry in ["even", "odd"] {
                for n in [0u64, 1, 2, 3, 4, 5, 9, 60] {
                    for b in [vec![u64::MAX], vec![3], vec![1, 2, 50]] {
                        // A limit too small for the entry function refuses the spawn itself.
                        if entry == "odd" && regs < 20 {
                            continue;
                        }
                        diff_cfg(&m, &HostRegistry::new(), entry, &[n], &b, &cfg);
                    }
                }
            }
        }
    }
}

/// Random modules with a random split, on the JIT and switching backends at random resumes.
#[test]
fn fuzz_mixed() {
    let before = native_runs();
    let mut split = 0;
    for seed in 0..150 {
        if let Some(r) = common::fuzz_case_mixed(seed) {
            r.unwrap();
            split += 1;
        }
    }
    assert!(split > 100, "only {split} modules had functions of different sizes");
    assert!(native_runs() > before);
}

/// Nothing to gain when no function can be compiled: the error is reported as before.
#[test]
fn a_module_with_no_compilable_function_is_refused() {
    let m = two(8, 8, false);
    assert!(matches!(compile(&m, &mixed(4).jit), Err(JitError::TooManyRegisters { func: 0, nregs: 8 })));
}

//! `Caller::charge` and `Instance::fiber_frames` under the JIT, against the interpreter.
mod common;
use common::*;
use efevm::*;

fn charge_module() -> Module {
    let mut mb = ModuleBuilder::new();
    let w = mb.import("env", "work", ty64(0, 0));
    let mut f = FunctionBuilder::new(1);
    let next = f.new_label();
    f.call(w, 0);
    f.const_i64(0, 0);
    f.br_if(0, next);
    f.nop();
    f.bind(next);
    f.ret(0);
    let id = mb.add_func(ty64(0, 0), f);
    mb.export_func("main", id);
    mb.finish().expect("module verifies")
}

fn charge_reg(n: u64) -> HostRegistry<Hs> {
    let mut reg = HostRegistry::<Hs>::new();
    reg_host(&mut reg, "work", ty64(0, 0), move |c, _a, _r| {
        c.charge(n);
        Ok(HostOk::Continue)
    });
    reg
}

#[test]
fn charge_matches_interpreter() {
    let m = charge_module();
    let cfg = Cfg::default();
    let before = efevm_jit::native_runs();
    let base = {
        let mut p = Pair::new(&m, &charge_reg(0), &cfg);
        let f = p.b.spawn("main", &[]).unwrap();
        p.b.resume_units(f, &mut p.hb, 1_000_000).1
    };
    for n in [0u64, 1, 500, 5000] {
        for budgets in [&[1_000_000u64][..], &[100], &[1, 7, 64]] {
            let mut p = Pair::new(&m, &charge_reg(n), &cfg);
            p.run("main", &[], budgets);
        }
    }
    let mut p = Pair::new(&m, &charge_reg(500), &cfg);
    let f = p.b.spawn("main", &[]).unwrap();
    assert_eq!(p.b.resume_units(f, &mut p.hb, 1_000_000), (Exit::Done, base + 500));
    let mut p = Pair::new(&m, &charge_reg(5000), &cfg);
    let f = p.b.spawn("main", &[]).unwrap();
    assert_eq!(p.b.resume_units(f, &mut p.hb, 100), (Exit::OutOfBudget, 100));
    assert!(efevm_jit::native_runs() > before);
}

/// a (func 3) -> b (func 2) -> c (func 1) -> host `y` (import 0, yields).
fn three_deep() -> Module {
    let mut mb = ModuleBuilder::new();
    let y = mb.import("env", "y", ty64(0, 0));
    let mut c = FunctionBuilder::new(2);
    c.const_i64(0, 77);
    c.call(y, 1);
    c.ret(0);
    let c = mb.add_func(ty64(0, 1), c);
    let mut b = FunctionBuilder::new(3);
    b.const_i64(0, 5);
    b.const_i64(1, 6);
    b.call(c, 2);
    b.ret(2);
    let b = mb.add_func(ty64(0, 1), b);
    let mut a = FunctionBuilder::new(4);
    a.const_i64(0, 1);
    a.const_i64(1, 9);
    a.call(b, 3);
    a.ret(3);
    let a = mb.add_func(ty64(0, 1), a);
    mb.export_func("main", a);
    mb.finish().expect("module verifies")
}

#[test]
fn fiber_frames_after_host_yield_same_under_jit() {
    let m = three_deep();
    let mut reg = HostRegistry::<Hs>::new();
    reg_host(&mut reg, "y", ty64(0, 0), |_c, _a, _r| Ok(HostOk::Yield));
    let cfg = Cfg::default();
    let mut a = interp_inst(&m, &reg, cfg.limits);
    let mut b = jit_inst(&m, &reg, &cfg);
    let (mut ha, mut hb) = (Hs::default(), Hs::default());
    let before = efevm_jit::native_runs();
    let fa = a.spawn("main", &[]).unwrap();
    let fb = b.spawn("main", &[]).unwrap();
    assert_eq!(a.resume(fa, &mut ha, 1000), Exit::Yield);
    assert_eq!(b.resume(fb, &mut hb, 1000), Exit::Yield);
    assert!(efevm_jit::native_runs() > before);
    let conv = |v: Vec<FrameView<'_>>| -> Vec<(u32, u32, Vec<u64>)> {
        v.iter().map(|x| (x.func, x.pc, x.regs.to_vec())).collect()
    };
    let want = vec![(3, 3, vec![1, 9, 0, 0]), (2, 3, vec![5, 6, 0]), (1, 2, vec![77, 0])];
    assert_eq!(conv(a.fiber_frames(fa).unwrap()), want);
    assert_eq!(conv(b.fiber_frames(fb).unwrap()), want);
}

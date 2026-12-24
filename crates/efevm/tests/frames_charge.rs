//! `Instance::fiber_frames` and `Caller::charge`.
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;
mod common;
use common::reg_host;
use efevm::ValType::I64;
use efevm::*;

fn ty(np: usize, nr: usize) -> FuncType {
    FuncType::new(vec![I64; np], vec![I64; nr])
}

/// a (func 3) -> b (func 2) -> c (func 1) -> host `y` (import 0, yields).
fn three_deep() -> Module {
    let mut mb = ModuleBuilder::new();
    let y = mb.import("env", "y", ty(0, 0));
    let mut c = FunctionBuilder::new(2);
    c.const_i64(0, 77);
    c.call(y, 1);
    c.ret(0);
    let c = mb.add_func(ty(0, 1), c);
    let mut b = FunctionBuilder::new(3);
    b.const_i64(0, 5);
    b.const_i64(1, 6);
    b.call(c, 2);
    b.ret(2);
    let b = mb.add_func(ty(0, 1), b);
    let mut a = FunctionBuilder::new(4);
    a.const_i64(0, 1);
    a.const_i64(1, 9);
    a.call(b, 3);
    a.ret(3);
    let a = mb.add_func(ty(0, 1), a);
    mb.export_func("main", a);
    mb.finish().expect("module verifies")
}

#[test]
fn fiber_frames_after_host_yield() {
    let m = three_deep();
    let mut reg = HostRegistry::<()>::new();
    reg_host(&mut reg, "env", "y", ty(0, 0), |_c, _a, _r| Ok(HostOk::Yield));
    let mut inst = common::new_instance(&m, &reg.imports(), Limits::default()).unwrap();
    let f = inst.spawn("main", &[]).unwrap();
    assert_eq!(inst.resume(f, &mut (), 1000), Exit::Yield);
    let fr = inst.fiber_frames(f).unwrap();
    let got: Vec<(u32, u32, Vec<u64>)> = fr.iter().map(|v| (v.func, v.pc, v.regs.to_vec())).collect();
    assert_eq!(got, vec![(3, 3, vec![1, 9, 0, 0]), (2, 3, vec![5, 6, 0]), (1, 2, vec![77, 0])]);
    // innermost agrees with the single-frame accessors
    assert_eq!(inst.fiber_location(f), Some((1, 2)));
    assert_eq!(inst.fiber_registers(f), Some(&[77u64, 0][..]));
    // finished fibers have no frames
    assert_eq!(inst.resume(f, &mut (), 1000), Exit::Done);
    assert!(inst.fiber_frames(f).is_none());
    inst.remove_fiber(f);
    assert!(inst.fiber_frames(f).is_none());
}

#[derive(Default)]
struct St {
    n: u64,
}

/// main: call work; fall into a second block that returns.
fn charge_module() -> Module {
    let mut mb = ModuleBuilder::new();
    let w = mb.import("env", "work", ty(0, 0));
    let mut f = FunctionBuilder::new(1);
    let next = f.new_label();
    f.call(w, 0);
    f.const_i64(0, 0);
    f.br_if(0, next);
    f.nop();
    f.bind(next);
    f.ret(0);
    let id = mb.add_func(ty(0, 0), f);
    mb.export_func("main", id);
    mb.finish().expect("module verifies")
}

fn charge_instance(m: &Module) -> Instance<St> {
    let mut reg = HostRegistry::<St>::new();
    reg_host(&mut reg, "env", "work", ty(0, 0), |c, _a, _r| {
        let n = c.host().n;
        c.charge(n);
        Ok(HostOk::Continue)
    });
    common::new_instance(m, &reg.imports(), Limits::default()).unwrap()
}

#[test]
fn charge_adds_units() {
    let m = charge_module();
    let mut inst = charge_instance(&m);
    let mut st = St { n: 0 };
    let f = inst.spawn("main", &[]).unwrap();
    let (e, base) = inst.resume_units(f, &mut st, 1_000_000);
    assert_eq!(e, Exit::Done);
    inst.remove_fiber(f);
    st.n = 500;
    let f = inst.spawn("main", &[]).unwrap();
    assert_eq!(inst.resume_units(f, &mut st, 1_000_000), (Exit::Done, base + 500));
}

#[test]
fn charge_exhausts_budget_early() {
    let m = charge_module();
    let mut inst = charge_instance(&m);
    let mut st = St { n: 0 };
    let f = inst.spawn("main", &[]).unwrap();
    assert_eq!(inst.resume(f, &mut st, 100), Exit::Done);
    inst.remove_fiber(f);
    st.n = 5000;
    let f = inst.spawn("main", &[]).unwrap();
    // The charge leaves the counter negative; the run stops at the next block leader.
    assert_eq!(inst.resume_units(f, &mut st, 100), (Exit::OutOfBudget, 100));
    // The overrun is owed as debt: it takes about 5000 units more to finish.
    let (e, units) = inst.resume_units(f, &mut st, 10_000);
    assert_eq!(e, Exit::Done);
    assert!(units >= 4900, "units {units}");
}

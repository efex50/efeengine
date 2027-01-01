//! Metered single stepping (`Instance::step_units`): host charges, bulk memory charges,
//! lifecycle/debt semantics, differential parity with `resume_units`, and resuming a fiber
//! suspended by the JIT backend.
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;
mod common;
use common::reg_host;
use efevm::ValType::{I32, I64};
use efevm::*;

fn ty(p: &[ValType], r: &[ValType]) -> FuncType {
    FuncType::new(p.iter().copied(), r.iter().copied())
}

fn single(p: &[ValType], r: &[ValType], nregs: u16, max_pages: u32, body: impl FnOnce(&mut FunctionBuilder)) -> Module {
    let mut mb = ModuleBuilder::new();
    let mut f = FunctionBuilder::new(nregs);
    body(&mut f);
    let id = mb.add_func(ty(p, r), f);
    mb.export_func("main", id);
    mb.memory(1, Some(max_pages));
    mb.finish().expect("module verifies")
}

fn plain(m: &Module) -> Instance<()> {
    common::new_instance(m, &Imports::<()>::new(), Limits::default()).unwrap()
}

fn step_all<H>(inst: &mut Instance<H>, fiber: FiberId, host: &mut H) -> (Exit, u64) {
    let mut total = 0u64;
    for _ in 0..200_000 {
        let (exit, units) = inst.step_units(fiber, host);
        total = total.saturating_add(units);
        match exit {
            Exit::OutOfBudget | Exit::Yield => {}
            other => return (other, total),
        }
    }
    panic!("step_all did not terminate");
}

#[derive(Default)]
struct HostState {
    charges: Vec<u64>,
    log: Vec<u64>,
    yield_now: bool,
    trap_msg: Option<&'static str>,
}

fn charge_registry() -> HostRegistry<HostState> {
    let mut reg = HostRegistry::<HostState>::new();
    reg_host(&mut reg, "env", "work", ty(&[I64], &[I64]), |c, a, r| {
        let st = c.host();
        st.log.push(a[0]);
        let charges = std::mem::take(&mut st.charges);
        let yield_now = st.yield_now;
        let trap_msg = st.trap_msg;
        for u in &charges {
            c.charge(*u);
        }
        c.host().charges = charges;
        if let Some(msg) = trap_msg {
            return Err(Trap::Host(msg.into()));
        }
        r[0] = a[0].wrapping_add(10);
        if yield_now { Ok(HostOk::Yield) } else { Ok(HostOk::Continue) }
    });
    reg
}

#[test]
fn step_units_host_charge() {
    let mut mb = ModuleBuilder::new();
    let work = mb.import("env", "work", ty(&[I64], &[I64]));
    let mut f = FunctionBuilder::new(3);
    f.const_i64(0, 7); // 0
    f.call(work, 0); // 1: direct host call
    f.const_i32(1, 0); // 2: table index
    f.call_indirect(0, 1, 0); // 3: indirect host call (import 0 uses type 0)
    f.ret(0); // 4
    let main = mb.add_func(ty(&[], &[I64]), f);
    mb.table(vec![Some(work)]);
    mb.export_func("main", main);
    let m = mb.finish().expect("module verifies");
    let reg = charge_registry();

    // Zero charge: 1 base unit.
    let mut inst = common::new_instance(&m, &reg.imports(), Limits::default()).unwrap();
    let mut st = HostState::default();
    let fib = inst.spawn("main", &[]).unwrap();
    assert_eq!(inst.step_units(fib, &mut st), (Exit::OutOfBudget, 1));
    assert_eq!(inst.step_units(fib, &mut st), (Exit::OutOfBudget, 1));
    assert_eq!(inst.fiber_registers(fib).unwrap()[0], 17);
    // Indirect host call with multiple charges: 1 + 12 + 30 = 43.
    assert_eq!(inst.step_units(fib, &mut st), (Exit::OutOfBudget, 1));
    st.charges = vec![12, 30];
    assert_eq!(inst.step_units(fib, &mut st), (Exit::OutOfBudget, 43));
    assert_eq!(inst.fiber_registers(fib).unwrap()[0], 27);
    assert_eq!(inst.step_units(fib, &mut st), (Exit::Done, 1));
    assert_eq!(inst.results(fib), Some(&[27u64][..]));
    assert_eq!(inst.step_units(fib, &mut st), (Exit::Done, 0));

    // Host call charging and yielding: results are written, 1 + 77 = 78.
    let mut inst = common::new_instance(&m, &reg.imports(), Limits::default()).unwrap();
    let mut st = HostState { charges: vec![77], yield_now: true, ..HostState::default() };
    let fib = inst.spawn("main", &[]).unwrap();
    assert_eq!(inst.step_units(fib, &mut st), (Exit::OutOfBudget, 1));
    assert_eq!(inst.step_units(fib, &mut st), (Exit::Yield, 78));
    assert_eq!(inst.status(fib), Some(FiberStatus::Suspended));
    assert_eq!(inst.fiber_location(fib), Some((main, 2)));
    assert_eq!(inst.fiber_registers(fib).unwrap()[0], 17);
    st.yield_now = false;
    st.charges = vec![500];
    assert_eq!(inst.step_units(fib, &mut st), (Exit::OutOfBudget, 1));
    assert_eq!(inst.step_units(fib, &mut st), (Exit::OutOfBudget, 501));
    assert_eq!(inst.step_units(fib, &mut st), (Exit::Done, 1));

    // Host call charging and trapping keeps the units it charged: 1 + 55 = 56.
    let mut inst = common::new_instance(&m, &reg.imports(), Limits::default()).unwrap();
    let mut st = HostState { charges: vec![55], trap_msg: Some("boom"), ..HostState::default() };
    let fib = inst.spawn("main", &[]).unwrap();
    assert_eq!(inst.step_units(fib, &mut st), (Exit::OutOfBudget, 1));
    assert_eq!(inst.step_units(fib, &mut st), (Exit::Trap(Trap::Host("boom".into())), 56));
    assert_eq!(inst.trap_location(fib), Some((main, 1)));
    assert_eq!(inst.step_units(fib, &mut st), (Exit::Trap(Trap::Host("boom".into())), 0));

    // Huge charge saturates at u64::MAX rather than clamping to i64::MAX.
    let mut inst = common::new_instance(&m, &reg.imports(), Limits::default()).unwrap();
    let mut st = HostState { charges: vec![u64::MAX], ..HostState::default() };
    let fib = inst.spawn("main", &[]).unwrap();
    assert_eq!(inst.step_units(fib, &mut st), (Exit::OutOfBudget, 1));
    assert_eq!(inst.step_units(fib, &mut st), (Exit::OutOfBudget, u64::MAX));
    st.charges = vec![(i64::MAX as u64) + 5];
    assert_eq!(inst.step_units(fib, &mut st), (Exit::OutOfBudget, 1));
    assert_eq!(inst.step_units(fib, &mut st), (Exit::OutOfBudget, (i64::MAX as u64) + 6));
}

#[test]
fn step_units_bulk_charge() {
    for (op, name) in [(Op::MemoryCopy, "copy"), (Op::MemoryFill, "fill")] {
        for (len, extra) in [(0u64, 0u64), (255, 0), (256, 1), (511, 1), (512, 2), (1000, 3), (2560, 10)] {
            let m = single(&[], &[], 3, 4, |f| {
                f.const_i64(0, 0);
                f.const_i64(1, 0x2A);
                f.const_i64(2, len as i64);
                match op {
                    Op::MemoryCopy => f.memory_copy(0, 1, 2),
                    _ => f.memory_fill(0, 1, 2),
                }
                f.ret(0);
            });
            let mut inst = plain(&m);
            let fib = inst.spawn("main", &[]).unwrap();
            assert_eq!(inst.step_units(fib, &mut ()), (Exit::OutOfBudget, 1), "{name} {len}");
            assert_eq!(inst.step_units(fib, &mut ()), (Exit::OutOfBudget, 1));
            assert_eq!(inst.step_units(fib, &mut ()), (Exit::OutOfBudget, 1));
            assert_eq!(inst.step_units(fib, &mut ()), (Exit::OutOfBudget, 1 + extra), "{name} {len}");
            assert_eq!(inst.step_units(fib, &mut ()), (Exit::Done, 1));
        }

        // Trapping bulk ops add no extra units.
        for len in [70_000u64, 1 << 40, u64::MAX] {
            let m = single(&[], &[], 3, 4, |f| {
                f.const_i64(0, 0);
                f.const_i64(1, 0);
                f.const_i64(2, len as i64);
                match op {
                    Op::MemoryCopy => f.memory_copy(0, 1, 2),
                    _ => f.memory_fill(0, 1, 2),
                }
                f.ret(0);
            });
            let mut inst = plain(&m);
            let fib = inst.spawn("main", &[]).unwrap();
            for _ in 0..3 {
                assert_eq!(inst.step_units(fib, &mut ()), (Exit::OutOfBudget, 1));
            }
            assert_eq!(inst.step_units(fib, &mut ()), (Exit::Trap(Trap::OutOfBounds), 1), "{name} trap {len}");
            assert_eq!(inst.step_units(fib, &mut ()), (Exit::Trap(Trap::OutOfBounds), 0));
        }
    }

    // memory.grow charges pages * 256 even when it fails; huge deltas saturate at u64::MAX.
    for (pages, expected_extra, expected_old) in
        [(0u64, 0u64, 1u64), (1, 256, 1), (3, 768, 1), (100, 25_600, u64::MAX), (u64::MAX, u64::MAX, u64::MAX)]
    {
        let m = single(&[], &[I64], 2, 4, |f| {
            f.const_i64(1, pages as i64);
            f.memory_grow(0, 1);
            f.ret(0);
        });
        let mut inst = plain(&m);
        let fib = inst.spawn("main", &[]).unwrap();
        assert_eq!(inst.step_units(fib, &mut ()), (Exit::OutOfBudget, 1));
        assert_eq!(inst.step_units(fib, &mut ()), (Exit::OutOfBudget, 1u64.saturating_add(expected_extra)), "grow {pages}");
        assert_eq!(inst.step_units(fib, &mut ()), (Exit::Done, 1));
        assert_eq!(inst.results(fib), Some(&[expected_old][..]));
    }
}

#[test]
fn step_units_lifecycle_and_debt() {
    // [const, fill(2560), jmp] (cost 3, extra 10), [nop, ret] (cost 2).
    let m = single(&[], &[], 3, 2, |f| {
        let l = f.new_label();
        f.const_i64(2, 2560);
        f.memory_fill(0, 1, 2);
        f.jmp(l);
        f.bind(l);
        f.nop();
        f.ret(0);
    });
    let mut inst = plain(&m);
    let fib = inst.spawn("main", &[]).unwrap();
    // 2 - 3 - 10 = -11 -> debt 11.
    assert_eq!(inst.resume_units(fib, &mut (), 2), (Exit::OutOfBudget, 2));
    assert_eq!(inst.fiber_location(fib), Some((0, 3)));
    // step_units does not pay debt.
    assert_eq!(inst.step_units(fib, &mut ()), (Exit::OutOfBudget, 1));
    assert_eq!(inst.fiber_location(fib), Some((0, 4)));
    // Debt 11 is still owed; pc 4 is mid-block so ret itself costs no block charge.
    assert_eq!(inst.resume_units(fib, &mut (), 10), (Exit::OutOfBudget, 10));
    assert_eq!(inst.resume_units(fib, &mut (), 1), (Exit::OutOfBudget, 1));
    assert_eq!(inst.resume_units(fib, &mut (), 5), (Exit::Done, 0));
    assert_eq!(inst.step_units(fib, &mut ()), (Exit::Done, 0));
    assert!(inst.remove_fiber(fib));
    assert_eq!(inst.step_units(fib, &mut ()), (Exit::Trap(Trap::Host("invalid fiber".into())), 0));
}

type SavedFrame = (u32, u32, Vec<u64>);
type YieldSnapshot = (Option<(u32, u32)>, Option<Vec<SavedFrame>>);

#[derive(Clone, Debug, PartialEq)]
struct Outcome {
    exit: Exit,
    units: u64,
    results: Option<Vec<u64>>,
    trap_location: Option<(u32, u32)>,
    backtrace: Option<Vec<(u32, u32)>>,
    memory: Vec<u8>,
    globals: Vec<u64>,
    host_log: Vec<u64>,
    yields: Vec<YieldSnapshot>,
}

fn capture_frames<H>(inst: &Instance<H>, fib: FiberId) -> Option<Vec<SavedFrame>> {
    inst.fiber_frames(fib).map(|fr| fr.into_iter().map(|v| (v.func, v.pc, v.regs.to_vec())).collect())
}

fn run_with_resume<H: 'static>(
    m: &Module,
    imports: &Imports<H>,
    mut host: H,
    log: impl Fn(&H) -> Vec<u64>,
    args: &[u64],
    budget: u64,
    global_count: u32,
) -> Outcome {
    let mut inst = common::new_instance(m, imports, Limits::default()).unwrap();
    let fib = inst.spawn("main", args).unwrap();
    let mut units = 0u64;
    let mut yields = Vec::new();
    let exit = loop {
        let (e, u) = inst.resume_units(fib, &mut host, budget);
        assert!(u <= budget);
        units = units.saturating_add(u);
        match e {
            Exit::OutOfBudget => {}
            Exit::Yield => yields.push((inst.fiber_location(fib), capture_frames(&inst, fib))),
            other => break other,
        }
    };
    Outcome {
        exit,
        units,
        results: inst.results(fib).map(<[u64]>::to_vec),
        trap_location: inst.trap_location(fib),
        backtrace: inst.backtrace(fib).map(<[(u32, u32)]>::to_vec),
        memory: inst.memory().as_slice().to_vec(),
        globals: (0..global_count).filter_map(|i| inst.global(i)).collect(),
        host_log: log(&host),
        yields,
    }
}

fn run_with_step_units<H: 'static>(
    m: &Module,
    imports: &Imports<H>,
    mut host: H,
    log: impl Fn(&H) -> Vec<u64>,
    args: &[u64],
    global_count: u32,
) -> Outcome {
    let mut inst = common::new_instance(m, imports, Limits::default()).unwrap();
    let fib = inst.spawn("main", args).unwrap();
    let mut units = 0u64;
    let mut yields = Vec::new();
    let exit = loop {
        let (e, u) = inst.step_units(fib, &mut host);
        units = units.saturating_add(u);
        match e {
            Exit::OutOfBudget => {}
            Exit::Yield => yields.push((inst.fiber_location(fib), capture_frames(&inst, fib))),
            other => break other,
        }
    };
    Outcome {
        exit,
        units,
        results: inst.results(fib).map(<[u64]>::to_vec),
        trap_location: inst.trap_location(fib),
        backtrace: inst.backtrace(fib).map(<[(u32, u32)]>::to_vec),
        memory: inst.memory().as_slice().to_vec(),
        globals: (0..global_count).filter_map(|i| inst.global(i)).collect(),
        host_log: log(&host),
        yields,
    }
}

/// Counting loop (from instance::tests::counting_loop_budget).
fn sample_counting_loop() -> Module {
    single(&[I32], &[I32], 4, 1, |fb| {
        let l = fb.new_label();
        fb.const_i32(1, 0);
        fb.const_i32(2, 1);
        fb.bind(l);
        fb.op3(Op::I32Add, 1, 1, 2);
        fb.op3(Op::I32LtU, 3, 1, 0);
        fb.br_if(3, l);
        fb.ret(1);
    })
}

/// Recursive factorial (from instance::tests::factorial).
fn sample_factorial() -> Module {
    let mut mb = ModuleBuilder::new();
    let f = mb.declare_func(ty(&[I64], &[I64]));
    let mut fb = FunctionBuilder::new(5);
    let l = fb.new_label();
    fb.const_i64(1, 1);
    fb.op3(Op::I64LeS, 2, 0, 1);
    fb.br_ifz(2, l);
    fb.ret(1);
    fb.bind(l);
    fb.op3(Op::I64Sub, 3, 0, 1);
    fb.call(f, 3);
    fb.op3(Op::I64Mul, 4, 0, 3);
    fb.ret(4);
    mb.define(f, fb);
    mb.export_func("main", f);
    mb.memory(1, Some(1));
    mb.finish().expect("module verifies")
}

/// `br_table` + `call_indirect` dispatch.
fn sample_dispatch() -> Module {
    let mut mb = ModuleBuilder::new();
    let mut a = FunctionBuilder::new(2);
    a.const_i64(1, 10);
    a.op3(Op::I64Add, 0, 0, 1);
    a.ret(0);
    let fa = mb.add_func(ty(&[I64], &[I64]), a);
    let mut b = FunctionBuilder::new(2);
    b.const_i64(1, 3);
    b.op3(Op::I64Mul, 0, 0, 1);
    b.ret(0);
    let fb_fn = mb.add_func(ty(&[I64], &[I64]), b);
    mb.table(vec![Some(fa), Some(fb_fn)]);
    let mut f = FunctionBuilder::new(6);
    let (lp, c0, c1, cdef, next, done) = (f.new_label(), f.new_label(), f.new_label(), f.new_label(), f.new_label(), f.new_label());
    f.const_i64(1, 0); // i
    f.const_i64(2, 0); // acc
    f.const_i64(5, 1);
    f.bind(lp);
    f.op3(Op::I64GeU, 3, 1, 0);
    f.br_if(3, done);
    f.const_i64(3, 3);
    f.op3(Op::I64RemU, 3, 1, 3);
    f.br_table(3, &[c0, c1], cdef);
    f.bind(c0);
    f.const_i32(3, 0);
    f.mov(4, 1);
    f.call_indirect(0, 3, 4);
    f.jmp(next);
    f.bind(c1);
    f.const_i32(3, 1);
    f.mov(4, 1);
    f.call_indirect(0, 3, 4);
    f.jmp(next);
    f.bind(cdef);
    f.mov(4, 1);
    f.bind(next);
    f.op3(Op::I64Add, 2, 2, 4);
    f.op3(Op::I64Add, 1, 1, 5);
    f.jmp(lp);
    f.bind(done);
    f.ret(2);
    let main = mb.add_func(ty(&[I64], &[I64]), f);
    mb.export_func("main", main);
    mb.memory(1, Some(1));
    mb.finish().expect("module verifies")
}

/// Bulk memory: fill, overlapping copy, succeeding grow, failing grow.
fn sample_bulk() -> Module {
    single(&[], &[I64], 5, 2, |f| {
        f.const_i64(0, 0);
        f.const_i64(1, 0x5A);
        f.const_i64(2, 1024);
        f.memory_fill(0, 1, 2);
        f.const_i64(0, 256);
        f.const_i64(1, 0);
        f.const_i64(2, 777);
        f.memory_copy(0, 1, 2);
        f.const_i64(3, 1);
        f.memory_grow(3, 3); // succeeds (1 -> 2)
        f.const_i64(4, 5);
        f.memory_grow(4, 4); // fails (max 2), still charged
        f.op3(Op::I64Add, 0, 3, 4);
        f.ret(0);
    })
}

/// Mixed program (like `tests/backend.rs`): loop, helper call, charged host call, memory load/store/fill,
/// global get/set, guest yield, and host yield.
fn sample_mixed() -> Module {
    let mut mb = ModuleBuilder::new();
    let ping = mb.import("env", "ping", ty(&[I64], &[I64]));
    let hy = mb.import("env", "hy", ty(&[], &[]));
    let g = mb.global(I64, true, 0);
    mb.export_global("count", g);
    let mut h = FunctionBuilder::new(2);
    h.const_i64(1, 2);
    h.op3(Op::I64Mul, 0, 0, 1);
    h.ret(0);
    let helper = mb.add_func(ty(&[I64], &[I64]), h);
    let mut f = FunctionBuilder::new(8);
    let (top, end) = (f.new_label(), f.new_label());
    f.const_i64(1, 0);
    f.const_i64(2, 0);
    f.const_i64(6, 1);
    f.const_i64(5, 64);
    f.bind(top);
    f.op3(Op::I64GeU, 3, 1, 0);
    f.br_if(3, end);
    f.mov(4, 1);
    f.call(helper, 4);
    f.op3(Op::I64Add, 2, 2, 4);
    f.mov(4, 2);
    f.call(ping, 4);
    f.store(Op::I64Store, 4, 5, 0);
    f.global_get(3, g);
    f.op3(Op::I64Add, 3, 3, 6);
    f.global_set(g, 3);
    f.op3(Op::I64Add, 1, 1, 6);
    f.jmp(top);
    f.bind(end);
    f.const_i64(4, 128);
    f.const_i64(5, 0xAB);
    f.const_i64(3, 3000);
    f.memory_fill(4, 5, 3);
    f.yield_();
    f.call(hy, 4);
    f.ret(2);
    let main = mb.add_func(ty(&[I64], &[I64]), f);
    mb.export_func("main", main);
    mb.memory(1, Some(2));
    mb.finish().expect("module verifies")
}

fn mixed_registry() -> HostRegistry<Vec<u64>> {
    let mut reg = HostRegistry::<Vec<u64>>::new();
    reg_host(&mut reg, "env", "ping", ty(&[I64], &[I64]), |c, a, r| {
        c.charge(a[0] % 7);
        c.host().push(a[0]);
        r[0] = a[0].wrapping_add(1);
        Ok(HostOk::Continue)
    });
    reg_host(&mut reg, "env", "hy", ty(&[], &[]), |c, _, _| {
        c.charge(42);
        c.host().push(u64::MAX);
        Ok(HostOk::Yield)
    });
    reg
}

/// Trap in a single-instruction block (exact unit match with `resume_units`).
fn sample_trap_end_of_block() -> Module {
    let mut mb = ModuleBuilder::new();
    let mut callee = FunctionBuilder::new(1);
    callee.nop();
    let l = callee.new_label();
    callee.jmp(l);
    callee.bind(l);
    callee.unreachable(); // single-instruction block trapping on Unreachable
    let callee_id = mb.add_func(ty(&[], &[]), callee);
    let mut f = FunctionBuilder::new(1);
    f.call(callee_id, 0);
    f.ret(0);
    let main = mb.add_func(ty(&[], &[]), f);
    mb.export_func("main", main);
    mb.memory(1, Some(1));
    mb.finish().expect("module verifies")
}

/// Host trap with `Caller::charge` in a single-instruction block (`call` ends the block).
fn sample_trap_host_end_of_block() -> Module {
    let mut mb = ModuleBuilder::new();
    let work = mb.import("env", "work", ty(&[I64], &[I64]));
    let mut f = FunctionBuilder::new(2);
    let l = f.new_label();
    f.const_i64(0, 9);
    f.jmp(l);
    f.bind(l);
    f.call(work, 0); // single-instruction block
    f.ret(0);
    let main = mb.add_func(ty(&[], &[I64]), f);
    mb.export_func("main", main);
    mb.memory(1, Some(1));
    mb.finish().expect("module verifies")
}

/// Trap in the middle of a multi-instruction block: `step_units` charges only executed instructions.
fn sample_trap_mid_block() -> Module {
    single(&[], &[], 3, 1, |f| {
        f.const_i64(0, 10); // 0
        f.const_i64(1, 0); // 1
        f.op3(Op::I64DivS, 2, 0, 1); // 2: traps; 1 unexecuted instruction follows in same block
        f.ret(2); // 3
    })
}

fn assert_outcomes_eq(left: &Outcome, right: &Outcome, ctx: &str) {
    assert_eq!(left.exit, right.exit, "{ctx}: exit");
    assert_eq!(left.units, right.units, "{ctx}: units");
    assert_eq!(left.results, right.results, "{ctx}: results");
    assert_eq!(left.trap_location, right.trap_location, "{ctx}: trap_location");
    assert_eq!(left.backtrace, right.backtrace, "{ctx}: backtrace");
    assert_eq!(left.globals, right.globals, "{ctx}: globals");
    assert_eq!(left.host_log, right.host_log, "{ctx}: host_log");
    assert_eq!(left.yields, right.yields, "{ctx}: yields");
    assert_eq!(left.memory, right.memory, "{ctx}: memory");
}

#[test]
fn step_units_matches_resume_units_differential() {
    let empty = Imports::<()>::new();
    // Programs whose final block has cost 1 with no extra charge: no trailing debt on Done/Trap,
    // so every chunked budget matches `step_units` exactly.
    let exact_all_budgets: [(&str, Module, &[u64]); 3] = [
        ("counting_loop", sample_counting_loop(), &[100]),
        ("dispatch", sample_dispatch(), &[25]),
        ("trap_end_of_block", sample_trap_end_of_block(), &[]),
    ];
    for (name, m, args) in &exact_all_budgets {
        let stepped = run_with_step_units(m, &empty, (), |()| Vec::new(), args, 0);
        for budget in [1u64, 5, 17, 1000, u64::MAX] {
            let resumed = run_with_resume(m, &empty, (), |()| Vec::new(), args, budget, 0);
            assert_outcomes_eq(&stepped, &resumed, &format!("{name} budget {budget}"));
        }
    }

    // Factorial: final block [mul, ret] has cost 2, so budget 1 finishes with 1 unpaid debt on Done.
    let fact = sample_factorial();
    let fact_stepped = run_with_step_units(&fact, &empty, (), |()| Vec::new(), &[10], 0);
    for budget in [1000u64, u64::MAX] {
        let resumed = run_with_resume(&fact, &empty, (), |()| Vec::new(), &[10], budget, 0);
        assert_outcomes_eq(&fact_stepped, &resumed, &format!("factorial budget {budget}"));
    }
    let fact_b1 = run_with_resume(&fact, &empty, (), |()| Vec::new(), &[10], 1, 0);
    assert_eq!(fact_b1.results, fact_stepped.results);
    assert_eq!(fact_b1.exit, Exit::Done);
    assert_eq!(fact_b1.units, fact_stepped.units - 1);

    // Bulk: single block (14 instructions + fill 1024/256 + copy 777/256 + grow 1*256 + fail grow 5*256 = 1557).
    let bulk = sample_bulk();
    let bulk_stepped = run_with_step_units(&bulk, &empty, (), |()| Vec::new(), &[], 0);
    assert_eq!(bulk_stepped.units, 14 + 4 + 3 + 256 + 1280);
    for budget in [bulk_stepped.units, u64::MAX] {
        let resumed = run_with_resume(&bulk, &empty, (), |()| Vec::new(), &[], budget, 0);
        assert_outcomes_eq(&bulk_stepped, &resumed, &format!("bulk budget {budget}"));
    }
    for budget in [1u64, 5, 17, 1000] {
        let resumed = run_with_resume(&bulk, &empty, (), |()| Vec::new(), &[], budget, 0);
        assert_eq!(resumed.exit, Exit::Done);
        assert_eq!(resumed.results, bulk_stepped.results);
        assert_eq!(resumed.memory, bulk_stepped.memory);
        assert_eq!(resumed.units, budget);
    }

    // Host trap with Caller::charge in its own block: exact unit match with resume_units.
    let trap_host = sample_trap_host_end_of_block();
    let trap_reg = charge_registry();
    let trap_imports = trap_reg.imports();
    let host_state = || HostState { charges: vec![55], trap_msg: Some("boom"), ..HostState::default() };
    let stepped = run_with_step_units(&trap_host, &trap_imports, host_state(), |h| h.log.clone(), &[], 0);
    assert_eq!(stepped.exit, Exit::Trap(Trap::Host("boom".into())));
    assert_eq!(stepped.units, 58); // const + jmp + (call + charge 55)
    for budget in [58u64, 1000, u64::MAX] {
        let resumed = run_with_resume(&trap_host, &trap_imports, host_state(), |h| h.log.clone(), &[], budget, 0);
        assert_outcomes_eq(&stepped, &resumed, &format!("trap_host budget {budget}"));
    }
    // Smaller budgets cap reported units at `budget`; the unpaid overrun becomes debt on the trapped fiber.
    let small = run_with_resume(&trap_host, &trap_imports, host_state(), |h| h.log.clone(), &[], 5, 0);
    assert_eq!(small.exit, stepped.exit);
    assert_eq!(small.trap_location, stepped.trap_location);
    assert_eq!(small.backtrace, stepped.backtrace);
    assert_eq!(small.units, 5);

    // Mixed program with host calls, charges, globals, memory, guest & host yields.
    let mixed = sample_mixed();
    let reg = mixed_registry();
    let imports = reg.imports();
    let stepped = run_with_step_units(&mixed, &imports, Vec::new(), Clone::clone, &[20], 1);
    assert!(stepped.yields.len() == 2);
    for budget in [1u64, 5, 17, 1000, u64::MAX] {
        let resumed = run_with_resume(&mixed, &imports, Vec::new(), Clone::clone, &[20], budget, 1);
        assert_outcomes_eq(&stepped, &resumed, &format!("mixed budget {budget}"));
    }

    // Mid-block trap: same trap, location, backtrace, and state; units differ by the unexecuted tail.
    let mid = sample_trap_mid_block();
    let stepped = run_with_step_units(&mid, &empty, (), |()| Vec::new(), &[], 0);
    let resumed = run_with_resume(&mid, &empty, (), |()| Vec::new(), &[], u64::MAX, 0);
    assert_eq!(stepped.exit, Exit::Trap(Trap::DivideByZero));
    assert_eq!(stepped.exit, resumed.exit);
    assert_eq!(stepped.trap_location, resumed.trap_location);
    assert_eq!(stepped.backtrace, resumed.backtrace);
    assert_eq!(stepped.units, 3);
    assert_eq!(resumed.units, 4);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
#[cfg_attr(miri, ignore = "Miri cannot run the machine code of the JIT")]
fn step_units_after_jit_suspend() {
    let reg = mixed_registry();
    let imports = reg.imports();
    let mixed = sample_mixed();
    let baseline = run_with_resume(&mixed, &imports, Vec::new(), Clone::clone, &[15], u64::MAX, 1);

    // 1. Suspend in JIT at guest Yield (large budget => debt == 0), then finish with step_units.
    let mut inst = Instance::new(&mixed, &imports, Limits::default()).unwrap();
    let opts = efevm_jit::JitOptions { verify: true, ..Default::default() };
    efevm_jit::enable(&mut inst, &opts).unwrap();
    let mut host = Vec::new();
    let fib = inst.spawn("main", &[15]).unwrap();
    let (e, jit_units) = inst.resume_units(fib, &mut host, 100_000);
    assert_eq!(e, Exit::Yield);
    assert_eq!(inst.status(fib), Some(FiberStatus::Suspended));
    let (e2, step_units) = step_all(&mut inst, fib, &mut host);
    assert_eq!(e2, Exit::Done);
    assert_eq!(jit_units + step_units, baseline.units);
    assert_eq!(inst.results(fib).map(<[u64]>::to_vec), baseline.results);
    assert_eq!(inst.memory().as_slice(), baseline.memory.as_slice());
    assert_eq!(inst.global(0), baseline.globals.first().copied());
    assert_eq!(host, baseline.host_log);

    // 2. Suspend in JIT mid-loop via OutOfBudget, step several instructions (into a nested call),
    // then finish via resume_units (interpreter mid-block, JIT at later leaders).
    let mut inst = Instance::new(&mixed, &imports, Limits::default()).unwrap();
    efevm_jit::enable(&mut inst, &opts).unwrap();
    let mut host = Vec::new();
    let fib = inst.spawn("main", &[15]).unwrap();
    let (e, _) = inst.resume_units(fib, &mut host, 25);
    assert_eq!(e, Exit::OutOfBudget);
    assert_eq!(inst.status(fib), Some(FiberStatus::Ready));
    let before = inst.fiber_location(fib).unwrap();
    let (se, su) = inst.step_units(fib, &mut host);
    assert_eq!(se, Exit::OutOfBudget);
    assert!(su >= 1);
    assert_ne!(inst.fiber_location(fib).unwrap(), before);
    // Step more instructions to exercise returning through frames saved by the JIT.
    for _ in 0..8 {
        let (se, su) = inst.step_units(fib, &mut host);
        assert_eq!(se, Exit::OutOfBudget);
        assert!(su >= 1);
    }
    loop {
        let (e, _) = inst.resume_units(fib, &mut host, 50);
        match e {
            Exit::OutOfBudget | Exit::Yield => {}
            Exit::Done => break,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(inst.results(fib).map(<[u64]>::to_vec), baseline.results);
    assert_eq!(inst.memory().as_slice(), baseline.memory.as_slice());
    assert_eq!(inst.global(0), baseline.globals.first().copied());
    assert_eq!(host, baseline.host_log);

    // 3. Suspend in JIT inside a nested call via host yield, then step out of every frame.
    let mut mb = ModuleBuilder::new();
    let hy = mb.import("env", "hy", ty(&[], &[]));
    let mut inner = FunctionBuilder::new(2);
    inner.const_i64(1, 5);
    inner.call(hy, 1);
    inner.op3(Op::I64Add, 0, 0, 1);
    inner.ret(0);
    let inner_id = mb.add_func(ty(&[I64], &[I64]), inner);
    let mut outer = FunctionBuilder::new(2);
    outer.mov(1, 0);
    outer.call(inner_id, 1);
    outer.op3(Op::I64Add, 0, 0, 1);
    outer.ret(0);
    let outer_id = mb.add_func(ty(&[I64], &[I64]), outer);
    mb.export_func("main", outer_id);
    mb.memory(1, Some(1));
    let nested = mb.finish().expect("module verifies");
    let nested_base = run_with_resume(&nested, &imports, Vec::new(), Clone::clone, &[10], u64::MAX, 0);

    let mut inst = Instance::new(&nested, &imports, Limits::default()).unwrap();
    efevm_jit::enable(&mut inst, &opts).unwrap();
    let mut host = Vec::new();
    let fib = inst.spawn("main", &[10]).unwrap();
    let (e, jit_units) = inst.resume_units(fib, &mut host, 1000);
    assert_eq!(e, Exit::Yield);
    assert_eq!(inst.fiber_frames(fib).unwrap().len(), 2);
    let (e2, step_units) = step_all(&mut inst, fib, &mut host);
    assert_eq!(e2, Exit::Done);
    assert_eq!(jit_units + step_units, nested_base.units);
    assert_eq!(inst.results(fib).map(<[u64]>::to_vec), Some(vec![25]));
    assert_eq!(host, nested_base.host_log);
}

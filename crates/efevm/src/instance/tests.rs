use super::*;
use crate::api::HostRegistry;
use crate::builder::{FunctionBuilder, ModuleBuilder};
use crate::imports::HostOk;
use crate::op::Op;
use crate::types::ValType::{F32, F64, I32, I64};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

fn ty(p: &[crate::ValType], r: &[crate::ValType]) -> FuncType {
    FuncType::new(p.iter().copied(), r.iter().copied())
}

fn inst(m: crate::Module) -> Instance<()> {
    Instance::new(&m, &Imports::new(), Limits::default()).unwrap()
}

fn run_to_end(i: &mut Instance<()>, name: &str, args: &[u64]) -> Result<Vec<u64>, Trap> {
    let f = i.spawn(name, args).unwrap();
    match i.resume(f, &mut (), u64::MAX) {
        Exit::Done => Ok(i.results(f).unwrap().to_vec()),
        Exit::Trap(t) => Err(t),
        e => panic!("unexpected {e:?}"),
    }
}

/// One-function module `main(params) -> results` with the given body.
fn single(p: &[crate::ValType], r: &[crate::ValType], nregs: u16, body: impl FnOnce(&mut FunctionBuilder)) -> Instance<()> {
    let mut mb = ModuleBuilder::new();
    let mut fb = FunctionBuilder::new(nregs);
    body(&mut fb);
    let f = mb.add_func(ty(p, r), fb);
    mb.export_func("main", f);
    mb.memory(1, Some(2));
    inst(mb.finish().unwrap())
}

#[test]
fn factorial() {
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
    mb.export_func("fact", f);
    let mut i = inst(mb.finish().unwrap());
    assert_eq!(run_to_end(&mut i, "fact", &[10]).unwrap(), vec![3628800]);
    assert_eq!(run_to_end(&mut i, "fact", &[0]).unwrap(), vec![1]);
    assert_eq!(run_to_end(&mut i, "fact", &[20]).unwrap(), vec![2432902008176640000]);
}

#[test]
fn counting_loop_budget() {
    let mut i = single(&[I32], &[I32], 4, |fb| {
        let l = fb.new_label();
        fb.const_i32(1, 0);
        fb.const_i32(2, 1);
        fb.bind(l);
        fb.op3(Op::I32Add, 1, 1, 2);
        fb.op3(Op::I32LtU, 3, 1, 0);
        fb.br_if(3, l);
        fb.ret(1);
    });
    // Blocks: [0,1] (cost 2), loop body [2,3,4] (cost 3, br_if ends it), [5] ret (cost 1).
    let f = i.spawn("main", &[100]).unwrap();
    assert_eq!(i.resume_units(f, &mut (), 0), (Exit::OutOfBudget, 0));
    let mut total = 0;
    let mut calls = 0;
    loop {
        let (e, n) = i.resume_units(f, &mut (), 7);
        total += n;
        calls += 1;
        match e {
            Exit::OutOfBudget => assert!(n <= 7),
            Exit::Done => break,
            e => panic!("{e:?}"),
        }
    }
    // Every unit is paid exactly once, whether as a block cost or as debt.
    assert_eq!(total, 2 + 100 * 3 + 1);
    assert!(calls > 40);
    assert_eq!(i.results(f).unwrap(), &[100]);
    assert_eq!(i.status(f), Some(FiberStatus::Done));
    assert_eq!(i.resume(f, &mut (), 5), Exit::Done);
}

#[test]
fn host_call_writes_memory() {
    let mut mb = ModuleBuilder::new();
    let h = mb.import("env", "fill", ty(&[I64, I32], &[I32]));
    let mut fb = FunctionBuilder::new(4);
    fb.const_i64(0, 100);
    fb.const_i32(1, 4);
    fb.call(h, 0);
    fb.ret(0);
    let f = mb.add_func(ty(&[], &[I32]), fb);
    mb.export_func("main", f);
    mb.memory(1, None);
    let m = mb.finish().unwrap();
    let mut imports = HostRegistry::<u32>::new();
    imports.set_raw("env", "fill", ty(&[I64, I32], &[I32]), |cx, args, res| {
        *cx.host() += 1;
        cx.write(args[0], &vec![7u8; args[1] as usize])?;
        res[0] = 99;
        Ok(HostOk::Continue)
    });
    let mut i = Instance::new(&m, &imports.imports(), Limits::default()).unwrap();
    let mut host = 0u32;
    let fid = i.spawn("main", &[]).unwrap();
    assert_eq!(i.resume(fid, &mut host, 100), Exit::Done);
    assert_eq!(i.results(fid).unwrap(), &[99]);
    assert_eq!(host, 1);
    assert_eq!(&i.memory().as_slice()[99..105], &[0, 7, 7, 7, 7, 0]);
}

#[test]
fn host_yield_and_trap_and_link_errors() {
    let mut mb = ModuleBuilder::new();
    let h = mb.import("env", "y", ty(&[], &[I32]));
    let t = mb.import("env", "t", ty(&[], &[]));
    let mut fb = FunctionBuilder::new(2);
    fb.call(h, 0);
    fb.const_i32(1, 5);
    fb.op3(Op::I32Add, 0, 0, 1);
    fb.call(t, 1);
    fb.ret(0);
    let f = mb.add_func(ty(&[], &[I32]), fb);
    mb.export_func("main", f);
    let m = mb.finish().unwrap();
    let mut imports = HostRegistry::<()>::new();
    imports.set_raw("env", "y", ty(&[], &[I32]), |_, _, r| {
        r[0] = 37;
        Ok(HostOk::Yield)
    });
    assert!(matches!(Instance::new(&m, &imports.imports(), Limits::default()), Err(LoadError::Link(LinkError::MissingImport { .. }))));
    imports.set_raw("env", "t", ty(&[I32], &[]), |_, _, _| Ok(HostOk::Continue));
    assert!(matches!(Instance::new(&m, &imports.imports(), Limits::default()), Err(LoadError::Link(LinkError::ImportTypeMismatch { .. }))));
    imports.set_raw("env", "t", ty(&[], &[]), |_, _, _| Err(Trap::Host("boom".into())));
    let mut i = Instance::new(&m, &imports.imports(), Limits::default()).unwrap();
    let fid = i.spawn("main", &[]).unwrap();
    assert_eq!(i.resume(fid, &mut (), 100), Exit::Yield);
    assert_eq!(i.status(fid), Some(FiberStatus::Suspended));
    let e = i.resume(fid, &mut (), 100);
    assert_eq!(e, Exit::Trap(Trap::Host("boom".into())));
    assert_eq!(i.status(fid), Some(FiberStatus::Trapped(Trap::Host("boom".into()))));
    assert_eq!(i.resume(fid, &mut (), 100), e);
    assert_eq!(i.results(fid), None);
    // Instance still usable.
    let g = i.spawn("main", &[]).unwrap();
    assert_eq!(i.resume(g, &mut (), 100), Exit::Yield);
}

#[test]
fn fibers_interleave() {
    // main(slot): loop 3 times { mem[slot*4] += 1; yield }
    let mut mb = ModuleBuilder::new();
    let mut fb = FunctionBuilder::new(8);
    let l = fb.new_label();
    fb.const_i32(1, 4);
    fb.op3(Op::I32Mul, 0, 0, 1); // addr
    fb.const_i32(2, 3); // counter
    fb.const_i32(3, 1);
    fb.const_i32(5, 100); // shared counter address
    fb.bind(l);
    fb.load(Op::I32Load, 4, 5, 0);
    fb.op3(Op::I32Add, 4, 4, 3);
    fb.store(Op::I32Store, 4, 5, 0);
    fb.store(Op::I32Store, 4, 0, 0);
    fb.yield_();
    fb.op3(Op::I32Sub, 2, 2, 3);
    fb.br_if(2, l);
    fb.ret(2);
    let f = mb.add_func(ty(&[I32], &[I32]), fb);
    mb.export_func("main", f);
    mb.memory(1, None);
    let mut i = inst(mb.finish().unwrap());
    let a = i.spawn("main", &[0]).unwrap();
    let b = i.spawn("main", &[1]).unwrap();
    assert_ne!(a, b);
    assert_eq!(i.resume(a, &mut (), 1000), Exit::Yield);
    assert_eq!(i.resume(b, &mut (), 1000), Exit::Yield);
    assert_eq!(i.memory().load::<4>(0, 0).unwrap(), 1u32.to_le_bytes());
    assert_eq!(i.memory().load::<4>(0, 4).unwrap(), 2u32.to_le_bytes());
    assert_eq!(i.resume(a, &mut (), 1000), Exit::Yield);
    assert_eq!(i.memory().load::<4>(0, 0).unwrap(), 3u32.to_le_bytes());
    assert_eq!(i.resume(a, &mut (), 1000), Exit::Yield);
    assert_eq!(i.resume(a, &mut (), 1000), Exit::Done);
    assert_eq!(i.resume(b, &mut (), 1000), Exit::Yield);
    assert_eq!(i.resume(b, &mut (), 1000), Exit::Yield);
    assert_eq!(i.resume(b, &mut (), 1000), Exit::Done);
    assert!(i.remove_fiber(a));
    assert!(!i.remove_fiber(a));
    assert_eq!(i.status(a), None);
    assert_eq!(i.resume(a, &mut (), 1), Exit::Trap(Trap::Host("invalid fiber".into())));
    let c = i.spawn("main", &[0]).unwrap();
    assert_ne!(a, c);
}

#[test]
fn call_indirect_checks() {
    let mut mb = ModuleBuilder::new();
    let t_i = mb.add_type(ty(&[I32], &[I32]));
    let mut fb = FunctionBuilder::new(1);
    fb.ret(0);
    let id = mb.add_func(ty(&[I32], &[I32]), fb);
    let mut fb = FunctionBuilder::new(0);
    fb.ret(0);
    let other = mb.add_func(ty(&[], &[]), fb);
    mb.table(vec![Some(id), None, Some(other)]);
    let mut fb = FunctionBuilder::new(3);
    fb.const_i32(1, 42);
    fb.call_indirect(t_i, 0, 1);
    fb.ret(1);
    let m = mb.add_func(ty(&[I32], &[I32]), fb);
    mb.export_func("main", m);
    let mut i = inst(mb.finish().unwrap());
    assert_eq!(run_to_end(&mut i, "main", &[0]).unwrap(), vec![42]);
    assert_eq!(run_to_end(&mut i, "main", &[1]), Err(Trap::UndefinedElement));
    assert_eq!(run_to_end(&mut i, "main", &[2]), Err(Trap::IndirectCallTypeMismatch));
    assert_eq!(run_to_end(&mut i, "main", &[3]), Err(Trap::UndefinedElement));
    assert_eq!(run_to_end(&mut i, "main", &[u32::MAX as u64]), Err(Trap::UndefinedElement));
}

#[test]
fn stack_overflow() {
    let mut mb = ModuleBuilder::new();
    let f = mb.declare_func(ty(&[], &[]));
    let mut fb = FunctionBuilder::new(1);
    fb.call(f, 0);
    fb.ret(0);
    mb.define(f, fb);
    mb.export_func("main", f);
    let m = mb.finish().unwrap();
    let mut i = Instance::new(&m, &Imports::<()>::new(), Limits::default()).unwrap();
    assert_eq!(run_to_end(&mut i, "main", &[]), Err(Trap::StackOverflow));
    let lim = Limits { max_registers: 10, max_call_depth: 1_000_000, ..Limits::default() };
    let mut i = Instance::new(&m, &Imports::<()>::new(), lim).unwrap();
    assert_eq!(run_to_end(&mut i, "main", &[]), Err(Trap::StackOverflow));
    let lim = Limits { max_registers: 0, ..Limits::default() };
    let mut i = Instance::new(&m, &Imports::<()>::new(), lim).unwrap();
    assert_eq!(i.spawn("main", &[]), Err(SpawnError::StackOverflow));
}

#[test]
fn spawn_errors_and_globals() {
    let mut mb = ModuleBuilder::new();
    let h = mb.import("env", "h", ty(&[], &[]));
    let g = mb.global(I64, true, 5);
    mb.export_global("g", g);
    mb.export_func("h", h);
    let mut fb = FunctionBuilder::new(1);
    fb.global_get(0, g);
    fb.const_i64(0, 9);
    fb.global_set(g, 0);
    fb.ret(0);
    let f = mb.add_func(ty(&[I32], &[]), fb);
    mb.export_func("main", f);
    let m = mb.finish().unwrap();
    let mut imports = HostRegistry::<()>::new();
    imports.set_raw("env", "h", ty(&[], &[]), |_, _, _| Ok(HostOk::Continue));
    let limits = Limits { max_fibers: 1, ..Limits::default() };
    let mut i = Instance::new(&m, &imports.imports(), limits).unwrap();
    assert_eq!(i.spawn("nope", &[]), Err(SpawnError::NoSuchExport));
    assert_eq!(i.spawn("g", &[]), Err(SpawnError::NotAFunction));
    assert_eq!(i.spawn("h", &[]), Err(SpawnError::ImportEntry));
    assert_eq!(i.spawn("main", &[]), Err(SpawnError::ArgCount { expected: 1, got: 0 }));
    let a = i.spawn("main", &[0]).unwrap();
    assert_eq!(i.spawn("main", &[0]), Err(SpawnError::TooManyFibers));
    assert_eq!(i.export_global("g"), Some(5));
    assert_eq!(i.resume(a, &mut (), 100), Exit::Done);
    assert_eq!(i.export_global("g"), Some(9));
    assert!(i.set_global(0, 1) && !i.set_global(1, 1));
    assert!(i.remove_fiber(a));
    assert!(i.spawn("main", &[0]).is_ok());
    let big = Limits { max_memory_pages: 0, ..Limits::default() };
    let mut mb = ModuleBuilder::new();
    mb.memory(1, None);
    let m2 = mb.finish().unwrap();
    assert!(matches!(Instance::new(&m2, &Imports::<()>::new(), big), Err(LoadError::Link(LinkError::MemoryTooLarge { .. }))));
}

#[test]
fn i32_zero_extends_and_select() {
    let mut i = single(&[], &[I64, I64, I64, I64], 8, |fb| {
        fb.const_i32(0, 0);
        fb.const_i32(1, 1);
        fb.op3(Op::I32Sub, 2, 0, 1); // 0xFFFFFFFF
        fb.const_i32(3, -8);
        fb.op2(Op::I32Extend8S, 4, 3);
        fb.const_i64(5, 0x1_0000_0001);
        fb.select(3, 5, 2, 1); // cond low 32 bits = 1 -> r2
        fb.op3(Op::I32Mul, 6, 2, 2);
        fb.ret(2);
    });
    let r = run_to_end(&mut i, "main", &[]).unwrap();
    assert_eq!(r[0], 0xFFFF_FFFF);
    assert_eq!(r[1], 0xFFFF_FFFF);
    assert_eq!(r[2], 0xFFFF_FFF8);
    assert_eq!(r[3], 0x1_0000_0001);
}

#[test]
fn division_and_traps() {
    let mut i = single(&[I32, I32], &[I32], 3, |fb| {
        fb.op3(Op::I32DivS, 2, 0, 1);
        fb.ret(2);
    });
    let min = i32::MIN as u32 as u64;
    assert_eq!(run_to_end(&mut i, "main", &[7, 0]), Err(Trap::DivideByZero));
    assert_eq!(run_to_end(&mut i, "main", &[min, u32::MAX as u64]), Err(Trap::IntegerOverflow));
    assert_eq!(run_to_end(&mut i, "main", &[(-7i32) as u32 as u64, 2]).unwrap(), vec![(-3i32) as u32 as u64]);
    let mut i = single(&[I32, I32], &[I32], 3, |fb| {
        fb.op3(Op::I32RemS, 2, 0, 1);
        fb.ret(2);
    });
    assert_eq!(run_to_end(&mut i, "main", &[min, u32::MAX as u64]).unwrap(), vec![0]);
}

fn trunc(op: Op, bits: u64) -> Result<u64, Trap> {
    let mut i = single(&[I64], &[I64], 2, |fb| {
        fb.op2(op, 1, 0);
        fb.ret(1);
    });
    run_to_end(&mut i, "main", &[bits]).map(|v| v[0])
}

#[test]
fn trunc_boundaries() {
    let f32b = |x: f32| x.to_bits() as u64;
    let f64b = |x: f64| x.to_bits();
    assert_eq!(trunc(Op::I32TruncF32S, f32b(2147483520.0)), Ok(2147483520));
    assert_eq!(trunc(Op::I32TruncF32S, f32b(2147483648.0)), Err(Trap::IntegerOverflow));
    assert_eq!(trunc(Op::I32TruncF32S, f32b(-2147483648.0)), Ok(0x8000_0000));
    assert_eq!(trunc(Op::I32TruncF32S, f32b(-2147483904.0)), Err(Trap::IntegerOverflow));
    assert_eq!(trunc(Op::I32TruncF32S, f32b(f32::NAN)), Err(Trap::InvalidConversion));
    assert_eq!(trunc(Op::I32TruncF64S, f64b(-2147483648.9)), Ok(0x8000_0000));
    assert_eq!(trunc(Op::I32TruncF64S, f64b(-2147483649.0)), Err(Trap::IntegerOverflow));
    assert_eq!(trunc(Op::I32TruncF64U, f64b(4294967295.9)), Ok(0xFFFF_FFFF));
    assert_eq!(trunc(Op::I32TruncF64U, f64b(4294967296.0)), Err(Trap::IntegerOverflow));
    assert_eq!(trunc(Op::I32TruncF64U, f64b(-0.9)), Ok(0));
    assert_eq!(trunc(Op::I32TruncF64U, f64b(-1.0)), Err(Trap::IntegerOverflow));
    assert_eq!(trunc(Op::I64TruncF64S, f64b(9223372036854775808.0)), Err(Trap::IntegerOverflow));
    assert_eq!(trunc(Op::I64TruncF64S, f64b(-9223372036854775808.0)), Ok(1 << 63));
    assert_eq!(trunc(Op::I64TruncF64U, f64b(18446744073709551616.0)), Err(Trap::IntegerOverflow));
    assert_eq!(trunc(Op::I64TruncF32U, f32b(f32::INFINITY)), Err(Trap::IntegerOverflow));
    assert_eq!(trunc(Op::I32TruncSatF32S, f32b(f32::NAN)), Ok(0));
    assert_eq!(trunc(Op::I32TruncSatF32S, f32b(-1e20)), Ok(0x8000_0000));
    assert_eq!(trunc(Op::I32TruncSatF64U, f64b(1e20)), Ok(0xFFFF_FFFF));
    assert_eq!(trunc(Op::I64TruncSatF64S, f64b(1e30)), Ok(i64::MAX as u64));
    let _ = (F32, F64);
}

#[test]
fn finished_fiber_buffers_are_reused_and_capacity_stays_zero() {
    let mut i = single(&[I64], &[I64], 4, |fb| {
        fb.ret(0);
    });
    let f1 = i.spawn("main", &[42]).unwrap();
    assert_eq!(i.resume(f1, &mut (), 100), Exit::Done);
    assert_eq!(i.results(f1), Some([42u64].as_slice()));
    assert_eq!(i.fiber_stack_capacity(f1), Some(0));
    assert_eq!(i.spare_regs.len(), 1);
    assert!(i.remove_fiber(f1));
    assert_eq!(i.spare_results.len(), 1);
    let ptr_regs = i.spare_regs[0].as_ptr();
    let ptr_results = i.spare_results[0].as_ptr();

    let f2 = i.spawn("main", &[99]).unwrap();
    assert_eq!(i.resume(f2, &mut (), 100), Exit::Done);
    assert_eq!(i.results(f2), Some([99u64].as_slice()));
    assert_eq!(i.fiber_stack_capacity(f2), Some(0));
    assert_eq!(i.spare_regs.len(), 1);
    assert_eq!(i.spare_regs[0].as_ptr(), ptr_regs);
    assert!(i.remove_fiber(f2));
    assert_eq!(i.spare_results.len(), 1);
    assert_eq!(i.spare_results[0].as_ptr(), ptr_results);
}

#[test]
fn memory_ops_in_code() {
    let mut i = single(&[], &[I64, I64, I64], 8, |fb| {
        fb.const_i64(0, 65535);
        fb.const_i32(1, 0x1234_5678);
        fb.store(Op::I32Store8, 1, 0, 0);
        fb.load(Op::I64Load8U, 2, 0, 0);
        fb.memory_size(3);
        fb.const_i64(4, 1);
        fb.memory_grow(4, 4); // old size 1
        fb.const_i64(5, 5);
        fb.memory_grow(5, 5); // fails: -1
        fb.load(Op::I32Load, 6, 0, 0); // 65535..65539 now valid after grow
        fb.ret(3);
    });
    let r = run_to_end(&mut i, "main", &[]).unwrap();
    assert_eq!(r, vec![1, 1, u64::MAX]);
    let mut i = single(&[], &[I32], 3, |fb| {
        fb.const_i64(0, 65533);
        fb.load(Op::I32Load, 1, 0, 0);
        fb.ret(1);
    });
    assert_eq!(run_to_end(&mut i, "main", &[]), Err(Trap::OutOfBounds));
}

#[test]
#[ignore]
fn bench_counting_loop() {
    let mut i = single(&[I32], &[I32], 4, |fb| {
        let l = fb.new_label();
        fb.const_i32(1, 0);
        fb.const_i32(2, 1);
        fb.bind(l);
        fb.op3(Op::I32Add, 1, 1, 2);
        fb.op3(Op::I32LtU, 3, 1, 0);
        fb.br_if(3, l);
        fb.ret(1);
    });
    let f = i.spawn("main", &[33_333_333]).unwrap();
    let t = std::time::Instant::now();
    let (e, n) = i.resume_units(f, &mut (), u64::MAX);
    let dt = t.elapsed();
    assert_eq!(e, Exit::Done);
    println!("{n} instructions, {:.3} ns/instruction", dt.as_nanos() as f64 / n as f64);
}

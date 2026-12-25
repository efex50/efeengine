//! Interpreter and host call benchmarks: `cargo bench -p efevm --bench vm [-- --check]`.

#![allow(clippy::unwrap_used, reason = "benchmark setup")]

mod support;

use efevm::{ApiType, Exit, FuncType, FunctionBuilder, HostFn, HostOk, HostRegistry, Instance, Limits, Module, ModuleBuilder, Op, ValType};
use support::{Bench, Limit};

/// `count(n)`: 3 instructions per iteration (add, compare, branch).
fn count_module() -> Module {
    let mut mb = ModuleBuilder::new();
    let mut f = FunctionBuilder::new(4);
    f.const_i64(1, 0);
    f.const_i64(2, 1);
    let lp = f.new_label();
    f.bind(lp);
    f.op3(Op::I64Add, 1, 1, 2);
    f.op3(Op::I64LtU, 3, 1, 0);
    f.br_if(3, lp);
    f.ret(1);
    let func = mb.add_func(FuncType::new([ValType::I64], [ValType::I64]), f);
    mb.export_func("run", func);
    mb.finish().unwrap()
}

/// `run(n)`: recursive fib, calls and returns.
fn fib_module() -> Module {
    let mut mb = ModuleBuilder::new();
    let fib = mb.declare_func(FuncType::new([ValType::I64], [ValType::I64]));
    let mut f = FunctionBuilder::new(6);
    let rec = f.new_label();
    f.const_i64(1, 2);
    f.op3(Op::I64GeU, 2, 0, 1);
    f.br_if(2, rec);
    f.ret(0);
    f.bind(rec);
    f.const_i64(1, 1);
    f.op3(Op::I64Sub, 3, 0, 1);
    f.call(fib, 3);
    f.const_i64(1, 2);
    f.op3(Op::I64Sub, 4, 0, 1);
    f.call(fib, 4);
    f.op3(Op::I64Add, 3, 3, 4);
    f.ret(3);
    mb.define(fib, f);
    mb.export_func("run", fib);
    mb.finish().unwrap()
}

/// `run(n)`: calls the host's `bench.add(i64, i64) -> i64` n times.
fn host_module(import_type: FuncType) -> Module {
    let mut mb = ModuleBuilder::new();
    let add = mb.import("bench", "add", import_type);
    let mut f = FunctionBuilder::new(8);
    f.const_i64(1, 0);
    f.const_i64(2, 1);
    let lp = f.new_label();
    f.bind(lp);
    f.mov(4, 1);
    f.mov(5, 2);
    f.call(add, 4);
    f.op3(Op::I64Add, 1, 1, 2);
    f.op3(Op::I64LtU, 3, 1, 0);
    f.br_if(3, lp);
    f.ret(4);
    let func = mb.add_func(FuncType::new([ValType::I64], [ValType::I64]), f);
    mb.export_func("run", func);
    mb.finish().unwrap()
}

/// Spawns `run(arg)`, resumes it `budget` units at a time, returns the units executed.
fn run(inst: &mut Instance<u64>, arg: u64, budget: u64) -> u64 {
    let fiber = inst.spawn("run", &[arg]).unwrap();
    let mut host = 0;
    let mut units = 0;
    loop {
        let (exit, n) = inst.resume_units(fiber, &mut host, budget);
        units += n;
        match exit {
            Exit::OutOfBudget => {}
            Exit::Done => break,
            other => panic!("unexpected {other:?}"),
        }
    }
    inst.remove_fiber(fiber);
    units
}

fn main() {
    let mut registry = HostRegistry::<u64>::new();
    registry.define_namespace("bench", 1, "bench", "Benchmark host functions.").unwrap();
    registry
        .register(
            HostFn::new("bench", "add").doc("a + b.").param("a", ApiType::I64).param("b", ApiType::I64).result("sum", ApiType::I64),
            |_c, a, r| {
                r.set_i64(0, a.i64(0)?.wrapping_add(a.i64(1)?))?;
                Ok(HostOk::Continue)
            },
        )
        .unwrap();
    let imports = registry.imports();
    let ty = FuncType::new([ValType::I64, ValType::I64], [ValType::I64]);
    let instance = |m: &Module| Instance::new(m, &imports, Limits::default()).unwrap();

    let mut bench = Bench::from_args();

    let mut count = instance(&count_module());
    let n = 1_000_000;
    let units = run(&mut count, n, u64::MAX);
    bench.case("interp: counting loop, per instr", units, Limit { allocs: 0.001, ratio: 10.0 }, || {
        run(&mut count, n, u64::MAX);
    });
    bench.case("interp: same, budget 10000", units, Limit { allocs: 0.001, ratio: 10.0 }, || {
        run(&mut count, n, 10_000);
    });

    let mut fib = instance(&fib_module());
    let units = run(&mut fib, 22, u64::MAX);
    bench.case("interp: recursive fib, per instr", units, Limit { allocs: 0.001, ratio: 25.0 }, || {
        run(&mut fib, 22, u64::MAX);
    });

    let mut host = instance(&host_module(ty));
    let calls = 200_000;
    // One iteration: a host call and five instructions of loop around it.
    bench.case("host call: i64, i64 -> i64", calls, Limit { allocs: 0.001, ratio: 200.0 }, || {
        run(&mut host, calls, u64::MAX);
    });

    bench.finish();
}

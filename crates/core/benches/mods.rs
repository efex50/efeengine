//! What a game with mods pays per frame and per package: dispatch into a mod's functions, host
//! calls from a mod, a call across mods, `.efmod` loading and the engine's type maps.
//! `cargo bench -p efeengine-core --bench mods [-- --check]`; harness and `--check` limits in
//! `crates/efevm/benches/support/mod.rs`. Headless: also builds with `--no-default-features`.

#![allow(clippy::unwrap_used, reason = "benchmark setup")]

#[path = "../../efevm/benches/support/mod.rs"]
mod support;

use std::collections::BTreeMap;
use std::hint::black_box;

use efeengine_core::ecs::{Resources, TypeRegistry, entity_to_bits};
use efeengine_core::efemod::{Manifest, Package, ReadLimits};
use efeengine_core::efevm::ValType::{F32, I64};
use efeengine_core::efevm::*;
use efeengine_core::mods::{LoadInput, ModOptions};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{LogLevel, Script};
use support::{Bench, Limit};

const DT: f64 = 1.0 / 60.0;

/// One thread: the numbers then neither depend on the core count nor on waking workers.
fn engine() -> Engine {
    Engine::with_config(EngineConfig { fixed_dt: DT, threads: Threads::Single, ..EngineConfig::headless() }).unwrap()
}

fn one_frame(e: &mut Engine) {
    e.run_frames(1, DT);
}

fn assert_no_errors(e: &Engine) {
    let errors: Vec<_> = e.scripting().log_lines().filter(|l| l.level != LogLevel::Info).map(|l| l.text.clone()).collect();
    assert!(errors.is_empty(), "the benchmarked scripts failed: {errors:?}");
}

/// `frame(dt)` that does nothing, and `step(entity, dt, state) -> state`.
fn idle_module() -> Module {
    let mut mb = ModuleBuilder::new();
    let mut f = FunctionBuilder::new(2);
    f.ret(0);
    let frame = mb.add_func(FuncType::new([F32], []), f);
    mb.export_func("frame", frame);
    let mut f = FunctionBuilder::new(4);
    f.ret(2);
    let step = mb.add_func(FuncType::new([I64, F32, I64], [I64]), f);
    mb.export_func("step", step);
    mb.finish().unwrap()
}

/// `frame(dt)` that calls `body` `n` times; `body` gets the builder and the import's index.
fn looping_module(e: &Engine, ns: &str, name: &str, n: i64, body: impl FnOnce(&mut FunctionBuilder, u32)) -> Module {
    let ty = e.api_index().function(ns, name).unwrap_or_else(|| panic!("{ns}.{name} is not in the index")).func_type();
    let mut mb = ModuleBuilder::new();
    let import = mb.import(ns, name, ty);
    mb.memory(1, None);
    let mut f = FunctionBuilder::new(16);
    f.const_i64(1, 0);
    f.const_i64(2, 1);
    f.const_i64(3, n);
    let lp = f.new_label();
    f.bind(lp);
    body(&mut f, import);
    f.op3(Op::I64Add, 1, 1, 2);
    f.op3(Op::I64LtU, 4, 1, 3);
    f.br_if(4, lp);
    f.ret(0);
    let frame = mb.add_func(FuncType::new([F32], []), f);
    mb.export_func("frame", frame);
    mb.finish().unwrap()
}

/// The provider mod: `add(a, b)`.
fn provider() -> Module {
    let mut mb = ModuleBuilder::new();
    mb.memory(1, None);
    let mut f = FunctionBuilder::new(4);
    f.op3(Op::I64Add, 2, 0, 1);
    f.ret(2);
    let add = mb.add_func(FuncType::new([I64, I64], [I64]), f);
    let provide = Provide {
        name: "add".into(),
        func: add,
        doc: "Add.".into(),
        params: vec![Param::new("a", ApiType::I64), Param::new("b", ApiType::I64)],
        results: vec![Param::new("sum", ApiType::I64)],
    };
    mb.interface(Interface { scratch: Some((1024, 4096)), provides: vec![provide], ..Default::default() });
    mb.finish().unwrap()
}

/// A package with `funcs` small functions and `asset` bytes of assets.
fn package(funcs: u32, asset: usize) -> Vec<u8> {
    let mut mb = ModuleBuilder::new();
    for i in 0..funcs {
        let mut f = FunctionBuilder::new(8);
        f.const_i64(1, i64::from(i));
        for _ in 0..30 {
            f.op3(Op::I64Add, 1, 1, 0);
        }
        f.ret(1);
        let id = mb.add_func(FuncType::new([I64], [I64]), f);
        mb.export_func(&format!("f{i}"), id);
    }
    // Not too compressible, so decompression is not free.
    let mut x = 0x2545_f491_4f6c_dd1d_u64;
    let bytes: Vec<u8> = (0..asset)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 60) as u8
        })
        .collect();
    let assets = BTreeMap::from([("data.bin".to_string(), bytes)]);
    let manifest = Manifest::new("bench", "1.0.0".parse().unwrap());
    Package::write(&manifest, &mb.finish().unwrap().encode(), &assets).unwrap()
}

fn dispatch(bench: &mut Bench) {
    // The engine's own cost of a frame: the floor under every number below.
    let mut e = engine();
    one_frame(&mut e);
    bench.case("frame: engine without scripts", 1, Limit { allocs: 17.0, ratio: f64::INFINITY }, || one_frame(&mut e));

    let idle = idle_module().encode();

    let mut e = engine();
    let entities = 10_000;
    for _ in 0..entities {
        e.world_mut().spawn((Transform::default(),));
    }
    one_frame(&mut e);
    bench.case("frame: per Transform entity", entities, Limit { allocs: 0.01, ratio: 200.0 }, || one_frame(&mut e));

    let mut e = engine();
    for i in 0..32 {
        e.load_module(&format!("m{i}"), &idle).unwrap();
    }
    one_frame(&mut e);
    bench.case("dispatch: frame() of 32 mods", 32, Limit { allocs: 10.0, ratio: 100_000.0 }, || one_frame(&mut e));
    assert_no_errors(&e);

    let mut e = engine();
    let module = e.load_module("m", &idle).unwrap();
    let entities = 1000;
    for _ in 0..entities {
        e.world_mut().spawn((Script::new(module, "step"),));
    }
    one_frame(&mut e);
    bench.case("dispatch: entity script", entities, Limit { allocs: 7.0, ratio: 1_100.0 }, || one_frame(&mut e));
    assert_no_errors(&e);
}

fn calls(bench: &mut Bench) {
    let n = 2000;

    let mut e = engine();
    let entity = e.world_mut().spawn((Transform::default(),));
    let component = TypeRegistry::id_of_name("Transform");
    let bits = entity_to_bits(entity);
    let m = looping_module(&e, "engine.world", "has", n, |f, has| {
        f.const_i64(5, bits as i64);
        f.const_i32(6, component as i32);
        f.call(has, 5);
    });
    e.load_module("has", &m.encode()).unwrap();
    one_frame(&mut e);
    bench.case("mod host call: engine.world.has", n as u64, Limit { allocs: 0.05, ratio: 300.0 }, || one_frame(&mut e));
    assert_no_errors(&e);

    let mut e = engine();
    e.load_mod(&provider().encode(), ModOptions::new("lib")).unwrap();
    let m = looping_module(&e, "lib", "add", n, |f, add| {
        f.mov(5, 1);
        f.mov(6, 2);
        f.call(add, 5);
    });
    e.load_mod(&m.encode(), ModOptions::new("user").allow("lib")).unwrap();
    one_frame(&mut e);
    bench.case("call across mods: add(i64, i64)", n as u64, Limit { allocs: 11.0, ratio: 1_600.0 }, || one_frame(&mut e));
    assert_no_errors(&e);
}

fn packages(bench: &mut Bench) {
    if !bench.runs("efmod") {
        return;
    }
    let bytes = package(200, 64 * 1024);
    bench.case("efmod: read (200 fns, 64 KiB)", 1, Limit { allocs: 1_900.0, ratio: 10_000_000.0 }, || {
        black_box(Package::read(&bytes, &ReadLimits::default()).unwrap());
    });
    // The engine keeps decoded packages: this is the reload and reload-of-a-save path.
    let mut e = engine();
    bench.case("efmod: load and unload (cached)", 1, Limit { allocs: 3_800.0, ratio: 1_600_000.0 }, || {
        let id = e.load_input(LoadInput::Package { label: "bench.efmod", bytes: &bytes }).unwrap().id();
        e.unload_module(id).unwrap();
    });
}

struct R<const N: usize>(u64);

/// The lookups a system makes through `Ctx`, in a map of 24 resources.
fn type_maps(bench: &mut Bench) {
    let mut res = Resources::new();
    macro_rules! insert {
        ($($n:literal)*) => { $( res.insert(R::<$n>($n)); )* };
    }
    insert!(0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23);
    let rounds = 100_000;
    bench.case("resource lookup by type", rounds * 4, Limit { allocs: 0.001, ratio: 90.0 }, || {
        let mut sum = 0;
        for _ in 0..rounds {
            let res = black_box(&res);
            sum += res.get::<R<0>>().unwrap().0 + res.get::<R<7>>().unwrap().0;
            sum += res.get::<R<13>>().unwrap().0 + res.get::<R<23>>().unwrap().0;
        }
        black_box(sum);
    });
}

fn main() {
    let mut bench = Bench::from_args();
    dispatch(&mut bench);
    calls(&mut bench);
    packages(&mut bench);
    type_maps(&mut bench);
    bench.finish();
}

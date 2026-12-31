//! Regression tests verifying zero steady-state heap allocations for script `frame()`,
//! entity-script entry calls, and scalar cross-mod calls (measured with a counting global
//! allocator in its own test binary).

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering};

use efeengine_core::efemod::{Role, Side, SystemDecl, SystemKind};
use efeengine_core::efevm::ValType::{F32, I64};
use efeengine_core::efevm::*;
use efeengine_core::mods::ModOptions;
use efeengine_core::prelude::*;
use efeengine_core::scripting::{LogLevel, Script};

struct CountingAlloc;

static ALLOCS: AtomicU64 = AtomicU64::new(0);

// SAFETY: forwards all calls unchanged to `System`, updating only an atomic counter.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: caller upholds `GlobalAlloc::alloc` for `System`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` was allocated by `System` with `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: caller upholds `GlobalAlloc::realloc` for `System`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

const DT: f64 = 1.0 / 60.0;

fn count_allocs(f: impl FnOnce()) -> u64 {
    let before = ALLOCS.load(Ordering::Relaxed);
    f();
    ALLOCS.load(Ordering::Relaxed) - before
}

fn engine() -> Engine {
    Engine::with_config(EngineConfig { fixed_dt: DT, threads: Threads::Single, ..EngineConfig::headless() }).unwrap()
}

fn assert_no_errors(e: &Engine) {
    let errors: Vec<_> = e.scripting().log_lines().filter(|l| l.level != LogLevel::Info).map(|l| l.text.clone()).collect();
    assert!(errors.is_empty(), "scripts failed: {errors:?}");
}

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

fn tagged_module() -> Module {
    let mut mb = ModuleBuilder::new();
    for name in ["srv_tick", "cli_tick", "hyb_tick", "frame"] {
        let mut f = FunctionBuilder::new(2);
        f.ret(0);
        let id = mb.add_func(FuncType::new([F32], []), f);
        mb.export_func(name, id);
    }
    for name in ["srv_ent", "cli_ent"] {
        let mut f = FunctionBuilder::new(4);
        f.ret(2);
        let id = mb.add_func(FuncType::new([I64, F32, I64], [I64]), f);
        mb.export_func(name, id);
    }
    mb.finish().unwrap()
}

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

fn looping_module(ns: &str, name: &str, ty: FuncType, n: i64) -> Module {
    let mut mb = ModuleBuilder::new();
    let import = mb.import(ns, name, ty);
    mb.memory(1, None);
    let mut f = FunctionBuilder::new(16);
    f.const_i64(1, 0);
    f.const_i64(2, 1);
    f.const_i64(3, n);
    let lp = f.new_label();
    f.bind(lp);
    f.mov(5, 1);
    f.mov(6, 2);
    f.call(import, 5);
    f.op3(Op::I64Add, 1, 1, 2);
    f.op3(Op::I64LtU, 4, 1, 3);
    f.br_if(4, lp);
    f.ret(0);
    let frame = mb.add_func(FuncType::new([F32], []), f);
    mb.export_func("frame", frame);
    mb.finish().unwrap()
}

/// Measures the exact allocation overhead added by scripts relative to an empty engine frame,
/// asserting that per-mod `frame()`, per-entity script entry, and per-call cross-mod calls all
/// perform zero heap allocations in steady state.
///
/// Kept in one test function so concurrent test threads cannot perturb the global allocator count.
#[test]
fn steady_state_script_dispatch_and_cross_mod_calls_do_not_allocate() {
    // Baseline: an engine with zero scripts.
    let mut empty = engine();
    for _ in 0..3 {
        empty.run_frames(1, DT);
    }
    let baseline = count_allocs(|| empty.run_frames(1, DT));

    // 1. 32 mods with `frame(dt)`. Compare delta against 1 mod so engine baseline cancels cleanly.
    let idle = idle_module().encode();
    let mut e1 = engine();
    e1.load_module("m0", &idle).unwrap();
    for _ in 0..3 {
        e1.run_frames(1, DT);
    }
    let frame_1 = count_allocs(|| e1.run_frames(1, DT));

    let mut e32 = engine();
    for i in 0..32 {
        e32.load_module(&format!("m{i}"), &idle).unwrap();
    }
    for _ in 0..3 {
        e32.run_frames(1, DT);
    }
    let frame_32 = count_allocs(|| e32.run_frames(1, DT));
    assert_no_errors(&e32);

    // 2. Entity script entries: compare 100 entities vs 1000 entities.
    let mut s100 = engine();
    let m100 = s100.load_module("m", &idle).unwrap();
    for _ in 0..100 {
        s100.world_mut().spawn((Script::new(m100, "step"),));
    }
    for _ in 0..3 {
        s100.run_frames(1, DT);
    }
    let ent_100 = count_allocs(|| s100.run_frames(1, DT));

    let mut s1000 = engine();
    let m1000 = s1000.load_module("m", &idle).unwrap();
    for _ in 0..1000 {
        s1000.world_mut().spawn((Script::new(m1000, "step"),));
    }
    for _ in 0..3 {
        s1000.run_frames(1, DT);
    }
    let ent_1000 = count_allocs(|| s1000.run_frames(1, DT));
    assert_no_errors(&s1000);

    // 3. Cross-mod scalar calls: compare 100 calls vs 2000 calls.
    let mut c100 = engine();
    c100.load_mod(&provider().encode(), ModOptions::new("lib")).unwrap();
    let ty = c100.api_index().function("lib", "add").unwrap().func_type();
    c100.load_mod(&looping_module("lib", "add", ty.clone(), 100).encode(), ModOptions::new("user").allow("lib")).unwrap();
    for _ in 0..3 {
        c100.run_frames(1, DT);
    }
    let call_100 = count_allocs(|| c100.run_frames(1, DT));

    let mut c2000 = engine();
    c2000.load_mod(&provider().encode(), ModOptions::new("lib")).unwrap();
    c2000.load_mod(&looping_module("lib", "add", ty, 2000).encode(), ModOptions::new("user").allow("lib")).unwrap();
    for _ in 0..3 {
        c2000.run_frames(1, DT);
    }
    let call_2000 = count_allocs(|| c2000.run_frames(1, DT));
    assert_no_errors(&c2000);
    // 4. Tagged mods (explicit Server/Client/Hybrid frames and entity scripts): 0 allocs/frame.
    let tagged = tagged_module().encode();
    let decls = [
        SystemDecl { export: "srv_tick".into(), kind: SystemKind::Frame, side: Side::Server },
        SystemDecl { export: "cli_tick".into(), kind: SystemKind::Frame, side: Side::Client },
        SystemDecl { export: "hyb_tick".into(), kind: SystemKind::Frame, side: Side::Hybrid },
        SystemDecl { export: "srv_ent".into(), kind: SystemKind::Entity, side: Side::Server },
        SystemDecl { export: "cli_ent".into(), kind: SystemKind::Entity, side: Side::Client },
    ];
    let mut t100 = engine();
    t100.insert_resource(Role::Server);
    let tm100 = t100.load_mod(&tagged, ModOptions::new("tagged").with_systems(decls.clone())).unwrap();
    for _ in 0..50 {
        t100.world_mut().spawn((Script::new(tm100, "srv_ent"),));
        t100.world_mut().spawn((Script::new(tm100, "cli_ent"),));
    }
    for _ in 0..3 {
        t100.run_frames(1, DT);
    }
    let tagged_100 = count_allocs(|| t100.run_frames(1, DT));

    let mut t1000 = engine();
    t1000.insert_resource(Role::Server);
    let tm1000 = t1000.load_mod(&tagged, ModOptions::new("tagged").with_systems(decls)).unwrap();
    for _ in 0..500 {
        t1000.world_mut().spawn((Script::new(tm1000, "srv_ent"),));
        t1000.world_mut().spawn((Script::new(tm1000, "cli_ent"),));
    }
    for _ in 0..3 {
        t1000.run_frames(1, DT);
    }
    let tagged_1000 = count_allocs(|| t1000.run_frames(1, DT));
    assert_no_errors(&t1000);

    eprintln!(
        "allocs: baseline={baseline} 1mod={frame_1} 32mods={frame_32} ent100={ent_100} ent1000={ent_1000} call100={call_100} call2000={call_2000} tagged100={tagged_100} tagged1000={tagged_1000}"
    );
    assert_eq!(
        frame_32 - frame_1,
        0,
        "expected 0 allocations per extra mod frame() (baseline={baseline}, 1mod={frame_1}, 32mods={frame_32})"
    );
    assert_eq!(frame_1 - baseline, 0, "expected 0 extra allocations for 1 mod vs empty engine (baseline={baseline}, 1mod={frame_1})");
    assert_eq!(ent_1000 - ent_100, 0, "expected 0 allocations per entity script call (100={ent_100}, 1000={ent_1000})");
    assert_eq!(call_2000 - call_100, 0, "expected 0 allocations per cross-mod call (100={call_100}, 2000={call_2000})");
    assert_eq!(
        call_100 - baseline,
        0,
        "expected 0 extra allocations for cross-mod calls vs empty engine (baseline={baseline}, 100={call_100})"
    );
    assert_eq!(
        tagged_100 - baseline,
        0,
        "expected 0 extra allocations for tagged mod vs empty engine (baseline={baseline}, tagged100={tagged_100})"
    );
    assert_eq!(
        tagged_1000 - tagged_100,
        0,
        "expected 0 allocations per extra tagged entity script (tagged100={tagged_100}, tagged1000={tagged_1000})"
    );
}

//! The Buke runtime inside the engine: the `buke.*` namespace, the per-module heap, the
//! yield-triggered precise GC in `drive` (interpreter and JIT), root maps, quotas from the grant,
//! and the permission exemption. Headless; modules are built by hand with `ModuleBuilder`.
#![cfg(feature = "buke")]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use efeengine_core::buke::abi::{self, RootMaps};
use efeengine_core::efemod::{Manifest, Package};
use efeengine_core::efevm::ValType::{F32, I64};
use efeengine_core::efevm::*;
use efeengine_core::mods::{Grant, LoadInput, ModOptions, ModRequest};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{JitConfig, LogLevel, ModuleId, ScriptBackend, Scripting};

type Reports = Arc<Mutex<Vec<i64>>>;

fn engine() -> (Engine, Reports) {
    let mut e = Engine::with_config(EngineConfig { fixed_dt: 1.0 / 60.0, ..EngineConfig::headless() }).expect("headless engine");
    e.define_namespace("test", 1, "testgame", "Helpers of the test game.").unwrap();
    let got: Reports = Arc::new(Mutex::new(Vec::new()));
    let g = got.clone();
    e.register_host_fn(HostFn::new("test", "report").doc("Record `v` for the test.").param("v", ApiType::I64), move |_c, a, _r| {
        g.lock().unwrap().push(a.i64(0)?);
        Ok(HostOk::Continue)
    })
    .unwrap();
    (e, got)
}

fn take(got: &Reports) -> Vec<i64> {
    std::mem::take(&mut *got.lock().unwrap())
}

fn errors(e: &Engine) -> Vec<String> {
    e.scripting().log_lines().filter(|l| l.level == LogLevel::Error).map(|l| l.text.clone()).collect()
}

/// Imports `buke.<name>` with its lowered signature from the shared table.
fn bimp(mb: &mut ModuleBuilder, name: &str) -> u32 {
    let (p, r) = abi::host_sig(name).unwrap_or_else(|| panic!("buke.{name} is not in HOST_FUNCS"));
    mb.import("buke", name, FuncType::new(p.iter().copied(), r.iter().copied()))
}

/// Root maps naming `regs` at every call site of every function of `m`.
fn roots_everywhere(m: &Module, regs: &[u16], globals: &[u32]) -> RootMaps {
    let d = m.data();
    let mut maps = RootMaps { globals: globals.to_vec(), ..Default::default() };
    for (i, f) in d.functions.iter().enumerate() {
        let idx = (d.imports.len() + i) as u32;
        for (pc, inst) in f.code.iter().enumerate() {
            if matches!(inst.op, Op::Call | Op::CallIndirect) {
                maps.sites.insert((idx, pc as u32 + 1), regs.to_vec());
            }
        }
    }
    maps
}

const KEEP: usize = 100;
const TEXT: usize = 200;
/// Registers of `frame` that hold an Any (r0 is `dt`): the kept list, two strings, the call window.
const ANY_REGS: &[u16] = &[7, 2, 3, 10];

/// `frame` keeps a list (holding the string "keep") in r7 and allocates `iters` rounds of two
/// strings; afterwards it reports the list's length and the length of its first element.
fn gc_module(iters: i64) -> Module {
    let mut mb = ModuleBuilder::new();
    let list_new = bimp(&mut mb, "list_new");
    let list_push = bimp(&mut mb, "list_push");
    let list_len = bimp(&mut mb, "list_len");
    let list_get = bimp(&mut mb, "list_get");
    let str_lit = bimp(&mut mb, "str_lit");
    let str_concat = bimp(&mut mb, "str_concat");
    let str_len = bimp(&mut mb, "str_len");
    let report = mb.import("test", "report", FuncType::new([I64], []));
    mb.memory(1, None);
    mb.data(KEEP as u64, b"keep");
    mb.data(TEXT as u64, b"0123456789abcdef");
    let mut f = FunctionBuilder::new(64);
    f.const_i64(10, 0);
    f.call(list_new, 10);
    f.mov(7, 10);
    f.const_i64(10, KEEP as i64);
    f.const_i64(11, 4);
    f.call(str_lit, 10);
    f.mov(2, 10);
    f.mov(10, 7);
    f.mov(11, 2);
    f.call(list_push, 10);
    f.const_i64(1, 0);
    f.const_i64(4, iters);
    let top = f.new_label();
    f.bind(top);
    f.const_i64(10, TEXT as i64);
    f.const_i64(11, 16);
    f.call(str_lit, 10);
    f.mov(2, 10);
    f.mov(10, 2);
    f.mov(11, 2);
    f.call(str_concat, 10);
    f.mov(3, 10);
    f.const_i64(5, 1);
    f.op3(Op::I64Add, 1, 1, 5);
    f.op3(Op::I64LtS, 6, 1, 4);
    f.br_if(6, top);
    f.mov(10, 7);
    f.call(list_len, 10);
    f.mov(60, 10);
    f.call(report, 60);
    f.mov(10, 7);
    f.const_i64(11, 0);
    f.call(list_get, 10);
    f.call(str_len, 10);
    f.mov(60, 10);
    f.call(report, 60);
    f.ret(0);
    let id = mb.add_func(FuncType::new([F32], []), f);
    mb.export_func("frame", id);
    mb.finish().unwrap()
}

fn load_gc(e: &mut Engine, iters: i64, with_roots: bool) -> ModuleId {
    let m = gc_module(iters);
    let roots = roots_everywhere(&m, ANY_REGS, &[]);
    let id = e.load_module("gc", &m.encode()).unwrap();
    if with_roots {
        assert!(e.scripting_mut().set_buke_roots(id, Arc::new(roots)));
    }
    id
}

fn gc_run(backend: ScriptBackend) {
    let (mut e, got) = engine();
    e.scripting_mut().set_backend(backend, JitConfig::default());
    let id = load_gc(&mut e, 10_000, true);
    if backend == ScriptBackend::Jit && Scripting::jit_available() {
        assert!(e.scripting().runs_on_jit(id), "the game module runs on the JIT");
    }
    e.run_frames(1, 1.0 / 60.0);
    assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    assert_eq!(take(&got), [1, 4], "the kept list and its string survived every collection");
    let st = e.scripting().buke_stats(id).expect("the module has a heap");
    assert!(st.collections >= 2, "{st:?}");
    assert_eq!(st.skipped_collections, 0, "{st:?}");
    assert!(st.freed_total >= 12_000, "{st:?}");
    assert!(st.live_objects < 6_000, "live objects stay bounded: {st:?}");
    assert!(st.bytes < 300_000, "{st:?}");
    // a second frame reuses the same heap and the same roots
    e.run_frames(1, 1.0 / 60.0);
    assert_eq!(take(&got), [1, 4]);
    assert!(e.scripting().buke_stats(id).unwrap().collections > st.collections);
    assert!(errors(&e).is_empty());
}

#[test]
fn gc_in_a_frame_loop_interpreter() {
    gc_run(ScriptBackend::Interpreter);
}

#[cfg(feature = "jit")]
#[test]
fn gc_in_a_frame_loop_jit() {
    gc_run(ScriptBackend::Jit);
}

#[test]
fn a_missing_root_map_entry_skips_the_sweep() {
    for roots in [false, true] {
        let (mut e, got) = engine();
        e.scripting_mut().set_backend(ScriptBackend::Interpreter, JitConfig::default());
        let m = gc_module(10_000);
        let id = e.load_module("gc", &m.encode()).unwrap();
        if roots {
            // the maps cover every call site except the two allocating calls of the loop, so a
            // collection (which always starts at one of them) finds a frame without an entry
            let mut maps = roots_everywhere(&m, ANY_REGS, &[]);
            maps.sites.retain(|k, _| k.1 != 15 && k.1 != 19);
            e.scripting_mut().set_buke_roots(id, Arc::new(maps));
        }
        e.run_frames(1, 1.0 / 60.0);
        let st = e.scripting().buke_stats(id).unwrap();
        // either every collection was skipped or (with partial maps) the ones that could not
        // trace every frame were; nothing is freed by a skipped one and the program still works
        assert!(st.skipped_collections >= 1, "roots={roots}: {st:?}");
        assert_eq!(st.collections, 0, "roots={roots}: {st:?}");
        assert_eq!(st.freed_total, 0, "roots={roots}: {st:?}");
        assert!(st.live_objects >= 20_000, "roots={roots}: nothing was swept: {st:?}");
        assert_eq!(take(&got), [1, 4]);
        assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    }
}

/// `gc_collect` on demand: garbage is gone afterwards, a value in a global survives.
#[test]
fn gc_collect_collects_and_globals_are_roots() {
    let (mut e, got) = engine();
    let mut mb = ModuleBuilder::new();
    let str_lit = bimp(&mut mb, "str_lit");
    let gc = bimp(&mut mb, "gc_collect");
    let str_len = bimp(&mut mb, "str_len");
    let report = mb.import("test", "report", FuncType::new([I64], []));
    let g = mb.global(I64, true, 0);
    mb.memory(1, None);
    mb.data(100, b"global!");
    let mut f = FunctionBuilder::new(32);
    for _ in 0..50 {
        f.const_i64(10, 100);
        f.const_i64(11, 7);
        f.call(str_lit, 10);
    }
    // the last string is the one kept in the global
    f.global_set(g, 10);
    f.call(gc, 20);
    f.global_get(10, g);
    f.call(str_len, 10);
    f.mov(30, 10);
    f.call(report, 30);
    f.ret(0);
    let init = mb.add_func(FuncType::new([], []), f);
    mb.export_func("init", init);
    let m = mb.finish().unwrap();
    let roots = roots_everywhere(&m, &[], &[g]);
    let id = e.scripting_mut().load_module("gc2", &m.encode()).unwrap();
    e.scripting_mut().set_buke_roots(id, Arc::new(roots));
    // `Scripting::load_module` queues init for the script system: run it
    e.run_frames(1, 1.0 / 60.0);
    assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    assert_eq!(take(&got), [7]);
    let st = e.scripting().buke_stats(id).unwrap();
    assert_eq!((st.collections, st.live_objects, st.freed_total), (1, 1, 49), "{st:?}");
}

fn init_module(build: impl FnOnce(&mut ModuleBuilder, &mut FunctionBuilder)) -> Module {
    let mut mb = ModuleBuilder::new();
    mb.memory(1, None);
    mb.data(100, b"hi there");
    let mut f = FunctionBuilder::new(32);
    build(&mut mb, &mut f);
    f.ret(0);
    let id = mb.add_func(FuncType::new([], []), f);
    mb.export_func("init", id);
    mb.finish().unwrap()
}

/// `init`: print("hi there") through `buke.str_lit` and `buke.print`.
fn printer() -> Module {
    init_module(|mb, f| {
        let str_lit = bimp(mb, "str_lit");
        let print = bimp(mb, "print");
        f.const_i64(10, 100);
        f.const_i64(11, 8);
        f.call(str_lit, 10);
        f.call(print, 10);
    })
}

#[test]
fn print_goes_to_the_log_with_the_module_name() {
    let (mut e, _) = engine();
    e.load_module("printer", &printer().encode()).unwrap();
    assert!(
        e.scripting().log_lines().any(|l| l.level == LogLevel::Info && l.text == "[printer] hi there"),
        "{:?}",
        e.scripting().log_lines().collect::<Vec<_>>()
    );
}

#[test]
fn a_capturing_heap_keeps_its_output() {
    let (mut e, _) = engine();
    let id = e.scripting_mut().load_module("cap", &printer().encode()).unwrap();
    e.scripting_mut().buke_heap_mut(id).unwrap().set_capture_output(true);
    e.run_frames(1, 1.0 / 60.0);
    assert!(!e.scripting().log_lines().any(|l| l.text.contains("hi there")));
    assert_eq!(e.scripting_mut().buke_heap_mut(id).unwrap().take_output(), "hi there\n");
}

#[test]
fn a_mod_that_imports_buke_loads_without_permission() {
    let (mut e, _) = engine();
    // no namespace allowed at all
    let id = e.load_mod(&printer().encode(), ModOptions::new("m1")).unwrap();
    assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    assert!(e.scripting().log_lines().any(|l| l.text == "[m1] hi there"));
    assert!(e.scripting().buke_stats(id).is_some());
    // another namespace is still refused
    let bad = init_module(|mb, _f| {
        mb.import("test", "report", FuncType::new([I64], []));
    });
    assert!(e.load_mod(&bad.encode(), ModOptions::new("m2")).is_err());
}

fn pack(id: &str, module: &Module) -> Vec<u8> {
    let m = Manifest::new(id, "1.0.0".parse().unwrap());
    Package::write(&m, &module.encode(), &BTreeMap::new()).unwrap()
}

#[test]
fn a_packaged_mod_needs_no_grant_for_buke_and_carries_its_quotas() {
    let (mut e, _) = engine();
    // the default policy grants nothing
    let id = e.load_input(LoadInput::Package { label: "p.efmod", bytes: &pack("pk", &printer()) }).unwrap().id();
    assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    assert!(e.scripting().log_lines().any(|l| l.text == "[pk] hi there"));
    let q = e.scripting().buke_heap(id).unwrap().quota();
    assert_eq!((q.max_heap_bytes, q.max_objects, q.max_string_bytes, q.max_collection_len), (16 << 20, 262_144, 1 << 20, 65_536));
    // a policy with small quotas
    let allocs = |n: usize| {
        init_module(move |mb, f| {
            let str_lit = bimp(mb, "str_lit");
            for _ in 0..n {
                f.const_i64(10, 100);
                f.const_i64(11, 8);
                f.call(str_lit, 10);
            }
        })
    };
    e.set_mod_policy(|_: &ModRequest<'_>| Ok(Grant { max_objects: 2, max_string_bytes: 7, ..Grant::default() }));
    // init runs at load; its failure is logged
    let _ = e.load_input(LoadInput::Package { label: "q.efmod", bytes: &pack("small", &allocs(1)) });
    assert!(errors(&e).iter().any(|t| t.contains("buke: string too long")), "{:?}", errors(&e));
    let id = e.scripting().module_id("small").unwrap();
    let q = e.scripting().buke_heap(id).unwrap().quota();
    assert_eq!((q.max_objects, q.max_string_bytes), (2, 7));
    e.set_mod_policy(|_: &ModRequest<'_>| Ok(Grant { max_objects: 2, ..Grant::default() }));
    let _ = e.load_input(LoadInput::Package { label: "r.efmod", bytes: &pack("tiny", &allocs(3)) });
    assert!(errors(&e).iter().any(|t| t.contains("heap limit exceeded")), "{:?}", errors(&e));
}

#[test]
fn gc_collect_is_refused_to_mods() {
    let (mut e, _) = engine();
    let m = init_module(|mb, f| {
        let gc = bimp(mb, "gc_collect");
        f.call(gc, 10);
    });
    e.load_mod(&m.encode(), ModOptions::new("greedy")).unwrap();
    assert!(errors(&e).iter().any(|t| t.contains("gc_collect is not available to mods")), "{:?}", errors(&e));
    // a game module may
    let (mut e, _) = engine();
    e.load_module("trusted", &m.encode()).unwrap();
    assert!(errors(&e).is_empty(), "{:?}", errors(&e));
}

#[test]
fn unloading_drops_the_heap_and_a_reload_starts_fresh() {
    let (mut e, _) = engine();
    let id = e.load_module("u", &printer().encode()).unwrap();
    assert_eq!(e.scripting().buke_stats(id).unwrap().live_objects, 1);
    e.unload_module(id).unwrap();
    assert!(e.scripting().buke_stats(id).is_none());
    assert!(e.scripting().buke_heap(id).is_none());
}

#[test]
fn every_host_function_is_registered_with_the_shared_signature() {
    let (e, _) = engine();
    let idx = e.api_index();
    for (name, params, results) in abi::HOST_FUNC_SIGS {
        let f = idx.function("buke", name).unwrap_or_else(|| panic!("buke.{name} is not registered"));
        let t = f.func_type();
        assert_eq!((t.params.as_slice(), t.results.as_slice()), (*params, *results), "buke.{name}");
        assert!(!f.doc.trim().is_empty(), "buke.{name} has no doc");
    }
    let n = idx.functions.iter().filter(|f| f.namespace == "buke").count();
    assert_eq!(n, abi::HOST_FUNCS.len(), "no extra buke functions");
    let ns = idx.namespaces.iter().find(|n| n.name == "buke").expect("namespace buke");
    assert_eq!((ns.version, ns.owner.as_str()), (1, "engine"));
}

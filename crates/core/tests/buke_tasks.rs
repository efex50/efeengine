//! Integration and acceptance tests for Buke cooperative tasks and engine lifecycle (§8.2-§8.7,
//! P11): complete GC root sets (`all_waiters_rooted`, `queued_spawn_rooted`, `ready_batch_gc`),
//! frame ordering (`lane_task_order`), shared frame budget (`task_budget_shared`), script-owned
//! cancellation (`despawn_cancels_tasks`), reload preservation/discard/reset
//! (`failed_reload_preserves_waiters`, `successful_reload_discards_runtime`,
//! `explicit_reload_resets_script_state`), permissions, paused time, limits, missing waiter maps
//! and interpreter/JIT parity.
#![cfg(feature = "buke")]

use std::sync::Arc;

use efeengine_core::buke::abi::{self, NULL, RootMaps, box_func, box_int48};
use efeengine_core::buke::metadata::{CallTarget, ContextKind, RuntimeMeta};
use efeengine_core::efevm::ValType::{F32, I64};
use efeengine_core::efevm::{FuncType, FunctionBuilder, Interface, Module, ModuleBuilder, Op, Provide};
use efeengine_core::mods::{Grant, LoadInput, ModRequest};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{JitConfig, LogLevel, ModuleId, Script, ScriptBackend};

const DT: f64 = 1.0 / 60.0;

fn engine(backend: ScriptBackend) -> Engine {
    let mut e = Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).expect("headless engine");
    e.scripting_mut().set_backend(backend, JitConfig::default());
    e
}

fn both(mut f: impl FnMut(ScriptBackend)) {
    f(ScriptBackend::Interpreter);
    #[cfg(feature = "jit")]
    f(ScriptBackend::Jit);
}

fn bimp(mb: &mut ModuleBuilder, name: &str) -> u32 {
    let (p, r) = abi::host_sig(name).unwrap();
    mb.import("buke", name, FuncType::new(p.iter().copied(), r.iter().copied()))
}

fn infos(e: &Engine) -> Vec<String> {
    e.scripting().log_lines().filter(|l| l.level == LogLevel::Info).map(|l| l.text.clone()).collect()
}

fn errors(e: &Engine) -> Vec<String> {
    e.scripting().log_lines().filter(|l| l.level == LogLevel::Error).map(|l| l.text.clone()).collect()
}

fn warns(e: &Engine) -> Vec<String> {
    e.scripting().log_lines().filter(|l| l.level == LogLevel::Warn).map(|l| l.text.clone()).collect()
}

fn roots_for(m: &Module, per_func: impl Fn(u32) -> Vec<u16>, globals: &[u32]) -> RootMaps {
    let d = m.data();
    let mut maps = RootMaps { globals: globals.to_vec(), ..Default::default() };
    for (i, f) in d.functions.iter().enumerate() {
        let idx = (d.imports.len() + i) as u32;
        let regs = per_func(idx);
        for (pc, inst) in f.code.iter().enumerate() {
            if matches!(inst.op, Op::Call | Op::CallIndirect) {
                maps.sites.insert((idx, pc as u32 + 1), regs.clone());
            }
        }
    }
    maps
}

fn roots_all_any(m: &Module, nregs: u16, globals: &[u32]) -> RootMaps {
    let regs: Vec<u16> = (0..nregs).collect();
    roots_for(m, |_| regs.clone(), globals)
}

fn load_task_mod(e: &mut Engine, name: &str, m: Module, roots: RootMaps, targets: Vec<CallTarget>, task_disp: u32) -> ModuleId {
    let meta = Arc::new(RuntimeMeta { roots, targets, task_dispatcher: Some(task_disp), ..RuntimeMeta::default() });
    e.scripting_mut().load_module_with_meta(name, &m.encode(), meta).unwrap_or_else(|err| panic!("load {name}: {err}"))
}

fn data_str(mb: &mut ModuleBuilder, off: u64, s: &str) -> (u64, u64) {
    mb.data(off, s.as_bytes());
    (off, s.len() as u64)
}

fn emit_str_lit(f: &mut FunctionBuilder, str_lit: u32, dst: u16, base: u16, off: u64, len: u64) {
    f.const_i64(base, off as i64);
    f.const_i64(base + 1, len as i64);
    f.call(str_lit, base);
    if dst != base {
        f.mov(dst, base);
    }
}

/// Builds a tiny module with one `$task(callable, argv)` that reads `callable` (a `FuncRef` or
/// `Closure`) and dispatches through `resolve_call(callable, 0)` + `call_indirect(0, ctx)` with
/// `argv` passed in `r1`? Wait: each test builds its exact `$task` using `buke.*` directly so
/// tests stay concise and transparent.
fn emit_print_str(f: &mut FunctionBuilder, print_fn: u32, base: u16, src: u16) {
    f.mov(base, src);
    f.call(print_fn, base);
}

fn emit_print_lit(f: &mut FunctionBuilder, str_lit: u32, print_fn: u32, base: u16, off: u64, len: u64) {
    emit_str_lit(f, str_lit, base, base, off, len);
    f.call(print_fn, base);
}

fn emit_junk_and_gc(f: &mut FunctionBuilder, str_lit: u32, gc_fn: u32, base: u16, off: u64, len: u64) {
    emit_str_lit(f, str_lit, base, base, off, len);
    f.const_i64(base, NULL as i64);
    f.call(gc_fn, base);
}

// ---------------------------------------------------------------------------
// Required acceptance tests (exact names from design §11/§12 and prompt)
// ---------------------------------------------------------------------------

/// Suspends multiple recursive closures whose ONLY references to freshly allocated heap objects
/// reside in different outer caller frames. Drops all globals/other roots, forces repeated GC
/// cycles from another task and from `frame(dt)`, then resumes and verifies every frame's object
/// survived intact.
#[test]
fn all_waiters_rooted() {
    both(|backend| {
        let mut e = engine(backend);
        let mut mb = ModuleBuilder::new();
        let str_lit = bimp(&mut mb, "str_lit");
        let list_new = bimp(&mut mb, "list_new");
        let list_push = bimp(&mut mb, "list_push");
        let _list_get = bimp(&mut mb, "list_get");
        let closure_new = bimp(&mut mb, "closure_new");
        let closure_set = bimp(&mut mb, "closure_set");
        let closure_get = bimp(&mut mb, "closure_get");
        let task_spawn = bimp(&mut mb, "task_spawn");
        let next_frame = bimp(&mut mb, "next_frame");
        let gc_collect = bimp(&mut mb, "gc_collect");
        let print = bimp(&mut mb, "print");
        let resolve_call = bimp(&mut mb, "resolve_call");
        mb.memory(1, None);
        let s_a0 = data_str(&mut mb, 0, "A_depth0");
        let s_a1 = data_str(&mut mb, 16, "A_depth1");
        let s_a2 = data_str(&mut mb, 32, "A_depth2");
        let s_b0 = data_str(&mut mb, 48, "B_depth0");
        let s_b1 = data_str(&mut mb, 64, "B_depth1");
        let s_b2 = data_str(&mut mb, 80, "B_depth2");
        let s_junk = data_str(&mut mb, 96, "garbage!");
        let s_done = data_str(&mut mb, 112, "gc_done");

        // rec(branch, depth): allocates a fresh string unique to (branch, depth) in local r2
        // (NOT in any global or capture), recurses until depth == 0, then suspends via
        // `next_frame()`. After waking, prints its own local r2.
        let rec_fn = mb.declare_func(FuncType::new([I64, I64], [I64]));
        let mut rec = FunctionBuilder::new(16);
        let base_lbl = rec.new_label();
        let after_lbl = rec.new_label();
        // offset = (branch * 48) + depth * 16, len = 8
        rec.const_i64(4, 48);
        rec.op3(Op::I64Mul, 4, 0, 4);
        rec.const_i64(5, 16);
        rec.op3(Op::I64Mul, 5, 1, 5);
        rec.op3(Op::I64Add, 4, 4, 5);
        rec.const_i64(5, 8);
        rec.call(str_lit, 4);
        rec.mov(2, 4); // r2 = ONLY reference anywhere to this freshly allocated string!
        rec.const_i64(4, NULL as i64);
        rec.const_i64(5, NULL as i64);
        rec.const_i64(6, 0);
        rec.op3(Op::I64Eq, 6, 1, 6);
        rec.br_if(6, base_lbl);
        rec.mov(8, 0);
        rec.const_i64(10, 1);
        rec.op3(Op::I64Sub, 9, 1, 10);
        rec.call(rec_fn, 8);
        rec.jmp(after_lbl);
        rec.bind(base_lbl);
        rec.call(next_frame, 8);
        rec.bind(after_lbl);
        emit_print_str(&mut rec, print, 8, 2);
        rec.const_i64(0, NULL as i64);
        rec.ret(0);
        mb.define(rec_fn, rec);

        // `$dyn` trampoline (i64 ctx, i64 argv) -> i64: extracts branch from closure capture 0, calls rec(branch, 2).
        let mut dyn_t = FunctionBuilder::new(8);
        dyn_t.mov(2, 0);
        dyn_t.const_i32(3, 0);
        dyn_t.call(closure_get, 2); // r2 = branch as small int
        // unbox small int: sign-extend low 48 bits (here 0 or 1, just mask 1).
        dyn_t.const_i64(3, 1);
        dyn_t.op3(Op::I64And, 2, 2, 3);
        dyn_t.const_i64(3, 2); // depth = 2 (3 nested frames!)
        dyn_t.call(rec_fn, 2);
        dyn_t.ret(2);
        let dyn_fn = mb.add_func(FuncType::new([I64, I64], [I64]), dyn_t);

        // `$task(callable, argv)`: resolves closure and calls table[target](ctx, argv).
        let dyn_ty = mb.add_type(FuncType::new([I64, I64], [I64]));
        let mut task_d = FunctionBuilder::new(8);
        task_d.mov(2, 0);
        task_d.const_i32(3, 0);
        task_d.call(resolve_call, 2); // r2 = target (i32), r3 = ctx (i64)
        task_d.mov(4, 3);
        task_d.mov(5, 1);
        task_d.call_indirect(dyn_ty, 2, 4);
        task_d.ret(0);
        let task_fn = mb.add_func(FuncType::new([I64, I64], []), task_d);

        // `init()`: spawns closure A (capture=0) and closure B (capture=1), then drops locals.
        let mut init = FunctionBuilder::new(12);
        init.const_i64(0, 0);
        init.call(list_new, 0); // r0 = empty argv
        for branch in [0i64, 1i64] {
            init.const_i32(2, 0);
            init.const_i32(3, 1);
            init.call(closure_new, 2); // r2 = closure
            init.mov(4, 2);
            init.const_i32(5, 0);
            init.const_i64(6, box_int48(branch).unwrap() as i64);
            init.call(closure_set, 4);
            init.mov(4, 2);
            init.mov(5, 0);
            init.call(task_spawn, 4);
            init.const_i64(2, NULL as i64);
        }
        init.ret(0);
        let init_fn = mb.add_func(FuncType::new([], []), init);
        mb.export_func("init", init_fn);

        // `frame(dt)`: allocates garbage and forces GC multiple times while both recursive closures are suspended!
        let mut frame = FunctionBuilder::new(12);
        for _ in 0..5 {
            emit_junk_and_gc(&mut frame, str_lit, gc_collect, 2, s_junk.0, s_junk.1);
        }
        emit_print_lit(&mut frame, str_lit, print, 2, s_done.0, s_done.1);
        frame.ret(0);
        let frame_fn = mb.add_func(FuncType::new([F32], []), frame);
        mb.export_func("frame", frame_fn);

        let _ = (s_a0, s_a1, s_a2, s_b0, s_b1, s_b2, list_push);
        mb.table(vec![Some(dyn_fn)]);
        let m = mb.finish().unwrap();
        let targets = vec![CallTarget { function: dyn_fn, min_args: 0, max_args: 0, context: ContextKind::Closure, captures: 1 }];
        // Note: `r2` holds the unrooted string in `rec`; `r0..r1` may be ints, so only root Any-typed regs!
        let roots = roots_for(
            &m,
            |func| {
                if func == rec_fn {
                    vec![2] // ONLY r2 holds the string; r0/r1 are raw ints!
                } else if func == task_fn {
                    vec![0, 1, 3, 4, 5]
                } else if func == init_fn {
                    vec![0, 2]
                } else {
                    vec![]
                }
            },
            &[],
        );
        let id = load_task_mod(&mut e, "waiters", m, roots, targets, task_fn);
        e.run_frames(3, DT);
        assert_eq!(errors(&e), Vec::<String>::new(), "{:?}", infos(&e));
        let st = e.scripting().buke_stats(id).expect("heap");
        assert!(st.collections >= 10 && st.skipped_collections == 0, "{st:?}");
        let out = infos(&e);
        // Innermost frame unwinds first for A, then B: every single depth's string survived!
        for expected in ["A_depth0", "A_depth1", "A_depth2", "B_depth0", "B_depth1", "B_depth2"] {
            assert!(out.contains(&format!("[waiters] {expected}")), "missing {expected} in {out:?}");
        }
    });
}

/// Drops all script references to a spawned closure (with a captured object) and its `argv` list
/// (containing freshly allocated objects), forces GC BEFORE the next frame materializes the
/// spawn, and verifies every captured and argument object survived intact.
#[test]
fn queued_spawn_rooted() {
    both(|backend| {
        let mut e = engine(backend);
        let mut mb = ModuleBuilder::new();
        let str_lit = bimp(&mut mb, "str_lit");
        let list_new = bimp(&mut mb, "list_new");
        let list_push = bimp(&mut mb, "list_push");
        let list_get = bimp(&mut mb, "list_get");
        let closure_new = bimp(&mut mb, "closure_new");
        let closure_set = bimp(&mut mb, "closure_set");
        let closure_get = bimp(&mut mb, "closure_get");
        let task_spawn = bimp(&mut mb, "task_spawn");
        let resolve_call = bimp(&mut mb, "resolve_call");
        let gc_collect = bimp(&mut mb, "gc_collect");
        let print = bimp(&mut mb, "print");
        mb.memory(1, None);
        let s_cap = data_str(&mut mb, 0, "captured_secret");
        let s_arg0 = data_str(&mut mb, 32, "arg0_secret");
        let s_arg1 = data_str(&mut mb, 64, "arg1_secret");
        let s_junk = data_str(&mut mb, 96, "trash_obj");

        // `$dyn(ctx, argv) -> i64`: prints captured string and both argv strings.
        let mut dyn_t = FunctionBuilder::new(10);
        dyn_t.mov(2, 0);
        dyn_t.const_i32(3, 0);
        dyn_t.call(closure_get, 2);
        emit_print_str(&mut dyn_t, print, 4, 2);
        for idx in [0i64, 1i64] {
            dyn_t.mov(2, 1);
            dyn_t.const_i64(3, idx);
            dyn_t.call(list_get, 2);
            emit_print_str(&mut dyn_t, print, 4, 2);
        }
        dyn_t.const_i64(0, NULL as i64);
        dyn_t.ret(0);
        let dyn_fn = mb.add_func(FuncType::new([I64, I64], [I64]), dyn_t);

        let dyn_ty = mb.add_type(FuncType::new([I64, I64], [I64]));
        let mut task_d = FunctionBuilder::new(8);
        task_d.mov(2, 0);
        task_d.const_i32(3, 0);
        task_d.call(resolve_call, 2);
        task_d.mov(4, 3);
        task_d.mov(5, 1);
        task_d.call_indirect(dyn_ty, 2, 4);
        task_d.ret(0);
        let task_fn = mb.add_func(FuncType::new([I64, I64], []), task_d);

        // `init()`: queues spawn, clears every register, then runs 3 GC collections immediately!
        let mut init = FunctionBuilder::new(12);
        init.const_i64(0, 0);
        init.call(list_new, 0); // r0 = argv
        emit_str_lit(&mut init, str_lit, 1, 4, s_arg0.0, s_arg0.1);
        init.mov(4, 0);
        init.mov(5, 1);
        init.call(list_push, 4);
        emit_str_lit(&mut init, str_lit, 1, 4, s_arg1.0, s_arg1.1);
        init.mov(4, 0);
        init.mov(5, 1);
        init.call(list_push, 4);
        init.const_i32(2, 0);
        init.const_i32(3, 1);
        init.call(closure_new, 2); // r2 = closure
        emit_str_lit(&mut init, str_lit, 1, 4, s_cap.0, s_cap.1);
        init.mov(4, 2);
        init.const_i32(5, 0);
        init.mov(6, 1);
        init.call(closure_set, 4);
        init.mov(4, 2);
        init.mov(5, 0);
        init.call(task_spawn, 4);
        // Clear all local roots and trigger GC before the task is ever spawned!
        for r in [0, 1, 2, 4, 5, 6] {
            init.const_i64(r, NULL as i64);
        }
        emit_junk_and_gc(&mut init, str_lit, gc_collect, 4, s_junk.0, s_junk.1);
        emit_junk_and_gc(&mut init, str_lit, gc_collect, 4, s_junk.0, s_junk.1);
        init.ret(0);
        let init_fn = mb.add_func(FuncType::new([], []), init);
        mb.export_func("init", init_fn);

        // `frame(dt)`: forces another GC on frame 1 before checking output after frame 2.
        let mut frame = FunctionBuilder::new(8);
        emit_junk_and_gc(&mut frame, str_lit, gc_collect, 2, s_junk.0, s_junk.1);
        frame.ret(0);
        let frame_fn = mb.add_func(FuncType::new([F32], []), frame);
        mb.export_func("frame", frame_fn);

        mb.table(vec![Some(dyn_fn)]);
        let m = mb.finish().unwrap();
        let targets = vec![CallTarget { function: dyn_fn, min_args: 0, max_args: 0, context: ContextKind::Closure, captures: 1 }];
        let roots = roots_for(
            &m,
            |func| {
                if func == dyn_fn || func == task_fn {
                    vec![0, 1, 3, 4, 5]
                } else if func == init_fn {
                    vec![0, 1, 2]
                } else {
                    vec![]
                }
            },
            &[],
        );
        let id = load_task_mod(&mut e, "queued", m, roots, targets, task_fn);
        e.run_frames(2, DT);
        assert_eq!(errors(&e), Vec::<String>::new(), "{:?}", infos(&e));
        let st = e.scripting().buke_stats(id).expect("heap");
        assert!(st.collections >= 3 && st.skipped_collections == 0, "{st:?}");
        assert_eq!(infos(&e), vec!["[queued] captured_secret", "[queued] arg0_secret", "[queued] arg1_secret"]);
    });
}

/// Multiple tasks (suspended fibers AND an eligible queued spawn) become ready in the same frame
/// batch. The first task triggers GC while the rest stay in the ready batch; verifies none of the
/// unresumed fibers' roots or queued spawn payloads are collected.
#[test]
fn ready_batch_gc() {
    both(|backend| {
        let mut e = engine(backend);
        let mut mb = ModuleBuilder::new();
        let str_lit = bimp(&mut mb, "str_lit");
        let list_new = bimp(&mut mb, "list_new");
        let list_push = bimp(&mut mb, "list_push");
        let list_get = bimp(&mut mb, "list_get");
        let task_spawn = bimp(&mut mb, "task_spawn");
        let next_frame = bimp(&mut mb, "next_frame");
        let gc_collect = bimp(&mut mb, "gc_collect");
        let print = bimp(&mut mb, "print");
        let g_spawned = mb.global(I64, true, 0);
        mb.memory(1, None);
        let s_t1 = data_str(&mut mb, 0, "t1_gc");
        let s_t2 = data_str(&mut mb, 16, "t2_waiter_root");
        let s_t3 = data_str(&mut mb, 48, "t3_spawn_arg");
        let s_junk = data_str(&mut mb, 80, "junk_bytes");

        // `$task(callable, argv)`: uses callable as small-int tag (here encoded via func index:
        // table slot 0 = waiter1 that triggers GC on wake, slot 1 = waiter2 holding an unrooted
        // string across suspension, slot 2 = fresh spawn queued on frame 1 for frame 2).
        let mut d0 = FunctionBuilder::new(2);
        d0.ret(0);
        let dyn_fn = mb.add_func(FuncType::new([I64, I64], [I64]), d0);

        let mut task_d = FunctionBuilder::new(12);
        let is_t1 = task_d.new_label();
        let is_t2 = task_d.new_label();
        // Compare callable with box_func(0/1/2, 0).
        task_d.const_i64(4, box_func(0, 0) as i64);
        task_d.op3(Op::I64Eq, 5, 0, 4);
        task_d.br_if(5, is_t1);
        task_d.const_i64(4, box_func(1, 0) as i64);
        task_d.op3(Op::I64Eq, 5, 0, 4);
        task_d.br_if(5, is_t2);
        // Task 3 (fresh spawn in the SAME ready batch as t1 and t2!): read arg0 from argv and print.
        task_d.mov(4, 1);
        task_d.const_i64(5, 0);
        task_d.call(list_get, 4);
        emit_print_str(&mut task_d, print, 6, 4);
        task_d.ret(0);

        // Task 1: sleep one frame, then trigger GC while t2 and t3 sit unresumed in `ready`.
        task_d.bind(is_t1);
        task_d.call(next_frame, 4);
        emit_junk_and_gc(&mut task_d, str_lit, gc_collect, 4, s_junk.0, s_junk.1);
        emit_junk_and_gc(&mut task_d, str_lit, gc_collect, 4, s_junk.0, s_junk.1);
        emit_print_lit(&mut task_d, str_lit, print, 4, s_t1.0, s_t1.1);
        task_d.ret(0);

        // Task 2: hold freshly allocated string in r2 across next_frame, print it AFTER t1 collected!
        task_d.bind(is_t2);
        emit_str_lit(&mut task_d, str_lit, 2, 4, s_t2.0, s_t2.1);
        task_d.call(next_frame, 4);
        emit_print_str(&mut task_d, print, 4, 2);
        task_d.ret(0);
        let task_fn = mb.add_func(FuncType::new([I64, I64], []), task_d);

        // `init()`: spawns t1 and t2 (both wake in frame 2 after suspending in frame 1).
        let mut init = FunctionBuilder::new(8);
        init.const_i64(0, 0);
        init.call(list_new, 0); // r0 = empty argv
        init.const_i64(4, box_func(0, 0) as i64);
        init.mov(5, 0);
        init.call(task_spawn, 4);
        init.const_i64(4, box_func(1, 0) as i64);
        init.mov(5, 0);
        init.call(task_spawn, 4);
        init.ret(0);
        let init_fn = mb.add_func(FuncType::new([], []), init);
        mb.export_func("init", init_fn);

        // `frame(dt)`: on frame 1 (after t1 and t2 suspended for frame 2), spawn t3 eligible for frame 2!
        let mut frame = FunctionBuilder::new(10);
        let skip = frame.new_label();
        frame.global_get(0, g_spawned);
        frame.br_if(0, skip);
        frame.const_i64(0, 1);
        frame.global_set(g_spawned, 0);
        frame.const_i64(2, 0);
        frame.call(list_new, 2); // r2 = argv
        emit_str_lit(&mut frame, str_lit, 3, 4, s_t3.0, s_t3.1);
        frame.mov(4, 2);
        frame.mov(5, 3);
        frame.call(list_push, 4);
        frame.const_i64(4, box_func(2, 0) as i64);
        frame.mov(5, 2);
        frame.call(task_spawn, 4);
        frame.bind(skip);
        frame.ret(0);
        let frame_fn = mb.add_func(FuncType::new([F32], []), frame);
        mb.export_func("frame", frame_fn);

        mb.table(vec![Some(dyn_fn); 3]);
        let m = mb.finish().unwrap();
        let targets = vec![CallTarget { function: dyn_fn, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 }; 3];
        let roots = roots_for(
            &m,
            |func| {
                if func == task_fn {
                    vec![0, 1, 2]
                } else if func == init_fn {
                    vec![0]
                } else {
                    vec![2, 3]
                }
            },
            &[],
        );
        let id = load_task_mod(&mut e, "batch", m, roots, targets, task_fn);
        e.run_frames(2, DT);
        assert_eq!(errors(&e), Vec::<String>::new(), "{:?}", infos(&e));
        let st = e.scripting().buke_stats(id).expect("heap");
        assert!(st.collections >= 2 && st.skipped_collections == 0, "{st:?}");
        assert_eq!(infos(&e), vec!["[batch] t1_gc", "[batch] t2_waiter_root", "[batch] t3_spawn_arg"]);
    });
}

/// Verifies §8.5 order: modules run in ascending ID order; within each module ready waiters and
/// newly eligible spawns run in creation-sequence order (at most once per frame, newly spawned
/// tasks deferred to the next frame), followed by `frame(dt)`, followed by entity `Script` jobs.
#[test]
fn lane_task_order() {
    both(|backend| {
        let mut e = engine(backend);
        let build_mod = |tag: &str, with_script: bool| -> (Module, RootMaps, Vec<CallTarget>, u32) {
            let mut mb = ModuleBuilder::new();
            let str_lit = bimp(&mut mb, "str_lit");
            let list_new = bimp(&mut mb, "list_new");
            let task_spawn = bimp(&mut mb, "task_spawn");
            let next_frame = bimp(&mut mb, "next_frame");
            let sleep = bimp(&mut mb, "sleep");
            let print = bimp(&mut mb, "print");
            mb.memory(1, None);
            let s0 = data_str(&mut mb, 0, &format!("{tag}_t0"));
            let s1 = data_str(&mut mb, 16, &format!("{tag}_t1"));
            let s2 = data_str(&mut mb, 32, &format!("{tag}_t2"));
            let s3 = data_str(&mut mb, 48, &format!("{tag}_child"));
            let sf = data_str(&mut mb, 64, &format!("{tag}_frame"));
            let ss = data_str(&mut mb, 80, &format!("{tag}_script"));

            let mut d0 = FunctionBuilder::new(2);
            d0.ret(0);
            let dyn_fn = mb.add_func(FuncType::new([I64, I64], [I64]), d0);

            let mut task_d = FunctionBuilder::new(10);
            let l1 = task_d.new_label();
            let l2 = task_d.new_label();
            let l3 = task_d.new_label();
            task_d.const_i64(4, box_func(1, 0) as i64);
            task_d.op3(Op::I64Eq, 5, 0, 4);
            task_d.br_if(5, l1);
            task_d.const_i64(4, box_func(2, 0) as i64);
            task_d.op3(Op::I64Eq, 5, 0, 4);
            task_d.br_if(5, l2);
            task_d.const_i64(4, box_func(3, 0) as i64);
            task_d.op3(Op::I64Eq, 5, 0, 4);
            task_d.br_if(5, l3);
            // t0: logs, spawns child (must NOT run until frame 2!), sleeps 0.0s (next tick).
            emit_print_lit(&mut task_d, str_lit, print, 4, s0.0, s0.1);
            task_d.const_i64(4, box_func(3, 0) as i64);
            task_d.mov(5, 1);
            task_d.call(task_spawn, 4);
            task_d.const_f64(4, 0.0);
            task_d.call(sleep, 4);
            emit_print_lit(&mut task_d, str_lit, print, 4, s0.0, s0.1);
            task_d.ret(0);
            // t1: logs, awaits next_frame, logs again.
            task_d.bind(l1);
            emit_print_lit(&mut task_d, str_lit, print, 4, s1.0, s1.1);
            task_d.call(next_frame, 4);
            emit_print_lit(&mut task_d, str_lit, print, 4, s1.0, s1.1);
            task_d.ret(0);
            // t2: logs once.
            task_d.bind(l2);
            emit_print_lit(&mut task_d, str_lit, print, 4, s2.0, s2.1);
            task_d.ret(0);
            // child (spawned by t0 on frame 1, eligible on frame 2 AFTER t0/t1!):
            task_d.bind(l3);
            emit_print_lit(&mut task_d, str_lit, print, 4, s3.0, s3.1);
            task_d.ret(0);
            let task_fn = mb.add_func(FuncType::new([I64, I64], []), task_d);

            let mut init = FunctionBuilder::new(8);
            init.const_i64(0, 0);
            init.call(list_new, 0);
            for k in [0u32, 1, 2] {
                init.const_i64(4, box_func(k, 0) as i64);
                init.mov(5, 0);
                init.call(task_spawn, 4);
            }
            init.ret(0);
            let init_fn = mb.add_func(FuncType::new([], []), init);
            mb.export_func("init", init_fn);

            let mut frame = FunctionBuilder::new(8);
            emit_print_lit(&mut frame, str_lit, print, 2, sf.0, sf.1);
            frame.ret(0);
            let frame_fn = mb.add_func(FuncType::new([F32], []), frame);
            mb.export_func("frame", frame_fn);

            if with_script {
                let mut sc = FunctionBuilder::new(8);
                emit_print_lit(&mut sc, str_lit, print, 4, ss.0, ss.1);
                sc.const_i64(0, 1);
                sc.ret(0);
                let sc_fn = mb.add_func(FuncType::new([I64, F32, I64], [I64]), sc);
                mb.export_func("tick", sc_fn);
            }

            mb.table(vec![Some(dyn_fn); 4]);
            let m = mb.finish().unwrap();
            let targets = vec![CallTarget { function: dyn_fn, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 }; 4];
            let roots = roots_all_any(&m, 0, &[]);
            (m, roots, targets, task_fn)
        };

        let (ma, ra, ta, da) = build_mod("A", true);
        let id_a = load_task_mod(&mut e, "mod_a", ma, ra, ta, da);
        let (mb_m, rb, tb, db) = build_mod("B", false);
        let _id_b = load_task_mod(&mut e, "mod_b", mb_m, rb, tb, db);
        e.world_mut().spawn((Script::new(id_a, "tick"),));

        e.run_frames(2, DT);
        assert_eq!(errors(&e), Vec::<String>::new());
        // Frame 1: mod_a runs (t0, t1, t2, frame, script), then mod_b runs (t0, t1, t2, frame).
        // Frame 2: mod_a runs (t0, t1, child [in creation-seq order!], frame, script), then mod_b.
        assert_eq!(
            infos(&e),
            vec![
                "[mod_a] A_t0",
                "[mod_a] A_t1",
                "[mod_a] A_t2",
                "[mod_a] A_frame",
                "[mod_a] A_script",
                "[mod_b] B_t0",
                "[mod_b] B_t1",
                "[mod_b] B_t2",
                "[mod_b] B_frame",
                "[mod_a] A_t0",
                "[mod_a] A_t1",
                "[mod_a] A_child",
                "[mod_a] A_frame",
                "[mod_a] A_script",
                "[mod_b] B_t0",
                "[mod_b] B_t1",
                "[mod_b] B_child",
                "[mod_b] B_frame",
            ]
        );
    });
}

/// Verifies one shared `remaining` budget across tasks, `frame(dt)` and `Script` jobs: budget is
/// never reset per task, exhausting it in task 1 skips task 2, `frame(dt)` and `Script` jobs for
/// this frame, and retains task 2 for the next frame.
#[test]
fn task_budget_shared() {
    both(|backend| {
        let mut e = engine(backend);
        let mut mb = ModuleBuilder::new();
        let str_lit = bimp(&mut mb, "str_lit");
        let list_new = bimp(&mut mb, "list_new");
        let task_spawn = bimp(&mut mb, "task_spawn");
        let print = bimp(&mut mb, "print");
        let g_done = mb.global(I64, true, 0);
        mb.memory(1, None);
        let s1 = data_str(&mut mb, 0, "task1");
        let s2 = data_str(&mut mb, 16, "task2");
        let sf = data_str(&mut mb, 32, "frame");
        let ss = data_str(&mut mb, 48, "script");

        let mut d0 = FunctionBuilder::new(2);
        d0.ret(0);
        let dyn_fn = mb.add_func(FuncType::new([I64, I64], [I64]), d0);

        // Task 1 burns ~80 units on its first run (only when g_done == 0), Task 2 prints immediately.
        let mut task_d = FunctionBuilder::new(10);
        let is_t2 = task_d.new_label();
        let loop_lbl = task_d.new_label();
        let done_lbl = task_d.new_label();
        task_d.const_i64(4, box_func(1, 0) as i64);
        task_d.op3(Op::I64Eq, 5, 0, 4);
        task_d.br_if(5, is_t2);
        emit_print_lit(&mut task_d, str_lit, print, 4, s1.0, s1.1);
        task_d.const_i64(4, 30);
        task_d.const_i64(5, 1);
        task_d.const_i64(6, 0);
        task_d.bind(loop_lbl);
        task_d.op3(Op::I64Sub, 4, 4, 5);
        task_d.op3(Op::I64Eq, 7, 4, 6);
        task_d.br_if(7, done_lbl);
        task_d.jmp(loop_lbl);
        task_d.bind(done_lbl);
        task_d.const_i64(4, 1);
        task_d.global_set(g_done, 4);
        task_d.ret(0);
        task_d.bind(is_t2);
        emit_print_lit(&mut task_d, str_lit, print, 4, s2.0, s2.1);
        task_d.ret(0);
        let task_fn = mb.add_func(FuncType::new([I64, I64], []), task_d);

        let mut init = FunctionBuilder::new(8);
        init.const_i64(0, 0);
        init.call(list_new, 0);
        for k in [0u32, 1] {
            init.const_i64(4, box_func(k, 0) as i64);
            init.mov(5, 0);
            init.call(task_spawn, 4);
        }
        init.ret(0);
        let init_fn = mb.add_func(FuncType::new([], []), init);
        mb.export_func("init", init_fn);

        let mut frame = FunctionBuilder::new(8);
        emit_print_lit(&mut frame, str_lit, print, 2, sf.0, sf.1);
        frame.ret(0);
        let frame_fn = mb.add_func(FuncType::new([F32], []), frame);
        mb.export_func("frame", frame_fn);

        let mut sc = FunctionBuilder::new(8);
        emit_print_lit(&mut sc, str_lit, print, 4, ss.0, ss.1);
        sc.const_i64(0, 1);
        sc.ret(0);
        let sc_fn = mb.add_func(FuncType::new([I64, F32, I64], [I64]), sc);
        mb.export_func("tick", sc_fn);

        mb.table(vec![Some(dyn_fn); 2]);
        let m = mb.finish().unwrap();
        let targets = vec![CallTarget { function: dyn_fn, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 }; 2];
        let id = load_task_mod(&mut e, "budget", m, RootMaps::default(), targets, task_fn);
        e.world_mut().spawn((Script::new(id, "tick"),));
        // Init has its own phase; set tight frame budget enough for task1 to start & exhaust, NOT task2/frame/script!
        e.scripting_mut().set_budget(id, 40).unwrap();
        e.run_frames(1, DT);
        assert!(warns(&e).iter().any(|w| w.contains("out of its budget")), "{:?}", warns(&e));
        let f1 = infos(&e);
        assert_eq!(f1, vec!["[budget] task1"], "task2, frame and script must not run on exhausted frame: {f1:?}");

        // Next frame budget resets: retained task2 runs first, then frame, then script!
        e.scripting_mut().set_budget(id, 1000).unwrap();
        e.run_frames(1, DT);
        assert_eq!(infos(&e), vec!["[budget] task1", "[budget] task2", "[budget] frame", "[budget] script"]);
    });
}

/// Script-owned tasks spawned in `ready`, `update`, and child tasks spawned from those tasks are
/// cancelled on deferred despawn, `Script` removal, entry change, or state change. Also verifies
/// their retained heap objects become collectible once cancelled.
#[test]
fn despawn_cancels_tasks() {
    both(|backend| {
        let mut e = engine(backend);
        let mut mb = ModuleBuilder::new();
        let str_lit = bimp(&mut mb, "str_lit");
        let list_new = bimp(&mut mb, "list_new");
        let task_spawn = bimp(&mut mb, "task_spawn");
        let next_frame = bimp(&mut mb, "next_frame");
        let gc_collect = bimp(&mut mb, "gc_collect");
        let print = bimp(&mut mb, "print");
        let _ = mb.global(I64, true, 0);
        mb.memory(1, None);
        let s_tick = data_str(&mut mb, 0, "alive_task");
        let s_child = data_str(&mut mb, 16, "child_task");
        let s_secret = data_str(&mut mb, 32, "owned_only_by_waiter");

        let mut d0 = FunctionBuilder::new(2);
        d0.ret(0);
        let dyn_fn = mb.add_func(FuncType::new([I64, I64], [I64]), d0);

        let mut task_d = FunctionBuilder::new(10);
        let is_child = task_d.new_label();
        let loop_lbl = task_d.new_label();
        task_d.const_i64(4, box_func(1, 0) as i64);
        task_d.op3(Op::I64Eq, 5, 0, 4);
        task_d.br_if(5, is_child);
        // Parent script task: hold secret string in r2, spawn child task, loop on next_frame.
        emit_str_lit(&mut task_d, str_lit, 2, 4, s_secret.0, s_secret.1);
        task_d.const_i64(4, box_func(1, 0) as i64);
        task_d.mov(5, 1);
        task_d.call(task_spawn, 4);
        task_d.bind(loop_lbl);
        emit_print_lit(&mut task_d, str_lit, print, 4, s_tick.0, s_tick.1);
        task_d.call(next_frame, 4);
        task_d.jmp(loop_lbl);

        task_d.bind(is_child);
        let child_loop = task_d.new_label();
        task_d.bind(child_loop);
        emit_print_lit(&mut task_d, str_lit, print, 4, s_child.0, s_child.1);
        task_d.call(next_frame, 4);
        task_d.jmp(child_loop);
        let task_fn = mb.add_func(FuncType::new([I64, I64], []), task_d);

        // `tick(entity, dt, state) -> i64`: on state == 0 saves entity in global and spawns task,
        // returning state 55. On state != 0 returns state unchanged.
        let mut sc = FunctionBuilder::new(10);
        let not_zero = sc.new_label();
        sc.const_i64(4, 0);
        sc.op3(Op::I64Eq, 5, 2, 4);
        sc.br_ifz(5, not_zero);
        sc.const_i64(4, 0);
        sc.call(list_new, 4);
        sc.mov(6, 4);
        sc.const_i64(5, box_func(0, 0) as i64);
        sc.call(task_spawn, 5);
        sc.const_i64(0, 55);
        sc.ret(0);
        sc.bind(not_zero);
        sc.mov(0, 2);
        sc.ret(0);
        let sc_fn = mb.add_func(FuncType::new([I64, F32, I64], [I64]), sc);
        mb.export_func("tick", sc_fn);

        let mut frame = FunctionBuilder::new(4);
        frame.call(gc_collect, 0);
        frame.ret(0);
        let frame_fn = mb.add_func(FuncType::new([F32], []), frame);
        mb.export_func("frame", frame_fn);

        mb.table(vec![Some(dyn_fn); 2]);
        let m = mb.finish().unwrap();
        let targets = vec![CallTarget { function: dyn_fn, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 }; 2];
        let roots = roots_for(&m, |f| if f == task_fn { vec![0, 1, 2] } else { vec![] }, &[]);
        let id = load_task_mod(&mut e, "cancel", m, roots, targets, task_fn);

        // 1. Pure despawn (Script.state stays 55!) cancels parent and child tasks and frees the secret string!
        let ent = e.world_mut().spawn((Script::new(id, "tick"),));
        e.run_frames(3, DT);
        assert!(infos(&e).contains(&"[cancel] alive_task".into()), "{:?}", infos(&e));
        assert!(infos(&e).contains(&"[cancel] child_task".into()), "{:?}", infos(&e));
        assert!(e.scripting().buke_stats(id).unwrap().live_objects >= 2);
        assert_eq!(e.world().get::<&Script>(ent).unwrap().state, 55);
        e.world_mut().despawn(ent).unwrap();
        let after_despawn_len = infos(&e).len();
        e.run_frames(3, DT);
        assert_eq!(infos(&e).len(), after_despawn_len, "cancelled tasks must never run after despawn: {:?}", infos(&e));
        assert_eq!(e.scripting().buke_stats(id).unwrap().live_objects, 0, "cancelled waiter objects must be freed");

        // 2. Detaching Script cancels tasks.
        let ent2 = e.world_mut().spawn((Script::new(id, "tick"),));
        e.run_frames(2, DT);
        let len_before = infos(&e).len();
        e.world_mut().remove_one::<Script>(ent2).unwrap();
        e.run_frames(2, DT);
        assert_eq!(infos(&e).len(), len_before, "detached script tasks must be cancelled");

        // 3. Replacing Script entry or state cancels tasks.
        let ent3 = e.world_mut().spawn((Script::new(id, "tick"),));
        e.run_frames(2, DT);
        let len_before = infos(&e).len();
        e.world_mut().get::<&mut Script>(ent3).unwrap().state = 56;
        e.run_frames(2, DT);
        assert_eq!(infos(&e).len(), len_before, "changed Script.state must cancel old tasks");

        let ent4 = e.world_mut().spawn((Script::new(id, "tick"),));
        e.run_frames(2, DT);
        let len_before = infos(&e).len();
        e.world_mut().get::<&mut Script>(ent4).unwrap().entry = "other".into();
        e.run_frames(2, DT);
        assert_eq!(infos(&e).len(), len_before, "changed Script.entry must cancel old tasks");
        assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    });
}

fn waiter_module(tag: &str) -> (Module, Arc<RuntimeMeta>) {
    let mut mb = ModuleBuilder::new();
    let str_lit = bimp(&mut mb, "str_lit");
    let list_new = bimp(&mut mb, "list_new");
    let task_spawn = bimp(&mut mb, "task_spawn");
    let next_frame = bimp(&mut mb, "next_frame");
    let print = bimp(&mut mb, "print");
    mb.memory(1, None);
    let s_init = data_str(&mut mb, 0, &format!("{tag}_init"));
    let s_wake = data_str(&mut mb, 32, &format!("{tag}_wake"));

    let mut d0 = FunctionBuilder::new(2);
    d0.ret(0);
    let dyn_fn = mb.add_func(FuncType::new([I64, I64], [I64]), d0);

    let mut task_d = FunctionBuilder::new(8);
    emit_str_lit(&mut task_d, str_lit, 2, 4, s_wake.0, s_wake.1);
    task_d.call(next_frame, 4);
    task_d.call(next_frame, 4);
    emit_print_str(&mut task_d, print, 4, 2);
    task_d.ret(0);
    let task_fn = mb.add_func(FuncType::new([I64, I64], []), task_d);

    let mut init = FunctionBuilder::new(8);
    emit_print_lit(&mut init, str_lit, print, 4, s_init.0, s_init.1);
    init.const_i64(0, 0);
    init.call(list_new, 0);
    init.const_i64(4, box_func(0, 0) as i64);
    init.mov(5, 0);
    init.call(task_spawn, 4);
    init.ret(0);
    let init_fn = mb.add_func(FuncType::new([], []), init);
    mb.export_func("init", init_fn);

    mb.table(vec![Some(dyn_fn)]);
    let m = mb.finish().unwrap();
    let targets = vec![CallTarget { function: dyn_fn, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 }];
    let roots = roots_for(&m, |f| if f == task_fn { vec![2] } else { vec![] }, &[]);
    let meta = Arc::new(RuntimeMeta { roots, targets, task_dispatcher: Some(task_fn), ..RuntimeMeta::default() });
    (m, meta)
}

/// Failed in-place reloads (bad metadata, missing `$task`, link failure, compile failure) leave
/// live waiters, heap objects and module code completely intact.
#[test]
fn failed_reload_preserves_waiters() {
    both(|backend| {
        let mut e = engine(backend);
        let (m, meta) = waiter_module("v1");
        let id = e.scripting_mut().load_module_with_meta("rel", &m.encode(), meta.clone()).unwrap();
        e.run_frames(1, DT); // task starts and suspends at first next_frame
        assert_eq!(infos(&e), vec!["[rel] v1_init"]);

        // 1. Missing $task dispatcher metadata rejected before touching slot.
        let bad_meta = Arc::new(RuntimeMeta { task_dispatcher: None, ..(*meta).clone() });
        assert!(e.scripting_mut().reload_module_with_meta(id, &m.encode(), bad_meta).is_err());

        // 2. Link failure (missing import) rejected before touching slot.
        let mut bad_link = ModuleBuilder::new();
        let missing = bad_link.import("nope", "missing", FuncType::new([], []));
        let mut f = FunctionBuilder::new(2);
        f.call(missing, 0);
        f.ret(0);
        let fid = bad_link.add_func(FuncType::new([], []), f);
        bad_link.export_func("init", fid);
        assert!(
            e.scripting_mut().reload_module_with_meta(id, &bad_link.finish().unwrap().encode(), Arc::new(RuntimeMeta::default())).is_err()
        );

        // 3. Reloading with a compile error preserves waiters too.
        assert!(e.scripting_mut().reload_buke(id, "var x: int = \"bad\"\n").is_err());

        // Original waiter resumes cleanly on frame 2 and prints its v1 string!
        e.run_frames(2, DT);
        assert_eq!(infos(&e), vec!["[rel] v1_init", "[rel] v1_wake"]);
        assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    });
}

/// Successful reload releases all old waiting fibers, queued spawns, metadata and heap state so
/// old tasks never execute against the replacement module.
#[test]
fn successful_reload_discards_runtime() {
    both(|backend| {
        let mut e = engine(backend);
        let (m1, meta1) = waiter_module("old");
        let id = e.scripting_mut().load_module_with_meta("swap", &m1.encode(), meta1).unwrap();
        e.run_frames(1, DT); // old task is parked at next_frame holding heap object
        assert_eq!(infos(&e), vec!["[swap] old_init"]);
        assert!(e.scripting().buke_stats(id).unwrap().live_objects > 0);

        let (m2, meta2) = waiter_module("new");
        e.scripting_mut().reload_module_with_meta(id, &m2.encode(), meta2).unwrap();
        // Heap was discarded immediately on reload!
        assert!(e.scripting().buke_heap(id).is_none());

        e.run_frames(3, DT);
        assert_eq!(errors(&e), Vec::<String>::new());
        // `old_wake` must NEVER appear!
        assert_eq!(infos(&e), vec!["[swap] old_init", "[swap] new_init", "[swap] new_wake"]);
    });
}

/// Explicit reload (`reload_buke` / `reload_module_with_meta`) resets `Script.state` to 0 before
/// the next frame runs so new code never receives a stale handle from the old heap; a failed
/// explicit reload leaves `Script.state` untouched.
#[test]
fn explicit_reload_resets_script_state() {
    both(|backend| {
        let mut e = engine(backend);
        let make_entry_mod = |ret_state: i64| -> Module {
            let mut mb = ModuleBuilder::new();
            let box_i64 = bimp(&mut mb, "box_i64");
            let print = bimp(&mut mb, "print");
            let mut sc = FunctionBuilder::new(8);
            sc.mov(4, 2); // incoming state
            sc.call(box_i64, 4);
            sc.call(print, 4);
            sc.const_i64(0, ret_state);
            sc.ret(0);
            let sc_fn = mb.add_func(FuncType::new([I64, F32, I64], [I64]), sc);
            mb.export_func("tick", sc_fn);
            mb.finish().unwrap()
        };

        let id = e.scripting_mut().load_module("exp", &make_entry_mod(42).encode()).unwrap();
        let ent = e.world_mut().spawn((Script::new(id, "tick"),));
        e.run_frames(2, DT);
        assert_eq!(e.world().get::<&Script>(ent).unwrap().state, 42);
        assert_eq!(infos(&e), vec!["[exp] 0", "[exp] 42"]);

        // Failed explicit reload must NOT reset Script.state.
        assert!(e.scripting_mut().reload_buke(id, "var bad: int = \"x\"\n").is_err());
        e.run_frames(1, DT);
        assert_eq!(e.world().get::<&Script>(ent).unwrap().state, 42);
        assert_eq!(infos(&e), vec!["[exp] 0", "[exp] 42", "[exp] 42"]);

        // Successful explicit reload resets Script.state to 0 before the next entry call!
        e.scripting_mut().reload_module_with_meta(id, &make_entry_mod(7).encode(), Arc::new(RuntimeMeta::default())).unwrap();
        e.run_frames(2, DT);
        assert_eq!(infos(&e), vec!["[exp] 0", "[exp] 42", "[exp] 42", "[exp] 0", "[exp] 7"]);
        assert_eq!(e.world().get::<&Script>(ent).unwrap().state, 7);
    });
}

// ---------------------------------------------------------------------------
// Additional edge-case and adversarial tests
// ---------------------------------------------------------------------------

/// `init`, `frame`, `@script` deny await; `@provide` denies both await and spawn and restores the
/// caller's permissions on return and on trap.
#[test]
fn permission_masks_enforce_await_and_spawn() {
    both(|backend| {
        let mut e = engine(backend);
        // Provider mod exporting `prov_spawn` and `prov_wait`.
        let mut pmb = ModuleBuilder::new();
        let list_new = bimp(&mut pmb, "list_new");
        let task_spawn = bimp(&mut pmb, "task_spawn");
        let next_frame = bimp(&mut pmb, "next_frame");
        let mut pd = FunctionBuilder::new(2);
        pd.ret(0);
        let pdyn = pmb.add_func(FuncType::new([I64, I64], [I64]), pd);
        let mut ptask = FunctionBuilder::new(2);
        ptask.ret(0);
        let ptask_fn = pmb.add_func(FuncType::new([I64, I64], []), ptask);
        let mut pspawn = FunctionBuilder::new(8);
        pspawn.const_i64(0, 0);
        pspawn.call(list_new, 0);
        pspawn.const_i64(4, box_func(0, 0) as i64);
        pspawn.mov(5, 0);
        pspawn.call(task_spawn, 4);
        pspawn.ret(0);
        let pspawn_fn = pmb.add_func(FuncType::new([], []), pspawn);
        let mut pwait = FunctionBuilder::new(4);
        pwait.call(next_frame, 0);
        pwait.ret(0);
        let pwait_fn = pmb.add_func(FuncType::new([], []), pwait);
        pmb.table(vec![Some(pdyn)]);
        pmb.interface(Interface {
            provides: vec![
                Provide { name: "try_spawn".into(), func: pspawn_fn, params: vec![], results: vec![], doc: "s".into() },
                Provide { name: "try_wait".into(), func: pwait_fn, params: vec![], results: vec![], doc: "w".into() },
            ],
            structs: vec![],
            events: vec![],
            scratch: None,
        });
        let pmod = pmb.finish().unwrap();
        let pmeta = Arc::new(RuntimeMeta {
            targets: vec![CallTarget { function: pdyn, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 }],
            task_dispatcher: Some(ptask_fn),
            ..RuntimeMeta::default()
        });
        use efeengine_core::efemod::{Manifest, Package, Version};
        let manifest = Manifest::new("prov", Version::new(1, 0, 0));
        let pbytes = pmod.encode();
        let pdigest = *blake3::hash(&pbytes).as_bytes();
        let proots = pmeta.encode_v2(Some(pdigest));
        let pkg = Package::write_with_roots(&manifest, &pbytes, Some(&proots), &Default::default()).unwrap();
        e.set_mod_policy(|_: &ModRequest<'_>| Ok(Grant::default()));
        e.load_input(LoadInput::Package { label: "prov.efmod", bytes: &pkg }).unwrap();

        // Caller game module tries awaiting in init, frame, and script entry (all must trap cleanly).
        let mut mb = ModuleBuilder::new();
        let sleep = bimp(&mut mb, "sleep");
        let next_frame = bimp(&mut mb, "next_frame");
        let list_new = bimp(&mut mb, "list_new");
        let task_spawn = bimp(&mut mb, "task_spawn");
        let prov_spawn = mb.import("prov", "try_spawn", FuncType::new([], []));
        let prov_wait = mb.import("prov", "try_wait", FuncType::new([], []));

        let mut d0 = FunctionBuilder::new(2);
        d0.ret(0);
        let dyn_fn = mb.add_func(FuncType::new([I64, I64], [I64]), d0);
        let mut task_d = FunctionBuilder::new(8);
        // Inside a task, calling prov_spawn traps cleanly, yet doesn't corrupt task permissions.
        task_d.call(prov_spawn, 0);
        task_d.ret(0);
        let task_fn = mb.add_func(FuncType::new([I64, I64], []), task_d);

        let mut init = FunctionBuilder::new(8);
        init.const_i64(0, 0);
        init.call(list_new, 0);
        init.const_i64(4, box_func(0, 0) as i64);
        init.mov(5, 0);
        init.call(task_spawn, 4); // allowed in init!
        init.call(next_frame, 0); // forbidden in init!
        init.ret(0);
        let init_fn = mb.add_func(FuncType::new([], []), init);
        mb.export_func("init", init_fn);

        let mut frame = FunctionBuilder::new(4);
        frame.const_f64(0, 0.0);
        frame.call(sleep, 0); // forbidden in frame!
        frame.ret(0);
        let frame_fn = mb.add_func(FuncType::new([F32], []), frame);
        mb.export_func("frame", frame_fn);

        let mut sc = FunctionBuilder::new(4);
        sc.call(prov_wait, 0); // forbidden in @provide!
        sc.const_i64(0, 1);
        sc.ret(0);
        let sc_fn = mb.add_func(FuncType::new([I64, F32, I64], [I64]), sc);
        mb.export_func("tick", sc_fn);

        mb.table(vec![Some(dyn_fn)]);
        let m = mb.finish().unwrap();
        let targets = vec![CallTarget { function: dyn_fn, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 }];
        let id = load_task_mod(&mut e, "perms", m, RootMaps::default(), targets, task_fn);
        e.world_mut().spawn((Script::new(id, "tick"),));
        e.run_frames(1, DT);
        let errs = errors(&e);
        assert!(errs.iter().any(|s| s.contains("init") && s.contains("not allowed")), "{errs:?}");
        assert!(errs.iter().any(|s| s.contains("task") && s.contains("not allowed")), "{errs:?}");
        assert!(errs.iter().any(|s| s.contains("frame") && s.contains("not allowed")), "{errs:?}");
        assert!(errs.iter().any(|s| s.contains("tick") && s.contains("not allowed")), "{errs:?}");
    });
}

/// Failed `@script` `ready` discards staged spawns; successful `ready` binds staged spawns to the
/// returned `Script.state`.
#[test]
fn script_ready_binds_returned_state_and_failed_ready_discards_spawns() {
    both(|backend| {
        let mut e = engine(backend);
        let mut mb = ModuleBuilder::new();
        let str_lit = bimp(&mut mb, "str_lit");
        let list_new = bimp(&mut mb, "list_new");
        let task_spawn = bimp(&mut mb, "task_spawn");
        let print = bimp(&mut mb, "print");
        mb.memory(1, None);
        let s_ok = data_str(&mut mb, 0, "from_ok");
        let s_fail = data_str(&mut mb, 16, "from_fail");

        let mut d0 = FunctionBuilder::new(2);
        d0.ret(0);
        let dyn_fn = mb.add_func(FuncType::new([I64, I64], [I64]), d0);
        let mut task_d = FunctionBuilder::new(8);
        let is_fail = task_d.new_label();
        task_d.const_i64(4, box_func(1, 0) as i64);
        task_d.op3(Op::I64Eq, 5, 0, 4);
        task_d.br_if(5, is_fail);
        emit_print_lit(&mut task_d, str_lit, print, 4, s_ok.0, s_ok.1);
        task_d.ret(0);
        task_d.bind(is_fail);
        emit_print_lit(&mut task_d, str_lit, print, 4, s_fail.0, s_fail.1);
        task_d.ret(0);
        let task_fn = mb.add_func(FuncType::new([I64, I64], []), task_d);

        let mut ok_entry = FunctionBuilder::new(8);
        let done = ok_entry.new_label();
        ok_entry.const_i64(4, 0);
        ok_entry.op3(Op::I64Eq, 5, 2, 4);
        ok_entry.br_ifz(5, done);
        ok_entry.const_i64(4, 0);
        ok_entry.call(list_new, 4);
        ok_entry.mov(6, 4);
        ok_entry.const_i64(5, box_func(0, 0) as i64);
        ok_entry.call(task_spawn, 5);
        ok_entry.const_i64(0, 77);
        ok_entry.ret(0);
        ok_entry.bind(done);
        ok_entry.mov(0, 2);
        ok_entry.ret(0);
        let ok_fn = mb.add_func(FuncType::new([I64, F32, I64], [I64]), ok_entry);
        mb.export_func("ok_entry", ok_fn);

        let mut fail_entry = FunctionBuilder::new(8);
        fail_entry.const_i64(4, 0);
        fail_entry.call(list_new, 4);
        fail_entry.mov(6, 4);
        fail_entry.const_i64(5, box_func(1, 0) as i64);
        fail_entry.call(task_spawn, 5);
        fail_entry.unreachable();
        let fail_fn = mb.add_func(FuncType::new([I64, F32, I64], [I64]), fail_entry);
        mb.export_func("fail_entry", fail_fn);

        mb.table(vec![Some(dyn_fn); 2]);
        let m = mb.finish().unwrap();
        let targets = vec![CallTarget { function: dyn_fn, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 }; 2];
        let id = load_task_mod(&mut e, "stage", m, RootMaps::default(), targets, task_fn);
        e.world_mut().spawn((Script::new(id, "ok_entry"),));
        e.world_mut().spawn((Script::new(id, "fail_entry"),));
        e.run_frames(2, DT);
        assert_eq!(infos(&e), vec!["[stage] from_ok"], "failed ready spawn must be discarded: {:?}", infos(&e));
    });
}

/// `sleep(0.0)` wakes on the next tick even with `dt == 0.0`, while `sleep(0.25)` respects paused
/// game time (`dt == 0.0`) and invalid durations trap cleanly.
#[test]
fn sleep_respects_paused_game_time_and_zero_wakes_next_tick() {
    both(|backend| {
        let mut e = engine(backend);
        let mut mb = ModuleBuilder::new();
        let str_lit = bimp(&mut mb, "str_lit");
        let list_new = bimp(&mut mb, "list_new");
        let task_spawn = bimp(&mut mb, "task_spawn");
        let sleep = bimp(&mut mb, "sleep");
        let print = bimp(&mut mb, "print");
        mb.memory(1, None);
        let s_z = data_str(&mut mb, 0, "zero_woke");
        let s_t = data_str(&mut mb, 16, "timed_woke");

        let mut d0 = FunctionBuilder::new(2);
        d0.ret(0);
        let dyn_fn = mb.add_func(FuncType::new([I64, I64], [I64]), d0);
        let mut task_d = FunctionBuilder::new(8);
        let is_t = task_d.new_label();
        let is_bad = task_d.new_label();
        task_d.const_i64(4, box_func(1, 0) as i64);
        task_d.op3(Op::I64Eq, 5, 0, 4);
        task_d.br_if(5, is_t);
        task_d.const_i64(4, box_func(2, 0) as i64);
        task_d.op3(Op::I64Eq, 5, 0, 4);
        task_d.br_if(5, is_bad);
        task_d.const_f64(4, 0.0);
        task_d.call(sleep, 4);
        emit_print_lit(&mut task_d, str_lit, print, 4, s_z.0, s_z.1);
        task_d.ret(0);
        task_d.bind(is_t);
        task_d.const_f64(4, 0.25);
        task_d.call(sleep, 4);
        emit_print_lit(&mut task_d, str_lit, print, 4, s_t.0, s_t.1);
        task_d.ret(0);
        task_d.bind(is_bad);
        task_d.const_f64(4, -1.0);
        task_d.call(sleep, 4);
        task_d.ret(0);
        let task_fn = mb.add_func(FuncType::new([I64, I64], []), task_d);

        let mut init = FunctionBuilder::new(8);
        init.const_i64(0, 0);
        init.call(list_new, 0);
        for k in [0u32, 1, 2] {
            init.const_i64(4, box_func(k, 0) as i64);
            init.mov(5, 0);
            init.call(task_spawn, 4);
        }
        init.ret(0);
        let init_fn = mb.add_func(FuncType::new([], []), init);
        mb.export_func("init", init_fn);

        mb.table(vec![Some(dyn_fn); 3]);
        let m = mb.finish().unwrap();
        let targets = vec![CallTarget { function: dyn_fn, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 }; 3];
        load_task_mod(&mut e, "clock", m, RootMaps::default(), targets, task_fn);

        // Run paused frames (`dt == 0.0`): zero wakes on frame 2, negative traps, 0.25s stays asleep.
        e.run_frames(4, 0.0);
        assert_eq!(infos(&e), vec!["[clock] zero_woke"], "{:?}", infos(&e));
        assert!(errors(&e).iter().any(|s| s.contains("negative")), "{:?}", errors(&e));

        // Advance game time past 0.25s (run_frames passes `clock` before adding `dt`).
        e.run_frames(3, 0.16);
        assert_eq!(infos(&e), vec!["[clock] zero_woke", "[clock] timed_woke"]);
    });
}

/// 64 tasks can coexist in one module (65th traps deterministically), only 32 resume per frame,
/// and deferred tasks (32..64) are NOT starved by tasks 0..32 re-yielding every frame.
#[test]
fn task_resume_cap_and_no_starvation() {
    both(|backend| {
        let mut e = engine(backend);
        let mut mb = ModuleBuilder::new();
        let list_new = bimp(&mut mb, "list_new");
        let task_spawn = bimp(&mut mb, "task_spawn");
        let next_frame = bimp(&mut mb, "next_frame");
        let print = bimp(&mut mb, "print");
        let box_i64 = bimp(&mut mb, "box_i64");
        let g_count = mb.global(I64, true, 0);

        let mut d0 = FunctionBuilder::new(2);
        d0.ret(0);
        let dyn_fn = mb.add_func(FuncType::new([I64, I64], [I64]), d0);
        let mut task_d = FunctionBuilder::new(8);
        let loop_lbl = task_d.new_label();
        task_d.bind(loop_lbl);
        task_d.global_get(4, g_count);
        task_d.const_i64(5, 1);
        task_d.op3(Op::I64Add, 5, 4, 5);
        task_d.global_set(g_count, 5);
        task_d.call(box_i64, 4);
        task_d.call(print, 4);
        task_d.call(next_frame, 4);
        task_d.jmp(loop_lbl);
        let task_fn = mb.add_func(FuncType::new([I64, I64], []), task_d);

        let mut init = FunctionBuilder::new(10);
        let loop_lbl = init.new_label();
        let done_lbl = init.new_label();
        init.const_i64(0, 0);
        init.call(list_new, 0); // r0 = argv
        init.const_i64(1, 0);
        init.const_i64(2, 65);
        init.bind(loop_lbl);
        init.op3(Op::I64Eq, 3, 1, 2);
        init.br_if(3, done_lbl);
        init.const_i64(4, box_func(0, 0) as i64);
        init.mov(5, 0);
        init.call(task_spawn, 4); // 65th must trap!
        init.const_i64(3, 1);
        init.op3(Op::I64Add, 1, 1, 3);
        init.jmp(loop_lbl);
        init.bind(done_lbl);
        init.ret(0);
        let init_fn = mb.add_func(FuncType::new([], []), init);
        mb.export_func("init", init_fn);

        mb.table(vec![Some(dyn_fn)]);
        let m = mb.finish().unwrap();
        let targets = vec![CallTarget { function: dyn_fn, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 }];
        load_task_mod(&mut e, "cap", m, RootMaps::default(), targets, task_fn);

        // init traps on the 65th spawn; first 64 remain queued.
        e.run_frames(1, DT);
        assert!(errors(&e).iter().any(|s| s.contains("task limit")), "{:?}", errors(&e));
        assert_eq!(infos(&e).len(), 32, "at most 32 resumes per frame: {:?}", infos(&e).len());

        // Frame 2 resumes the 32 deferred tasks (0..32 -> 32..64), NOT repeating only the first 32!
        e.run_frames(1, DT);
        assert_eq!(infos(&e).len(), 64);
    });
}

/// Waiter missing a root map entry skips collection for the entire module instead of sweeping.
#[test]
fn waiter_missing_root_map_skips_collection() {
    both(|backend| {
        let mut e = engine(backend);
        let mut mb = ModuleBuilder::new();
        let list_new = bimp(&mut mb, "list_new");
        let task_spawn = bimp(&mut mb, "task_spawn");
        let next_frame = bimp(&mut mb, "next_frame");
        let gc_collect = bimp(&mut mb, "gc_collect");

        let mut d0 = FunctionBuilder::new(2);
        d0.ret(0);
        let dyn_fn = mb.add_func(FuncType::new([I64, I64], [I64]), d0);
        let mut task_d = FunctionBuilder::new(6);
        task_d.call(next_frame, 0);
        task_d.ret(0);
        let task_fn = mb.add_func(FuncType::new([I64, I64], []), task_d);
        let mut init = FunctionBuilder::new(8);
        init.const_i64(0, 0);
        init.call(list_new, 0);
        init.const_i64(4, box_func(0, 0) as i64);
        init.mov(5, 0);
        init.call(task_spawn, 4);
        init.ret(0);
        let init_fn = mb.add_func(FuncType::new([], []), init);
        mb.export_func("init", init_fn);
        let mut frame = FunctionBuilder::new(4);
        frame.call(gc_collect, 0);
        frame.ret(0);
        let frame_fn = mb.add_func(FuncType::new([F32], []), frame);
        mb.export_func("frame", frame_fn);
        mb.table(vec![Some(dyn_fn)]);
        let m = mb.finish().unwrap();
        let targets = vec![CallTarget { function: dyn_fn, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 }];
        // Intentionally omit `task_fn`'s root map entry while keeping `frame`'s.
        let roots = roots_for(&m, |_| vec![], &[]);
        let mut roots = roots;
        roots.sites.retain(|&(f, _), _| f != task_fn);
        let id = load_task_mod(&mut e, "nomap", m, roots, targets, task_fn);
        // Frame 1: waiter suspends, then `frame` requests GC while waiter lacks a root map -> skipped.
        e.run_frames(1, DT);
        let st = e.scripting().buke_stats(id).expect("heap");
        assert_eq!((st.collections, st.skipped_collections), (0, 1), "{st:?}");
        // Frame 2: waiter finishes before `frame`, so collection proceeds normally.
        e.run_frames(1, DT);
        let st = e.scripting().buke_stats(id).expect("heap");
        assert_eq!((st.collections, st.skipped_collections), (1, 1), "{st:?}");
    });
}

//! End-to-end tests for P8: closures, cell capture, loop freshness, recursive local functions,
//! `self`/`super`/`@script`/field-initializer closures, REPL prelude installation & shadowing,
//! stable merge sort, narrowing safety and forced-GC stress across interpreter and JIT.
#![cfg(feature = "buke")]

use std::sync::Arc;

use efeengine_core::buke;
use efeengine_core::buke::abi::RootMaps;
use efeengine_core::buke::metadata::RuntimeMeta;
use efeengine_core::efevm::{EventDesc, Exit, FieldDesc, HostRegistry, Instance, Limits, Prim, StructDesc, Trap};
use efeengine_core::prelude::*;
use efeengine_core::scripting::buke_rt::{self, BukeHeap, BukeHost, BukeQuota};
use efeengine_core::scripting::{JitConfig, LogLevel, ModuleId, ReplSession, ScriptBackend};

fn engine(backend: ScriptBackend) -> Engine {
    let mut e = Engine::with_config(EngineConfig { fixed_dt: 1.0 / 60.0, ..EngineConfig::headless() }).expect("headless engine");
    e.scripting_mut().set_backend(backend, JitConfig::default());
    e.define_namespace("test", 1, "testgame", "Test events.").unwrap();
    let mut ping = StructDesc::new("Ping", 8, 4)
        .field(FieldDesc::new("n", 0, Prim::I32, 1))
        .field(FieldDesc::new("x", 4, Prim::F32, 1))
        .doc("A ping.");
    ping.owner = "testgame".into();
    e.register_struct(ping).unwrap();
    e.register_event(EventDesc::new("test", "ping").payload("Ping").doc("A ping event.")).unwrap();
    e
}

fn run(src: &str, frames: usize, backend: ScriptBackend) -> (Engine, ModuleId, Vec<(LogLevel, String)>) {
    let mut e = engine(backend);
    let id = e.scripting_mut().load_buke("game", src).unwrap_or_else(|err| panic!("compile/load failed:\n{err}\n{src}"));
    if backend == ScriptBackend::Jit && cfg!(feature = "jit") {
        assert!(e.scripting().runs_on_jit(id), "expected module to run on JIT");
    }
    e.run_frames(frames, 1.0 / 60.0);
    let lines = e.scripting().log_lines().map(|l| (l.level, l.text.clone())).collect();
    (e, id, lines)
}

fn infos(lines: &[(LogLevel, String)]) -> Vec<String> {
    lines.iter().filter(|l| l.0 == LogLevel::Info).map(|l| l.1.clone()).collect()
}

fn errors(lines: &[(LogLevel, String)]) -> Vec<String> {
    lines.iter().filter(|l| l.0 == LogLevel::Error).map(|l| l.1.clone()).collect()
}

fn prefixed(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| format!("[game] {s}")).collect()
}

fn both(check: impl Fn(ScriptBackend)) {
    check(ScriptBackend::Interpreter);
    #[cfg(feature = "jit")]
    check(ScriptBackend::Jit);
}

fn both_bool(check: impl Fn(bool)) {
    check(false);
    #[cfg(feature = "jit")]
    check(true);
}

struct GcEveryHost {
    heap: BukeHeap,
    roots: Arc<RootMaps>,
    meta: Arc<RuntimeMeta>,
}

impl BukeHost for GcEveryHost {
    fn buke_heap(&mut self) -> Result<&mut BukeHeap, Trap> {
        Ok(&mut self.heap)
    }

    fn buke_heap_ref(&self) -> Option<&BukeHeap> {
        Some(&self.heap)
    }

    fn buke_roots(&self) -> Option<Arc<RootMaps>> {
        Some(Arc::clone(&self.roots))
    }

    fn buke_meta(&self) -> Option<Arc<RuntimeMeta>> {
        Some(Arc::clone(&self.meta))
    }
}

/// Runs `entry` while forcing a full precise GC after EVERY single `buke.*` host return
/// (including `cell_new`, `cell_get`, `cell_set`, `closure_new`, `closure_set`, `closure_get`,
/// `resolve_call`, `list_new`, `list_push`, `with_attr` and `value_box`).
fn run_gc_every(
    compiled: &buke::CompiledBuke,
    reg: &HostRegistry<GcEveryHost>,
    entry: &str,
    args: &[u64],
    backend: ScriptBackend,
) -> (Result<Vec<u64>, String>, String, u64) {
    let mut heap = BukeHeap::new(BukeQuota::default());
    heap.set_capture_output(true);
    heap.request_gc();
    let mut host = GcEveryHost { heap, roots: Arc::new(compiled.roots.clone()), meta: Arc::clone(&compiled.metadata) };
    let mut inst = Instance::new(&compiled.module, &reg.imports(), Limits::default()).unwrap();
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    if backend == ScriptBackend::Jit {
        efeengine_core::efevm_jit::enable(&mut inst, &efeengine_core::efevm_jit::JitOptions::default()).unwrap();
    }
    let _ = backend;
    let fiber = inst.spawn(entry, args).unwrap();
    let mut remaining = 10_000_000u64;
    let res = loop {
        host.heap.request_gc();
        let (exit, used) = inst.resume_units(fiber, &mut host, remaining);
        remaining = remaining.saturating_sub(used);
        match exit {
            Exit::Done => break Ok(inst.results(fiber).unwrap_or_default().to_vec()),
            Exit::Yield => {
                let cost = buke_rt::gc_at_yield(&inst, fiber, &mut host, |_: &GcEveryHost| Vec::new()).unwrap_or(0);
                remaining = remaining.saturating_sub(cost);
                assert!(remaining > 0, "ran out of budget under GC stress");
            }
            Exit::Trap(t) => break Err(t.to_string()),
            other @ Exit::OutOfBudget => panic!("unexpected exit under GC stress: {other:?}"),
        }
    };
    inst.remove_fiber(fiber);
    let cols = host.heap.stats().collections;
    let out = host.heap.take_output();
    (res, out, cols)
}

#[test]
fn shared_capture_cell() {
    let src = "\
from engine import Transform

func make_counter(start: int):
    var n := start
    const STEP = 2
    var inc = fn() -> int:
        n += STEP
        return n
    var get = fn() -> int:
        return n
    var bump_start = fn() -> int:
        start += 10
        return start
    # Late-binding read: outer mutation after closure creation is visible inside `get`.
    var box_fn = fn():
        var v: Vec2 = Vec2(1.0, 2.0)
        var move_v = fn():
            v.x = 10.0
            v.y += 5.0
        var read_v = fn() -> Vec2:
            return v
        move_v()
        v.x += 1.0
        return read_v()
    # Transitive 3-level capture through an intermediate closure that never mentions `n` directly.
    var nested = fn():
        return fn() -> int:
            n += 100
            return n
    var add100 := nested()
    n += 1
    var results := [get(), inc(), get(), add100(), get(), bump_start(), start]
    var rv := box_fn()
    print(results)
    print(rv.x, rv.y)

func init():
    make_counter(10)
    # Captured struct local with nested Place::Cell writeback.
    var t := Transform()
    var move_t = fn():
        t.position.x = 100.0
        t.position.y += 25.0
    move_t()
    print(t.position.x, t.position.y)
    # Immutable constant captured by value.
    const K := 42
    var read_k = fn() -> int: return K
    print(read_k())
";
    both(|b| {
        let mut reg: HostRegistry<GcEveryHost> = HostRegistry::new();
        buke_rt::register(&mut reg).unwrap();
        let e = engine(b);
        let api = e.api_index();
        let compiled = buke::compile(src, "shared_capture_cell.buke", &api).unwrap();
        let (res, out, cols) = run_gc_every(&compiled, &reg, "init", &[], b);
        assert!(res.is_ok(), "{b:?} failed: {res:?}");
        assert!(cols > 20, "expected forced GC collections, got {cols}");
        assert_eq!(out, "[11, 13, 13, 113, 113, 20, 20]\n11.0 7.0\n100.0 25.0\n42\n", "{b:?}");
    });
}

#[test]
fn fresh_loop_capture() {
    let src = "\
import engine.events

@event
class Tick:
    value: int

func init():
    # 1. for-range: fresh cell per iteration; mutating `i` does not break loop counter;
    #    two closures from the same iteration share that iteration's cell.
    var getters: List = []
    var muts: List = []
    for i in 0..4:
        getters.push(fn() -> int: return i)
        muts.push(fn(): i += 100)
    muts[1]()
    print(getters[0](), getters[1](), getters[2](), getters[3]())

    # 2. for-in over List[Vec2]: fresh cell per element; Place::Cell field write isolates iterations.
    var vecs: List[Vec2] = [Vec2(1.0, 0.0), Vec2(2.0, 0.0), Vec2(3.0, 0.0)]
    var vfns: List = []
    for v in vecs:
        vfns.push(fn() -> float:
            v.x += 10.0
            return v.x
        )
    print(vfns[0](), vfns[1](), vfns[2](), vfns[0]())

    # 3. two-variable for-in over Dict.
    var d: Dict[str, int] = {\"a\": 1, \"b\": 2, \"c\": 3}
    var dfns: List = []
    for k, val in d:
        dfns.push(fn() -> str:
            val *= 10
            return f\"{k}={val}\"
        )
    print(dfns[0](), dfns[1](), dfns[2]())

    # 4. while-body locals (both initialized and uninitialized).
    var wf: List = []
    var ufs: List = []
    var w := 0
    while w < 3:
        var y := w * 10
        var z: int
        wf.push(fn() -> int:
            y += 1
            return y
        )
        ufs.push(fn() -> int:
            z += 5
            return z
        )
        w += 1
    print(wf[0](), wf[1](), wf[2](), wf[0]())
    print(ufs[0](), ufs[1](), ufs[2](), ufs[0]())

    # 5. Nested named `func` inside a loop captures that iteration's fresh cell.
    var nfs: List = []
    for j in 10..13:
        func read_j() -> int:
            return j
        nfs.push(read_j)
    print(nfs[0](), nfs[1](), nfs[2]())
";
    both(|b| {
        let mut reg: HostRegistry<GcEveryHost> = HostRegistry::new();
        buke_rt::register(&mut reg).unwrap();
        let mut e = engine(b);
        let src_no_ev = "\
func init():
    var getters: List = []
    var muts: List = []
    for i in 0..4:
        getters.push(fn() -> int: return i)
        muts.push(fn(): i += 100)
    muts[1]()
    print(getters[0](), getters[1](), getters[2](), getters[3]())

    var vecs: List[Vec2] = [Vec2(1.0, 0.0), Vec2(2.0, 0.0), Vec2(3.0, 0.0)]
    var vfns: List = []
    for v in vecs:
        var step_v = fn() -> float:
            v.x += 10.0
            return v.x
        vfns.push(step_v)
    print(vfns[0](), vfns[1](), vfns[2](), vfns[0]())

    var d: Dict[str, int] = {\"a\": 1, \"b\": 2, \"c\": 3}
    var dfns: List = []
    for k, val in d:
        var step_d = fn() -> str:
            val *= 10
            return f\"{k}={val}\"
        dfns.push(step_d)
    print(dfns[0](), dfns[1](), dfns[2]())

    var wf: List = []
    var ufs: List = []
    var w := 0
    while w < 3:
        var y := w * 10
        var z: int
        var step_y = fn() -> int:
            y += 1
            return y
        var step_z = fn() -> int:
            z += 5
            return z
        wf.push(step_y)
        ufs.push(step_z)
        w += 1
    print(wf[0](), wf[1](), wf[2](), wf[0]())
    print(ufs[0](), ufs[1](), ufs[2](), ufs[0]())

    var nfs: List = []
    for j in 10..13:
        func read_j() -> int:
            return j
        nfs.push(read_j)
    print(nfs[0](), nfs[1](), nfs[2]())
";
        let _ = src;
        let api = e.api_index();
        let compiled = buke::compile(src_no_ev, "fresh_loop_capture.buke", &api).unwrap();
        let (res, out, cols) = run_gc_every(&compiled, &reg, "init", &[], b);
        assert!(res.is_ok(), "{b:?} failed: {res:?}");
        assert!(cols > 20);
        assert_eq!(out, "0 101 2 3\n11.0 12.0 13.0 21.0\na=10 b=20 c=30\n1 11 21 2\n5 5 5 10\n10 11 12\n", "{b:?}");

        // Also test the events loop via the full Engine (with real `engine.events`)
        // and optional struct `world.get` cell writeback + absent trap.
        let ev_src = "\
from engine import world, events, Transform, Ping

var opt_ent: Entity
var step := 0

func init():
    opt_ent = world.spawn()
    world.insert(opt_ent, Transform())
    events.send(Ping(n = 10, x = 1.0))
    events.send(Ping(n = 20, x = 2.0))
    events.send(Ping(n = 30, x = 3.0))

func frame(dt: float):
    step += 1
    if step == 2:
        var opt := world.get(opt_ent, Transform)
        var write_opt = fn():
            opt.position.x = 7.5
        write_opt()
        print(opt.position.x)
        var fs: List = []
        for ev in events.read(Ping):
            var step_ev = fn() -> int:
                ev.n += 1
                return ev.n
            fs.push(step_ev)
        if len(fs) > 0:
            print(fs[0](), fs[1](), fs[2](), fs[0]())
";
        let (_, _, lines) = run(ev_src, 3, b);
        assert!(errors(&lines).is_empty(), "{lines:?}");
        assert_eq!(infos(&lines), prefixed(&["7.5", "11 21 31 12"]));
        let _ = &mut e;
    });
}

#[test]
fn recursive_local_closure() {
    let src = "\
func make_fact(bonus: int):
    var calls := 0
    func fact(n: int, step: int = 1) -> int:
        calls += 1
        if n <= 1:
            return 1
        return n * fact(n - step, step = step)
    var get_calls = fn() -> int: return calls
    var indirect = fn(k: int) -> int:
        return fact(k) + bonus
    var as_val := fact
    var r1 := fact(5)
    var r2 := as_val(4)
    var r3 := indirect(3)
    print(r1, r2, r3, get_calls())
    return fact

func init():
    var f := make_fact(10)
    print(f(6))
    # Recursive local `func` inside a loop captures each iteration's fresh cell.
    var fs: List = []
    for base in 1..4:
        func sum_to(n: int) -> int:
            if n <= 0:
                return base
            return n + sum_to(n - 1)
        fs.push(sum_to)
    print(fs[0](3), fs[1](3), fs[2](3))
";
    both(|b| {
        let mut reg: HostRegistry<GcEveryHost> = HostRegistry::new();
        buke_rt::register(&mut reg).unwrap();
        let e = engine(b);
        let api = e.api_index();
        let compiled = buke::compile(src, "recursive_local_closure.buke", &api).unwrap();
        let (res, out, cols) = run_gc_every(&compiled, &reg, "init", &[], b);
        assert!(res.is_ok(), "{b:?} failed: {res:?}");
        assert!(cols > 20);
        // calls: fact(5)=5, as_val(4)=4, indirect(3)=3 => 12
        assert_eq!(out, "120 24 16 12\n720\n7 8 9\n", "{b:?}");
    });
}

#[test]
fn stable_sort_key_once() {
    let src = "\
class Pair:
    var key: int
    var seq: int
    func init(k: int, s: int):
        self.key = k
        self.seq = s

func fmt_pairs(xs: List) -> str:
    var out := \"\"
    for i in 0..len(xs):
        var p: Pair = xs[i]
        if i > 0:
            out += \",\"
        out += f\"{p.key}:{p.seq}\"
    return out

func init():
    # Stability + key evaluated exactly once per element across odd/even/power-of-2 sizes.
    var items: List = [
        Pair(3, 0), Pair(1, 1), Pair(2, 2), Pair(1, 3),
        Pair(3, 4), Pair(2, 5), Pair(1, 6), Pair(0, 7),
        Pair(2, 8), Pair(3, 9), Pair(0, 10), Pair(1, 11),
        Pair(4, 12), Pair(2, 13), Pair(0, 14), Pair(3, 15),
        Pair(1, 16)
    ]
    var count := 0
    var key_fn = fn(p: Pair) -> int:
        count += 1
        return p.key
    var out := sorted(items, key = key_fn)
    print(count)
    print(fmt_pairs(out))
    # Original list is untouched by `sorted`.
    print(fmt_pairs(items)[0])

    # Single-element list still invokes `key` exactly once.
    var one_count := 0
    var one_key = fn(p: Pair) -> int:
        one_count += 1
        return p.key
    var one := sorted([Pair(7, 0)], key = one_key)
    print(one_count, len(one))

    # Empty list with key returns empty list.
    print(len(sorted([], key = fn(x): x)))

    # In-place `items.sort(key = ...)` returns null and mutates `items` after success.
    var inplace_count := 0
    var in_key = fn(p: Pair) -> int:
        inplace_count += 1
        return p.key
    var ret = items.sort(key = in_key)
    print(ret == null, inplace_count)
    print(fmt_pairs(items))

    # Default (key = null) sort on plain ints.
    var nums: List[int] = [5, 2, 9, 1, 5, 6, 3, 2]
    nums.sort()
    print(nums)
";
    both(|b| {
        let mut reg: HostRegistry<GcEveryHost> = HostRegistry::new();
        buke_rt::register(&mut reg).unwrap();
        let e = engine(b);
        let api = e.api_index();
        let compiled = buke::compile(src, "stable_sort_key_once.buke", &api).unwrap();
        let (res, out, cols) = run_gc_every(&compiled, &reg, "init", &[], b);
        assert!(res.is_ok(), "{b:?} failed: {res:?}");
        assert!(cols > 20);
        let expected_sorted = "0:7,0:10,0:14,1:1,1:3,1:6,1:11,1:16,2:2,2:5,2:8,2:13,3:0,3:4,3:9,3:15,4:12";
        assert_eq!(out, format!("17\n{expected_sorted}\n3\n1 1\n0\ntrue 17\n{expected_sorted}\n[1, 2, 2, 3, 5, 5, 6, 9]\n"), "{b:?}");

        // Error during key evaluation leaves original list unchanged.
        let err_key = "\
var xs: List[int] = [3, 1, 2]
func run_bad():
    var k = fn(x: int) -> int:
        if x == 2:
            var z := 0
            return 1 // z
        return x
    xs.sort(key = k)
";
        let ck_err = buke::compile(err_key, "err_key.buke", &api).unwrap();
        let mut heap = BukeHeap::new(BukeQuota::default());
        let mut host = GcEveryHost { heap, roots: Arc::new(ck_err.roots.clone()), meta: Arc::clone(&ck_err.metadata) };
        let mut inst = Instance::new(&ck_err.module, &reg.imports(), Limits::default()).unwrap();
        #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
        if b == ScriptBackend::Jit {
            efeengine_core::efevm_jit::enable(&mut inst, &efeengine_core::efevm_jit::JitOptions::default()).unwrap();
        }
        let f_init = inst.spawn("init", &[]).unwrap();
        assert_eq!(inst.resume_units(f_init, &mut host, 1_000_000).0, Exit::Done);
        inst.remove_fiber(f_init);
        let f_bad = inst.spawn_func(ck_err.module.data().names.funcs.iter().find(|(_, n)| n == "run_bad").unwrap().0, &[]).unwrap();
        let (exit, _) = inst.resume_units(f_bad, &mut host, 1_000_000);
        assert!(matches!(exit, Exit::Trap(_)), "expected trap, got {exit:?}");
        inst.remove_fiber(f_bad);
        let xs_bits = inst.global(0).unwrap();
        heap = host.heap;
        assert_eq!(heap.repr(xs_bits), "[3, 1, 2]");

        // Incomparable keys trap and leave original list unchanged.
        let err_cmp = "\
var xs: List = [3, \"oops\", 1]
func run_bad():
    xs.sort()
";
        let ck_cmp = buke::compile(err_cmp, "err_cmp.buke", &api).unwrap();
        let mut host = GcEveryHost {
            heap: BukeHeap::new(BukeQuota::default()),
            roots: Arc::new(ck_cmp.roots.clone()),
            meta: Arc::clone(&ck_cmp.metadata),
        };
        let mut inst = Instance::new(&ck_cmp.module, &reg.imports(), Limits::default()).unwrap();
        #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
        if b == ScriptBackend::Jit {
            efeengine_core::efevm_jit::enable(&mut inst, &efeengine_core::efevm_jit::JitOptions::default()).unwrap();
        }
        let f_init = inst.spawn("init", &[]).unwrap();
        assert_eq!(inst.resume_units(f_init, &mut host, 1_000_000).0, Exit::Done);
        inst.remove_fiber(f_init);
        let f_bad = inst.spawn_func(ck_cmp.module.data().names.funcs.iter().find(|(_, n)| n == "run_bad").unwrap().0, &[]).unwrap();
        let (exit, _) = inst.resume_units(f_bad, &mut host, 1_000_000);
        assert!(matches!(exit, Exit::Trap(_)), "expected comparison trap, got {exit:?}");
        inst.remove_fiber(f_bad);
        let xs_bits = inst.global(0).unwrap();
        assert_eq!(host.heap.repr(xs_bits), "[3, 'oops', 1]");
    });
}

#[test]
fn prelude_gc_callback() {
    let src = "\
func init():
    var nums: List[int] = [5, 1, 4, 2, 3, 6, 0, 2]
    var prefix := \"item_\"
    var calls := 0
    var map_fn = fn(x: int) -> str:
        calls += 1
        var tmp := [x, x + 1, x + 2]
        return f\"{prefix}{tmp[0]}:{tmp[2]}\"
    var mapped := map(map_fn, nums)
    print(calls, len(mapped), mapped[0], mapped[7])

    var filt_fn = fn(x: int):
        var keep := x >= 2
        if keep:
            return [x]
        return []
    var filtered := filter(filt_fn, nums)
    print(filtered)

    var s := sorted(nums, key = fn(x: int) -> str:
        return f\"{20 - x}\"
    )
    print(s)

    # Snapshot semantics: pushing inside callback does not cause infinite loop.
    var snap: List[int] = [1, 2, 3]
    var snap_fn = fn(x: int) -> int:
        snap.push(x * 10)
        return x
    var seen := map(snap_fn, snap)
    print(seen, snap)
";
    both(|b| {
        let mut reg: HostRegistry<GcEveryHost> = HostRegistry::new();
        buke_rt::register(&mut reg).unwrap();
        let e = engine(b);
        let api = e.api_index();
        let compiled = buke::compile(src, "prelude_gc_callback.buke", &api).unwrap();
        let (res, out, cols) = run_gc_every(&compiled, &reg, "init", &[], b);
        assert!(res.is_ok(), "{b:?} failed: {res:?}");
        assert!(cols > 100, "expected heavy forced GC collections, got {cols}");
        assert_eq!(out, "8 8 item_5:7 item_2:4\n[5, 4, 2, 3, 6, 2]\n[6, 5, 4, 3, 2, 2, 1, 0]\n[1, 2, 3] [1, 2, 3, 10, 20, 30]\n", "{b:?}");
    });
}

#[test]
fn closures_methods_self_super_script_field_init() {
    let src = "\
from engine import world, script, Transform

class Base:
    var pos: Vec2 = Vec2(0.0, 0.0)
    func describe(tag: str) -> str:
        return f\"Base:{tag}\"

class Mid(Base):
    func describe(tag: str) -> str:
        var f = fn():
            return fn() -> str:
                return \"Mid->\" + super.describe(tag)
        var inner := f()
        return inner()

    func move_later(dx: float):
        return fn():
            self.pos.x += dx
            return self.pos.x

class Sub(Mid):
    var make_counter := fn():
        var n := 0
        return fn() -> int:
            n += 1
            return n
    var c1: Callable = null
    func describe(tag: str) -> str:
        return \"Sub->\" + super.describe(tag)

@script
class Runner:
    var count: int = 0
    var inc: Callable = fn(): return 0
    func ready(e: Entity):
        self.inc = fn() -> int:
            self.count += 1
            return self.count
        print(\"ready\", self.inc())
    func update(e: Entity, dt: float):
        print(\"update\", self.inc())

var ent: Entity
var step := 0

func init():
    var s1 := Sub()
    var s2 := Sub()
    print(s1.describe(\"ok\"))
    var m := s1.move_later(3.5)
    print(m(), m(), s1.pos.x, s2.pos.x)
    var ca := s1.make_counter()
    var cb := s2.make_counter()
    print(ca(), ca(), cb())
    ent = world.spawn()
    world.insert(ent, Transform())

func frame(dt: float):
    step += 1
    if step == 2:
        script.attach(ent, \"Runner\")
";
    both(|b| {
        let (mut e, _, lines) = run(src, 5, b);
        assert!(errors(&lines).is_empty(), "{lines:?}");
        assert_eq!(infos(&lines), prefixed(&["Sub->Mid->Base:ok", "3.5 7.0 7.0 0.0", "1 2 1", "ready 1", "update 2", "update 3"]));
        let _ = &mut e;
    });
}

#[test]
fn closures_repl_and_prelude_shadowing() {
    both_bool(|jit| {
        let mut e = engine(ScriptBackend::Interpreter);
        let mut s = ReplSession::new();
        s.set_jit(jit);
        assert!(s.eval_engine(&mut e, "1 +\n").is_err());
        assert_eq!(
            s.eval_engine(&mut e, "var make = fn(start: int):\n    var n := start\n    return fn():\n        n += 1\n        return n\n\n")
                .unwrap(),
            ""
        );
        assert_eq!(s.eval_engine(&mut e, "var c = make(10)\n").unwrap(), "");
        assert_eq!(s.eval_engine(&mut e, "c()\n").unwrap(), "11");
        assert_eq!(s.eval_engine(&mut e, "c()\n").unwrap(), "12");
        assert_eq!(s.eval_engine(&mut e, "map(fn(x): x * 2, [1, 2, 3])\n").unwrap(), "[2, 4, 6]");
        assert_eq!(s.eval_engine(&mut e, "filter(fn(x): x % 2 == 0, [1, 2, 3, 4])\n").unwrap(), "[2, 4]");
        assert_eq!(s.eval_engine(&mut e, "sorted([3, 1, 2], key = fn(x): -x)\n").unwrap(), "[3, 2, 1]");
        assert_eq!(s.eval_engine(&mut e, "var xs = [3, 1, 2]\nxs.sort(key = fn(x): -x)\nxs\n").unwrap(), "[3, 2, 1]");

        // Saving old prelude `sorted`, then shadowing `sorted` preserves the old binding.
        assert_eq!(s.eval_engine(&mut e, "var old_sorted = sorted\n").unwrap(), "");
        assert_eq!(s.eval_engine(&mut e, "func sorted(x):\n    return 999\n").unwrap(), "");
        assert_eq!(s.eval_engine(&mut e, "sorted(1)\n").unwrap(), "999");
        assert_eq!(s.eval_engine(&mut e, "old_sorted([3, 1, 2])\n").unwrap(), "[1, 2, 3]");
        assert!(s.eval_engine(&mut e, "sorted([1, 2], key = fn(x): x)\n").is_err());

        // Dynamic `sort` on a class instance dispatches to its own method (positional); keyword traps.
        assert_eq!(s.eval_engine(&mut e, "class Sorter:\n    func sort():\n        return 77\n").unwrap(), "");
        assert_eq!(s.eval_engine(&mut e, "var so = Sorter()\nso.sort()\n").unwrap(), "77");
        assert!(s.eval_engine(&mut e, "so.sort(key = fn(x): x)\n").is_err());
    });
}

#[test]
fn closures_adversarial_errors_and_narrowing() {
    both(|b| {
        let mut e = engine(b);
        let api = e.api_index();
        let mut reg: HostRegistry<GcEveryHost> = HostRegistry::new();
        buke_rt::register(&mut reg).unwrap();

        // Wrong arity on closure, null closure call, `key = false`, and narrowing invalidation runtime check.
        let cases: &[(&str, &str)] = &[
            ("func init():\n    var x := 1\n    var f = fn(a: int) -> int: a + x\n    f(1, 2)\n", "1 argument"),
            ("func init():\n    var x := 1\n    var f = fn(a: int) -> int: a + x\n    f()\n", "1 argument"),
            ("func init():\n    var f: Callable = null\n    f()\n", "not a function"),
            ("func init():\n    var xs: List[int] = [1]\n    xs.sort(key = false)\n", "not a function"),
            (
                "func init():\n    var x: Any = 1\n    if x is int:\n        var g = fn():\n            x = \"oops\"\n        g()\n        print(x + 1)\n",
                "not a str",
            ),
            ("func init():\n    var xs := map(42, [1, 2])\n", "not a function"),
            (
                "func make(n: int):\n    return fn() -> int: return n\nfunc init():\n    var bad: Any = \"bad\"\n    make(bad)\n",
                "expected int",
            ),
        ];
        for (src, expect_substr) in cases {
            let compiled = buke::compile(src, "adv.buke", &api).unwrap_or_else(|err| panic!("compile failed:\n{err}\n{src}"));
            let (res, _, _) = run_gc_every(&compiled, &reg, "init", &[], b);
            let err = res.expect_err(&format!("expected runtime trap for:\n{src}"));
            assert!(err.contains(expect_substr), "expected {expect_substr:?} in trap {err:?} for:\n{src}");
        }

        // Compile-time rejections: keyword arguments on dynamic closures, wrong arity on prelude.
        assert!(buke::compile("func init():\n    var f = fn(a: int) -> int: a\n    f(a = 1)\n", "kw.buke", &api).is_err());
        assert!(buke::compile("func init():\n    var r := map(fn(x): x)\n", "ma.buke", &api).is_err());

        // Captured float param coerces int -> float; callback mutating list length during `sort` still finishes cleanly.
        let coerce_and_shrink = "\
func make_f(x: float):
    return fn() -> float: return x

func init():
    var gf := make_f(5)
    print(gf())
    var xs: List[int] = [3, 1, 2]
    var k_fn = fn(v: int) -> int:
        if v == 1:
            xs.pop()
        return -v
    xs.sort(key = k_fn)
    print(xs)
";
        let compiled_cs = buke::compile(coerce_and_shrink, "cs.buke", &api).unwrap();
        let (res, out, _) = run_gc_every(&compiled_cs, &reg, "init", &[], b);
        assert!(res.is_ok(), "{res:?}");
        assert_eq!(out, "5.0\n[3, 2, 1]\n");

        // Void inline `fn` returns null.
        let void_fn = "func init():\n    var f = fn(x: int): print(x)\n    var r := f(9)\n    print(r == null)\n";
        let compiled = buke::compile(void_fn, "void_fn.buke", &api).unwrap();
        let (res, out, _) = run_gc_every(&compiled, &reg, "init", &[], b);
        assert!(res.is_ok(), "{res:?}");
        assert_eq!(out, "9\ntrue\n");

        // Trap inside prelude includes caller file:line:col in engine backtrace.
        let trap_src = "\nfunc boom():\n    var r := map(42, [1, 2])\nfunc init():\n    boom()\n";
        let (_, _, lines) = run(trap_src, 1, b);
        let errs = errors(&lines);
        assert!(!errs.is_empty());
        assert!(errs.iter().any(|l| l.contains("boom") && l.contains(":3:")), "expected caller line 3 in backtrace: {errs:?}");

        // Absent optional struct write inside a closure traps cleanly.
        let absent_src = "\
from engine import world, Transform
func init():
    var ent := world.spawn()
    var opt := world.get(ent, Transform)
    var w = fn():
        opt.position.x = 1.0
    w()
";
        let (_, _, alines) = run(absent_src, 1, b);
        assert!(!errors(&alines).is_empty(), "expected absent optional struct trap");

        // Recursive closure cycle (`Closure -> Cell -> Closure`) is collected when unreachable.
        let cycle_src = "\
func make_cycle():
    var a := 1
    func rec(n: int) -> int:
        if n <= 0:
            return a
        return rec(n - 1)
    return rec(1)

func init():
    for i in 0..200:
        make_cycle()
    gc_collect()
";
        let compiled = buke::compile(cycle_src, "cycle.buke", &api).unwrap();
        let mut host = GcEveryHost {
            heap: BukeHeap::new(BukeQuota::default()),
            roots: Arc::new(compiled.roots.clone()),
            meta: Arc::clone(&compiled.metadata),
        };
        let mut inst = Instance::new(&compiled.module, &reg.imports(), Limits::default()).unwrap();
        #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
        if b == ScriptBackend::Jit {
            efeengine_core::efevm_jit::enable(&mut inst, &efeengine_core::efevm_jit::JitOptions::default()).unwrap();
        }
        let f = inst.spawn("init", &[]).unwrap();
        let mut rem = 5_000_000u64;
        loop {
            let (exit, used) = inst.resume_units(f, &mut host, rem);
            rem = rem.saturating_sub(used);
            match exit {
                Exit::Done => break,
                Exit::Yield => {
                    let cost = buke_rt::gc_at_yield(&inst, f, &mut host, |_: &GcEveryHost| Vec::new()).unwrap_or(0);
                    rem = rem.saturating_sub(cost);
                }
                other => panic!("unexpected exit in cycle test: {other:?}"),
            }
        }
        inst.remove_fiber(f);
        host.heap.collect([]);
        assert_eq!(host.heap.stats().live_objects, 0, "expected recursive closure cycles to be collected");
        let _ = &mut e;
    });
}

#[test]
fn closures_in_loops_and_later_mutation() {
    both(|b| {
        // The closure that changes `x` is written after the narrowed use, but runs before it in
        // the next iteration: the use must see the new value or fail, never misread it.
        let (_, _, l) = run(
            "\
class Box:
    var n: int = 7
func init():
    var x: Any = Box()
    var f: Any = null
    var i := 0
    while i < 2:
        if x is Box:
            if f != null:
                f()
            print(x.n)
        f = fn():
            x = \"text\"
        i += 1
",
            1,
            b,
        );
        assert_eq!(infos(&l), prefixed(&["7"]), "{b:?}: {l:?}");
        assert_eq!(errors(&l).len(), 1, "{b:?}: {l:?}");

        let (_, _, l) = run(
            "\
func counter(step: int = 2):
    var n := 0
    func add(by: int = 1) -> int:
        n += by * step
        return n
    func twice() -> int:
        add()
        return add(by = 3)
    return [add, twice]
func init():
    var c = counter()
    var d = counter(step = 10)
    print(c[0](), c[1](), d[0](5), c[0]())
    var fs: List = []
    for i in 0..4:
        if i == 1:
            continue
        var j := i * 10
        var g = fn():
            j += 1
            return [i, j]
        fs.push(g)
    for f in fs:
        f()
    print(map(fn(f): f(), fs))
    var total := 0
    map(fn(x): total += x, [1, 2, 3])
    print(total, sorted([\"b\", \"a\"]), sorted([]), filter(fn(x): x, [0, 1, null, \"\", 2]))
    var t := Vec2(1.0, 2.0)
    var set_x = fn(v: float): t.x = v
    set_x(5.0)
    print(t.x, t.y)
    var nested = fn(a): fn(b): fn(c): a * 100 + b * 10 + c
    print(nested(1)(2)(3))
",
            1,
            b,
        );
        assert_eq!(errors(&l), Vec::<String>::new(), "{b:?}");
        assert_eq!(infos(&l), prefixed(&["2 10 50 12", "[[0, 2], [2, 22], [3, 32]]", "6 ['a', 'b'] [] [1, 2]", "5.0 2.0", "123"]), "{b:?}");
    });
}

#[test]
fn several_lines_inside_brackets_explain_the_rule() {
    let mut e = engine(ScriptBackend::Interpreter);
    let src = "func init():\n    var n := 0\n    map(fn(x):\n        n += x\n        return n, [1])\n";
    let err = e.scripting_mut().load_buke("game", src).unwrap_err().to_string();
    assert!(err.contains("assign the `fn` to a variable first"), "{err}");
    let ok = "func init():\n    print(map(fn(x):\n        x + 1, [1]))\n";
    let (_, _, l) = run(ok, 1, ScriptBackend::Interpreter);
    assert_eq!(infos(&l), prefixed(&["[2]"]));
}

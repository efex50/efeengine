//! End-to-end tests for P7: plain classes, inheritance, virtual dispatch, `super`, bound methods,
//! dynamic calls (`DYN_SIG` trampolines), `Any` receivers, `is T` / `is not T` narrowing, `@script`
//! `ScriptInstance` compatibility, REPL redefinition, GC windows and raw entity arrival exclusion.
#![cfg(feature = "buke")]

use std::sync::Arc;

use efeengine_core::buke;
use efeengine_core::buke::abi::{self, RootMaps};
use efeengine_core::buke::metadata::RuntimeMeta;
use efeengine_core::efevm::{Exit, ExportKind, HostRegistry, Instance, Limits, Trap, ValType};
use efeengine_core::prelude::*;
use efeengine_core::scripting::buke_rt::{self, BukeHeap, BukeHost, BukeQuota};
use efeengine_core::scripting::{JitConfig, LogLevel, ModuleId, ReplSession, ScriptBackend};

fn engine(backend: ScriptBackend) -> Engine {
    let mut e = Engine::with_config(EngineConfig { fixed_dt: 1.0 / 60.0, ..EngineConfig::headless() }).expect("headless engine");
    e.scripting_mut().set_backend(backend, JitConfig::default());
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

/// Runs `entry` while requesting a full precise GC after EVERY single `buke.*` host return
/// (including `resolve_call`, `resolve_attr_call`, `resolve_method`, `list_new`, `list_push`,
/// `new_obj`, `bind_method`, `get_attr`, `with_attr` and `box_entity`).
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
    let mut remaining = 5_000_000u64;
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
fn virtual_dispatch_three_levels() {
    both(|b| {
        let src = "\
var init_log: List[str] = []

func mark(tag: str) -> int:
    init_log.push(tag)
    return len(init_log)

class A:
    var a_order: int = mark(\"A.field\")
    var items: List[int] = []
    func init(x: int):
        init_log.push(\"A.init\")
        self.items.push(x)
    func greet(n: int = 1) -> str:
        return f\"A({n})\"
    func chain() -> str:
        return \"A\"

class B(A):
    var b_order: int = mark(\"B.field\")
    func init(x: int):
        super.init(x)
        init_log.push(\"B.init\")
    func greet(n: int = 1) -> str:
        return f\"B({n})+\" + super.greet(n + 1)
    func chain() -> str:
        return \"B->\" + super.chain()

class C(B):
    var c_order: int = mark(\"C.field\")
    func init(x: int):
        super.init(x)
        init_log.push(\"C.init\")
    func greet(n: int = 1) -> str:
        return f\"C({n})+\" + super.greet(n + 1)
    func chain() -> str:
        return \"C->\" + super.chain()

func call_as_a(x: A) -> str:
    return x.greet() + \"|\" + x.chain()

func init():
    var c1: A = C(10)
    var c2: A = C(20)
    var b1: A = B(5)
    var a1: A = A(1)
    print(call_as_a(c1))
    print(call_as_a(b1))
    print(call_as_a(a1))
    print(init_log)
    # Mutable default lists must be fresh per object.
    c1.items.push(99)
    print(c1.items, c2.items)
";
        let (_e, _id, lines) = run(src, 1, b);
        assert_eq!(errors(&lines), Vec::<String>::new(), "{lines:?}");
        assert_eq!(
            infos(&lines),
            prefixed(&[
                "C(1)+B(2)+A(3)|C->B->A",
                "B(1)+A(2)|B->A",
                "A(1)|A",
                "['A.field', 'B.field', 'C.field', 'A.init', 'B.init', 'C.init', 'A.field', 'B.field', 'C.field', 'A.init', 'B.init', 'C.init', 'A.field', 'B.field', 'A.init', 'B.init', 'A.field', 'A.init']",
                "[10, 99] [20]",
            ])
        );
    });
}

#[test]
fn typed_field_defaults_nested_place_and_null_checks() {
    both(|b| {
        let src = "\
from engine import Transform

class Node:
    var i: int
    var f: float
    var flag: bool
    var s: str
    var xs: List[int]
    var d: Dict[str, int]
    var v2: Vec2
    var v3: Vec3
    var t: Transform
    var next: Node
    var cb: Callable

var gets := 0
var holder: Node = Node()

func get_holder() -> Node:
    gets += 1
    return holder

func init():
    var n := Node()
    print(n.i, n.f, n.flag, len(n.s), len(n.xs), len(n.d))
    print(n.v2.x, n.v2.y, n.v3.x, n.v3.y, n.v3.z)
    print(n.t.position.x, n.t.position.y, n.t.rotation)
    print(n.next is null, n.cb is null)
    get_holder().t.position.x += 7.5
    print(gets, holder.t.position.x)
    holder.v2.y += 3.0
    print(holder.v2.x, holder.v2.y)
";
        let (_e, _id, lines) = run(src, 1, b);
        assert_eq!(errors(&lines), Vec::<String>::new(), "{lines:?}");
        assert_eq!(infos(&lines), prefixed(&["0 0.0 false 0 0 0", "0.0 0.0 0.0 0.0 0.0", "0.0 0.0 0.0", "true true", "1 7.5", "0.0 3.0",]));

        // Dereferencing a null class field or calling a null Callable field traps cleanly.
        let (_, _, err_cls) = run("class N:\n    var next: N\nfunc init():\n    var n := N()\n    print(n.next.next)\n", 1, b);
        assert!(!errors(&err_cls).is_empty(), "expected null class dereference trap: {err_cls:?}");
        // The same holds for a direct call (no subclass) of a method that never touches `self`.
        for sub in ["", "class Q(P):\n    pass\n"] {
            let src = format!(
                "class P:\n    func hi() -> str:\n        return \"hi\"\n{sub}class H:\n    var p: P\nfunc init():\n    var h := H()\n    print(h.p.hi())\n"
            );
            let (_, _, l) = run(&src, 1, b);
            assert!(infos(&l).is_empty() && errors(&l).iter().any(|m| m.contains("expected instance, got null")), "{l:?}");
        }
        let (_, _, err_cb) = run("class N:\n    var cb: Callable\nfunc init():\n    var n := N()\n    n.cb()\n", 1, b);
        assert!(!errors(&err_cb).is_empty(), "expected null callable call trap: {err_cb:?}");
    });
}

#[test]
fn bound_methods_func_values_and_any_receivers() {
    both(|b| {
        let src = "\
from engine import Transform

func add(a: int, b: int = 10) -> int:
    return a + b

class Bag:
    var hp: int = 10
    var cb: Callable
    var t: Transform = Transform(position = Vec2(1.0, 2.0))
    func hit(dmg: int = 2) -> int:
        self.hp -= dmg
        return self.hp
    func push(x: int) -> int:
        self.hp += x
        return self.hp
    func len() -> str:
        return f\"hp={self.hp}\"
    func remove(k: int) -> int:
        self.hp -= k
        return self.hp

func make_bag() -> Any:
    return Bag()

func make_tr() -> Any:
    return Transform(position = Vec2(3.0, 4.0))

func use_dyn(x: Any):
    print(x.push(5))
    print(x.len())
    print(x.remove(3))
    print(x.hp)
    x.hp = 40
    print(x.hp)

func take_cb(f: Callable) -> int:
    return f()

func init():
    var bag := Bag()
    var bound = bag.hit
    print(bound(3))
    print(bound())
    # Receiver survives GC even when original local is overwritten.
    bag = Bag()
    gc_collect()
    print(bound(1))
    # Capture-free top-level function as a value, with defaults filled by trampoline.
    var f: Callable = add
    print(f(5), f(5, 20))
    bag.cb = f
    print(bag.cb(7))
    # Any receiver dispatches user methods vs built-in list/dict/str methods at runtime.
    use_dyn(bag)
    var lst: Any = [1, 2]
    lst.push(3)
    print(lst.len(), lst.is_empty(), lst.pop())
    var d: Any = {\"a\": 9}
    print(d.has(\"a\"), d.get(\"a\"), d.keys(), d.len())
    # Write through Any temporary: legal for an instance, traps for a value.
    var tmp: Any = make_bag()
    tmp.t.position.x += 10.0
    print(tmp.t.position.x)
    make_bag().hp = 77
    print(take_cb(bound))
";
        let (_e, _id, lines) = run(src, 1, b);
        assert_eq!(errors(&lines), Vec::<String>::new(), "{lines:?}");
        assert_eq!(
            infos(&lines),
            prefixed(&["7", "5", "4", "15 25", "17", "15", "hp=15", "12", "12", "40", "3 false 3", "true 9 ['a'] 1", "11.0", "2",])
        );

        // Writing through an Any temporary that holds a value still traps with TRAP_TEMP_WRITEBACK.
        let trap_src = "\
from engine import Transform
func mk() -> Any:
    return Transform()
func init():
    mk().rotation = 1.0
";
        let (_, _, err_lines) = run(trap_src, 1, b);
        let errs = errors(&err_lines).join("\n");
        assert!(errs.contains("temporary value"), "expected temp writeback trap: {errs}");
    });
}

#[test]
fn type_tests_and_local_narrowing() {
    both(|b| {
        let src = "\
from engine import Transform

class Base:
    var tag: str = \"base\"

class Sub(Base):
    var extra: int = 42

func f():
    pass

var g: Any = Sub()

func describe(x: Any) -> str:
    if x is Sub:
        var out := f\"{x.tag}:{x.extra}\"
        # Reassignment invalidates narrowing back to Any.
        x = 123
        return out + f\":{x is int}\"
    elif x is int:
        var n: int = x + 1
        return f\"int:{n}\"
    elif x is float:
        return \"float\"
    elif x is bool:
        return \"bool\"
    elif x is str:
        return \"str\"
    elif x is Callable:
        return \"callable\"
    elif x is Vec2:
        return f\"vec2:{x.x}\"
    elif x is Transform:
        return f\"tr:{x.position.x}\"
    elif x is List:
        return f\"list:{len(x)}\"
    elif x is Dict:
        return f\"dict:{len(x)}\"
    return \"other\"

func init():
    var big_int: Any = 9000000000000000
    print(big_int is int, big_int is float, true is int, true is bool)
    print(Sub() is Base, Sub() is Sub, Base() is Sub, null is Base)
    print(Sub() is not Base, null is not Base, \"a\" is bytes)
    print(Vec2(1.0, 2.0) is Vec2, Vec2(1.0, 2.0) is Transform, Vec3(1.0, 2.0, 3.0) is Vec3)
    print(f is Callable, 1 is Callable)
    print(describe(Sub()), describe(5), describe(1.5), describe(false), describe(\"hi\"))
    print(describe(f), describe(Vec2(4.0, 0.0)), describe(Transform(position = Vec2(9.0, 0.0))))
    print(describe([1, 2]), describe({\"k\": 1}), describe(null))
    # Negated narrowing in else branch.
    var y: Any = Sub()
    if y is not Sub:
        print(\"bad\")
    else:
        print(y.extra)
    # Global is never narrowed (still compiles and accesses dynamically).
    if g is Sub:
        print(g.extra)
";
        let (_e, _id, lines) = run(src, 1, b);
        assert_eq!(errors(&lines), Vec::<String>::new(), "{lines:?}");
        assert_eq!(
            infos(&lines),
            prefixed(&[
                "true false false true",
                "true true false false",
                "false true false",
                "true false true",
                "true false",
                "base:42:true int:6 float bool str",
                "callable vec2:4.0 tr:9.0",
                "list:2 dict:1 other",
                "42",
                "42",
            ])
        );
    });
}

#[test]
fn script_ready_first_only() {
    both(|b| {
        let src = "\
from engine import world, script, Transform

class Helper:
    var bonus: int = 3

func inc(x: int) -> int:
    return x + 1

func list_len_compat(xs: List) -> int:
    return len(xs)

@script
class Actor:
    var count: int = 0
    var pos: Vec2 = Vec2(1.0, 2.0)
    var tr: Transform = Transform(position = Vec2(5.0, 0.0))
    var helper: Helper = Helper()
    var cb: Callable = inc

    func ready(e: Entity):
        self.count += self.helper.bonus
        print(f\"ready:{self.count}:{self.pos.x}:{self.tr.position.x}:{self.cb(9)}:{list_len_compat(self)}:{self[0]}\")

    func update(e: Entity, dt: float):
        self.count += 1
        self.tr.position.x += 1.0
        print(f\"update:{self.count}:{self.tr.position.x}\")

var ent: Entity
var step := 0
func init():
    ent = world.spawn()
    world.insert(ent, Transform())
func frame(dt: float):
    step += 1
    if step == 2:
        script.attach(ent, \"Actor\")
";
        let (mut e, id, lines) = run(src, 4, b);
        assert_eq!(errors(&lines), Vec::<String>::new(), "{lines:?}");
        let meta = e.scripting().buke_meta(id).expect("script module has v2 metadata");
        assert_eq!(meta.classes.len(), 2, "Helper and Actor descriptors present");
        let out = infos(&lines);
        assert_eq!(out[0], "[game] ready:3:1.0:5.0:10:5:3", "ready runs once on creation without update: {out:?}");
        assert!(out.len() >= 2, "expected subsequent update calls: {out:?}");
        assert!(out[1..].iter().all(|l| l.starts_with("[game] update:")), "{out:?}");
        assert_eq!(out[1], "[game] update:4:6.0");

        // Also directly call the exported `(i64, f32, i64) -> i64` ABI to verify `state == 0`
        // runs ONLY `ready` and never `update`, and returns the `ScriptInstance` handle.
        let abi_src = "class Helper:
    var bonus: int = 3
func inc(x: int) -> int:
    return x + 1
func list_len_compat(xs: List) -> int:
    return len(xs)
@script
class Actor:
    var count: int = 0
    var pos: Vec2 = Vec2(1.0, 2.0)
    var helper: Helper = Helper()
    var cb: Callable = inc
    func ready(e: Entity):
        self.count += self.helper.bonus
        print(f\"ready:{self.count}:{self.pos.x}:{self.cb(9)}:{list_len_compat(self)}:{self[0]}\")
    func update(e: Entity, dt: float):
        self.count += 1
        print(f\"update:{self.count}\")
";
        let mut reg = HostRegistry::<GcEveryHost>::new();
        buke_rt::register(&mut reg).unwrap();
        let compiled = buke::compile(abi_src, "actor.buke", &reg.index()).unwrap();
        let mut heap = BukeHeap::new(BukeQuota::default());
        heap.set_capture_output(true);
        let mut host = GcEveryHost { heap, roots: Arc::new(compiled.roots.clone()), meta: Arc::clone(&compiled.metadata) };
        let mut inst = Instance::new(&compiled.module, &reg.imports(), Limits::default()).unwrap();
        #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
        if b == ScriptBackend::Jit {
            efeengine_core::efevm_jit::enable(&mut inst, &efeengine_core::efevm_jit::JitOptions::default()).unwrap();
        }
        let h = inst.call("Actor", &[42, 0.5f32.to_bits() as u64, 0], &mut host, 1_000_000).expect("creation ok")[0];
        assert_ne!(h, 0);
        assert_eq!(host.heap.take_output(), "ready:3:1.0:10:4:3\n");
        let h2 = inst.call("Actor", &[42, 0.5f32.to_bits() as u64, h], &mut host, 1_000_000).expect("update ok")[0];
        assert_eq!(h2, h);
        assert_eq!(host.heap.take_output(), "update:4\n");
        let _ = &mut e;
    });
}

#[test]
fn repl_redefinition_preserves_old_targets() {
    both_bool(|jit| {
        let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
        let mut s = ReplSession::new();
        s.set_jit(jit);

        s.eval_engine(
            &mut e,
            "\
func f(x: int, y: int = 10) -> int:
    return x + y
class Player:
    var hp: int = 20
    func hit(d: int = 1) -> int:
        self.hp -= d
        return self.hp
var old_f = f
var old_p = Player()
var old_m = old_p.hit
",
        )
        .unwrap();
        // Add unrelated functions and redefine both `f` and `Player`.
        s.eval_engine(
            &mut e,
            "\
func unrelated1() -> int:
    return 111
func unrelated2() -> int:
    return 222
func f(x: int, y: int = 100) -> int:
    return x * y
class Player:
    var hp: int = 500
    var bonus: int = 7
    func hit(d: int = 2) -> int:
        self.hp -= d * 10
        return self.hp
var new_p = Player()
",
        )
        .unwrap();
        // Old func ref, old instance and old bound method keep their exact old code and layout.
        assert_eq!(s.eval_engine(&mut e, "old_f(3)").unwrap(), "13");
        assert_eq!(s.eval_engine(&mut e, "f(3)").unwrap(), "300");
        assert_eq!(s.eval_engine(&mut e, "old_p.hit(4)").unwrap(), "16");
        assert_eq!(s.eval_engine(&mut e, "old_m(5)").unwrap(), "11");
        assert_eq!(s.eval_engine(&mut e, "old_m()").unwrap(), "10");
        assert_eq!(s.eval_engine(&mut e, "new_p.hit(3)").unwrap(), "470");
        assert_eq!(s.eval_engine(&mut e, "old_p is Player").unwrap(), "false");
        assert_eq!(s.eval_engine(&mut e, "new_p is Player").unwrap(), "true");

        // Keyword arguments keep their names, and a caller sees the defaults of the current target.
        s.eval_engine(&mut e, "func sub(a: int, b: int = 10) -> int:\n    return a - b\nfunc call_sub() -> int:\n    return sub(5)\n")
            .unwrap();
        let kw = "func sub2(a: int, b: int = 10, c: int = 0) -> int:\n    return a - b * 2 + c * 100\nsub2(c = 1, a = 5)";
        assert_eq!(s.eval_engine(&mut e, kw).unwrap(), "85");
        assert_eq!(s.eval_engine(&mut e, "call_sub()").unwrap(), "-5");
        s.eval_engine(&mut e, "func sub(a: int, b: int = 1, c: int = 1) -> int:\n    return a - b - c\n").unwrap();
        assert_eq!(s.eval_engine(&mut e, "call_sub()").unwrap(), "3");

        // Reject `@script` in REPL without breaking the session.
        let err = s.eval_engine(&mut e, "@script\nclass Bad:\n    pass\n").unwrap_err().to_string();
        assert!(err.contains("REPL"), "{err}");
        assert_eq!(s.eval_engine(&mut e, "unrelated1() + unrelated2()").unwrap(), "333");

        // Inheritance and `super` across REPL inputs.
        s.eval_engine(&mut e, "class Boss(Player):\n    func hit(d: int = 2) -> int:\n        return super.hit(d) + self.bonus\n").unwrap();
        assert_eq!(s.eval_engine(&mut e, "var boss = Boss()\nboss.hit(1)").unwrap(), "497");

        // Compile error in REPL rolls back candidate state without disturbing existing bindings.
        assert!(s.eval_engine(&mut e, "class Broken(Player):\n    func hit() -> str:\n        return \"nope\"\n").is_err());
        assert_eq!(s.eval_engine(&mut e, "boss is Player").unwrap(), "true");

        // Previously compiled function annotation keeps its resolved ClassId across redefinition.
        s.eval_engine(&mut e, "func read_player_hp(p: Player) -> int:\n    return p.hp\n").unwrap();
        s.eval_engine(&mut e, "class Player:\n    var tag: str = \"v3\"\nvar v3_p = Player()\n").unwrap();
        assert_eq!(s.eval_engine(&mut e, "read_player_hp(boss)").unwrap(), "490");
        assert!(s.eval_engine(&mut e, "read_player_hp(v3_p)").is_err());
    });
}

#[test]
fn indirect_gc_window() {
    let src = "\
class A:
    var tag: str = \"hello\"
    var xs: List[int] = [1, 2]
    func step(a: str, b: int = 5) -> str:
        self.xs.push(b)
        return f\"{self.tag}:{a}:{len(self.xs)}\"

class B(A):
    func step(a: str, b: int = 5) -> str:
        return \"B/\" + super.step(a + \"!\", b + 1)

func combine(p: str, q: int = 9) -> str:
    return f\"{p}={q}\"

func invoke(f: Callable, s: str) -> str:
    return f(s)

func invoke_any(x: Any, s: str) -> str:
    return x.step(s)

func init():
    var obj: A = B()
    var bound: Callable = obj.step
    var fnv: Callable = combine
    print(invoke(bound, \"x\"))
    print(invoke(fnv, \"y\"))
    print(invoke_any(obj, \"z\"))
    print(obj.step(\"w\"))
";
    both(|b| {
        let mut reg = HostRegistry::<GcEveryHost>::new();
        buke_rt::register(&mut reg).unwrap();
        let compiled = buke::compile(src, "gc_win.buke", &reg.index()).unwrap();
        let (res, out, collections) = run_gc_every(&compiled, &reg, "init", &[], b);
        assert!(res.is_ok(), "trap under forced per-call GC ({b:?}): {res:?}\n{out}");
        assert!(collections >= 15, "expected GC on every allocating host return, got {collections}");
        assert_eq!(out, "B/hello:x!:3\ny=9\nB/hello:z!:4\nB/hello:w!:5\n");
    });
}

#[test]
fn probe_emit_identical_ids() {
    let src = "\
from engine import Transform

func helper(a: int, b: int = 2) -> int:
    return a + b

class Base:
    var t: Transform = Transform()
    var cb: Callable = helper
    func work(x: int = 1) -> int:
        return self.cb(x)

class Derived(Base):
    func work(x: int = 1) -> int:
        return super.work(x) + 10

func init():
    var d: Base = Derived()
    var any_d: Any = d
    var m = d.work
    print(d.work(), m(3), any_d.work(4), d is Base, d is Vec2, d is Transform)
";
    let e = engine(ScriptBackend::Interpreter);
    // `codegen::gen_function` asserts identical layout counts, metadata counts, instruction counts
    // and call/target IDs between probe and emit passes; repeat compile verifies determinism.
    let c1 = buke::compile(src, "p.buke", &e.api_index()).expect("compile 1");
    let c2 = buke::compile(src, "p.buke", &e.api_index()).expect("compile 2");
    assert_eq!(c1.metadata.symbols, c2.metadata.symbols);
    assert_eq!(c1.metadata.layouts, c2.metadata.layouts);
    assert_eq!(c1.metadata.classes, c2.metadata.classes);
    assert_eq!(c1.metadata.targets, c2.metadata.targets);
    assert_eq!(c1.module.data().table, c2.module.data().table);
    c1.metadata.validate_for_module(&c1.module).unwrap();

    // Programs without classes, `@script`s or dynamic calls emit no table/targets/classes.
    let plain =
        buke::compile("func f(x: int) -> int:\n    return x + 1\nfunc init():\n    print(f(2))\n", "plain.buke", &e.api_index()).unwrap();
    assert!(plain.module.data().table.is_empty());
    assert!(plain.metadata.targets.is_empty());
    assert!(plain.metadata.classes.is_empty());
}

#[test]
fn raw_entity_parameter_not_root() {
    let src = "\
@script
class E:
    var seen: int = 0
    func ready(e: Entity):
        self.seen += 1
        print(self.seen)
    func update(e: Entity, dt: float):
        print(self.seen)

func frame(dt: float):
    print(dt)
";
    let mut reg = HostRegistry::<GcEveryHost>::new();
    buke_rt::register(&mut reg).unwrap();
    let compiled = buke::compile(src, "ent.buke", &reg.index()).unwrap();
    let data = compiled.module.data();
    let nimp = data.imports.len() as u32;

    // Inspect root maps for `@script E` (raw entity r0, raw dt r1; Any state r2) and `frame` (raw dt r0).
    let e_export = compiled.module.export_func("E").expect("E export");
    let f_export = compiled.module.export_func("frame").expect("frame export");
    assert_eq!(
        data.types[data.functions[(e_export - nimp) as usize].type_idx as usize].params.as_ref(),
        [ValType::I64, ValType::F32, ValType::I64]
    );
    assert_eq!(data.exports.iter().find(|e| e.name == "E").map(|e| e.kind), Some(ExportKind::Func(e_export)));
    let mut e_sites = 0usize;
    let mut f_sites = 0usize;
    for (&(func, _pc), regs) in &compiled.roots.sites {
        if func == e_export {
            e_sites += 1;
            assert!(!regs.contains(&0), "raw entity parameter r0 must never enter root map: {regs:?}");
            assert!(!regs.contains(&1), "raw dt parameter r1 must never enter root map: {regs:?}");
            assert!(regs.contains(&2), "Any state parameter r2 must remain rooted: {regs:?}");
        }
        if func == f_export {
            f_sites += 1;
            assert!(!regs.contains(&0), "raw frame dt parameter r0 must never enter root map: {regs:?}");
        }
    }
    assert!(e_sites > 0 && f_sites > 0, "expected call sites in E and frame");

    // `@provide` raw parameters (including `Entity` and `str (ptr, len)`) must never enter root maps.
    let prov_src = "@provide\nfunc ping(e: Entity, s: str) -> i32:\n    print(s)\n    return 1\n";
    let prov = buke::compile_with(prov_src, "prov.buke", &reg.index(), &buke::CompileOptions { mod_id: Some("pmod".into()) }).unwrap();
    let p_fn = match prov.module.data().interface.as_ref().and_then(|i| i.provides.first()) {
        Some(p) => p.func,
        None => panic!("missing @provide export"),
    };
    let mut p_sites = 0usize;
    for (&(func, _pc), regs) in &prov.roots.sites {
        if func == p_fn {
            p_sites += 1;
            for raw_r in 0u16..3 {
                assert!(!regs.contains(&raw_r), "raw @provide param r{raw_r} must not enter root map: {regs:?}");
            }
        }
    }
    assert!(p_sites > 0, "expected call sites in @provide wrapper");

    // Pass handle-shaped bits (matching `TAG_OBJ | slot 0 | gen 1`) as the raw `entity` parameter
    // with GC forced on every allocating host return including `box_entity` at entry.
    let bogus_handle_bits = abi::box_obj(0, 1);
    both(|b| {
        let (res, out, cols) = run_gc_every(&compiled, &reg, "E", &[bogus_handle_bits, 0.25f32.to_bits() as u64, 0], b);
        let h = res.expect("raw handle-shaped entity must not confuse GC")[0];
        assert_ne!(h, 0);
        assert!(cols >= 1);
        assert_eq!(out, "1\n");
    });
}

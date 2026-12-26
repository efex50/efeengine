//! End-to-end acceptance tests for boxed structs, vectors, `OptStruct`, `Place` writeback and
//! dynamic world/event calls (P4, design sections 3.1-3.4), on both interpreter and JIT.
#![cfg(feature = "buke")]

use efeengine_core::buke::BukeError;
use efeengine_core::efevm::{EventDesc, FieldDesc, Prim, StructDesc};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{JitConfig, LogLevel, ReplSession, ScriptBackend};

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

fn run(src: &str, frames: usize, backend: ScriptBackend) -> (Engine, efeengine_core::scripting::ModuleId, Vec<(LogLevel, String)>) {
    let mut e = engine(backend);
    let id = e.scripting_mut().load_buke("game", src).unwrap_or_else(|err| panic!("{err}"));
    e.scripting_mut().set_budget(id, 200_000_000).unwrap();
    if backend == ScriptBackend::Jit && cfg!(feature = "jit") {
        assert!(e.scripting().runs_on_jit(id), "the module runs on the JIT");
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

fn session(jit: bool) -> (Engine, ReplSession) {
    let e = Engine::with_config(EngineConfig { fixed_dt: 1.0 / 60.0, ..EngineConfig::headless() }).expect("headless engine");
    let mut s = ReplSession::new();
    s.set_jit(jit);
    (e, s)
}

fn ev(e: &mut Engine, s: &mut ReplSession, src: &str) -> String {
    s.eval_engine(e, src).unwrap_or_else(|err| panic!("`{src}` failed: {err}"))
}

fn repl_err(e: &mut Engine, s: &mut ReplSession, src: &str) -> String {
    match s.eval_engine(e, src) {
        Err(BukeError::Runtime(m)) => m,
        other => panic!("`{src}`: expected runtime error, got {other:?}"),
    }
}

#[test]
fn repl_transform_roundtrip() {
    for jit in [false, true] {
        let (mut e, mut s) = session(jit);
        ev(&mut e, &mut s, "var p = world.spawn()\n");
        ev(&mut e, &mut s, "world.insert(p, Transform(position = Vec2(2.0, 3.0), rotation = 0.5, scale = Vec2(1.0, 1.0)))\n");

        // Opening gate sequence across separate inputs with forced collection between them.
        assert_eq!(ev(&mut e, &mut s, "var t = world.get(p, Transform)\n"), "");
        assert_eq!(ev(&mut e, &mut s, "gc_collect()\n"), "");
        assert_eq!(ev(&mut e, &mut s, "t.position.x\n"), "2.0");
        assert_eq!(ev(&mut e, &mut s, "t.position.x = 5\n"), "");
        assert_eq!(ev(&mut e, &mut s, "gc_collect()\n"), "");
        assert_eq!(ev(&mut e, &mut s, "print(t)\n"), "Transform(position=Vec2(5.0, 3.0), rotation=0.5, scale=Vec2(1.0, 1.0))\n");
        assert_eq!(ev(&mut e, &mut s, "t\n"), "Transform(position=Vec2(5.0, 3.0), rotation=0.5, scale=Vec2(1.0, 1.0))");
        // Snapshot isolation: the engine world still has the old value until `world.set`.
        let before = e.world().query::<&Transform>().iter().next().expect("entity").position.x;
        assert_eq!(before, 2.0);
        ev(&mut e, &mut s, "world.set(p, t)\n");
        let mut q = e.world().query::<&Transform>();
        let tr = q.iter().next().expect("entity");
        assert_eq!(tr.position.x, 5.0);
        assert_eq!(tr.position.y, 3.0);
        assert_eq!(tr.rotation, 0.5);
        assert_eq!(tr.scale.x, 1.0);
        assert_eq!(tr.scale.y, 1.0);

        let st = s.stats().expect("session stats");
        assert!(st.collections >= 2, "{st:?}");
        assert_eq!(st.skipped_collections, 0, "{st:?}");
        if cfg!(feature = "jit") {
            let id = s.module_id().expect("session module");
            assert_eq!(e.scripting().runs_on_jit(id), jit);
        }
    }
}

#[test]
fn nested_value_writeback_once() {
    both(|b| {
        let src = "\
from engine import world, Transform
var order: List[str] = []
var items: List[Transform] = [Transform(position = Vec2(10.0, 20.0)), Transform(position = Vec2(100.0, 200.0))]
var table: Dict[str, Transform] = {\"a\": Transform(position = Vec2(1.0, 2.0))}
var g: Transform = Transform(position = Vec2(3.0, 4.0))

func get_list() -> List[Transform]:
    order.push(\"list\")
    return items

func idx() -> int:
    order.push(\"idx\")
    return 0

func get_dict() -> Dict[str, Transform]:
    order.push(\"dict\")
    return table

func key() -> str:
    order.push(\"key\")
    return \"a\"

func delta() -> float:
    order.push(\"rhs\")
    gc_collect()
    return 5.0

func rhs_mutates_g() -> float:
    order.push(\"rhs_g\")
    g.position.x = 999.0
    gc_collect()
    return 2.0

func init():
    get_list()[idx()].position.x += delta()
    print(order)
    print(items[0].position.x, items[1].position.x)

    order = []
    get_dict()[key()].position.x += delta()
    print(order)
    print(table[\"a\"].position.x)

    # Compound assignment saves the old parent/field before evaluating RHS (so g stays 3.0 + 2.0).
    order = []
    g.position.x += rhs_mutates_g()
    print(order)
    print(g.position.x)

    var t: Any = Transform(position = Vec2(7.0, 8.0))
    t.position.x += delta()
    print(t.position.x, t.position.y)
";
        let (_e, _id, lines) = run(src, 1, b);
        assert_eq!(errors(&lines), Vec::<String>::new(), "{lines:?}");
        assert_eq!(
            infos(&lines),
            prefixed(&["['list', 'idx', 'rhs']", "15.0 100.0", "['dict', 'key', 'rhs']", "6.0", "['rhs_g']", "5.0", "12.0 8.0",]),
            "{lines:?}"
        );

        // Static value temporary without a writable parent is a compile error.
        let mut e = engine(b);
        let bad = e
            .scripting_mut()
            .load_buke("bad", "from engine import world, Transform\nfunc f(p: Entity):\n    world.get(p, Transform).position.x = 1.0\n")
            .unwrap_err()
            .to_string();
        assert!(bad.contains("temporary value"), "{bad}");

        // Dynamic temporary compiles and is diagnosed at runtime if writeback is needed.
        let trap_src = "\
from engine import Transform
var calls := 0
func make_any() -> Any:
    calls += 1
    return Transform()
func init():
    make_any().position.x = 1.0
";
        let (_e, _id, lines) = run(trap_src, 1, b);
        let errs = errors(&lines);
        assert_eq!(errs.len(), 1, "{lines:?}");
        assert!(errs[0].contains("temporary value"), "{}", errs[0]);
    });
}

#[test]
fn boxed_copy_isolation() {
    both(|b| {
        let src = "\
from engine import Transform
var g: Transform = Transform(position = Vec2(1.0, 2.0), rotation = 3.0)

func mutate_param(p: Transform) -> Transform:
    p.position.x = 42.0
    return p

func init():
    var a: Any = Transform(position = Vec2(1.0, 2.0))
    var c = a
    c.position.x = 7.0
    gc_collect()
    print(a.position.x, c.position.x)

    var g2 := g
    g2.position.x = 9.0
    print(g.position.x, g2.position.x)

    var orig := Transform(position = Vec2(4.0, 5.0))
    var out := mutate_param(orig)
    print(orig.position.x, out.position.x)

    var l: List[Transform] = [orig]
    l[0].position.x = 11.0
    print(orig.position.x, l[0].position.x)

    var d: Dict[str, Transform] = {\"k\": orig}
    d[\"k\"].position.x = 13.0
    print(orig.position.x, d[\"k\"].position.x)
";
        let (_e, _id, lines) = run(src, 1, b);
        assert_eq!(errors(&lines), Vec::<String>::new(), "{lines:?}");
        assert_eq!(infos(&lines), prefixed(&["1.0 7.0", "1.0 9.0", "4.0 42.0", "4.0 11.0", "4.0 13.0"]), "{lines:?}");
    });

    // Session copy isolation across REPL inputs.
    for jit in [false, true] {
        let (mut e, mut s) = session(jit);
        ev(&mut e, &mut s, "var a = Transform()\nvar b = a\n");
        ev(&mut e, &mut s, "b.position.x = 7\n");
        assert_eq!(ev(&mut e, &mut s, "a.position.x\n"), "0.0");
        assert_eq!(ev(&mut e, &mut s, "b.position.x\n"), "7.0");
    }
}

#[test]
fn optional_struct_null() {
    both(|b| {
        let src = "\
from engine import world, Transform, Velocity
var ent: Entity
var opt_g := world.get(world.spawn(), Transform)
var step := 0

func roundtrip(x: Any) -> Any:
    return x

func take_opt(t: Transform) -> Transform:
    return t

func init():
    ent = world.spawn()
    var absent := world.get(ent, Transform)
    var boxed: Any = absent
    print(absent == null, boxed == null, type_of(absent), type_of(boxed))
    print(f\"{absent} {boxed}\")
    print(opt_g == null, opt_g != null)

    var list_opt = [absent]
    print(list_opt[0] == null)
    var back := world.get(ent, Transform)
    back = boxed
    print(back == null)

    world.insert(ent, Transform(position = Vec2(6.0, 7.0)))

func frame(dt: float):
    step += 1
    if step == 2:
        var present := world.get(ent, Transform)
        var boxed_p: Any = roundtrip(present)
        print(present != null, boxed_p != null, type_of(present), type_of(boxed_p))
        opt_g = present
        print(opt_g == null, opt_g.position.x)
        var unwrapped: Transform = boxed_p
        print(take_opt(unwrapped).position.y)
        print(present == unwrapped, opt_g == present)
        opt_g = null
        print(opt_g == null)
";
        let (_e, _id, lines) = run(src, 2, b);
        assert_eq!(errors(&lines), Vec::<String>::new(), "{lines:?}");
        assert_eq!(
            infos(&lines),
            prefixed(&[
                "true true 0 0",
                "null null",
                "true false",
                "true",
                "true",
                "true true 12 12",
                "false 6.0",
                "7.0",
                "true true",
                "true",
            ]),
            "{lines:?}"
        );

        // Null Any -> non-optional Struct traps.
        let trap_null = "from engine import Transform\nfunc init():\n    var a: Any = null\n    var t: Transform = a\n";
        let (_e, _id, lines) = run(trap_null, 1, b);
        assert!(errors(&lines).iter().any(|m| m.contains("null")), "{lines:?}");

        // Wrong layout Any -> Struct traps.
        let trap_wrong = "from engine import Transform, Velocity\nfunc init():\n    var a: Any = Velocity()\n    var t: Transform = a\n";
        let (_e, _id, lines) = run(trap_wrong, 1, b);
        assert!(errors(&lines).iter().any(|m| m.contains("Transform") && m.contains("Velocity")), "{lines:?}");

        // Writing through an absent OptStruct global traps with absent-struct diagnostic.
        let trap_absent =
            "from engine import world, Transform\nvar g := world.get(world.spawn(), Transform)\nfunc init():\n    g.position.x = 1.0\n";
        let (_e, _id, lines) = run(trap_absent, 1, b);
        assert!(errors(&lines).iter().any(|m| m.contains("the struct is absent")), "{lines:?}");
    });

    // REPL null handling for world.get and world.set.
    for jit in [false, true] {
        let (mut e, mut s) = session(jit);
        ev(&mut e, &mut s, "var p = world.spawn()\n");
        ev(&mut e, &mut s, "var t = world.get(p, Transform)\n");
        assert_eq!(ev(&mut e, &mut s, "t == null\n"), "true");
        let m = repl_err(&mut e, &mut s, "world.set(p, t)\n");
        assert!(m.contains("expected value, got null"), "{m}");
    }
}

#[test]
fn collection_value_roundtrip() {
    both(|b| {
        let src = "\
from engine import world, events, Transform, Ping
var step := 0
var ent: Entity

func vec_roundtrip(v: Vec2) -> Vec2:
    return v

func init():
    ent = world.spawn()
    var v2: Vec2 = vec_roundtrip(Vec2(1.5, 2.5))
    var v3 := Vec3(1.0, 2.0, 3.0)
    var v4 := Vec4(1.0, 2.0, 3.0, 4.0)
    var lv: List[Vec2] = [v2, Vec2(-0.0, 2.5)]
    print(lv[0] == Vec2(1.5, 2.5), Vec2(-0.0, 0.0) == Vec2(0.0, 0.0))
    var z := 0.0
    var nan := z / z
    print(Vec2(nan, 1.0) == Vec2(nan, 1.0))
    print(f\"{lv[0]} {v3} {v4}\")

    var ts: List[Transform] = [Transform(position = v2, rotation = 0.25)]
    ts.push(Transform(position = Vec2(9.0, 8.0), rotation = 1.0))
    for item in ts:
        print(item.rotation)
    print(Transform(position = v2, rotation = 0.25) in ts)
    ts.remove(Transform(position = Vec2(9.0, 8.0), rotation = 1.0))
    print(len(ts))

    var d: Dict[str, Transform] = {\"p\": ts[0]}
    d[\"q\"] = Transform(position = Vec2(3.0, 4.0), rotation = 2.0)
    for k, v in d:
        print(k, v.position.x, v.rotation)
    print(d.get(\"missing\", Transform(rotation = 7.0)).rotation)
    print(d.get(\"missing\") == null)

    # Dynamic world.insert runs in init; dynamic world.set updates it on frame 2 once Transform exists.
    var dyn_t: Any = Transform(position = Vec2(4.0, 5.0), rotation = 1.25)
    world.insert(ent, dyn_t)
    var dyn_ev: Any = Ping(n = 41, x = 0.5)
    events.send(dyn_ev)

    # GC stress with boxed values in collections.
    for i in 0..4000:
        var tmp: Any = Transform(position = Vec2(float(i), 0.0))
        if i == 3999:
            d[\"last\"] = tmp
    gc_collect()
    print(d[\"last\"].position.x)

func frame(dt: float):
    step += 1
    if step == 2:
        var cur: Any = world.get(ent, Transform)
        cur.position.x = 8.0
        world.set(ent, cur)
        for ev in events.read(Ping):
            print(ev.n + 1, ev.x)
";
        let (e, id, lines) = run(src, 3, b);
        assert_eq!(errors(&lines), Vec::<String>::new(), "{lines:?}");
        assert_eq!(
            infos(&lines),
            prefixed(&[
                "true true",
                "false",
                "Vec2(1.5, 2.5) Vec3(1.0, 2.0, 3.0) Vec4(1.0, 2.0, 3.0, 4.0)",
                "0.25",
                "1.0",
                "true",
                "1",
                "p 1.5 0.25",
                "q 3.0 2.0",
                "7.0",
                "true",
                "3999.0",
                "42 0.5",
            ]),
            "{lines:?}"
        );
        let mut q = e.world().query::<&Transform>();
        let tr = q.iter().next().expect("entity");
        assert_eq!((tr.position.x, tr.position.y, tr.rotation), (8.0, 5.0, 1.25));
        let st = e.scripting().buke_stats(id).expect("stats");
        assert!(st.collections >= 1 && st.skipped_collections == 0, "{st:?}");

        // Non-event boxed value passed to `events.send(any)` traps cleanly.
        let trap_ev = "from engine import events, Transform\nfunc init():\n    var x: Any = Transform()\n    events.send(x)\n";
        let (_e, _id, lines) = run(trap_ev, 1, b);
        assert!(errors(&lines).iter().any(|m| m.contains("not the payload of a registered event")), "{lines:?}");

        // Value dict keys remain rejected at compile time.
        let mut e = engine(b);
        for bad_src in [
            "var d: Dict[Vec2, int] = {}\n",
            "from engine import Transform\nvar d: Dict[Transform, int] = {}\n",
            "from engine import Transform\nvar d = {Transform(): 1}\n",
        ] {
            let msg = e.scripting_mut().load_buke("bad", bad_src).unwrap_err().to_string();
            assert!(msg.contains("unhashable"), "{bad_src}: {msg}");
        }
    });
}

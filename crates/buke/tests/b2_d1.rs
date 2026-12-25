//! B2 step D1: struct value types and the engine binder (`world.*`, `events.*`), against the
//! fake world of the test host (`common`).

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;
mod common;

use buke::{ReplCompiler, ReplHost, ReplUnit};
use common::{Heap, Obj};
use efevm::*;

fn lines(src: &str) -> Vec<String> {
    common::out(src).lines().map(str::to_string).collect()
}

const HEAD: &str = "from engine import world, events, Transform, Mixed, Tint, Ping, Plain, Huge\n";

fn prog(body: &str) -> String {
    format!("{HEAD}{body}")
}

#[test]
fn construct_insert_get_and_modify() {
    let src = prog(
        "\
func init():
    var e := world.spawn()
    var t := Transform(position = Vec2(1.5, -2.0), rotation = 0.25)
    world.insert(e, t)
    var g := world.get(e, Transform)
    print(g.position.x)
    print(g.position.y)
    print(g.rotation)
    print(g.scale.x)
    g.position.x += 1.0
    g.position.y = g.position.x * 2.0
    g.rotation = 3
    world.set(e, g)
    var h := world.get(e, Transform)
    print(h.position)
    print(h.rotation)
    print(world.has(e, Transform))
    world.remove(e, Transform)
    print(world.has(e, Transform))
    print(world.get(e, Transform) == null)
",
    );
    assert_eq!(lines(&src), ["1.5", "-2.0", "0.25", "0.0", "Vec2(2.5, 5.0)", "3.0", "true", "false", "true"]);
}

#[test]
fn positional_and_keyword_constructor() {
    let src = prog(
        "\
func init():
    var a := Transform(Vec2(1.0, 2.0), 0.5, Vec2(3.0, 4.0))
    print(a)
    var b := Transform(scale = Vec2(2.0, 2.0))
    print(b)
    var c := Transform()
    print(c.rotation)
    a = Transform(position = Vec2(a.position.y, a.position.x), rotation = a.rotation)
    print(a.position)
    a.position = Vec2(a.position.y, a.position.x)
    print(a.position)
",
    );
    assert_eq!(
        lines(&src),
        [
            "Transform(position=Vec2(1.0, 2.0), rotation=0.5, scale=Vec2(3.0, 4.0))",
            "Transform(position=Vec2(0.0, 0.0), rotation=0.0, scale=Vec2(2.0, 2.0))",
            "0.0",
            "Vec2(2.0, 1.0)",
            "Vec2(1.0, 2.0)"
        ]
    );
}

#[test]
fn every_primitive_round_trips() {
    let src = prog(
        "\
func init():
    var e := world.spawn()
    world.insert(e, Mixed(a = 255, ai = -1, b = -2, c = -3, d = -4, e = 1.5, f = true, h = 65535, u = 4000000000, g = e))
    var m := world.get(e, Mixed)
    print(m.a)
    print(m.ai)
    print(m.b)
    print(m.c)
    print(m.d)
    print(m.e)
    print(m.f)
    print(m.h)
    print(m.u)
    print(m.g == e)
    # stores truncate
    m.a = 257
    m.ai = 200
    m.b = 70000
    m.c = 4294967297
    world.set(e, m)
    var n := world.get(e, Mixed)
    print(n.a)
    print(n.ai)
    print(n.b)
    print(n.c)
",
    );
    assert_eq!(lines(&src), ["255", "-1", "-2", "-3", "-4", "1.5", "true", "65535", "4000000000", "true", "1", "-56", "4464", "1"]);
}

#[test]
fn padding_is_zeroed_and_bytes_are_laid_out_by_the_desc() {
    let h =
        common::run_with(&prog("func init():\n    var e := world.spawn()\n    world.insert(e, Mixed(a = 1, c = 2, f = true))\n"), |_| {})
            .unwrap();
    let bytes = h.comps.values().next().expect("component");
    assert_eq!(bytes.len(), 40);
    assert_eq!(bytes[0], 1);
    assert_eq!(&bytes[4..8], &2i32.to_le_bytes());
    assert_eq!(bytes[24], 1);
    assert_eq!(bytes[25], 0, "padding byte");
}

#[test]
fn nullable_get_and_presence_tests() {
    let src = prog(
        "\
func init():
    var e := world.spawn()
    var t := world.get(e, Transform)
    print(t == null)
    print(t != null)
    print(t is null)
    print(t is not null)
    if t is null:
        print(\"absent\")
    world.insert(e, Transform())
    t = world.get(e, Transform)
    if t != null:
        print(\"present\")
        print(t.rotation)
    print(world.get(e, Transform).position)
",
    );
    assert_eq!(lines(&src), ["true", "false", "true", "false", "absent", "present", "0.0", "Vec2(0.0, 0.0)"]);
}

#[test]
fn field_of_an_absent_struct_traps() {
    let m =
        common::trap_msg(&prog("func init():\n    var e := world.spawn()\n    var t := world.get(e, Transform)\n    print(t.rotation)\n"));
    assert!(m.contains("the struct is absent"), "{m}");
    let m =
        common::trap_msg(&prog("func init():\n    var e := world.spawn()\n    var t := world.get(e, Transform)\n    t.rotation = 1.0\n"));
    assert!(m.contains("the struct is absent"), "{m}");
    let m = common::trap_msg(&prog("func init():\n    var e := world.spawn()\n    world.set(e, world.get(e, Transform))\n"));
    assert!(m.contains("the struct is absent"), "{m}");
    let m = common::trap_msg(&prog("func init():\n    var e := world.spawn()\n    print(world.get(e, Transform).position.x)\n"));
    assert!(m.contains("the struct is absent"), "{m}");
}

#[test]
fn query_returns_a_list_of_entities() {
    let src = prog(
        "\
func init():
    var a := world.spawn()
    var b := world.spawn()
    var c := world.spawn()
    world.insert(a, Transform())
    world.insert(c, Transform())
    var es := world.query(Transform)
    print(len(es))
    print(es[0] == a)
    print(es[1] == c)
    var n := 0
    for e in world.query(Transform):
        n += 1
    print(n)
    print(len(world.query(Mixed)))
",
    );
    assert_eq!(lines(&src), ["2", "true", "true", "2", "0"]);
}

#[test]
fn events_send_count_and_read() {
    let src = prog(
        "\
func init():
    events.send(Ping(n = 7, x = 1.5))
    print(events.count(Ping))
    var total := 0
    for ev in events.read(Ping):
        total += ev.n
        print(ev.x)
    print(total)
",
    );
    let h = common::run_with(&src, |h| {
        let mut a = 3i32.to_le_bytes().to_vec();
        a.extend_from_slice(&2.5f32.to_le_bytes());
        let mut b = 4i32.to_le_bytes().to_vec();
        b.extend_from_slice(&0.5f32.to_le_bytes());
        h.inbox = vec![a, b];
    })
    .unwrap();
    assert_eq!(h.out, "2\n2.5\n0.5\n7\n");
    assert_eq!(h.sent.len(), 1);
    assert_eq!(h.sent[0].0, 0, "the first event used is event id 0");
    assert_eq!(&h.sent[0].1[0..4], &7i32.to_le_bytes());
    assert_eq!(&h.sent[0].1[4..8], &1.5f32.to_le_bytes());
}

#[test]
fn vec2_helpers() {
    let src = "\
func init():
    var v := Vec2(3.0, 4.0)
    var n := v.normalized()
    print(n)
    print(Vec2(0.0, 0.0).normalized())
    print(v.dot(Vec2(1.0, 2.0)))
    print(v / 2.0)
    print(-v)
    print(v * 2.0)
    print(2.0 * v)
    print(v.length())
    print(v - Vec2(1.0, 1.0))
";
    assert_eq!(
        lines(src),
        [
            "Vec2(0.6, 0.8)",
            "Vec2(0.0, 0.0)",
            "11.0",
            "Vec2(1.5, 2.0)",
            "Vec2(-3.0, -4.0)",
            "Vec2(6.0, 8.0)",
            "Vec2(6.0, 8.0)",
            "5.0",
            "Vec2(2.0, 3.0)"
        ]
    );
}

#[test]
fn vec3_vec4_fields() {
    let src = prog(
        "\
func init():
    var e := world.spawn()
    var t := Tint(rgba = Vec4(0.5, 0.25, 0.125, 1.0))
    t.rgba.y += 0.5
    t.rgba.w = 0.0
    world.insert(e, t)
    var g := world.get(e, Tint)
    print(g.rgba)
    var c: Vec4 = g.rgba
    c.x = 2.0
    print(c.x)
    print(g.rgba.x)
    print(Vec3(1.0, 2.0, 3.0))
",
    );
    assert_eq!(lines(&src), ["Vec4(0.5, 0.75, 0.125, 0.0)", "2.0", "0.5", "Vec3(1.0, 2.0, 3.0)"]);
}

#[test]
fn struct_locals_in_blocks_and_loops() {
    let src = prog(
        "\
func init():
    var e := world.spawn()
    for i in 0..3:
        var t := Transform(position = Vec2(float(i), 0.0))
        world.insert(e, t)
        var back := world.get(e, Transform)
        if back != null:
            print(back.position.x)
    var s := 0.0
    var c := Transform(rotation = 2.0)
    while s < 3.0:
        s += c.rotation
    print(s)
",
    );
    assert_eq!(lines(&src), ["0.0", "1.0", "2.0", "4.0"]);
}

fn err(src: &str) -> String {
    common::compile_err(&prog(src))
}

#[test]
fn diagnostics_for_misuse() {
    // unknown names and types
    assert!(common::compile_err("var t: Nope\n").contains("unknown type `Nope`"));
    assert!(common::compile_err("from engine import Nope\n").contains("neither a namespace nor a function"));
    assert!(common::compile_err("func f():\n    var t := Transform()\n").contains("unknown name `Transform`"));
    // constructors
    assert!(err("func f():\n    var t := Transform(foo = 1.0)\n").contains("struct `Transform` has no field `foo`"));
    assert!(err("func f():\n    var t := Transform(1.0)\n").contains("expected `Vec2`, found `float`"));
    assert!(err("func f():\n    var t := Transform(Vec2(1.0, 1.0), 1.0, Vec2(1.0, 1.0), 2.0)\n").contains("too many arguments"));
    assert!(err("func f():\n    var t := Transform(rotation = 1.0, rotation = 2.0)\n").contains("was given twice"));
    // binder
    assert!(err("func f(e: Entity):\n    var t := world.get(e, Plain)\n").contains("`Plain` is not a component"));
    assert!(err("func f(e: Entity):\n    var t := world.get(e, 5)\n").contains("expects a struct type"));
    assert!(
        err("func f(e: Entity):\n    var t := engine.world.get(e, 1, 0)\n").contains("raw component ids and pointers are not supported")
    );
    assert!(err("func f(e: Entity):\n    world.set(e, 5)\n").contains("expects a component value"));
    assert!(err("func f(e: Entity):\n    world.insert(e, Ping())\n").contains("`Ping` is not a component"));
    assert!(err("func f(e: Entity):\n    var h := world.get(e, Huge)\n").contains("marshal scratch"));
    assert!(err("func f():\n    events.send(Transform())\n").contains("not the payload of a registered event"));
    assert!(err("func f():\n    var n := events.read(Ping)\n").contains("can only be used as `for ev in events.read(T):`"));
    assert!(err("func f():\n    for a, b in events.read(Ping):\n        pass\n").contains("single loop variable"));
    // value-type rules: boxed values now work in params, returns, globals, lists and equality,
    // while dict keys, truthiness, unguarded OptStruct -> Struct, field errors and temporaries stay rejected
    let (_, ix) = common::api();
    assert!(buke::compile(&prog("func f(t: Transform):\n    pass\n"), "t.buke", &ix).is_ok());
    assert!(buke::compile(&prog("func f() -> Transform:\n    return Transform()\n"), "t.buke", &ix).is_ok());
    assert!(buke::compile(&prog("var g := Transform()\n"), "t.buke", &ix).is_ok());
    assert!(buke::compile(&prog("func f():\n    var l = [Transform()]\n"), "t.buke", &ix).is_ok());
    assert!(buke::compile(&prog("func f():\n    var l: List[Transform] = []\n"), "t.buke", &ix).is_ok());
    assert!(
        buke::compile(&prog("func f():\n    var a := Transform()\n    var b := Transform()\n    print(a == b)\n"), "t.buke", &ix).is_ok()
    );
    assert!(err("var d: Dict[Transform, int] = {}\n").contains("unhashable"));
    assert!(err("func f():\n    var a := Transform()\n    if a:\n        pass\n").contains("cannot be used as a condition"));
    assert!(err("func f(e: Entity):\n    var a := world.get(e, Transform)\n    var b: Transform = a\n").contains("may be absent"));
    // fields
    assert!(err("func f():\n    var a := Transform()\n    print(a.nope)\n").contains("struct `Transform` has no field `nope`"));
    assert!(err("func f():\n    var a := Transform()\n    print(a.position.z)\n").contains("type `Vec2` has no attribute `z`"));
    assert!(err("func f():\n    var a := Tint()\n    print(a.rgba.q)\n").contains("type `Vec4` has no attribute `q`"));
    assert!(err("func f():\n    var a := Transform()\n    a.position = 1.0\n").contains("expected `Vec2`, found `float`"));
    assert!(err("func f():\n    const a = Transform()\n    a.rotation = 1.0\n").contains("cannot assign to a field of the constant"));
    assert!(err("func f(e: Entity):\n    world.get(e, Transform).rotation = 1.0\n").contains("temporary value"));
    // a type name is not a value
    assert!(err("func f():\n    var t = Transform\n").contains("is a type, not a value"));
}

#[test]
fn scratch_overflow_is_a_compile_error() {
    let e = err("func f(e: Entity):\n    world.insert(e, Huge())\n");
    assert!(e.contains("2000 bytes, more than the 1024 byte marshal scratch"), "{e}");
    let e = err("func f(e: Entity):\n    world.remove(e, Huge)\n");
    assert!(e.contains("marshal scratch"), "{e}");
}

// ---- the REPL ---------------------------------------------------------------------------------

struct Host<'a>(&'a mut Heap, u64);

impl ReplHost for Host<'_> {
    fn session_dict(&mut self) -> u64 {
        self.1
    }
    fn intern_str(&mut self, s: &str) -> u64 {
        self.0.new_str(s)
    }
}

struct Session {
    reg: HostRegistry<Heap>,
    repl: ReplCompiler,
    heap: Heap,
    dict: u64,
}

impl Session {
    fn new() -> Session {
        let (reg, ix) = common::api();
        let mut heap = Heap::default();
        let dict = heap.alloc(Obj::Dict(Vec::new()));
        Session { reg, repl: ReplCompiler::new(&ix), heap, dict }
    }

    fn compile(&mut self, src: &str) -> Result<ReplUnit, String> {
        let mut host = Host(&mut self.heap, self.dict);
        self.repl.compile_input(src, &mut host).map_err(|e| e.to_string())
    }

    fn eval(&mut self, src: &str) -> String {
        let u = self.compile(src).unwrap_or_else(|e| panic!("compile failed: {e}\n{src}"));
        self.heap.meta = Some(u.metadata.clone());
        let mut inst = Instance::new(&u.module, &self.reg.imports(), Limits::default()).expect("link");
        let r = inst.call(&u.export, &[], &mut self.heap, 10_000_000).unwrap_or_else(|e| panic!("run failed: {e}\n{src}"));
        self.heap.fmt(r[0], true)
    }
}

#[test]
fn repl_uses_the_engine_without_imports() {
    let mut s = Session::new();
    assert_eq!(s.eval("var e := world.spawn()\n"), "null");
    s.eval("world.insert(e, Transform(rotation = 1.5))\n");
    assert_eq!(s.eval("world.has(e, Transform)\n"), "true");
    // a struct local inside a block, and a boxed struct value returned without string quoting
    assert_eq!(
        s.eval("for i in 0..1:\n    var t := world.get(e, Transform)\n    t.rotation += 1.0\n    world.set(e, t)\nworld.get(e, Transform).rotation\n"),
        "2.5"
    );
    assert_eq!(s.eval("Transform(position = Vec2(1.0, 2.0))\n"), "Transform(position=Vec2(1.0, 2.0), rotation=0.0, scale=Vec2(0.0, 0.0))");
    assert_eq!(s.eval("world.get(e, Mixed)\n"), "null");
    // a struct can now be a session variable (boxed in the session dict)
    s.eval("var t := Transform(rotation = 3.0)\n");
    assert_eq!(s.eval("t.rotation\n"), "3.0");
}

#[test]
fn repl_events_are_append_only_with_stable_ids() {
    let mut s = Session::new();
    let u1 = s.compile("events.send(Ping(n = 1))\n").expect("compile");
    assert_eq!(u1.module.data().events.len(), 1);
    assert_eq!(u1.module.data().events[0].qualified(), "game.ping");
    let u2 = s.compile("events.count(Ping)\nevents.send(Ping(n = 2))\n").expect("compile");
    assert_eq!(u2.module.data().events.len(), 1, "the same event is not added twice");
    let mut inst = Instance::new(&u2.module, &s.reg.imports(), Limits::default()).expect("link");
    inst.call(&u2.export, &[], &mut s.heap, 10_000_000).expect("run");
    assert_eq!(s.heap.sent.len(), 1);
    assert_eq!(s.heap.sent[0].0, 0);
}

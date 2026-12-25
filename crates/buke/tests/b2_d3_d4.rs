//! B2 steps D3 and D4: `@component` and `@event` classes of a mod.

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;
mod common;

use buke::{CompileOptions, CompiledBuke, compile, compile_with};
use common::Heap;
use efemod::components::parse_components_raw;
use efevm::api::json::Value;
use efevm::*;

const MOD: &str = "coins";

fn opts() -> CompileOptions {
    CompileOptions { mod_id: Some(MOD.into()) }
}

fn build_with(src: &str, ix: &ApiIndex) -> CompiledBuke {
    compile_with(src, "main.buke", ix, &opts()).unwrap_or_else(|e| panic!("compile failed: {e}\n{src}"))
}

fn build(src: &str) -> CompiledBuke {
    build_with(src, &common::api().1)
}

fn err(src: &str) -> String {
    match compile_with(src, "main.buke", &common::api().1, &opts()) {
        Ok(_) => panic!("expected a compile error\n{src}"),
        Err(e) => e.to_string(),
    }
}

fn layouts(c: &CompiledBuke) -> Vec<efemod::components::ModComponent> {
    let list = Value::Arr(c.components.iter().map(|d| d.to_json_value()).collect());
    let meta = Value::Obj(vec![("component".into(), list)]);
    parse_components_raw(MOD, Some(&meta)).expect("efemod accepts the records")
}

/// Compiles `src` as the mod, registers what the engine would (components, then the section 13
/// structs and events) and runs `init`.
fn run(src: &str, setup: impl FnOnce(&mut Heap)) -> Heap {
    let (mut reg, ix) = common::api();
    let c = build_with(src, &ix);
    let mut heap = Heap::default();
    for m in layouts(&c) {
        heap.sizes.insert(m.id(), m.size() as usize);
    }
    if let Some(iface) = &c.module.data().interface {
        reg.define_namespace(MOD, 1, MOD, "The mod.").unwrap();
        for s in iface.own_structs() {
            let mut s = s.clone();
            s.owner = MOD.into();
            reg.register_type(s).unwrap();
        }
        for e in iface.event_descs(MOD) {
            reg.register_event(e).unwrap();
        }
    }
    let mut inst = Instance::new(&c.module, &reg.imports(), Limits::default()).expect("link");
    setup(&mut heap);
    inst.call("init", &[], &mut heap, 50_000_000).unwrap_or_else(|e| panic!("init: {e}\n{src}"));
    heap
}

const ALL_TYPES: &str = "\
@component
class Everything:
    \"All the field types.\"
    a: bool
    b: int
    c: i32
    d: bool
    e: float
    f: u32
    g: f32
    h: Entity
    i: Vec2
    j: bool
    k: Vec3
    l: Vec4
    m: i64
    n: f64
    o: bool

@component(tracked = false)
class Tiny:
    x: bool

@component(tracked = true)
class Pair:
    var x: i32
    var y: bool
";

#[test]
fn component_records_and_layout_parity_with_efemod() {
    let c = build(ALL_TYPES);
    assert_eq!(c.components.len(), 3);
    let e = &c.components[0];
    assert_eq!((e.name.as_str(), e.tracked, e.doc.as_str()), ("Everything", true, "All the field types."));
    let types: Vec<(&str, u32)> = e.fields.iter().map(|f| (f.prim_name.as_str(), f.count)).collect();
    assert_eq!(
        types,
        [
            ("bool", 1),
            ("i64", 1),
            ("i32", 1),
            ("bool", 1),
            ("f64", 1),
            ("u32", 1),
            ("f32", 1),
            ("entity", 1),
            ("f32", 2),
            ("bool", 1),
            ("f32", 3),
            ("f32", 4),
            ("i64", 1),
            ("f64", 1),
            ("bool", 1)
        ]
    );
    assert!(!c.components[1].tracked && c.components[2].tracked);

    let parsed = layouts(&c);
    assert_eq!(parsed[0].desc.name, "mod:coins/Everything");
    assert_eq!(parsed[0].desc.owner, "mod:coins");
    assert!(!parsed[1].tracked);
    for (decl, m) in c.components.iter().zip(&parsed) {
        let fields: Vec<(String, Prim, u32, String)> =
            decl.fields.iter().map(|f| (f.name.clone(), Prim::parse(&f.prim_name).unwrap(), f.count, f.doc.clone())).collect();
        let name = format!("mod:{MOD}/{}", decl.name);
        let ours = StructDesc::repr_c(name, format!("mod:{MOD}"), decl.doc.clone(), &fields).unwrap();
        assert_eq!(ours, m.desc);
    }
    let offsets: Vec<u32> = parsed[0].desc.fields.iter().map(|f| f.offset).collect();
    assert_eq!(offsets, [0, 8, 16, 20, 24, 32, 36, 40, 48, 56, 60, 72, 88, 96, 104]);
    assert_eq!((parsed[0].size(), parsed[0].align()), (112, 8));
    assert_eq!((parsed[2].size(), parsed[2].align()), (8, 4));
    assert!(c.module.data().interface.is_none(), "components are not in the module binary");
    let exports: Vec<&str> = c.module.data().exports.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(exports, ["init"], "no code for a component");
}

#[test]
fn repr_c_limits() {
    let f = |count| vec![("x".to_string(), Prim::U8, count, String::new())];
    assert_eq!(StructDesc::repr_c("T", "", "", &f(64 * 1024)).unwrap().size, 64 * 1024);
    assert!(StructDesc::repr_c("T", "", "", &f(64 * 1024 + 1)).unwrap_err().contains("larger than 65536 bytes"));
    assert!(StructDesc::repr_c("T", "", "", &f(0)).is_err());
}

#[test]
fn a_mod_uses_its_own_component() {
    let src = "\
from engine import world

@component
class Health:
    hp: i32
    max: i32
    at: Vec2
    alive: bool

func init():
    var e := world.spawn()
    print(world.has(e, Health))
    world.insert(e, Health(hp = 5, max = 10, at = Vec2(1.0, 2.0), alive = true))
    print(world.has(e, Health))
    var h := world.get(e, Health)
    if h != null:
        h.hp += 2
        world.set(e, h)
    var again: Health = Health()
    print(again.hp)
    print(world.get(e, Health))
    print(len(world.query(Health)))
    world.remove(e, Health)
    print(world.has(e, Health))
";
    let h = run(src, |_| {});
    assert_eq!(h.out, "false\ntrue\n0\nHealth(hp=7, max=10, at=Vec2(1.0, 2.0), alive=true)\n1\nfalse\n");
}

#[test]
fn components_work_inside_a_script_class() {
    let src = "\
from engine import world

@script
class S:
    func ready(e: Entity):
        world.insert(e, Score(n = 3))

@component
class Score:
    n: int
";
    let c = build(src);
    assert_eq!(c.components.len(), 1);
    assert!(c.module.data().exports.iter().any(|e| e.name == "S"));
}

#[test]
fn a_host_index_that_already_has_the_component_is_accepted() {
    let (_reg, mut ix) = common::api();
    let fields = [("old".to_string(), Prim::F32, 1, String::new())];
    let mut old = StructDesc::repr_c("mod:coins/Health", "mod:coins", "", &fields).unwrap();
    old.component = Some(efevm::api::fnv1a32(old.name.as_bytes()));
    ix.types.push(old);
    ix.sort();
    build_with("@component\nclass Health:\n    hp: i32\nfunc f():\n    var h := Health(hp = 1)\n", &ix);
}

const EVENTS: &str = "\
from engine import events

@event
class Collected:
    \"A coin was collected.\"
    value: i32
    at: f32

@event
class RoundOver:
    pass

func init():
    events.send(Collected(value = 7, at = 1.5))
    events.send(RoundOver())
    print(events.count(RoundOver))
    var total := 0
    for ev in events.read(Collected):
        total += ev.value
    print(total)
    for ev in events.read(RoundOver):
        print(ev)
";

#[test]
fn events_make_an_interface_that_verifies() {
    let c = build(EVENTS);
    let md = c.module.data();
    let iface = md.interface.as_ref().expect("interface");
    assert_eq!(iface.scratch, Some((0x4500, 4096)));
    assert!(iface.provides.is_empty());
    assert_eq!(iface.structs.len(), 1, "no struct for the event without payload");
    let s = &iface.structs[0];
    assert_eq!((s.name.as_str(), s.owner.as_str(), s.component, s.size, s.align), ("Collected", "", None, 8, 4));
    let ev: Vec<(&str, Option<&str>, &str)> =
        iface.events.iter().map(|e| (e.name.as_str(), e.payload.as_deref(), e.doc.as_str())).collect();
    assert_eq!(ev, [("Collected", Some("Collected"), "A coin was collected."), ("RoundOver", None, "Event `RoundOver` of mod `coins`.")]);
    let refs: Vec<(String, Option<(String, u32)>)> = md.events.iter().map(|e| (e.qualified(), e.payload.clone())).collect();
    assert_eq!(refs, [("coins.Collected".to_string(), Some(("Collected".to_string(), 8))), ("coins.RoundOver".to_string(), None)]);
    assert!(md.api.as_ref().unwrap().namespaces.iter().all(|(n, _)| n != MOD));
    // `Module::new` runs `verify_interface` again, and the binary form round-trips
    Module::new(md.clone()).expect("verifies");
    iface.index(MOD, 1, "The mod.").validate().expect("a valid index fragment");
}

#[test]
fn a_mod_sends_and_reads_its_own_events() {
    let h = run(EVENTS, |h| {
        let mut a = 4i32.to_le_bytes().to_vec();
        a.extend_from_slice(&0.5f32.to_le_bytes());
        h.inbox = vec![a];
    });
    assert_eq!(h.out, "1\n4\nRoundOver()\n");
    assert_eq!(h.sent.len(), 2);
    assert_eq!(&h.sent[0].1[0..4], &7i32.to_le_bytes());
    assert_eq!(&h.sent[0].1[4..8], &1.5f32.to_le_bytes());
    assert_eq!(h.sent[1].0, 1);
}

#[test]
fn declared_but_unused_events_and_blank_docs() {
    let c = build("@event\nclass A:\n    \"  \"\n    x: Entity\n");
    let iface = c.module.data().interface.as_ref().unwrap();
    assert_eq!(iface.events[0].doc, "Event `A` of mod `coins`.");
    assert!(c.module.data().events.is_empty());
    assert!(build("var x = 1\n").module.data().interface.is_none());
}

#[test]
fn a_reload_replaces_the_events_registered_before() {
    let (_reg, mut ix) = common::api();
    let first = build_with("@event\nclass A:\n    x: i32\n", &ix);
    let frag = first.module.data().interface.as_ref().unwrap().index(MOD, 1, "The mod.");
    ix = ApiIndex::merge(&[&ix, &frag]).expect("merge");
    let c = build_with("from engine import events\n@event\nclass A:\n    x: i64\nfunc f():\n    events.send(A(x = 1))\n", &ix);
    assert_eq!(c.module.data().events[0].payload, Some(("A".to_string(), 8)));
    let removed = compile_with("from engine import events, A\nfunc f():\n    events.send(A())\n", "main.buke", &ix, &opts());
    assert!(removed.is_err(), "an event the mod no longer declares is gone");
}

#[test]
fn outside_a_mod_the_declarations_are_errors() {
    let (_reg, ix) = common::api();
    for (src, what) in [("@component\nclass P:\n    x: int\n", "@component"), ("@event\nclass P:\n    x: int\n", "@event")] {
        let e = compile(src, "game.buke", &ix).err().expect("error").to_string();
        assert!(e.contains(&format!("`{what}` can only be used in a mod")), "{e}");
        assert!(buke::check_source(src, &ix).is_err());
    }
    let bad = CompileOptions { mod_id: Some("a.b".into()) };
    let e = compile_with("@event\nclass P:\n    pass\n", "m.buke", &ix, &bad).err().expect("error").to_string();
    assert!(e.contains("not a valid mod id"), "{e}");
}

#[test]
fn bad_declarations_are_diagnosed() {
    let has = |src: &str, want: &str| {
        let e = err(src);
        assert!(e.contains(want), "expected {want:?} in:\n{e}\n{src}");
    };
    for kind in ["component", "event"] {
        let c = |body: &str| format!("@{kind}\nclass P:\n{body}");
        has(&c("    x: int = 1\n"), "cannot have initializers");
        has(&c("    var x := 1\n"), "cannot have initializers");
        has(&c("    var x\n"), "needs a type");
        has(&c("    x: str\n"), "unsupported type");
        has(&c("    x: List\n"), "unsupported type");
        has(&c("    x: Transform\n"), "unsupported type");
        has(&c("    x: int\n    x: int\n"), "declared twice");
        has(&c("    x: int\n    func f():\n        pass\n"), "cannot have methods");
        has(&format!("@{kind}\nclass P(Q):\n    x: int\n"), "inheritance");
        has(&format!("@{kind}\n@{kind}\nclass P:\n    x: int\n"), "given twice");
        has(&format!("@script\n@{kind}\nclass P:\n    x: int\n"), "cannot be combined");
        has(&format!("@{kind}\nfunc f():\n    pass\n"), "can only be used on a class");
        has(&format!("@{kind}\nclass Transform:\n    x: int\nfrom engine import Transform\n"), "already");
        has(&format!("@{kind}\nclass P:\n    x: int\n@{kind}\nclass P:\n    x: int\n"), "defined twice");
        let many: String = (0..65).map(|i| format!("    f{i}: int\n")).collect();
        has(&c(&many), "at most 64");
    }
    has("@component\nclass P:\n    pass\n", "at least one field");
    has("@component\nclass P:\n    \"doc only\"\n", "at least one field");
    has("@component(tracked = 1)\nclass P:\n    x: int\n", "tracked = true");
    has("@component(false)\nclass P:\n    x: int\n", "tracked = true");
    has("@component(other = true)\nclass P:\n    x: int\n", "tracked = true");
    has("@event(tracked = true)\nclass P:\n    x: int\n", "takes no arguments");
    has("@script(1)\nclass P:\n    pass\n", "takes no arguments");
    has("@event\nclass Ping:\n    x: int\n", "already a struct of the host");
    has("from engine import world\n@event\nclass E:\n    x: int\nfunc f(e: Entity):\n    world.has(e, E)\n", "is not a component");
    has(
        "from engine import events\n@component\nclass C:\n    x: int\nfunc f():\n    events.send(C())\n",
        "not the payload of a registered event",
    );
}

//! B2 step D5: `@provide` functions of a mod (section 13).

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;
mod common;

use buke::{CompileOptions, CompiledBuke, compile, compile_with};
use common::Heap;
use efevm::*;

const MOD: &str = "coins";
const SCRATCH: u64 = 0x4500;
const SCRATCH_CAP: u32 = 4096;

fn opts() -> CompileOptions {
    CompileOptions { mod_id: Some(MOD.into()) }
}

fn build(src: &str) -> CompiledBuke {
    compile_with(src, "main.buke", &common::api().1, &opts()).unwrap_or_else(|e| panic!("compile failed: {e}\n{src}"))
}

fn err(src: &str) -> String {
    match compile_with(src, "main.buke", &common::api().1, &opts()) {
        Ok(_) => panic!("expected a compile error\n{src}"),
        Err(e) => e.to_string(),
    }
}

struct Run {
    c: CompiledBuke,
    inst: Instance<Heap>,
    heap: Heap,
}

impl Run {
    fn new(src: &str) -> Run {
        let (reg, ix) = common::api();
        let c = compile_with(src, "main.buke", &ix, &opts()).unwrap_or_else(|e| panic!("compile failed: {e}\n{src}"));
        let mut inst = Instance::new(&c.module, &reg.imports(), Limits::default()).expect("link");
        let mut heap = Heap::default();
        inst.call("init", &[], &mut heap, 10_000_000).expect("init");
        Run { c, inst, heap }
    }

    /// Calls provide `name` the way the engine's trampoline does: by function index.
    fn call(&mut self, name: &str, args: &[u64]) -> Result<Vec<u64>, String> {
        let iface = self.c.module.data().interface.as_ref().expect("interface");
        let func = iface.provide(name).expect("provide").func;
        let f = self.inst.spawn_func(func, args).expect("spawn");
        let out = match self.inst.resume(f, &mut self.heap, 10_000_000) {
            Exit::Done => Ok(self.inst.results(f).map(<[u64]>::to_vec).unwrap_or_default()),
            Exit::Trap(t) => Err(t.to_string()),
            other => Err(format!("{other:?}")),
        };
        self.inst.remove_fiber(f);
        out
    }
}

#[test]
fn scalar_parameters_and_results() {
    let src = "\
@provide
func add_i64(a: int, b: i64) -> int:
    return a + b

@provide
func narrow(a: i32, b: u32) -> i32:
    print(a)
    print(b)
    return a

@provide
func wide(a: u32) -> u32:
    return a

@provide
func floats(a: float, b: f32) -> f64:
    return a + b

@provide
func half(a: f32) -> f32:
    return a / 2.0

@provide
func flip(a: bool) -> bool:
    print(a)
    return not a

@provide
func same(e: Entity) -> Entity:
    return e
";
    let mut r = Run::new(src);
    assert_eq!(r.call("add_i64", &[40, 2]).unwrap(), [42]);
    // beyond the 48-bit small int range (boxed through the host)
    assert_eq!(r.call("add_i64", &[1 << 60, (-1i64) as u64]).unwrap(), [(1u64 << 60) - 1]);
    let neg = (-3i32) as u32 as u64;
    assert_eq!(r.call("narrow", &[neg, u32::MAX as u64]).unwrap()[0] as u32 as i32, -3);
    assert_eq!(r.heap.out, "-3\n4294967295\n");
    assert_eq!(r.call("wide", &[u32::MAX as u64]).unwrap()[0] as u32, u32::MAX);
    let out = r.call("floats", &[1.5f64.to_bits(), 2.25f32.to_bits() as u64]).unwrap();
    assert_eq!(f64::from_bits(out[0]), 3.75);
    let out = r.call("half", &[5.0f32.to_bits() as u64]).unwrap();
    assert_eq!(f32::from_bits(out[0] as u32), 2.5);
    r.heap.out.clear();
    assert_eq!(r.call("flip", &[7]).unwrap()[0] as u32, 0);
    assert_eq!(r.call("flip", &[0]).unwrap()[0] as u32, 1);
    assert_eq!(r.heap.out, "true\nfalse\n");
    assert_eq!(r.call("same", &[0x1_0000_0005]).unwrap(), [0x1_0000_0005]);
}

#[test]
fn str_parameters_are_copied_out_of_the_scratch_first() {
    let src = "\
var kept := \"\"

@provide
func join(a: str, n: int, b: str):
    kept = a + str(n) + b

@provide
func show():
    print(kept)
";
    let mut r = Run::new(src);
    r.inst.memory_mut().write(SCRATCH, b"hello").unwrap();
    r.inst.memory_mut().write(SCRATCH + 8, b"world").unwrap();
    assert_eq!(r.call("join", &[SCRATCH, 5, 7, SCRATCH + 8, 5]).unwrap(), Vec::<u64>::new());
    // the scratch may be overwritten afterwards: the strings are copies
    r.inst.memory_mut().write(SCRATCH, &[b'x'; 16]).unwrap();
    r.call("show", &[]).unwrap();
    assert_eq!(r.heap.out, "hello7world\n");
}

#[test]
fn interface_records_the_wrappers_and_verifies() {
    let c = build(
        "\
@provide
func pickup(value: int):
    \"\"\"A coin was collected.\"\"\"
    return

@provide
func label(value: str, n: u32) -> float:
    return 1.0

func helper() -> int:
    pickup(1)
    return 2
",
    );
    let data = c.module.data();
    let iface = data.interface.as_ref().expect("interface");
    assert_eq!(iface.scratch, Some((SCRATCH, SCRATCH_CAP)));
    assert!(iface.events.is_empty() && iface.structs.is_empty());
    let [a, b] = &iface.provides[..] else { panic!("two provides: {:?}", iface.provides) };
    assert_eq!((a.name.as_str(), a.doc.as_str()), ("pickup", "A coin was collected."));
    assert_eq!(a.params, [Param::new("value", ApiType::I64)]);
    assert!(a.results.is_empty());
    // no docstring: a generated one; a parameter called `value` does not clash with the result
    assert_eq!(b.doc, "Function `label` of mod `coins`.");
    assert_eq!(b.params, [Param::new("value", ApiType::Str), Param::new("n", ApiType::I32)]);
    assert_eq!(b.results, [Param::new("value_", ApiType::F64)]);
    for p in [a, b] {
        let name = data.names.funcs.iter().find(|(i, _)| *i == p.func).map(|(_, n)| n.clone());
        assert_eq!(name, Some(format!("{}$provide", p.name)));
    }
    // `Module::new` re-checks section 13 (`verify_interface`), as does a decode
    let again = Module::new(data.clone()).expect("verifies");
    Module::decode(&again.encode()).expect("round trip");
    let ix = iface.index(MOD, 1, "The mod.");
    ix.validate().expect("a valid index");
    assert!(ix.function(MOD, "pickup").is_some() && ix.function(MOD, "label").is_some());
}

#[test]
fn provides_and_events_share_the_interface() {
    let c = build("@event\nclass Pong:\n    n: i32\n\n@provide\nfunc ping(n: i32):\n    pass\n");
    let iface = c.module.data().interface.as_ref().unwrap();
    assert_eq!((iface.provides.len(), iface.events.len()), (1, 1));
}

#[test]
fn a_wrong_result_traps() {
    let src = "\
var anything: Any = \"text\"

@provide
func wrong() -> int:
    return anything

@provide
func too_big(a: int) -> i32:
    return a

@provide
func negative() -> u32:
    return -1
";
    let mut r = Run::new(src);
    assert!(r.call("wrong", &[]).is_err());
    assert!(r.call("too_big", &[1 << 40]).unwrap_err().contains("does not fit"));
    assert!(r.call("negative", &[]).unwrap_err().contains("does not fit"));
    assert_eq!(r.call("too_big", &[7]).unwrap(), [7]);
}

#[test]
fn only_mods_provide() {
    let e = compile("@provide\nfunc f():\n    pass\n", "main.buke", &common::api().1).err().expect("an error").to_string();
    assert!(e.contains("`@provide` can only be used in a mod"), "{e}");
}

#[test]
fn bad_signatures() {
    let has = |src: &str, want: &str| {
        let e = err(src);
        assert!(e.contains(want), "{want}\n{e}\n{src}");
    };
    for ty in ["List", "List[int]", "Dict", "Any"] {
        has(&format!("@provide\nfunc f(a: {ty}):\n    pass\n"), "cannot cross mods");
    }
    has("@provide\nfunc f(a: Player):\n    pass\n", "not a registered struct");
    for ty in ["List", "Dict", "Any"] {
        has(&format!("@provide\nfunc f() -> {ty}:\n    pass\n"), "cannot cross mods");
    }
    has("@provide\nfunc f() -> Player:\n    pass\n", "not a registered struct");
    has("@provide\nfunc f(__buke_out_str: bytes) -> int:\n    return 0\n", "reserved `__buke_out_`");
    has("@component\nclass Tag:\n    n: i32\n\n@provide\nfunc f(t: Tag):\n    pass\n", "mod:coins/Tag");
    has("@provide\nfunc f(a):\n    pass\n", "needs a type");
    has("@provide\nfunc f():\n    return 1\n", "has no return type");
    has("@provide\nfunc f():\n    if true:\n        return 1\n", "has no return type");
    has("@provide\nfunc f() -> int:\n    pass\n", "without returning");
    has("@provide\nfunc init():\n    pass\n", "cannot be a `@provide`");
    has("@provide\n@provide\nfunc f():\n    pass\n", "given twice");
    has("@provide(1)\nfunc f():\n    pass\n", "takes no arguments");
    has("@provide\nclass P:\n    x: int\n", "top-level `func`");
    has("@event\nclass f:\n    n: int\n\n@provide\nfunc f():\n    pass\n", "f");
}

#[test]
fn struct_dedup_owners_and_wire_vec_collision() {
    let src = "\
@event
class Packet:
    id: i32
    score: f32

@provide
func echo_packet(p: Packet) -> Packet:
    return p

@provide
func ext_and_vec(t: Transform, v: Vec2, w: Vec3, q: Vec4) -> Vec2:
    return v
";
    let c = build(src);
    let iface = c.module.data().interface.as_ref().expect("interface");
    assert_eq!(iface.scratch, Some((0x4500, 4096)));

    // Deduplicated struct entries: Packet, Transform, BukeVec2, BukeVec3, BukeVec4 (each once).
    let names: Vec<&str> = iface.structs.iter().map(|s| s.name.as_str()).collect();
    let unique: std::collections::BTreeSet<&str> = names.iter().copied().collect();
    assert_eq!(names.len(), unique.len(), "duplicate structs: {names:?}");
    assert_eq!(iface.struct_desc("Packet").unwrap().owner, "");
    assert_eq!(iface.struct_desc("Transform").unwrap().owner, "engine");
    for n in ["BukeVec2", "BukeVec3", "BukeVec4"] {
        assert_eq!(iface.struct_desc(n).unwrap().owner, "");
    }

    // Physical signatures use trailing __buke_out_struct.
    let ep = iface.provide("echo_packet").unwrap();
    assert_eq!(
        ep.params,
        [Param::new("p", ApiType::Struct("Packet".into())), Param::new("__buke_out_struct", ApiType::Struct("Packet".into()))]
    );
    assert!(ep.results.is_empty());

    let ev = iface.provide("ext_and_vec").unwrap();
    assert_eq!(ev.params.last().unwrap(), &Param::new("__buke_out_struct", ApiType::Struct("BukeVec2".into())));
    assert!(ev.results.is_empty());

    // Incompatible BukeVec2 collides cleanly.
    let bad = "\
@event
class BukeVec2:
    x: i32

@provide
func bad_vec(v: Vec2) -> Vec2:
    return v
";
    assert!(err(bad).contains("collides"), "{}", err(bad));

    // Existing `mod:<id>/Name` struct in API is rejected with a clear diagnostic.
    let mut ix = common::api().1;
    let mut comp = StructDesc::repr_c("mod:other/Secret", "mod:other", "comp", &[("n".into(), Prim::I32, 1, String::new())]).unwrap();
    comp.component = Some(9999);
    ix.types.push(comp);
    let e = compile_with("@provide\nfunc f(t: Transform):\n    pass\n", "main.buke", &ix, &opts());
    assert!(e.is_ok());

    // Reusing an already-registered canonical BukeVec2 keeps its external owner.
    let mut ix2 = common::api().1;
    let ext_v2 = StructDesc::repr_c(
        "BukeVec2",
        "other_mod",
        "wire vec2",
        &[("x".into(), Prim::F64, 1, String::new()), ("y".into(), Prim::F64, 1, String::new())],
    )
    .unwrap();
    ix2.types.push(ext_v2);
    let c2 = compile_with("@provide\nfunc pass_v(v: Vec2) -> Vec2:\n    return v\n", "main.buke", &ix2, &opts()).unwrap();
    let i2 = c2.module.data().interface.as_ref().unwrap();
    assert_eq!(i2.struct_desc("BukeVec2").unwrap().owner, "other_mod");

    // Non-matching `__buke_out_str` shape is NOT reconstructed as a hidden result.
    let mut ix3 = common::api().1;
    ix3.namespaces.push(NamespaceInfo { name: "ext".into(), version: 1, owner: "ext".into(), doc: "ext".into() });
    ix3.functions
        .push(HostFn::new("ext", "raw_buf").doc("Raw buffer API.").param("__buke_out_str", ApiType::Bytes).result("ok", ApiType::Bool));
    let f = ix3.function("ext", "raw_buf").unwrap();
    let lsig = buke::structs::logical_provide_sig(&ix3, f);
    assert!(lsig.hidden_out.is_none());
    assert_eq!(lsig.params.len(), 1);
}

#[test]
fn bytes_language_ops_in_compiler() {
    let src = "\
var b: bytes = bytes(3)
b[0] = 65
b[-1] = 67
b[1] = 66
print(len(b))
print(b.len())
print(b[0])
print(b[-1])
print(str(b))
print(repr(b))
print(f\"{b}\")
print(f\"{b!r}\")
var s := \"\"
for x in b:
    s += str(x) + \",\"
print(s)
print(b == bytes(\"ABC\"))
print(b == bytes(\"ABD\"))
";
    let (reg, ix) = common::api();
    let c = compile(src, "bytes.buke", &ix).expect("compile");
    let mut inst = Instance::new(&c.module, &reg.imports(), Limits::default()).expect("link");
    let mut heap = Heap::default();
    inst.call("init", &[], &mut heap, 10_000_000).expect("init");
    assert_eq!(heap.out, "3\n3\n65\n67\nABC\nb'ABC'\nABC\nb'ABC'\n65,66,67,\ntrue\nfalse\n");
}

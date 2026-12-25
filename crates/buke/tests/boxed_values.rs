//! Compiler and metadata tests for boxed structs, vectors and `Any` attribute lowering (P4).

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;
mod common;

use buke::metadata::ValueKind;
use buke::{ReplCompiler, ReplHost, ReplUnit};
use common::{Heap, Obj};
use efevm::*;

fn prog(body: &str) -> String {
    format!("from engine import world, events, Transform, Mixed, Tint, Ping, Plain, Huge\n{body}")
}

fn check_sites(module: &Module, roots: &buke::abi::RootMaps) {
    let d = module.data();
    let nimp = d.imports.len() as u32;
    for (fi, f) in d.functions.iter().enumerate() {
        for (pc, inst) in f.code.iter().enumerate() {
            if matches!(inst.op, Op::Call | Op::CallIndirect) {
                let key = (nimp + fi as u32, pc as u32 + 1);
                let regs = roots.sites.get(&key).unwrap_or_else(|| panic!("missing root site for {key:?}"));
                assert!(regs.windows(2).all(|w| w[0] < w[1]), "unsorted or duplicate root site {key:?}: {regs:?}");
                assert!(regs.iter().all(|r| *r < f.nregs), "root register out of range at {key:?}: {regs:?}");
            }
        }
    }
}

struct ToyHost<'a>(&'a mut Heap, u64);

impl ReplHost for ToyHost<'_> {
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
        let mut host = ToyHost(&mut self.heap, self.dict);
        self.repl.compile_input(src, &mut host).map_err(|e| e.to_string())
    }

    fn eval(&mut self, src: &str) -> String {
        let u = self.compile(src).unwrap_or_else(|e| panic!("compile failed: {e}\n{src}"));
        check_sites(&u.module, &u.roots);
        assert_eq!(u.metadata.roots, *u.roots);
        self.heap.meta = Some(u.metadata.clone());
        let mut inst = Instance::new(&u.module, &self.reg.imports(), Limits::default()).expect("link");
        let r = inst.call(&u.export, &[], &mut self.heap, 10_000_000).unwrap_or_else(|e| panic!("run failed: {e}\n{src}"));
        self.heap.fmt(r[0], true)
    }
}

#[test]
fn runtime_meta_layouts_and_symbols_dedup_and_append_only() {
    let mut s = Session::new();
    // Input 1 uses no boxed values: no layouts or symbols yet.
    assert_eq!(s.eval("1 + 2\n"), "3");
    assert!(s.repl.metadata().layouts.is_empty());
    assert!(s.repl.metadata().symbols.is_empty());

    // Input 2 boxes a Transform and accesses position.x: synthetic Vec2/Vec3/Vec4 precede Transform.
    s.eval("var t = Transform(position = Vec2(1.0, 2.0))\n");
    let l1 = s.repl.metadata().layouts.clone();
    assert_eq!(l1.len(), 4, "{l1:?}");
    assert_eq!(l1[0].kind, ValueKind::Vec2);
    assert_eq!(l1[1].kind, ValueKind::Vec3);
    assert_eq!(l1[2].kind, ValueKind::Vec4);
    assert_eq!(l1[3].name, "Transform");

    s.eval("t.position.x = 5\n");
    let syms1 = s.repl.metadata().symbols.clone();
    assert_eq!(syms1, vec!["position".to_string(), "x".to_string()]);
    assert_eq!(s.repl.metadata().layouts, l1);

    // Failed compile must leave append-only metadata untouched.
    assert!(s.compile("var bad = Tint()\nbad = 1 + \"x\"\n").is_err());
    assert_eq!(s.repl.metadata().layouts, l1);
    assert_eq!(s.repl.metadata().symbols, syms1);

    // Input 3 appends Tint and reuses `position`/`x` without shifting any earlier ID.
    s.eval("var c = Tint()\nt.position.x\n");
    let l2 = s.repl.metadata().layouts.clone();
    assert_eq!(&l2[..l1.len()], &l1[..]);
    assert_eq!(l2.len(), 5);
    assert_eq!(l2[4].name, "Tint");
    assert_eq!(s.repl.metadata().symbols, syms1);

    // File compilation produces deduplicated, deterministic metadata too.
    let (_, ix) = common::api();
    let src = prog(
        "func f(t: Transform) -> Vec2:\n    var u: Any = t\n    var v: Any = t\n    print(u.position.x, v.position.x)\n    return t.position\n",
    );
    let c1 = buke::compile(&src, "a.buke", &ix).unwrap();
    let c2 = buke::compile(&src, "a.buke", &ix).unwrap();
    assert_eq!(c1.metadata.layouts, c2.metadata.layouts);
    assert_eq!(c1.metadata.symbols, c2.metadata.symbols);
    assert_eq!(c1.metadata.symbols, vec!["position".to_string(), "x".to_string()]);
    assert_eq!(c1.metadata.layouts.len(), 4);
    check_sites(&c1.module, &c1.roots);
    c1.metadata.validate_for_module(&c1.module).unwrap();
}

#[test]
fn over_1024_lanes_rejected_before_expansion() {
    let mut r = HostRegistry::<Heap>::new();
    let mut api = ApiIndex::default();
    let big = StructDesc::new("TooWide", 1025, 1).field(FieldDesc::new("b", 0, Prim::U8, buke::abi::MAX_VALUE_LANES + 1));
    api.types.push(big);
    let _ = &mut r;
    let src = "func f(x: TooWide) -> Any:\n    return x\n";
    let err = buke::compile(src, "wide.buke", &api).err().expect("must fail").to_string();
    assert!(err.contains("1024"), "{err}");
}

#[test]
fn raw_local_programs_keep_zero_boxed_imports() {
    let (_, ix) = common::api();
    let src = prog(
        "func init():\n    var e := world.spawn()\n    var t := Transform(position = Vec2(1.0, 2.0))\n    t.position.x += 3.0\n    print(t)\n    world.insert(e, t)\n",
    );
    let c = buke::compile(&src, "raw.buke", &ix).unwrap();
    for imp in &c.module.data().imports {
        assert!(!buke::abi::host_requires_meta(&imp.name), "raw local program unexpectedly imported buke.{}", imp.name);
    }
    assert!(c.metadata.layouts.is_empty());
    assert!(c.metadata.symbols.is_empty());
    check_sites(&c.module, &c.roots);
}

#[test]
fn dynamic_world_set_and_events_send_keep_engine_imports() {
    let (_, ix) = common::api();
    let src = prog("func f(e: Entity, x: Any, ev: Any):\n    world.set(e, x)\n    world.insert(e, x)\n    events.send(ev)\n");
    let c = buke::compile(&src, "dyn.buke", &ix).unwrap();
    let imps = &c.module.data().imports;
    assert!(imps.iter().any(|i| i.namespace == "engine.world" && i.name == "set"));
    assert!(imps.iter().any(|i| i.namespace == "engine.world" && i.name == "insert"));
    assert!(imps.iter().any(|i| i.namespace == "engine.events" && i.name == "send"));
    assert!(imps.iter().any(|i| i.namespace == "buke" && i.name == "value_marshal"));
    assert!(imps.iter().any(|i| i.namespace == "buke" && i.name == "value_layout"));
    assert!(!imps.iter().any(|i| i.namespace == "buke" && (i.name.contains("world") || i.name.contains("event"))));
    assert_eq!(c.module.data().events.len(), 1);
    assert_eq!(c.module.data().events[0].qualified(), "game.ping");
    check_sites(&c.module, &c.roots);
    c.metadata.validate_for_module(&c.module).unwrap();
}

#[test]
fn every_call_site_has_root_map_in_boxed_programs() {
    let (_, ix) = common::api();
    let src = prog(
        r#"var g: Transform = Transform()
func pass_t(t: Transform) -> Transform:
    var a: Any = t
    return a
func init():
    var items: List[Transform] = [pass_t(g)]
    var d: Dict[str, Transform] = {"k": items[0]}
    items[0].position.x += 2.0
    d["k"].rotation = 1.5
    print(items[0].position.x, d["k"].position.x, d["k"].rotation)
"#,
    );
    let c = buke::compile(&src, "roots.buke", &ix).unwrap();
    assert_eq!(c.roots.globals, vec![0]);
    check_sites(&c.module, &c.roots);
    c.metadata.validate_for_module(&c.module).unwrap();
    let h = common::run(&src).unwrap();
    assert_eq!(h.out, "2.0 0.0 1.5\n");
}

#[test]
fn any_methods_and_attr_access_coexist() {
    let mut s = Session::new();
    s.eval("var l = [1, 2]\n");
    assert_eq!(s.eval("l.len()\n"), "2");
    s.eval("l.push(Transform(rotation = 4.0))\n");
    assert_eq!(s.eval("l.is_empty()\n"), "false");
    assert_eq!(s.eval("l[2].rotation\n"), "4.0");
    s.eval("l[2].rotation = 9.0\n");
    assert_eq!(s.eval("l.pop().rotation\n"), "9.0");
    s.eval("var d = {\"a\": Vec2(1.0, 2.0)}\n");
    assert_eq!(s.eval("d.has(\"a\")\n"), "true");
    assert_eq!(s.eval("d.keys()\n"), "[\"a\"]");
    assert_eq!(s.eval("d.get(\"a\").y\n"), "2.0");
    s.eval("var st = \"hi\"\n");
    assert_eq!(s.eval("st.len()\n"), "2");
}

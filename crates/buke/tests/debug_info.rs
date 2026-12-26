//! Integration tests for P13b compiler `DebugInfo` emission and P14 lookup helpers.

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;
mod common;

use buke::metadata::{DebugFunction, DebugInfo, DebugLocal, DebugLocation, DebugType, RuntimeMeta};
use buke::{CompiledBuke, ReplCompiler, ReplHost, compile};
use efevm::{FieldDesc as ApiField, Module, Prim, StructDesc};

fn compile_ok(src: &str) -> CompiledBuke {
    let (_, ix) = common::api();
    match compile(src, "t.buke", &ix) {
        Ok(c) => c,
        Err(e) => panic!("compile error:\n{e}\nsource:\n{src}"),
    }
}

fn find_fn<'a>(debug: &'a DebugInfo, name: &str) -> &'a DebugFunction {
    debug.functions.iter().find(|f| f.name == name).unwrap_or_else(|| panic!("missing DebugFunction `{name}` in {debug:?}"))
}

fn verify_debug_invariants(module: &Module, meta: &RuntimeMeta, debug: &DebugInfo) {
    assert_eq!(meta.validate_for_module(module), Ok(()));
    let data = module.data();
    let nimp = data.imports.len() as u32;
    for f in &debug.functions {
        let def_idx = f.func.checked_sub(nimp).expect("debug func must be a defined function") as usize;
        let def = &data.functions[def_idx];
        assert_eq!(f.code_len as usize, def.code.len(), "code_len mismatch for {}", f.name);
        assert!(f.stmts.windows(2).all(|w| w[0].pc <= w[1].pc), "stmts unsorted for {}", f.name);
        for st in &f.stmts {
            assert!(st.pc < f.code_len, "stmt pc out of range in {}", f.name);
            assert!(st.line > 0, "stmt line must be 1-based in {}", f.name);
        }
        // Check every local location is within bounds and same-name ranges are disjoint.
        for (i, l) in f.locals.iter().enumerate() {
            assert!(l.start_pc < l.end_pc, "empty range for {} in {}", l.name, f.name);
            assert!(l.end_pc <= f.code_len, "end_pc out of range for {} in {}", l.name, f.name);
            match &l.location {
                DebugLocation::Any(r) | DebugLocation::Raw(r) | DebugLocation::Cell(r) => {
                    assert!(*r < def.nregs, "reg {r} >= nregs {} for {}", def.nregs, l.name);
                }
                DebugLocation::Vector { first, count } => {
                    assert!((2..=4).contains(count));
                    assert!(u32::from(*first) + u32::from(*count) <= u32::from(def.nregs));
                }
                DebugLocation::Struct { first, layout, flag } => {
                    let lay = debug.layout(*layout).expect("struct layout must exist in debug info");
                    assert!(u32::from(*first) + lay.elems.len() as u32 <= u32::from(def.nregs));
                    if let Some(fl) = flag {
                        assert!(*fl < def.nregs);
                    }
                    assert!(matches!(&l.ty, DebugType::Struct(id) | DebugType::OptStruct(id) if id == layout));
                }
                DebugLocation::Capture { env, .. } => {
                    assert!(*env < def.nregs);
                }
                DebugLocation::Global(g) => {
                    assert!((*g as usize) < data.globals.len());
                }
            }
            for other in &f.locals[i + 1..] {
                if other.name == l.name {
                    let disjoint = l.end_pc <= other.start_pc || other.end_pc <= l.start_pc;
                    assert!(disjoint, "overlapping ranges for `{}` in {}: {:?} vs {:?}", l.name, f.name, l, other);
                }
            }
        }
        // Check `locals_at` never returns duplicate names at any pc.
        for pc in 0..f.code_len {
            let vis = f.locals_at(pc);
            let mut names: Vec<&str> = vis.iter().map(|l| l.name.as_str()).collect();
            names.sort_unstable();
            assert!(names.windows(2).all(|w| w[0] != w[1]), "duplicate visible name at pc {pc} in {}: {names:?}", f.name);
        }
    }
    for g in &debug.globals {
        assert!((g.index as usize) < data.globals.len());
        if let DebugType::Struct(lid) | DebugType::OptStruct(lid) = g.ty {
            assert!(debug.layout(lid).is_some(), "global layout {} missing", lid.0);
        }
    }
}

fn stmt_pc_on_line(f: &DebugFunction, line: u32) -> u32 {
    let hits = f.stmts_for_line(line);
    assert!(!hits.is_empty(), "no stmt start on line {line} in {} ({:?})", f.name, f.stmts);
    hits[0].pc
}

#[test]
fn debug_scope_ranges() {
    let src = "\
func demo(a: int) -> int:
    var outer: int = a + 1
    if a > 0:
        var inner: int = outer * 2
        outer += inner
    var after: int = outer
    return after
";
    let c = compile_ok(src);
    verify_debug_invariants(&c.module, &c.metadata, &c.debug);

    let f = find_fn(&c.debug, "demo");
    assert!(!f.synthetic);
    let init = find_fn(&c.debug, "$init");
    assert!(init.synthetic);

    let pc_outer_stmt = stmt_pc_on_line(f, 2);
    let pc_if_stmt = stmt_pc_on_line(f, 3);
    let pc_inner_stmt = stmt_pc_on_line(f, 4);
    let pc_outer_add = stmt_pc_on_line(f, 5);
    let pc_after_stmt = stmt_pc_on_line(f, 6);
    let pc_ret_stmt = stmt_pc_on_line(f, 7);

    // Parameter `a` is live at every statement start in `demo`.
    for pc in [pc_outer_stmt, pc_if_stmt, pc_inner_stmt, pc_outer_add, pc_after_stmt, pc_ret_stmt] {
        assert!(f.local_at(pc, "a").is_some(), "param `a` missing at pc {pc}");
    }
    // `outer` is not yet live before its own initializer finishes, then live through return.
    assert!(f.local_at(pc_outer_stmt, "outer").is_none());
    assert!(f.local_at(pc_if_stmt, "outer").is_some());
    assert!(f.local_at(pc_outer_add, "outer").is_some());
    assert!(f.local_at(pc_after_stmt, "outer").is_some());
    assert!(f.local_at(pc_ret_stmt, "outer").is_some());
    // `inner` is live only inside the `if` block after line 4 completes.
    assert!(f.local_at(pc_if_stmt, "inner").is_none());
    assert!(f.local_at(pc_inner_stmt, "inner").is_none());
    assert!(f.local_at(pc_outer_add, "inner").is_some());
    assert!(f.local_at(pc_after_stmt, "inner").is_none());
    assert!(f.local_at(pc_ret_stmt, "inner").is_none());
    // `after` is visible only at return.
    assert!(f.local_at(pc_after_stmt, "after").is_none());
    assert!(f.local_at(pc_ret_stmt, "after").is_some());

    // Verify P14 lookups on `DebugInfo`.
    assert_eq!(c.debug.function(f.func).map(|d| d.name.as_str()), Some("demo"));
    assert!(c.debug.function_at(f.func, pc_ret_stmt).is_some());
    assert!(c.debug.function_at(f.func, f.code_len).is_none());
    assert!(c.debug.function_at(f.func + 999, 0).is_none());
    let hits = c.debug.stmts_for_line(5);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].func, f.func);
    assert_eq!(hits[0].line, 5);
    assert!(!hits[0].synthetic);
    assert!(c.debug.stmts_for_line(999).is_empty());
}

#[test]
fn debug_shadowing_disjoint_and_nested() {
    let src = "\
func shadow(x: int) -> int:
    if x > 0:
        var x: int = x + 10
        if x > 15:
            var x: int = x + 100
            return x
        return x
    return x
";
    let c = compile_ok(src);
    verify_debug_invariants(&c.module, &c.metadata, &c.debug);

    let f = find_fn(&c.debug, "shadow");
    let x_ranges: Vec<&DebugLocal> = f.locals.iter().filter(|l| l.name == "x").collect();
    assert!(x_ranges.len() >= 4, "expected split disjoint ranges for shadowed `x`: {x_ranges:?}");

    let l_outer_if = stmt_pc_on_line(f, 2);
    let l_mid_decl = stmt_pc_on_line(f, 3);
    let l_mid_if = stmt_pc_on_line(f, 4);
    let l_inner_decl = stmt_pc_on_line(f, 5);
    let l_inner_ret = stmt_pc_on_line(f, 6);
    let l_mid_ret = stmt_pc_on_line(f, 7);
    let l_outer_ret = stmt_pc_on_line(f, 8);

    let r_outer = f.local_at(l_outer_if, "x").unwrap().location.clone();
    // During `var x: int = x + 10`, outer `x` is still visible.
    assert_eq!(f.local_at(l_mid_decl, "x").unwrap().location, r_outer);

    let r_mid = f.local_at(l_mid_if, "x").unwrap().location.clone();
    assert_ne!(r_mid, r_outer, "shadowed mid `x` must use a distinct register");
    assert_eq!(f.local_at(l_inner_decl, "x").unwrap().location, r_mid);

    let r_inner = f.local_at(l_inner_ret, "x").unwrap().location.clone();
    assert_ne!(r_inner, r_mid);
    assert_ne!(r_inner, r_outer);

    // Leaving inner scopes restores mid `x` and then outer `x`.
    assert_eq!(f.local_at(l_mid_ret, "x").unwrap().location, r_mid);
    assert_eq!(f.local_at(l_outer_ret, "x").unwrap().location, r_outer);
}

#[test]
fn debug_loops_scope_and_shadowing() {
    let src = "\
func loop_vars(xs: List[int], d: Dict[str, int]) -> int:
    var i: int = 99
    var total: int = 0
    for i in 0..3:
        total += i
    for v in xs:
        total += v
    for k, val in d:
        total += len(k) + val
    while total > 10:
        var step: int = 1
        total -= step
    return i + total
";
    let c = compile_ok(src);
    verify_debug_invariants(&c.module, &c.metadata, &c.debug);

    let f = find_fn(&c.debug, "loop_vars");
    let pc_before_for = stmt_pc_on_line(f, 3);
    let pc_in_range = stmt_pc_on_line(f, 5);
    let pc_in_list = stmt_pc_on_line(f, 7);
    let pc_in_dict = stmt_pc_on_line(f, 9);
    let pc_in_while = stmt_pc_on_line(f, 12);
    let pc_return = stmt_pc_on_line(f, 13);

    let outer_i = f.local_at(pc_before_for, "i").unwrap().location.clone();
    let loop_i = f.local_at(pc_in_range, "i").unwrap().location.clone();
    assert_ne!(outer_i, loop_i);
    assert_eq!(f.local_at(pc_in_list, "i").unwrap().location, outer_i);
    assert_eq!(f.local_at(pc_return, "i").unwrap().location, outer_i);

    assert!(f.local_at(pc_in_list, "v").is_some());
    assert!(f.local_at(pc_in_dict, "v").is_none());
    assert!(f.local_at(pc_in_dict, "k").is_some());
    assert!(f.local_at(pc_in_dict, "val").is_some());
    assert!(f.local_at(pc_in_while, "k").is_none());
    assert!(f.local_at(pc_in_while, "val").is_none());
    assert!(f.local_at(pc_in_while, "step").is_some());
    assert!(f.local_at(pc_return, "step").is_none());
}

#[test]
fn debug_vectors_structs_optional_structs_and_globals() {
    let src = "\
from engine import world, Transform
var g_count: int = 1
var g_ent: Entity = world.spawn()
var g_opt := world.get(g_ent, Transform)
var g_label: str = \"ok\"
func geom(t: Transform, e: Entity) -> float:
    var v2: Vec2 = Vec2(1.0, 2.0)
    var opt := world.get(e, Transform)
    var unboxed_only: Transform
    var any_val: Any = g_label
    if opt != null:
        return opt.rotation
    return v2.x + t.position.y + unboxed_only.rotation + float(g_count) + len(any_val)
";
    let c = compile_ok(src);
    verify_debug_invariants(&c.module, &c.metadata, &c.debug);

    // Globals recorded with declared types.
    assert_eq!(c.debug.globals.len(), 4);
    assert_eq!(c.debug.global_by_name("g_count").unwrap().ty, DebugType::Int);
    assert_eq!(c.debug.global_by_name("g_ent").unwrap().ty, DebugType::Entity);
    assert!(matches!(c.debug.global_by_name("g_opt").unwrap().ty, DebugType::OptStruct(_)));
    assert_eq!(c.debug.global_by_name("g_label").unwrap().ty, DebugType::Str);

    let f = find_fn(&c.debug, "geom");
    let ret_pc = stmt_pc_on_line(f, 13);

    let t = f.local_at(ret_pc, "t").unwrap();
    assert!(matches!(t.ty, DebugType::Struct(_)));
    assert!(matches!(t.location, DebugLocation::Struct { flag: None, .. }));

    let opt = f.local_at(ret_pc, "opt").unwrap();
    assert!(matches!(opt.ty, DebugType::OptStruct(_)));
    assert!(matches!(opt.location, DebugLocation::Struct { flag: Some(_), .. }));

    let unboxed = f.local_at(ret_pc, "unboxed_only").unwrap();
    assert!(matches!(unboxed.ty, DebugType::Struct(_)));
    assert!(matches!(unboxed.location, DebugLocation::Struct { flag: None, .. }));

    let v2 = f.local_at(ret_pc, "v2").unwrap();
    assert_eq!(v2.ty, DebugType::Vec(2));
    assert!(matches!(v2.location, DebugLocation::Vector { count: 2, .. }));

    let any_val = f.local_at(ret_pc, "any_val").unwrap();
    assert_eq!(any_val.ty, DebugType::Any);
    assert!(matches!(any_val.location, DebugLocation::Any(_)));

    // Raw-local struct program keeps RuntimeMeta::layouts empty while DebugInfo still has the layout.
    let raw_src = "from engine import Transform\nfunc raw_only() -> float:\n    var t: Transform\n    return t.rotation\n";
    let rc = compile_ok(raw_src);
    verify_debug_invariants(&rc.module, &rc.metadata, &rc.debug);
    assert!(rc.metadata.layouts.is_empty());
    let rf = find_fn(&rc.debug, "raw_only");
    let r_ret = stmt_pc_on_line(rf, 4);
    let rt = rf.local_at(r_ret, "t").unwrap();
    let DebugLocation::Struct { layout, flag: None, .. } = rt.location else { panic!("expected struct location") };
    assert_eq!(rc.debug.layout(layout).unwrap().name, "Transform");
}

#[test]
fn debug_nonexecutable_and_multiple_functions_same_line() {
    let src = "\
const C: int = 42
pass
func a(x: int) -> int: return x + 1
func b(y: int) -> int: return y + 2
func c() -> int:
    const LOCAL_C: int = 7
    pass
    return LOCAL_C
";
    let c = compile_ok(src);
    verify_debug_invariants(&c.module, &c.metadata, &c.debug);

    // Non-executable declarations produce no statement starts.
    assert!(c.debug.stmts_for_line(1).is_empty());
    assert!(c.debug.stmts_for_line(2).is_empty());
    assert!(c.debug.stmts_for_line(6).is_empty());
    assert!(c.debug.stmts_for_line(7).is_empty());

    // Multiple functions with executable statements on the same line.
    let multi_src = "func a(x: int) -> int:\n    return x\nfunc b(y: int) -> int:\n    return y\n";
    let mc = compile_ok(multi_src);
    verify_debug_invariants(&mc.module, &mc.metadata, &mc.debug);
    assert_eq!(mc.debug.stmts_for_line(2).len(), 1);
    assert_eq!(mc.debug.stmts_for_line(4).len(), 1);

    // Manual check for multiple functions sharing the exact same source line.
    let mut synthetic_info = mc.debug.as_ref().clone();
    synthetic_info.functions[1].stmts[0].line = 2;
    let hits = synthetic_info.stmts_for_line(2);
    assert_eq!(hits.len(), 2);
    assert!(hits[0].func < hits[1].func);
}

struct DummyReplHost {
    next: u32,
}

impl ReplHost for DummyReplHost {
    fn session_dict(&mut self) -> u64 {
        buke::abi::box_obj(0, 1)
    }

    fn intern_str(&mut self, _s: &str) -> u64 {
        self.next += 1;
        buke::abi::box_obj(self.next, 1)
    }
}

#[test]
fn debug_repl_is_append_only_with_file_ids() {
    let mut api = common::api().1;
    api.types.push(StructDesc {
        name: "Solo".into(),
        size: 8,
        align: 4,
        fields: vec![ApiField::new("x", 0, Prim::I32, 1), ApiField::new("y", 4, Prim::F32, 1)],
        doc: String::new(),
        owner: "engine".into(),
        component: None,
        readonly: false,
    });
    let mut repl = ReplCompiler::new(&api);
    let mut host = DummyReplHost { next: 1 };

    let u1 = repl.compile_input("func f(s: Solo) -> float:\n    return s.y\n", &mut host).unwrap();
    verify_debug_invariants(&u1.module, &u1.metadata, &u1.debug);
    // File 0 is the synthetic `<prelude>` installed once on the first REPL input.
    let prelude_hits = u1.debug.stmts_for_file_line(0, 2);
    assert!(!prelude_hits.is_empty() && prelude_hits.iter().all(|h| h.synthetic));
    let f1 = find_fn(&u1.debug, "f");
    assert_eq!(f1.file_id, 1);
    assert!(!f1.synthetic);

    let prev_funcs = u1.debug.functions.clone();
    let u2 = repl.compile_input("if true:\n    var k: int = 3\n    k + 1\n", &mut host).unwrap();
    verify_debug_invariants(&u2.module, &u2.metadata, &u2.debug);
    assert_eq!(&u2.debug.functions[..prev_funcs.len()], prev_funcs.as_slice());

    // Same line numbers across different REPL inputs are disambiguated by file_id.
    let f1_hits = u2.debug.stmts_for_file_line(1, 2);
    let f2_hits = u2.debug.stmts_for_file_line(2, 2);
    assert_eq!(f1_hits.len(), 1);
    assert_eq!(f2_hits.len(), 1);
    assert_ne!(f1_hits[0].func, f2_hits[0].func);
    assert_eq!(u2.debug.stmts_for_line(2).iter().filter(|h| !h.synthetic).count(), 1);
    assert!(f2_hits[0].synthetic);
}

#[test]
fn class_methods_are_user_functions() {
    let src = "class P:\n    var hp: int = 3\n    func init(n: int):\n        self.hp = n\n    func hit(d: int) -> int:\n        var left := self.hp - d\n        return left\nfunc init():\n    print(P(4).hit(1))\n";
    let c = compile_ok(src);
    let find = |n: &str| find_fn(&c.debug, n);
    let hit = find("P$hit");
    assert!(!hit.synthetic && !find("P$init").synthetic);
    assert!(find("P$$new").synthetic && find("P$hit$dyn").synthetic);
    let names: Vec<&str> = hit.locals.iter().map(|l| l.name.as_str()).collect();
    assert!(["self", "d", "left"].iter().all(|n| names.contains(n)), "{names:?}");
}

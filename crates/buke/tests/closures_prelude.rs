//! Frontend, metadata, debug-info, narrowing and prelude-linking tests for P8 (closures & prelude).

use buke::check::Type;
use buke::metadata::{ContextKind, DebugLocation, META_VERSION_V2};
use buke::{CompiledBuke, ReplCompiler, ReplHost, analyze, compile};
use efevm::{ApiIndex, FieldDesc as ApiField, Prim, StructDesc};

fn sample_api() -> ApiIndex {
    let mut api = ApiIndex::default();
    api.types.push(StructDesc {
        name: "Vec2Like".into(),
        size: 8,
        align: 4,
        fields: vec![ApiField::new("x", 0, Prim::F32, 1), ApiField::new("y", 4, Prim::F32, 1)],
        doc: String::new(),
        owner: "engine".into(),
        component: None,
        readonly: false,
    });
    api
}

struct DummyReplHost {
    next: u64,
}

impl ReplHost for DummyReplHost {
    fn session_dict(&mut self) -> u64 {
        0x1000
    }

    fn intern_str(&mut self, _s: &str) -> u64 {
        let h = self.next;
        self.next = self.next.saturating_add(1);
        h
    }
}

fn func_names(c: &CompiledBuke) -> Vec<String> {
    c.module.data().names.funcs.iter().map(|(_, n)| n.clone()).filter(|n| !n.starts_with("buke.") && !n.starts_with("engine.")).collect()
}

#[test]
fn no_prelude_module_bytes_unchanged() {
    let api = sample_api();
    let plain = "\
func add(a: int, b: int) -> int:
    return a + b

func init():
    var x: int = add(2, 3)
";
    let c1 = compile(plain, "plain.buke", &api).unwrap();
    let c2 = compile(plain, "plain.buke", &api).unwrap();
    assert_eq!(c1.module.encode(), c2.module.encode());
    assert_eq!(c1.module.data().lines.files, vec!["plain.buke".to_string()]);
    assert!(c1.module.data().table.is_empty());
    assert!(c1.metadata.targets.is_empty());
    assert!(
        !func_names(&c1).iter().any(|n| matches!(n.as_str(), "map" | "filter" | "sorted" | "__buke_list_sort" | "__buke_merge_sort_keys"))
    );

    // User functions and locals named `map`/`filter`/`sorted` shadow the prelude without linking it.
    let shadowed = "\
func map(x: int) -> int:
    return x + 1

func filter(x: int) -> int:
    return x + 2

func sorted(x: int) -> int:
    return x + 3

func init():
    var a: int = map(1) + filter(2) + sorted(3)
";
    let cs = compile(shadowed, "shadow.buke", &api).unwrap();
    assert_eq!(cs.module.data().lines.files, vec!["shadow.buke".to_string()]);
    assert!(cs.module.data().table.is_empty());
    assert!(!func_names(&cs).iter().any(|n| n == "__buke_list_sort" || n == "__buke_merge_sort_keys"));
    assert_eq!(cs.debug.functions.iter().filter(|f| f.synthetic && f.name == "map").count(), 0);
}

#[test]
fn file_prelude_links_only_reachable() {
    let api = sample_api();

    let only_map = "func id(x): return x\nfunc init():\n    var r := map(id, [1, 2])\n";
    let cm = compile(only_map, "m.buke", &api).unwrap();
    let names = func_names(&cm);
    assert!(names.iter().any(|n| n == "map"), "{names:?}");
    assert!(!names.iter().any(|n| matches!(n.as_str(), "filter" | "sorted" | "__buke_list_sort" | "__buke_merge_sort_keys")), "{names:?}");
    assert_eq!(cm.module.data().lines.files, vec!["m.buke".to_string(), "<prelude>".to_string()]);

    let only_filter = "func pred(x): return x\nfunc init():\n    var r := filter(pred, [1, 2])\n";
    let cf = compile(only_filter, "f.buke", &api).unwrap();
    let names = func_names(&cf);
    assert!(names.iter().any(|n| n == "filter"), "{names:?}");
    assert!(!names.iter().any(|n| matches!(n.as_str(), "map" | "sorted" | "__buke_list_sort" | "__buke_merge_sort_keys")), "{names:?}");

    let only_sorted = "func init():\n    var r := sorted([3, 1, 2])\n";
    let cs = compile(only_sorted, "s.buke", &api).unwrap();
    let names = func_names(&cs);
    assert!(names.iter().any(|n| n == "sorted") && names.iter().any(|n| n == "__buke_merge_sort_keys"), "{names:?}");
    assert!(!names.iter().any(|n| matches!(n.as_str(), "map" | "filter" | "__buke_list_sort")), "{names:?}");

    let only_sort = "func init():\n    var xs: List[int] = [3, 1, 2]\n    xs.sort()\n";
    let cl = compile(only_sort, "l.buke", &api).unwrap();
    let names = func_names(&cl);
    assert!(names.iter().any(|n| n == "__buke_list_sort") && names.iter().any(|n| n == "__buke_merge_sort_keys"), "{names:?}");
    assert!(!names.iter().any(|n| matches!(n.as_str(), "map" | "filter" | "sorted")), "{names:?}");

    // Using both `sorted` and `items.sort()` emits `__buke_merge_sort_keys` exactly once.
    let both = "func init():\n    var xs: List[int] = [3, 1, 2]\n    var ys := sorted(xs)\n    xs.sort()\n";
    let cb = compile(both, "b.buke", &api).unwrap();
    let names = func_names(&cb);
    assert_eq!(names.iter().filter(|n| n.as_str() == "__buke_merge_sort_keys").count(), 1, "{names:?}");

    // Prelude modules carry BKRM v2 metadata (because `resolve_call` is imported).
    let enc = buke::metadata::encode_v2(&cb.metadata, Some([1u8; 32]));
    let dec = buke::metadata::decode(&enc).unwrap();
    assert_eq!(dec.version, META_VERSION_V2);
}

#[test]
fn debug_info_cell_capture_and_synthetic() {
    let api = sample_api();
    let src = "\
func make(start: int):
    var n := start
    const STEP = 2
    var inc = fn() -> int:
        n += STEP
        return n
    var shadow = fn(n: int) -> int:
        return n + 1
    var pure_fn = fn(x: int) -> int: x * 2
    func helper() -> int:
        return n
    var out := map(pure_fn, [1, 2])
    return inc
";
    let c = compile(src, "dbg.buke", &api).unwrap();
    let make = c.debug.functions.iter().find(|f| f.name == "make").expect("make debug fn");
    assert!(!make.synthetic);
    assert!(make.locals.iter().any(|l| l.name == "n" && matches!(l.location, DebugLocation::Cell(_))), "{:?}", make.locals);
    // `start` is not captured, only `n`.
    assert!(make.locals.iter().any(|l| l.name == "start" && matches!(l.location, DebugLocation::Raw(_))), "{:?}", make.locals);

    // Capturing closures are user functions (`synthetic: false`) with `DebugLocation::Capture`.
    let helper = c.debug.functions.iter().find(|f| f.name == "helper").expect("helper debug fn");
    assert!(!helper.synthetic);
    assert!(
        helper.locals.iter().any(|l| l.name == "n" && matches!(l.location, DebugLocation::Capture { index: 0, by_cell: true, .. })),
        "{:?}",
        helper.locals
    );

    // `map` from prelude is synthetic.
    let map_fn = c.debug.functions.iter().find(|f| f.name == "map").expect("map debug fn");
    assert!(map_fn.synthetic);
    assert_eq!(map_fn.file_id, 1);

    // Capture counts in CallTarget match the closure descriptors.
    assert!(c.metadata.targets.iter().any(|t| t.context == ContextKind::Closure && t.captures == 1), "{:?}", c.metadata.targets);
    assert!(c.metadata.targets.iter().any(|t| t.context == ContextKind::None && t.captures == 0), "{:?}", c.metadata.targets);

    // `shadow` has param `n` which is NOT a capture (parameter shadows nothing here).
    let shadow_fn = c.debug.functions.iter().find(|f| f.name.starts_with("<fn:7:")).expect("shadow fn");
    assert!(!shadow_fn.synthetic);
    assert!(shadow_fn.locals.iter().any(|l| l.name == "n" && matches!(l.location, DebugLocation::Raw(_))));

    // Self capture inside a class method is recorded as `by_cell: false`.
    let cls_src = "\
class Boxed:
    var v: int = 1
    func make_reader():
        return fn() -> int: return self.v
";
    let cc = compile(cls_src, "cls.buke", &api).unwrap();
    let reader = cc.debug.functions.iter().find(|f| f.name.starts_with("<fn:")).expect("reader fn");
    assert!(
        reader.locals.iter().any(|l| l.name == "self" && matches!(l.location, DebugLocation::Capture { by_cell: false, .. })),
        "{:?}",
        reader.locals
    );
}

#[test]
fn closure_narrowing_invalidated() {
    let api = sample_api();

    // Case 1: closure defined BEFORE `if x is int:` prevents narrowing.
    let s1 = "\
func f(x: Any):
    var g = fn():
        x = \"oops\"
    if x is int:
        g()
        return x
";
    let a1 = analyze(s1, &api, None);
    assert!(a1.diagnostics.is_empty(), "{:?}", a1.diagnostics);
    let ck1 = a1.checked.unwrap();
    let mut found_return_x = false;
    for s in &ck1.program.stmts {
        if let buke::ast::StmtKind::Func(f) = &s.kind
            && let Some(buke::ast::Stmt { kind: buke::ast::StmtKind::If { arms, .. }, .. }) = f.body.stmts.get(1)
            && let Some(buke::ast::Stmt { kind: buke::ast::StmtKind::Return(Some(e)), .. }) = arms[0].1.stmts.get(1)
        {
            assert_eq!(ck1.ty(e.id), &Type::Any, "x must not be narrowed when an earlier closure assigns it");
            found_return_x = true;
        }
    }
    assert!(found_return_x);

    // Case 2: closure defined inside a nested `if` inside `if x is int:` invalidates `x` after restore.
    let s2 = "\
func f(x: Any, cond: bool):
    if x is int:
        if cond:
            var g = fn():
                x = \"oops\"
            g()
        return x
";
    let a2 = analyze(s2, &api, None);
    assert!(a2.diagnostics.is_empty(), "{:?}", a2.diagnostics);
    let ck2 = a2.checked.unwrap();
    let mut found_s2 = false;
    for s in &ck2.program.stmts {
        if let buke::ast::StmtKind::Func(f) = &s.kind
            && let Some(buke::ast::Stmt { kind: buke::ast::StmtKind::If { arms, .. }, .. }) = f.body.stmts.first()
            && let Some(buke::ast::Stmt { kind: buke::ast::StmtKind::Return(Some(e)), .. }) = arms[0].1.stmts.get(1)
        {
            assert_eq!(ck2.ty(e.id), &Type::Any, "x narrowing must not survive nested closure mutation");
            found_s2 = true;
        }
    }
    assert!(found_s2);

    // Case 3: loop back-edge with closure inside a call arg invalidates `x` before checking loop body.
    let s3 = "\
func keep(f: Callable):
    pass
func f(x: Any):
    if x is int:
        for i in 0..2:
            var y = x
            keep(fn(): x = \"oops\")
";
    let a3 = analyze(s3, &api, None);
    assert!(a3.diagnostics.is_empty(), "{:?}", a3.diagnostics);
    let ck3 = a3.checked.unwrap();
    let mut found_s3 = false;
    for s in &ck3.program.stmts {
        if let buke::ast::StmtKind::Func(f) = &s.kind
            && f.name.name == "f"
            && let Some(buke::ast::Stmt { kind: buke::ast::StmtKind::If { arms, .. }, .. }) = f.body.stmts.first()
            && let Some(buke::ast::Stmt { kind: buke::ast::StmtKind::ForRange { body, .. }, .. }) = arms[0].1.stmts.first()
            && let Some(buke::ast::Stmt { kind: buke::ast::StmtKind::Var { init: Some(e), .. }, .. }) = body.stmts.first()
        {
            assert_eq!(ck3.ty(e.id), &Type::Any, "x narrowing must be invalidated across loop back-edge");
            found_s3 = true;
        }
    }
    assert!(found_s3);

    // Case 4: narrowing does not leak into a read-only closure body.
    let s4 = "\
func f(x: Any):
    if x is int:
        var g = fn():
            return x
        return g()
";
    let a4 = analyze(s4, &api, None);
    assert!(a4.diagnostics.is_empty(), "{:?}", a4.diagnostics);
    let ck4 = a4.checked.unwrap();
    let closure = &ck4.closures[0];
    assert_eq!(closure.captures[0].ty, Type::Any);
}

#[test]
fn capture_order_and_transitive_metadata() {
    let api = sample_api();
    let src = "\
func outer(a: int):
    var b := 10
    const C = 3
    return fn():
        return fn() -> int:
            b += a + C
            return b
";
    let a = analyze(src, &api, None);
    assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
    let ck = a.checked.unwrap();
    assert_eq!(ck.closures.len(), 2);
    // Both mid and inner must have captures sorted strictly by `(origin_frame, origin_slot)`: `a` then `b`.
    for c in &ck.closures {
        assert_eq!(c.captures.len(), 2);
        assert_eq!(c.captures[0].name, "a");
        assert_eq!(c.captures[1].name, "b");
        assert!(c.captures[0].by_cell && c.captures[1].by_cell);
    }
    let inner = ck.closures.iter().find(|c| c.captures[0].parent_capture.is_some()).unwrap();
    assert_eq!(inner.captures[0].parent_capture, Some(0));
    assert_eq!(inner.captures[1].parent_capture, Some(1));
}

#[test]
fn prelude_error_spans_and_shadowing() {
    let api = sample_api();

    let bad_map = "func init():\n    var r := map(fn(x): x, 123)\n";
    let e = compile(bad_map, "err.buke", &api).err().expect("expected type error");
    let msg = e.to_string();
    assert!(msg.contains("2:") && msg.contains("List"), "{msg}");

    let bad_kw = "func init():\n    var r := sorted([1, 2], bogus = 3)\n";
    let e2 = compile(bad_kw, "err.buke", &api).err().expect("expected kw error");
    assert!(e2.to_string().contains("2:") && e2.to_string().contains("bogus"), "{e2}");

    let bad_sort = "func init():\n    var xs: List[int] = [1, 2]\n    xs.sort(bogus = 1)\n";
    let e3 = compile(bad_sort, "err.buke", &api).err().expect("expected sort kw error");
    assert!(e3.to_string().contains("3:") && e3.to_string().contains("bogus"), "{e3}");

    // Shadowing `sorted` in REPL removes prelude `key=` keyword support.
    let mut repl = ReplCompiler::new(&api);
    let mut host = DummyReplHost { next: 1 };
    // First failing input must not commit prelude installation.
    assert!(repl.compile_input("1 +\n", &mut host).is_err());
    assert_eq!(repl.table_len(), 0);
    // First valid input installs all 3 prelude targets once.
    let u1 = repl.compile_input("sorted([3, 1, 2], key = fn(x): -x)\n", &mut host).unwrap();
    assert_eq!(u1.metadata.targets.len(), 4); // map, filter, sorted, <fn>
    let u2 = repl.compile_input("func sorted(x):\n    return x\n", &mut host).unwrap();
    assert_eq!(u2.metadata.targets.len(), 5);
    let e4 = repl.compile_input("sorted([1, 2], key = fn(x): x)\n", &mut host).err().expect("shadowed sorted rejects kw");
    assert!(e4.to_string().contains("keyword"), "{e4}");

    // `const` captured struct/vector cannot have fields assigned inside a closure.
    let const_vec = "func f():\n    const v = Vec2(1.0, 2.0)\n    return fn():\n        v.x = 3.0\n";
    let e5 = compile(const_vec, "cv.buke", &api).err().expect("const field write error");
    assert!(e5.to_string().contains("constant"), "{e5}");

    // `super.init` inside a closure inside `init` is rejected.
    let super_init = "\
class A:
    func init():
        pass
class B(A):
    func init():
        super.init()
        var g = fn():
            super.init()
";
    let e6 = compile(super_init, "si.buke", &api).err().expect("super.init inside closure error");
    assert!(e6.to_string().contains("first statement"), "{e6}");
}

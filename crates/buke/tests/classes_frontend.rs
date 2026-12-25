//! P5 class frontend tests (design §4.1, §4.2, §4.4, §4.5):
//! parsing, hierarchy resolution, flattening, override signatures, `super` lexical targets,
//! `is` / `is not` type tests, metadata layout prefix validation and compile-time gating.

mod common;

use buke::ast::{BinOp, Expr, ExprKind, Stmt, StmtKind};
use buke::check::{Checked, ClassTarget, Type, TypeTestTarget};
use buke::metadata::{
    CallTarget, ClassDesc, ClassId, ClassKind, ContextKind, FieldDesc, LayoutId, MethodDesc, RuntimeMeta, RuntimeType, SymbolId, TargetId,
    ValueLayout, decode,
};
use buke::{CompileOptions, ReplCompiler, ReplHost, analyze, check_source, compile, compile_with};
use efevm::ApiIndex;

fn api() -> ApiIndex {
    common::api().1
}

fn check_ok(src: &str) -> Checked {
    check_source(src, &api()).unwrap_or_else(|e| panic!("expected clean check for:\n{src}\ngot:\n{e}"))
}

fn check_errs(src: &str) -> Vec<String> {
    let a = analyze(src, &api(), None);
    let errs: Vec<String> = a.diagnostics.into_iter().filter(|d| d.is_error()).map(|d| d.message).collect();
    assert!(!errs.is_empty(), "expected errors for:\n{src}");
    errs
}

fn collect_calls<'a>(stmts: &'a [Stmt], out: &mut Vec<&'a Expr>) {
    for s in stmts {
        match &s.kind {
            StmtKind::Var { init: Some(e), .. } | StmtKind::Const { init: e, .. } | StmtKind::Return(Some(e)) | StmtKind::Expr(e) => {
                collect_expr_calls(e, out);
            }
            StmtKind::Assign { target, value, .. } => {
                collect_expr_calls(target, out);
                collect_expr_calls(value, out);
            }
            StmtKind::If { arms, else_body } => {
                for (c, b) in arms {
                    collect_expr_calls(c, out);
                    collect_calls(&b.stmts, out);
                }
                if let Some(b) = else_body {
                    collect_calls(&b.stmts, out);
                }
            }
            StmtKind::While { cond, body } => {
                collect_expr_calls(cond, out);
                collect_calls(&body.stmts, out);
            }
            StmtKind::ForRange { start, end, body, .. } => {
                collect_expr_calls(start, out);
                collect_expr_calls(end, out);
                collect_calls(&body.stmts, out);
            }
            StmtKind::ForIn { iter, body, .. } => {
                collect_expr_calls(iter, out);
                collect_calls(&body.stmts, out);
            }
            StmtKind::Match { scrutinee, arms } => {
                collect_expr_calls(scrutinee, out);
                for a in arms {
                    collect_calls(&a.body.stmts, out);
                }
            }
            StmtKind::Func(f) => collect_calls(&f.body.stmts, out),
            StmtKind::Class(c) => {
                for m in &c.methods {
                    collect_calls(&m.body.stmts, out);
                }
            }
            StmtKind::Var { init: None, .. }
            | StmtKind::Return(None)
            | StmtKind::Break
            | StmtKind::Continue
            | StmtKind::Pass
            | StmtKind::Import { .. }
            | StmtKind::FromImport { .. } => {}
        }
    }
}

fn collect_expr_calls<'a>(e: &'a Expr, out: &mut Vec<&'a Expr>) {
    match &e.kind {
        ExprKind::Call { callee, args } => {
            out.push(e);
            collect_expr_calls(callee, out);
            for a in args {
                collect_expr_calls(&a.value, out);
            }
        }
        ExprKind::Attr(o, _) | ExprKind::Unary(_, o) | ExprKind::TypeTest { value: o, .. } => collect_expr_calls(o, out),
        ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => {
            collect_expr_calls(l, out);
            collect_expr_calls(r, out);
        }
        ExprKind::List(items) => {
            for it in items {
                collect_expr_calls(it, out);
            }
        }
        ExprKind::Dict(pairs) => {
            for (k, v) in pairs {
                collect_expr_calls(k, out);
                collect_expr_calls(v, out);
            }
        }
        ExprKind::FStr(parts) => {
            for p in parts {
                if let buke::ast::FStrPart::Expr { expr, .. } = p {
                    collect_expr_calls(expr, out);
                }
            }
        }
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Str(_)
        | ExprKind::Bool(_)
        | ExprKind::Null
        | ExprKind::Name(_)
        | ExprKind::Super
        | ExprKind::Error => {}
    }
}

#[test]
fn inheritance_cycle() {
    let e = check_errs("class A(A):\n    pass\n");
    assert!(e.iter().any(|m| m.contains("inherit from itself")), "{e:?}");

    let e = check_errs("class A(B):\n    pass\nclass B(A):\n    pass\n");
    assert_eq!(e.len(), 1, "{e:?}");
    assert!(e[0].contains("inheritance cycle"), "{e:?}");

    let e = check_errs("class A(B):\n    pass\nclass B(C):\n    pass\nclass C(A):\n    pass\n");
    assert_eq!(e.len(), 1, "{e:?}");
    assert!(e[0].contains("inheritance cycle"), "{e:?}");

    // A non-cycle class inheriting into a cycle terminates and does not duplicate diagnostics.
    let e = check_errs("class D(A):\n    pass\nclass A(B):\n    pass\nclass B(A):\n    pass\n");
    assert_eq!(e.len(), 1, "{e:?}");
    assert!(e[0].contains("inheritance cycle"), "{e:?}");

    // Depth 64 (65 classes total: C0..=C64) is valid; depth 65 (C65) is rejected.
    let mut chain = String::from("class C0:\n    pass\n");
    for i in 1..=64 {
        chain.push_str(&format!("class C{i}(C{}):\n    pass\n", i - 1));
    }
    let ck = check_ok(&chain);
    assert_eq!(ck.classes.classes[64].depth, 64);

    chain.push_str("class C65(C64):\n    pass\n");
    let e = check_errs(&chain);
    assert!(e.iter().any(|m| m.contains("maximum inheritance depth of 64")), "{e:?}");
}

#[test]
fn override_signature() {
    let ok_src = "\
class Base:
    func hit(dmg: int, crit: bool = false) -> int:
        return dmg
class Sub(Base):
    func hit(dmg: int, crit: bool = false) -> int:
        return dmg * 2
";
    let ck = check_ok(ok_src);
    let base_id = ck.classes.id_of("Base").unwrap();
    let sub_id = ck.classes.id_of("Sub").unwrap();
    let bm = ck.classes.method(base_id, "hit").unwrap();
    let sm = ck.classes.method(sub_id, "hit").unwrap();
    assert_eq!(bm.slot, sm.slot);
    assert_ne!(bm.target, sm.target);
    assert_eq!(sm.declaring_class, sub_id);

    let cases = [
        ("func hit(dmg: int) -> int:\n        return dmg", "parameter(s)"),
        ("func hit(amount: int, crit: bool = false) -> int:\n        return amount", "named `amount`, expected `dmg`"),
        ("func hit(dmg: float, crit: bool = false) -> int:\n        return 0", "has type `float`, expected `int`"),
        ("func hit(dmg: int, crit: bool = true) -> int:\n        return dmg", "default does not match"),
        ("func hit(dmg: int, crit: bool) -> int:\n        return dmg", "default does not match"),
        ("func hit(dmg: int, crit: bool = false) -> float:\n        return 0.0", "returns `float`, expected `int`"),
        ("func hit(dmg: int, crit: bool = false):\n        return dmg", "returns `Any`, expected `int`"),
    ];
    for (sig, needle) in cases {
        let src =
            format!("class Base:\n    func hit(dmg: int, crit: bool = false) -> int:\n        return dmg\nclass Sub(Base):\n    {sig}\n");
        let e = check_errs(&src);
        assert!(e.iter().any(|m| m.contains(needle)), "case {sig:?}: expected {needle:?}, got {e:?}");
    }

    // Derived `init` may change parameters, but must call `super.init(...)` as its first statement.
    let init_ok = "\
class Base:
    var hp: int = 0
    func init(hp: int):
        self.hp = hp
class Mid(Base):
    pass
class Leaf(Mid):
    var mana: int = 0
    func init(hp: int, mana: int):
        super.init(hp)
        self.mana = mana
";
    let ck = check_ok(init_ok);
    let base_id = ck.classes.id_of("Base").unwrap();
    let mid_id = ck.classes.id_of("Mid").unwrap();
    let leaf_id = ck.classes.id_of("Leaf").unwrap();
    let mid = ck.classes.get(mid_id).unwrap();
    let leaf = ck.classes.get(leaf_id).unwrap();
    assert!(!mid.init.as_ref().unwrap().has_own_init);
    assert_eq!(mid.init.as_ref().unwrap().declaring_class, base_id);
    assert!(leaf.init.as_ref().unwrap().calls_super_init);

    let e = check_errs(
        "class Base:\n    func init(x: int):\n        pass\nclass Mid(Base):\n    pass\nclass Leaf(Mid):\n    func init(x: int):\n        var y = x\n        super.init(y)\n",
    );
    assert!(e.iter().any(|m| m.contains("first statement")), "{e:?}");

    let e = check_errs(
        "class Base:\n    func init():\n        pass\nclass Sub(Base):\n    func init():\n        if true:\n            super.init()\n",
    );
    assert!(e.iter().any(|m| m.contains("first statement")), "{e:?}");

    let e = check_errs("class Base:\n    func init():\n        pass\nclass Sub(Base):\n    func init():\n        pass\n");
    assert!(e.iter().any(|m| m.contains("must call `super.init(...)`")), "{e:?}");

    let e = check_errs(
        "class Base:\n    func init():\n        pass\nclass Sub(Base):\n    func init():\n        super.init()\n        super.init()\n",
    );
    assert!(e.iter().any(|m| m.contains("first statement of `init`")), "{e:?}");

    let e = check_errs("class Base:\n    pass\nclass Sub(Base):\n    func init():\n        super.init()\n");
    assert!(e.iter().any(|m| m.contains("does not define `init`")), "{e:?}");

    let e = check_errs("class Base:\n    func init() -> int:\n        return 1\n");
    assert!(e.iter().any(|m| m.contains("cannot declare a return type")), "{e:?}");
}

#[test]
fn stable_parent_slots() {
    // Declared in reverse order to exercise forward reference resolution.
    let src = "\
class Leaf(Mid):
    var extra: float = 1.0
    func leaf_only() -> int:
        return 3
    func alpha() -> int:
        return super.alpha() + 100
class Mid(Base):
    var mid_field := \"ok\"
    func mid_only() -> int:
        return 2
    func alpha() -> int:
        return super.alpha() + 10
class Base:
    var hp: int = 10
    var pos: Vec2
    func alpha() -> int:
        return 1
    func beta() -> int:
        return 2
";
    let ck = check_ok(src);
    let t = &ck.classes;
    let base_id = t.id_of("Base").unwrap();
    let mid_id = t.id_of("Mid").unwrap();
    let leaf_id = t.id_of("Leaf").unwrap();

    // Base precedes Mid precedes Leaf in topological order.
    assert_eq!(t.topo_order, vec![base_id, mid_id, leaf_id]);

    let base = t.get(base_id).unwrap();
    let mid = t.get(mid_id).unwrap();
    let leaf = t.get(leaf_id).unwrap();

    assert_eq!(base.fields.len(), 2);
    assert_eq!(mid.fields.len(), 3);
    assert_eq!(leaf.fields.len(), 4);
    for (i, bf) in base.fields.iter().enumerate() {
        assert_eq!(bf.slot, i as u32);
        let mf = &mid.fields[i];
        let lf = &leaf.fields[i];
        assert_eq!((mf.slot, mf.name_id, &mf.name, &mf.ty, mf.declaring_class), (bf.slot, bf.name_id, &bf.name, &bf.ty, base_id));
        assert_eq!((lf.slot, lf.name_id, &lf.name, &lf.ty, lf.declaring_class), (bf.slot, bf.name_id, &bf.name, &bf.ty, base_id));
    }
    assert_eq!(mid.fields[2].ty, Type::Str);
    assert_eq!(leaf.fields[2].ty, Type::Str);
    assert_eq!(leaf.fields[3].ty, Type::Float);
    assert_eq!(leaf.fields[3].slot, 3);

    // `alpha` keeps slot 0 across overrides; `beta` keeps slot 1 and target; new methods append.
    assert_eq!(base.methods.iter().map(|m| (m.name.as_str(), m.slot)).collect::<Vec<_>>(), vec![("alpha", 0), ("beta", 1)]);
    assert_eq!(mid.methods.iter().map(|m| (m.name.as_str(), m.slot)).collect::<Vec<_>>(), vec![("alpha", 0), ("beta", 1), ("mid_only", 2)]);
    assert_eq!(
        leaf.methods.iter().map(|m| (m.name.as_str(), m.slot)).collect::<Vec<_>>(),
        vec![("alpha", 0), ("beta", 1), ("mid_only", 2), ("leaf_only", 3)]
    );
    assert_eq!(mid.methods[1].target, base.methods[1].target);
    assert_eq!(leaf.methods[1].target, base.methods[1].target);
    assert_eq!(leaf.methods[2].target, mid.methods[2].target);
    assert_ne!(mid.methods[0].target, base.methods[0].target);
    assert_ne!(leaf.methods[0].target, mid.methods[0].target);
    assert_eq!(mid.methods[0].declaring_class, mid_id);
    assert_eq!(leaf.methods[0].declaring_class, leaf_id);
    assert!(matches!(&t.targets[base.constructor.0 as usize], ClassTarget::Ctor { class, .. } if *class == base_id));

    // Deterministic across repeated checks.
    assert_eq!(check_ok(src).classes, *t);

    // Limits: 1024 fields allowed, 1025 rejected; 1024 methods allowed (override ok), 1025 rejected.
    let mut fsrc = String::from("class BigBase:\n");
    for i in 0..1024 {
        fsrc.push_str(&format!("    var f{i}: int\n"));
    }
    assert_eq!(check_ok(&fsrc).classes.classes[0].fields.len(), 1024);
    fsrc.push_str("class TooBig(BigBase):\n    var overflow: int\n");
    assert!(check_errs(&fsrc).iter().any(|m| m.contains("maximum of 1024 fields")));

    let mut msrc = String::from("class BigM:\n");
    for i in 0..1024 {
        msrc.push_str(&format!("    func m{i}():\n        pass\n"));
    }
    msrc.push_str("class OverrideOk(BigM):\n    func m0():\n        pass\n");
    assert_eq!(check_ok(&msrc).classes.classes[1].methods.len(), 1024);
    msrc.push_str("class TooManyM(OverrideOk):\n    func extra():\n        pass\n");
    assert!(check_errs(&msrc).iter().any(|m| m.contains("maximum of 1024 virtual methods")));
}

#[test]
fn super_lexical_target() {
    let src = "\
class A:
    func f() -> int:
        return 1
    func g() -> int:
        return 2
class B(A):
    func f() -> int:
        return super.f() + 10
class C(B):
    func f() -> int:
        return super.f() + 100
    func g() -> int:
        return super.g() + 200
";
    let ck = check_ok(src);
    let a_id = ck.classes.id_of("A").unwrap();
    let b_id = ck.classes.id_of("B").unwrap();
    let c_id = ck.classes.id_of("C").unwrap();
    let a_f = ck.classes.method(a_id, "f").unwrap();
    let a_g = ck.classes.method(a_id, "g").unwrap();
    let b_f = ck.classes.method(b_id, "f").unwrap();

    let mut calls = Vec::new();
    collect_calls(&ck.program.stmts, &mut calls);
    let mut supers: Vec<_> = calls.iter().filter_map(|e| ck.super_calls.get(&e.id)).collect();
    supers.sort_by_key(|s| (s.caller_class, s.slot));
    assert_eq!(supers.len(), 3, "{supers:?}");

    // B.f's `super.f()` binds lexically to A.f, never redispatching through C.
    assert_eq!(supers[0].caller_class, b_id);
    assert_eq!(supers[0].parent_class, a_id);
    assert_eq!(supers[0].declaring_class, a_id);
    assert_eq!(supers[0].target, a_f.target);
    assert_eq!(supers[0].slot, Some(a_f.slot));

    // C.f's `super.f()` binds lexically to B.f.
    assert_eq!(supers[1].caller_class, c_id);
    assert_eq!(supers[1].parent_class, b_id);
    assert_eq!(supers[1].declaring_class, b_id);
    assert_eq!(supers[1].target, b_f.target);
    assert_eq!(supers[1].slot, Some(b_f.slot));

    // C.g's `super.g()` looks up lexical parent B, resolving to inherited A.g.
    assert_eq!(supers[2].caller_class, c_id);
    assert_eq!(supers[2].parent_class, b_id);
    assert_eq!(supers[2].declaring_class, a_id);
    assert_eq!(supers[2].target, a_g.target);
    assert_eq!(supers[2].slot, Some(a_g.slot));

    // Invalid `super` uses.
    assert!(check_errs("func f():\n    super.m()\n").iter().any(|m| m.contains("inside a class method")));
    assert!(check_errs("class A:\n    func f():\n        super.m()\n").iter().any(|m| m.contains("no base class")));
    assert!(
        check_errs("class A:\n    pass\nclass B(A):\n    func f():\n        super.missing()\n")
            .iter()
            .any(|m| m.contains("no method `missing`"))
    );
    assert!(
        check_errs("class A:\n    var x: int = 1\nclass B(A):\n    func f() -> int:\n        return super.x\n")
            .iter()
            .any(|m| m.contains("method call"))
    );
    assert!(
        check_errs("class A:\n    var x: int = 1\nclass B(A):\n    func f():\n        super.x = 2\n")
            .iter()
            .any(|m| m.contains("cannot assign to `super`"))
    );
}

#[test]
fn forged_child_layout_rejected() {
    let base_meta = RuntimeMeta {
        symbols: vec!["Base".into(), "Child".into(), "x".into(), "y".into(), "z".into(), "m0".into(), "m1".into()],
        layouts: ValueLayout::synthetic_vecs().to_vec(),
        targets: vec![
            CallTarget { function: 0, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 },
            CallTarget { function: 1, min_args: 0, max_args: 0, context: ContextKind::Receiver, captures: 0 },
            CallTarget { function: 2, min_args: 0, max_args: 0, context: ContextKind::Receiver, captures: 0 },
        ],
        classes: vec![
            ClassDesc {
                name: SymbolId(0),
                parent: None,
                kind: ClassKind::Plain,
                fields: vec![
                    FieldDesc { name: SymbolId(2), ty: RuntimeType::Int, slot: 0 },
                    FieldDesc { name: SymbolId(3), ty: RuntimeType::Value(LayoutId(0)), slot: 1 },
                ],
                methods: vec![MethodDesc { name: SymbolId(5), slot: 0, target: TargetId(1), declaring_class: ClassId(0) }],
                constructor: TargetId(0),
            },
            ClassDesc {
                name: SymbolId(1),
                parent: Some(ClassId(0)),
                kind: ClassKind::Plain,
                fields: vec![
                    FieldDesc { name: SymbolId(2), ty: RuntimeType::Int, slot: 0 },
                    FieldDesc { name: SymbolId(3), ty: RuntimeType::Value(LayoutId(0)), slot: 1 },
                    FieldDesc { name: SymbolId(4), ty: RuntimeType::Str, slot: 2 },
                ],
                methods: vec![
                    MethodDesc { name: SymbolId(5), slot: 0, target: TargetId(2), declaring_class: ClassId(1) },
                    MethodDesc { name: SymbolId(6), slot: 1, target: TargetId(2), declaring_class: ClassId(1) },
                ],
                constructor: TargetId(0),
            },
        ],
        roots: buke::abi::RootMaps::default(),
    };
    base_meta.validate().unwrap();
    decode(&base_meta.encode_v2(None)).unwrap();

    let reject = |m: RuntimeMeta, label: &str| {
        assert!(m.validate().is_err(), "{label}: validate unexpectedly accepted forged metadata");
        assert!(decode(&m.encode_v2(None)).is_err(), "{label}: decode unexpectedly accepted forged metadata");
    };

    let mut m = base_meta.clone();
    m.classes[1].fields.pop();
    m.classes[1].fields.pop();
    reject(m, "child drops parent field");

    let mut m = base_meta.clone();
    m.classes[1].fields[0].name = SymbolId(4);
    m.classes[1].fields[2].name = SymbolId(2);
    reject(m, "child renames parent field");

    let mut m = base_meta.clone();
    m.classes[1].fields[1].ty = RuntimeType::Float;
    reject(m, "child retypes parent field");

    let mut m = base_meta.clone();
    m.classes[1].fields.swap(0, 1);
    reject(m, "child swaps parent field order");

    let mut m = base_meta.clone();
    m.classes[1].methods.clear();
    reject(m, "child drops parent method");

    let mut m = base_meta.clone();
    m.classes[1].methods[0].name = SymbolId(6);
    m.classes[1].methods[1].name = SymbolId(5);
    reject(m, "child renames parent method");

    let mut m = base_meta.clone();
    m.classes[1].methods.swap(0, 1);
    reject(m, "child swaps parent method order");

    let mut m = base_meta.clone();
    m.classes[1].fields[2].name = SymbolId(5);
    reject(m, "field/method collision");

    let mut m = base_meta.clone();
    m.classes[1].fields[2].name = SymbolId(2);
    reject(m, "duplicate field name");

    let mut m = base_meta.clone();
    m.classes[1].methods[1].name = SymbolId(5);
    reject(m, "duplicate method name");
}

#[test]
fn collisions_shadowing_and_field_rules() {
    assert!(
        check_errs("class A:\n    var x: int\nclass B(A):\n    var x: int\n")
            .iter()
            .any(|m| m.contains("shadows field inherited from `A`"))
    );
    assert!(check_errs("class A:\n    var x: int\n    func x():\n        pass\n").iter().any(|m| m.contains("both a field and a method")));
    assert!(
        check_errs("class A:\n    func m():\n        pass\nclass B(A):\n    var m: int\n")
            .iter()
            .any(|m| m.contains("collides with inherited method"))
    );
    assert!(
        check_errs("class A:\n    var f: int\nclass B(A):\n    func f():\n        pass\n")
            .iter()
            .any(|m| m.contains("collides with inherited field"))
    );
    assert!(
        check_errs("class A:\n    func init():\n        pass\nclass B(A):\n    var init: int\n")
            .iter()
            .any(|m| m.contains("collides with inherited method"))
    );
    assert!(check_errs("class A:\n    var x: int\n    var x: float\n").iter().any(|m| m.contains("declared twice")));
    assert!(check_errs("class A:\n    func m():\n        pass\n    func m():\n        pass\n").iter().any(|m| m.contains("defined twice")));
    assert!(check_errs("class A:\n    func m(self):\n        pass\n").iter().any(|m| m.contains("implicit")));
    assert!(check_errs("class A:\n    pass\nclass A:\n    pass\n").iter().any(|m| m.contains("defined twice")));
    assert!(check_errs("func A():\n    pass\nclass A:\n    pass\n").iter().any(|m| m.contains("already defined")));
    assert!(check_errs("class int:\n    pass\n").iter().any(|m| m.contains("built-in type")));
    assert!(check_errs("class init:\n    pass\n").iter().any(|m| m.contains("export name")));
    assert!(check_errs("class A(Transform):\n    pass\n").iter().any(|m| m.contains("struct `Transform`")));
    assert!(check_errs("class A(Nope):\n    pass\n").iter().any(|m| m.contains("unknown base class `Nope`")));
    assert!(check_errs("@script\nclass S:\n    pass\nclass A(S):\n    pass\n").iter().any(|m| m.contains("`@script` class `S`")));

    // Dynamic `var` vs inferred `:=`, forward-ref field types, vector/struct fields, subtype assignment.
    let ok_src = "\
class Base:
    var dyn_f = 1
    var inf_f := 2
    var pos: Vec2
    var tr: Transform
    var peer: Child = null
    func mutate():
        self.dyn_f = \"now str\"
        self.pos.x = 1.0
class Child(Base):
    func check_inf():
        self.inf_f = 3
var b: Base = Child()
var c: Child = Child()
var d := b is Child
";
    let ck = check_ok(ok_src);
    let base_id = ck.classes.id_of("Base").unwrap();
    let child_id = ck.classes.id_of("Child").unwrap();
    assert_eq!(ck.classes.field(base_id, "dyn_f").unwrap().ty, Type::Any);
    assert_eq!(ck.classes.field(base_id, "inf_f").unwrap().ty, Type::Int);
    assert_eq!(ck.classes.field(base_id, "pos").unwrap().ty, Type::Vec2);
    assert_eq!(ck.classes.field(base_id, "tr").unwrap().ty, Type::Struct("Transform".into()));
    assert_eq!(ck.classes.field(base_id, "peer").unwrap().ty, Type::Class(child_id));

    assert!(check_errs("class A:\n    var x := 1\n    func f():\n        self.x = \"bad\"\n").iter().any(|m| m.contains("expected `int`")));
    assert!(
        check_errs("class A:\n    pass\nclass B(A):\n    pass\nvar b: B = A()\n").iter().any(|m| m.contains("expected `B`, found `A`"))
    );
    assert!(check_errs("class A:\n    func f():\n        self = A()\n").iter().any(|m| m.contains("cannot assign to the constant `self`")));

    // Implicit `self` must not overwrite AST node 0's type/symbol.
    let ck = check_ok("var first := 42\nclass A:\n    func m():\n        pass\n");
    assert_eq!(ck.globals[0].ty, Type::Int);
    assert_eq!(ck.ty(ck.globals[0].decl), &Type::Int);
}

#[test]
fn type_tests_and_compile_gates() {
    let src = "\
class Base:
    pass
class Sub(Base):
    pass
var x: Any = Sub()
var t0 := x is null
var t1 := x is not null
var t2 := x is int
var t3 := x is not Base
var t4 := x is Sub
var t5 := x is Vec2
var t6 := x is Transform
var t7 := x is List
var t8 := x is Dict
";
    let ck = check_ok(src);
    let base_id = ck.classes.id_of("Base").unwrap();
    let sub_id = ck.classes.id_of("Sub").unwrap();
    let mut is_null_count = 0usize;
    for s in &ck.program.stmts {
        if let StmtKind::Var { init: Some(e), .. } = &s.kind
            && let ExprKind::Binary(BinOp::Is | BinOp::IsNot, _, r) = &e.kind
            && matches!(r.kind, ExprKind::Null)
        {
            is_null_count += 1;
        }
    }
    assert_eq!(is_null_count, 2);
    let mut targets: Vec<&TypeTestTarget> = ck.type_tests.values().collect();
    assert_eq!(targets.len(), 7);
    assert!(targets.iter().any(|t| **t == TypeTestTarget::Int));
    assert!(targets.iter().any(|t| **t == TypeTestTarget::Class(base_id)));
    assert!(targets.iter().any(|t| **t == TypeTestTarget::Class(sub_id)));
    assert!(targets.iter().any(|t| **t == TypeTestTarget::Vec2));
    assert!(targets.iter().any(|t| **t == TypeTestTarget::Struct("Transform".into())));
    assert!(targets.iter().any(|t| **t == TypeTestTarget::List));
    assert!(targets.iter().any(|t| **t == TypeTestTarget::Dict));
    targets.clear();

    assert!(check_errs("var x: Any = []\nvar b := x is List[int]\n").iter().any(|m| m.contains("erased at runtime")));
    assert!(check_errs("var x: Any = {}\nvar b := x is Dict[str, int]\n").iter().any(|m| m.contains("erased at runtime")));
    assert!(check_errs("var x: Any = 1\nvar b := x is Unknown\n").iter().any(|m| m.contains("unknown type `Unknown`")));
    assert!(check_errs("var n = 1\nvar x: Any = 1\nvar b := x is n\n").iter().any(|m| m.contains("`n` is not a type")));
    assert!(check_errs("var x: Any = 1\nvar b := x is (1 + 2)\n").iter().any(|m| m.contains("null` or a type name")));
    assert!(check_errs("var a = [1]\nvar b := a is a[0]\n").iter().any(|m| m.contains("null` or a type name")));
    assert!(check_errs("@script\nclass S:\n    pass\nvar x: Any = 1\nvar b := x is S\n").iter().any(|m| m.contains("`@script` class `S`")));

    // Valid plain class passes analysis, then compile/REPL emit ONE clear diagnostic.
    let valid_cls = "class A:\n    var x: int = 1\nclass B(A):\n    var y: int = 2\n";
    let err = compile(valid_cls, "t.buke", &api()).err().unwrap().to_string();
    assert!(err.contains("plain classes are not compiled yet"), "{err}");
    assert_eq!(err.matches("plain classes are not compiled yet").count(), 1, "{err}");

    struct DummyHost;
    impl ReplHost for DummyHost {
        fn session_dict(&mut self) -> u64 {
            0
        }
        fn intern_str(&mut self, _s: &str) -> u64 {
            0
        }
    }
    let mut repl = ReplCompiler::new(&api());
    let rerr = repl.compile_input(valid_cls, &mut DummyHost).err().unwrap().to_string();
    assert!(rerr.contains("plain classes are not compiled yet"), "{rerr}");

    // Frontend errors are reported before the compile gate.
    let cycle_err = compile("class A(B):\n    pass\nclass B(A):\n    pass\n", "t.buke", &api()).err().unwrap().to_string();
    assert!(cycle_err.contains("inheritance cycle"), "{cycle_err}");
    assert!(!cycle_err.contains("plain classes are not compiled yet"), "{cycle_err}");

    // Type test without classes still does not half-compile.
    let tt_err = compile("var x: Any = 1\nvar b := x is int\n", "t.buke", &api()).err().unwrap().to_string();
    assert!(tt_err.contains("not compiled yet"), "{tt_err}");

    // Decorated classes keep working in mod mode and reject inheritance.
    let mod_opts = CompileOptions { mod_id: Some("mymod".into()) };
    compile_with(
        "@component\nclass C:\n    x: int\n@event\nclass E:\n    y: int\n@provide\nfunc p(a: i32) -> i32:\n    return a\n",
        "m.buke",
        &api(),
        &mod_opts,
    )
    .unwrap();
    let ce = compile_with("@component\nclass C(Base):\n    x: int\n", "m.buke", &api(), &mod_opts).err().unwrap().to_string();
    assert!(ce.contains("inheritance"), "{ce}");
}

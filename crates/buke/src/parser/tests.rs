use super::*;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

fn ok(src: &str) -> Program {
    let p = parse(src);
    assert!(p.diagnostics.is_empty(), "unexpected diagnostics for {src:?}: {:?}", p.diagnostics);
    p.program
}

fn msgs(src: &str) -> Vec<(u32, u32, String)> {
    parse(src).diagnostics.into_iter().map(|d| (d.span.line, d.span.col, d.message)).collect()
}

fn expr_of(src: &str) -> Expr {
    let p = ok(src);
    match p.stmts.into_iter().next().unwrap().kind {
        StmtKind::Expr(e) => e,
        other => panic!("not an expression statement: {other:?}"),
    }
}

/// An s-expression rendering for precedence tests.
fn sx(e: &Expr) -> String {
    match &e.kind {
        ExprKind::Int(v) => v.to_string(),
        ExprKind::Float(v) => v.to_string(),
        ExprKind::Str(s) => format!("{s:?}"),
        ExprKind::FStr(parts) => format!(
            "(fstr {})",
            parts
                .iter()
                .map(|p| match p {
                    FStrPart::Lit(s) => format!("{s:?}"),
                    FStrPart::Expr { expr, conv, spec, .. } => {
                        let c = if *conv == FStrConv::Repr { "!r" } else { "" };
                        let sp = spec.as_deref().map_or_else(String::new, |s| format!(":{s}"));
                        format!("{{{}{c}{sp}}}", sx(expr))
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        ),
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Null => "null".into(),
        ExprKind::Name(n) => n.clone(),
        ExprKind::List(v) => format!("[{}]", v.iter().map(sx).collect::<Vec<_>>().join(" ")),
        ExprKind::Dict(v) => format!("{{{}}}", v.iter().map(|(k, v)| format!("{}:{}", sx(k), sx(v))).collect::<Vec<_>>().join(" ")),
        ExprKind::Unary(op, x) => format!("({op:?} {})", sx(x)),
        ExprKind::Binary(op, l, r) => format!("({} {} {})", op.symbol(), sx(l), sx(r)),
        ExprKind::Call { callee, args } => {
            format!("(call {} {})", sx(callee), args.iter().map(|a| sx(&a.value)).collect::<Vec<_>>().join(" "))
        }
        ExprKind::Index(a, b) => format!("(idx {} {})", sx(a), sx(b)),
        ExprKind::Attr(a, n) => format!("(. {} {})", sx(a), n.name),
        ExprKind::Super => "super".into(),
        ExprKind::Fn(f) => {
            let ps = f.params.iter().map(|p| p.name.name.as_str()).collect::<Vec<_>>().join(" ");
            format!("(fn ({ps}) {})", f.body.stmts.len())
        }
        ExprKind::TypeTest { value, target, negated } => {
            format!("({} {} {:?})", if *negated { "is_not" } else { "is" }, sx(value), target.kind)
        }
        ExprKind::Error => "<error>".into(),
    }
}

fn s(src: &str) -> String {
    sx(&expr_of(src))
}

#[test]
fn precedence_arithmetic() {
    assert_eq!(s("1 + 2 * 3"), "(+ 1 (* 2 3))");
    assert_eq!(s("1 * 2 + 3"), "(+ (* 1 2) 3)");
    assert_eq!(s("1 - 2 - 3"), "(- (- 1 2) 3)");
    assert_eq!(s("(1 + 2) * 3"), "(* (+ 1 2) 3)");
    assert_eq!(s("a // b % c"), "(% (// a b) c)");
}

#[test]
fn power_is_right_associative_and_binds_tighter_than_unary() {
    assert_eq!(s("2 ** 3 ** 2"), "(** 2 (** 3 2))");
    assert_eq!(s("-2 ** 2"), "(Neg (** 2 2))");
    assert_eq!(s("2 ** -1"), "(** 2 (Neg 1))");
    assert_eq!(s("a[0] ** 2"), "(** (idx a 0) 2)");
}

#[test]
fn precedence_logic_and_comparison() {
    assert_eq!(s("a or b and c"), "(or a (and b c))");
    assert_eq!(s("not a and b"), "(and (Not a) b)");
    assert_eq!(s("not a == b"), "(Not (== a b))");
    assert_eq!(s("a + 1 < b * 2"), "(< (+ a 1) (* b 2))");
    assert_eq!(s("x in y"), "(in x y)");
    assert_eq!(s("x not in y"), "(not in x y)");
    assert_eq!(s("x is null"), "(is x null)");
    assert_eq!(s("x is not null"), "(is not x null)");
}

#[test]
fn precedence_bitwise_avoids_c_trap() {
    assert_eq!(s("a & b == c"), "(== (& a b) c)");
    assert_eq!(s("a | b != 0"), "(!= (| a b) 0)");
    assert_eq!(s("a ^ b == 0"), "(== (^ a b) 0)");
    assert_eq!(s("a | b ^ c & d"), "(| a (^ b (& c d)))");
    assert_eq!(s("a & b << 2 + 1"), "(& a (<< b (+ 2 1)))");
    assert_eq!(s("a >> 1 << 2"), "(<< (>> a 1) 2)");
    assert_eq!(s("~x & 0xff"), "(& (BitNot x) 255)");
    assert_eq!(s("~2 ** 2"), "(BitNot (** 2 2))");
    assert_eq!(s("-~x"), "(Neg (BitNot x))");
    assert_eq!(s("a & b and c | d"), "(and (& a b) (| c d))");
    assert_eq!(s("x is Flag & 1"), "(is x (& Flag 1))");
    for (src, op) in [
        ("x &= 3", AssignOp::BitAnd),
        ("x |= 3", AssignOp::BitOr),
        ("x ^= 3", AssignOp::BitXor),
        ("x <<= 3", AssignOp::Shl),
        ("x >>= 3", AssignOp::Shr),
    ] {
        let p = parse(src);
        assert!(p.diagnostics.is_empty(), "{src}: {:?}", p.diagnostics);
        assert!(matches!(p.program.stmts[0].kind, StmtKind::Assign { op: got, .. } if got == op), "{src}: {:?}", p.program.stmts[0]);
    }
}

#[test]
fn postfix_chains() {
    assert_eq!(s("a.b.c(1, 2)[3]"), "(idx (call (. (. a b) c) 1 2) 3)");
    assert_eq!(s("f()()"), "(call (call f ) )");
    assert_eq!(s("v.length()"), "(call (. v length) )");
}

#[test]
fn literals() {
    assert_eq!(s("[1, 2.5, \"a\", true, null]"), "[1 2.5 \"a\" true null]");
    assert_eq!(s("{\"a\": 1, 2: [3],}"), "{\"a\":1 2:[3]}");
    assert_eq!(s("[]"), "[]");
    assert_eq!(s("{}"), "{}");
    assert_eq!(s("Vec2(1.0, 2.0)"), "(call Vec2 1 2)");
}

#[test]
fn keyword_arguments() {
    let e = expr_of("f(1, b=2, c=x+1)");
    let ExprKind::Call { args, .. } = e.kind else { panic!() };
    assert_eq!(args.len(), 3);
    assert!(args[0].name.is_none());
    assert_eq!(args[1].name.as_ref().unwrap().name, "b");
    assert_eq!(args[2].name.as_ref().unwrap().name, "c");
}

#[test]
fn multiline_expressions_in_brackets() {
    assert_eq!(s("f(\n  1,\n  2,\n)"), "(call f 1 2)");
    assert_eq!(s("[\n1,\n2\n]"), "[1 2]");
}

#[test]
fn var_forms() {
    let p = ok("var a\nvar b = 1\nvar c: int\nvar d: float = 2.0\nvar e := 1 + 2\n");
    let kinds: Vec<_> = p
        .stmts
        .iter()
        .map(|s| match &s.kind {
            StmtKind::Var { ty, init, infer, .. } => (ty.is_some(), init.is_some(), *infer),
            _ => panic!(),
        })
        .collect();
    assert_eq!(kinds, vec![(false, false, false), (false, true, false), (true, false, false), (true, true, false), (false, true, true)]);
}

#[test]
fn const_forms() {
    let p = ok("const A = 1\nconst B: float = 2.0\nconst C := 3\n");
    assert!(matches!(&p.stmts[0].kind, StmtKind::Const { ty: None, infer: false, .. }));
    assert!(matches!(&p.stmts[1].kind, StmtKind::Const { ty: Some(_), infer: false, .. }));
    assert!(matches!(&p.stmts[2].kind, StmtKind::Const { infer: true, .. }));
    assert!(!msgs("const A\n").is_empty());
}

#[test]
fn types() {
    let p = ok(
        "var a: List[int]\nvar b: Dict[str, List[float]]\nvar c: Entity\nvar d: Vec2\nvar e: Any\nvar f: List\nvar g: Dict\nvar h: bool\nvar i: str\n",
    );
    assert_eq!(p.stmts.len(), 9);
    let StmtKind::Var { ty: Some(t), .. } = &p.stmts[1].kind else { panic!() };
    let TypeKind::Dict(Some(kv)) = &t.kind else { panic!() };
    assert_eq!(kv.0.kind, TypeKind::Str);
    assert!(matches!(&kv.1.kind, TypeKind::List(Some(_))));
    assert!(msgs("var a: Foo\n").is_empty());
}

#[test]
fn assignments() {
    let p = ok("a = 1\na += 1\na -= 1\na *= 2\na /= 2\na //= 2\na %= 2\nl[0] = 1\nl[i + 1] += 2\n");
    let ops: Vec<_> = p
        .stmts
        .iter()
        .map(|s| match &s.kind {
            StmtKind::Assign { op, .. } => *op,
            _ => panic!(),
        })
        .collect();
    assert_eq!(
        ops,
        vec![
            AssignOp::Set,
            AssignOp::Add,
            AssignOp::Sub,
            AssignOp::Mul,
            AssignOp::Div,
            AssignOp::FloorDiv,
            AssignOp::Mod,
            AssignOp::Set,
            AssignOp::Add
        ]
    );
}

#[test]
fn bad_assignment_targets() {
    assert_eq!(msgs("1 = 2\n")[0].2, "invalid assignment target");
    assert_eq!(msgs("f() = 2\n")[0].2, "invalid assignment target");
}

#[test]
fn simple_keywords() {
    let p = ok("pass\nbreak\ncontinue\nreturn\nreturn 1\n");
    assert!(matches!(p.stmts[0].kind, StmtKind::Pass));
    assert!(matches!(p.stmts[1].kind, StmtKind::Break));
    assert!(matches!(p.stmts[2].kind, StmtKind::Continue));
    assert!(matches!(p.stmts[3].kind, StmtKind::Return(None)));
    assert!(matches!(p.stmts[4].kind, StmtKind::Return(Some(_))));
}

#[test]
fn imports() {
    let p = ok("import engine.world\nimport engine.log as l\nfrom engine import log, world as w\nfrom engine.log import info\n");
    let StmtKind::Import { path, alias } = &p.stmts[0].kind else { panic!() };
    assert_eq!(path.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["engine", "world"]);
    assert!(alias.is_none());
    let StmtKind::Import { alias, .. } = &p.stmts[1].kind else { panic!() };
    assert_eq!(alias.as_ref().unwrap().name, "l");
    let StmtKind::FromImport { items, .. } = &p.stmts[2].kind else { panic!() };
    assert_eq!(items.len(), 2);
    assert_eq!(items[1].alias.as_ref().unwrap().name, "w");
}

#[test]
fn func_forms() {
    let p = ok("func a():\n    pass\nfunc b(x, y: int, z: float = 1.5) -> float:\n    return z\nfunc c(): return 1\n");
    let StmtKind::Func(b) = &p.stmts[1].kind else { panic!() };
    assert_eq!(b.params.len(), 3);
    assert!(b.params[0].ty.is_none());
    assert!(b.params[2].default.is_some());
    assert!(b.ret.is_some());
    let StmtKind::Func(c) = &p.stmts[2].kind else { panic!() };
    assert_eq!(c.body.stmts.len(), 1);
}

#[test]
fn if_elif_else() {
    let p = ok("if a:\n    x\nelif b:\n    y\nelif c:\n    z\nelse:\n    w\n");
    let StmtKind::If { arms, else_body } = &p.stmts[0].kind else { panic!() };
    assert_eq!(arms.len(), 3);
    assert!(else_body.is_some());
    let p = ok("if a: x\nelse: y\n");
    let StmtKind::If { arms, else_body } = &p.stmts[0].kind else { panic!() };
    assert_eq!((arms.len(), else_body.is_some()), (1, true));
}

#[test]
fn loops() {
    let p = ok("while a:\n    pass\nfor i in 0..10:\n    pass\nfor x in xs:\n    pass\nfor j in a+1..b*2: pass\n");
    assert!(matches!(p.stmts[0].kind, StmtKind::While { .. }));
    assert!(matches!(p.stmts[1].kind, StmtKind::ForRange { .. }));
    assert!(matches!(p.stmts[2].kind, StmtKind::ForIn { .. }));
    let StmtKind::ForRange { start, end, .. } = &p.stmts[3].kind else { panic!() };
    assert_eq!(sx(start), "(+ a 1)");
    assert_eq!(sx(end), "(* b 2)");
}

#[test]
fn match_statement() {
    let p = ok("match x:\n    0:\n        a\n    1, 2:\n        b\n    -3, \"s\", null, true, 2.5:\n        c\n    _:\n        d\n");
    let StmtKind::Match { arms, .. } = &p.stmts[0].kind else { panic!() };
    assert_eq!(arms.len(), 4);
    assert_eq!(arms[1].patterns.len(), 2);
    assert_eq!(arms[2].patterns[0].kind, PatKind::Int(-3));
    assert_eq!(arms[3].patterns[0].kind, PatKind::Wildcard);
    assert!(!msgs("match x:\n    foo:\n        a\n").is_empty());
}

#[test]
fn nested_blocks() {
    let p = ok("func f():\n    while a:\n        if b:\n            c\n        d\n    e\n");
    let StmtKind::Func(f) = &p.stmts[0].kind else { panic!() };
    assert_eq!(f.body.stmts.len(), 2);
}

#[test]
fn ids_are_dense_and_unique() {
    let p = ok("func f(a, b = 1):\n    var c := a + b\n    return c[0].x\n");
    assert!(p.node_count >= 8);
    // Collect every id through a walk of the interesting nodes.
    let mut ids = Vec::new();
    fn walk(e: &Expr, ids: &mut Vec<u32>) {
        ids.push(e.id.0);
        match &e.kind {
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => {
                walk(a, ids);
                walk(b, ids);
            }
            ExprKind::Attr(a, n) => {
                walk(a, ids);
                ids.push(n.id.0);
            }
            _ => {}
        }
    }
    let StmtKind::Func(f) = &p.stmts[0].kind else { panic!() };
    for pr in &f.params {
        ids.push(pr.name.id.0);
        if let Some(d) = &pr.default {
            walk(d, &mut ids);
        }
    }
    ids.push(f.name.id.0);
    for st in &f.body.stmts {
        match &st.kind {
            StmtKind::Var { name, init, .. } => {
                ids.push(name.id.0);
                walk(init.as_ref().unwrap(), &mut ids);
            }
            StmtKind::Return(Some(e)) => walk(e, &mut ids),
            _ => {}
        }
    }
    let n = ids.len();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), n);
    assert_eq!(*ids.last().unwrap() + 1, p.node_count);
}

#[test]
fn spans_cover_expressions() {
    let e = expr_of("foo(1, 2) + bar");
    assert_eq!((e.span.line, e.span.col, e.span.len), (1, 1, 15));
    let ExprKind::Binary(_, l, r) = &e.kind else { panic!() };
    assert_eq!((l.span.col, l.span.len), (1, 9));
    assert_eq!((r.span.col, r.span.len), (13, 3));
}

// ---- errors and recovery ----------------------------------------------------------

#[test]
fn expected_expression() {
    assert_eq!(msgs("var x = \n"), vec![(1, 9, "expected an expression, found end of line".to_string())]);
    assert_eq!(msgs("x = *\n")[0].2, "expected an expression, found `*`");
}

#[test]
fn three_independent_errors_give_three_diagnostics() {
    let src = "\
func a():
    var x =
    return 1

func b():
    var y = 1 +
    return 2

func c(a b):
    pass

func good(n: int) -> int:
    return n + 1

var z = 3
";
    let p = parse(src);
    let lines: Vec<u32> = p.diagnostics.iter().map(|d| d.span.line).collect();
    assert_eq!(p.diagnostics.len(), 3, "{:?}", p.diagnostics);
    assert_eq!(lines[0], 2);
    // The `good` function and the global after the broken ones still parse.
    let names: Vec<String> = p
        .program
        .stmts
        .iter()
        .filter_map(|s| match &s.kind {
            StmtKind::Func(f) => Some(f.name.name.clone()),
            _ => None,
        })
        .collect();
    assert!(names.iter().any(|i| i == "good"), "{names:?}");
    assert!(p.program.stmts.iter().any(|s| matches!(s.kind, StmtKind::Var { .. })));
}

#[test]
fn errors_inside_a_body_keep_the_function() {
    let p = parse("func f():\n    var a = 1\n    var b = \n    return a\n");
    assert_eq!(p.diagnostics.len(), 1);
    let StmtKind::Func(f) = &p.program.stmts[0].kind else { panic!() };
    // `var a` and `return a` survive; the broken `var b` is dropped.
    assert_eq!(f.body.stmts.len(), 2);
}

#[test]
fn header_error_skips_its_block() {
    let p = parse("if x +:\n    a\n    b\nvar ok = 1\n");
    assert_eq!(p.diagnostics.len(), 1);
    assert!(matches!(p.program.stmts.last().unwrap().kind, StmtKind::Var { .. }));
}

#[test]
fn missing_block_and_unexpected_indent() {
    assert_eq!(msgs("if x:\npass\n")[0].2, "expected an indented block");
    assert_eq!(msgs("a\n    b\n")[0].2, "unexpected indent");
}

#[test]
fn stray_else_and_elif() {
    assert_eq!(msgs("else:\n    a\n")[0].2, "`else` without a matching `if`");
    assert!(msgs("elif x:\n    a\n")[0].2.contains("`elif`"));
}

#[test]
fn unsupported_constructs() {
    assert!(msgs("@component\nfunc f():\n    pass\n").is_empty());
    let p = ok("class A(B):\n    var x\n");
    let StmtKind::Class(c) = &p.stmts[0].kind else { panic!() };
    assert_eq!(c.base.as_ref().map(|b| b.name.as_str()), Some("B"));
    assert!(msgs("class A(B, C):\n    var x\n")[0].2.contains("multiple inheritance"));
    assert_eq!(s("super.foo(1)"), "(call (. super foo) 1)");
    assert_eq!(s("x is Player"), "(is x Named(\"Player\"))");
    assert_eq!(s("x is not List"), "(is_not x List(None))");
    assert_eq!(s("x is not null"), "(is not x null)");
    assert!(msgs("if x:\n    class A:\n        pass\n")[0].2.contains("only allowed at the top level"));
    let p = ok("func f():\n    func g():\n        pass\n    return 1\n");
    let StmtKind::Func(f) = &p.stmts[0].kind else { panic!() };
    assert!(matches!(f.body.stmts[0].kind, StmtKind::Func(_)));
    let p2 = ok("if x:\n    func g():\n        pass\n");
    assert!(matches!(p2.stmts[0].kind, StmtKind::If { .. }));
    assert!(msgs("if x:\n    import engine\n")[0].2.contains("top level"));
}

#[test]
fn fn_expressions_and_incomplete_errors() {
    let p =
        ok("var a = fn(x: int) -> int: x + 1\nvar b = fn(x): return x\nvar c = fn(x):\n    var y := x + 1\n    return y\nvar d = c(1)\n");
    assert_eq!(p.stmts.len(), 4);
    assert!(msgs("var xs = map(fn(x): x * 2, [1, 2])\n").is_empty());
    assert!(msgs("var xs = [fn(): return, fn(x): x + 1]\n").is_empty());
    assert!(msgs("var r = (fn(x: int) -> int: x + 1)(5)\n").is_empty());
    assert!(msgs("var f = fn():\n    var g = fn(x):\n        return x\n    return g(1)\n").is_empty());
    assert!(msgs("func f():\n    @provide\n    func g():\n        pass\n")[0].2.contains("decorators are not supported"));
    assert!(msgs("var f = fn")[0].2.contains("expected `(` after `fn`"));
    assert!(msgs("var f = fn(x) -> int")[0].2.contains("expected `:` after `fn` signature"));
    assert!(msgs("var f = fn(x):")[0].2.contains("expected a body"));
    assert!(msgs("var f = fn(x):\nvar y = 1\n")[0].2.contains("expected an indented block for `fn` body"));
    assert!(msgs("var f = fn(x): if x: pass\n")[0].2.contains("require an indented block"));
    assert!(msgs("var xs = map(fn(x):, [1])")[0].2.contains("expected a body"));
    let deep = format!("var f = {}1", "fn(): ".repeat(110));
    assert!(msgs(&deep).iter().any(|d| d.2.contains("nested too deeply")));
}

#[test]
fn class_declarations() {
    let p = ok(
        "@script\n@component\nclass A:\n    \"doc\"\n    var x: int = 1\n    var y := 2.0\n    z: float\n    w: str = \"a\"\n    func ready(e: Entity):\n        self.x = 2\n\n    func update(e: Entity, dt: float):\n        pass\nvar after = 1\n",
    );
    assert_eq!(p.stmts.len(), 2);
    let StmtKind::Class(c) = &p.stmts[0].kind else { panic!() };
    assert_eq!(c.name.name, "A");
    assert_eq!(c.decorators.iter().map(|d| d.name.name.as_str()).collect::<Vec<_>>(), vec!["script", "component"]);
    assert_eq!(c.doc.as_deref(), Some("doc"));
    assert_eq!(c.fields.len(), 4);
    assert!(c.fields[0].has_var && c.fields[1].infer && !c.fields[2].has_var && c.fields[2].init.is_none());
    assert_eq!(c.methods.len(), 2);
    assert_eq!(c.methods[0].name.name, "ready");
    assert!(msgs("class A:\n    x = 1\n")[0].2.contains("`:`"));
    let p = ok("@provide\nfunc f():\n    pass\n");
    let StmtKind::Func(f) = &p.stmts[0].kind else { panic!() };
    assert_eq!(f.decorators[0].name.name, "provide");
}

#[test]
fn comparison_chaining_is_rejected() {
    let m = msgs("a < b < c\n");
    assert_eq!(m, vec![(1, 7, "comparisons cannot be chained; combine them with `and`".to_string())]);
    assert!(msgs("(a < b) < c\n").is_empty());
}

#[test]
fn lexer_errors_are_not_doubled() {
    // The unterminated string yields one diagnostic only.
    let m = msgs("var x = \"abc\nvar y = 2\n");
    assert_eq!(m.len(), 1, "{m:?}");
    assert_eq!(m[0].2, "unterminated string literal");
}

#[test]
fn deep_nesting_is_an_error_not_a_crash() {
    let src = format!("x = {}1{}\n", "(".repeat(5000), ")".repeat(5000));
    let m = msgs(&src);
    assert!(m.iter().any(|d| d.2.contains("nested too deeply")), "{m:?}");
    let src = format!("x = {}1\n", "-".repeat(5000));
    assert!(msgs(&src).iter().any(|d| d.2.contains("nested too deeply")));
    let mut src = String::new();
    for i in 0..300 {
        src.push_str(&" ".repeat(i));
        src.push_str("if a:\n");
    }
    src.push_str(&" ".repeat(300));
    src.push_str("pass\n");
    let m = msgs(&src);
    assert!(m.iter().any(|d| d.2.contains("nested too deeply")), "{:?}", &m[..m.len().min(3)]);
}

#[test]
fn never_panics_on_garbage() {
    for src in [
        "",
        ":",
        "var",
        "func",
        "func f(",
        "func f(a,",
        "for",
        "for x in",
        "match",
        "match x:",
        "match x:\n",
        "if",
        "x[",
        "x(",
        "{",
        "{1:",
        "[1,",
        "a.",
        "a..b",
        "import",
        "from x",
        "from x import",
        "return return",
        "var x: List[",
        "var x: Dict[int",
        "-",
        "not",
        "@",
        "0x",
        "\"",
    ] {
        let _ = parse(src);
        let _ = parse(&format!("{src}\n"));
        let _ = parse(&format!("func f():\n    {src}\n"));
    }
}

#[test]
fn await_statement_and_expression_rejection() {
    let ok = parse("func f():\n    await next_frame()\n    await time.sleep(0.25)\n    await time.next_frame()\n");
    assert!(ok.diagnostics.is_empty(), "{:?}", ok.diagnostics);
    for bad in ["var x = await next_frame()\n", "func f():\n    return await next_frame()\n", "func f():\n    await\n"] {
        let p = parse(bad);
        assert!(p.diagnostics.iter().any(|d| d.is_error()), "expected error for `{bad}`");
    }
}

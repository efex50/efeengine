use buke::ast::*;
use buke::check::*;
use buke::{BukeError, check_session, check_source};
use efevm::{ApiIndex, ApiType, HostFn, NamespaceInfo};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

fn api() -> ApiIndex {
    let ns = |n: &str| NamespaceInfo { name: n.into(), version: 1, owner: "engine".into(), doc: "d".into() };
    let f = |n: &str, name: &str| HostFn::new(n, name).doc("d");
    let mut a = ApiIndex {
        game: "t".into(),
        namespaces: vec![ns("engine.log"), ns("engine.world")],
        types: vec![],
        functions: vec![
            f("engine.log", "info").param("msg", ApiType::Str),
            f("engine.world", "spawn").param("x", ApiType::F32).param("y", ApiType::F32).result("e", ApiType::Entity),
            f("engine.world", "count").result("n", ApiType::I32),
            f("engine.world", "set_hp").param("e", ApiType::Entity).param("hp", ApiType::I32),
            f("engine.world", "flag").param("b", ApiType::Bool),
            f("engine.world", "raw").param("p", ApiType::Ptr),
        ],
        events: vec![],
    };
    a.sort();
    a
}

fn ok(src: &str) -> Checked {
    match check_source(src, &api()) {
        Ok(c) => c,
        Err(e) => panic!("unexpected error:\n{e}\nsource:\n{src}"),
    }
}

/// (line, col, len, message) of every diagnostic.
fn errs(src: &str) -> Vec<(u32, u32, u32, String)> {
    match check_source(src, &api()) {
        Ok(_) => vec![],
        Err(e) => e.diagnostics().iter().map(|d| (d.span.line, d.span.col, d.span.len, d.message.clone())).collect(),
    }
}

fn one(src: &str) -> (u32, u32, u32, String) {
    let e = errs(src);
    assert_eq!(e.len(), 1, "{e:?}\n{src}");
    e.into_iter().next().unwrap()
}

#[test]
fn type_mismatch_has_exact_span() {
    assert_eq!(one("var x: int = \"a\"\n"), (1, 14, 3, "mismatched types: expected `int`, found `str`".into()));
    assert_eq!(one("var x: float = true\n").3, "mismatched types: expected `float`, found `bool`");
    assert_eq!(one("func f():\n    var s: str = 1 + 2\n"), (2, 18, 5, "mismatched types: expected `str`, found `int`".into()));
}

#[test]
fn rendered_caret_output() {
    let src = "func f():\n    var s: str = 1 + 2\n";
    let e = check_source(src, &api()).unwrap_err();
    let want =
        "error: mismatched types: expected `str`, found `int`\n --> 2:18\n  |\n2 |     var s: str = 1 + 2\n  |                  ^^^^^\n";
    assert_eq!(e.to_string() + "\n", want);
    assert!(matches!(e, BukeError::Compile { .. }));
}

#[test]
fn rendered_wide_gutter() {
    let mut src = String::new();
    for _ in 0..9 {
        src.push('\n');
    }
    src.push_str("x = 1\n");
    let e = check_source(&src, &api()).unwrap_err();
    let want = "error: unknown name `x`\n  --> 10:1\n   |\n10 | x = 1\n   | ^\n";
    assert_eq!(e.to_string() + "\n", want);
}

#[test]
fn rendered_multiple_are_separated_by_blank_line() {
    let e = check_source("var a = x\nvar b = y\n", &api()).unwrap_err();
    let want = "error: unknown name `x`\n --> 1:9\n  |\n1 | var a = x\n  |         ^\n\nerror: unknown name `y`\n --> 2:9\n  |\n2 | var b = y\n  |         ^";
    assert_eq!(e.to_string(), want);
}

#[test]
fn any_to_static_and_back_is_allowed() {
    ok("var a = 1\nvar b: int = a\nvar c: Any = b\nvar d: float = 3\n");
}

#[test]
fn infer_with_colon_equals() {
    let c =
        ok("var a := 1\nvar b := 2.5\nvar c := true\nvar d := 1 < 2\nvar e := \"s\"\nvar f := [1, 2]\nvar g := 1 + 2.0\nvar h := 7 / 2\n");
    let tys: Vec<String> = c.globals.iter().map(|g| g.ty.to_string()).collect();
    assert_eq!(tys, ["int", "float", "bool", "bool", "str", "List[int]", "float", "float"]);
}

#[test]
fn infer_errors() {
    assert_eq!(one("var a := 1\na = \"s\"\n").3, "mismatched types: expected `int`, found `str`");
    assert_eq!(one("var a := engine.log.info(\"x\")\n").3, "this expression has no value");
}

#[test]
fn const_folding() {
    let c = ok(
        "const A = 2 + 3 * 4\nconst B: float = 1\nconst C = \"a\" + \"b\"\nconst D = -5 // 2\nconst E = 7 % -3\nconst F = 2 ** 10\nvar x = A\n",
    );
    let init = match &c.program.stmts[6].kind {
        StmtKind::Var { init: Some(e), .. } => e,
        _ => panic!(),
    };
    assert_eq!(c.const_value(init.id), Some(&ConstValue::Int(14)));
    assert_eq!(c.symbol(init.id), Some(&Symbol::Const(ConstValue::Int(14))));
    assert!(c.globals.iter().all(|g| g.name == "x"));
    let get = |i: usize| match &c.program.stmts[i].kind {
        StmtKind::Const { init, .. } => c.const_value(init.id).cloned(),
        _ => panic!(),
    };
    assert_eq!(get(1), Some(ConstValue::Int(1)));
    assert_eq!(get(2), Some(ConstValue::Str("ab".into())));
    assert_eq!(get(3), Some(ConstValue::Int(-3)));
    assert_eq!(get(4), Some(ConstValue::Int(-2)));
    assert_eq!(get(5), Some(ConstValue::Int(1024)));
}

#[test]
fn const_typed_float_is_converted() {
    let c = ok("const B: float = 1\nvar x = B\n");
    let StmtKind::Var { init: Some(e), .. } = &c.program.stmts[1].kind else { panic!() };
    assert_eq!(c.const_value(e.id), Some(&ConstValue::Float(1.0)));
}

#[test]
fn const_errors() {
    assert_eq!(one("const A = 1 / 0\n").3, "division by zero in constant expression");
    assert_eq!(one("const A = 9223372036854775807 + 1\n").3, "integer overflow in constant expression");
    assert_eq!(one("const A = 1\nA = 2\n").3, "cannot assign to the constant `A`");
}

#[test]
fn nonconstant_const_is_an_immutable_variable() {
    let c = ok("func f() -> int:\n    return 1\nconst A = f()\n");
    assert_eq!(c.globals.len(), 1);
    assert!(!c.globals[0].mutable);
    assert_eq!(one("func f() -> int:\n    return 1\nconst A = f()\nA = 2\n").3, "cannot assign to the constant `A`");
}

#[test]
fn unknown_names_and_duplicates() {
    assert_eq!(one("var a = b\n"), (1, 9, 1, "unknown name `b`".into()));
    assert_eq!(one("var a = 1\nvar a = 2\n"), (2, 5, 1, "`a` is already defined (line 1)".into()));
    assert_eq!(one("func f():\n    pass\nfunc f():\n    pass\n").3, "`f` is already defined (line 1)");
    assert_eq!(one("func f(a, a):\n    pass\n").3, "`a` is already defined in this scope (line 1)");
    assert_eq!(one("func f():\n    var a = 1\n    var a = 2\n").3, "`a` is already defined in this scope (line 2)");
    // shadowing in an inner block is fine
    ok("func f():\n    var a = 1\n    if true:\n        var a = 2\n");
}

#[test]
fn block_scoping() {
    assert_eq!(one("func f():\n    if true:\n        var a = 1\n    return a\n").3, "unknown name `a`");
    ok("func f():\n    for i in 0..3:\n        var j = i\n    for i in 0..3:\n        pass\n");
}

#[test]
fn use_before_declaration_at_top_level_only() {
    assert_eq!(one("var a = b\nvar b = 1\n").3, "`b` is used before its declaration");
    ok("func f() -> int:\n    return b\nvar b = 1\n");
}

#[test]
fn control_flow_placement() {
    assert_eq!(one("break\n").3, "`break` outside of a loop");
    assert_eq!(one("func f():\n    continue\n").3, "`continue` outside of a loop");
    assert_eq!(one("return 1\n").3, "`return` outside of a function");
    ok("while true:\n    break\n");
}

#[test]
fn user_function_calls() {
    let c = ok("func add(a: int, b: int = 5) -> int:\n    return a + b\nvar x = add(1)\nvar y = add(1, 2)\nvar z = add(b=3, a=1)\n");
    assert_eq!(c.funcs[0].params[1].default, Some(ConstValue::Int(5)));
    let call = |i: usize| match &c.program.stmts[i].kind {
        StmtKind::Var { init: Some(e), .. } => c.calls.get(&e.id).cloned().unwrap(),
        _ => panic!(),
    };
    assert_eq!(call(1), vec![ArgSource::Arg(0), ArgSource::Default(ConstValue::Int(5))]);
    assert_eq!(call(2), vec![ArgSource::Arg(0), ArgSource::Arg(1)]);
    assert_eq!(call(3), vec![ArgSource::Arg(1), ArgSource::Arg(0)]);
    let StmtKind::Var { init: Some(e), .. } = &c.program.stmts[1].kind else { panic!() };
    assert_eq!(c.ty(e.id), &Type::Int);
    let ExprKind::Call { callee, .. } = &e.kind else { panic!() };
    assert_eq!(c.symbol(callee.id), Some(&Symbol::Func(0)));
}

#[test]
fn call_arity_and_argument_errors() {
    let pre = "func add(a: int, b: int = 5) -> int:\n    return a + b\n";
    assert_eq!(one(&format!("{pre}var x = add()\n")), (3, 9, 5, "`add` takes 1 to 2 arguments but 0 were given".into()));
    assert_eq!(one(&format!("{pre}var x = add(1, 2, 3)\n")).3, "too many arguments: `add` takes 1 to 2 arguments");
    assert_eq!(one(&format!("{pre}var x = add(1, c=3)\n")).3, "`add` has no parameter `c`");
    assert_eq!(one(&format!("{pre}var x = add(1, a=3)\n")).3, "`a` was given twice");
    assert_eq!(one(&format!("{pre}var x = add(\"s\")\n")), (3, 13, 3, "mismatched types: expected `int`, found `str`".into()));
}

#[test]
fn return_type_checks() {
    assert_eq!(one("func f() -> int:\n    return \"a\"\n").3, "mismatched types: expected `int`, found `str`");
    assert_eq!(one("func f() -> int:\n    return\n").3, "this function must return a value of type `int`");
    assert_eq!(one("func f() -> int:\n    var a = 1\n").3, "function `f` may reach its end without returning a `int`");
    ok("func f(x: int) -> int:\n    if x > 0:\n        return 1\n    else:\n        return 2\n");
    ok("func f(x: int) -> int:\n    match x:\n        0:\n            return 1\n        _:\n            return 2\n");
    ok("func f() -> int:\n    while true:\n        pass\n");
    assert_eq!(one("func f() -> int:\n    while true:\n        break\n").0, 1);
}

#[test]
fn operators() {
    assert_eq!(one("var a = \"x\" + 1\n"), (1, 9, 7, "unsupported operand types for `+`: `str` and `int`".into()));
    ok(
        "var a = \"x\" + \"y\"\nvar b = \"x\" * 3\nvar c = [1] + [2]\nvar d = [1] * 2\nvar e = 2 ** 3\nvar f = 1 in [1]\nvar g = \"a\" in \"abc\"\n",
    );
    assert_eq!(one("var a = 1 < \"s\"\n").3, "`<` is not supported between `int` and `str`");
    assert_eq!(one("var a = 1 == \"s\"\n").3, "cannot compare `int` with `str` (they are never equal)");
    ok("var a = 1 == 1.0\nvar b = null == 1\n");
    assert_eq!(one("var a = 1 is 2\n").3, "the right side of `is` must be `null` or a type name");
    ok("var a = 1 is null\nvar b = 1 is not null\n");
    assert_eq!(one("var a = -\"s\"\n").3, "unary `-` is not supported for `str`");
}

#[test]
fn pow_typing() {
    let c = ok("var a := 2 ** 3\nvar b := 2 ** -1\nvar n := 2\nvar c := 2 ** n\n");
    let tys: Vec<String> = c.globals.iter().map(|g| g.ty.to_string()).collect();
    assert_eq!(tys, ["int", "float", "int", "Any"]);
}

#[test]
fn and_or_types() {
    let c = ok("var a := true and false\nvar b := 1 and 2\n");
    assert_eq!(c.globals[0].ty, Type::Bool);
    assert_eq!(c.globals[1].ty, Type::Any);
}

#[test]
fn compound_assignment() {
    ok("var a := 1\na += 2\na -= 1\na *= 3\na //= 2\na %= 5\nvar f := 1.5\nf += 1\nf /= 2.0\n");
    assert_eq!(one("var a := 1\na /= 2\n").3, "mismatched types: expected `int`, found `float`");
    assert_eq!(one("var a := 1\na += 1.5\n").3, "mismatched types: expected `int`, found `float`");
    assert_eq!(one("var s := \"a\"\ns -= \"b\"\n").3, "unsupported operand types for `-`: `str` and `str`");
}

#[test]
fn lists_dicts_and_indexing() {
    ok(
        "var l: List[int] = [1, 2]\nvar x: int = l[0]\nl[1] = 5\nvar d := {\"a\": 1}\nvar y: int = d[\"a\"]\nd[\"b\"] = 2\nvar s := \"abc\"\nvar c: str = s[0]\nvar fl: List[float] = [1, 2]\n",
    );
    assert_eq!(one("var l: List[int] = [1]\nl[\"a\"] = 1\n").3, "mismatched types: expected `int`, found `str`");
    assert_eq!(one("var l: List[int] = [1]\nl[0] = \"s\"\n").3, "mismatched types: expected `int`, found `str`");
    assert_eq!(one("var l: List[int] = [1.5]\n").3, "mismatched types: expected `int`, found `float`");
    assert_eq!(one("var s := \"abc\"\ns[0] = \"x\"\n").3, "strings are immutable; items cannot be assigned");
    assert_eq!(one("var a := 1\nvar b = a[0]\n").3, "a value of type `int` cannot be indexed");
    assert_eq!(one("var d := {[1]: 2}\n").3, "`List[int]` cannot be used as a dict key (unhashable)");
}

#[test]
fn methods() {
    let c = ok(
        "var l: List[int] = []\nl.push(1)\nvar a: int = l.pop()\nvar n: int = l.len()\nl.remove(0)\nvar r: int = l.pop(0)\nvar c: List[int] = l.copy()\nvar e: bool = l.is_empty()\nvar d: Dict[str, int] = {}\nvar h: bool = d.has(\"a\")\nvar g: int = d.get(\"a\", 0)\nvar k: bool = d.remove(\"a\")\nvar s := \"abc\"\nvar m: int = s.len()\nvar dyn = l\ndyn.push(3)\nvar dl: int = dyn.len()\n",
    );
    let StmtKind::Expr(e) = &c.program.stmts[1].kind else { panic!() };
    let ExprKind::Call { callee, .. } = &e.kind else { panic!() };
    assert_eq!(c.symbol(callee.id), Some(&Symbol::Method(Method::ListPush)));
    assert_eq!(one("var l: List[int] = []\nl.push(\"a\")\n").3, "mismatched types: expected `int`, found `str`");
    assert_eq!(one("var l: List[int] = []\nl.frob()\n").3, "type `List[int]` has no method `frob`");
    assert_eq!(one("var l: List[int] = []\nl.pop(1, 2)\n").3, "method `pop` takes 0 to 1 arguments but 2 were given");
    assert_eq!(one("var l: List[int] = []\nl.remove(\"a\")\n").3, "mismatched types: expected `int`, found `str`");
    assert_eq!(one("var l: List[int] = [1]\nfor k, v in l:\n    pass\n").3, "`for k, v in` needs a Dict, found `List[int]`");
    assert_eq!(one("gc_collect(1)\n").3, "`gc_collect` takes 0 arguments but 1 was given");
    assert!(one("var x = 1\nx.remove(1)\n").3.contains("ambiguous"));
}

#[test]
fn builtins() {
    let c = ok(
        "var a := len(\"abc\")\nvar b := str(1)\nvar c := int(\"3\")\nvar d := float(2)\nvar e := max(1, 2)\nvar f := max(1, 2.0)\nvar g := abs(-3)\nvar h := repr([1])\nvar i := type_of(1)\nvar j := min(1.5, 2.5)\nprint(1)\nprint(1, 2)\n",
    );
    let tys: Vec<String> = c.globals.iter().map(|g| g.ty.to_string()).collect();
    assert_eq!(tys, ["int", "str", "int", "float", "int", "float", "int", "str", "int", "float"]);
    assert_eq!(one("var a = len(1)\n").3, "a value of type `int` has no length");
    assert_eq!(one("var a = max(1)\n").3, "`max` takes 2 arguments but 1 was given");
    assert_eq!(one("var a = max(\"a\", 1)\n").3, "`max` expects two numbers, found `str` and `int`");
    assert_eq!(one("print()\n").3, "`print` needs at least one argument");
}

#[test]
fn vec2_rules() {
    ok("func f():\n    var v := Vec2(1.0, 2)\n    var w := v + v * 2.0\n    var x: float = w.x + v.length()\n    var u := -v\n");
    assert_eq!(one("func f(v: Vec2):\n    pass\n").3, "Vec2 is not supported as a parameter type in B1 (only in typed locals)");
    assert_eq!(
        errs("func f() -> Vec2:\n    return Vec2(1.0, 1.0)\n")[0].3,
        "Vec2 is not supported as a return type in B1 (only in typed locals)"
    );
    assert_eq!(one("var v = Vec2(1.0, 1.0)\n").3, "a Vec2 cannot be stored in a dynamic value in B1 (Vec2 only lives in typed locals)");
    assert_eq!(one("var v := Vec2(1.0, 1.0)\n").3, "Vec2 is not supported for module-level variables in B1 (only in typed locals)");
    assert_eq!(one("var l: List[Vec2] = []\n").3, "Vec2 is not supported as a List/Dict element type in B1 (only in typed locals)");
    assert_eq!(one("func f():\n    var v := Vec2(1.0, 1.0)\n    var z = v.z\n").3, "type `Vec2` has no attribute `z`");
    assert_eq!(
        one("func f():\n    var v := Vec2(1.0, 1.0)\n    var z := v * v\n").3,
        "unsupported operand types for `*`: `Vec2` and `Vec2`"
    );
}

#[test]
fn engine_calls_by_full_path_alias_and_from_import() {
    let c = ok(
        "import engine.world as w\nfrom engine import log\nfrom engine.world import count as cnt\nfunc f():\n    engine.log.info(\"a\")\n    log.info(\"b\")\n    var e: Entity = w.spawn(1.0, 2)\n    w.set_hp(e, cnt())\n    engine.world.flag(true)\n",
    );
    let f = c.func_decl(0).unwrap();
    let want = Symbol::EngineFn { namespace: "engine.log".into(), name: "info".into() };
    for st in f.body.stmts.iter().take(2) {
        let StmtKind::Expr(e) = &st.kind else { panic!() };
        let ExprKind::Call { callee, .. } = &e.kind else { panic!() };
        assert_eq!(c.symbol(callee.id), Some(&want));
    }
    let StmtKind::Var { init: Some(e), .. } = &f.body.stmts[2].kind else { panic!() };
    assert_eq!(c.ty(e.id), &Type::Entity);
}

#[test]
fn engine_call_errors() {
    assert_eq!(one("engine.log.info(1)\n"), (1, 17, 1, "mismatched types: expected `str`, found `int`".into()));
    assert_eq!(one("engine.log.info()\n").3, "`engine.log.info` takes 1 argument but 0 were given");
    assert_eq!(one("engine.log.nope(1)\n").3, "namespace `engine.log` has no function or namespace `nope`");
    assert_eq!(one("engine.world.set_hp(1, 2)\n").3, "mismatched types: expected `Entity`, found `int`");
    assert_eq!(one("engine.world.raw(1)\n").3, "parameter `p` of `engine.world.raw` has type `ptr`, which is not supported in B1");
    assert_eq!(one("engine.world(1)\n").3, "`engine.world` is a namespace, not a function");
    assert_eq!(one("import engine.nothing\n").3, "unknown namespace `engine.nothing`");
    assert_eq!(one("from engine.log import zzz\n").3, "`zzz` is neither a namespace nor a function of `engine.log`");
    assert_eq!(one("var x = engine.world.count\n").3, "a namespace or engine function cannot be used as a value; call it");
    // Any converts to the engine's static parameter type.
    ok("var a = 1.5\nengine.world.spawn(a, a)\n");
    assert_eq!(one("var a = engine.log.info(\"x\")\n").3, "this expression has no value");
}

#[test]
fn match_patterns() {
    ok("func f(x: int):\n    match x:\n        1, 2.5:\n            pass\n        _:\n            pass\n");
    assert_eq!(
        one("func f(x: int):\n    match x:\n        \"a\":\n            pass\n").3,
        "this pattern has type `str` and can never match a value of type `int`"
    );
    ok("func f(x):\n    match x:\n        \"a\":\n            pass\n        null:\n            pass\n");
}

#[test]
fn for_loops() {
    let c = ok(
        "func f(l: List[str], d: Dict[int, str]):\n    for i in 0..10:\n        var a: int = i\n    for s in l:\n        var b: str = s\n    for k in d:\n        var c: int = k\n    for ch in \"abc\":\n        var e: str = ch\n",
    );
    assert!(c.funcs[0].locals.iter().any(|l| l.name == "i" && l.ty == Type::Int));
    assert_eq!(one("for i in 0.5..2:\n    pass\n").3, "mismatched types: expected `int`, found `float`");
    assert_eq!(one("for i in 5:\n    pass\n").3, "`int` is not iterable (expected a List, Dict or str)");
}

#[test]
fn locals_and_param_slots() {
    let c = ok("func f(a, b: int):\n    var c := 1\n    if true:\n        var d := 2.0\n");
    let names: Vec<_> = c.funcs[0].locals.iter().map(|l| (l.name.as_str(), l.is_param)).collect();
    assert_eq!(names, [("a", true), ("b", true), ("c", false), ("d", false)]);
    assert_eq!(c.funcs[0].locals[3].ty, Type::Float);
}

#[test]
fn top_level_blocks_use_top_locals() {
    let c = ok("var g = 1\nfor i in 0..3:\n    var t := i\n    g += t\n");
    assert_eq!(c.globals.len(), 1);
    assert_eq!(c.top_locals.len(), 2);
    assert_eq!(c.top_locals[0].name, "i");
}

#[test]
fn defaults_must_be_constant() {
    ok("func f(a = 1 + 2, b: float = 1, c = \"s\", d = null):\n    pass\n");
    assert_eq!(
        errs("var z = 1\nfunc f(a = z):\n    pass\n")[1].3,
        "a default value must be a constant (a literal or arithmetic on literals)"
    );
    assert_eq!(one("func f(a: int = \"s\"):\n    pass\n").3, "mismatched types: expected `int`, found `str`");
    assert_eq!(one("func f(a = 1, b):\n    pass\n").3, "a parameter without a default cannot follow one with a default");
}

#[test]
fn special_entry_points() {
    ok("func init():\n    pass\nfunc frame(dt: float):\n    pass\n");
    ok("func frame(dt):\n    pass\n");
    assert_eq!(one("func init(a):\n    pass\n").3, "`init` must take no parameters");
    assert_eq!(one("func frame():\n    pass\n").3, "`frame` must take exactly one parameter, `dt: float`");
    assert_eq!(one("func frame(dt: int):\n    pass\n").3, "`frame` must take exactly one parameter, `dt: float`");
}

#[test]
fn functions_are_not_values_and_values_are_not_callable() {
    assert!(one("func f():\n    pass\nvar x = f\n").3.contains("functions cannot be used as values"));
    assert_eq!(one("var a = 1\nvar b = a(2)\n").3, "`a` is not a function (calling values is not supported yet)");
    assert_eq!(one("func f():\n    pass\nf = 1\n").3, "cannot assign to `f`");
}

#[test]
fn syntax_errors_stop_before_checking() {
    let e = errs("var a = \nvar b = unknown\n");
    assert_eq!(e.len(), 1);
    assert!(e[0].3.starts_with("expected an expression"));
}

#[test]
fn recursion_and_forward_calls() {
    ok("func a(n: int) -> int:\n    if n == 0:\n        return 0\n    return b(n - 1)\nfunc b(n: int) -> int:\n    return a(n)\n");
}

#[test]
fn many_independent_errors_are_all_reported() {
    let e = errs("var a = x\nvar b = y\nvar c: int = \"s\"\n");
    assert_eq!(e.len(), 3);
    assert_eq!(e.iter().map(|d| d.0).collect::<Vec<_>>(), [1, 2, 3]);
}

// ---- session mode -----------------------------------------------------------------------

fn sess(src: &str, env: &SessionEnv) -> Result<Checked, BukeError> {
    check_session(src, &api(), env)
}

#[test]
fn session_defines_and_resolves_names() {
    let mut env = SessionEnv::new();
    let c = sess("var x = 5\nfunc dbl(a, b = 1):\n    return a * 2\nx = dbl(x)\n", &env).unwrap();
    assert!(c.session);
    assert!(c.globals.is_empty());
    assert_eq!(c.session_defs.len(), 2);
    let StmtKind::Var { name, .. } = &c.program.stmts[0].kind else { panic!() };
    assert_eq!(c.symbol(name.id), Some(&Symbol::Session("x".into())));
    let StmtKind::Assign { target, value, .. } = &c.program.stmts[2].kind else { panic!() };
    assert_eq!(c.symbol(target.id), Some(&Symbol::Session("x".into())));
    let ExprKind::Call { callee, .. } = &value.kind else { panic!() };
    assert_eq!(c.symbol(callee.id), Some(&Symbol::Session("dbl".into())));
    env.apply(&c.session_defs);
    assert!(env.vars.contains("x"));
    assert_eq!(env.funcs["dbl"].min_args, 1);
    assert_eq!(env.funcs["dbl"].max_args, 2);
    let c2 = sess("print(x)\nprint(dbl(1))\n", &env).unwrap();
    let StmtKind::Expr(e) = &c2.program.stmts[0].kind else { panic!() };
    let ExprKind::Call { args, .. } = &e.kind else { panic!() };
    assert_eq!(c2.symbol(args[0].value.id), Some(&Symbol::Session("x".into())));
    assert_eq!(c2.ty(args[0].value.id), &Type::Any);
}

#[test]
fn session_arity_is_checked_against_earlier_inputs() {
    let mut env = SessionEnv::new();
    env.funcs.insert("f".into(), SessionFunc { min_args: 1, max_args: 2 });
    let e = sess("f()\n", &env).unwrap_err();
    assert_eq!(e.diagnostics()[0].message, "`f` takes 1 to 2 arguments but 0 were given");
    sess("f(1)\nf(1, 2)\n", &env).unwrap();
    assert!(sess("f(1, 2, 3)\n", &env).is_err());
}

#[test]
fn session_redefinition_is_allowed() {
    let mut env = SessionEnv::new();
    let c = sess("var x = 1\nvar x = 2\nfunc f():\n    pass\nfunc f(a):\n    pass\n", &env).unwrap();
    assert_eq!(c.funcs.len(), 2);
    env.apply(&c.session_defs);
    assert_eq!(env.funcs["f"].max_args, 1);
    let c = sess("func x():\n    pass\n", &env).unwrap();
    env.apply(&c.session_defs);
    assert!(!env.vars.contains("x"));
    assert!(env.funcs.contains_key("x"));
    let c = sess("var f = 1\n", &env).unwrap();
    env.apply(&c.session_defs);
    assert!(env.vars.contains("f") && !env.funcs.contains_key("f"));
}

#[test]
fn session_errors_and_locals() {
    let env = SessionEnv::new();
    assert_eq!(sess("zzz\n", &env).unwrap_err().diagnostics()[0].message, "unknown name `zzz`");
    assert_eq!(sess("return 1\n", &env).unwrap_err().diagnostics()[0].message, "`return` outside of a function");
    let c = sess("for i in 0..3:\n    var y = i\n    print(y)\n", &env).unwrap();
    assert_eq!(c.top_locals.len(), 2);
    assert!(sess("var n: int = 1\nvar m: str = n\n", &env).is_ok());
    sess("func a():\n    return b() + v\nfunc b():\n    return 1\nvar v = 2\n", &env).unwrap();
}

#[test]
fn session_engine_calls_still_work() {
    let env = SessionEnv::new();
    sess("engine.log.info(\"hi\")\nimport engine.world as w\nw.count()\n", &env).unwrap();
}

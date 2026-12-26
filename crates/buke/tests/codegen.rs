//! Code generation: compile Buke programs, check that the modules verify, the GC root map
//! invariants, and run them in the interpreter against the small test host in `common`.

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;
mod common;

use buke::abi::{self, RootMaps};
use common::{Heap, Obj};
use efevm::*;

fn compile_ok(src: &str) -> buke::CompiledBuke {
    let (_, ix) = common::api();
    match buke::compile(src, "t.buke", &ix) {
        Ok(c) => c,
        Err(e) => panic!("compile error:\n{e}\nsource:\n{src}"),
    }
}

/// Every call has a site, every site follows a call, registers are in range and sorted, and
/// every parameter register of the function is listed.
fn check_roots(c: &buke::CompiledBuke) {
    assert_eq!(c.metadata.roots, c.roots);
    let data = c.module.data();
    let nimp = data.imports.len();
    let roots: &RootMaps = &c.roots;
    for (fi, f) in data.functions.iter().enumerate() {
        let findex = (nimp + fi) as u32;
        let nparams = data.types[f.type_idx as usize].params.len() as u16;
        for (pc, inst) in f.code.iter().enumerate() {
            if matches!(inst.op, Op::Call | Op::CallIndirect) {
                let key = (findex, pc as u32 + 1);
                let regs = roots.sites.get(&key).unwrap_or_else(|| panic!("no root site for {key:?} ({:?})", inst.op));
                assert!(regs.windows(2).all(|w| w[0] < w[1]), "unsorted or duplicate {regs:?}");
                assert!(regs.iter().all(|r| *r < f.nregs), "register out of range in {key:?}: {regs:?} nregs {}", f.nregs);
                let params = &data.types[f.type_idx as usize].params;
                let is_frame = data.exports.iter().any(|e| e.name == "frame" && e.kind == ExportKind::Func(findex));
                for p in 0..nparams {
                    if is_frame || params[p as usize] != ValType::I64 {
                        assert!(!regs.contains(&p), "raw param register {p} must not be rooted at {key:?}");
                    } else {
                        assert!(regs.contains(&p), "param register {p} missing at {key:?}");
                    }
                }
            }
        }
    }
    for ((f, pc), regs) in &roots.sites {
        let fi = (*f as usize).checked_sub(nimp).unwrap_or_else(|| panic!("site in an import {f}"));
        let code = &data.functions[fi].code;
        assert!(*pc >= 1 && (*pc as usize) <= code.len(), "site pc out of range");
        assert!(matches!(code[*pc as usize - 1].op, Op::Call | Op::CallIndirect), "site {f},{pc} does not follow a call");
        let _ = regs;
    }
}

fn out(src: &str) -> String {
    let c = compile_ok(src);
    check_roots(&c);
    common::out(src)
}

fn lines(src: &str) -> Vec<String> {
    out(src).lines().map(str::to_string).collect()
}

// ---------------------------------------------------------------------------------------------
// numbers and control flow
// ---------------------------------------------------------------------------------------------

#[test]
fn fib_recursion() {
    assert_eq!(
        out("func fib(n: int) -> int:\n    if n < 2:\n        return n\n    return fib(n - 1) + fib(n - 2)\nprint(fib(15))\n"),
        "610\n"
    );
}

#[test]
fn loops_break_continue() {
    let src = "var total := 0\nfor i in 0..10:\n    if i % 2 == 0:\n        continue\n    if i > 7:\n        break\n    total += i\nprint(total)\n";
    assert_eq!(out(src), "16\n");
    let src = "var n := 5\nvar f := 1\nwhile n > 1:\n    f *= n\n    n -= 1\nprint(f)\n";
    assert_eq!(out(src), "120\n");
}

#[test]
fn nested_ifs_and_conditions() {
    let src = "func cls(a: int, b: int) -> int:\n    if a > 0 and b > 0:\n        return 1\n    elif a > 0 or b > 0:\n        return 2\n    elif not (a == 0 and b == 0):\n        return 3\n    else:\n        return 4\nprint(cls(1, 1))\nprint(cls(1, -1))\nprint(cls(-1, -1))\nprint(cls(0, 0))\n";
    assert_eq!(lines(src), ["1", "2", "3", "4"]);
}

#[test]
fn python_floor_division_and_modulo() {
    let src = "var a := -7\nvar b := 2\nvar c := 7\nvar d := -2\nvar m1 := -1\nprint(a // b)\nprint(a % b)\nprint(c // d)\nprint(c % d)\nprint(a // d)\nprint(a % d)\nprint(c // m1)\nprint(c % m1)\nprint(c / b)\n";
    assert_eq!(lines(src), ["-4", "1", "-4", "-1", "3", "-1", "-7", "0", "3.5"]);
}

#[test]
fn float_floor_division_and_modulo() {
    let src = "var a := -7.5\nvar b := 2.0\nprint(a // b)\nprint(a % b)\nvar i := 7\nprint(i // 2.0)\nprint(i % 2.5)\n";
    assert_eq!(lines(src), ["-4.0", "0.5", "3.0", "2.0"]);
}

#[test]
fn int_overflow_traps_with_the_host_message() {
    for body in [
        "var a := 9223372036854775807\nvar b := 1\nprint(a + b)\n",
        "var a := -9223372036854775807 - 1\nvar b := 1\nprint(a - b)\n",
        "var a := 4611686018427387904\nvar b := 2\nprint(a * b)\n",
        "var a := -9223372036854775807 - 1\nvar b := -1\nprint(a * b)\n",
        "var a := -9223372036854775807 - 1\nprint(-a)\n",
        "var a := -9223372036854775807 - 1\nvar b := -1\nprint(a // b)\n",
    ] {
        let m = common::trap_msg(body);
        assert!(m.contains("integer overflow"), "{m}\n{body}");
    }
    // near the limits but fine
    let src = "var a := 9223372036854775806\nvar b := 1\nprint(a + b)\nvar c := 4611686018427387903\nprint(c * 2)\nprint(-c)\nvar m := -9223372036854775807 - 1\nprint(m + b)\nprint(m * 1)\nprint(0 * m)\n";
    assert_eq!(
        lines(src),
        ["9223372036854775807", "9223372036854775806", "-4611686018427387903", "-9223372036854775807", "-9223372036854775808", "0"]
    );
}

#[test]
fn division_by_zero_traps() {
    for body in
        ["var z := 0\nprint(5 // z)\n", "var z := 0\nprint(5 % z)\n", "var z := 0\nprint(5 / z)\n", "var z := 0.0\nprint(5.0 // z)\n"]
    {
        let m = common::trap_msg(body);
        assert!(m.contains("division by zero"), "{m}\n{body}");
    }
    // a float division by zero is not an error: inf
    assert_eq!(out("var z := 0.0\nprint(1.0 / z)\n"), "inf\n");
}

#[test]
fn big_ints_box_and_unbox() {
    let src = "var big := 140737488355328\nprint(big)\nvar small := 140737488355327\nprint(small)\nvar l := [big, small]\nvar x: int = l[0]\nprint(x + 1)\nvar neg := -140737488355329\nprint(neg)\nprint(l[1] + 1)\n";
    assert_eq!(lines(src), ["140737488355328", "140737488355327", "140737488355329", "-140737488355329", "140737488355328"]);
}

fn first_list(h: &Heap) -> Vec<u64> {
    h.objs
        .iter()
        .find_map(|o| match o {
            Obj::List(v) if !v.is_empty() => Some(v.clone()),
            _ => None,
        })
        .expect("a list on the heap")
}

#[test]
fn nan_is_canonicalized_when_boxed() {
    let src = "var z := 0.0\nvar n := z / z\nvar l := []\nl.push(n)\nl.push(-n)\nl.push(n * 2.0)\nl.push(z - z / z)\nvar a = n\nl.push(a)\nprint(l)\n";
    let h = common::run(src).unwrap();
    let kinds: Vec<String> = h
        .objs
        .iter()
        .map(|o| match o {
            Obj::List(v) => format!("list{}", v.len()),
            Obj::Str(_) => "str".into(),
            Obj::Bytes(_) => "bytes".into(),
            Obj::Dict(_) => "dict".into(),
            Obj::Int64(_) => "i64".into(),
            Obj::Entity(_) => "ent".into(),
            Obj::Value { layout, .. } => format!("value{layout}"),
            Obj::Instance { class, .. } => format!("instance{class}"),
            Obj::BoundMethod { target, .. } => format!("bound{target}"),
        })
        .collect();
    let v = first_list(&h);
    assert_eq!(v.len(), 5, "{kinds:?} out={:?}", h.out);
    for (i, b) in v.iter().enumerate() {
        assert_eq!(*b, abi::CANON_NAN, "element {i}: {b:#x}");
    }
}

#[test]
fn mixed_int_float_and_comparisons() {
    let src = "var i := 3\nvar f := 3.0\nprint(i == f)\nprint(i < 3.5)\nprint(i != f)\nvar s1 := \"a\"\nvar s2 := \"b\"\nprint(s1 < s2)\nprint(s1 == s2)\nvar l := [1, 2, 3]\nprint(2 in l)\nprint(5 not in l)\nvar n = null\nprint(n is null)\nprint(i is not null)\nprint(i + f)\n";
    assert_eq!(lines(src), ["true", "true", "false", "true", "false", "true", "true", "true", "true", "6.0"]);
}

#[test]
fn and_or_values_and_truthiness() {
    let src = "var a = 0\nvar b = 5\nprint(a or b)\nprint(b and 7)\nprint(a and b)\nvar t := true\nvar f := false\nprint(t and f)\nprint(t or f)\nprint(not t)\nvar s := \"\"\nif s:\n    print(1)\nelse:\n    print(2)\nvar l := []\nif not l:\n    print(3)\n";
    assert_eq!(lines(src), ["5", "7", "0", "false", "true", "false", "2", "3"]);
}

#[test]
fn builtins() {
    let src = "print(int(3.9))\nprint(float(2))\nprint(abs(-5))\nprint(abs(-2.5))\nprint(max(3, 9))\nprint(min(2.5, 1))\nprint(type_of(1))\nprint(type_of(1.5))\nvar a = 3\nprint(type_of(a))\nprint(max(a, 7))\nprint(min(a, 7))\nvar q = 2.7\nprint(int(q))\nvar w = -5\nprint(abs(w))\nprint(str(5) + \"x\")\nprint(1, 2, \"a\")\nprint(repr(\"a\"))\n";
    assert_eq!(lines(src), ["3", "2.0", "5", "2.5", "9", "1.0", "2", "3", "2", "7", "3", "2", "5", "5x", "1 2 a", "\"a\""]);
}

#[test]
fn any_to_static_conversions_are_checked() {
    let m = common::trap_msg("func f(x: int) -> int:\n    return x\nvar s = \"a\"\nprint(f(s))\n");
    assert!(m.contains("expected an int"), "{m}");
    assert_eq!(out("var a = 3\nvar b: float = a\nprint(b)\n"), "3.0\n");
    // a str-typed parameter given a number
    let m = common::trap_msg("func g(s: str) -> int:\n    return s.len()\nvar a = 5\nprint(g(a))\n");
    assert!(m.contains("expected a str"), "{m}");
    let m = common::trap_msg("var a = 5\nvar b: bool = a\nprint(b)\n");
    assert!(!m.is_empty());
    assert_eq!(out("var a = true\nvar b: bool = a\nprint(b)\n"), "true\n");
}

#[test]
fn default_and_keyword_arguments() {
    let src = "func f(a: int, b: int = 10, c: float = 1.5) -> float:\n    return a + b + c\nprint(f(1))\nprint(f(1, c=0.5))\nprint(f(1, 2, 3.0))\n";
    assert_eq!(lines(src), ["12.5", "11.5", "6.0"]);
}

// ---------------------------------------------------------------------------------------------
// strings, lists, dicts, match, Vec2
// ---------------------------------------------------------------------------------------------

#[test]
fn strings() {
    let src = "var s := \"hello\"\nprint(s)\nprint(s + \" world\")\nprint(len(s))\nprint(s.len())\nvar t = s\nprint(t[1])\n";
    assert_eq!(lines(src), ["hello", "hello world", "5", "5", "e"]);
}

#[test]
fn lists_and_dicts() {
    let src = "var l := [1, 2, 3]\nl.push(4)\nl[0] = 10\nl[1] += 5\nprint(l)\nprint(len(l))\nvar s := 0\nfor x in l:\n    s += x\nprint(s)\nprint(l.pop())\nvar d := {\"a\": 1, \"b\": 2}\nd[\"c\"] = 3\nprint(d[\"b\"])\nprint(d.has(\"c\"))\nprint(len(d))\nprint(d.get(\"zz\", 99))\nfor k in d:\n    print(k)\nprint(d.remove(\"a\"))\nprint(d.len())\n";
    assert_eq!(lines(src), ["[10, 7, 3, 4]", "4", "24", "4", "2", "true", "3", "99", "a", "b", "c", "true", "2"]);
}

#[test]
fn typed_containers_and_float_elements() {
    let src = "var l: List[float] = [1, 2.5]\nprint(l)\nvar total := 0.0\nfor x in l:\n    total += x\nprint(total)\nvar names: List[str] = [\"a\", \"b\"]\nfor n in names:\n    print(n + \"!\")\nvar e: Dict[str, int] = {}\ne[\"k\"] = 4\nprint(e)\n";
    assert_eq!(lines(src), ["[1.0, 2.5]", "3.5", "a!", "b!", "{\"k\": 4}"]);
}

#[test]
fn match_statement() {
    let src = "func name(n: int) -> str:\n    match n:\n        1:\n            return \"one\"\n        2, 3:\n            return \"few\"\n        _:\n            return \"many\"\nprint(name(1))\nprint(name(3))\nprint(name(9))\nvar k = \"b\"\nmatch k:\n    \"a\":\n        print(1)\n    \"b\":\n        print(2)\nvar f := 2.0\nmatch f:\n    2:\n        print(\"two\")\n    _:\n        print(\"other\")\n";
    assert_eq!(lines(src), ["one", "few", "many", "2", "two"]);
}

#[test]
fn vec2_locals() {
    let body = "var v := Vec2(3.0, 4.0)\nprint(v.length())\nvar w := v + Vec2(1.0, 1.0)\nprint(w.x)\nprint(w.y)\nvar u := v * 2.0\nprint(u.x)\nprint(u.y)\nv = Vec2(v.y, v.x)\nprint(v.x)\nprint(v.y)\nprint(v == Vec2(4.0, 3.0))\nv += w\nprint(v.x)\nprint(v.y)\nvar n := -v\nprint(n.x)\n";
    let src = format!("func main():\n{}\nmain()\n", body.lines().map(|l| format!("    {l}")).collect::<Vec<_>>().join("\n"));
    assert_eq!(lines(&src), ["5.0", "4.0", "5.0", "6.0", "8.0", "4.0", "3.0", "true", "8.0", "8.0", "-8.0"]);
}

// ---------------------------------------------------------------------------------------------
// engine calls, globals, exports
// ---------------------------------------------------------------------------------------------

#[test]
fn engine_calls() {
    let src = "engine.test.log(\"hello\")\nprint(engine.test.add(40, 2))\nprint(engine.test.half(5.0))\nengine.test.log2(\"a\", \"b\")\nvar e := engine.test.make(7)\nprint(engine.test.index_of(e))\nprint(engine.test.flag(true))\nvar s := \"dyn\" + \"amic\"\nengine.test.log(s)\n";
    let h = common::run(src).unwrap();
    assert_eq!(h.out, "42\n2.5\n7\nfalse\n");
    assert_eq!(h.logs, ["hello", "a|b", "dynamic"]);
    check_roots(&compile_ok(src));
}

#[test]
fn engine_string_too_long_traps() {
    let src = "var s := \"abcdefgh\"\nfor i in 0..11:\n    s = s + s\nengine.test.log(s)\n";
    let e = common::trap_msg(src);
    assert!(e.contains("trap"), "{e}");
}

#[test]
fn globals_init_and_frame() {
    let src = "var counter := 0\nconst LIMIT = 3\nvar name: str = \"x\"\nvar items: List[int] = []\nfunc init():\n    counter = 10\n    items.push(1)\nfunc frame(dt: float):\n    counter += 1\n    if counter > LIMIT:\n        print(counter)\n        print(dt)\n        print(name)\n        print(len(items))\n";
    let (reg, ix) = common::api();
    let c = buke::compile(src, "t.buke", &ix).unwrap();
    check_roots(&c);
    assert!(c.module.export_func("init").is_some());
    assert!(c.module.export_func("frame").is_some());
    assert_eq!(c.module.data().globals.len(), 3);
    assert_eq!(c.roots.globals, vec![1, 2]);
    let mut inst = Instance::new(&c.module, &reg.imports(), Limits::default()).unwrap();
    let mut h = Heap::default();
    inst.call("init", &[], &mut h, 1_000_000).unwrap();
    inst.call("frame", &[0.5f32.to_bits() as u64], &mut h, 1_000_000).unwrap();
    assert_eq!(h.out, "11\n0.5\nx\n1\n");
}

#[test]
fn frame_export_only_when_defined() {
    let c = compile_ok("print(1)\n");
    assert!(c.module.export_func("init").is_some());
    assert!(c.module.export_func("frame").is_none());
}

#[test]
fn only_used_imports_and_api_section() {
    let (_, ix) = common::api();
    let c = compile_ok("print(1)\n");
    let d = c.module.data();
    assert!(d.imports.iter().all(|i| i.namespace == "buke"), "{:?}", d.imports);
    assert!(d.imports.iter().any(|i| i.name == "print"));
    assert!(d.imports.len() < 8, "{}", d.imports.len());
    let api = d.api.as_ref().unwrap();
    assert_eq!(api.hash, ix.hash());
    assert_eq!(api.namespaces, vec![("buke".to_string(), 1)]);

    let c = compile_ok("print(engine.test.add(1, 2))\n");
    let d = c.module.data();
    assert!(d.imports.iter().any(|i| i.namespace == "engine.test" && i.name == "add"));
    assert!(!d.imports.iter().any(|i| i.name == "log"));
    let api = d.api.as_ref().unwrap();
    assert!(api.namespaces.iter().any(|(n, v)| n == "engine.test" && *v == 1));
}

#[test]
fn string_literals_live_in_the_data_segment() {
    let c = compile_ok("print(\"hello\")\nprint(\"hello\")\nprint(\"x\")\n");
    let d = c.module.data();
    assert_eq!(d.data.len(), 1);
    assert_eq!(d.data[0].offset, 0x5500);
    assert_eq!(d.data[0].bytes, b"hellox");
    assert_eq!(d.memory.min_pages, 1);
}

#[test]
fn debug_info_is_present() {
    let c = compile_ok("func foo(a, b):\n    var c := a\n    return c\nprint(foo(1, 2))\n");
    let d = c.module.data();
    assert!(d.names.funcs.iter().any(|(_, n)| n == "foo"));
    assert!(d.names.regs.iter().any(|(_, _, n)| n == "c"));
    assert!(!d.lines.funcs.is_empty());
    assert_eq!(d.lines.files, vec!["t.buke".to_string()]);
}

#[test]
fn traps_map_to_source_lines() {
    let (reg, ix) = common::api();
    let src = "var z := 0\nvar a := 1\nprint(a)\nprint(a // z)\n";
    let c = buke::compile(src, "t.buke", &ix).unwrap();
    let mut inst = Instance::new(&c.module, &reg.imports(), Limits::default()).unwrap();
    let mut h = Heap::default();
    match inst.call("init", &[], &mut h, 1_000_000) {
        Err(CallError::Trap { location: Some((f, pc)), .. }) => {
            // the failing operation is in a deferred block: its line entry is line 4
            let d = c.module.data();
            let fl = d.lines.funcs.iter().find(|l| l.func == f).expect("lines of the trapping function");
            let e = fl.entries.iter().rev().find(|e| e.inst <= pc).expect("entry");
            assert_eq!(e.line, 4, "pc {pc}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn compile_errors_are_reported_not_panicked() {
    let (_, ix) = common::api();
    let e = match buke::compile("var x: int = \"a\"\n", "t.buke", &ix) {
        Err(e) => e,
        Ok(_) => panic!("expected an error"),
    };
    assert!(e.to_string().contains("mismatched types"));
}

#[test]
fn many_programs_verify() {
    let programs = [
        "func a(x):\n    return x\nfunc b(x):\n    return a(a(x))\nprint(b(1))\n",
        "var i := 0\nwhile true:\n    i += 1\n    if i > 3:\n        break\nprint(i)\n",
        "func f(l: List[int]) -> int:\n    var t := 0\n    for x in l:\n        t += x\n    return t\nprint(f([1, 2, 3]))\n",
        "var d := {\"a\": [1, 2], \"b\": [3]}\nfor k in d:\n    for v in d[k]:\n        print(v)\n",
        "func g(a: float, b: int) -> float:\n    return a * b - 1\nprint(g(2.0, 3))\n",
        "var x := 5\nvar y := x ** 2\nprint(y)\nvar z = 2\nprint(z ** 3)\nprint(2.0 ** 0.5 > 1.0)\n",
        "var e := engine.test.make(1)\nvar l: List[Entity] = [e]\nprint(l.len())\n",
    ];
    for p in programs {
        let c = compile_ok(p);
        check_roots(&c);
        let _ = common::out(p);
    }
}

#[test]
fn functions_returning_typed_values_and_recursion_depth() {
    let src = "func sum(n: int) -> int:\n    if n == 0:\n        return 0\n    return n + sum(n - 1)\nprint(sum(200))\nfunc half(x: float) -> float:\n    return x / 2\nprint(half(5))\n";
    assert_eq!(lines(src), ["20100", "2.5"]);
}

#[test]
fn root_map_contains_window_results() {
    // list_new's result lives in the call window right after the call
    let c = compile_ok("var l := [1]\nprint(l)\n");
    let d = c.module.data();
    let nimp = d.imports.len() as u32;
    let init = c.module.export_func("init").unwrap();
    let f = &d.functions[(init - nimp) as usize];
    let pos = f.code.iter().position(|i| i.op == Op::Call && d.imports[i.a as usize].name == "list_new").unwrap();
    let call = f.code[pos];
    let regs = &c.roots.sites[&(init, pos as u32 + 1)];
    assert!(regs.contains(&(call.b as u16)), "{regs:?} base {}", call.b);
    // print has no result: its window register is not listed unless it is in the pool
    let pos = f.code.iter().position(|i| i.op == Op::Call && d.imports[i.a as usize].name == "print").unwrap();
    let regs = &c.roots.sites[&(init, pos as u32 + 1)];
    assert!(!regs.contains(&(f.code[pos].b as u16)), "{regs:?}");
}

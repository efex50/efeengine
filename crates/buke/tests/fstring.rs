//! F-strings: lexing, parsing, checking, diagnostics (with exact line/col), limits,
//! balanced joining, `@script` classes, REPL, and execution on the toy host.

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;
mod common;

use buke::diag::Diagnostic;
use buke::{ReplCompiler, ReplHost};
use common::Heap;
use efevm::*;

fn compile_ok(src: &str) -> buke::CompiledBuke {
    let (_, ix) = common::api();
    match buke::compile(src, "f.buke", &ix) {
        Ok(c) => c,
        Err(e) => panic!("compile error:\n{e}\nsource:\n{src}"),
    }
}

fn diags(src: &str) -> Vec<(u32, u32, String)> {
    let (_, ix) = common::api();
    let (a, _) = buke::analyze_module(src, &ix, None);
    a.diagnostics.into_iter().filter(Diagnostic::is_error).map(|d| (d.span.line, d.span.col, d.message)).collect()
}

fn out(src: &str) -> String {
    common::out(src)
}

fn trap_msg(src: &str) -> String {
    let c = compile_ok(src);
    let (reg, _) = common::api();
    let mut inst = Instance::new(&c.module, &reg.imports(), Limits::default()).unwrap();
    let mut heap = Heap::default();
    match inst.call("init", &[], &mut heap, 5_000_000) {
        Err(t) => format!("{t}"),
        Ok(v) => panic!("expected trap, got {v:?}\nsource:\n{src}"),
    }
}

#[test]
fn quotes_escapes_braces_and_triple_quotes() {
    let src = r#"
print(f"")
print(f'hello')
print(f"a\nb\t\\\"\'\r\u{41}")
print(f"{{literal}} {{{1}}} }}")
print(f"""multi
line {2 + 3} and "inner" ''""")
print(f'''single triple {4 * 5}''')
print(f"""""")
print(f'''''')
"#;
    assert_eq!(out(src), "\nhello\na\nb\t\\\"'\rA\n{literal} {1} }\nmulti\nline 5 and \"inner\" ''\nsingle triple 20\n\n\n");
}

#[test]
fn expressions_repr_structs_and_vectors() {
    let src = r#"
from engine import Transform
var name: str = "world"
var d: Dict = {"k:v": 42}
func init():
    var v := Vec2(1.0, 2.0)
    var v3 := Vec3(1.0, 2.0, 3.0)
    var t := Transform()
    t.rotation = 0.5
    print(f"hi {name} and {name!r}")
    print(f"{d['k:v']} {'a:b':>5} {1 != 2} {1 != 2!r}")
    print(f"{v} | {v!r} | {v3}")
    print(f"{t}")
    print(f"dict={ {'a': 1} }")
    print(f"nested={f'inner {name}'}")
    print(f"deep={f'{f"{name}"}'}")
"#;
    let text = out(src);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "hi world and \"world\"");
    assert_eq!(lines[1], "42   a:b true true");
    assert_eq!(lines[2], "Vec2(1.0, 2.0) | Vec2(1.0, 2.0) | Vec3(1.0, 2.0, 3.0)");
    assert!(lines[3].starts_with("Transform(") && lines[3].contains("rotation=0.5"), "{}", lines[3]);
    assert_eq!(lines[4], "dict={\"a\": 1}");
    assert_eq!(lines[5], "nested=inner world");
    assert_eq!(lines[6], "deep=world");
}

#[test]
fn format_specs_and_runtime_any() {
    let src = r#"
var x: float = 3.5
var neg: float = -3.5
var n: int = 42
var m: int = -255
var a: Any = 3.14159
var b: Any = 255
var s: str = "hi"
print(f"{x:.2f}")
print(f"{x:08.3f}")
print(f"{neg:08.3f}")
print(f"{n:d} {n:05d} {n:x} {m:05x}")
print(f"{n:.2f}")
print(f"{s:>8}|{s:<8}|{s:^7}|{s:*^7}|{s:0>5}")
print(f"{a:.2f} {b:x}")
print(f"{n:8}|{s:8}")
print(f"{s!r:>6}")
var z: float = 0.0
var inf := 1.0 / z
var nan := z / z
print(f"|{inf:06.1f}|{nan:06.1f}|")
"#;
    assert_eq!(
        out(src),
        "3.50\n\
         0003.500\n\
         -003.500\n\
         42 00042 2a -00ff\n\
         42.00\n\
         '      hi|hi      |  hi   |**hi***|000hi'\n"
            .replace('\'', "")
            + "3.14 ff\n\
               '      42|hi      '\n"
                .replace('\'', "")
                .as_str()
            + "  \"hi\"\n\
               |   inf|   nan|\n"
    );
    let msg = trap_msg("var a: Any = \"nope\"\nprint(f\"{a:d}\")\n");
    assert!(msg.contains("expects an int"), "{msg}");
    let msg = trap_msg("var a: Any = true\nprint(f\"{a:d}\")\n");
    assert!(msg.contains("expects an int"), "{msg}");
}

#[test]
fn diagnostics_have_real_line_and_column() {
    // unterminated
    let e = diags("var x = f\"abc");
    assert_eq!(e.len(), 1, "{e:?}");
    assert_eq!((e[0].0, e[0].1), (1, 9));
    assert!(e[0].2.contains("unterminated"), "{e:?}");

    // trailing backslash in f-string emits a single unterminated diagnostic
    let e = diags("var x = f\"abc\\");
    assert_eq!(e.len(), 1, "{e:?}");
    assert!(e[0].2.contains("unterminated"), "{e:?}");

    // empty `{}` and whitespace-only `{   }`
    let e = diags("var x = f\"a {} b\"");
    assert_eq!(e.len(), 1, "{e:?}");
    assert_eq!((e[0].0, e[0].1), (1, 13));
    assert!(e[0].2.contains("empty expression"), "{e:?}");

    let e = diags("var x = f\"a {   } b\"");
    assert_eq!(e.len(), 1, "{e:?}");
    assert_eq!((e[0].0, e[0].1), (1, 13));

    // single `}`
    let e = diags("var x = f\"a } b\"");
    assert_eq!(e.len(), 1, "{e:?}");
    assert_eq!((e[0].0, e[0].1), (1, 13));
    assert!(e[0].2.contains("single `}`"), "{e:?}");

    // same-quote nesting
    let e = diags("var d: Dict = {\"a\": 1}\nvar x = f\"hi {d[\"a\"]}\"");
    assert!(e.iter().any(|(l, c, m)| *l == 2 && *c == 17 && m.contains("cannot reuse")), "{e:?}");

    // syntax and type errors inside `{}` (including multiline triple-quoted and multi-byte chars)
    let e = diags("var x = f\"çğ {1 + }\"");
    assert!(e.iter().any(|(l, c, _)| *l == 1 && *c == 19), "{e:?}");

    let e = diags("var x = f\"\"\"line1\n  {unknown_var}\n\"\"\"");
    assert_eq!(e, vec![(2, 4, "unknown name `unknown_var`".into())]);

    // bad conversion
    let e = diags("var x = f\"{1!s}\"");
    assert!(e.iter().any(|(l, c, m)| *l == 1 && *c == 13 && m.contains("only `!r`")), "{e:?}");

    // bad format specs and bounds > 1000
    let e = diags("var x = f\"{1:1001}\"");
    assert!(e.iter().any(|(l, c, m)| *l == 1 && *c == 14 && m.contains("1000")), "{e:?}");

    let e = diags("var x = f\"{1.5:.1001f}\"");
    assert!(e.iter().any(|(l, c, m)| *l == 1 && *c == 16 && m.contains("1000")), "{e:?}");

    let e = diags("var s: str = \"a\"\nvar x = f\"{s:d}\"");
    assert!(e.iter().any(|(l, c, m)| *l == 2 && *c == 14 && m.contains("expects an `int`")), "{e:?}");

    let e = diags("var f: float = 1.5\nvar x = f\"{f:x}\"");
    assert!(e.iter().any(|(l, c, m)| *l == 2 && *c == 14 && m.contains("expects an `int`")), "{e:?}");

    let e = diags("var s: str = \"a\"\nvar x = f\"{s:05}\"");
    assert!(e.iter().any(|(l, c, m)| *l == 2 && *c == 14 && m.contains("zero padding")), "{e:?}");

    let e = diags("var x = f\"{42!r:d}\"");
    assert!(e.iter().any(|(l, c, m)| *l == 1 && *c == 17 && m.contains("found `str`")), "{e:?}");

    let e = diags("var x = f\"{1:}\"");
    assert!(e.iter().any(|(l, c, m)| *l == 1 && *c == 13 && m.contains("empty format specifier")), "{e:?}");

    let e = diags("var x = f\"{1:.2d}\"");
    assert!(e.iter().any(|(_, _, m)| m.contains("precision is not allowed")), "{e:?}");

    let e = diags("var x = f\"{1:q}\"");
    assert!(e.iter().any(|(_, _, m)| m.contains("invalid format specifier")), "{e:?}");

    let e = diags("var x = f\"{print(1)}\"");
    assert!(e.iter().any(|(_, _, m)| m.contains("no value")), "{e:?}");
}

#[test]
fn const_limit_long_fstring_and_nesting_limit() {
    // 8 MiB folded-constant limit applies to literal f-string parts.
    let big = "a".repeat((8 << 20) + 1);
    let src = format!("var x = 1\nvar s = f\"{big}{{x}}\"\n");
    let e = diags(&src);
    assert!(e.iter().any(|(_, _, m)| m.contains("8 MiB")), "{e:?}");

    // Pure-literal f-string folds as a constant.
    assert_eq!(out("const G = f\"hi {{world}}\"\nprint(G)\n"), "hi {world}\n");

    // 250 interpolated parts must NOT trip the 200 AST height limit.
    let mut parts = String::new();
    for i in 0..250 {
        parts.push_str(&format!("{{a}}{}", if i % 5 == 0 { "," } else { "" }));
    }
    let long_src = format!("var a: int = 1\nprint(f\"{parts}\")\n");
    let expected = (0..250).map(|i| if i % 5 == 0 { "1," } else { "1" }).collect::<String>() + "\n";
    assert_eq!(out(&long_src), expected);

    // Nested f-strings work well inside the limit and stop cleanly past 96.
    let mut nested = String::from("1");
    for d in 0..30 {
        let q = if d % 2 == 0 { '"' } else { '\'' };
        nested = format!("f{q}{{{nested}}}{q}");
    }
    assert_eq!(out(&format!("print({nested})\n")), "1\n");

    let mut too_deep = String::from("1");
    for d in 0..100 {
        let q = if d % 2 == 0 { '"' } else { '\'' };
        too_deep = format!("f{q}{{{too_deep}}}{q}");
    }
    let e = diags(&format!("var s = {too_deep}\n"));
    assert!(e.iter().any(|(_, _, m)| m.contains("nested too deeply")), "{e:?}");
}

#[test]
fn script_class_and_repl() {
    let script_src = "\
@script
class Hud:
    var label: str = \"hp\"
    var score: int = 7
    func ready(e: Entity):
        print(f\"{self.label}={self.score:03d}\")
";
    let c = compile_ok(script_src);
    let (reg, _) = common::api();
    let mut inst = Instance::new(&c.module, &reg.imports(), Limits::default()).unwrap();
    let mut heap = Heap { meta: Some(c.metadata.clone()), ..Default::default() };
    inst.call("Hud", &[1, 0.0f32.to_bits() as u64, 0], &mut heap, 5_000_000).unwrap();
    assert_eq!(heap.out, "hp=007\n");

    struct TestRepl<'a>(&'a mut Heap, u64);
    impl ReplHost for TestRepl<'_> {
        fn session_dict(&mut self) -> u64 {
            self.1
        }
        fn intern_str(&mut self, s: &str) -> u64 {
            self.0.new_str(s)
        }
    }
    let (reg, ix) = common::api();
    let mut repl = ReplCompiler::new(&ix);
    let mut heap = Heap::default();
    let dict = heap.alloc(common::Obj::Dict(Vec::new()));
    let u1 = repl.compile_input("var n = 12\n", &mut TestRepl(&mut heap, dict)).unwrap();
    heap.meta = Some(u1.metadata.clone());
    let mut inst = Instance::new(&u1.module, &reg.imports(), Limits::default()).unwrap();
    inst.call(&u1.export, &[], &mut heap, 5_000_000).unwrap();

    let u2 = repl.compile_input("f\"n={n:04x}\"\n", &mut TestRepl(&mut heap, dict)).unwrap();
    let mut inst = Instance::new(&u2.module, &reg.imports(), Limits::default()).unwrap();
    let res = inst.call(&u2.export, &[], &mut heap, 5_000_000).unwrap();
    assert_eq!(heap.str_of(res[0]), Some("n=000c"));
}

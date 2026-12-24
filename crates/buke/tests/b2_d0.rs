//! B2 step D0: `buke.trap` messages, `int()`/`float()` on strings, `for k, v in dict`, the
//! `List`/`Dict` helpers and `gc_collect()` (compiler side, against the test host).

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;
mod common;

use buke::{ReplCompiler, ReplHost, ReplUnit};
use common::{Heap, Obj};
use efevm::*;

fn lines(src: &str) -> Vec<String> {
    common::out(src).lines().map(str::to_string).collect()
}

#[test]
fn int_and_float_of_strings() {
    assert_eq!(
        lines(
            "print(int(\"12\") + 1)\nprint(int(\" -7 \"))\nprint(int(3.9))\nprint(int(true))\nprint(float(\"2.5\"))\nprint(float(2))\nprint(float(\"2.5\") * 2.0)\n"
        ),
        ["13", "-7", "3", "1", "2.5", "2.0", "5.0"]
    );
    // through an Any
    assert_eq!(
        lines("var a = \"41\"\nprint(int(a) + 1)\nvar b = \"0.5\"\nprint(float(b) + 1.0)\nvar c = 2.5\nprint(int(c))\n"),
        ["42", "1.5", "2"]
    );
}

#[test]
fn bad_strings_trap_with_a_clear_message() {
    let m = common::trap_msg("print(int(\"abc\"))\n");
    assert!(m.contains("cannot convert \"abc\" to int"), "{m}");
    let m = common::trap_msg("print(float(\"x1\"))\n");
    assert!(m.contains("cannot convert \"x1\" to float"), "{m}");
    let m = common::trap_msg("func f(x):\n    return int(x)\nprint(f([1]))\n");
    assert!(m.contains("int()"), "{m}");
}

#[test]
fn for_over_dict_pairs_keeps_insertion_order() {
    assert_eq!(lines("var d := {\"b\": 2, \"a\": 1, \"c\": 3}\nfor k, v in d:\n    print(k + \"=\" + str(v))\n"), ["b=2", "a=1", "c=3"]);
    // typed value variable and mutation of the value variable's copy only
    assert_eq!(
        lines(
            "var d: Dict[str, int] = {\"x\": 10, \"y\": 20}\nvar total := 0\nfor k, v in d:\n    total += v\nprint(total)\nfor k, v in d:\n    v = v + 1\nprint(d[\"x\"])\n"
        ),
        ["30", "10"]
    );
    // dynamic receiver
    assert_eq!(lines("var d = {\"p\": 1}\nfor k, v in d:\n    print(k)\n    print(v)\n"), ["p", "1"]);
    // break/continue still work
    assert_eq!(
        lines("var d := {\"a\": 1, \"b\": 2, \"c\": 3}\nfor k, v in d:\n    if v == 2:\n        continue\n    print(k)\n"),
        ["a", "c"]
    );
}

#[test]
fn list_and_dict_helpers() {
    assert_eq!(
        lines("var d := {\"b\": 1, \"a\": 2}\nvar ks := d.keys()\nprint(ks)\nks.push(\"z\")\nprint(len(d))\n"),
        ["[\"b\", \"a\"]", "2"]
    );
    // `copy` is a distinct list
    assert_eq!(lines("var l := [1, 2, 3]\nvar c := l.copy()\nc.push(4)\nc[0] = 9\nprint(l)\nprint(c)\n"), ["[1, 2, 3]", "[9, 2, 3, 4]"]);
    // remove by value (first equal element), pop by index
    assert_eq!(
        lines("var l := [5, 6, 5, 7]\nl.remove(5)\nprint(l)\nprint(l.pop(1))\nprint(l)\nprint(l.pop())\nprint(l)\n"),
        ["[6, 5, 7]", "5", "[6, 7]", "7", "[6]"]
    );
    assert_eq!(lines("var l := [\"a\", \"b\"]\nl.remove(\"b\")\nprint(l)\n"), ["[\"a\"]"]);
    let m = common::trap_msg("var l := [1, 2]\nl.remove(9)\n");
    assert!(m.contains("not in list"), "{m}");
    assert_eq!(
        lines(
            "var l := [1]\nprint(l.is_empty())\nl.pop()\nprint(l.is_empty())\nvar d := {\"a\": 1}\nprint(d.is_empty())\nprint(\"\".is_empty())\nprint(\"x\".is_empty())\n"
        ),
        ["false", "true", "false", "true", "false"]
    );
}

#[test]
fn gc_collect_calls_the_host() {
    let h = common::run("gc_collect()\nprint(1)\ngc_collect()\n").unwrap();
    assert_eq!(h.calls, ["gc_collect", "gc_collect"]);
    assert_eq!(h.out, "1\n");
}

#[test]
fn generated_code_traps_have_messages() {
    // a typed bool parameter given an int
    let m = common::trap_msg("func f(b: bool) -> bool:\n    return b\nvar a = 1\nprint(f(a))\n");
    assert!(m.contains("expected a bool"), "{m}");
    // a string that does not fit the 8 KiB bridge
    let m = common::trap_msg("var s = \"xy\"\nfor i in 0..13:\n    s = s + s\nengine.test.log(s)\n");
    assert!(m.contains("too long"), "{m}");
}

struct Host<'a>(&'a mut Heap, u64);

impl ReplHost for Host<'_> {
    fn session_dict(&mut self) -> u64 {
        self.1
    }
    fn intern_str(&mut self, s: &str) -> u64 {
        self.0.new_str(s)
    }
}

fn exec(reg: &HostRegistry<Heap>, heap: &mut Heap, u: &ReplUnit) -> Result<String, String> {
    let mut inst = Instance::new(&u.module, &reg.imports(), Limits::default()).map_err(|e| format!("link: {e}"))?;
    let r = inst.call(&u.export, &[], heap, 10_000_000).map_err(|e| e.to_string())?;
    Ok(heap.fmt(r[0], true))
}

#[test]
fn session_trap_messages() {
    let (reg, ix) = common::api();
    let mut heap = Heap::default();
    let dict = heap.alloc(Obj::Dict(Vec::new()));
    let mut repl = ReplCompiler::new(&ix);
    let go = |heap: &mut Heap, repl: &mut ReplCompiler, src: &str| -> Result<String, String> {
        let u = repl.compile_input(src, &mut Host(heap, dict)).map_err(|e| e.to_string())?;
        exec(&reg, heap, &u)
    };
    go(&mut heap, &mut repl, "var x := 1\n").unwrap();
    go(&mut heap, &mut repl, "func f(a: int) -> int:\n    return a\n").unwrap();
    go(&mut heap, &mut repl, "func caller() -> int:\n    return f(3)\n").unwrap();
    assert_eq!(go(&mut heap, &mut repl, "caller()\n").unwrap(), "3");
    // not callable
    go(&mut heap, &mut repl, "var f = 5\n").unwrap();
    let m = go(&mut heap, &mut repl, "caller()\n").unwrap_err();
    assert!(m.contains("not a function"), "{m}");
    // wrong arity: f is a function again, but with two parameters
    go(&mut heap, &mut repl, "func f(a: int, b: int) -> int:\n    return a + b\n").unwrap();
    let m = go(&mut heap, &mut repl, "caller()\n").unwrap_err();
    assert!(m.contains("wrong number of arguments"), "{m}");
    // an undefined name: the session dict loses `x`
    heap.objs[match buke::abi::decode(dict) {
        buke::abi::Value::Obj { slot, .. } => slot as usize,
        _ => unreachable!(),
    }] = Obj::Dict(Vec::new());
    let m = go(&mut heap, &mut repl, "x\n").unwrap_err();
    assert!(m.contains("undefined name"), "{m}");
}

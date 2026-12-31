//! Bitwise operators: frontend diagnostics, constant folding, execution, REPL and `engine.math`
//! VM-instruction fast paths.

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;
mod common;

use buke::completeness::{InputStatus, check_input};
use buke::repl::ReplCompiler;
use efevm::{ApiType, HostFn, HostOk, HostRegistry};

fn check_err(src: &str) -> String {
    let (_, ix) = common::api();
    match buke::check_source(src, &ix) {
        Ok(_) => panic!("expected compile error for:\n{src}"),
        Err(e) => e.to_string(),
    }
}

fn math_api() -> (HostRegistry<common::Heap>, efevm::ApiIndex) {
    let (mut reg, _) = common::api();
    reg.define_namespace("engine.math", 1, "engine", "Scalar f32 math.").unwrap();
    let f1 = |r: &mut HostRegistry<common::Heap>, name: &str, f: fn(f32) -> f32| {
        r.register(HostFn::new("engine.math", name).doc(name).param("x", ApiType::F32).result("y", ApiType::F32), move |_, a, res| {
            res.set_f32(0, f(a.f32(0)?))?;
            Ok(HostOk::Continue)
        })
        .unwrap();
    };
    // Register distinct sentinel traps on the host for functions lowered inline to VM instructions
    // so the test proves no host call is issued.
    let panic_f0 = |r: &mut HostRegistry<common::Heap>, name: &str| {
        r.register(HostFn::new("engine.math", name).doc(name).result("y", ApiType::F32), |_, _, _| {
            Err(efevm::Trap::Host("unexpected host call".into()))
        })
        .unwrap();
    };
    let panic_f1 = |r: &mut HostRegistry<common::Heap>, name: &str| {
        r.register(HostFn::new("engine.math", name).doc(name).param("x", ApiType::F32).result("y", ApiType::F32), |_, _, _| {
            Err(efevm::Trap::Host("unexpected host call".into()))
        })
        .unwrap();
    };
    let panic_f2 = |r: &mut HostRegistry<common::Heap>, name: &str| {
        r.register(
            HostFn::new("engine.math", name).doc(name).param("a", ApiType::F32).param("b", ApiType::F32).result("y", ApiType::F32),
            |_, _, _| Err(efevm::Trap::Host("unexpected host call".into())),
        )
        .unwrap();
    };
    let panic_f3 = |r: &mut HostRegistry<common::Heap>, name: &str| {
        r.register(
            HostFn::new("engine.math", name)
                .doc(name)
                .param("a", ApiType::F32)
                .param("b", ApiType::F32)
                .param("c", ApiType::F32)
                .result("y", ApiType::F32),
            |_, _, _| Err(efevm::Trap::Host("unexpected host call".into())),
        )
        .unwrap();
    };
    for name in ["pi", "tau"] {
        panic_f0(&mut reg, name);
    }
    for name in ["sqrt", "abs", "floor", "ceil", "trunc", "fract", "sign"] {
        panic_f1(&mut reg, name);
    }
    for name in ["min", "max"] {
        panic_f2(&mut reg, name);
    }
    for name in ["clamp", "lerp"] {
        panic_f3(&mut reg, name);
    }
    f1(&mut reg, "round", f32::round);
    let ix = reg.index();
    (reg, ix)
}

#[test]
fn checker_rejects_non_int_operands_and_bad_const_shifts() {
    for src in [
        "var x := 1.0 & 2\n",
        "var x := 1 | 2.0\n",
        "var x := 1.5 ^ 2.5\n",
        "var x := 1 << 2.0\n",
        "var x := 1.0 >> 1\n",
        "var x := ~1.5\n",
        "var x := ~\"hi\"\n",
        "var x := Vec2(1.0, 2.0) & 1\n",
        "var x: float = 1.0\nx &= 1\n",
    ] {
        let e = check_err(src);
        assert!(e.contains("only `int`"), "{src}: {e}");
    }
    for src in
        ["var x := true & false\n", "var x := true | 1\n", "var x := 1 ^ false\n", "var x := ~true\n", "var x: bool = true\nx |= false\n"]
    {
        let e = check_err(src);
        assert!(e.contains("bool"), "{src}: {e}");
    }
    for src in ["const A := 1 << -1\n", "const A := 1 << 64\n", "const A := 1 >> -2\n", "const A := 1 >> 100\n"] {
        let e = check_err(src);
        assert!(e.contains("shift count out of range"), "{src}: {e}");
    }
    // Precedence check in checker: `a & b == c` types as `bool`.
    let (_, ix) = common::api();
    buke::check_source("var a := 6\nvar b := 3\nvar c := 2\nvar ok: bool = a & b == c\n", &ix).unwrap();
}

#[test]
fn constant_folding_and_execution() {
    let src = "\
const C_AND := 0b1100 & 0b1010
const C_OR := 0b1100 | 0b1010
const C_XOR := 0b1100 ^ 0b1010
const C_NOT := ~0
const C_SIGN := 1 << 63
const C_SIGN_R := C_SIGN >> 63
const C_MAX := ~C_SIGN

func logical_shr(x: int, n: int) -> int:
    if n == 0:
        return x
    return (x >> n) & ~(-1 << (64 - n))

var g := 0b1010
g &= 0b1100
g |= 0b0001
g ^= 0b0101
g <<= 2
g >>= 1

var xs := [0b1010]
xs[0] |= 0b0101
var d: Dict[str, int] = {'m': 0b1111}
d['m'] ^= 0b0110

class Box:
    var mask: int = 0
    func init(m: int):
        self.mask = m
    func toggle(bit: int):
        self.mask ^= 1 << bit

var b := Box(1)
b.toggle(3)

var a := 6
var mask := 3
print(C_AND, C_OR, C_XOR, C_NOT, C_SIGN, C_SIGN_R, C_MAX)
print(a & mask == 2, a | 1 == 7, a ^ mask == 5)
print(g, xs[0], d['m'], b.mask)
print(-8 >> 1, -1 >> 5, logical_shr(C_SIGN, 1), logical_shr(-1, 63))
print(~(-1), ~(C_MAX) == C_SIGN)

var dyn_a: Any = 0b1100
var dyn_b: Any = 0b1010
var dyn_big: Any = C_SIGN
print(dyn_a & dyn_b, dyn_a | dyn_b, dyn_a ^ dyn_b, ~dyn_a, dyn_big >> 63)

# Captured mutable cell with compound bitwise assign.
var cap := 0b0011
func flip():
    cap |= 0b1100
    cap ^= 0b0101
flip()
print(cap)
";
    assert_eq!(
        common::out(src),
        "8 14 6 -1 -9223372036854775808 -1 9223372036854775807\n\
         true true true\n\
         24 15 9 9\n\
         -4 -1 4611686018427387904 1\n\
         0 true\n\
         8 14 6 -13 -1\n\
         10\n"
    );
}

#[test]
fn runtime_traps_on_bad_shift_and_dynamic_types() {
    for src in [
        "var n := -1\nprint(1 << n)\n",
        "var n := 64\nprint(1 << n)\n",
        "var n := -1\nprint(1 >> n)\n",
        "var n := 64\nprint(1 >> n)\n",
        "var n := 1 << 63\nprint(1 << n)\n",
        "var x: Any = 1\nvar y: Any = 64\nprint(x << y)\n",
        "var x := 1\nx <<= 64\n",
    ] {
        let e = common::trap_msg(src);
        assert!(e.contains("shift count out of range"), "{src}: {e}");
    }
    for src in ["var x: Any = true\nprint(x & 1)\n", "var x: Any = false\nprint(~x)\n", "var x: Any = 1\nvar y: Any = true\nprint(x | y)\n"]
    {
        let e = common::trap_msg(src);
        assert!(e.contains("bool"), "{src}: {e}");
    }
    for src in ["var x: Any = 1.5\nprint(x & 1)\n", "var x: Any = 1.5\nprint(~x)\n"] {
        let e = common::trap_msg(src);
        assert!(e.contains("int"), "{src}: {e}");
    }
}

#[test]
fn repl_supports_bitwise_operators() {
    assert_eq!(check_input("var m := 1 << 4"), InputStatus::Complete);
    assert_eq!(check_input("(1 | 2"), InputStatus::NeedsMore { indent: 4 });
    let (reg, ix) = common::api();
    let mut repl = ReplCompiler::new(&ix);
    let mut heap = common::Heap::default();
    let session = heap.alloc(common::Obj::Dict(Vec::new()));
    struct H<'a>(&'a mut common::Heap, u64);
    impl buke::repl::ReplHost for H<'_> {
        fn session_dict(&mut self) -> u64 {
            self.1
        }
        fn intern_str(&mut self, s: &str) -> u64 {
            self.0.new_str(s)
        }
    }
    let mut run = |src: &str| {
        let unit = repl.compile_input(src, &mut H(&mut heap, session)).unwrap_or_else(|e| panic!("{src}: {e}"));
        let mut inst = efevm::Instance::new(&unit.module, &reg.imports(), efevm::Limits::default()).unwrap();
        let _ = inst.call(&unit.export, &[], &mut heap, 1_000_000).unwrap();
    };
    run("var flags = 0b0010\n");
    run("flags |= 1 << 3\n");
    run("flags ^= 0b0010\n");
    run("print(flags, ~0 & 255)\n");
    assert_eq!(heap.out, "8 255\n");
}

#[test]
fn engine_math_inline_ops_skip_host_calls() {
    let (reg, ix) = math_api();
    let src = "\
from engine import math
var z := 0.0
var nan := z / z
var inf := 1.0 / z
print(math.sqrt(9.0), math.abs(-4.5), math.floor(-1.2), math.ceil(-1.2), math.trunc(-1.9))
print(math.fract(-1.25), math.fract(inf))
print(math.min(2.0, 5.0), math.max(2.0, 5.0), math.min(nan, 1.0), math.max(1.0, nan))
print(math.clamp(12.0, 0.0, 10.0), math.clamp(5.0, 10.0, 0.0), math.clamp(nan, 0.0, 10.0))
print(math.lerp(10.0, 20.0, 0.25))
print(math.sign(-3.0), math.sign(0.0), math.sign(-0.0), math.sign(3.0), math.sign(nan))
print(math.round(2.5), math.round(-2.5))
print(int(math.pi() * 1000.0), int(math.tau() * 1000.0))
";
    let compiled = buke::compile(src, "math.buke", &ix).unwrap_or_else(|e| panic!("{e}"));
    // Only `round` should appear as an `engine.math` import.
    let math_imports: Vec<&str> =
        compiled.module.data().imports.iter().filter(|i| i.namespace == "engine.math").map(|i| i.name.as_str()).collect();
    assert_eq!(math_imports, vec!["round"]);
    let mut inst = efevm::Instance::new(&compiled.module, &reg.imports(), efevm::Limits::default()).unwrap();
    let mut heap = common::Heap::default();
    let _ = inst.call("init", &[], &mut heap, 1_000_000).unwrap();
    assert_eq!(
        heap.out,
        "3.0 4.5 -2.0 -1.0 -1.0\n\
         -0.25 nan\n\
         2.0 5.0 nan nan\n\
         10.0 5.0 nan\n\
         12.5\n\
         -1.0 0.0 0.0 1.0 nan\n\
         3.0 -3.0\n\
         3141 6283\n"
    );
}

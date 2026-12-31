//! End-to-end differential tests (interpreter vs JIT) for Büke bitwise operators and `engine.math`.
#![cfg(feature = "buke")]

use efeengine_core::prelude::*;
use efeengine_core::scripting::{JitConfig, LogLevel, ScriptBackend};

fn run_one(src: &str, backend: ScriptBackend) -> (Vec<String>, Vec<String>) {
    let mut e = Engine::with_config(EngineConfig { fixed_dt: 1.0 / 60.0, ..EngineConfig::headless() }).expect("headless engine");
    e.scripting_mut().set_backend(backend, JitConfig::default());
    let id = e.scripting_mut().load_buke("bits", src).unwrap_or_else(|err| panic!("{err}"));
    e.scripting_mut().set_budget(id, 50_000_000).unwrap();
    if backend == ScriptBackend::Jit && cfg!(feature = "jit") {
        assert!(e.scripting().runs_on_jit(id), "expected module to run on JIT");
    }
    e.run_frames(1, 1.0 / 60.0);
    let infos = e.scripting().log_lines().filter(|l| l.level == LogLevel::Info).map(|l| l.text.clone()).collect();
    let errs = e.scripting().log_lines().filter(|l| l.level == LogLevel::Error).map(|l| l.text.clone()).collect();
    (infos, errs)
}

fn assert_interp_jit_parity(src: &str, want_infos: &[&str]) {
    let want: Vec<String> = want_infos.iter().map(|s| format!("[bits] {s}")).collect();
    let (interp_info, interp_err) = run_one(src, ScriptBackend::Interpreter);
    assert!(interp_err.is_empty(), "interpreter errors: {interp_err:?}");
    assert_eq!(interp_info, want, "interpreter output");
    #[cfg(feature = "jit")]
    {
        let (jit_info, jit_err) = run_one(src, ScriptBackend::Jit);
        assert_eq!(jit_err, interp_err, "JIT errors diverged from interpreter");
        assert_eq!(jit_info, interp_info, "JIT output diverged from interpreter");
    }
}

#[test]
fn bitwise_operators_match_between_interpreter_and_jit() {
    let src = "\
func run_case(a: int, b: int) -> int:
    var x := (a & b) | (a ^ b)
    x &= 0x0FFF_FFFF
    x |= 1 << 4
    x ^= 0b10101
    x <<= 3
    x >>= 1
    return ~x

func init():
    var sign_bit := 1 << 63
    print(run_case(0x12345, 0x0F0F0), run_case(-12345, 77))
    print(sign_bit, sign_bit >> 63, sign_bit >> 1, ~sign_bit)
    print((6 & 3) == 2, 6 & 3 == 2, 6 | 1 == 7, 6 ^ 3 == 5)
    var d: Any = -42
    var s: Any = 3
    print(d >> s, d << s, d & 0xff, d | 0x100, d ^ -1, ~d)
    var acc := 1
    for i in 0..8:
        acc = (acc << 1) | (i & 1)
    print(acc)
";
    assert_interp_jit_parity(
        src,
        &[
            "-511873 -1073692457",
            "-9223372036854775808 -1 -4611686018427387904 9223372036854775807",
            "true true true true",
            "-6 -336 214 -42 41 41",
            "341",
        ],
    );
}

#[test]
fn bitwise_shift_trap_matches_between_interpreter_and_jit() {
    let src = "\
func shift_bad(x: int, n: int) -> int:
    return x << n

func init():
    print(shift_bad(1, 64))
";
    let (_, interp_err) = run_one(src, ScriptBackend::Interpreter);
    assert!(interp_err.iter().any(|l| l.contains("shift count out of range")), "{interp_err:?}");
    #[cfg(feature = "jit")]
    {
        let (_, jit_err) = run_one(src, ScriptBackend::Jit);
        assert!(jit_err.iter().any(|l| l.contains("shift count out of range")), "{jit_err:?}");
    }
}

#[test]
fn engine_math_all_functions_match_between_interpreter_and_jit() {
    let src = "\
from engine import math

func init():
    var z := 0.0
    var nan := z / z
    print(int(math.sin(0.5) * 1000.0), int(math.cos(0.0)), int(math.tan(0.0)))
    print(int(math.asin(1.0) * 1000.0), int(math.acos(1.0)), int(math.atan(1.0) * 1000.0), int(math.atan2(1.0, 1.0) * 1000.0))
    print(math.sqrt(16.0), math.abs(-3.5), math.pow(2.0, 8.0), int(math.exp(1.0) * 1000.0))
    print(int(math.ln(math.exp(2.0)) * 100.0), int(math.log(math.exp(3.0)) * 100.0), math.log10(1000.0), math.hypot(3.0, 4.0))
    print(math.floor(-1.2), math.ceil(-1.2), math.round(2.5), math.round(-2.5), math.trunc(-1.9), math.fract(-1.25))
    print(math.rem_euclid(-1.0, 5.0), math.rem_euclid(1.0, 0.0))
    print(math.sign(-2.0), math.sign(0.0), math.sign(-0.0), math.sign(2.0), math.sign(nan))
    print(math.min(3.0, 1.0), math.max(3.0, 1.0), math.min(nan, 1.0), math.max(nan, 1.0))
    print(math.clamp(9.0, 0.0, 5.0), math.clamp(5.0, 10.0, 0.0), math.clamp(nan, 0.0, 5.0))
    print(math.lerp(10.0, 20.0, 0.25), math.inverse_lerp(10.0, 20.0, 12.5), math.inverse_lerp(5.0, 5.0, 5.0))
    print(math.smoothstep(0.0, 1.0, 0.5), math.smoothstep(1.0, 0.0, 0.0), math.smoothstep(5.0, 5.0, 4.0), math.smoothstep(5.0, 5.0, 5.0))
    print(int(math.to_degrees(math.pi())), int(math.to_radians(180.0) * 1000.0), int(math.tau() * 1000.0))
";
    assert_interp_jit_parity(
        src,
        &[
            "479 1 0",
            "1570 0 785 785",
            "4.0 3.5 256.0 2718",
            "200 300 3.0 5.0",
            "-2.0 -1.0 3.0 -3.0 -1.0 -0.25",
            "4.0 nan",
            "-1.0 0.0 0.0 1.0 nan",
            "1.0 3.0 nan nan",
            "5.0 5.0 nan",
            "12.5 0.25 0.0",
            "0.5 1.0 0.0 1.0",
            "180 3141 6283",
        ],
    );
}

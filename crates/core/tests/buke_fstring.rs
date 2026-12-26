//! End-to-end f-string tests against the real engine runtime (`buke_fmt.rs`), heap, quotas,
//! budget accounting, and yield-triggered precise GC, on both interpreter and (feature `jit`) JIT.
#![cfg(feature = "buke")]

use efeengine_core::prelude::*;
use efeengine_core::scripting::{BukeQuota, JitConfig, LogLevel, ReplSession, ScriptBackend};

fn engine(backend: ScriptBackend) -> Engine {
    let mut e = Engine::with_config(EngineConfig { fixed_dt: 1.0 / 60.0, ..EngineConfig::headless() }).expect("headless engine");
    e.scripting_mut().set_backend(backend, JitConfig::default());
    e
}

fn run(src: &str, frames: usize, backend: ScriptBackend) -> (Engine, efeengine_core::scripting::ModuleId, Vec<(LogLevel, String)>) {
    let mut e = engine(backend);
    let id = e.scripting_mut().load_buke("game", src).unwrap_or_else(|err| panic!("{err}"));
    e.scripting_mut().set_budget(id, 2_000_000_000).unwrap();
    if backend == ScriptBackend::Jit && cfg!(feature = "jit") {
        assert!(e.scripting().runs_on_jit(id), "the module runs on the JIT");
    }
    e.run_frames(frames, 1.0 / 60.0);
    let lines = e.scripting().log_lines().map(|l| (l.level, l.text.clone())).collect();
    (e, id, lines)
}

fn infos(lines: &[(LogLevel, String)]) -> Vec<String> {
    lines.iter().filter(|l| l.0 == LogLevel::Info).map(|l| l.1.clone()).collect()
}

fn errors(lines: &[(LogLevel, String)]) -> Vec<String> {
    lines.iter().filter(|l| l.0 == LogLevel::Error).map(|l| l.1.clone()).collect()
}

fn prefixed(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| format!("[game] {s}")).collect()
}

fn both(check: impl Fn(ScriptBackend)) {
    check(ScriptBackend::Interpreter);
    #[cfg(feature = "jit")]
    check(ScriptBackend::Jit);
}

#[test]
fn fstrings_in_file_module_and_script_class() {
    both(|b| {
        let src = r#"
from engine import Transform
var x: float = 3.14159
var n: int = 255
var neg: int = -10
var s: str = "hi"
var dyn: Any = 7.5
func init():
    var v := Vec2(1.5, 2.5)
    var t := Transform()
    t.rotation = 0.25
    print(f"{x:.2f} {x:08.3f} {n:x} {neg:05d} {s:>6} {s:*^7} {s!r}")
    print(f"{dyn:06.2f} {s!r:>6} {v} {t.rotation:.2f}")
    print(f"""multi
line {{ok}} {n:d}""")
"#;
        let (_e, _id, lines) = run(src, 1, b);
        assert_eq!(errors(&lines), Vec::<String>::new(), "{lines:?}");
        assert_eq!(
            infos(&lines),
            prefixed(&["3.14 0003.142 ff -0010     hi **hi*** 'hi'", "007.50   'hi' Vec2(1.5, 2.5) 0.25", "multi", "line {ok} 255"]),
            "{lines:?}"
        );
    });
}

#[test]
fn fstrings_in_script_class() {
    both(|b| {
        let src = "\
from engine import world, script
var ent: Entity
var step := 0
@script
class Counter:
    var tag: str = \"c\"
    var count: int = 0
    func update(e: Entity, dt: float):
        self.count += 1
        if self.count == 2:
            print(f\"{self.tag}:{self.count:03d}:{dt:.2f}\")

func init():
    ent = world.spawn()

func frame(dt: float):
    step += 1
    if step == 2:
        script.attach(ent, \"Counter\")
";
        let (_e, _id, lines) = run(src, 8, b);
        assert_eq!(errors(&lines), Vec::<String>::new(), "{lines:?}");
        assert_eq!(infos(&lines), prefixed(&["c:002:0.02"]), "{lines:?}");
    });
}

#[test]
fn fstrings_in_repl() {
    for jit in [false, true] {
        let mut e = Engine::with_config(EngineConfig { fixed_dt: 1.0 / 60.0, ..EngineConfig::headless() }).expect("headless engine");
        let mut s = ReplSession::new();
        s.set_jit(jit);
        assert_eq!(s.eval_engine(&mut e, "var x = 3.5\nvar n = 26\n").unwrap(), "");
        assert_eq!(s.eval_engine(&mut e, "f\"{x:08.3f} {n:x} {x!r}\"\n").unwrap(), "'0003.500 1a 3.5'");
    }
}

#[test]
fn fstring_gc_stress_across_collections() {
    both(|b| {
        let src = "\
var kept: List = []
var i := 0
while i < 5000:
    var junk := f\"item-{i:06d}-{i:x}-{(i * 0.5):08.2f}-{'x':*^20}\"
    if i % 1000 == 0:
        kept.push(junk)
    i += 1
print(f\"{len(kept)} {kept[0]} {kept[4]}\")
";
        let (e, id, lines) = run(src, 1, b);
        assert_eq!(errors(&lines), Vec::<String>::new(), "{lines:?}");
        let st = e.scripting().buke_stats(id).expect("buke stats");
        assert!(st.collections >= 2, "expected multiple GC collections, got {st:?}");
        assert_eq!(st.skipped_collections, 0, "expected precise tracing with zero skipped collections: {st:?}");
        assert_eq!(
            infos(&lines),
            prefixed(&["5 item-000000-0-00000.00-*********x********** item-004000-fa0-02000.00-*********x**********"]),
            "{lines:?}"
        );
    });
}

#[test]
fn str_format_respects_string_quota_and_budget() {
    use efeengine_core::scripting::buke_rt::BukeHeap;
    // Direct quota test with a small max_string_bytes.
    let mut h = BukeHeap::new(BukeQuota { max_string_bytes: 32, ..BukeQuota::default() });
    let val = h.alloc_str("abc").unwrap();
    let spec = h.alloc_str("😀>20").unwrap(); // 3 + 17*4 = 71 bytes > 32
    let err = h.str_format(val, spec).unwrap_err();
    assert!(format!("{err}").contains("string too long"), "{err}");

    // Bad forged spec at runtime traps cleanly instead of panicking.
    let bad = h.alloc_str("1001").unwrap();
    assert!(h.str_format(val, bad).is_err());

    // Huge float with precision 1000 hits small quota without over-allocating.
    let f = efeengine_core::buke::abi::box_f64(1e30);
    let fspec = h.alloc_str(".1000f").unwrap();
    assert!(format!("{}", h.str_format(f, fspec).unwrap_err()).contains("string too long"));

    // Budget accounting test: repeating 1000-wide multi-byte formatting exhausts a tiny budget.
    let mut e = engine(ScriptBackend::Interpreter);
    let src = "\
var s: str = \"a\"
func frame(dt: float):
    var i := 0
    while i < 1000:
        var tmp := f\"{s:😀>1000}\"
        i += 1
";
    let id = e.scripting_mut().load_buke("game", src).unwrap();
    e.scripting_mut().set_budget(id, 40_000).unwrap();
    e.run_frames(1, 1.0 / 60.0);
    let warns: Vec<String> = e.scripting().log_lines().filter(|l| l.level == LogLevel::Warn).map(|l| l.text.clone()).collect();
    assert!(warns.iter().any(|m| m.contains("budget of 40000")), "expected budget exhaustion warning, got {warns:?}");
}

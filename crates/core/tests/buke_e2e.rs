//! End-to-end Buke programs: source text compiled by `buke`, loaded with `load_buke`, run
//! headless through the frame loop with the real heap and GC, on the interpreter and (feature
//! `jit`) on the JIT. Assertions are on the log lines `print` and `engine.log.*` produce.
#![cfg(feature = "buke")]

use efeengine_core::prelude::*;
use efeengine_core::scripting::{JitConfig, LogLevel, ModuleId, ScriptBackend};

fn engine(backend: ScriptBackend) -> Engine {
    let mut e = Engine::with_config(EngineConfig { fixed_dt: 1.0 / 60.0, ..EngineConfig::headless() }).expect("headless engine");
    e.scripting_mut().set_backend(backend, JitConfig::default());
    e
}

/// Loads `src` as module `game` (a large budget, the programs loop a lot), runs `frames` frames
/// and returns the engine, the module and the logged `(level, text)` pairs.
fn run(src: &str, frames: usize, backend: ScriptBackend) -> (Engine, ModuleId, Vec<(LogLevel, String)>) {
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

fn prefixed(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| format!("[game] {s}")).collect()
}

/// Runs `check` for the interpreter and, with the `jit` feature, the JIT.
fn both(check: impl Fn(ScriptBackend)) {
    check(ScriptBackend::Interpreter);
    #[cfg(feature = "jit")]
    check(ScriptBackend::Jit);
}

#[test]
fn fib_and_recursion() {
    both(|b| {
        let src = "func fib(n: int) -> int:\n    if n < 2:\n        return n\n    return fib(n - 1) + fib(n - 2)\n\nfunc fact(n: int) -> int:\n    if n <= 1:\n        return 1\n    return n * fact(n - 1)\n\nprint(fib(20))\nprint(fact(10))\n";
        let (_e, _id, lines) = run(src, 1, b);
        assert_eq!(infos(&lines), prefixed(&["6765", "3628800"]), "{lines:?}");
    });
}

#[test]
fn loops_break_continue_ranges_and_lists() {
    both(|b| {
        let src = "\
var total := 0
for i in 0..10:
    if i % 2 == 0:
        continue
    if i > 7:
        break
    total += i
print(total)
var n := 0
while true:
    n += 1
    if n >= 5:
        break
print(n)
var xs := [3, 1, 4, 1, 5]
var s := 0
for x in xs:
    s += x
print(s)
for i in 2..5:
    print(i * i)
";
        let (_e, _id, lines) = run(src, 1, b);
        assert_eq!(infos(&lines), prefixed(&["16", "5", "14", "4", "9", "16"]), "{lines:?}");
    });
}

#[test]
fn match_strings_and_numbers() {
    both(|b| {
        let src = "\
func name(n: int) -> str:
    match n:
        1:
            return \"one\"
        2, 3:
            return \"few\"
        _:
            return \"many\"
print(name(1))
print(name(3))
print(name(9))
var cmd = \"stop\"
match cmd:
    \"go\":
        print(\"going\")
    \"stop\":
        print(\"stopping\")
";
        let (_e, _id, lines) = run(src, 1, b);
        assert_eq!(infos(&lines), prefixed(&["one", "few", "many", "stopping"]), "{lines:?}");
    });
}

#[test]
fn strings_concat_and_len() {
    both(|b| {
        let src = "\
var a := \"foo\"
var b := a + \"bar\"
print(b)
print(len(b))
print(len(\"héllo\"))
var s := \"\"
for i in 0..5:
    s = s + str(i)
print(s)
print(\"n=\" + str(42) + \"!\")
print(b[1])
";
        let (_e, _id, lines) = run(src, 1, b);
        assert_eq!(infos(&lines), prefixed(&["foobar", "6", "5", "01234", "n=42!", "o"]), "{lines:?}");
    });
}

#[test]
fn lists_dicts_and_repr() {
    both(|b| {
        let src = "\
var l := [1, 2, 3]
l.push(4)
l[0] = 10
print(l)
print(len(l))
print(l.pop())
var d := {\"a\": 1, \"b\": 2}
d[\"c\"] = 3
print(d)
print(d.has(\"c\"))
print(d.get(\"zz\", 99))
print(d.remove(\"a\"))
print(d)
var nested := [[1, 2], {\"k\": \"v\"}, \"s\", 1.5, true]
print(nested)
for k in d:
    print(k)
";
        let (_e, _id, lines) = run(src, 1, b);
        assert_eq!(
            infos(&lines),
            prefixed(&[
                "[10, 2, 3, 4]",
                "4",
                "4",
                "{'a': 1, 'b': 2, 'c': 3}",
                "true",
                "99",
                "true",
                "{'b': 2, 'c': 3}",
                "[[1, 2], {'k': 'v'}, 's', 1.5, true]",
                "b",
                "c",
            ])
            ,
            "{lines:?}"
        );
    });
}

#[test]
fn vec2_math() {
    both(|b| {
        let src = "\
func init():
    var v := Vec2(3.0, 4.0)
    print(v.length())
    var w := v + Vec2(1.0, 1.0)
    print(w.x)
    print(w.y)
    var u := v * 2.0
    print(u.x)
    print(u.y)
    print(v == Vec2(3.0, 4.0))
";
        let (_e, _id, lines) = run(src, 1, b);
        assert_eq!(infos(&lines), prefixed(&["5.0", "4.0", "5.0", "6.0", "8.0", "true"]), "{lines:?}");
    });
}

#[test]
fn integer_overflow_is_logged_as_an_error() {
    both(|b| {
        let src = "\
var x := 9223372036854775807
print(\"before\")
print(x + 1)
print(\"after\")
";
        let (_e, _id, lines) = run(src, 1, b);
        assert_eq!(infos(&lines), prefixed(&["before"]), "{lines:?}");
        let errs: Vec<&String> = lines.iter().filter(|l| l.0 == LogLevel::Error).map(|l| &l.1).collect();
        assert_eq!(errs.len(), 1, "{lines:?}");
        assert!(errs[0].contains("integer overflow"), "{}", errs[0]);
        assert!(errs[0].contains("[game]"), "{}", errs[0]);
    });
}

#[test]
fn engine_calls_world_log_and_time() {
    both(|b| {
        let src = "\
var spawned := 0
func init():
    var e := engine.world.spawn()
    spawned += 1
    engine.log.info(\"init spawned \" + str(spawned))
func frame(dt: float):
    engine.log.info(\"frame \" + str(engine.time.frame()))
    var e := engine.world.spawn()
    spawned += 1
";
        let (e, _id, lines) = run(src, 3, b);
        let infos = infos(&lines);
        assert_eq!(infos[0], "[game] init spawned 1", "{lines:?}");
        assert_eq!(infos.len(), 4, "{lines:?}");
        for (i, l) in infos[1..].iter().enumerate() {
            assert!(l.starts_with("[game] frame "), "{l}");
            let n: i64 = l["[game] frame ".len()..].parse().unwrap();
            assert!(n >= i as i64, "{l}");
        }
        assert_eq!(e.world().len(), 4, "the init entity and one per frame came alive");
    });
}

#[test]
fn globals_mutate_across_frames() {
    both(|b| {
        let src = "\
var counter := 0
var hist: List[int] = []
func frame(dt: float):
    counter += 1
    hist.push(counter * 10)
    if counter == 3:
        print(counter)
        print(hist)
";
        let (_e, _id, lines) = run(src, 4, b);
        assert_eq!(infos(&lines), prefixed(&["3", "[10, 20, 30]"]), "{lines:?}");
    });
}

#[test]
fn gc_heavy_program_keeps_its_data() {
    both(|b| {
        let src = "\
var keep: List[str] = []
func init():
    for i in 0..10:
        keep.push(\"k\" + str(i))
    var n := 0
    for i in 0..200000:
        var s := \"x\" + str(i)
        n += len(s)
    print(len(keep))
    print(keep[3])
    print(n)
";
        let want: usize = (0..200_000usize).map(|i| 1 + i.to_string().len()).sum();
        let (e, id, lines) = run(src, 1, b);
        assert_eq!(infos(&lines), prefixed(&["10", "k3", &want.to_string()]), "{lines:?}");
        let st = e.scripting().buke_stats(id).expect("a heap");
        assert!(st.collections > 0, "{st:?}");
        assert_eq!(st.skipped_collections, 0, "{st:?}");
        assert!(st.live_objects < 20_000, "{st:?}");
    });
}

#[test]
fn engine_load_buke_runs_init_at_once() {
    let mut e = engine(ScriptBackend::Interpreter);
    e.load_buke("game", "func init():\n    print(\"hello\")\n").unwrap();
    let got: Vec<String> = e.scripting().log_lines().map(|l| l.text.clone()).collect();
    assert_eq!(got, ["[game] hello"]);
    let err = e.load_buke("bad", "var x: int = \"a\"\n").unwrap_err();
    assert!(err.to_string().contains("mismatched types"), "{err}");
    assert!(matches!(err, efeengine_core::scripting::LoadBukeError::Compile(_)));
    let err = e.load_buke("game", "print(1)\n").unwrap_err();
    assert!(matches!(err, efeengine_core::scripting::LoadBukeError::Script(_)), "{err}");
}

// ---- B2 D0: trap messages, conversions, pairs, helpers, gc_collect, reload -----------------

fn errors_of(lines: &[(LogLevel, String)]) -> Vec<String> {
    lines.iter().filter(|l| l.0 == LogLevel::Error).map(|l| l.1.clone()).collect()
}

#[test]
fn int_and_float_of_strings() {
    both(|b| {
        let src = "\
print(int(\"12\") + 1)
print(int(\" -4 \"))
print(int(3.99))
print(int(true))
print(float(\"2.5\"))
print(float(\"2.5\") * 2.0)
print(float(7))
var a = \"41\"
print(int(a) + 1)
";
        let (_e, _id, lines) = run(src, 1, b);
        assert_eq!(infos(&lines), prefixed(&["13", "-4", "3", "1", "2.5", "5.0", "7.0", "42"]), "{lines:?}");
        assert!(errors_of(&lines).is_empty(), "{lines:?}");
    });
}

#[test]
fn bad_conversions_trap_with_a_clear_message() {
    both(|b| {
        for (src, want) in [
            ("print(\"before\")\nprint(int(\"abc\"))\nprint(\"after\")\n", "cannot convert \"abc\" to int"),
            ("print(float(\"1.2.3\"))\n", "cannot convert \"1.2.3\" to float"),
            ("print(int(\"99999999999999999999\"))\n", "cannot convert"),
            ("func f(x):\n    return int(x)\nprint(f([1]))\n", "got list"),
            ("func f(x):\n    return float(x)\nprint(f(null))\n", "got null"),
        ] {
            let (_e, _id, lines) = run(src, 1, b);
            let errs = errors_of(&lines);
            assert_eq!(errs.len(), 1, "{src}: {lines:?}");
            assert!(errs[0].contains(want), "{src}: {}", errs[0]);
            assert!(errs[0].contains("[game]"), "{}", errs[0]);
        }
        // the program stopped at the trap
        let (_e, _id, lines) = run("print(\"before\")\nprint(int(\"abc\"))\nprint(\"after\")\n", 1, b);
        assert_eq!(infos(&lines), prefixed(&["before"]), "{lines:?}");
    });
}

#[test]
fn generated_code_traps_say_what_went_wrong() {
    both(|b| {
        // a failed unbox names both types
        let (_e, _id, lines) = run("func f(n: int) -> int:\n    return n\nvar s = \"x\"\nprint(f(s))\n", 1, b);
        assert!(errors_of(&lines).iter().any(|e| e.contains("expected int, got str")), "{lines:?}");
        // a typed bool given an int
        let (_e, _id, lines) = run("func f(x: bool) -> bool:\n    return x\nvar a = 1\nprint(f(a))\n", 1, b);
        assert!(errors_of(&lines).iter().any(|e| e.contains("expected a bool")), "{lines:?}");
        // a string longer than the 8 KiB bridge to the engine
        let (_e, _id, lines) = run("var s = \"xy\"\nfor i in 0..13:\n    s = s + s\nengine.log.info(s)\n", 1, b);
        assert!(errors_of(&lines).iter().any(|e| e.contains("too long")), "{lines:?}");
    });
}

#[test]
fn dict_pairs_keys_and_list_helpers() {
    both(|b| {
        let src = "\
var d := {\"b\": 2, \"a\": 1, \"c\": 3}
for k, v in d:
    print(k + \"=\" + str(v))
print(d.keys())
var l := [5, 6, 5, 7]
var c := l.copy()
l.remove(5)
print(l)
print(c)
print(l.pop(0))
print(l)
print(l.pop())
print(l.is_empty())
l.pop()
print(l.is_empty())
print(d.is_empty())
l.remove(1)
";
        let (_e, _id, lines) = run(src, 1, b);
        assert_eq!(
            infos(&lines),
            prefixed(&["b=2", "a=1", "c=3", "['b', 'a', 'c']", "[6, 5, 7]", "[5, 6, 5, 7]", "6", "[5, 7]", "7", "false", "true", "false"]),
            "{lines:?}"
        );
        let errs = errors_of(&lines);
        assert_eq!(errs.len(), 1, "{lines:?}");
        assert!(errs[0].contains("not in the list"), "{}", errs[0]);
    });
}

#[test]
fn gc_collect_from_a_game_script_runs_a_collection() {
    both(|b| {
        let src = "\
var keep := [1, 2, 3]
func init():
    var junk := \"a\" + \"b\"
    gc_collect()
    print(len(keep))
";
        let (e, id, lines) = run(src, 1, b);
        assert_eq!(infos(&lines), prefixed(&["3"]), "{lines:?}");
        let st = e.scripting().buke_stats(id).expect("a heap");
        assert_eq!(st.collections, 1, "{st:?}");
        assert_eq!(st.skipped_collections, 0, "{st:?}");
    });
}

#[test]
fn gc_collect_traps_in_a_mod() {
    let mut e = engine(ScriptBackend::Interpreter);
    let compiled = efeengine_core::buke::compile("gc_collect()\n", "greedy.buke", &e.api_index()).unwrap_or_else(|err| panic!("{err}"));
    let _ = e.load_mod(&compiled.module.encode(), efeengine_core::mods::ModOptions::new("greedy"));
    let errs: Vec<String> = e.scripting().log_lines().filter(|l| l.level == LogLevel::Error).map(|l| l.text.clone()).collect();
    assert!(errs.iter().any(|t| t.contains("gc_collect is not available to mods")), "{errs:?}");
}

const CHURN: &str = "\
var keep: List[str] = []
func init():
    keep.push(\"kept\")
func frame(dt: float):
    var n := 0
    for i in 0..20000:
        var s := \"x\" + str(i)
        n += len(s)
    print(len(keep))
";

#[test]
fn reload_buke_keeps_collecting() {
    both(|b| {
        let (mut e, id, lines) = run(CHURN, 2, b);
        assert_eq!(errors_of(&lines), Vec::<String>::new(), "{lines:?}");
        let before = e.scripting().buke_stats(id).expect("a heap");
        assert!(before.collections > 0 && before.skipped_collections == 0, "{before:?}");
        // the reload swaps in a fresh heap and registers the new root maps
        e.scripting_mut().reload_buke(id, &CHURN.replace("kept", "kept2")).unwrap_or_else(|err| panic!("{err}"));
        e.run_frames(2, 1.0 / 60.0);
        let after = e.scripting().buke_stats(id).expect("a heap");
        assert!(after.collections > 0, "collections after the reload: {after:?}");
        assert_eq!(after.skipped_collections, 0, "{after:?}");
        assert!(after.live_objects < 20_000, "{after:?}");
        let lines: Vec<(LogLevel, String)> = e.scripting().log_lines().map(|l| (l.level, l.text.clone())).collect();
        assert!(errors_of(&lines).is_empty(), "{lines:?}");
        // a source that does not compile leaves the running version alone
        let err = e.scripting_mut().reload_buke(id, "var x: int = \"a\"\n").unwrap_err();
        assert!(matches!(err, efeengine_core::scripting::LoadBukeError::Compile(_)), "{err}");
        e.run_frames(1, 1.0 / 60.0);
        assert!(e.scripting().buke_stats(id).unwrap().collections >= after.collections);
    });
}

//! `ReplSession`: definitions, late binding, traps, compile errors, GC, output capture and
//! engine calls across inputs, on the interpreter and (feature `jit`) on the JIT.
#![cfg(feature = "buke")]

use efeengine_core::buke::BukeError;
use efeengine_core::prelude::*;
use efeengine_core::scripting::{LogLevel, ReplSession};

fn session(jit: bool) -> (Engine, ReplSession) {
    let e = Engine::with_config(EngineConfig { fixed_dt: 1.0 / 60.0, ..EngineConfig::headless() }).expect("headless engine");
    let mut s = ReplSession::new();
    s.set_jit(jit);
    (e, s)
}

fn ev(e: &mut Engine, s: &mut ReplSession, src: &str) -> String {
    match s.eval_engine(e, src) {
        Ok(t) => t,
        Err(err) => panic!("`{src}` failed: {err}"),
    }
}

fn runtime_err(e: &mut Engine, s: &mut ReplSession, src: &str) -> String {
    match s.eval_engine(e, src) {
        Err(BukeError::Runtime(m)) => m,
        other => panic!("`{src}`: expected a runtime error, got {other:?}"),
    }
}

/// Runs `check` with the interpreter and with the JIT requested.
fn both(check: impl Fn(bool)) {
    check(false);
    check(true);
}

#[test]
fn define_in_one_input_and_use_in_the_next() {
    both(|jit| {
        let (mut e, mut s) = session(jit);
        assert_eq!(ev(&mut e, &mut s, "var x = 5\n"), "");
        assert_eq!(ev(&mut e, &mut s, "x * 2\n"), "10");
        assert_eq!(ev(&mut e, &mut s, "x = x + 1\n"), "");
        assert_eq!(ev(&mut e, &mut s, "x\n"), "6");
        assert_eq!(ev(&mut e, &mut s, "func f(a):\n    return a + 1\n"), "");
        assert_eq!(ev(&mut e, &mut s, "f(41)\n"), "42");
        assert_eq!(ev(&mut e, &mut s, "1 + 2\n"), "3");
        assert_eq!(ev(&mut e, &mut s, "\"a\" + \"b\"\n"), "'ab'");
        assert_eq!(ev(&mut e, &mut s, "[1, 2.5, \"x\", null]\n"), "[1, 2.5, 'x', null]");
        if cfg!(feature = "jit") {
            let id = s.module_id().expect("the session module");
            assert_eq!(e.scripting().runs_on_jit(id), jit);
        }
    });
}

#[test]
fn redefinition_is_late_bound() {
    both(|jit| {
        let (mut e, mut s) = session(jit);
        ev(&mut e, &mut s, "func g():\n    return 1\n");
        ev(&mut e, &mut s, "func h():\n    return g()\n");
        assert_eq!(ev(&mut e, &mut s, "h()\n"), "1");
        ev(&mut e, &mut s, "func g():\n    return 2\n");
        assert_eq!(ev(&mut e, &mut s, "h()\n"), "2");
        assert_eq!(ev(&mut e, &mut s, "g() + h()\n"), "4");
    });
}

#[test]
fn a_trap_does_not_kill_the_session() {
    both(|jit| {
        let (mut e, mut s) = session(jit);
        ev(&mut e, &mut s, "var x = 7\n");
        ev(&mut e, &mut s, "var keep = [1, 2, 3]\n");
        let m = runtime_err(&mut e, &mut s, "[1][5]\n");
        assert!(m.contains("index"), "{m}");
        assert_eq!(ev(&mut e, &mut s, "x\n"), "7");
        assert_eq!(ev(&mut e, &mut s, "keep\n"), "[1, 2, 3]");
        let m = runtime_err(&mut e, &mut s, "var big = 9223372036854775807\nbig + 1\n");
        assert!(m.contains("overflow"), "{m}");
        // a definition made before the trap in the same input is kept
        let m = runtime_err(&mut e, &mut s, "var kept = 11\n[][0]\n");
        assert!(m.contains("index"), "{m}");
        assert_eq!(ev(&mut e, &mut s, "kept\n"), "11");
        let m = runtime_err(&mut e, &mut s, "func boom():\n    return [][1]\nboom()\n");
        assert!(m.contains("boom"), "the trap text names the function: {m}");
        assert!(m.contains("<repl:") && m.contains(":2:"), "and the source line of the trap: {m}");
        assert_eq!(ev(&mut e, &mut s, "x + 1\n"), "8");
    });
}

#[test]
fn a_compile_error_shows_a_caret_and_the_session_continues() {
    both(|jit| {
        let (mut e, mut s) = session(jit);
        ev(&mut e, &mut s, "var x = 3\n");
        match s.eval_engine(&mut e, "var y: int = \"a\"\n") {
            Err(BukeError::Compile { diagnostics, rendered }) => {
                assert!(!diagnostics.is_empty());
                assert!(rendered.contains("mismatched types"), "{rendered}");
                assert!(rendered.contains('^') && rendered.contains("1:14"), "{rendered}");
            }
            other => panic!("expected a compile error, got {other:?}"),
        }
        assert_eq!(ev(&mut e, &mut s, "x * x\n"), "9");
        assert!(matches!(s.eval_engine(&mut e, "nope + 1\n"), Err(BukeError::Compile { .. })));
        assert_eq!(ev(&mut e, &mut s, "x\n"), "3");
    });
}

#[test]
fn multi_line_input() {
    both(|jit| {
        let (mut e, mut s) = session(jit);
        let def = "func classify(n):\n    if n < 0:\n        return \"neg\"\n    var total = 0\n    for i in 0..n:\n        total += i\n    if total > 10:\n        return \"big\"\n    return \"small\"\n";
        assert_eq!(ev(&mut e, &mut s, def), "");
        assert_eq!(ev(&mut e, &mut s, "classify(-1)\n"), "'neg'");
        assert_eq!(ev(&mut e, &mut s, "classify(3)\n"), "'small'");
        assert_eq!(ev(&mut e, &mut s, "classify(10)\n"), "'big'");
        assert_eq!(ev(&mut e, &mut s, "var acc = []\nfor i in 0..4:\n    acc.push(i * i)\nacc\n"), "[0, 1, 4, 9]");
    });
}

#[test]
fn print_output_is_captured() {
    both(|jit| {
        let (mut e, mut s) = session(jit);
        assert_eq!(ev(&mut e, &mut s, "print(\"a\")\n"), "a\n");
        assert_eq!(ev(&mut e, &mut s, "print(1)\nprint([1, 2])\n3\n"), "1\n[1, 2]\n3");
        assert_eq!(ev(&mut e, &mut s, "print(\"x\", )\n"), "x\n");
        // nothing leaked into the engine log
        assert!(e.scripting().log_lines().all(|l| !l.text.contains("[$repl]")), "{:?}", e.scripting().log_lines().collect::<Vec<_>>());
        // the output before a trap is part of the error text
        let m = runtime_err(&mut e, &mut s, "print(\"before\")\n[][0]\n");
        assert!(m.starts_with("before\n"), "{m}");
    });
}

#[test]
fn gc_under_a_loop_in_the_repl() {
    both(|jit| {
        let (mut e, mut s) = session(jit);
        ev(&mut e, &mut s, "var keep = []\n");
        ev(&mut e, &mut s, "var label = \"kept\"\n");
        ev(&mut e, &mut s, "for i in 0..100000:\n    var s = str(i) + \"x\"\n    if i % 10000 == 0:\n        keep.push(s)\n");
        assert_eq!(ev(&mut e, &mut s, "len(keep)\n"), "10");
        assert_eq!(ev(&mut e, &mut s, "keep[3]\n"), "'30000x'");
        assert_eq!(ev(&mut e, &mut s, "label\n"), "'kept'");
        let st = s.stats().expect("session heap");
        assert!(st.collections > 0, "{st:?}");
        assert_eq!(st.skipped_collections, 0, "{st:?}");
        assert!(st.live_objects < 20_000, "{st:?}");
        // more garbage in a later input: earlier data is still intact
        ev(&mut e, &mut s, "for i in 0..50000:\n    var t = str(i) + \"y\"\n");
        assert_eq!(ev(&mut e, &mut s, "keep[9]\n"), "'90000x'");
        assert_eq!(ev(&mut e, &mut s, "len(keep)\n"), "10");
    });
}

#[test]
fn engine_calls_from_the_repl() {
    both(|jit| {
        let (mut e, mut s) = session(jit);
        let before = e.world().len();
        ev(&mut e, &mut s, "var ent = engine.world.spawn()\n");
        assert_eq!(e.world().len(), before + 1, "the entity exists after the eval");
        assert_eq!(ev(&mut e, &mut s, "engine.world.alive(ent)\n"), "true");
        ev(&mut e, &mut s, "engine.log.info(\"hi\")\n");
        let got: Vec<(LogLevel, String)> = e.scripting().log_lines().map(|l| (l.level, l.text.clone())).collect();
        assert!(got.iter().any(|l| l.0 == LogLevel::Info && l.1 == "[$repl] hi"), "{got:?}");
        ev(&mut e, &mut s, "engine.log.warn(\"careful\")\n");
        assert_eq!(ev(&mut e, &mut s, "engine.time.frame()\n"), "0");
        // the session still runs next to a normal game module
        e.load_buke("game", "var n := 0\nfunc frame(dt: float):\n    n += 1\n    print(n)\n").unwrap();
        e.run_frames(2, 1.0 / 60.0);
        assert_eq!(ev(&mut e, &mut s, "1 + 1\n"), "2");
        let logs: Vec<String> = e.scripting().log_lines().map(|l| l.text.clone()).collect();
        assert!(logs.contains(&"[game] 2".to_string()), "{logs:?}");
    });
}

#[test]
fn two_sessions_are_independent() {
    let (mut e, mut a) = session(false);
    let mut b = ReplSession::new();
    ev(&mut e, &mut a, "var v = 1\n");
    ev(&mut e, &mut b, "var v = 2\n");
    assert_eq!(ev(&mut e, &mut a, "v\n"), "1");
    assert_eq!(ev(&mut e, &mut b, "v\n"), "2");
    assert_ne!(a.module_id(), b.module_id());
}

#[test]
fn reset_starts_a_fresh_session() {
    both(|jit| {
        let (mut e, mut s) = session(jit);
        ev(&mut e, &mut s, "var x = 5\nfunc f():\n    return x\n");
        ev(&mut e, &mut s, "var keep = [1, 2, 3]\n");
        assert_eq!(ev(&mut e, &mut s, "f()\n"), "5");
        assert!(s.stats().unwrap().live_objects > 0);
        let module = s.module_id();
        assert_eq!(ev(&mut e, &mut s, ":reset\n"), "session reset");
        assert_eq!(ev(&mut e, &mut s, "  :reset  "), "session reset", "surrounding whitespace is ignored");
        // the names are gone ...
        for gone in ["x\n", "f()\n", "keep\n"] {
            assert!(matches!(s.eval_engine(&mut e, gone), Err(BukeError::Compile { .. })), "{gone}");
        }
        assert_eq!(s.stats().unwrap().live_objects, 1, "a new heap: only the session dict");
        // ... and can be defined again, with other types
        assert_eq!(ev(&mut e, &mut s, "var x = \"again\"\nx\n"), "'again'");
        assert_eq!(ev(&mut e, &mut s, "func f():\n    return 7\nf()\n"), "7");
        assert_eq!(s.module_id(), module, "the module slot is reused");
    });
}

#[test]
fn reset_before_the_first_eval_and_gc_collect_in_the_repl() {
    let (mut e, mut s) = session(false);
    assert_eq!(ev(&mut e, &mut s, ":reset\n"), "session reset");
    ev(&mut e, &mut s, "var a = [1, 2]\ngc_collect()\n");
    assert_eq!(ev(&mut e, &mut s, "a\n"), "[1, 2]");
    assert!(s.stats().unwrap().collections >= 1, "{:?}", s.stats());
}

#[test]
fn repl_conversions_pairs_and_helpers() {
    both(|jit| {
        let (mut e, mut s) = session(jit);
        assert_eq!(ev(&mut e, &mut s, "int(\"12\") + 1\n"), "13");
        assert_eq!(ev(&mut e, &mut s, "float(\"2.5\")\n"), "2.5");
        let m = runtime_err(&mut e, &mut s, "int(\"zz\")\n");
        assert!(m.contains("cannot convert \"zz\" to int"), "{m}");
        ev(&mut e, &mut s, "var d = {\"a\": 1, \"b\": 2}\nvar out = []\nfor k, v in d:\n    out.push(k + str(v))\n");
        assert_eq!(ev(&mut e, &mut s, "out\n"), "['a1', 'b2']");
        assert_eq!(ev(&mut e, &mut s, "d.keys()\n"), "['a', 'b']");
        ev(&mut e, &mut s, "var l = [1, 2, 3]\nvar c = l.copy()\nc.push(4)\n");
        assert_eq!(ev(&mut e, &mut s, "l\n"), "[1, 2, 3]");
        assert_eq!(ev(&mut e, &mut s, "c\n"), "[1, 2, 3, 4]");
        // an undefined name is a compile error, but a name lost from the session traps clearly
        ev(&mut e, &mut s, "func g(a):\n    return a\nfunc h():\n    return g(1)\n");
        assert_eq!(ev(&mut e, &mut s, "h()\n"), "1");
        ev(&mut e, &mut s, "var g = 0\n");
        let m = runtime_err(&mut e, &mut s, "h()\n");
        assert!(m.contains("not a function"), "{m}");
    });
}

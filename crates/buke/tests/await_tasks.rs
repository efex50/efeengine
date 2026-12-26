//! Tests for `await` syntax, `spawn_task` intrinsic, fixed-point effect analysis (§8.1-§8.2),
//! REPL rejections, local narrowing across `await`, `$task` dispatcher emission and debug info.

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

use buke::ast::StmtKind;
use buke::parser::parse;
use buke::{CompileOptions, ReplCompiler, ReplHost, SessionEnv, check_session, check_source, compile, compile_standalone, compile_with};
use efevm::{ApiIndex, ApiType, HostFn, HostRegistry};

fn task_api() -> ApiIndex {
    let mut r = HostRegistry::<()>::new();
    r.define_namespace("engine.time", 1, "engine", "time").unwrap();
    r.register(HostFn::new("engine.time", "delta").doc("delta").result("dt", ApiType::F32), |_, _, _| Ok(efevm::HostOk::Continue)).unwrap();
    r.define_namespace("std.time", 1, "std", "std time").unwrap();
    r.register(HostFn::new("std.time", "now_ms").doc("now").result("ms", ApiType::I64), |_, _, _| Ok(efevm::HostOk::Continue)).unwrap();
    r.define_namespace("buke", 1, "buke", "buke").unwrap();
    for d in buke::abi::HOST_FUNCS {
        let mut h = HostFn::new("buke", d.name).doc("buke");
        for (i, p) in d.params.iter().enumerate() {
            let ty = match p {
                efevm::ValType::I32 => ApiType::I32,
                efevm::ValType::I64 => ApiType::I64,
                efevm::ValType::F32 => ApiType::F32,
                efevm::ValType::F64 => ApiType::F64,
            };
            h = h.param(format!("p{i}"), ty);
        }
        for (i, res) in d.results.iter().enumerate() {
            let ty = match res {
                efevm::ValType::I32 => ApiType::I32,
                efevm::ValType::I64 => ApiType::I64,
                efevm::ValType::F32 => ApiType::F32,
                efevm::ValType::F64 => ApiType::F64,
            };
            h = h.result(format!("r{i}"), ty);
        }
        r.register(h, |_, _, _| Ok(efevm::HostOk::Continue)).unwrap();
    }
    r.index()
}

fn err_text(src: &str) -> String {
    let api = task_api();
    match check_source(src, &api) {
        Ok(_) => panic!("expected compile error for:\n{src}"),
        Err(e) => e.to_string(),
    }
}

fn mod_err_text(src: &str) -> String {
    let api = task_api();
    match compile_with(src, "m.buke", &api, &CompileOptions { mod_id: Some("m".into()) }) {
        Ok(_) => panic!("expected compile error for:\n{src}"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn await_transitive_restriction() {
    // Multi-hop transitive await from `init`.
    let e = err_text(
        r#"
func leaf():
    await next_frame()

func mid():
    leaf()

func init():
    mid()
"#,
    );
    assert!(e.contains("not allowed in `init`") && e.contains("init -> mid -> leaf -> await"), "{e}");

    // Transitive await from `frame`.
    let e = err_text(
        r#"
from engine import time
func sleep_helper():
    await time.sleep(0.1)

func frame(dt: float):
    sleep_helper()
"#,
    );
    assert!(e.contains("not allowed in `frame`") && e.contains("frame -> sleep_helper -> await"), "{e}");

    // Transitive await from top-level initialization.
    let e = err_text(
        r#"
func w():
    await next_frame()

w()
"#,
    );
    assert!(e.contains("top-level") && e.contains("<top-level> -> w -> await"), "{e}");

    // Virtual override: Base.m is clean, Sub.m awaits, init calls through Base receiver.
    let e = err_text(
        r#"
class Base:
    func act():
        pass

class Sub(Base):
    func act():
        await next_frame()

func trigger(b: Base):
    b.act()

func init():
    var s := Sub()
    trigger(s)
"#,
    );
    assert!(e.contains("not allowed in `init`") && e.contains("Sub.act") && e.contains("await"), "{e}");

    // Exact constructor receiver `Base().act()` only dispatches to `Base.act` (allowed).
    let api = task_api();
    check_source(
        r#"
class Base:
    func act():
        pass

class Sub(Base):
    func act():
        await next_frame()

func init():
    Base().act()
"#,
        &api,
    )
    .expect("exact Base() call cannot hit Sub.act");

    // Constructor (`Class.init`) forbids both await and spawn_task transitively.
    let e = err_text(
        r#"
func helper():
    await next_frame()

class A:
    func init():
        helper()
"#,
    );
    assert!(e.contains("constructor `A.init`") && e.contains("A.init -> helper -> await"), "{e}");

    let e = err_text(
        r#"
func worker():
    pass

func helper():
    spawn_task(worker)

class B:
    func init():
        helper()
"#,
    );
    assert!(e.contains("constructor `B.init`") && e.contains("B.init -> helper -> spawn_task"), "{e}");

    // `super.init()` transitive restriction.
    let e = err_text(
        r#"
func sp():
    spawn_task(fn(): pass)

class Parent:
    func init():
        sp()

class Child(Parent):
    func init():
        super.init()
"#,
    );
    assert!(e.contains("Parent.init -> sp -> spawn_task"), "{e}");

    // Field initializer forbids await and spawn_task transitively.
    let e = err_text(
        r#"
func make_val() -> int:
    await next_frame()
    return 1

class C:
    var x: int = make_val()
"#,
    );
    assert!(e.contains("field initializer `C.x`") && e.contains("C.x -> make_val -> await"), "{e}");

    let e = err_text(
        r#"
func sp() -> int:
    spawn_task(fn(): pass)
    return 1

class D:
    var x: int = sp()
"#,
    );
    assert!(e.contains("field initializer `D.x`") && e.contains("D.x -> sp -> spawn_task"), "{e}");

    // `@provide` forbids both await and spawn_task transitively.
    let e = mod_err_text(
        r#"
func w():
    await next_frame()

func bridge():
    w()

@provide
func api_wait():
    bridge()
"#,
    );
    assert!(e.contains("@provide func api_wait") && e.contains("api_wait -> bridge -> w -> await"), "{e}");

    let e = mod_err_text(
        r#"
func sp():
    spawn_task(fn(): pass)

@provide
func api_spawn():
    sp()
"#,
    );
    assert!(e.contains("@provide func api_spawn") && e.contains("api_spawn -> sp -> spawn_task"), "{e}");

    // `@script.ready` and `@script.update` forbid await transitively, allow spawn_task.
    let e = err_text(
        r#"
func w():
    await next_frame()

@script
class BadReady:
    func ready(e: Entity):
        w()
"#,
    );
    assert!(e.contains("BadReady.ready") && e.contains("w -> await"), "{e}");

    let e = err_text(
        r#"
func w():
    await next_frame()

@script
class BadUpdate:
    func update(e: Entity, dt: float):
        w()
"#,
    );
    assert!(e.contains("BadUpdate.update") && e.contains("w -> await"), "{e}");

    // Prelude callbacks forbid await and spawn_task transitively (`map`, `filter`, `sorted`, `list.sort`).
    for call in ["map(bad, [1])", "filter(bad, [1])", "sorted([1, 2], key=bad)", "var xs := [1, 2]\n    xs.sort(key=bad)"] {
        let src = format!(
            r#"
func w():
    await next_frame()

func bad(x):
    w()
    return x

func main():
    {call}
"#
        );
        let e = err_text(&src);
        assert!(e.contains("prelude callback") && e.contains("bad -> w -> await"), "case `{call}`: {e}");
    }

    let e = err_text(
        r#"
func bad(x):
    spawn_task(fn(): pass)
    return x

func main():
    map(bad, [1])
"#,
    );
    assert!(e.contains("prelude callback") && e.contains("bad -> spawn_task"), "{e}");

    // Mutual recursion terminates cleanly and still diagnoses the shortest chain.
    let e = err_text(
        r#"
func a():
    b()

func b():
    a()
    await next_frame()

func init():
    a()
"#,
    );
    assert!(e.contains("init -> a -> b -> await"), "{e}");

    // Nested local `func` called directly from `init` propagates its effect.
    let e = err_text(
        r#"
func outer():
    func inner():
        await next_frame()
    inner()

func init():
    outer()
"#,
    );
    assert!(e.contains("init -> outer -> inner -> await"), "{e}");

    // Defining a closure that awaits and passing it to `spawn_task` from `init`/`ready`/`update` IS allowed.
    check_source(
        r#"
from engine import time
func init():
    var f := fn():
        await time.sleep(0.1)
        await next_frame()
        await time.next_frame()
    spawn_task(f)

@script
class OkScript:
    func ready(e: Entity):
        var f := fn():
            await next_frame()
        spawn_task(f)
    func update(e: Entity, dt: float):
        var f := fn():
            await time.sleep(0.0)
        spawn_task(f)
"#,
        &api,
    )
    .expect("spawning an awaiting closure from init/ready/update must be allowed");
}

#[test]
fn await_syntax_errors_and_intrinsic_checks() {
    // `await` is a statement, never an expression.
    for bad in [
        "func f():\n    var x = await next_frame()\n",
        "func f():\n    return await next_frame()\n",
        "func f():\n    await\n",
        "func f():\n    print(await next_frame())\n",
    ] {
        let p = parse(bad);
        assert!(p.diagnostics.iter().any(|d| d.is_error()), "expected parse error for `{bad}`");
    }

    // Valid await parses as StmtKind::Await.
    let p = parse("func f():\n    await next_frame()\n");
    assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
    if let StmtKind::Func(f) = &p.program.stmts[0].kind {
        assert!(matches!(f.body.stmts[0].kind, StmtKind::Await(_)));
    } else {
        panic!("expected func");
    }

    // Unimported `time`, wrong targets, wrong arities, keyword args, missing `await`.
    assert!(err_text("func f():\n    await time.sleep(0.1)\n").contains("not imported"));
    assert!(err_text("func f():\n    await f()\n").contains("only supports"));
    assert!(err_text("from engine import time\nfunc f():\n    await time.delta()\n").contains("only supports"));
    assert!(err_text("from engine import time\nfunc f():\n    await time.sleep()\n").contains("takes 1 argument"));
    assert!(err_text("from engine import time\nfunc f():\n    await time.sleep(1.0, 2.0)\n").contains("takes 1 argument"));
    assert!(err_text("from engine import time\nfunc f():\n    await time.sleep(s=1.0)\n").contains("keyword"));
    assert!(err_text("from engine import time\nfunc f():\n    await time.sleep(\"1\")\n").contains("float"));
    assert!(err_text("func f():\n    await next_frame(1)\n").contains("takes 0"));
    assert!(err_text("from engine import time\nfunc f():\n    await time.next_frame(1)\n").contains("takes 0"));
    assert!(err_text("func f():\n    next_frame()\n").contains("must be called with `await`"));
    assert!(err_text("from engine import time\nfunc f():\n    time.sleep(0.1)\n").contains("must be called with `await`"));
    assert!(err_text("from engine import time\nfunc f():\n    time.next_frame()\n").contains("must be called with `await`"));

    // `spawn_task` argument validation and `null` return type.
    assert!(err_text("func f():\n    spawn_task()\n").contains("at least one"));
    assert!(err_text("func f():\n    spawn_task(42)\n").contains("callable"));
    assert!(err_text("func f():\n    spawn_task(null)\n").contains("callable"));
    assert!(err_text("func w():\n    pass\nfunc f():\n    spawn_task(w, x=1)\n").contains("keyword"));
    let api = task_api();
    check_source("func w():\n    pass\nfunc f():\n    var r := spawn_task(w)\n    var ok: bool = r == null\n", &api).unwrap();
}

#[test]
fn repl_rejects_await_and_spawn_task() {
    let api = task_api();
    let env = SessionEnv::new();
    let e1 = check_session("await next_frame()\n", &api, &env).unwrap_err().to_string();
    assert!(e1.contains("not supported in the REPL"), "{e1}");
    let e2 = check_session("spawn_task(fn(): pass)\n", &api, &env).unwrap_err().to_string();
    assert!(e2.contains("not supported in the REPL"), "{e2}");
    let e3 = check_session("next_frame()\n", &api, &env).unwrap_err().to_string();
    assert!(e3.contains("not supported in the REPL"), "{e3}");

    struct DummyHost;
    impl ReplHost for DummyHost {
        fn session_dict(&mut self) -> u64 {
            buke::abi::NULL
        }
        fn intern_str(&mut self, _s: &str) -> u64 {
            buke::abi::NULL
        }
    }
    let mut repl = ReplCompiler::new(&api);
    let r = repl.compile_input("await next_frame()\n", &mut DummyHost);
    assert!(r.is_err());
    assert!(repl.metadata().task_dispatcher.is_none());
}

#[test]
fn task_dispatcher_only_when_used_and_debug_metadata() {
    let api = task_api();

    // Non-task module: no `$task` dispatcher and no task imports.
    let plain = compile("func init():\n    print(1)\n", "plain.buke", &api).unwrap();
    assert_eq!(plain.metadata.task_dispatcher, None);
    assert!(
        !plain
            .module
            .data()
            .imports
            .iter()
            .any(|i| i.namespace == "buke" && matches!(i.name.as_str(), "task_spawn" | "sleep" | "next_frame" | "perm_push" | "perm_pop"))
    );

    // Task-using module: `$task` emitted, validated, marked synthetic; `await` has statement hit.
    let src = r#"
from std import time
func worker():
    await time.sleep(0.1)
    await next_frame()

func main():
    spawn_task(worker)
"#;
    let c = compile_standalone(src, "task.buke", &api).unwrap();
    let disp = c.metadata.task_dispatcher.expect("expected $task dispatcher");
    c.metadata.validate_for_module(&c.module).unwrap();
    assert!(c.module.export_func("$task").is_none(), "$task must not be exported");

    let task_dbg = c.debug.functions.iter().find(|f| f.func == disp).expect("missing $task debug record");
    assert_eq!(task_dbg.name, "$task");
    assert!(task_dbg.synthetic, "$task must be synthetic");

    let worker_dbg = c.debug.functions.iter().find(|f| f.name == "worker").expect("missing worker debug record");
    assert!(worker_dbg.stmts.iter().any(|s| s.line == 4), "missing stmt hit for `await time.sleep`: {:?}", worker_dbg.stmts);
    assert!(worker_dbg.stmts.iter().any(|s| s.line == 5), "missing stmt hit for `await next_frame`: {:?}", worker_dbg.stmts);
}

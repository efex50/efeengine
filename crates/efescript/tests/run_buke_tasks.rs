//! Integration and acceptance tests for P12 standalone cooperative task scheduling.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use efescript::prelude::CaptureHost;
use efescript::run_buke::{load_buke_source, run_buke, BukeEnv, BukeRunOptions};

const BIN: &str = env!("CARGO_BIN_EXE_efescript");

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("efescript_buke_tasks_{tag}_{}_{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).expect("create temp dir");
        TempDir(p)
    }

    fn write(&self, rel: &str, text: &str) -> PathBuf {
        let p = self.0.join(rel);
        std::fs::write(&p, text).expect("write temp file");
        p
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run_src(src: &str, opts: &BukeRunOptions) -> (efescript::run_v2::Outcome, String) {
    let prog = load_buke_source(src, "tasks.buke", None).unwrap_or_else(|e| panic!("compile failed:\n{e}\n{src}"));
    let cap = CaptureHost::shared();
    let mut env = BukeEnv::new(cap.clone(), &opts.limits);
    let outcome = run_buke(&prog, &mut env, opts);
    let out = cap.borrow().out_string();
    (outcome, out)
}

#[test]
fn sleep_zero_next_tick() {
    let src = r#"
from std import time

func child():
    print("c1")
    await time.sleep(0.0)
    print("c2")
    await time.sleep(-0.0)
    print("c3")

func main() -> int:
    spawn_task(child)
    print("m1")
    await time.sleep(0.0)
    print("m2")
    await time.next_frame()
    print("m3")
    await next_frame()
    print("m4")
    return 0
"#;
    let start = Instant::now();
    let (outcome, out) = run_src(src, &BukeRunOptions::default());
    assert_eq!(outcome.exit_code, 0, "err={:?} out={out}", outcome.error);
    let elapsed = start.elapsed();
    assert!(elapsed < Duration::from_millis(500), "sleep(0) should tick without stalling: {elapsed:?}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines, vec!["m1", "m2", "c1", "m3", "c2", "m4", "c3"]);

    // Positive real sleep waits until its monotonic deadline (no busy loop).
    let timed = r#"
from std import time

func main() -> int:
    var t0 := time.now_ms()
    await time.sleep(0.05)
    var dt := time.now_ms() - t0
    print(dt >= 40)
    return 0
"#;
    let t_start = Instant::now();
    let (outcome, out) = run_src(timed, &BukeRunOptions::default());
    let wall = t_start.elapsed();
    assert_eq!(outcome.exit_code, 0, "err={:?} out={out}", outcome.error);
    assert_eq!(out.trim(), "true");
    assert!(wall >= Duration::from_millis(40), "real clock did not wait: {wall:?}");
}

#[test]
fn standalone_task_exit() {
    // A spawned task calls `std.exit(7)` while `main` is sleeping 10s: cancels immediately with 7.
    let src = r#"
from std import time
import std

func stopper():
    gc_collect()
    std.exit(7)

func main() -> int:
    spawn_task(stopper)
    await time.sleep(10.0)
    print("unreachable")
    return 0
"#;
    let start = Instant::now();
    let (outcome, out) = run_src(src, &BukeRunOptions::default());
    assert_eq!(outcome.exit_code, 7, "err={:?}", outcome.error);
    assert!(outcome.error.is_none());
    assert_eq!(out, "");
    assert!(start.elapsed() < Duration::from_secs(2), "std.exit did not cancel 10s sleeper");

    // When no task calls `std.exit`, all spawned tasks finish before exiting with `main`'s code.
    let src2 = r#"
from std import time

func finisher(label: str):
    await next_frame()
    print(label)

func main() -> int:
    spawn_task(finisher, "after-main-1")
    spawn_task(finisher, "after-main-2")
    print("main-done")
    return 5
"#;
    let (outcome, out) = run_src(src2, &BukeRunOptions::default());
    assert_eq!(outcome.exit_code, 5, "err={:?}", outcome.error);
    assert_eq!(out.lines().collect::<Vec<_>>(), vec!["main-done", "after-main-1", "after-main-2"]);
}

#[test]
fn standalone_shared_budget_and_resumes_per_frame() {
    // Budget is shared across `main` and all spawned tasks.
    let spin = r#"
func burner():
    var i := 0
    while i < 10000:
        i += 1
        await next_frame()

func main() -> int:
    spawn_task(burner)
    spawn_task(burner)
    return 0
"#;
    let mut opts = BukeRunOptions::default();
    opts.limits.budget = 500;
    let (outcome, _) = run_src(spin, &opts);
    assert_eq!(outcome.exit_code, 3);
    assert!(outcome.error.unwrap_or_default().contains("budget exhausted"));

    // 40 spawned tasks exceed `max_resumes_per_frame = 32`, yet all 40 finish cleanly across ticks.
    let many = r#"
var done := 0

func bump():
    await next_frame()
    done += 1

func main() -> int:
    for i in 0..40:
        spawn_task(bump)
    for i in 0..5:
        await next_frame()
    print(done)
    return 0
"#;
    let (outcome, out) = run_src(many, &BukeRunOptions::default());
    assert_eq!(outcome.exit_code, 0, "err={:?}", outcome.error);
    assert_eq!(out.trim(), "40");
}

#[test]
fn standalone_runtime_perm_guards_and_narrowing() {
    // Dynamic wait inside constructor, field initializer and prelude callback traps at runtime.
    let cases = [
        (
            "ctor",
            r#"
func w():
    await next_frame()
class A:
    var cb: Any = null
    func init(f):
        f()
func main() -> int:
    var f: Any = w
    var a := A(f)
    return 0
"#,
            "await is not allowed",
        ),
        (
            "field_init",
            r#"
func w():
    await next_frame()
var gcb: Any = w
class B:
    var x: Any = gcb()
func main() -> int:
    var b := B()
    return 0
"#,
            "await is not allowed",
        ),
        (
            "prelude_map",
            r#"
func w(x):
    await next_frame()
    return x
func main() -> int:
    var f: Any = w
    map(f, [1])
    return 0
"#,
            "await is not allowed",
        ),
        (
            "prelude_sort_spawn",
            r#"
func sp(x):
    spawn_task(fn(): pass)
    return x
func main() -> int:
    var xs := [2, 1]
    var f: Any = sp
    xs.sort(key=f)
    return 0
"#,
            "spawn_task is not allowed",
        ),
    ];
    for (name, src, needle) in cases {
        let (outcome, _) = run_src(src, &BukeRunOptions::default());
        assert_eq!(outcome.exit_code, 3, "case {name}: {:?}", outcome.error);
        let err = outcome.error.unwrap_or_default();
        assert!(err.contains(needle), "case {name}: expected `{needle}` in `{err}`");
    }

    // After normal constructor & prelude calls return inside a task, BOTH await & spawn are restored.
    let restored = r#"
from std import time

class Ok:
    var n: int = 1
    func init(v: int):
        self.n = v

func dbl(x: int) -> int:
    return x * 2

func main() -> int:
    var o := Ok(3)
    var ys := map(dbl, [o.n])
    await next_frame()
    var f := fn():
        await time.sleep(0.0)
        print(ys[0])
    spawn_task(f)
    return 0
"#;
    let (outcome, out) = run_src(restored, &BukeRunOptions::default());
    assert_eq!(outcome.exit_code, 0, "err={:?}", outcome.error);
    assert_eq!(out.trim(), "6");

    // Local narrowing survives `await`; global and captured mutable vars observe changes across `await`.
    let narrow = r#"
class Box:
    var v: int
    func init(x: int):
        self.v = x

var g: Any = Box(1)

func main() -> int:
    var local_x: Any = Box(10)
    var cap: Any = Box(20)
    var mutator := fn():
        g = "changed"
        cap = "cap-changed"
    spawn_task(mutator)
    if local_x is Box and g is Box and cap is Box:
        await next_frame()
        await next_frame()
        print(local_x.v)
        print(g)
        print(cap)
    return 0
"#;
    let (outcome, out) = run_src(narrow, &BukeRunOptions::default());
    assert_eq!(outcome.exit_code, 0, "err={:?}", outcome.error);
    assert_eq!(out.lines().collect::<Vec<_>>(), vec!["10", "changed", "cap-changed"]);
}

#[test]
fn standalone_invalid_sleep_and_spawn_edge_cases() {
    for dur in ["-0.1", "z / z", "1.0 / z", "-1.0 / z", "1e308"] {
        let src = format!("from std import time\nfunc main() -> int:\n    var z := 0.0\n    await time.sleep({dur})\n    return 0\n");
        let (outcome, _) = run_src(&src, &BukeRunOptions::default());
        assert_eq!(outcome.exit_code, 3, "dur={dur}: {:?}", outcome.error);
        assert!(outcome.error.unwrap_or_default().contains("sleep"), "dur={dur}");
    }

    // Wrong arity / non-callable Any / default args / bound method / closure / CLI run.
    let bad_call = r#"
func need_two(a, b):
    print(a, b)
func main() -> int:
    spawn_task(need_two, 1)
    return 0
"#;
    let (outcome, _) = run_src(bad_call, &BukeRunOptions::default());
    assert_eq!(outcome.exit_code, 3);
    let err = outcome.error.unwrap_or_default();
    assert!(err.contains("argument") || err.contains("arity"), "got: {err}");

    let bad_null = "func main() -> int:\n    var f: Any = null\n    spawn_task(f)\n    return 0\n";
    let (outcome, _) = run_src(bad_null, &BukeRunOptions::default());
    assert_eq!(outcome.exit_code, 3);

    // Closures, bound methods, default parameters, Vec2 args, and polling alongside timer.
    let rich = r#"
from std import time

class Greeter:
    var tag: str
    func init(t: str):
        self.tag = t
    func say(p: Vec2, suffix: str = "!"):
        await next_frame()
        print(f"{self.tag}:{int(p.x)},{int(p.y)}{suffix}")

func main() -> int:
    var g := Greeter("hi")
    spawn_task(g.say, Vec2(3.0, 4.0))
    var done := false
    var timer_fn := fn():
        await time.sleep(0.04)
        done = true
        print("timer")
    spawn_task(timer_fn)
    var ticks := 0
    while not done:
        ticks += 1
        await next_frame()
    print(ticks >= 1)
    return 0
"#;
    let (outcome, out) = run_src(rich, &BukeRunOptions::default());
    assert_eq!(outcome.exit_code, 0, "err={:?} out={out}", outcome.error);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.first().copied(), Some("hi:3,4!"));
    assert!(lines.contains(&"timer"));
    assert_eq!(lines.last().copied(), Some("true"));

    // CLI binary executes standalone task script end to end.
    let dir = TempDir::new("cli");
    let script = dir.write(
        "t.buke",
        "from std import time\nfunc w():\n    await time.sleep(0.01)\n    print(\"cli-ok\")\nfunc main() -> int:\n    spawn_task(w)\n    return 0\n",
    );
    let out = Command::new(BIN).args(["run", script.to_str().unwrap()]).output().expect("run efescript");
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "cli-ok");

    // Standalone program with NO `main()` spawning a task from top level.
    let no_main = "func w():\n    await next_frame()\n    print(\"top-spawned\")\nspawn_task(w)\n";
    let (outcome, out) = run_src(no_main, &BukeRunOptions::default());
    assert_eq!(outcome.exit_code, 0, "err={:?}", outcome.error);
    assert_eq!(out.trim(), "top-spawned");

    // Standalone `main` with a default parameter that awaits and returns its parameter.
    let def_main = "func main(x: int = 9) -> int:\n    await next_frame()\n    return x\n";
    let (outcome, _) = run_src(def_main, &BukeRunOptions::default());
    assert_eq!(outcome.exit_code, 9, "err={:?}", outcome.error);

    // Closure mutating a local before `await` disables narrowing for that local.
    let mut_cap_narrow = r#"
class Box:
    var v: int
    func init(x: int):
        self.v = x

func main() -> int:
    var x: Any = Box(1)
    var m := fn():
        x = "mutated"
    spawn_task(m)
    if x is Box:
        await next_frame()
        await next_frame()
        print(x)
    return 0
"#;
    let (outcome, out) = run_src(mut_cap_narrow, &BukeRunOptions::default());
    assert_eq!(outcome.exit_code, 0, "err={:?}", outcome.error);
    assert_eq!(out.trim(), "mutated");

    // Defining an awaiting closure inside a field initializer is allowed and callable later in a task.
    let field_closure = r#"
class Holder:
    var cb: Callable = fn(): await next_frame()
func main() -> int:
    var h := Holder()
    h.cb()
    print("field-cb-ok")
    return 0
"#;
    let (outcome, out) = run_src(field_closure, &BukeRunOptions::default());
    assert_eq!(outcome.exit_code, 0, "err={:?}", outcome.error);
    assert_eq!(out.trim(), "field-cb-ok");
}

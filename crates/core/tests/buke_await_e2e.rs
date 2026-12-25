//! End-to-end engine tests for P12 (`await` / `spawn_task` compiled from Buke source):
//! `dynamic_wait_in_provide_traps`, `jit_wait_resume_parity`, `jit_indirect_gc_parity`, and
//! `@script` ready/update tasks with forced GC, closures, bound methods and task traps.
#![cfg(feature = "buke")]

#[cfg(feature = "efa")]
use efeengine_core::cache::{CacheConfig, CacheDir};
#[cfg(feature = "efa")]
use efeengine_core::efa::asm::MemSource;
#[cfg(feature = "efa")]
use efeengine_core::mods::{Grant, LoadInput, ModRequest};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{JitConfig, LogLevel, ScriptBackend};

const DT: f64 = 1.0 / 60.0;

fn engine(backend: ScriptBackend) -> Engine {
    let mut e = Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).expect("headless engine");
    e.scripting_mut().set_backend(backend, JitConfig::default());
    e
}

fn both(mut f: impl FnMut(ScriptBackend)) {
    f(ScriptBackend::Interpreter);
    #[cfg(feature = "jit")]
    f(ScriptBackend::Jit);
}

fn infos(e: &Engine) -> Vec<String> {
    e.scripting().log_lines().filter(|l| l.level == LogLevel::Info).map(|l| l.text.clone()).collect()
}

fn errors(e: &Engine) -> Vec<String> {
    e.scripting().log_lines().filter(|l| l.level == LogLevel::Error).map(|l| l.text.clone()).collect()
}

#[cfg(feature = "efa")]
fn mod_engine(backend: ScriptBackend) -> Engine {
    let cfg =
        EngineConfig { fixed_dt: DT, script_cache: CacheConfig { disk: CacheDir::Off, ..Default::default() }, ..EngineConfig::headless() };
    let mut e = Engine::with_config(cfg).expect("headless engine");
    e.scripting_mut().set_backend(backend, JitConfig::default());
    e.set_mod_policy(|r: &ModRequest<'_>| {
        Ok(Grant { namespaces: r.manifest.permissions.namespaces.clone(), budget: 50_000_000, ..Default::default() })
    });
    e
}

#[cfg(feature = "efa")]
fn buke_mod(id: &str, deps: &[&str], perms: &[&str], main: &str) -> MemSource {
    let mut toml = format!("[mod]\nid = \"{id}\"\nversion = \"1.0.0\"\n");
    if !deps.is_empty() {
        toml.push_str("\n[dependencies]\n");
        for d in deps {
            toml.push_str(&format!("{d} = \"^1\"\n"));
        }
    }
    if !perms.is_empty() {
        let list: Vec<String> = perms.iter().map(|p| format!("\"{p}\"")).collect();
        toml.push_str(&format!("\n[permissions]\nnamespaces = [{}]\n", list.join(", ")));
    }
    toml.push_str("\n[build]\nentry = \"src/main.buke\"\n");
    MemSource::new().with("mod.toml", &toml).with("src/main.buke", main)
}

#[cfg(feature = "efa")]
#[test]
fn dynamic_wait_in_provide_traps() {
    both(|backend| {
        let mut e = mod_engine(backend);
        let provider_src = r"
from engine import time

func do_wait():
    await next_frame()

func do_spawn():
    spawn_task(fn(): pass)

@provide
func call_dynamic(kind: int, buf: bytes) -> int:
    buf[0] = 99
    var f: Any = do_wait
    if kind == 1:
        f = do_spawn
    f()
    return 1
";
        let caller_src = r#"
from prov import call_dynamic

func init():
    var b := bytes(4)
    b[0] = 7
    call_dynamic(0, b)
    print("unreachable")

func frame(dt: float):
    var b := bytes(4)
    b[0] = 7
    call_dynamic(1, b)
    print("unreachable2")
"#;
        let prov = buke_mod("prov", &[], &["engine.time"], provider_src);
        let caller = buke_mod("caller", &["prov"], &[], caller_src);
        e.load_input(LoadInput::Folder { label: "prov", files: &prov, assets: &[] }).expect("load prov");
        e.load_input(LoadInput::Folder { label: "caller", files: &caller, assets: &[] }).expect("load caller");

        e.run_frames(2, DT);
        let errs = errors(&e);
        assert!(errs.iter().any(|l| l.contains("await is not allowed")), "missing dynamic await trap: {errs:?}");
        assert!(errs.iter().any(|l| l.contains("spawn_task is not allowed")), "missing dynamic spawn trap: {errs:?}");
        assert!(infos(&e).is_empty(), "provider trap should abort caller: {:?}", infos(&e));
    });
}

#[test]
fn script_tasks_gc_closures_and_traps() {
    both(|backend| {
        let mut e = engine(backend);
        let src = r#"
from engine import world, script, time

class Worker:
    var label: str
    func init(l: str):
        self.label = l
    func run(n: int):
        var kept := f"{self.label}:{n}"
        await next_frame()
        gc_collect()
        await time.sleep(0.03)
        print(kept)

func rec_hold(tag: str, depth: int):
    var only_here := f"{tag}@{depth}"
    if depth == 0:
        await next_frame()
        await next_frame()
    else:
        rec_hold(tag, depth - 1)
    print(only_here)

func boom():
    await next_frame()
    var f: Any = 123
    f()

@script
class Spawner:
    var ticks: int = 0
    func ready(e: Entity):
        var w := Worker("bound")
        spawn_task(w.run, 7)
        var captured := "closure-ok"
        var cf := fn():
            await next_frame()
            gc_collect()
            await next_frame()
            print(captured)
        spawn_task(cf)
        spawn_task(rec_hold, "R", 2)
        spawn_task(boom)
    func update(e: Entity, dt: float):
        self.ticks += 1
        if self.ticks == 2:
            var uf := fn():
                await next_frame()
                print("from-update")
            spawn_task(uf)

func init():
    var ent := world.spawn()
    script.attach(ent, "Spawner")

func frame(dt: float):
    # Force repeated collections while tasks are waiting and queued.
    var _junk := f"junk-{time.frame()}"
    gc_collect()
"#;
        let id = e.scripting_mut().load_buke("tasks_e2e", src).unwrap_or_else(|err| panic!("{err}"));
        if backend == ScriptBackend::Jit && cfg!(feature = "jit") {
            assert!(e.scripting().runs_on_jit(id));
        }
        e.run_frames(8, DT);
        let out = infos(&e);
        let errs = errors(&e);
        assert!(out.contains(&"[tasks_e2e] bound:7".to_string()), "{out:?}");
        assert!(out.contains(&"[tasks_e2e] closure-ok".to_string()), "{out:?}");
        assert!(out.contains(&"[tasks_e2e] R@0".to_string()), "{out:?}");
        assert!(out.contains(&"[tasks_e2e] R@1".to_string()), "{out:?}");
        assert!(out.contains(&"[tasks_e2e] R@2".to_string()), "{out:?}");
        assert!(out.contains(&"[tasks_e2e] from-update".to_string()), "{out:?}");
        assert!(errs.iter().any(|l| l.contains("not a function")), "expected trapped task error: {errs:?}");

        // Despawn cancels still-waiting script-owned tasks.
        let mut e2 = engine(backend);
        let cancel_src = r#"
from engine import world, script, time

var target: Entity

@script
class Temp:
    func ready(e: Entity):
        target = e
        var cf := fn():
            await time.sleep(0.05)
            print("should-not-run")
        spawn_task(cf)

func init():
    var ent := world.spawn()
    script.attach(ent, "Temp")

func frame(dt: float):
    if time.frame() == 2:
        world.despawn(target)
"#;
        e2.scripting_mut().load_buke("cancel", cancel_src).unwrap_or_else(|err| panic!("{err}"));
        e2.run_frames(8, DT);
        assert!(infos(&e2).is_empty(), "despawned script task ran: {:?}", infos(&e2));

        // Dynamic `await` in `init`, `frame`, `@script.ready` and `@script.update` traps at runtime,
        // while dynamic `spawn_task` in `init`/`ready`/`update` succeeds and leaves perm restored.
        let mut e3 = engine(backend);
        let entry_perm_src = r#"
from engine import world, script, time

func waiter():
    await next_frame()

func spawner(tag: str):
    var worker := fn():
        await next_frame()
        print(f"dyn-spawn:{tag}")
    spawn_task(worker)

@script
class DynPerm:
    var step: int = 0
    func ready(e: Entity):
        var s: Any = spawner
        s("ready")
        var w: Any = waiter
        w()
    func update(e: Entity, dt: float):
        self.step += 1
        if self.step == 1:
            var w: Any = waiter
            w()

func init():
    var s: Any = spawner
    s("init")
    var w: Any = waiter
    w()
"#;
        e3.scripting_mut().load_buke("entry_perm", entry_perm_src).unwrap_or_else(|err| panic!("{err}"));
        let mut e4 = engine(backend);
        let attach_src = r#"
from engine import world, script, time

func waiter():
    await next_frame()

func spawner(tag: str):
    var worker := fn():
        await next_frame()
        print(f"dyn-spawn:{tag}")
    spawn_task(worker)

@script
class DynPerm:
    var step: int = 0
    func ready(e: Entity):
        var s: Any = spawner
        s("ready")
        var w: Any = waiter
        w()
    func update(e: Entity, dt: float):
        self.step += 1
        if self.step == 1:
            var w: Any = waiter
            w()

func init():
    var ent := world.spawn()
    script.attach(ent, "DynPerm")
"#;
        e4.scripting_mut().load_buke("entry_perm2", attach_src).unwrap_or_else(|err| panic!("{err}"));
        e3.run_frames(3, DT);
        assert!(errors(&e3).iter().any(|l| l.contains("await is not allowed")), "{:?}", errors(&e3));
        assert!(infos(&e3).contains(&"[entry_perm] dyn-spawn:init".to_string()), "{:?}", infos(&e3));
        e4.run_frames(3, DT);
        assert!(errors(&e4).iter().any(|l| l.contains("await is not allowed")), "{:?}", errors(&e4));
    });
}

fn run_parity(src: &str, frames: usize) -> (Vec<String>, Vec<String>) {
    let run_one = |backend: ScriptBackend| {
        let mut e = engine(backend);
        let id = e.scripting_mut().load_buke("parity", src).unwrap_or_else(|err| panic!("{err}"));
        if backend == ScriptBackend::Jit && cfg!(feature = "jit") {
            assert!(e.scripting().runs_on_jit(id));
        }
        e.run_frames(frames, DT);
        (infos(&e), errors(&e))
    };
    let interp = run_one(ScriptBackend::Interpreter);
    #[cfg(feature = "jit")]
    {
        let jit = run_one(ScriptBackend::Jit);
        assert_eq!(jit, interp, "JIT diverged from interpreter");
    }
    interp
}

#[test]
fn jit_wait_resume_parity() {
    let src = r#"
from engine import time

class Holder:
    var name: str
    func init(n: str):
        self.name = n
    func work(p: Vec2, k: int):
        var xs := [k, k + 1]
        var d := {"k": self.name}
        var b := true
        await next_frame()
        gc_collect()
        var dk: str = d["k"]
        var s := f"{dk}:{int(p.x)},{int(p.y)}:{xs[0] + xs[1]}:{b}"
        await time.sleep(0.03)
        print(s)
        await time.next_frame()
        print(f"done:{self.name}")

func init():
    var h1 := Holder("A")
    var h2 := Holder("B")
    spawn_task(h1.work, Vec2(1.0, 2.0), 10)
    var cf := fn():
        var v := 42
        await time.sleep(0.0)
        gc_collect()
        print(f"c:{v}")
        await time.sleep(0.02)
        h2.work(Vec2(3.0, 4.0), 20)
    spawn_task(cf)
"#;
    let (out, errs) = run_parity(src, 10);
    assert!(errs.is_empty(), "{errs:?}");
    assert_eq!(out, vec!["[parity] c:42", "[parity] A:1,2:21:true", "[parity] done:A", "[parity] B:3,4:41:true", "[parity] done:B",]);
}

#[test]
fn jit_indirect_gc_parity() {
    let src = r#"
class Base:
    var tag: str
    func init(t: str):
        self.tag = t
    func call_me(x: int) -> str:
        gc_collect()
        return f"base:{self.tag}:{x}"

class Sub(Base):
    func call_me(x: int) -> str:
        var s := super.call_me(x)
        gc_collect()
        return f"sub({s})"

func make_adder(base: int):
    return fn(x: int) -> int:
        gc_collect()
        var t := f"{base}+{x}"
        return base + x + len(t) - len(t)

func run_indirect():
    var b: Base = Sub("Z")
    var f := make_adder(5)
    var mapper := fn(x: int) -> int:
        gc_collect()
        return f(x)
    var xs := map(mapper, [1, 2, 3])
    var keyfn := fn(x: int) -> int:
        gc_collect()
        return x
    var ys := sorted([30, 10, 20], key=keyfn)
    await next_frame()
    print(b.call_me(ys[0]))
    print(f"{xs[0]},{xs[1]},{xs[2]}")

func init():
    spawn_task(run_indirect)
"#;
    let (out, errs) = run_parity(src, 6);
    assert!(errs.is_empty(), "{errs:?}");
    assert_eq!(out, vec!["[parity] sub(base:Z:10)", "[parity] 6,7,8"]);
}

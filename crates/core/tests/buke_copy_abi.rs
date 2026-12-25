//! End-to-end tests for P9 cross-module copy ABI and `bytes` across Interpreter and JIT.
#![cfg(all(feature = "buke", feature = "efa"))]

use std::collections::BTreeMap;

use efeengine_core::cache::{CacheConfig, CacheDir};
use efeengine_core::efa::asm::MemSource;
use efeengine_core::efemod::{Manifest, Package, Version};
use efeengine_core::efevm::{ApiType, FuncType, Interface, ModuleBuilder, Op, Param, ValType};
use efeengine_core::mods::{Grant, LoadInput, ModRequest};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{JitConfig, LogLevel, ScriptBackend};

const DT: f64 = 1.0 / 60.0;

fn backends() -> Vec<ScriptBackend> {
    #[cfg(feature = "jit")]
    {
        vec![ScriptBackend::Interpreter, ScriptBackend::Jit]
    }
    #[cfg(not(feature = "jit"))]
    {
        vec![ScriptBackend::Interpreter]
    }
}

fn engine(backend: ScriptBackend) -> Engine {
    let cfg =
        EngineConfig { fixed_dt: DT, script_cache: CacheConfig { disk: CacheDir::Off, ..Default::default() }, ..EngineConfig::headless() };
    let mut e = Engine::with_config(cfg).expect("headless engine");
    e.scripting_mut().set_backend(backend, JitConfig::default());
    e.set_mod_policy(|r: &ModRequest<'_>| {
        Ok(Grant { namespaces: r.manifest.permissions.namespaces.clone(), budget: 50_000_000, ..Default::default() })
    });
    e
}

fn lines(e: &Engine) -> Vec<(LogLevel, String)> {
    e.scripting().log_lines().map(|l| (l.level, l.text.clone())).collect()
}

fn infos(e: &Engine, prefix: &str) -> Vec<String> {
    lines(e).into_iter().filter(|l| l.0 == LogLevel::Info && l.1.starts_with(prefix)).map(|l| l.1).collect()
}

fn errors(e: &Engine) -> Vec<String> {
    lines(e).into_iter().filter(|l| l.0 == LogLevel::Error).map(|l| l.1).collect()
}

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

fn efa_mod(id: &str, deps: &[&str], perms: &[&str], main: &str) -> MemSource {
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
    toml.push_str("\n[build]\nentry = \"src/main.efa\"\n");
    MemSource::new().with("mod.toml", &toml).with("src/main.efa", main)
}

fn load_two(backend: ScriptBackend, lib: &MemSource, app: &MemSource) -> Engine {
    let mut e = engine(backend);
    e.load_input(LoadInput::Folder { label: "lib", files: lib, assets: &[] }).expect("load lib");
    e.load_input(LoadInput::Folder { label: "app", files: app, assets: &[] }).expect("load app");
    e
}

#[test]
fn provide_bytes_copyback() {
    let lib_src = "\
@provide
func mutate(buf: bytes) -> int:
    if len(buf) > 0:
        buf[0] = 65
        buf[-1] = 90
    return len(buf)

@provide
func make_bytes(tag: int) -> bytes:
    var out: bytes = bytes(3)
    out[0] = tag
    out[1] = tag + 1
    out[2] = tag + 2
    return out
";
    let app_src = "\
from lib import mutate, make_bytes

var ran := false

func frame(dt: float):
    if not ran:
        ran = true
        var b: bytes = bytes(\"abcde\")
        var n := mutate(b)
        print(f\"{n}:{str(b)}:{b[0]}:{b[-1]}\")
        var r: bytes = make_bytes(48)
        print(f\"{len(r)}:{str(r)}\")
        var empty: bytes = bytes(0)
        print(f\"{mutate(empty)}:{len(empty)}\")
";
    let lib = buke_mod("lib", &[], &[], lib_src);
    let app = buke_mod("app", &["lib"], &[], app_src);
    for backend in backends() {
        let mut e = load_two(backend, &lib, &app);
        e.run_frames(2, DT);
        assert_eq!(errors(&e), Vec::<String>::new(), "{backend:?}: {:?}", lines(&e));
        assert_eq!(infos(&e, "[app]"), ["[app] 5:AbcdZ:65:90", "[app] 3:012", "[app] 0:0"], "{backend:?}");
    }
}

#[test]
fn provide_struct_result() {
    let lib_src = "\
@event
class Pair:
    a: i32
    b: f32

@provide
func make_pair(a: i32, b: float) -> Pair:
    return Pair(a = a, b = b)

@provide
func take_pair(p: Pair) -> int:
    p.a = 999
    return p.a

@provide
func add_vec2(a: Vec2, b: Vec2) -> Vec2:
    return Vec2(a.x + b.x, a.y + b.y)

@provide
func echo_vec3(v: Vec3) -> Vec3:
    return v
";
    let app_src = "\
from lib import Pair, make_pair, take_pair, add_vec2, echo_vec3

var ran := false

func frame(dt: float):
    if not ran:
        ran = true
        var p: Pair = make_pair(7, 2.5)
        var changed := take_pair(p)
        print(f\"{p.a}:{p.b}:{changed}\")
        var v: Vec2 = add_vec2(Vec2(1.5, 2.0), Vec2(3.5, 4.0))
        print(f\"{v.x}:{v.y}\")
        var w: Vec3 = echo_vec3(Vec3(1.0, 2.0, 3.0))
        print(f\"{w.x}:{w.y}:{w.z}\")
";
    let lib = buke_mod("lib", &[], &[], lib_src);
    let app = buke_mod("app", &["lib"], &[], app_src);
    for backend in backends() {
        let mut e = load_two(backend, &lib, &app);
        e.run_frames(2, DT);
        assert_eq!(errors(&e), Vec::<String>::new(), "{backend:?}: {:?}", lines(&e));
        assert_eq!(infos(&e, "[app]"), ["[app] 7:2.5:999", "[app] 5.0:6.0", "[app] 1.0:2.0:3.0"], "{backend:?}");
    }
}

#[test]
fn provide_string_overflow() {
    let lib_src = "\
@provide
func big_str(n: int) -> str:
    var s := \"x\"
    for i in 0..n:
        s = s + s
    return s

@provide
func big_bytes(n: int) -> bytes:
    return bytes(n)

@provide
func echo_with_buf(pad: str) -> str:
    return \"hello\"
";
    let app_src = "\
from lib import big_str, big_bytes, echo_with_buf

var step := 0

func frame(dt: float):
    step += 1
    if step == 1:
        var s := big_str(12)
        print(len(s))
    elif step == 2:
        var b := big_bytes(3000)
        print(len(b))
    elif step == 3:
        var pad := \"a\"
        for i in 0..12:
            pad = pad + pad
        print(echo_with_buf(pad))
";
    let lib = buke_mod("lib", &[], &[], lib_src);
    let app = buke_mod("app", &["lib"], &[], app_src);
    for backend in backends() {
        let mut e = load_two(backend, &lib, &app);
        e.run_frames(3, DT);
        let errs = errors(&e);
        assert_eq!(errs.len(), 3, "{backend:?}: {:?}", lines(&e));
        assert!(errs[0].contains("length") || errs[0].contains("size") || errs[0].contains("bridge"), "{backend:?}: {}", errs[0]);
        assert!(errs[1].contains("length") || errs[1].contains("size") || errs[1].contains("bridge"), "{backend:?}: {}", errs[1]);
        assert!(errs[2].contains("bridge") || errs[2].contains("scratch"), "{backend:?}: {}", errs[2]);
        assert!(infos(&e, "[app]").is_empty(), "{backend:?}: {:?}", lines(&e));
    }
}

#[test]
fn nested_bridge_arguments() {
    let lib_src = "\
@provide
func label(n: int) -> str:
    return \"item-\" + str(n)

@provide
func join3(a: str, b: str, c: str) -> str:
    return a + \"|\" + b + \"|\" + c
";
    let app_src = "\
from lib import label, join3

var ran := false

func frame(dt: float):
    if not ran:
        ran = true
        print(join3(\"first\", label(2), label(3)))
        print(join3(label(1), \"mid\", join3(\"x\", label(4), \"y\")))
";
    let lib = buke_mod("lib", &[], &[], lib_src);
    let app = buke_mod("app", &["lib"], &[], app_src);
    for backend in backends() {
        let mut e = load_two(backend, &lib, &app);
        e.run_frames(2, DT);
        assert_eq!(errors(&e), Vec::<String>::new(), "{backend:?}: {:?}", lines(&e));
        assert_eq!(infos(&e, "[app]"), ["[app] first|item-2|item-3", "[app] item-1|mid|x|item-4|y"], "{backend:?}");
    }
}

#[test]
fn provide_trap_no_copyback() {
    let lib_src = "\
@provide
func mutate_then_trap(buf: bytes) -> int:
    buf[0] = 88
    buf[1] = 89
    var bad := buf[999]
    return bad

@provide
func mutate_and_ok(buf: bytes) -> str:
    buf[0] = 77
    return \"ok\"
";
    let app_src = "\
from lib import mutate_then_trap, mutate_and_ok

var buf: bytes = bytes(\"abcd\")
var step := 0

func frame(dt: float):
    step += 1
    if step == 1:
        var r := mutate_then_trap(buf)
        print(r)
    elif step == 2:
        print(f\"after_trap:{str(buf)}\")
        var s := mutate_and_ok(buf)
        print(f\"{s}:{str(buf)}\")
";
    let lib = buke_mod("lib", &[], &[], lib_src);
    let app = buke_mod("app", &["lib"], &[], app_src);
    for backend in backends() {
        let mut e = load_two(backend, &lib, &app);
        e.run_frames(2, DT);
        let errs = errors(&e);
        assert_eq!(errs.len(), 1, "{backend:?}: {:?}", lines(&e));
        assert!(errs[0].contains("out of range"), "{backend:?}: {}", errs[0]);
        assert_eq!(infos(&e, "[app]"), ["[app] after_trap:abcd", "[app] ok:Mbcd"], "{backend:?}");
    }
}

#[test]
fn efa_mod_calls_buke_provide_via_buffer_api() {
    let lib_src = "\
@event
class Stats:
    hp: i32
    speed: f32

@provide
func greet(who: str) -> str:
    return \"hi \" + who

@provide
func make_stats(hp: i32, speed: float) -> Stats:
    return Stats(hp = hp, speed = speed)
";
    let efa_src = "\
import lib.greet
import lib.make_stats
import engine.log.info

who db \"efe\"
out_s resb 64
out_st resb 8

export fn init() {
    reg l_out, written, hp, hp64
    const.i64 l_out, 64
    call lib.greet(who, who.len, out_s, l_out) -> written
    call engine.log.info(out_s, written)
    const.i32 hp, 42
    call lib.make_stats(hp, 1.5, out_st)
    i32.load hp, out_st, 0
    i64.extend_i32_s hp64, hp
    ret
}
";
    let lib = buke_mod("lib", &[], &[], lib_src);
    let app = efa_mod("app", &["lib"], &["engine.log"], efa_src);
    for backend in backends() {
        let mut e = load_two(backend, &lib, &app);
        e.run_frames(1, DT);
        assert_eq!(errors(&e), Vec::<String>::new(), "{backend:?}: {:?}", lines(&e));
        assert_eq!(infos(&e, "[app]"), ["[app] hi efe"], "{backend:?}");
    }
}

#[test]
fn old_b2_provider_with_low_scratch_still_works() {
    // Hand-built module mirroring a pre-P9 B2 provider with scratch at 0x0100 (1024 bytes).
    let mut mb = ModuleBuilder::new();
    mb.memory(1, Some(1));
    let mut fb = efeengine_core::efevm::FunctionBuilder::new(2);
    fb.set_nregs(3);
    fb.op3(Op::I64Add, 2, 0, 1);
    fb.ret(2);
    let fidx = mb.add_func(FuncType::new([ValType::I64, ValType::I64], [ValType::I64]), fb);
    let mut init_fb = efeengine_core::efevm::FunctionBuilder::new(0);
    init_fb.ret(0);
    let init_idx = mb.add_func(FuncType::new([], []), init_fb);
    mb.export_func("init", init_idx);
    mb.interface(Interface {
        scratch: Some((0x0100, 1024)),
        provides: vec![efeengine_core::efevm::Provide {
            name: "old_add".into(),
            func: fidx,
            doc: "Legacy add.".into(),
            params: vec![Param::new("a", ApiType::I64), Param::new("b", ApiType::I64)],
            results: vec![Param::new("value", ApiType::I64)],
        }],
        ..Default::default()
    });
    let module = mb.finish().expect("old module verifies");
    let manifest = Manifest::new("legacy", Version::new(1, 0, 0));
    let pkg = Package::write(&manifest, &module.encode(), &BTreeMap::new()).expect("pack");

    let app = buke_mod(
        "app",
        &["legacy"],
        &[],
        "from legacy import old_add\nvar ran := false\nfunc frame(dt: float):\n    if not ran:\n        ran = true\n        print(old_add(20, 22))\n",
    );
    let mut e = engine(ScriptBackend::Interpreter);
    e.load_input(LoadInput::Package { label: "legacy", bytes: &pkg }).expect("load legacy");
    e.load_input(LoadInput::Folder { label: "app", files: &app, assets: &[] }).expect("load app");
    e.run_frames(1, DT);
    assert_eq!(errors(&e), Vec::<String>::new(), "{:?}", lines(&e));
    assert_eq!(infos(&e, "[app]"), ["[app] 42"]);
}

#[test]
fn independent_mods_reuse_wire_vec_descriptors() {
    let m1 = buke_mod("m1", &[], &[], "@provide\nfunc id1(v: Vec2) -> Vec2:\n    return v\n");
    let m2 = buke_mod("m2", &[], &[], "@provide\nfunc id2(v: Vec2) -> Vec2:\n    return Vec2(v.x * 2.0, v.y * 2.0)\n");
    let app = buke_mod(
        "app",
        &["m1", "m2"],
        &[],
        "from m1 import id1\nfrom m2 import id2\nvar ran := false\nfunc frame(dt: float):\n    if not ran:\n        ran = true\n        var v := id2(id1(Vec2(3.0, 4.0)))\n        print(f\"{v.x}:{v.y}\")\n",
    );
    let mut e = engine(ScriptBackend::Interpreter);
    e.load_input(LoadInput::Folder { label: "m1", files: &m1, assets: &[] }).expect("load m1");
    e.load_input(LoadInput::Folder { label: "m2", files: &m2, assets: &[] }).expect("load m2");
    e.load_input(LoadInput::Folder { label: "app", files: &app, assets: &[] }).expect("load app");
    e.run_frames(1, DT);
    assert_eq!(errors(&e), Vec::<String>::new(), "{:?}", lines(&e));
    assert_eq!(infos(&e, "[app]"), ["[app] 6.0:8.0"]);
}

#[test]
fn struct_arguments_keep_the_callers_value() {
    let lib_src = "\
from engine import Transform

@provide
func shift(t: Transform, by: Vec2) -> float:
    t.position.x += by.x
    return t.position.x
";
    // `0.1` is not representable as the f32 the struct crosses with: the round trip must not
    // round the caller's own value. The argument can live in any kind of variable or field.
    let app_src = "\
from engine import world, Transform
from lib import shift

class Holder:
    var t: Transform = Transform(position = Vec2(0.1, 0.0))

var ran := false
var g: Transform = Transform(position = Vec2(0.1, 0.0))
var dyn_g: Any = Transform(position = Vec2(0.1, 0.0))

func frame(dt: float):
    if not ran:
        ran = true
        var by := Vec2(1.0, 0.0)
        var l := Transform(position = Vec2(0.1, 0.0))
        shift(l, by)
        print(l.position.x, by.x)
        shift(g, by)
        print(g.position.x)
        var d: Any = Transform(position = Vec2(0.1, 0.0))
        shift(d, by)
        print(d.position.x, d is Transform)
        shift(dyn_g, by)
        print(dyn_g.position.x, dyn_g is Transform)
        var h := Holder()
        shift(h.t, by)
        print(h.t.position.x)
        var e := world.spawn()
        world.insert(e, Transform(position = Vec2(2.0, 0.0)))
        var o := world.get(e, Transform)
        print(o == null)
";
    let lib = buke_mod("lib", &[], &[], lib_src);
    let app = buke_mod("app", &["lib"], &["engine.world"], app_src);
    for backend in backends() {
        let mut e = load_two(backend, &lib, &app);
        e.run_frames(2, DT);
        assert_eq!(errors(&e), Vec::<String>::new(), "{backend:?}: {:?}", lines(&e));
        assert_eq!(
            infos(&e, "[app]"),
            ["[app] 0.1 1.0", "[app] 0.1", "[app] 0.1 true", "[app] 0.1 true", "[app] 0.1", "[app] true"],
            "{backend:?}"
        );
    }
}

#[test]
fn struct_arguments_held_by_closures() {
    let lib_src = "\
@event
class Pair:
    a: i32
    b: f32

@provide
func total(p: Pair, v: Vec2) -> float:
    return p.a + p.b + v.x
";
    // The copy back into a captured variable goes through its cell, never over it.
    let app_src = "\
from lib import Pair, total

var ran := false

func frame(dt: float):
    if not ran:
        ran = true
        var p := Pair(a = 1, b = 0.1)
        var v := Vec2(2.0, 0.0)
        var bump = fn():
            p.a += 1
            v.x += 1.0
            return total(p, v)
        print(total(p, v) > 3.0, bump() > 5.0, total(p, v) > 5.0)
        p.a = 10
        print(bump() > 14.0, p.a, p.b, v.x)
";
    let lib = buke_mod("lib", &[], &[], lib_src);
    let app = buke_mod("app", &["lib"], &[], app_src);
    for backend in backends() {
        let mut e = load_two(backend, &lib, &app);
        e.run_frames(2, DT);
        assert_eq!(errors(&e), Vec::<String>::new(), "{backend:?}: {:?}", lines(&e));
        assert_eq!(infos(&e, "[app]"), ["[app] true true true", "[app] true 11 0.1 4.0"], "{backend:?}");
    }
}

//! Buke struct value types and the engine binder against the real engine: `world.*`,
//! `events.*`, `script.attach`, on the interpreter and (feature `jit`) on the JIT, plus the
//! console.
#![cfg(feature = "buke")]

use efeengine_core::efevm::{EventDesc, FieldDesc, Prim, StructDesc};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{JitConfig, LogLevel, ReplSession, ScriptBackend};

fn engine(backend: ScriptBackend) -> Engine {
    let mut e = Engine::with_config(EngineConfig { fixed_dt: 1.0 / 60.0, ..EngineConfig::headless() }).expect("headless engine");
    e.scripting_mut().set_backend(backend, JitConfig::default());
    // a game event with a payload struct, for the events round trip
    e.define_namespace("test", 1, "testgame", "Test events.").unwrap();
    let mut ping = StructDesc::new("Ping", 8, 4)
        .field(FieldDesc::new("n", 0, Prim::I32, 1))
        .field(FieldDesc::new("x", 4, Prim::F32, 1))
        .doc("A ping.");
    ping.owner = "testgame".into();
    e.register_struct(ping).unwrap();
    e.register_event(EventDesc::new("test", "ping").payload("Ping").doc("A ping with a number.")).unwrap();
    e
}

fn run(src: &str, frames: usize, backend: ScriptBackend) -> (Engine, Vec<(LogLevel, String)>) {
    let mut e = engine(backend);
    let id = e.scripting_mut().load_buke("game", src).unwrap_or_else(|err| panic!("{err}"));
    if backend == ScriptBackend::Jit && cfg!(feature = "jit") {
        assert!(e.scripting().runs_on_jit(id), "the module runs on the JIT");
    }
    e.run_frames(frames, 1.0 / 60.0);
    let lines = e.scripting().log_lines().map(|l| (l.level, l.text.clone())).collect();
    (e, lines)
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
fn spawn_insert_get_and_set_every_frame() {
    both(|b| {
        let src = "\
from engine import world, Transform, Velocity
var ent: Entity
func init():
    ent = world.spawn()
    world.insert(ent, Transform(position = Vec2(1.0, 2.0), scale = Vec2(1.0, 1.0)))
    world.insert(ent, Velocity(linear = Vec2(10.0, 0.0), angular = 0.5))

func frame(dt: float):
    var tr := world.get(ent, Transform)
    if tr == null:
        return
    tr.position.x += 1.0
    tr.rotation = tr.position.x * 2.0
    world.set(ent, tr)
    var v := world.get(ent, Velocity)
    if v != null:
        v.angular += 0.5
        world.set(ent, v)
";
        let (e, lines) = run(src, 5, b);
        assert_eq!(errors(&lines), Vec::<String>::new(), "{lines:?}");
        // the entity is alive from frame 2 on: 4 increments
        let mut q = e.world().query::<(&Transform, &Velocity)>();
        let (t, v) = q.iter().next().expect("the entity");
        // 4 increments by the script, plus whatever the engine's own velocity integration adds
        assert!((5.0..6.0).contains(&t.position.x), "{t:?}");
        assert_eq!(t.position.y, 2.0);
        assert_eq!(t.scale.x, 1.0);
        assert_eq!(v.linear.x, 10.0);
        assert_eq!(v.angular, 2.5);
    });
}

#[test]
fn query_has_remove_and_despawn() {
    both(|b| {
        let src = "\
from engine import world, Transform
var ents: List[Entity] = []
var step := 0
func init():
    for i in 0..3:
        var e := world.spawn()
        world.insert(e, Transform(position = Vec2(float(i), 0.0)))
        ents.push(e)

func frame(dt: float):
    step += 1
    if step == 2:
        print(len(world.query(Transform)))
        print(world.has(ents[0], Transform))
        world.remove(ents[0], Transform)
        world.despawn(ents[1])
        print(world.alive(ents[1]))
    if step == 3:
        print(len(world.query(Transform)))
        print(world.alive(ents[1]))
        print(world.has(ents[0], Transform))
        for e in world.query(Transform):
            print(world.get(e, Transform).position.x)
";
        let (_e, lines) = run(src, 3, b);
        assert_eq!(errors(&lines), Vec::<String>::new(), "{lines:?}");
        assert_eq!(infos(&lines), prefixed(&["3", "true", "true", "1", "false", "false", "2.0"]), "{lines:?}");
    });
}

#[test]
fn absent_component_reads_as_null_and_traps_on_use() {
    both(|b| {
        let src = "\
from engine import world, Transform
var ent: Entity
var step := 0
func init():
    ent = world.spawn()
func frame(dt: float):
    step += 1
    if step == 2:
        var t := world.get(ent, Transform)
        print(t == null)
        print(t.rotation)
        print(\"unreachable\")
";
        let (_e, lines) = run(src, 2, b);
        assert_eq!(infos(&lines), prefixed(&["true"]), "{lines:?}");
        let errs = errors(&lines);
        assert_eq!(errs.len(), 1, "{lines:?}");
        assert!(errs[0].contains("the struct is absent"), "{}", errs[0]);
    });
}

#[test]
fn events_round_trip_between_frames() {
    both(|b| {
        let src = "\
from engine import events, Ping
var step := 0
func frame(dt: float):
    step += 1
    if step == 1:
        events.send(Ping(n = 41, x = 0.5))
        print(events.count(Ping))
    if step == 2:
        print(events.count(Ping))
        for ev in events.read(Ping):
            print(ev.n + 1)
            print(ev.x)
    if step == 3:
        print(events.count(Ping))
";
        let (_e, lines) = run(src, 3, b);
        assert_eq!(errors(&lines), Vec::<String>::new(), "{lines:?}");
        assert_eq!(infos(&lines), prefixed(&["0", "1", "42", "0.5", "0"]), "{lines:?}");
    });
}

#[test]
fn script_attach_reports_a_missing_export() {
    both(|b| {
        let src = "\
from engine import world, script
var ent: Entity
var step := 0
func init():
    ent = world.spawn()
func frame(dt: float):
    step += 1
    if step == 2:
        print(script.attach(ent, \"Nope\"))
";
        let (_e, lines) = run(src, 2, b);
        assert_eq!(errors(&lines), Vec::<String>::new(), "{lines:?}");
        // 2: the module has no export `Nope`
        assert_eq!(infos(&lines), prefixed(&["2"]), "{lines:?}");
    });
}

#[test]
fn script_class_runs_over_several_frames() {
    both(|b| {
        let src = "\
from engine import world, script, Transform
var ent: Entity
var step := 0

@script
class Player:
    var n := 0
    var speed: float = 2.0

    func ready(e: Entity):
        print(\"ready\")

    func update(e: Entity, dt: float):
        self.n += 1
        print(self.n)
        var t := world.get(e, Transform)
        if t != null:
            t.position.x += self.speed
            world.set(e, t)

func init():
    ent = world.spawn()
    world.insert(ent, Transform())

func frame(dt: float):
    step += 1
    if step == 2:
        print(script.attach(ent, \"Player\"))
";
        let (e, lines) = run(src, 8, b);
        assert_eq!(errors(&lines), Vec::<String>::new(), "{lines:?}");
        let out = infos(&lines);
        assert_eq!(out[0], "[game] 0", "attach result: {out:?}");
        // `ready` once, then `update` every frame with the instance's own state
        assert_eq!(out[1], "[game] ready", "{out:?}");
        let updates = out.len() - 2;
        assert!(updates >= 3, "{out:?}");
        let expect: Vec<String> = (1..=updates).map(|i| format!("[game] {i}")).collect();
        assert_eq!(&out[2..], &expect[..], "the field persists between frames");
        let x = e.world().query::<&Transform>().iter().next().map(|t| t.position.x).expect("the entity");
        assert_eq!(x, 2.0 * updates as f32);
    });
}

#[test]
fn unknown_and_misused_names_are_compile_errors() {
    let mut e = engine(ScriptBackend::Interpreter);
    for (src, want) in [
        ("from engine import world, Nope\n", "neither a namespace nor a function"),
        ("from engine import world\nvar t := world.get(world.spawn(), Nope)\n", "unknown name `Nope`"),
        #[cfg(feature = "client")]
        (
            "from engine import world, Sprite\nfunc f(e: Entity):\n    world.insert(e, Sprite(layer = \"x\"))\n",
            "expected `int`, found `str`",
        ),
        (
            "from engine import world, Transform\nfunc f(e: Entity):\n    var t := world.get(e, Transform)\n    t.nope = 1\n",
            "has no field `nope`",
        ),
    ] {
        let err = e.scripting_mut().load_buke("bad", src).unwrap_err().to_string();
        assert!(err.contains(want), "{src}: {err}");
    }
}

#[test]
#[cfg(feature = "client")]
fn coin_dash_style_script_runs() {
    both(|b| {
        let src = "\
from engine import world, input, random, time, log, Transform, Sprite, Velocity

const SPEED := 120.0
var player: Entity
var coins: List[Entity] = []
var score := 0

func init():
    player = world.spawn()
    world.insert(player, Transform())
    world.insert(player, Sprite(0, size = Vec2(16.0, 16.0), layer = 4))
    world.insert(player, Velocity())
    for i in 0..4:
        var e := world.spawn()
        world.insert(e, Transform(position = Vec2(random.f32() * 300.0, random.f32() * 200.0)))
        world.insert(e, Sprite(0, size = Vec2(12.0, 12.0)))
        coins.push(e)

func frame(dt: float):
    var dir := Vec2(0.0, 0.0)
    if input.key_down(\"D\") or input.key_down(\"Right\"): dir.x += 1.0
    if input.key_down(\"A\") or input.key_down(\"Left\"):  dir.x -= 1.0
    var tr := world.get(player, Transform)
    if tr == null:
        return
    dir = Vec2(1.0, 1.0) - tr.position
    tr.position += dir.normalized() * SPEED * dt
    world.set(player, tr)
    var p := tr.position
    for c in coins.copy():
        if (world.get(c, Transform).position - p).length() < 1000.0:
            world.despawn(c)
            coins.remove(c)
            score += 1
    if coins.is_empty():
        log.info(\"done \" + str(score))
";
        let (_e, lines) = run(src, 4, b);
        assert_eq!(errors(&lines), Vec::<String>::new(), "{lines:?}");
        assert!(infos(&lines).iter().any(|l| l == "[game] done 4"), "{lines:?}");
    });
}

#[test]
#[cfg(feature = "client")]
fn buke_inserts_nine_slice_and_extracts_nine_parts() {
    both(|b| {
        let mut e = engine(b);
        let tex = e.textures_mut().add(efeengine_core::render::Image::solid(8, 8, [255; 4]));
        let src = format!(
            "\
from engine import world, Transform, Sprite, NineSlice2D
func init():
    var panel := world.spawn()
    world.insert(panel, Transform(scale = Vec2(1.0, 1.0)))
    world.insert(panel, Sprite(texture = {tid}, color = Vec4(1.0, 1.0, 1.0, 1.0), size = Vec2(32.0, 24.0), uv_max = Vec2(1.0, 1.0)))
    world.insert(panel, NineSlice2D(insets = Vec4(2.0, 2.0, 2.0, 2.0)))
",
            tid = tex.id
        );
        let id = e.scripting_mut().load_buke("nine", &src).unwrap_or_else(|err| panic!("{err}"));
        if b == ScriptBackend::Jit && cfg!(feature = "jit") {
            assert!(e.scripting().runs_on_jit(id), "the module runs on the JIT");
        }
        e.run_frames(2, 1.0 / 60.0);
        let lines: Vec<_> = e.scripting().log_lines().map(|l| (l.level, l.text.clone())).collect();
        assert_eq!(errors(&lines), Vec::<String>::new(), "{lines:?}");
        let mut q = e.world().query::<&NineSlice2D>();
        let ns = q.iter().next().expect("NineSlice2D inserted by Buke");
        assert_eq!(ns.insets, [2.0; 4]);
        assert_eq!(ns.scale, 0.0, "omitted scale is zero, treated as 1.0 at extract");
        assert_eq!(ns.repeat, 0);
        assert_eq!(ns.hollow, 0);
        assert_eq!(e.render_frame().d2.sprites.len(), 9);
    });
}

// ---- the console ----------------------------------------------------------------------------

#[test]
fn console_struct_locals_and_world_get() {
    for jit in [false, true] {
        let mut e = Engine::with_config(EngineConfig { fixed_dt: 1.0 / 60.0, ..EngineConfig::headless() }).expect("headless engine");
        let mut s = ReplSession::new();
        s.set_jit(jit);
        let ev =
            |e: &mut Engine, s: &mut ReplSession, src: &str| s.eval_engine(e, src).unwrap_or_else(|err| panic!("`{src}` failed: {err}"));
        ev(&mut e, &mut s, "var ent = world.spawn()\n");
        ev(&mut e, &mut s, "world.insert(ent, Transform(position = Vec2(3.0, 4.0)))\n");
        // the insert is applied after the eval's stage; the next input sees it
        assert_eq!(ev(&mut e, &mut s, "world.has(ent, Transform)\n"), "true");
        assert_eq!(ev(&mut e, &mut s, "world.get(ent, Transform).position.y\n"), "4.0");
        // a struct local inside a block
        ev(&mut e, &mut s, "if true:\n    var t := world.get(ent, Transform)\n    t.position.x += 1.0\n    world.set(ent, t)\n");
        assert_eq!(ev(&mut e, &mut s, "world.get(ent, Transform).position\n"), "Vec2(4.0, 4.0)");
        assert_eq!(ev(&mut e, &mut s, "world.get(ent, Velocity)\n"), "");
        let t = e.world().query::<&Transform>().iter().next().map(|t| t.position.x).expect("the entity");
        assert_eq!(t, 4.0);
    }
}

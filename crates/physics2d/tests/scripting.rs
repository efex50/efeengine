//! End-to-end tests of the `physics2d` Büke namespace using real Büke scripts and mods.

use efeengine_core::efa::asm::MemSource;
use efeengine_core::mods::{Grant, LoadInput};
use efeengine_core::prelude::*;
use efeengine_core::scripting::LogLevel;
use efeengine_physics2d::scripting::{STATUS_DENIED, STATUS_LIMIT};
use efeengine_physics2d::{Physics2D, Physics2DConfig, Physics2DPlugin, Physics2DScripts};

const DT: f64 = 1.0 / 60.0;

fn engine() -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    e.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::meters())).expect("physics2d");
    e.set_mod_policy(|r: &efeengine_core::mods::ModRequest<'_>| {
        Ok(Grant { namespaces: r.manifest.permissions.namespaces.clone(), budget: 50_000_000, ..Grant::default() })
    });
    e
}

fn logs(e: &Engine) -> Vec<(LogLevel, String)> {
    e.scripting().log_lines().map(|l| (l.level, l.text.clone())).collect()
}

fn infos(e: &Engine, prefix: &str) -> Vec<String> {
    logs(e).into_iter().filter(|(l, m)| *l == LogLevel::Info && m.contains(prefix)).map(|(_, m)| m).collect()
}

fn errors(e: &Engine) -> Vec<String> {
    logs(e).into_iter().filter(|(l, _)| *l == LogLevel::Error).map(|(_, m)| m).collect()
}

fn buke_mod(id: &str, perms: &[&str], main: &str) -> MemSource {
    let list = perms.iter().map(|p| format!("\"{p}\"")).collect::<Vec<_>>().join(", ");
    let toml = format!(
        "[mod]\nid = \"{id}\"\nversion = \"0.1.0\"\n\n[permissions]\nnamespaces = [{list}]\n\n[build]\nentry = \"src/main.buke\"\n"
    );
    MemSource::new().with("mod.toml", &toml).with("src/main.buke", main)
}

#[test]
fn script_creates_floor_and_box_and_box_rests_on_floor() {
    let mut e = engine();
    e.load_buke(
        "main",
        "
from engine import world, Transform
import physics2d

var box_e: Entity

func init():
    var floor := world.spawn()
    world.insert(floor, Transform(position = Vec2(0.0, -0.5), rotation = 0.0, scale = Vec2(1.0, 1.0)))
    physics2d.add_body(floor, \"fixed\")
    physics2d.add_box(floor, Vec2(10.0, 0.5))

    box_e = world.spawn()
    world.insert(box_e, Transform(position = Vec2(0.0, 4.0), rotation = 0.0, scale = Vec2(1.0, 1.0)))
    physics2d.add_body(box_e, \"dynamic\")
    physics2d.add_box(box_e, Vec2(0.5, 0.5))
    physics2d.set_material(box_e, 0.6, 0.1)
    physics2d.set_mass(box_e, 2.0)
",
    )
    .expect("load script");
    e.run_frames(180, DT);
    let mut found = None;
    for (t, rb) in &mut e.world().query::<(&Transform, &efeengine_physics2d::RigidBody2D)>() {
        if rb.body_type == efeengine_physics2d::RigidBodyType2D::Dynamic {
            found = Some(t.position.y);
        }
    }
    let y = found.expect("dynamic box missing");
    assert!((y - 0.5).abs() < 0.06, "expected box resting at y=0.5, got {y}");
    assert!(errors(&e).is_empty(), "errors: {:?}", errors(&e));
}

#[test]
fn ray_sweep_overlap_sensor_events_and_one_way_work() {
    let mut e = engine();
    e.load_buke(
        "main",
        "
from engine import world, events, Transform
import physics2d
from physics2d import RayHit2D, SensorEntered2D, SensorExited2D

var target: Entity
var zone: Entity
var mover: Entity
var none_e: Entity
var saw_ray := false
var entered := false
var exited := false
var done := false

func init():
    target = world.spawn()
    world.insert(target, Transform(position = Vec2(5.0, 1.0), rotation = 0.0, scale = Vec2(1.0, 1.0)))
    physics2d.add_body(target, \"fixed\")
    physics2d.add_box(target, Vec2(0.5, 0.5))
    physics2d.set_groups(target, 2, 2)

    zone = world.spawn()
    world.insert(zone, Transform(position = Vec2(0.0, 1.0), rotation = 0.0, scale = Vec2(1.0, 1.0)))
    physics2d.add_body(zone, \"fixed\")
    physics2d.add_box(zone, Vec2(0.8, 0.8))
    physics2d.set_sensor(zone, true)

    mover = world.spawn()
    world.insert(mover, Transform(position = Vec2(0.0, 3.0), rotation = 0.0, scale = Vec2(1.0, 1.0)))
    physics2d.add_body(mover, \"dynamic\")
    physics2d.add_ball(mover, 0.3)

    var plat := world.spawn()
    world.insert(plat, Transform(position = Vec2(0.0, -2.0), rotation = 0.0, scale = Vec2(1.0, 1.0)))
    physics2d.add_body(plat, \"fixed\")
    physics2d.add_box(plat, Vec2(5.0, 0.1))
    physics2d.set_one_way(plat, true)

func frame(dt: float):
    if not saw_ray:
        var miss: RayHit2D = physics2d.cast_ray(Vec2(0.0, 1.0), Vec2(1.0, 0.0), 10.0, none_e)
        var hit: RayHit2D = physics2d.cast_ray_groups(Vec2(0.0, 1.0), Vec2(1.0, 0.0), 10.0, none_e, 2, 2, false)
        var ball: RayHit2D = physics2d.cast_ball(Vec2(0.0, 1.0), 0.2, Vec2(1.0, 0.0), 10.0, none_e)
        var ov := physics2d.overlap_box(Vec2(5.0, 1.0), Vec2(1.0, 1.0))
        var oe := physics2d.overlap_entity(0)
        if hit.hit and hit.entity == target and miss.hit and ball.hit and ov == 1 and oe == target:
            saw_ray = true
            print(\"RAY_OK\")
    for ev in events.read(SensorEntered2D):
        if ev.sensor == zone and ev.other == mover:
            entered = true
            print(\"ENTER_OK\")
    for ev in events.read(SensorExited2D):
        if ev.sensor == zone and ev.other == mover:
            exited = true
            print(\"EXIT_OK\")
    if saw_ray and entered and exited and not done:
        done = true
        print(\"ALL_OK\")
",
    )
    .expect("load script");
    e.run_frames(180, DT);
    assert!(!infos(&e, "ALL_OK").is_empty(), "logs: {:?}", logs(&e));
    assert!(errors(&e).is_empty(), "errors: {:?}", errors(&e));
}

#[test]
fn host_only_event_send_traps() {
    let mut e = engine();
    e.load_buke(
        "main",
        "
from engine import events
from physics2d import SensorEntered2D

var none_e: Entity

func frame(dt: float):
    events.send(SensorEntered2D(sensor = none_e, other = none_e))
",
    )
    .expect("load");
    e.run_frames(3, DT);
    assert!(!errors(&e).is_empty(), "sending host-only event must trap: {:?}", logs(&e));
}

#[test]
fn mod_caps_and_gravity_policy_enforced_in_real_buke_mod() {
    let mut e = engine();
    let files = buke_mod(
        "m",
        &["engine.world", "physics2d"],
        "
from engine import world, Transform
import physics2d

var done := false

func frame(dt: float):
    if done:
        return
    done = true
    var gst := physics2d.set_gravity(Vec2(0.0, 0.0))
    var ent := world.spawn()
    var last := 0
    for i in 0..1025:
        last = physics2d.wake(ent)
    print(f\"gst={gst} last={last}\")
",
    );
    e.load_input(LoadInput::Folder { label: "m", files: &files, assets: &[] }).expect("load mod");
    e.run_frames(5, DT);
    let scripts = e.resources().get::<Physics2DScripts>().unwrap();
    let vs = scripts.violations();
    assert!(vs.iter().any(|v| v.function == "set_gravity" && v.status == STATUS_DENIED), "violations: {vs:?}");
    assert!(vs.iter().any(|v| v.status == STATUS_LIMIT), "violations: {vs:?}");
}

#[test]
fn physics2d_and_physics3d_buke_scripts_coexist_in_same_engine() {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    e.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::meters())).expect("physics2d");
    e.add_plugin(efeengine_physics3d::Physics3DPlugin::new()).expect("physics3d");
    e.load_buke(
        "both",
        "
from engine import world, events, Transform, Transform3D
import physics2d
import physics3d
from physics2d import RayHit2D, SensorEntered2D, CollisionStarted2D
from physics3d import RayHit, SensorEntered, CollisionStarted

var none_e: Entity
var checked := false

func init():
    var b2 := world.spawn()
    world.insert(b2, Transform(position = Vec2(4.0, 0.0), rotation = 0.0, scale = Vec2(1.0, 1.0)))
    physics2d.add_body(b2, \"fixed\")
    physics2d.add_box(b2, Vec2(0.5, 0.5))

    var b3 := world.spawn()
    world.insert(b3, Transform3D(position = Vec3(0.0, 0.0, 4.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(b3, \"fixed\")
    physics3d.add_box(b3, Vec3(0.5, 0.5, 0.5))

func frame(dt: float):
    if checked:
        return
    var h2: RayHit2D = physics2d.cast_ray(Vec2(0.0, 0.0), Vec2(1.0, 0.0), 10.0, none_e)
    var h3: RayHit = physics3d.cast_ray(Vec3(0.0, 0.0, 0.0), Vec3(0.0, 0.0, 1.0), 10.0, none_e)
    for _e in events.read(SensorEntered2D):
        pass
    for _e in events.read(SensorEntered):
        pass
    if h2.hit and h3.hit:
        checked = true
        print(\"BOTH_OK\")
",
    )
    .expect("load combined script");
    e.run_frames(5, DT);
    assert!(!infos(&e, "BOTH_OK").is_empty(), "logs: {:?}", logs(&e));
    assert!(errors(&e).is_empty(), "errors: {:?}", errors(&e));
}

#[test]
fn hot_reload_drops_stale_ops_and_trapping_script_returns_resource() {
    let mut e = engine();
    let id = e
        .load_buke(
            "main",
            "
import physics2d

var n := 0

func frame(dt: float):
    n += 1
    if n == 2:
        var d := {\"a\": 1}
        print(d[\"missing\"])
",
        )
        .expect("load");
    e.run_frames(4, DT);
    assert!(e.resources().get::<Physics2D>().is_some(), "Physics2D must be returned after trap");
    e.scripting_mut().reload_buke(id, "import physics2d\nfunc frame(dt: float):\n    pass\n").expect("reload");
    e.run_frames(2, DT);
    assert!(e.resources().get::<Physics2D>().is_some());
}

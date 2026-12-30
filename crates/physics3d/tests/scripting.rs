//! End-to-end tests for Büke script and mod access to 3D physics (`physics3d` namespace).

use std::time::Instant;

use efeengine_core::cache::{CacheConfig, CacheDir};
use efeengine_core::efa::asm::MemSource;
use efeengine_core::math::Vec3;
use efeengine_core::mods::{Grant, LoadInput, ModRequest};
use efeengine_core::prelude::*;
use efeengine_core::scripting::LogLevel;
use efeengine_physics3d::scripting::{
    MAX_MOD_OPS_PER_FRAME, MAX_MOD_QUERIES_PER_FRAME, STATUS_BAD_ARG, STATUS_BAD_ENTITY, STATUS_DENIED, STATUS_LIMIT, STATUS_OK,
    STATUS_UNAVAILABLE,
};
use efeengine_physics3d::{Collider3D, Physics3D, Physics3DPlugin, Physics3DScripts, QueryFilter3D, RigidBody3D};

const FIXED_DT: f64 = 1.0 / 60.0;

fn engine() -> Engine {
    let cfg = EngineConfig {
        fixed_dt: FIXED_DT,
        script_cache: CacheConfig { disk: CacheDir::Off, ..Default::default() },
        ..EngineConfig::headless()
    };
    let mut e = Engine::with_config(cfg).expect("headless engine");
    e.add_plugin(Physics3DPlugin::new()).expect("physics3d plugin");
    e.set_mod_policy(|r: &ModRequest<'_>| {
        Ok(Grant { namespaces: r.manifest.permissions.namespaces.clone(), budget: 50_000_000, ..Default::default() })
    });
    e
}

fn logs(e: &Engine) -> Vec<(LogLevel, String)> {
    e.scripting().log_lines().map(|l| (l.level, l.text.clone())).collect()
}

fn infos(e: &Engine, prefix: &str) -> Vec<String> {
    logs(e).into_iter().filter(|l| l.0 == LogLevel::Info && l.1.starts_with(prefix)).map(|l| l.1).collect()
}

fn errors(e: &Engine) -> Vec<String> {
    logs(e).into_iter().filter(|l| l.0 == LogLevel::Error).map(|l| l.1).collect()
}

fn buke_mod(id: &str, perms: &[&str], main: &str) -> MemSource {
    let list: Vec<String> = perms.iter().map(|p| format!("\"{p}\"")).collect();
    let toml = format!(
        "[mod]\nid = \"{id}\"\nversion = \"1.0.0\"\n\n[permissions]\nnamespaces = [{}]\n\n[build]\nentry = \"src/main.buke\"\n",
        list.join(", ")
    );
    MemSource::new().with("mod.toml", &toml).with("src/main.buke", main)
}

#[test]
fn script_creates_floor_and_box_and_box_rests_on_floor() {
    let mut e = engine();
    let src = r#"
from engine import world, Transform3D
import physics3d

var box_e: Entity
var frames := 0

func init():
    var floor := world.spawn()
    world.insert(floor, Transform3D(position = Vec3(0.0, -0.5, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(floor, "fixed")
    physics3d.add_box(floor, Vec3(10.0, 0.5, 10.0))

    box_e = world.spawn()
    world.insert(box_e, Transform3D(position = Vec3(0.0, 3.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(box_e, "dynamic")
    physics3d.add_box(box_e, Vec3(0.5, 0.5, 0.5))
    physics3d.set_material(box_e, 0.6, 0.0)
    physics3d.set_mass(box_e, 2.0)

func frame(dt: float):
    frames += 1
    if frames == 120:
        var t := world.get(box_e, Transform3D)
        if t != null:
            print(f"y={t.position.y:.2f}")
"#;
    e.load_buke("fall", src).expect("load script");
    e.run_frames(130, FIXED_DT);
    assert_eq!(errors(&e), Vec::<String>::new(), "{:?}", logs(&e));
    let out = infos(&e, "[fall] y=");
    assert_eq!(out.len(), 1, "{:?}", logs(&e));
    let y: f32 = out[0].split("y=").nth(1).unwrap().parse().unwrap();
    assert!((y - 0.5).abs() < 0.05, "expected box resting at y=0.5, got {y}");
}

#[test]
fn ray_sweep_overlap_groups_and_composition_work() {
    let mut e = engine();
    let src = r#"
from engine import world, Transform3D
import physics3d
from physics3d import RayHit

var target: Entity
var sensor_e: Entity
var none_e: Entity
var frames := 0

func init():
    target = world.spawn()
    world.insert(target, Transform3D(position = Vec3(0.0, 0.0, 5.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(target, "fixed")
    physics3d.add_box(target, Vec3(1.0, 1.0, 1.0))
    physics3d.set_groups(target, 2, 2)

    sensor_e = world.spawn()
    world.insert(sensor_e, Transform3D(position = Vec3(0.0, 0.0, 2.5), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(sensor_e, "fixed")
    physics3d.add_box(sensor_e, Vec3(0.5, 0.5, 0.5))
    physics3d.set_sensor(sensor_e, true)

    # Query inside init runs outside the Update lending window -> STATUS_UNAVAILABLE, no panic.
    var early := physics3d.cast_ray(Vec3(0.0, 0.0, 0.0), Vec3(0.0, 0.0, 1.0), 20.0, none_e)
    print(f"early={early.status}")

func frame(dt: float):
    frames += 1
    if frames == 2:
        var h1: RayHit = physics3d.cast_ray(Vec3(0.0, 0.0, 0.0), Vec3(0.0, 0.0, 1.0), 20.0, none_e)
        print(f"hit1={h1.hit}:{h1.entity == target}:{h1.point.z:.2f}:{h1.normal.z:.2f}:{h1.distance:.2f}")

        var h2 := physics3d.cast_ray(Vec3(0.0, 0.0, 0.0), Vec3(0.0, 0.0, 1.0), 20.0, target)
        print(f"excl={h2.hit}")

        var h3 := physics3d.cast_ray_groups(Vec3(0.0, 0.0, 0.0), Vec3(0.0, 0.0, 1.0), 20.0, none_e, 1, 1, false)
        print(f"grp_miss={h3.hit}")

        var h3b := physics3d.cast_ray_groups(Vec3(0.0, 0.0, 0.0), Vec3(0.0, 0.0, 1.0), 20.0, none_e, 2, 2, false)
        print(f"grp_hit={h3b.hit}:{h3b.entity == target}")

        var h4 := physics3d.cast_ray_groups(Vec3(0.0, 0.0, 0.0), Vec3(0.0, 0.0, 1.0), 20.0, none_e, 0xFFFF_FFFF, 0xFFFF_FFFF, true)
        print(f"grp_sensor={h4.hit}:{h4.sensor}:{h4.entity == sensor_e}")

        var sw := physics3d.cast_ball(Vec3(0.0, 0.0, 0.0), 0.5, Vec3(0.0, 0.0, 1.0), 20.0, none_e)
        print(f"sweep={sw.hit}:{sw.entity == target}:{sw.distance:.2f}")

        var c1 := physics3d.overlap_ball(Vec3(0.0, 0.0, 4.5), 1.0)
        print(f"oball={c1}:{physics3d.overlap_entity(0) == target}")

        var c2 := physics3d.overlap_box(Vec3(0.0, 0.0, 5.0), Vec3(0.2, 0.2, 0.2))
        print(f"obox={c2}:{physics3d.overlap_entity(0) == target}")

        var bad := physics3d.cast_ray(Vec3(0.0, 0.0, 0.0), Vec3(0.0, 0.0, 0.0), 10.0, none_e)
        print(f"baddir={bad.status}")
"#;
    e.load_buke("rays", src).expect("load script");
    e.run_frames(3, FIXED_DT);
    assert_eq!(errors(&e), Vec::<String>::new(), "{:?}", logs(&e));
    let out = infos(&e, "[rays] ");
    assert!(out.contains(&format!("[rays] early={STATUS_UNAVAILABLE}")), "{out:?}");
    assert!(out.contains(&"[rays] hit1=true:true:4.00:-1.00:4.00".to_string()), "{out:?}");
    assert!(out.contains(&"[rays] excl=false".to_string()), "{out:?}");
    assert!(out.contains(&"[rays] grp_miss=false".to_string()), "{out:?}");
    assert!(out.contains(&"[rays] grp_hit=true:true".to_string()), "{out:?}");
    assert!(out.contains(&"[rays] grp_sensor=true:true:true".to_string()), "{out:?}");
    assert!(out.contains(&"[rays] sweep=true:true:3.50".to_string()), "{out:?}");
    assert!(out.contains(&"[rays] oball=1:true".to_string()), "{out:?}");
    assert!(out.contains(&"[rays] obox=1:true".to_string()), "{out:?}");
    assert!(out.contains(&format!("[rays] baddir={STATUS_BAD_ARG}")), "{out:?}");
}

#[test]
fn sensor_and_collision_events_once_with_zero_and_three_fixed_steps() {
    let mut e = engine();
    let src = r#"
from engine import world, events, Transform3D
import physics3d
from physics3d import SensorEntered, SensorExited, CollisionStarted, CollisionStopped

var entered := 0
var exited := 0
var col_start := 0
var col_stop := 0

func init():
    var floor := world.spawn()
    world.insert(floor, Transform3D(position = Vec3(0.0, -0.5, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(floor, "fixed")
    physics3d.add_box(floor, Vec3(10.0, 0.5, 10.0))

    var s := world.spawn()
    world.insert(s, Transform3D(position = Vec3(0.0, 0.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(s, "fixed")
    physics3d.add_box(s, Vec3(1.0, 0.5, 1.0))
    physics3d.set_sensor(s, true)

    var ball := world.spawn()
    world.insert(ball, Transform3D(position = Vec3(-3.0, 0.5, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(ball, "kinematic")
    physics3d.add_ball(ball, 0.3)

    # Second fast mover crosses the sensor within a single 3-step frame.
    var mover := world.spawn()
    world.insert(mover, Transform3D(position = Vec3(-0.9, 0.2, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(mover, "dynamic")
    physics3d.add_ball(mover, 0.2)
    physics3d.set_gravity_scale(mover, 0.0)
    physics3d.set_velocity(mover, Vec3(40.0, 0.0, 0.0))

    # Drop a box onto floor for collision start event.
    var dropper := world.spawn()
    world.insert(dropper, Transform3D(position = Vec3(4.0, 0.8, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(dropper, "dynamic")
    physics3d.add_box(dropper, Vec3(0.4, 0.4, 0.4))

func frame(dt: float):
    for ev in events.read(SensorEntered):
        entered += 1
    for ev in events.read(SensorExited):
        exited += 1
    for ev in events.read(CollisionStarted):
        col_start += 1
    for ev in events.read(CollisionStopped):
        col_stop += 1
    print(f"ev={entered}:{exited}:{col_start}")
"#;
    e.load_buke("ev", src).expect("load script");
    // Frame 1: dt = 0 (0 fixed steps).
    e.frame(0.0);
    // Frame 2: dt = 0.05s = 3 fixed steps of 1/60s -> mover crosses sensor completely (enter + exit once each).
    e.frame(3.0 * FIXED_DT);
    // Frames 3..=40 with 0.005s steps (many 0-step frames mixed with 1-step frames) so dropper lands.
    for i in 1..=80 {
        e.frame(3.0 * FIXED_DT + i as f64 * 0.005);
    }
    assert_eq!(errors(&e), Vec::<String>::new(), "{:?}", logs(&e));
    let last = infos(&e, "[ev] ev=").last().cloned().expect("events log");
    // mover enters and exits sensor once each; dropper collides with floor at least once.
    assert!(last.starts_with("[ev] ev=1:1:"), "expected entered=1 exited=1 without doubles/losses, got {last}");
    let col_start: usize = last.rsplit(':').next().unwrap().parse().unwrap();
    assert!(col_start >= 1, "expected collision start event, got {last}");
}

#[test]
fn host_only_event_send_traps() {
    let mut e = engine();
    let src = r"
from engine import events
from physics3d import SensorEntered

func frame(dt: float):
    var none_e: Entity
    events.send(SensorEntered(sensor = none_e, other = none_e))
";
    e.load_buke("forge", src).expect("load script");
    e.run_frames(2, FIXED_DT);
    let errs = errors(&e);
    assert!(!errs.is_empty(), "forged host-only event must trap, got logs: {:?}", logs(&e));
}

#[test]
fn impulse_velocity_angular_wake_teleport_and_gravity_work() {
    let mut e = engine();
    let src = r#"
from engine import world, Transform3D
import physics3d

var b: Entity
var frames := 0

func init():
    b = world.spawn()
    world.insert(b, Transform3D(position = Vec3(0.0, 2.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(b, "dynamic")
    physics3d.add_box(b, Vec3(0.5, 0.5, 0.5))
    physics3d.set_mass(b, 2.0)
    physics3d.set_gravity(Vec3(0.0, 0.0, 0.0))
    physics3d.set_velocity(b, Vec3(1.0, 0.0, 0.0))
    physics3d.impulse(b, Vec3(4.0, 0.0, 0.0))
    physics3d.set_angular_velocity(b, Vec3(0.0, 2.0, 0.0))
    physics3d.torque_impulse(b, Vec3(0.0, 0.0, 0.0))

func frame(dt: float):
    frames += 1
    if frames == 2:
        var v := physics3d.velocity(b)
        var av := physics3d.angular_velocity(b)
        var g := physics3d.gravity()
        var sl := physics3d.is_sleeping(b)
        print(f"v={v.x:.2f} av={av.y:.2f} g={g.y:.2f} sl={sl}")
        physics3d.wake(b)
        physics3d.teleport(b, Vec3(10.0, 5.0, 0.0))
    if frames == 4:
        var t := world.get(b, Transform3D)
        if t != null:
            print(f"tp={t.position.x:.2f}:{t.position.y:.2f}")
"#;
    e.load_buke("motion", src).expect("load script");
    e.run_frames(5, FIXED_DT);
    assert_eq!(errors(&e), Vec::<String>::new(), "{:?}", logs(&e));
    let out = infos(&e, "[motion] ");
    // mass 2.0, vel 1.0 + impulse 4.0 -> vx = 3.0
    assert!(out.contains(&"[motion] v=3.00 av=2.00 g=0.00 sl=false".to_string()), "{out:?}");
    assert!(out.iter().any(|l| l.starts_with("[motion] tp=10.")), "{out:?}");
}

#[test]
fn character_walks_wall_step_jump_sensor_and_fps_independence() {
    fn run_at_fps(fps: f64) -> (Vec3, bool, bool, i32, i32) {
        let mut e = engine();
        let src = r#"
from engine import world, events, Transform3D
import physics3d
from physics3d import SensorEntered

var ch: Entity
var sensor_hits := 0
var jumped_ok := 0
var jumped_air := 0
var climbed := false
var was_grounded := false

func init():
    var floor := world.spawn()
    world.insert(floor, Transform3D(position = Vec3(0.0, -0.5, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(floor, "fixed")
    physics3d.add_box(floor, Vec3(20.0, 0.5, 20.0))

    # Small climbable step (height 0.25m, top at y = 0.25)
    var step := world.spawn()
    world.insert(step, Transform3D(position = Vec3(2.0, 0.125, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(step, "fixed")
    physics3d.add_box(step, Vec3(1.5, 0.125, 4.0))

    # Tall wall blocking further travel along +X (front face at x = 4.0)
    var wall := world.spawn()
    world.insert(wall, Transform3D(position = Vec3(4.5, 2.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(wall, "fixed")
    physics3d.add_box(wall, Vec3(0.5, 2.0, 4.0))

    # Sensor zone along the path before the step
    var trig := world.spawn()
    world.insert(trig, Transform3D(position = Vec3(0.3, 0.9, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(trig, "fixed")
    physics3d.add_box(trig, Vec3(0.3, 1.0, 2.0))
    physics3d.set_sensor(trig, true)

    ch = world.spawn()
    world.insert(ch, Transform3D(position = Vec3(-1.0, 0.9, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_character(ch, 1.8, 0.35)
    physics3d.set_character_step(ch, 0.35, 45.0)
    physics3d.set_character_velocity(ch, Vec3(4.0, 0.0, 0.0))

func frame(dt: float):
    for ev in events.read(SensorEntered):
        if ev.other == ch:
            sensor_hits += 1
    var t := world.get(ch, Transform3D)
    if t != null and t.position.y > 1.05:
        climbed = true
    if physics3d.grounded(ch):
        was_grounded = true
    var px := 0.0
    var py := 0.0
    if t != null:
        px = t.position.x
        py = t.position.y
    print(f"s={sensor_hits}:{climbed}:{was_grounded}:{px:.3f}:{py:.3f}")
"#;
        e.load_buke("char", src).expect("load script");
        let dt = 1.0 / fps;
        let frames = (1.5 * fps).round() as usize;
        for i in 0..=frames {
            e.frame(i as f64 * dt);
        }
        assert_eq!(errors(&e), Vec::<String>::new(), "{:?}", logs(&e));
        let last = infos(&e, "[char] s=").last().cloned().unwrap();
        let parts: Vec<&str> = last.split("s=").nth(1).unwrap().split(':').collect();
        let hits: i32 = parts[0].parse().unwrap();
        let climbed: bool = parts[1].parse().unwrap();
        let grounded: bool = parts[2].parse().unwrap();
        let x: f32 = parts[3].parse().unwrap();
        let y: f32 = parts[4].parse().unwrap();
        (Vec3::new(x, y, 0.0), climbed, grounded, hits, 0)
    }

    let (p30, c30, g30, h30, _) = run_at_fps(30.0);
    let (p144, c144, g144, h144, _) = run_at_fps(144.0);
    assert!(c30 && c144, "character should climb step: c30={c30} p30={p30:?} c144={c144} p144={p144:?}");
    assert!(g30 && g144, "character should be grounded");
    assert_eq!(h30, 1, "character should trigger sensor once at 30fps");
    assert_eq!(h144, 1, "character should trigger sensor once at 144fps");
    assert!(p30.x < 3.7 && p144.x < 3.7, "wall at x=4.0 (radius 0.35) should stop character: p30={p30:?} p144={p144:?}");
    assert!((p30 - p144).length() < 0.05, "30fps vs 144fps mismatch: p30={p30:?} p144={p144:?}");

    // Jump and land test.
    let mut e = engine();
    let jump_src = r#"
from engine import world, Transform3D
import physics3d

var ch: Entity
var stage := 0
var peak_y := 0.0
var landed := false
var frames := 0

func init():
    var floor := world.spawn()
    world.insert(floor, Transform3D(position = Vec3(0.0, -0.5, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(floor, "fixed")
    physics3d.add_box(floor, Vec3(10.0, 0.5, 10.0))
    ch = world.spawn()
    world.insert(ch, Transform3D(position = Vec3(0.0, 0.9, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_character(ch, 1.8, 0.35)

func frame(dt: float):
    frames += 1
    var t := world.get(ch, Transform3D)
    if t != null and t.position.y > peak_y:
        peak_y = t.position.y
    if stage == 0 and physics3d.grounded(ch):
        var ok := physics3d.jump(ch, 6.0)
        var twice := physics3d.jump(ch, 6.0)
        print(f"jump={ok}:{twice != 0}")
        stage = 1
    elif stage == 1 and frames > 10 and not physics3d.grounded(ch):
        var air := physics3d.jump(ch, 6.0)
        print(f"air={air != 0}")
        stage = 2
    elif stage == 2 and physics3d.grounded(ch):
        landed = true
        print(f"landed={landed}:{peak_y:.2f}")
        stage = 3
"#;
    e.load_buke("jmp", jump_src).expect("load jump script");
    e.run_frames(150, FIXED_DT);
    assert_eq!(errors(&e), Vec::<String>::new(), "{:?}", logs(&e));
    let out = infos(&e, "[jmp] ");
    assert!(out.contains(&format!("[jmp] jump={STATUS_OK}:true")), "{out:?}");
    assert!(out.contains(&"[jmp] air=true".to_string()), "{out:?}");
    let landed = out.iter().find(|l| l.starts_with("[jmp] landed=true:")).expect("landed log");
    let peak: f32 = landed.rsplit(':').next().unwrap().parse().unwrap();
    assert!(peak > 2.0, "expected jump peak > 2.0m, got {peak}");
}

#[test]
fn mod_permissions_caps_and_gravity_policy() {
    let mut e = engine();
    let denied_mod = buke_mod("no_perm", &["engine.world"], "import physics3d\nfunc init():\n    var g := physics3d.gravity()\n");
    let err = e.load_input(LoadInput::Folder { label: "no_perm", files: &denied_mod, assets: &[] });
    assert!(err.is_err(), "mod without physics3d permission must be rejected");

    let mod_src = format!(
        r#"
from engine import world, Transform3D
import physics3d

var e: Entity
var frames := 0

func init():
    e = world.spawn()
    world.insert(e, Transform3D(position = Vec3(0.0, 1.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))

func frame(dt: float):
    frames += 1
    if frames == 1:
        var g_refused := physics3d.set_gravity(Vec3(0.0, 0.0, 0.0))
        var hit_cap := 0
        for i in 0..{}:
            if physics3d.add_ball(e, 0.5) == {STATUS_LIMIT}:
                hit_cap += 1
        var q_cap := 0
        for i in 0..{}:
            if physics3d.overlap_ball(Vec3(0.0, 0.0, 0.0), 1.0) == -{STATUS_LIMIT}:
                q_cap += 1
        print(f"m={{g_refused}}:{{hit_cap}}:{{q_cap}}")
    if frames == 3:
        var g_ok := physics3d.set_gravity(Vec3(0.0, -3.0, 0.0))
        print(f"g2={{g_ok}}")
"#,
        MAX_MOD_OPS_PER_FRAME + 2,
        MAX_MOD_QUERIES_PER_FRAME + 2,
    );
    let ok_mod = buke_mod("ok_mod", &["engine.world", "physics3d"], &mod_src);
    e.load_input(LoadInput::Folder { label: "ok_mod", files: &ok_mod, assets: &[] }).expect("mod with permission loads");
    e.run_frames(2, FIXED_DT);
    e.resources().get::<Physics3DScripts>().unwrap().allow_mod_gravity("ok_mod", true);
    e.run_frames(3, FIXED_DT);
    assert_eq!(errors(&e), Vec::<String>::new(), "{:?}", logs(&e));
    let out = infos(&e, "[ok_mod] ");
    assert!(out.contains(&format!("[ok_mod] m={STATUS_DENIED}:2:2")), "{out:?}");
    assert!(out.contains(&format!("[ok_mod] g2={STATUS_OK}")), "{out:?}");
}

#[test]
fn two_modules_produce_deterministic_result() {
    let run = |threads: usize| -> f32 {
        let cfg = EngineConfig {
            threads: Threads::Fixed(threads),
            fixed_dt: FIXED_DT,
            script_cache: CacheConfig { disk: CacheDir::Off, ..Default::default() },
            ..EngineConfig::headless()
        };
        let mut e = Engine::with_config(cfg).expect("engine");
        e.add_plugin(Physics3DPlugin::new()).expect("plugin");
        let target =
            e.world_mut().spawn((Transform3D::from_position(Vec3::new(0.0, 2.0, 0.0)), RigidBody3D::dynamic(), Collider3D::ball(0.5)));
        e.insert_resource(target);
        let src_a = r"
from engine import world, Transform3D
import physics3d
var done := false
func frame(dt: float):
    if not done:
        done = true
        for e in world.query(Transform3D):
            physics3d.set_velocity(e, Vec3(1.0, 0.0, 0.0))
";
        let src_b = r"
from engine import world, Transform3D
import physics3d
var done := false
func frame(dt: float):
    if not done:
        done = true
        for e in world.query(Transform3D):
            physics3d.set_velocity(e, Vec3(9.0, 0.0, 0.0))
";
        // Loaded in order a (id 0), b (id 1): module b must always win regardless of thread count.
        e.load_buke("a", src_a).expect("a");
        e.load_buke("b", src_b).expect("b");
        e.run_frames(3, FIXED_DT);
        e.resources().get::<Physics3D>().unwrap().linear_velocity(target).unwrap().x
    };
    let v1 = run(1);
    let v4 = run(4);
    assert!((v1 - 9.0).abs() < 1e-4, "expected module b (9.0) to win with 1 thread, got {v1}");
    assert_eq!(v1.to_bits(), v4.to_bits(), "result differed between 1 and 4 threads: {v1} vs {v4}");
}

#[test]
fn trapping_script_keeps_physics_resource_and_user_systems_work() {
    let mut e = engine();
    #[derive(Default)]
    struct Seen {
        before: usize,
        after: usize,
    }
    e.insert_resource(Seen::default());
    e.add_system(Stage::Update, |cx| {
        if cx.resources.get::<Physics3D>().is_some() {
            cx.resources.get_mut::<Seen>().unwrap().before += 1;
        }
    })
    .order(order::EARLY);
    e.add_system(Stage::Update, |cx| {
        if cx.resources.get::<Physics3D>().is_some() {
            cx.resources.get_mut::<Seen>().unwrap().after += 1;
        }
    })
    .order(order::USER);

    let trapper = r"
from engine import events
from physics3d import CollisionStarted

func frame(dt: float):
    var none_e: Entity
    events.send(CollisionStarted(a = none_e, b = none_e))
";
    e.load_buke("trap", trapper).expect("load trapper");
    e.run_frames(3, FIXED_DT);
    assert!(e.resources().get::<Physics3D>().is_some(), "Physics3D must be returned even after script trap");
    let seen = e.resources().get::<Seen>().unwrap();
    assert_eq!((seen.before, seen.after), (3, 3));
    drop(seen);

    // Removing Physics3D makes queries return STATUS_UNAVAILABLE without panicking.
    e.resources_mut().remove::<Physics3D>();
    let probe = r#"
import physics3d
func frame(dt: float):
    var none_e: Entity
    var h := physics3d.cast_ray(Vec3(0.0, 0.0, 0.0), Vec3(0.0, -1.0, 0.0), 10.0, none_e)
    print(f"removed={h.status}")
"#;
    e.load_buke("probe", probe).expect("load probe");
    e.run_frames(2, FIXED_DT);
    assert!(infos(&e, "[probe] ").contains(&format!("[probe] removed={STATUS_UNAVAILABLE}")), "{:?}", logs(&e));
    assert!(e.resources().get::<Physics3D>().is_none(), "removed resource must stay removed");
}

#[test]
fn despawned_entities_and_hot_reload_work() {
    let mut e = engine();
    let src1 = r#"
from engine import world, Transform3D
import physics3d

var target: Entity
var frames := 0

func init():
    target = world.spawn()
    world.insert(target, Transform3D(position = Vec3(0.0, 1.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_character(target, 1.8, 0.35)

func frame(dt: float):
    frames += 1
    if frames == 2:
        world.despawn(target)
    if frames == 4:
        var st := physics3d.add_ball(target, 0.5)
        print(f"dead={st}")
"#;
    let id = e.load_buke("reload_mod", src1).expect("load v1");
    e.run_frames(5, FIXED_DT);
    assert_eq!(e.resources().get::<Physics3DScripts>().unwrap().character_count(), 0, "character cleaned on despawn");
    assert!(infos(&e, "[reload_mod] ").contains(&format!("[reload_mod] dead={STATUS_BAD_ENTITY}")), "{:?}", logs(&e));

    let src2 = r#"
import physics3d
var ran := false
func frame(dt: float):
    if not ran:
        ran = true
        var g := physics3d.gravity()
        print(f"reloaded={g.y:.2f}")
"#;
    e.scripting_mut().reload_buke(id, src2).expect("hot reload v2");
    e.run_frames(2, FIXED_DT);
    assert_eq!(errors(&e), Vec::<String>::new(), "{:?}", logs(&e));
    assert!(infos(&e, "[reload_mod] ").contains(&"[reload_mod] reloaded=-9.81".to_string()), "{:?}", logs(&e));
}

#[test]
#[ignore = "benchmark"]
fn bench_script_overhead() {
    let mut no_scripts = engine();
    for i in 0..50 {
        no_scripts.world_mut().spawn((
            Transform3D::from_position(Vec3::new(i as f32 * 2.0, 0.0, 0.0)),
            RigidBody3D::fixed(),
            Collider3D::cuboid(0.5, 0.5, 0.5),
        ));
    }
    no_scripts.run_frames(10, FIXED_DT);
    let t0 = Instant::now();
    no_scripts.run_frames(1000, FIXED_DT);
    let no_script_us = t0.elapsed().as_secs_f64() * 1e6 / 1000.0;

    let mut with_rays = engine();
    for i in 0..50 {
        with_rays.world_mut().spawn((
            Transform3D::from_position(Vec3::new(i as f32 * 2.0, 0.0, 0.0)),
            RigidBody3D::fixed(),
            Collider3D::cuboid(0.5, 0.5, 0.5),
        ));
    }
    let ray_src = r"
import physics3d
func frame(dt: float):
    var none_e: Entity
    var hits := 0
    for i in 0..1000:
        var h := physics3d.cast_ray(Vec3(0.0, 5.0, 0.0), Vec3(0.0, -1.0, 0.0), 20.0, none_e)
        if h.hit:
            hits += 1
";
    with_rays.load_buke("bench_rays", ray_src).expect("load bench script");
    with_rays.run_frames(10, FIXED_DT);
    let t1 = Instant::now();
    with_rays.run_frames(200, FIXED_DT);
    let rays_us = t1.elapsed().as_secs_f64() * 1e6 / 200.0;

    let mut plain = Engine::with_config(EngineConfig { fixed_dt: FIXED_DT, ..EngineConfig::headless() }).unwrap();
    plain.insert_resource(Physics3D::default());
    plain
        .add_system(Stage::PreUpdate, |cx| {
            if let Some(p) = cx.resources.get_mut::<Physics3D>() {
                p.sync(cx.world);
            }
        })
        .order(order::PHYSICS);
    for i in 0..50 {
        plain.world_mut().spawn((
            Transform3D::from_position(Vec3::new(i as f32 * 2.0, 0.0, 0.0)),
            RigidBody3D::fixed(),
            Collider3D::cuboid(0.5, 0.5, 0.5),
        ));
    }
    plain.run_frames(10, FIXED_DT);
    let t2 = Instant::now();
    plain.run_frames(1000, FIXED_DT);
    let plain_us = t2.elapsed().as_secs_f64() * 1e6 / 1000.0;
    let rust_t = Instant::now();
    let p = plain.resources().get::<Physics3D>().unwrap();
    let filter = QueryFilter3D::new();
    for _ in 0..1000 {
        std::hint::black_box(p.cast_ray(Vec3::new(0.0, 5.0, 0.0), Vec3::NEG_Y, 20.0, true, &filter));
    }
    let rust_rays_us = rust_t.elapsed().as_secs_f64() * 1e6;

    println!(
        "plain_no_scripting={plain_us:.2} us/frame | with_plugin_no_scripts={no_script_us:.2} us/frame | 1000_buke_rays={rays_us:.2} us/frame | 1000_rust_rays={rust_rays_us:.2} us"
    );
}

//! End-to-end Büke script and mod tests for forces, explosions, and opt-in `Impact` events.

use efeengine_core::cache::{CacheConfig, CacheDir};
use efeengine_core::efa::asm::MemSource;
use efeengine_core::mods::{Grant, LoadInput, ModRequest};
use efeengine_core::prelude::*;
use efeengine_core::scripting::LogLevel;
use efeengine_physics3d::Physics3DPlugin;
use efeengine_physics3d::scripting::{MAX_MOD_OPS_PER_FRAME, STATUS_BAD_ARG, STATUS_BAD_ENTITY, STATUS_LIMIT, STATUS_OK};

const FIXED_DT: f64 = 1.0 / 60.0;

fn engine() -> Engine {
    let cfg = EngineConfig {
        fixed_dt: FIXED_DT,
        script_cache: CacheConfig { disk: CacheDir::Off, ..Default::default() },
        ..EngineConfig::headless()
    };
    let mut e = Engine::with_config(cfg).expect("headless engine");
    e.add_plugin(Physics3DPlugin::new()).expect("physics3d");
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
fn buke_force_mg_holds_body_still_at_30_60_144_fps() {
    for fps in [30.0_f64, 60.0, 144.0] {
        let mut e = engine();
        let src = r#"
from engine import world, Transform3D
import physics3d

var box_e: Entity
var frames := 0

func init():
    box_e = world.spawn()
    world.insert(box_e, Transform3D(position = Vec3(0.0, 5.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(box_e, "dynamic")
    physics3d.add_box(box_e, Vec3(0.5, 0.5, 0.5))
    physics3d.set_mass(box_e, 2.0)

func frame(dt: float):
    frames += 1
    physics3d.force(box_e, Vec3(0.0, 19.62, 0.0))
    if frames == 120:
        var t := world.get(box_e, Transform3D)
        if t != null:
            print(f"y={t.position.y:.3f}")
"#;
        e.load_buke("hover", src).expect("load hover script");
        e.run_frames(125, 1.0 / fps);
        assert_eq!(errors(&e), Vec::<String>::new(), "fps={fps}: {:?}", logs(&e));
        let out = infos(&e, "[hover] y=");
        assert_eq!(out.len(), 1, "fps={fps}: {:?}", logs(&e));
        let y: f32 = out[0].split("y=").nth(1).unwrap().parse().unwrap();
        assert!((y - 5.0).abs() < 0.05, "fps={fps}: expected y ~ 5.0, got {y}");
    }
}

#[test]
fn buke_torque_force_at_impulse_at_and_explosion_work() {
    let mut e = engine();
    let src = r#"
from engine import world, Transform3D
import physics3d

var a: Entity
var b: Entity
var c: Entity
var frames := 0

func init():
    physics3d.set_gravity(Vec3(0.0, 0.0, 0.0))

    var wall := world.spawn()
    world.insert(wall, Transform3D(position = Vec3(-2.0, 0.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(wall, "fixed")
    physics3d.add_box(wall, Vec3(0.2, 2.0, 2.0))

    a = world.spawn()
    world.insert(a, Transform3D(position = Vec3(2.0, 0.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(a, "dynamic")
    physics3d.add_ball(a, 0.5)
    physics3d.set_mass(a, 1.0)

    b = world.spawn()
    world.insert(b, Transform3D(position = Vec3(-4.0, 0.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(b, "dynamic")
    physics3d.add_ball(b, 0.5)
    physics3d.set_mass(b, 1.0)

    c = world.spawn()
    world.insert(c, Transform3D(position = Vec3(0.0, 6.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(c, "dynamic")
    physics3d.add_box(c, Vec3(0.5, 0.5, 0.5))
    physics3d.set_mass(c, 6.0)

func frame(dt: float):
    frames += 1
    if frames == 2:
        physics3d.explosion(Vec3(0.0, 0.0, 0.0), 10.0, 10.0, true)
        physics3d.impulse_at(c, Vec3(0.0, 0.0, -3.0), Vec3(0.5, 6.0, 0.0))
        physics3d.torque(c, Vec3(1.0, 0.0, 0.0))
        physics3d.force_at(c, Vec3(0.0, 1.0, 0.0), Vec3(0.0, 6.0, 0.5))
    if frames == 5:
        var va := physics3d.velocity(a)
        var vb := physics3d.velocity(b)
        var wc := physics3d.angular_velocity(c)
        print(f"ax={va.x:.2f} bx={vb.x:.2f} wy={wc.y:.2f}")
"#;
    e.load_buke("blast", src).expect("load blast script");
    e.run_frames(10, FIXED_DT);
    assert_eq!(errors(&e), Vec::<String>::new(), "{:?}", logs(&e));
    let out = infos(&e, "[blast] ax=");
    assert_eq!(out.len(), 1, "{:?}", logs(&e));
    let parts: Vec<f32> = out[0].split_whitespace().filter_map(|tok| tok.split('=').nth(1)?.parse().ok()).collect();
    assert_eq!(parts.len(), 3, "{out:?}");
    assert!((parts[0] - 8.0).abs() < 0.2, "expected unblocked a vx ~ 8.0, got {}", parts[0]);
    assert!(parts[1].abs() < 0.01, "expected wall-blocked b vx == 0, got {}", parts[1]);
    assert!(parts[2] > 1.0, "expected off-center impulse spin wy > 1.0, got {}", parts[2]);
}

#[test]
fn buke_impact_events_opt_in_threshold_and_multistep() {
    let mut e = engine();
    let src = r#"
from engine import world, events, Transform3D
import physics3d
from physics3d import Impact

var floor_e: Entity
var ball_e: Entity
var light_e: Entity
var count := 0
var seen_body := false
var seen_impulse := 0.0
var seen_ny := 0.0

func init():
    floor_e = world.spawn()
    world.insert(floor_e, Transform3D(position = Vec3(0.0, -0.5, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(floor_e, "fixed")
    physics3d.add_box(floor_e, Vec3(10.0, 0.5, 10.0))

    ball_e = world.spawn()
    world.insert(ball_e, Transform3D(position = Vec3(0.0, 4.5, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(ball_e, "dynamic")
    physics3d.add_ball(ball_e, 0.5)
    physics3d.set_mass(ball_e, 2.0)
    physics3d.set_impact_events(ball_e, true, 5.0)

    light_e = world.spawn()
    world.insert(light_e, Transform3D(position = Vec3(3.0, 1.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(light_e, "dynamic")
    physics3d.add_ball(light_e, 0.5)
    physics3d.set_mass(light_e, 1.0)
    physics3d.set_impact_events(light_e, true, 20.0)

var frames := 0

func frame(dt: float):
    frames += 1
    for ev in events.read(Impact):
        count += 1
        seen_impulse = ev.impulse
        seen_ny = ev.normal.y
        if (ev.body_a == ball_e and ev.body_b == floor_e) or (ev.body_a == floor_e and ev.body_b == ball_e):
            seen_body = true
    if frames == 50:
        print(f"count={count} body={seen_body} imp={seen_impulse:.2f} ny={seen_ny:.2f}")
"#;
    e.load_buke("impacts", src).expect("load impacts script");
    // 30 fps = 2 fixed steps per frame.
    e.run_frames(55, 1.0 / 30.0);
    assert_eq!(errors(&e), Vec::<String>::new(), "{:?}", logs(&e));
    let out = infos(&e, "[impacts] count=");
    assert_eq!(out.len(), 1, "{:?}", logs(&e));
    let line = &out[0];
    assert!(line.contains("count=1"), "expected exactly 1 impact event, got {line}");
    assert!(line.contains("body=true"), "expected matching body_a/body_b, got {line}");
}

#[test]
fn buke_impact_event_is_host_only_and_invalid_calls_and_mod_cap_report_statuses() {
    let mut e = engine();
    let trap_src = r"
from engine import events
import physics3d
from physics3d import Impact

var none_e: Entity

func frame(dt: float):
    events.send(Impact(a = none_e, b = none_e, body_a = none_e, body_b = none_e, point = Vec3(0.0, 0.0, 0.0), normal = Vec3(0.0, 1.0, 0.0), impulse = 1.0))
";
    e.load_buke("bad_sender", trap_src).expect("load bad_sender");
    e.run_frames(2, FIXED_DT);
    assert!(!errors(&e).is_empty(), "sending host-only Impact must trap: {:?}", logs(&e));

    let mut e2 = engine();
    let src = r#"
from engine import world, Transform3D
import physics3d

var none_e: Entity
var e1: Entity
var frames := 0

func init():
    e1 = world.spawn()
    world.insert(e1, Transform3D(position = Vec3(0.0, 0.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(e1, "dynamic")
    physics3d.add_ball(e1, 0.5)

func frame(dt: float):
    frames += 1
    if frames == 1:
        var s1 := physics3d.force(none_e, Vec3(1.0, 0.0, 0.0))
        var s2 := physics3d.explosion(Vec3(0.0, 0.0, 0.0), -1.0, 5.0, false)
        var s3 := physics3d.set_impact_events(e1, true, -0.5)
        var s4 := physics3d.torque(e1, Vec3(0.0, 1.0, 0.0))
        var ok_limit := true
        var last_limit := 0
        for i in 0..1026:
            last_limit = physics3d.force(e1, Vec3(0.0, 0.0, 0.0))
        print(f"s1={s1} s2={s2} s3={s3} s4={s4} lim={last_limit}")
"#;
    let m = buke_mod("force_mod", &["engine.world", "physics3d"], src);
    e2.load_input(LoadInput::Folder { label: "force_mod", files: &m, assets: &[] }).expect("load force_mod");
    e2.run_frames(3, FIXED_DT);
    let out = infos(&e2, "[force_mod] s1=");
    assert_eq!(out.len(), 1, "{:?}", logs(&e2));
    let expected = format!("s1={STATUS_BAD_ENTITY} s2={STATUS_BAD_ARG} s3={STATUS_BAD_ARG} s4={STATUS_OK} lim={STATUS_LIMIT}");
    assert!(out[0].contains(&expected), "expected {expected}, got {}", out[0]);
    let _ = MAX_MOD_OPS_PER_FRAME;
}

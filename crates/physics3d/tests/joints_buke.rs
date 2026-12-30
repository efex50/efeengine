//! End-to-end Büke script and mod tests for `physics3d` joints and `JointBroken`.

use efeengine_core::cache::{CacheConfig, CacheDir};
use efeengine_core::efa::asm::MemSource;
use efeengine_core::math::Quat;
use efeengine_core::mods::{Grant, LoadInput, ModRequest};
use efeengine_core::prelude::*;
use efeengine_core::scripting::LogLevel;
use efeengine_physics3d::scripting::{MAX_MOD_OPS_PER_FRAME, STATUS_BAD_ARG, STATUS_BAD_ENTITY, STATUS_LIMIT, STATUS_OK};
use efeengine_physics3d::{Physics3D, Physics3DPlugin};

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
fn buke_door_on_hinge_with_limits_and_motor() {
    let mut e = engine();
    let src = r#"
from engine import world, Transform3D
import physics3d

var post: Entity
var door: Entity
var hinge: Entity
var frames := 0

func init():
    physics3d.set_gravity(Vec3(0.0, 0.0, 0.0))

    post = world.spawn()
    world.insert(post, Transform3D(position = Vec3(0.0, 0.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(post, "fixed")
    physics3d.add_box(post, Vec3(0.1, 1.0, 0.1))

    door = world.spawn()
    world.insert(door, Transform3D(position = Vec3(0.5, 0.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(door, "dynamic")
    physics3d.add_box(door, Vec3(0.5, 1.0, 0.05))

    hinge = world.spawn()
    var s1 := physics3d.add_joint_hinge(hinge, post, door, Vec3(0.0, 0.0, 0.0), Vec3(-0.5, 0.0, 0.0), Vec3(0.0, 1.0, 0.0))
    var s2 := physics3d.set_joint_contacts(hinge, false)
    var s3 := physics3d.set_joint_limits(hinge, 0.0, 1.57)
    var s4 := physics3d.set_joint_motor(hinge, "velocity", 4.0, 0.0, 10.0, 200.0)
    print(f"st={s1},{s2},{s3},{s4}")

func frame(dt: float):
    frames += 1
    if frames == 90:
        var t := world.get(door, Transform3D)
        if t != null:
            print(f"door={t.rotation.x:.4f},{t.rotation.y:.4f},{t.rotation.z:.4f},{t.rotation.w:.4f}")
        physics3d.set_joint_motor(hinge, "velocity", -4.0, 0.0, 10.0, 200.0)
    if frames == 180:
        var t := world.get(door, Transform3D)
        if t != null:
            print(f"closed={t.rotation.x:.4f},{t.rotation.y:.4f},{t.rotation.z:.4f},{t.rotation.w:.4f}")
"#;
    e.load_buke("door", src).expect("load door script");
    e.run_frames(190, FIXED_DT);
    assert_eq!(errors(&e), Vec::<String>::new(), "{:?}", logs(&e));
    assert_eq!(infos(&e, "[door] st="), vec!["[door] st=0,0,0,0".to_string()]);

    let parse_yaw = |line: &str| -> f32 {
        let vals: Vec<f32> = line.split('=').nth(1).unwrap().split(',').map(|s| s.parse().unwrap()).collect();
        let q = Quat::from_xyzw(vals[0], vals[1], vals[2], vals[3]);
        let fwd = q * Vec3::X;
        (-fwd.z).atan2(fwd.x)
    };
    let open_line = infos(&e, "[door] door=").pop().expect("open line");
    let closed_line = infos(&e, "[door] closed=").pop().expect("closed line");
    let open_yaw = parse_yaw(&open_line);
    let closed_yaw = parse_yaw(&closed_line);
    assert!(open_yaw > 1.3 && open_yaw < 1.65, "door should open to upper limit ~1.57, got {open_yaw}");
    assert!(closed_yaw > -0.1 && closed_yaw < 0.25, "door should close to lower limit ~0.0, got {closed_yaw}");
}

#[test]
fn buke_rope_holds_weight_and_breaks_with_event() {
    let mut e = engine();
    let src = r#"
from engine import world, events, Transform3D
import physics3d
from physics3d import JointBroken

var hook: Entity
var weight: Entity
var rope: Entity
var frames := 0
var broken_count := 0

func init():
    hook = world.spawn()
    world.insert(hook, Transform3D(position = Vec3(0.0, 5.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(hook, "fixed")

    weight = world.spawn()
    world.insert(weight, Transform3D(position = Vec3(0.0, 3.5, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(weight, "dynamic")
    physics3d.add_ball(weight, 0.25)
    physics3d.set_mass(weight, 5.0)

    rope = world.spawn()
    physics3d.add_joint_rope(rope, hook, weight, Vec3(0.0, 0.0, 0.0), Vec3(0.0, 0.0, 0.0), 1.5)

func frame(dt: float):
    frames += 1
    for ev in events.read(JointBroken):
        if ev.entity == rope and ev.body1 == hook and ev.body2 == weight:
            broken_count += 1
            print(f"broken={broken_count},f={ev.force:.1f}")
    if frames == 90:
        var t := world.get(weight, Transform3D)
        if t != null:
            print(f"held_y={t.position.y:.2f}")
        physics3d.set_joint_break_force(rope, 10.0)
    if frames == 150:
        var t := world.get(weight, Transform3D)
        if t != null:
            print(f"fell_y={t.position.y:.2f},n={broken_count}")
"#;
    e.load_buke("rope", src).expect("load rope script");
    e.run_frames(160, FIXED_DT);
    assert_eq!(errors(&e), Vec::<String>::new(), "{:?}", logs(&e));
    let held: f32 = infos(&e, "[rope] held_y=")[0].split('=').nth(1).unwrap().parse().unwrap();
    assert!(held > 3.2 && held < 3.7, "weight should hang on rope near y=3.5, got {held}");

    let broken = infos(&e, "[rope] broken=");
    assert_eq!(broken.len(), 1, "expected exactly 1 JointBroken event, got {broken:?}");
    let fell_line = &infos(&e, "[rope] fell_y=")[0];
    assert!(fell_line.ends_with(",n=1"), "expected n=1, got {fell_line}");
    let fell_y: f32 = fell_line.split('=').nth(1).unwrap().split(',').next().unwrap().parse().unwrap();
    assert!(fell_y < 1.0, "weight should fall after rope snaps, got {fell_y}");
}

#[test]
fn buke_all_joint_kinds_remove_and_host_only_event_trap() {
    let mut e = engine();
    let src = r#"
from engine import world, Transform3D
import physics3d

var a: Entity
var b: Entity
var j: Entity
var none_e: Entity

func init():
    a = world.spawn()
    b = world.spawn()
    j = world.spawn()
    world.insert(a, Transform3D(position = Vec3(0.0, 2.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    world.insert(b, Transform3D(position = Vec3(1.0, 2.0, 0.0), rotation = Vec4(0.0, 0.0, 0.0, 1.0), scale = Vec3(1.0, 1.0, 1.0)))
    physics3d.add_body(a, "fixed")
    physics3d.add_body(b, "dynamic")
    physics3d.add_ball(b, 0.2)

    var s0 := physics3d.add_joint_fixed(j, a, b, Vec3(1.0, 0.0, 0.0), Vec3(0.0, 0.0, 0.0))
    var s1 := physics3d.add_joint_ball(j, a, b, Vec3(1.0, 0.0, 0.0), Vec3(0.0, 0.0, 0.0))
    var s2 := physics3d.add_joint_slider(j, a, b, Vec3(0.0, 0.0, 0.0), Vec3(0.0, 0.0, 0.0), Vec3(1.0, 0.0, 0.0))
    var s3 := physics3d.add_joint_spring(j, a, b, Vec3(0.0, 0.0, 0.0), Vec3(0.0, 0.0, 0.0), 1.0, 20.0, 4.0)
    var s4 := physics3d.set_joint_break_impulse(j, 50.0)
    var s5 := physics3d.remove_joint(j)
    var e1 := physics3d.add_joint_fixed(none_e, a, b, Vec3(0.0, 0.0, 0.0), Vec3(0.0, 0.0, 0.0))
    var e2 := physics3d.add_joint_hinge(j, a, a, Vec3(0.0, 0.0, 0.0), Vec3(0.0, 0.0, 0.0), Vec3(0.0, 1.0, 0.0))
    var e3 := physics3d.add_joint_hinge(j, a, b, Vec3(0.0, 0.0, 0.0), Vec3(0.0, 0.0, 0.0), Vec3(0.0, 0.0, 0.0))
    var e4 := physics3d.add_joint_rope(j, a, b, Vec3(0.0, 0.0, 0.0), Vec3(0.0, 0.0, 0.0), 0.0)
    var e5 := physics3d.set_joint_limits(j, 2.0, 1.0)
    var e6 := physics3d.set_joint_motor(j, "bogus", 0.0, 0.0, 0.0, 1.0)
    print(f"ok={s0},{s1},{s2},{s3},{s4},{s5} err={e1},{e2},{e3},{e4},{e5},{e6}")
"#;
    e.load_buke("kinds", src).expect("load kinds");
    e.run_frames(2, FIXED_DT);
    assert_eq!(errors(&e), Vec::<String>::new(), "{:?}", logs(&e));
    let expected = format!(
        "[kinds] ok={STATUS_OK},{STATUS_OK},{STATUS_OK},{STATUS_OK},{STATUS_OK},{STATUS_OK} err={STATUS_BAD_ENTITY},{STATUS_BAD_ARG},{STATUS_BAD_ARG},{STATUS_BAD_ARG},{STATUS_BAD_ARG},{STATUS_BAD_ARG}"
    );
    assert_eq!(infos(&e, "[kinds] ok="), vec![expected]);
    assert_eq!(e.resources().get::<Physics3D>().unwrap().impulse_joints().len(), 0);

    // Sending host-only `JointBroken` from a script must trap.
    let trap_src = "
from engine import world, events
from physics3d import JointBroken

func init():
    var e := world.spawn()
    events.send(JointBroken(entity = e, body1 = e, body2 = e, impulse = 1.0, force = 60.0))
";
    e.load_buke("forger", trap_src).expect("load forger");
    e.run_frames(1, FIXED_DT);
    assert!(!errors(&e).is_empty(), "sending host-only JointBroken must trap, logs={:?}", logs(&e));
    assert!(e.resources().get::<Physics3D>().is_some(), "Physics3D must remain intact after trap");
}

#[test]
fn buke_mod_joint_cap_enforced() {
    let mut e = engine();
    let src = format!(
        r#"
from engine import world
import physics3d

var a: Entity
var b: Entity
var j: Entity

func init():
    a = world.spawn()
    b = world.spawn()
    j = world.spawn()

func frame(dt: float):
    var hit := 0
    for i in 0..{}:
        var st := physics3d.add_joint_ball(j, a, b, Vec3(0.0, 0.0, 0.0), Vec3(0.0, 0.0, 0.0))
        if st == {STATUS_LIMIT}:
            hit += 1
    print(f"limit={{hit}}")
"#,
        MAX_MOD_OPS_PER_FRAME + 5
    );
    let ms = buke_mod("joint_spam", &["engine.world", "physics3d"], &src);
    e.load_input(LoadInput::Folder { label: "joint_spam", files: &ms, assets: &[] }).expect("load mod");
    e.run_frames(2, FIXED_DT);
    let out = infos(&e, "[joint_spam] limit=");
    assert!(!out.is_empty(), "{:?}", logs(&e));
    assert!(out[0].ends_with("=5"), "expected 5 calls refused by mod cap, got {out:?}");
}

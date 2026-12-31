//! End-to-end Büke scripting, mod permission, rate-limit, queue-order and hot-reload tests for `engine.particles2d`.

use efeengine_core::efa::asm::MemSource;
use efeengine_core::mods::{Grant, LoadError, LoadInput};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{LogLevel, ScriptError};
use efeengine_particles::scripting::{MAX_MOD_CALLS_PER_FRAME, STATUS_LIMIT};
use efeengine_particles::{ParticleEmitter2D, Particles2D, Particles2DPlugin, Particles2DScripts};

const DT: f64 = 1.0 / 60.0;

fn engine() -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    e.add_plugin(Particles2DPlugin).expect("particles2d");
    e.set_mod_policy(|r: &efeengine_core::mods::ModRequest<'_>| {
        Ok(Grant { namespaces: r.manifest.permissions.namespaces.clone(), budget: 50_000_000, ..Grant::default() })
    });
    e
}

fn logs(e: &Engine) -> Vec<(LogLevel, String)> {
    e.scripting().log_lines().map(|l| (l.level, l.text.clone())).collect()
}

fn infos(e: &Engine, needle: &str) -> Vec<String> {
    logs(e).into_iter().filter(|(l, m)| *l == LogLevel::Info && m.contains(needle)).map(|(_, m)| m).collect()
}

fn buke_mod(id: &str, perms: &[&str], main: &str) -> MemSource {
    let list = perms.iter().map(|p| format!("\"{p}\"")).collect::<Vec<_>>().join(", ");
    let toml = format!(
        "[mod]\nid = \"{id}\"\nversion = \"0.1.0\"\n\n[permissions]\nnamespaces = [{list}]\n\n[build]\nentry = \"src/main.buke\"\n"
    );
    MemSource::new().with("mod.toml", &toml).with("src/main.buke", main)
}

#[test]
fn buke_script_bursts_counts_and_clears_emitter() {
    let mut e = engine();
    e.load_buke(
        "main",
        "
from engine import world, Transform, ParticleEmitter2D, particles2d

var em: Entity
var step := 0

func init():
    em = world.spawn()
    world.insert(em, Transform(scale = Vec2(1.0, 1.0)))
    world.insert(em, ParticleEmitter2D(
        lifetime = Vec2(5.0, 5.0),
        speed = Vec2(10.0, 20.0),
        size = Vec2(6.0, 6.0),
        color_start = Vec4(1.0, 1.0, 1.0, 1.0),
        color_end = Vec4(1.0, 1.0, 1.0, 0.0),
    ))
    var st := particles2d.burst(em, 12)
    var bad := particles2d.burst(em, -3)
    print(f\"init_st={st} bad={bad}\")

func frame(dt: float):
    step = step + 1
    if step == 3:
        var c := particles2d.count(em)
        print(f\"live={c}\")
        particles2d.clear(em)
    elif step == 5:
        var c2 := particles2d.count(em)
        print(f\"after_clear={c2}\")
",
    )
    .expect("load buke");
    e.run_frames(8, DT);
    assert!(!infos(&e, "init_st=0 bad=5").is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, "live=12").is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, "after_clear=0").is_empty(), "logs: {:?}", logs(&e));
}

#[test]
fn mod_requires_permission_and_hits_256_call_limit() {
    let mut e = engine();

    // Missing permission: refused at load.
    let denied_src = buke_mod(
        "no_perm",
        &["engine.world"],
        "
from engine import world, particles2d
func init():
    var ent := world.spawn()
    particles2d.burst(ent, 1)
",
    );
    // Missing permission in mod.toml: refused at build/load.
    let err = e.load_input(LoadInput::Folder { label: "no_perm", files: &denied_src, assets: &[] }).unwrap_err();
    assert!(
        matches!(&err, LoadError::Mod(msg) if msg.to_string().contains("engine.particles2d")),
        "expected undeclared namespace error, got {err:?}"
    );

    // Declared in mod.toml, denied by host policy: refused with ScriptError::Disallowed.
    let mut e_strict = Engine::with_config(EngineConfig::headless()).expect("engine");
    e_strict.add_plugin(Particles2DPlugin).expect("particles2d");
    e_strict.set_mod_policy(|_r: &efeengine_core::mods::ModRequest<'_>| {
        Ok(Grant { namespaces: vec!["engine.world".into()], budget: 50_000_000, ..Grant::default() })
    });
    let declared_src = buke_mod(
        "decl_denied",
        &["engine.world", "engine.particles2d"],
        "
from engine import world, particles2d
func init():
    var ent := world.spawn()
    particles2d.burst(ent, 1)
",
    );
    let err2 = e_strict.load_input(LoadInput::Folder { label: "decl_denied", files: &declared_src, assets: &[] }).unwrap_err();
    assert!(
        matches!(err2, LoadError::Script(ScriptError::Disallowed { .. })) || err2.to_string().contains("engine.particles2d"),
        "expected policy denial for engine.particles2d, got {err2:?}"
    );

    // Granted permission: works and caps at MAX_MOD_CALLS_PER_FRAME (256) calls per frame.
    let ok_src = buke_mod(
        "spark_mod",
        &["engine.world", "engine.particles2d"],
        &format!(
            "
from engine import world, Transform, ParticleEmitter2D, particles2d
var done := false
func frame(dt: float):
    if done:
        return
    done = true
    var ent := world.spawn()
    world.insert(ent, Transform(scale = Vec2(1.0, 1.0)))
    world.insert(ent, ParticleEmitter2D(lifetime = Vec2(5.0, 5.0), size = Vec2(4.0, 4.0), color_start = Vec4(1.0, 1.0, 1.0, 1.0)))
    var last := 0
    for i in 0..{}:
        last = particles2d.burst(ent, 1)
    var cnt := particles2d.count(ent)
    print(f\"last={{last}} cnt={{cnt}}\")
",
            MAX_MOD_CALLS_PER_FRAME + 1
        ),
    );
    e.load_input(LoadInput::Folder { label: "spark_mod", files: &ok_src, assets: &[] }).expect("load spark_mod");
    e.run_frames(5, DT);
    assert!(!infos(&e, "last=3 cnt=-3").is_empty(), "logs: {:?}", logs(&e));
    let vs = e.resources().get::<Particles2DScripts>().unwrap().violations();
    assert!(vs.iter().any(|v| v.function == "burst" && v.status == STATUS_LIMIT), "violations: {vs:?}");
    assert!(vs.iter().any(|v| v.function == "count" && v.status == STATUS_LIMIT), "violations: {vs:?}");
}

#[test]
fn hot_reload_drops_stale_queued_ops() {
    let mut e = engine();
    let em = e.world_mut().spawn((Transform::default(), ParticleEmitter2D::default()));
    let id = e
        .load_buke(
            "main",
            "
from engine import world, ParticleEmitter2D, particles2d
var done := false
func frame(dt: float):
    if done:
        return
    done = true
    for ent in world.query(ParticleEmitter2D):
        particles2d.burst(ent, 20)
",
        )
        .expect("load script");
    // Run 1 frame so the script queues `burst(em, 20)` without pumping yet (pump runs in next frame's PreUpdate).
    e.run_frames(1, DT);
    // Hot-reload replaces module generation before pump executes -> queued burst must be dropped.
    e.scripting_mut()
        .reload_buke(
            id,
            "
from engine import particles2d
func frame(dt: float):
    pass
",
        )
        .expect("reload");
    e.run_frames(2, DT);
    assert_eq!(e.resources().get::<Particles2D>().unwrap().count(em), 0, "stale queued burst must be dropped after reload");
}

#[test]
fn queued_ops_apply_in_module_id_then_sequence_order() {
    let mut e = engine();
    let em = e.world_mut().spawn((Transform::default(), ParticleEmitter2D { lifetime: Vec2::splat(5.0), ..Default::default() }));

    // Mod A (lower ModuleId) queues clear, Mod B (higher ModuleId) queues burst.
    // Even if B runs first inside a frame, pump sorts by (module_id, seq) so A's clear runs before B's burst.
    let mod_a = buke_mod(
        "mod_a",
        &["engine.world", "engine.particles2d"],
        "
from engine import world, ParticleEmitter2D, particles2d
var done := false
func frame(dt: float):
    if done:
        return
    done = true
    for ent in world.query(ParticleEmitter2D):
        particles2d.clear(ent)
",
    );
    let mod_b = buke_mod(
        "mod_b",
        &["engine.world", "engine.particles2d"],
        "
from engine import world, ParticleEmitter2D, particles2d
var done := false
func frame(dt: float):
    if done:
        return
    done = true
    for ent in world.query(ParticleEmitter2D):
        particles2d.burst(ent, 7)
",
    );
    e.load_input(LoadInput::Folder { label: "mod_a", files: &mod_a, assets: &[] }).expect("load a");
    e.load_input(LoadInput::Folder { label: "mod_b", files: &mod_b, assets: &[] }).expect("load b");
    e.run_frames(3, DT);
    assert_eq!(e.resources().get::<Particles2D>().unwrap().count(em), 7);
}

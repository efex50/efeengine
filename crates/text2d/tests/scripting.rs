//! End-to-end Büke scripting, mod permission, rate-limit, queue-order, sanitisation, and hot-reload
//! tests for `engine.text2d`.

#![cfg(not(target_arch = "wasm32"))]

use efeengine_core::efa::asm::MemSource;
use efeengine_core::mods::{Grant, LoadError, LoadInput};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{LogLevel, ScriptError};
use efeengine_text2d::scripting::{MAX_MOD_CALLS_PER_FRAME, STATUS_BAD_ARG, STATUS_LIMIT, STATUS_OK};
use efeengine_text2d::{MAX_TEXT_CHARS, Text2DPlugin, Text2DScripts, TextAlign, WorldText};

const DT: f64 = 1.0 / 60.0;

fn engine() -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    e.add_plugin(Text2DPlugin).expect("text2d");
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
fn buke_script_sets_updates_preserves_style_and_removes_world_text() {
    let mut e = engine();
    let existing = e.world_mut().spawn((
        Transform::default(),
        WorldText::new("old", 10.0)
            .with_bold(true)
            .with_align(TextAlign::Center)
            .with_wrap_width(90.0)
            .with_anchor(Vec2::new(0.25, 0.75))
            .with_layer(1),
    ));
    e.load_buke(
        "main",
        "
from engine import world, Transform, text2d

var sign: Entity
var dead: Entity
var step := 0

func init():
    pass

func frame(dt: float):
    step = step + 1
    if step == 1:
        dead = world.spawn()
        world.despawn(dead)
    elif step == 2:
        var existing: Entity
        for ent in world.query(Transform):
            existing = ent
        sign = world.spawn()
        world.insert(sign, Transform(scale = Vec2(1.0, 1.0)))
        var z := 0.0
        var nan := z / z
        var ok := text2d.set(sign, \"Hello\", 14.0, 2, Vec4(0.2, 0.8, 1.0, 0.9))
        var upd := text2d.set(existing, \"Updated\", 18.0, 3, Vec4(1.0, 0.5, 0.0, 1.0))
        var nan_sz := text2d.set(sign, \"bad\", nan, 0, Vec4(1.0, 1.0, 1.0, 1.0))
        var neg_sz := text2d.set(sign, \"bad\", -4.0, 0, Vec4(1.0, 1.0, 1.0, 1.0))
        var bad_col := text2d.set(sign, \"bad\", 8.0, 0, Vec4(1.0, nan, 1.0, 1.0))
        var bad_ent := text2d.remove(dead)
        print(f\"st={ok},{upd},{nan_sz},{neg_sz},{bad_col},{bad_ent}\")
    elif step == 5:
        var r := text2d.remove(sign)
        print(f\"rm={r}\")
",
    )
    .expect("load buke");
    e.run_frames(4, DT);
    assert!(!infos(&e, "st=0,0,5,5,5,1").is_empty(), "logs: {:?}", logs(&e));
    {
        let wt = e.world().get::<&WorldText>(existing).expect("existing WorldText");
        assert_eq!(wt.text, "Updated");
        assert_eq!(wt.size, 18.0);
        assert_eq!(wt.layer, 3);
        assert_eq!(wt.color, [1.0, 0.5, 0.0, 1.0]);
        assert!(wt.bold, "existing bold should be preserved");
        assert_eq!(wt.align, TextAlign::Center, "existing align should be preserved");
        assert_eq!(wt.wrap_width, Some(90.0), "existing wrap_width should be preserved");
        assert_eq!(wt.anchor, Vec2::new(0.25, 0.75), "existing anchor should be preserved");
    }
    assert_eq!(e.world().query::<&WorldText>().iter().count(), 2);

    e.run_frames(4, DT);
    assert!(!infos(&e, "rm=0").is_empty(), "logs: {:?}", logs(&e));
    assert_eq!(e.world().query::<&WorldText>().iter().count(), 1);
}

#[test]
fn mod_requires_permission_sanitises_and_hits_256_call_limit() {
    let mut e = engine();

    let denied_src = buke_mod(
        "no_perm",
        &["engine.world"],
        "
from engine import world, text2d
func init():
    var ent := world.spawn()
    text2d.set(ent, \"x\", 10.0, 0, Vec4(1.0, 1.0, 1.0, 1.0))
",
    );
    let err = e.load_input(LoadInput::Folder { label: "no_perm", files: &denied_src, assets: &[] }).unwrap_err();
    assert!(matches!(&err, LoadError::Mod(msg) if msg.to_string().contains("engine.text2d")), "unexpected error: {err:?}");

    let mut e_strict = Engine::with_config(EngineConfig::headless()).expect("engine");
    e_strict.add_plugin(Text2DPlugin).expect("text2d");
    e_strict.set_mod_policy(|_r: &efeengine_core::mods::ModRequest<'_>| {
        Ok(Grant { namespaces: vec!["engine.world".into()], budget: 50_000_000, ..Grant::default() })
    });
    let decl_denied = buke_mod(
        "decl_denied",
        &["engine.world", "engine.text2d"],
        "
from engine import world, text2d
func init():
    var ent := world.spawn()
    text2d.set(ent, \"x\", 10.0, 0, Vec4(1.0, 1.0, 1.0, 1.0))
",
    );
    let err2 = e_strict.load_input(LoadInput::Folder { label: "decl_denied", files: &decl_denied, assets: &[] }).unwrap_err();
    assert!(
        matches!(err2, LoadError::Script(ScriptError::Disallowed { .. })) || err2.to_string().contains("engine.text2d"),
        "expected policy denial for engine.text2d, got {err2:?}"
    );

    let long_tail = "ş".repeat(MAX_TEXT_CHARS + 50);
    let mod_src = buke_mod(
        "label_mod",
        &["engine.world", "engine.text2d"],
        &format!(
            "
from engine import world, Transform, text2d

var done := false

func frame(dt: float):
    if done:
        return
    done = true
    var ent := world.spawn()
    world.insert(ent, Transform(scale = Vec2(1.0, 1.0)))
    var ok_count := 0
    for i in 0..{MAX_MOD_CALLS_PER_FRAME}:
        if text2d.set(ent, \"X\\u{{0}}Y{long_tail}\", 12.0, 1, Vec4(1.0, 1.0, 1.0, 1.0)) == {STATUS_OK}:
            ok_count = ok_count + 1
    var over := text2d.set(ent, \"over\", 12.0, 1, Vec4(1.0, 1.0, 1.0, 1.0))
    var bad := text2d.set(ent, \"bad\", -1.0, 1, Vec4(1.0, 1.0, 1.0, 1.0))
    print(f\"ok={{ok_count}} over={{over}} bad={{bad}}\")
"
        ),
    );
    e.load_input(LoadInput::Folder { label: "label_mod", files: &mod_src, assets: &[] }).expect("load label_mod");
    e.run_frames(3, DT);
    assert!(
        !infos(&e, &format!("ok={MAX_MOD_CALLS_PER_FRAME} over={STATUS_LIMIT} bad={STATUS_BAD_ARG}")).is_empty(),
        "logs: {:?}",
        logs(&e)
    );
    let mut q = e.world().query::<&WorldText>();
    let wt = q.iter().next().expect("WorldText spawned by mod");
    assert_eq!(wt.text.chars().count(), MAX_TEXT_CHARS);
    assert!(wt.text.starts_with("XY"));
    assert!(!wt.text.contains('\0'));
    let violations = e.resources().get::<Text2DScripts>().expect("scripts").violations();
    assert!(violations.iter().any(|v| v.module == "label_mod" && v.status == STATUS_LIMIT));
}

#[test]
fn hot_reload_drops_stale_queued_ops() {
    let mut e = engine();
    let target = e.world_mut().spawn((Transform::default(),));
    let id = e
        .load_buke(
            "main",
            "
from engine import world, Transform, text2d
var done := false
func frame(dt: float):
    if done:
        return
    done = true
    for ent in world.query(Transform):
        text2d.set(ent, \"from_v1\", 10.0, 0, Vec4(1.0, 1.0, 1.0, 1.0))
",
        )
        .expect("load script");
    // Run 1 frame so the script queues `set` before the next frame's PreUpdate pump runs.
    e.run_frames(1, DT);
    e.scripting_mut()
        .reload_buke(
            id,
            "
from engine import text2d
func frame(dt: float):
    pass
",
        )
        .expect("reload");
    e.run_frames(2, DT);
    assert!(e.world().get::<&WorldText>(target).is_err(), "stale queued op from v1 must be dropped after reload");
}

#[test]
fn queued_ops_apply_in_module_id_then_sequence_order() {
    let mut e = engine();
    let target = e.world_mut().spawn((Transform::default(),));
    let mod_a = buke_mod(
        "mod_a",
        &["engine.world", "engine.text2d"],
        "
from engine import world, Transform, text2d
var done := false
func frame(dt: float):
    if done:
        return
    done = true
    for ent in world.query(Transform):
        text2d.set(ent, \"from_a\", 10.0, 1, Vec4(1.0, 0.0, 0.0, 1.0))
",
    );
    let mod_b = buke_mod(
        "mod_b",
        &["engine.world", "engine.text2d"],
        "
from engine import world, Transform, text2d
var done := false
func frame(dt: float):
    if done:
        return
    done = true
    for ent in world.query(Transform):
        text2d.set(ent, \"from_b\", 12.0, 2, Vec4(0.0, 1.0, 0.0, 1.0))
",
    );
    e.load_input(LoadInput::Folder { label: "mod_a", files: &mod_a, assets: &[] }).expect("load a");
    e.load_input(LoadInput::Folder { label: "mod_b", files: &mod_b, assets: &[] }).expect("load b");
    e.run_frames(3, DT);
    let wt = e.world().get::<&WorldText>(target).expect("WorldText");
    assert_eq!(wt.text, "from_b", "higher module id must apply last");
    assert_eq!(wt.layer, 2);
}

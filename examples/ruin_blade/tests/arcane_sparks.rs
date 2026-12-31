//! Integration tests for the bundled `arcane_sparks` Büke 2D sprite shader mod:
//! deterministic WESL -> WGSL packing against the live API, 1,000-frame workload inside VM
//! budget with many bolts, pause and epoch reset, missing/broken/impostor handling, denied
//! shader grant logging once, Controls switches, and identical gameplay with and without the mod.
#![cfg(not(target_arch = "wasm32"))]

use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use efeengine_core::cache::{CacheConfig, CacheDir};
use efeengine_core::efemod::{Package, ReadLimits, ShaderPermissions};
use efeengine_core::input::{InputEvent, InputEventKind};
use efeengine_core::log::{LogMsg, Logger, set_global_logger};
use efeengine_core::mods::LoadInput;
use efeengine_core::prelude::*;
use efeengine_core::scripting::LogLevel;
use efeengine_shaders::{ShaderOwner, ShaderRegistry, ShaderStatus};
use efeengine_sprite_shaders::PublishedSpriteFrame;
use efescript::pack::{ApiIndex, Packed, pack_dir};
use ruin_blade::mods::{self, Controls};
use ruin_blade::spells::{SpellId, SpellState};
use ruin_blade::ui::{self, Menu, Screen};
use ruin_blade::{Enemy, Game, MagicBolt, Player, rest_at_sanctuary, setup};

const DT: f64 = 1.0 / 60.0;

type LogStore = Arc<Mutex<Vec<(u8, String)>>>;

static LOGS: OnceLock<LogStore> = OnceLock::new();

struct CaptureLogger(LogStore);

impl Logger for CaptureLogger {
    fn logger_name(&self) -> &str {
        "ruin_blade_arcane_sparks_test"
    }
    fn info(&mut self, log: &str) {
        self.0.lock().unwrap().push((1, log.to_owned()));
    }
    fn warn(&mut self, log: &str) {
        self.0.lock().unwrap().push((2, log.to_owned()));
    }
    fn error(&mut self, log: &str) {
        self.0.lock().unwrap().push((3, log.to_owned()));
    }
    fn alert(&mut self, log: &str) {
        self.0.lock().unwrap().push((4, log.to_owned()));
    }
    fn log(&mut self, log: &LogMsg) {
        match log {
            LogMsg::Info(s) => self.info(s),
            LogMsg::Warn(s) => self.warn(s),
            LogMsg::Error(s) => self.error(s),
            LogMsg::Alert(s) => self.alert(s),
        }
    }
}

fn logs() -> &'static LogStore {
    LOGS.get_or_init(|| {
        let store = Arc::new(Mutex::new(Vec::new()));
        set_global_logger(Box::new(CaptureLogger(Arc::clone(&store))));
        store
    })
}

fn headless_game(start_playing: bool) -> Engine {
    let cfg =
        EngineConfig { fixed_dt: DT, script_cache: CacheConfig { disk: CacheDir::Off, ..Default::default() }, ..EngineConfig::headless() };
    let mut engine = Engine::with_config(cfg).expect("headless engine");
    engine.add_plugin(efeengine_ui::UiPlugin::headless()).expect("UiPlugin");
    setup(&mut engine);
    ui::setup(&mut engine, start_playing);
    engine
}

fn mod_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("mods/arcane_sparks")
}

fn pack_arcane_sparks(engine: &Engine) -> Packed {
    let api_json = engine.export_api_index();
    let api = ApiIndex::from_json(&api_json).expect("exported api index parses");
    assert!(api.function("engine.shader", "enable").is_some(), "missing engine.shader.enable");
    assert!(api.function("engine.shader", "status").is_some(), "missing engine.shader.status");
    assert!(api.function("engine.shader", "draw_sprite").is_some(), "missing engine.shader.draw_sprite");
    assert!(api.function("engine.shader", "draw_sprite_ex").is_some(), "missing engine.shader.draw_sprite_ex");
    assert!(api.function("engine.math", "sin").is_some(), "missing engine.math.sin");
    assert!(api.function("engine.math", "cos").is_some(), "missing engine.math.cos");
    assert!(api.function("engine.math", "atan2").is_some(), "missing engine.math.atan2");
    assert!(api.function("ruin_blade.spells", "count").is_some(), "missing ruin_blade.spells.count");
    pack_dir(&mod_dir(), &[&api]).expect("arcane_sparks packs cleanly")
}

fn clear_enemies(engine: &mut Engine) {
    let enemies: Vec<Entity> = engine.world().query::<(Entity, &Enemy)>().iter().flat_map(|(e, en)| [e, en.hp_bar]).collect();
    for e in enemies {
        let _ = engine.world_mut().despawn(e);
    }
}

fn spawn_bolt(engine: &mut Engine, pos: Vec2, vel: Vec2, life: f32, from_player: bool) -> (Entity, SpellId) {
    let tex = engine.resources().get::<Game>().expect("Game").assets.magic_bolt;
    let sid = engine.resources_mut().get_mut::<SpellState>().expect("SpellState").spawn_cast(pos, vel, from_player);
    let e = engine.world_mut().spawn((
        Transform::from_position(pos),
        Sprite { color: [1.0; 4], layer: 8, ..Sprite::new(tex) }.with_size(Vec2::new(14.0, 10.0)),
        MagicBolt { vel, damage: 10, life, from_player },
        sid,
    ));
    (e, sid)
}

fn key(engine: &mut Engine, k: KeyCode, down: bool) {
    let kind = if down { InputEventKind::key_pressed(k) } else { InputEventKind::key_released(k) };
    engine.inject(InputEvent::new(kind));
}

#[derive(Debug, PartialEq)]
struct BoltSnapshot {
    id: i64,
    from_player: bool,
    pos: [f32; 2],
    vel: [f32; 2],
    life: f32,
}

#[derive(Debug, PartialEq)]
struct SimSnapshot {
    player_pos: [f32; 2],
    player_vel: [f32; 2],
    hp: i32,
    mp: f32,
    gold: u32,
    kills: u32,
    enemies_alive: usize,
    enemies: Vec<(i32, [f32; 2])>,
    bolts: Vec<BoltSnapshot>,
    epoch: i64,
    running: bool,
    spell_alive_count: usize,
    spell_events_count: usize,
}

fn snapshot_sim(engine: &Engine) -> SimSnapshot {
    let g = engine.resources().get::<Game>().expect("Game");
    let ptr = engine.world().get::<&Transform>(g.player).expect("player transform");
    let pl = engine.world().get::<&Player>(g.player).expect("player");
    let mut enemies: Vec<(i32, [f32; 2])> =
        engine.world().query::<(&Transform, &Enemy)>().iter().map(|(tr, en)| (en.hp, [tr.position.x, tr.position.y])).collect();
    enemies.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]).then_with(|| a.1[1].total_cmp(&b.1[1])));

    let mut bolts: Vec<BoltSnapshot> = engine
        .world()
        .query::<(&Transform, &MagicBolt, &SpellId)>()
        .iter()
        .map(|(tr, b, sid)| BoltSnapshot {
            id: sid.0,
            from_player: b.from_player,
            pos: [tr.position.x, tr.position.y],
            vel: [b.vel.x, b.vel.y],
            life: b.life,
        })
        .collect();
    bolts.sort_by_key(|b| b.id);

    let spells = engine.resources().get::<SpellState>().expect("SpellState").snapshot();
    SimSnapshot {
        player_pos: [ptr.position.x, ptr.position.y],
        player_vel: [pl.vel.x, pl.vel.y],
        hp: g.stats.hp,
        mp: g.stats.mp,
        gold: g.stats.gold,
        kills: g.kills,
        enemies_alive: g.enemies_alive,
        enemies,
        bolts,
        epoch: spells.epoch,
        running: spells.running,
        spell_alive_count: spells.alive.len(),
        spell_events_count: spells.events.len(),
    }
}

#[test]
fn arcane_sparks_packs_deterministically_with_compiled_wgsl_only() {
    let engine = headless_game(false);
    let first = pack_arcane_sparks(&engine);
    let second = pack_arcane_sparks(&engine);
    assert_eq!(first.bytes, second.bytes, "packing must be deterministic");
    assert_eq!(first.file_name, mods::BUNDLED_FILE);

    let pkg = Package::read(&first.bytes, &ReadLimits::default()).expect("package reads back");
    assert_eq!(pkg.manifest.id, mods::MOD_ID);
    assert_eq!(pkg.manifest.game.as_deref(), Some(mods::GAME));
    assert_eq!(
        pkg.manifest.permissions.namespaces,
        vec!["engine.shader".to_string(), "engine.math".to_string(), "ruin_blade.spells".to_string()]
    );
    assert_eq!(
        pkg.manifest.permissions.shader,
        ShaderPermissions { vertex: false, fragment: true, compute: false, loops: false, textures: false }
    );

    let wgsl = std::str::from_utf8(pkg.asset("shaders/spark.wgsl").expect("compiled wgsl")).expect("utf8");
    assert!(wgsl.contains("fn fs_main"), "missing fragment entry point: {wgsl}");
    assert!(!wgsl.contains("for (") && !wgsl.contains("while (") && !wgsl.contains("loop {"), "shader must have no loops");
    assert!(pkg.asset("shaders/spark.wesl").is_none(), "WESL source must be stripped from package");
}

#[test]
fn bundled_mod_runs_1000_frames_within_budget_and_resets_on_pause_and_epoch() {
    let mut engine = headless_game(true);
    let packed = pack_arcane_sparks(&engine);
    clear_enemies(&mut engine);

    let id = mods::load_bundled_bytes(&mut engine, mods::BUNDLED_FILE, &packed.bytes, true).expect("bundled load succeeds");
    let info = engine.package(id).expect("package info");
    assert!(info.grant.shader.fragment);
    assert!(!info.grant.shader.vertex && !info.grant.shader.compute && !info.grant.shader.loops);
    assert!(!info.grant.jit);
    assert_eq!(info.grant.budget, mods::VM_BUDGET);

    let registry = engine.resources().get::<ShaderRegistry>().expect("ShaderRegistry").clone();
    let published = engine.resources().get::<PublishedSpriteFrame>().expect("PublishedSpriteFrame").clone();

    let mut max_units = 0u64;
    let mut total_units = 0u64;
    let mut peak_quads = 0usize;
    let mut saw_player_quad = false;
    let mut saw_enemy_quad = false;
    let mut saw_burst_quad = false;

    for frame in 0..1000usize {
        // Keep 24+ concurrent bolts aloft (plus wall hits every 40 frames) so the 256-particle
        // pool stays saturated and wraps continuously.
        if frame % 25 == 0 {
            let base = engine.world().get::<&Transform>(engine.resources().get::<Game>().unwrap().player).unwrap().position;
            for i in 0..12 {
                let y = base.y + 8.0 + (i as f32) * 3.0;
                spawn_bolt(&mut engine, Vec2::new(base.x + 12.0, y), Vec2::new(260.0, 0.0), 0.7, true);
                spawn_bolt(&mut engine, Vec2::new(base.x + 140.0, y), Vec2::new(-180.0, 0.0), 0.9, false);
            }
        }
        if frame % 40 == 15 {
            // Spawn bolts directly inside a solid wall at (0, 0) to trigger hit bursts every wave.
            spawn_bolt(&mut engine, Vec2::new(8.0, 8.0), Vec2::new(-100.0, 0.0), 1.0, true);
            spawn_bolt(&mut engine, Vec2::new(8.0, 8.0), Vec2::new(-100.0, 0.0), 1.0, false);
        }

        engine.run_frames(1, DT);

        let mod_info = engine.scripting().modules().into_iter().find(|m| m.id == id).expect("module info");
        let used = mod_info.budget.saturating_sub(mod_info.budget_left);
        assert!(mod_info.budget_left > 0, "mod ran out of VM budget on frame {frame} (budget={})", mod_info.budget);
        max_units = max_units.max(used);
        total_units += used;

        let pf = published.get();
        peak_quads = peak_quads.max(pf.commands.len());
        assert!(pf.commands.len() <= 256, "mod exceeded its 256-particle pool: {}", pf.commands.len());
        for cmd in &pf.commands {
            assert_eq!(cmd.quad.layer, -11, "sparks draw behind LAYER_TILE (-10)");
            if cmd.quad.color[2] > cmd.quad.color[0] {
                saw_player_quad = true;
            }
            if cmd.quad.color[0] > cmd.quad.color[1] {
                saw_enemy_quad = true;
            }
            if cmd.quad.data0[2] > 0.5 {
                saw_burst_quad = true;
            }
        }
    }

    let avg_units = total_units / 1000;
    println!("arcane_sparks 1000-frame workload: avg_units={avg_units} max_units={max_units}/{} peak_quads={peak_quads}", mods::VM_BUDGET);

    let errors: Vec<String> = engine.scripting().log_lines().filter(|l| l.level == LogLevel::Error).map(|l| l.text.clone()).collect();
    assert!(errors.is_empty(), "mod must not trap or log errors: {errors:?}");
    assert_eq!(registry.sprite_snapshot().len(), 1, "spark shader must remain registered and active");
    assert!(peak_quads == 256, "workload should saturate the 256-particle pool, got {peak_quads}");
    assert!(saw_player_quad && saw_enemy_quad && saw_burst_quad, "expected player, enemy, and burst quads");

    // Pause freezes particles (quads stay identical across paused frames).
    if let Some(menu) = engine.resources_mut().get_mut::<Menu>() {
        menu.screen = Screen::Paused;
    }
    engine.run_frames(1, DT);
    let frozen_a: Vec<[f32; 2]> = published.get().commands.iter().map(|c| c.quad.center).collect();
    assert!(!frozen_a.is_empty(), "paused frame should keep existing particles visible");
    engine.run_frames(5, DT);
    let frozen_b: Vec<[f32; 2]> = published.get().commands.iter().map(|c| c.quad.center).collect();
    assert_eq!(frozen_a, frozen_b, "particles must freeze while paused");

    // Epoch change (Sanctuary rest) clears the particle pool.
    if let Some(menu) = engine.resources_mut().get_mut::<Menu>() {
        menu.screen = Screen::Playing;
    }
    let did_rest = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let did_rest_flag = Arc::clone(&did_rest);
    engine
        .add_system(Stage::Update, move |cx: &mut Ctx<'_>| {
            if !did_rest_flag.swap(true, std::sync::atomic::Ordering::SeqCst) {
                rest_at_sanctuary(cx);
            }
        })
        .order(-440);
    engine.run_frames(1, DT);
    assert!(did_rest.load(std::sync::atomic::Ordering::SeqCst));
    assert!(published.get().commands.is_empty(), "epoch reset must clear the particle pool");

    // Unloading removes the sprite shader.
    let report = engine.unload_mods();
    assert!(report.unloaded.iter().any(|n| n == mods::MOD_ID), "mod should unload cleanly: {:?}", report.unloaded);
    engine.run_frames(1, DT);
    assert!(registry.sprite_snapshot().is_empty(), "unload must remove spark shader");
}

#[test]
fn denied_shader_grant_logs_once_and_game_keeps_running() {
    let log_buf = logs();
    let start = log_buf.lock().unwrap().len();

    let mut engine = headless_game(true);
    let packed = pack_arcane_sparks(&engine);

    let id = mods::load_bundled_bytes(&mut engine, mods::BUNDLED_FILE, &packed.bytes, false).expect("denied mod still loads");
    let info = engine.package(id).expect("package info");
    assert!(!info.grant.shader.fragment, "fragment stage must be denied");

    // Fire a bolt and run many frames to confirm denial does not spam or halt gameplay.
    key(&mut engine, KeyCode::K, true);
    engine.run_frames(1, DT);
    key(&mut engine, KeyCode::K, false);
    engine.run_frames(30, DT);

    let registry = engine.resources().get::<ShaderRegistry>().expect("ShaderRegistry").clone();
    assert!(registry.sprite_snapshot().is_empty(), "denied shader must stay out of sprite snapshot");
    let shader_id = (0..=4)
        .find_map(|generation| registry.lookup(&ShaderOwner::Mod { module: id, generation }, "spark"))
        .expect("denied shader registered");
    assert_eq!(registry.status(shader_id), ShaderStatus::Denied);

    let script_lines: Vec<String> = engine.scripting().log_lines().map(|l| l.text.clone()).collect();
    let script_errors: Vec<&String> = engine.scripting().log_lines().filter(|l| l.level == LogLevel::Error).map(|l| &l.text).collect();
    assert!(script_errors.is_empty(), "mod must not trap or log errors: {script_errors:?}");
    let mod_denied: Vec<&String> = script_lines.iter().filter(|s| s.contains("shader.fragment permission denied")).collect();
    assert_eq!(mod_denied.len(), 1, "expected exactly one denied line from mod, got {script_lines:?}");

    let host_lines: Vec<String> = log_buf.lock().unwrap().iter().skip(start).map(|(_, s)| s.clone()).collect();
    let reg_denied: Vec<&String> =
        host_lines.iter().filter(|s| s.contains("arcane_sparks") && s.contains("shader.fragment") && s.contains("denied")).collect();
    assert_eq!(reg_denied.len(), 1, "expected registry denial warning once, got {host_lines:?}");
}

#[test]
fn missing_broken_impostor_and_controls_keep_game_safe() {
    let d = Controls::default();
    assert!(d.mods && d.shader_grant);
    assert_eq!(Controls::parse(|_| None), d);
    let off = Controls::parse(|k| match k {
        "mods" | "shader_grant" => Some("0".to_string()),
        _ => None,
    });
    assert!(!off.mods && !off.shader_grant);
    let cli_override = Controls::parse_native(
        |k| if k == "mods" { Some("1".to_string()) } else { None },
        &["--mods=0".to_string(), "shader_grant=0".to_string()],
    );
    assert!(!cli_override.mods && !cli_override.shader_grant);

    let mut engine = headless_game(true);
    let packed = pack_arcane_sparks(&engine);

    // Disabled switch skips loading cleanly.
    assert!(mods::load_bundled(&mut engine, &off).is_none());

    // Broken package fails cleanly and leaves the policy gate closed.
    assert!(mods::load_bundled_bytes(&mut engine, "broken.efmod", b"not an efmod", true).is_err());

    // Direct load claiming id = "arcane_sparks" and game = "ruin_blade" bypasses the bundled guard.
    let err = engine.load_input(LoadInput::Package { label: "impostor.efmod", bytes: &packed.bytes });
    assert!(err.is_err(), "impostor without bundled guard must be refused namespaces: {err:?}");

    // Game continues running smoothly without any mod loaded.
    key(&mut engine, KeyCode::D, true);
    key(&mut engine, KeyCode::K, true);
    engine.run_frames(1, DT);
    key(&mut engine, KeyCode::K, false);
    engine.run_frames(20, DT);
    key(&mut engine, KeyCode::D, false);

    let registry = engine.resources().get::<ShaderRegistry>().expect("ShaderRegistry").clone();
    assert!(registry.sprite_snapshot().is_empty());
}

#[test]
fn gameplay_state_is_identical_with_and_without_mod() {
    let mut without = headless_game(true);
    let packed = pack_arcane_sparks(&without);

    let mut with_mod = headless_game(true);
    mods::load_bundled_bytes(&mut with_mod, mods::BUNDLED_FILE, &packed.bytes, true).expect("bundled load");

    for frame in 0..120usize {
        if frame == 5 {
            key(&mut without, KeyCode::D, true);
            key(&mut with_mod, KeyCode::D, true);
        }
        if frame == 10 || frame == 40 || frame == 75 {
            key(&mut without, KeyCode::K, true);
            key(&mut with_mod, KeyCode::K, true);
        }
        if frame == 11 || frame == 41 || frame == 76 {
            key(&mut without, KeyCode::K, false);
            key(&mut with_mod, KeyCode::K, false);
        }
        if frame == 50 {
            key(&mut without, KeyCode::D, false);
            key(&mut with_mod, KeyCode::D, false);
        }
        without.run_frames(1, DT);
        with_mod.run_frames(1, DT);
        assert_eq!(snapshot_sim(&without), snapshot_sim(&with_mod), "gameplay state diverged on frame {frame}");
    }

    assert!(snapshot_sim(&with_mod).mp < 60.0, "test should have cast magic bolts");
}

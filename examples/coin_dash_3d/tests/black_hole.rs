//! Part 1 integration tests for the bundled `black_hole` shader mod: WESL -> WGSL packing,
//! ABI/registry validation, Pending state and phase animation, denied grant logging, provenance
//! enforcement against claimed-id impostors, error recovery, unload and `Controls` switches.
#![cfg(not(target_arch = "wasm32"))]

use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use coin_dash_3d::controls::Controls;
use coin_dash_3d::mods;
use coin_dash_3d::setup;
use efeengine_core::cache::{CacheConfig, CacheDir};
use efeengine_core::efemod::{Package, ReadLimits, ShaderPermissions};
use efeengine_core::log::{LogMsg, Logger, set_global_logger};
use efeengine_core::mods::{LoadInput, Loaded};
use efeengine_core::prelude::*;
use efeengine_render3d::{ShaderRegistry, ShaderStatus};
use efescript::pack::{ApiIndex, Packed, pack_dir};

const DT: f64 = 1.0 / 60.0;

type LogStore = Arc<Mutex<Vec<(u8, String)>>>;

static LOGS: OnceLock<LogStore> = OnceLock::new();

struct CaptureLogger(LogStore);

impl Logger for CaptureLogger {
    fn logger_name(&self) -> &str {
        "coin_dash_3d_black_hole_test"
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

fn headless_game() -> Engine {
    let cfg =
        EngineConfig { fixed_dt: DT, script_cache: CacheConfig { disk: CacheDir::Off, ..Default::default() }, ..EngineConfig::headless() };
    let mut engine = Engine::with_config(cfg).expect("headless engine");
    setup(&mut engine, &Controls { lang: Some(coin_dash_3d::text::Lang::En), ..Controls::default() });
    engine
}

fn mod_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("mods/black_hole")
}

fn pack_black_hole(engine: &Engine) -> Packed {
    let api_json = engine.export_api_index();
    let api = ApiIndex::from_json(&api_json).expect("exported api index parses");
    assert!(api.function("engine.shader", "enable").is_some(), "missing engine.shader.enable");
    assert!(api.function("engine.shader", "set4").is_some(), "missing engine.shader.set4");
    assert!(api.function("engine.shader", "status").is_some(), "missing engine.shader.status");
    pack_dir(&mod_dir(), &[&api]).expect("black_hole packs cleanly")
}

#[test]
fn black_hole_packs_deterministically_with_compiled_wgsl_only() {
    let engine = headless_game();
    let first = pack_black_hole(&engine);
    let second = pack_black_hole(&engine);
    assert_eq!(first.bytes, second.bytes, "packing must be deterministic");
    assert_eq!(first.file_name, mods::BUNDLED_FILE);

    let pkg = Package::read(&first.bytes, &ReadLimits::default()).expect("package reads back");
    assert_eq!(pkg.manifest.id, mods::MOD_ID);
    assert_eq!(pkg.manifest.game.as_deref(), Some(mods::GAME));
    assert_eq!(
        pkg.manifest.permissions.shader,
        ShaderPermissions { vertex: false, fragment: true, compute: false, loops: false, textures: false }
    );

    let wgsl = std::str::from_utf8(pkg.asset("shaders/black_hole.wgsl").expect("compiled wgsl")).expect("utf8");
    assert!(wgsl.contains("fn fs_main"), "missing fragment entry point");
    assert!(!wgsl.contains("for (") && !wgsl.contains("while (") && !wgsl.contains("loop {"), "shader must have no loops");
    assert!(pkg.asset("shaders/black_hole.wesl").is_none(), "WESL source must be stripped from package");
}

#[test]
fn bundled_mod_loads_stays_pending_animates_and_unloads() {
    let mut engine = headless_game();
    let packed = pack_black_hole(&engine);

    let id = mods::load_bundled_bytes(&mut engine, mods::BUNDLED_FILE, &packed.bytes, true).expect("bundled load succeeds");
    let info = engine.package(id).expect("package info");
    assert!(info.grant.shader.fragment);
    assert!(!info.grant.shader.vertex && !info.grant.shader.compute);

    engine.run_frames(1, DT);
    let registry = engine.resources().get::<ShaderRegistry>().expect("ShaderRegistry").clone();
    let snap0 = registry.snapshot();
    assert_eq!(snap0.effects.len(), 1, "expected black_hole effect in snapshot");
    let fx0 = &snap0.effects[0];
    assert_eq!(registry.status(fx0.id), ShaderStatus::Pending);
    assert!((fx0.params.slots[0][0] - 1.9799).abs() < 0.01, "x={}", fx0.params.slots[0][0]);
    assert!((fx0.params.slots[0][1] - 2.56).abs() < 0.01, "y={}", fx0.params.slots[0][1]);
    assert!((fx0.params.slots[0][2] - (-0.8)).abs() < 0.01, "z={}", fx0.params.slots[0][2]);
    assert!((fx0.params.slots[0][3] - 1.05).abs() < 0.01, "r={}", fx0.params.slots[0][3]);
    assert!((fx0.params.slots[1][1] - 5.2).abs() < 0.01, "infl={}", fx0.params.slots[1][1]);
    let phase0 = fx0.params.slots[1][0];

    engine.run_frames(10, DT);
    let snap1 = registry.snapshot();
    assert_eq!(snap1.effects.len(), 1);
    let phase1 = snap1.effects[0].params.slots[1][0];
    assert!(phase1 > phase0, "phase must advance with dt: {phase0} -> {phase1}");

    let report = engine.unload_mods();
    assert!(report.unloaded.iter().any(|name| name == mods::MOD_ID), "mod should unload cleanly: {:?}", report.unloaded);
    engine.run_frames(1, DT);
    assert!(registry.snapshot().effects.is_empty(), "unload must remove the effect");
}

#[test]
fn denied_grant_loads_logs_one_line_and_continues() {
    let log_buf = logs();
    let start = log_buf.lock().unwrap().len();

    let mut engine = headless_game();
    let packed = pack_black_hole(&engine);

    let id = mods::load_bundled_bytes(&mut engine, mods::BUNDLED_FILE, &packed.bytes, false).expect("denied mod still loads");
    let info = engine.package(id).expect("package info");
    assert!(!info.grant.shader.fragment, "fragment stage must be denied");

    engine.run_frames(5, DT);
    let registry = engine.resources().get::<ShaderRegistry>().expect("ShaderRegistry").clone();
    assert!(registry.snapshot().effects.is_empty(), "denied effect must never enter frame snapshot");

    let script_lines: Vec<String> = engine.scripting().log_lines().map(|l| l.text.clone()).collect();
    let script_errors: Vec<&String> =
        engine.scripting().log_lines().filter(|l| l.level == efeengine_core::scripting::LogLevel::Error).map(|l| &l.text).collect();
    assert!(script_errors.is_empty(), "mod must not trap or log errors, got {script_errors:?}");
    let mod_lines: Vec<&String> = script_lines.iter().filter(|s| s.contains("shader.fragment permission denied")).collect();
    assert_eq!(mod_lines.len(), 1, "expected exactly one denied line from mod, got {script_lines:?}");

    let lines: Vec<String> = log_buf.lock().unwrap().iter().skip(start).map(|(_, s)| s.clone()).collect();
    let reg_lines: Vec<&String> =
        lines.iter().filter(|s| s.contains("black_hole") && s.contains("shader.fragment") && s.contains("denied")).collect();
    assert!(!reg_lines.is_empty(), "expected registry denial warning, got {lines:?}");
}

#[test]
fn impostor_claiming_black_hole_id_and_failed_load_keep_grant_closed() {
    let mut engine = headless_game();
    let packed = pack_black_hole(&engine);

    // Failed bundled load must not leave the policy gate open.
    assert!(mods::load_bundled_bytes(&mut engine, "broken.efmod", b"not an efmod", true).is_err());

    // Direct load claiming id = "black_hole" and game = "coin_dash_3d" bypasses the bundled source.
    let Loaded::Package(id) =
        engine.load_input(LoadInput::Package { label: "impostor.efmod", bytes: &packed.bytes }).expect("impostor loads as denied")
    else {
        panic!("expected Package");
    };
    let info = engine.package(id).expect("package info");
    assert!(!info.grant.shader.fragment, "policy must not grant fragment by claimed id alone");

    engine.run_frames(2, DT);
    let registry = engine.resources().get::<ShaderRegistry>().expect("ShaderRegistry").clone();
    assert!(registry.snapshot().effects.is_empty());
}

#[test]
fn controls_parse_mods_and_shader_grant_switches() {
    let d = Controls::default();
    assert!(d.mods && d.shader_grant);
    assert_eq!(Controls::parse(|_| None), d);

    let off = Controls::parse(|k| match k {
        "mods" | "shader_grant" => Some("0".to_string()),
        _ => None,
    });
    assert!(!off.mods && !off.shader_grant);

    let on = Controls::parse(|k| match k {
        "mods" | "shader_grant" => Some("1".to_string()),
        _ => None,
    });
    assert!(on.mods && on.shader_grant);

    let mut engine = headless_game();
    assert!(mods::load_bundled(&mut engine, &off).is_none());
    let registry = engine.resources().get::<ShaderRegistry>().expect("ShaderRegistry").clone();
    assert!(registry.snapshot().effects.is_empty());
}

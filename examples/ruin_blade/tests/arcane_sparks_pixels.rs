//! Offscreen pixel tests for the bundled `arcane_sparks` mod on Vulkan and GL: the bolts of both
//! owners get a trail and an impact burst in their own colour, the sparks only add light, a denied
//! grant and settled sparks leave the picture of the game without mods. A backend without an adapter
//! is skipped. `EFE_KEEP_SHOTS=<folder>` keeps the raw pictures.
#![cfg(not(target_arch = "wasm32"))]

use std::path::Path;
use std::process::Command;

use efeengine_core::cache::{CacheConfig, CacheDir};
use efeengine_core::capture::{self, CaptureConfig};
use efeengine_core::prelude::*;
use efeengine_core::render::OffscreenGpu;
use efeengine_core::scripting::ModuleId;
use efeengine_shaders::{ShaderOwner, ShaderRegistry, ShaderStatus};
use efescript::pack::{ApiIndex, pack_dir};
use ruin_blade::spells::SpellState;
use ruin_blade::{Enemy, Game, MagicBolt, mods, setup, ui};

const CHILD: &str = "EFE_RUIN_BLADE_PIXELS_CHILD";
const SIZE: (u32, u32) = (640, 360);
const FPS: u32 = 60;

type Pixels = Vec<[u8; 3]>;

/// The game without enemies, with one bolt of the player and one of an enemy flying apart.
fn scene() -> Engine {
    let cfg = EngineConfig {
        offscreen: true,
        size: SIZE,
        fixed_dt: 1.0 / f64::from(FPS),
        script_cache: CacheConfig { disk: CacheDir::Off, ..Default::default() },
        ..EngineConfig::new("ruin_blade pixels")
    };
    let mut e = Engine::with_config(cfg).expect("offscreen engine");
    e.add_plugin(efeengine_ui::UiPlugin::headless()).expect("UiPlugin");
    setup(&mut e);
    ui::setup(&mut e, true);
    let enemies: Vec<Entity> = e.world().query::<(Entity, &Enemy)>().iter().flat_map(|(id, enemy)| [id, enemy.hp_bar]).collect();
    for id in enemies {
        let _ = e.world_mut().despawn(id);
    }
    let (tex, spawn) = {
        let game = e.resources().get::<Game>().expect("Game");
        (game.assets.magic_bolt, game.map.player_spawn)
    };
    for (offset, vel, from_player) in [(Vec2::new(60.0, 25.0), -320.0, true), (Vec2::new(10.0, 60.0), 230.0, false)] {
        let (pos, vel) = (spawn + offset, Vec2::new(vel, 0.0));
        let id = e.resources_mut().get_mut::<SpellState>().expect("SpellState").spawn_cast(pos, vel, from_player);
        let bolt = MagicBolt { vel, damage: 1, life: 0.6, from_player };
        let sprite = Sprite { layer: 8, ..Sprite::new(tex) }.with_size(Vec2::new(16.0, 11.0));
        e.world_mut().spawn((Transform::from_position(pos), sprite, bolt, id));
    }
    e
}

fn pack_mod(engine: &Engine) -> Vec<u8> {
    let api = ApiIndex::from_json(&engine.export_api_index()).expect("exported api index parses");
    pack_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("mods/arcane_sparks"), &[&api]).expect("arcane_sparks packs").bytes
}

fn init_gpu(e: &mut Engine) {
    let mut fut = std::pin::pin!(e.init_graphics());
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    while !fut.as_mut().poll(&mut cx).is_ready() {
        std::thread::yield_now();
    }
}

/// Pictures after 0.2 s (both trails), 0.5 s (a burst at the wall) and 1.5 s (everything settled).
fn shoot(e: &mut Engine, backend: &str, tag: &str, module: Option<(ModuleId, ShaderStatus)>) -> [Pixels; 3] {
    let keep = std::env::var_os("EFE_KEEP_SHOTS").map(std::path::PathBuf::from);
    let root = keep.clone().unwrap_or_else(std::env::temp_dir);
    let dir = root.join(format!("efe-ruin-pix-{}-{backend}-{tag}", std::process::id()));
    init_gpu(e);
    let mut pictures = Vec::new();
    for (i, frames) in [12, 18, 60].into_iter().enumerate() {
        e.run_frames(frames, 1.0 / f64::from(FPS));
        let (w, h, rgba) = capture::screenshot(e).expect("screenshot");
        assert_eq!((w, h), SIZE);
        if keep.is_some() {
            std::fs::create_dir_all(&dir).expect("folder of the pictures");
            std::fs::write(dir.join(format!("{i}.rgba")), &rgba).expect("keep picture");
        }
        pictures.push(rgba.as_chunks::<4>().0.iter().map(|&[r, g, b, _]| [r, g, b]).collect());
    }
    if let Some((module, wanted)) = module {
        assert_eq!(status(e, module), wanted, "{backend}");
    }
    // Last, because it shuts the engine down; it reports which adapter drew the pictures.
    let report = capture::run(e, &CaptureConfig { seconds: 0.1, fps: FPS, ..CaptureConfig::new(&dir) }).expect("capture");
    let wanted = if backend == "gl" { "(Gl)" } else { "(Vulkan)" };
    assert!(report.adapter.ends_with(wanted), "asked for {backend}, got {}", report.adapter);
    if keep.is_none() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    pictures.try_into().expect("three pictures")
}

/// Pixels that got clearly brighter with a cyan and with a magenta tint; nothing may get darker.
fn tints(backend: &str, on: &Pixels, off: &Pixels) -> (usize, usize) {
    let (mut cyan, mut magenta) = (0, 0);
    for (a, b) in on.iter().zip(off) {
        let d: [i32; 3] = std::array::from_fn(|c| i32::from(a[c]) - i32::from(b[c]));
        assert!(d.iter().all(|&d| d >= -1), "{backend}: sparks darkened a pixel: {b:?} -> {a:?}");
        cyan += usize::from(d[1] > 20 && d[1] > d[0] * 2);
        magenta += usize::from(d[0] > 20 && d[0] > d[1] * 2);
    }
    (cyan, magenta)
}

fn differing(a: &Pixels, b: &Pixels) -> usize {
    a.iter().zip(b).filter(|(a, b)| a != b).count()
}

fn status(e: &Engine, module: ModuleId) -> ShaderStatus {
    let registry = e.resources().get::<ShaderRegistry>().expect("ShaderRegistry");
    let id = (0u64..=4).find_map(|generation| registry.lookup(&ShaderOwner::Mod { module, generation }, "spark"));
    registry.status(id.expect("the mod's shader is registered"))
}

fn check(backend: &str) {
    let mut off_e = scene();
    let bytes = pack_mod(&off_e);
    let off = shoot(&mut off_e, backend, "off", None);

    let mut on_e = scene();
    let id = mods::load_bundled_bytes(&mut on_e, mods::BUNDLED_FILE, &bytes, true).expect("mod loads");
    let on = shoot(&mut on_e, backend, "on", Some((id, ShaderStatus::Ready)));
    let trails = tints(backend, &on[0], &off[0]);
    assert!(trails.0 > 150 && trails.1 > 150, "{backend}: trails too weak: {trails:?}");
    let later = tints(backend, &on[1], &off[1]);
    assert!(later.0 + later.1 > 300, "{backend}: later sparks too weak: {later:?}");
    assert_eq!(differing(&on[2], &off[2]), 0, "{backend}: settled sparks left something behind");

    let mut denied_e = scene();
    let id = mods::load_bundled_bytes(&mut denied_e, mods::BUNDLED_FILE, &bytes, false).expect("denied mod loads");
    let denied = shoot(&mut denied_e, backend, "denied", Some((id, ShaderStatus::Denied)));
    for (denied, off) in denied.iter().zip(&off) {
        assert_eq!(differing(denied, off), 0, "{backend}: a denied shader changed the picture");
    }
    println!("checked arcane_sparks on {backend}: trails={trails:?} later={later:?}");
}

fn on(backend: &str, test: &str) {
    if std::env::var(CHILD).as_deref() == Ok(backend) {
        if let Err(e) = OffscreenGpu::new((4, 4)) {
            println!("no {backend} adapter here, skipped: {e}");
            return;
        }
        check(backend);
        return;
    }
    let out = Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact", "--nocapture"])
        .env(CHILD, backend)
        .env("WGPU_BACKEND", backend)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .unwrap();
    let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{log}");
    for line in log.lines().filter(|l| l.starts_with("checked arcane_sparks") || l.contains("skipped")) {
        eprintln!("{line}");
    }
}

#[test]
fn arcane_sparks_on_vulkan() {
    on("vulkan", "arcane_sparks_on_vulkan");
}

#[test]
fn arcane_sparks_on_gl() {
    on("gl", "arcane_sparks_on_gl");
}

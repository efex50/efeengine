//! Offscreen pixel tests for the bundled `black_hole` shader mod on Vulkan and GL:
//! status reaches `Ready`, dark centre and warm photon ring appear, the scene around the hole
//! differs from mods off while far pixels and the HUD stay unchanged, a nearer object covers the
//! hole, denied grant loads with `Denied` status and one log line leaving the picture unchanged,
//! and unload restores the exact baseline picture. A backend without an adapter is skipped.
#![cfg(not(target_arch = "wasm32"))]

use std::path::Path;
use std::process::Command;

use coin_dash_3d::controls::Controls;
use coin_dash_3d::text::Lang;
use coin_dash_3d::view::View;
use coin_dash_3d::{Screen, Session, mods, setup};
use efeengine_core::cache::{CacheConfig, CacheDir};
use efeengine_core::capture::{self, CaptureConfig};
use efeengine_core::glam::{Mat4, Quat};
use efeengine_core::prelude::*;
use efeengine_core::render::OffscreenGpu;
use efeengine_core::scripting::LogLevel;
use efeengine_render3d::contract::{MaterialAsset, ModelAsset, ModelNode, ModelPart};
use efeengine_render3d::{Assets3D, ShaderOwner, ShaderRegistry, ShaderStatus, fixtures};
use efescript::pack::{ApiIndex, pack_dir};

const CHILD: &str = "EFE_COIN_DASH_PIXELS_CHILD";
const SIZE: (u32, u32) = (1280, 720);
const DT: f64 = 1.0 / 30.0;
/// Largest channel difference a rounded pixel may have.
const FAR_ROUNDING: u8 = 1;
const HUD_BOX: (u32, u32, u32, u32) = (12, 12, 210, 96);

struct Shot {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl Shot {
    fn at(&self, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * self.width + x) * 4) as usize;
        [self.pixels[i], self.pixels[i + 1], self.pixels[i + 2]]
    }
}

fn mod_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("mods/black_hole")
}

fn game_engine() -> Engine {
    let cfg = EngineConfig {
        offscreen: true,
        size: SIZE,
        fixed_dt: DT,
        script_cache: CacheConfig { disk: CacheDir::Off, ..Default::default() },
        ..EngineConfig::new("coin_dash_3d pixels")
    };
    let mut e = Engine::with_config(cfg).expect("offscreen engine");
    setup(
        &mut e,
        &Controls { autoplay: false, fallback_ui: true, lang: Some(Lang::En), mods: false, shader_grant: true, ..Controls::default() },
    );
    if let Some(session) = e.resources_mut().get_mut::<Session>() {
        session.screen = Screen::Playing;
    }
    e
}

fn pack_mod(engine: &Engine) -> Vec<u8> {
    let api_json = engine.export_api_index();
    let api = ApiIndex::from_json(&api_json).expect("exported api index parses");
    pack_dir(&mod_dir(), &[&api]).expect("black_hole packs cleanly").bytes
}

fn init_gpu(e: &mut Engine) {
    {
        let mut fut = std::pin::pin!(e.init_graphics());
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if fut.as_mut().poll(&mut cx).is_ready() {
                break;
            }
            std::thread::yield_now();
        }
    }
    assert!(capture::screenshot(e).is_some(), "offscreen graphics did not initialise");
}

fn shoot(e: &mut Engine, backend: &str, tag: &str, seconds: f64) -> Shot {
    let dir = std::env::temp_dir().join(format!("efe-cd3d-pix-{}-{backend}-{tag}", std::process::id()));
    let report = capture::run(e, &CaptureConfig { seconds, fps: 30, ..CaptureConfig::new(&dir) }).expect("capture");
    let _ = std::fs::remove_dir_all(&dir);
    let wanted = if backend == "gl" { "(Gl)" } else { "(Vulkan)" };
    assert!(report.adapter.ends_with(wanted), "asked for {backend}, got {}", report.adapter);
    let (width, height, pixels) = capture::screenshot(e).expect("screenshot");
    Shot { width, height, pixels }
}

fn shoot_frames(e: &mut Engine, frames: usize) -> Shot {
    e.run_frames(frames, DT);
    let (width, height, pixels) = capture::screenshot(e).expect("screenshot");
    Shot { width, height, pixels }
}

fn project_hole(e: &mut Engine, world: Vec3, radius_m: f32) -> (Vec2, f32, Vec3) {
    let cam_ent = e.resources().get::<View>().expect("View").camera;
    let (eye, rot, fov_y) = {
        let (cam, tr) = e.world_mut().query_one_mut::<(&Camera, &Transform3D)>(cam_ent).expect("camera components");
        (Vec3::from_array(tr.position), Quat::from_array(tr.rotation), cam.fov_y)
    };
    let view = Mat4::from_rotation_translation(rot, eye).inverse();
    let v = view.transform_point3(world);
    let depth = -v.z;
    assert!(depth > 0.5, "hole must be in front of camera: depth={depth}");
    let scale = (SIZE.1 as f32 * 0.5) / (fov_y * 0.5).tan() / depth;
    let center = Vec2::new(SIZE.0 as f32 * 0.5 + v.x * scale, SIZE.1 as f32 * 0.5 - v.y * scale);
    (center, radius_m * scale, eye)
}

fn brightness(c: [u8; 3]) -> i32 {
    i32::from(c[0]) + i32::from(c[1]) + i32::from(c[2])
}

fn max_diff(a: [u8; 3], b: [u8; 3]) -> u8 {
    a[0].abs_diff(b[0]).max(a[1].abs_diff(b[1])).max(a[2].abs_diff(b[2]))
}

fn spawn_blue_occluder(e: &mut Engine, pos: Vec3, scale: f32) {
    let blue = MaterialAsset { base_color: [0.05, 0.25, 1.0, 1.0], unlit: true, ..MaterialAsset::default() };
    let model = ModelAsset {
        geometries: vec![fixtures::cube()],
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        materials: vec![blue],
        parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
        ..ModelAsset::default()
    };
    let mesh = e.resources_mut().get_mut::<Assets3D>().expect("Assets3D").add_glb(&fixtures::write_glb(&model)).expect("cube glb");
    let mut tr = Transform3D::from_position(pos);
    tr.scale = [scale; 3];
    e.world_mut().spawn((mesh, tr));
}

fn check(backend: &str) {
    // 1. Baseline without mods (live engine so unload can be compared at the exact same frame).
    let mut off_engine = game_engine();
    let packed = pack_mod(&off_engine);
    init_gpu(&mut off_engine);
    let off = shoot_frames(&mut off_engine, 15);

    // 2. Active mod reaches Ready, draws dark centre + bright photon ring, distorts nearby scene,
    // keeps far pixels and HUD unchanged, and restores the exact picture after unload.
    let mut on_engine = game_engine();
    let _mod_id = mods::load_bundled_bytes(&mut on_engine, mods::BUNDLED_FILE, &packed, true).expect("bundled load");
    init_gpu(&mut on_engine);
    let on = shoot_frames(&mut on_engine, 15);

    let registry = on_engine.resources().get::<ShaderRegistry>().expect("ShaderRegistry").clone();
    let snap = registry.snapshot();
    assert_eq!(snap.effects.len(), 1, "{backend}: expected one active effect");
    let fx = &snap.effects[0];
    assert_eq!(registry.status(fx.id), ShaderStatus::Ready, "{backend}: shader must reach Ready");
    assert!(on_engine.scripting().log_lines().any(|l| l.text.contains("black hole effect ready")), "{backend}: expected ready log line");

    let bh_pos = Vec3::new(fx.params.slots[0][0], fx.params.slots[0][1], fx.params.slots[0][2]);
    let bh_radius = fx.params.slots[0][3];
    let infl_mul = fx.params.slots[1][1];
    let (center, radius_px, eye) = project_hole(&mut on_engine, bh_pos, bh_radius);

    // Dark centre (above the tilted front accretion disc).
    let mut core_sum = 0i64;
    let mut core_base_sum = 0i64;
    let mut core_n = 0i64;
    // Bright warm photon ring hugging r = 1.02.
    let mut ring_max = 0i32;
    let mut ring_warm = 0usize;
    let mut ring_base_sum = 0i64;
    let mut ring_sum = 0i64;
    let mut ring_n = 0i64;
    // Lensed surrounding scene.
    let mut lens_diff = 0usize;
    // Far pixels strictly outside the influence radius.
    let mut far_n = 0usize;
    let mut far_bad = 0usize;
    let mut far_worst = 0u8;

    let infl_px = (infl_mul + 0.25) * radius_px;
    for y in 0..on.height {
        for x in 0..on.width {
            let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
            let d = p.distance(center);
            let r = d / radius_px;
            let a = on.at(x, y);
            let b = off.at(x, y);

            if r < 0.55 && p.y < center.y - 0.1 * radius_px {
                core_sum += i64::from(brightness(a));
                core_base_sum += i64::from(brightness(b));
                core_n += 1;
            } else if (0.95..=1.12).contains(&r) {
                let lum = brightness(a);
                ring_max = ring_max.max(lum);
                ring_sum += i64::from(lum);
                ring_base_sum += i64::from(brightness(b));
                ring_n += 1;
                if a[0] > 180 && a[0] > a[2].saturating_add(25) {
                    ring_warm += 1;
                }
            } else if (1.6..=3.8).contains(&r) && max_diff(a, b) > 15 {
                lens_diff += 1;
            } else if d > infl_px {
                far_n += 1;
                far_worst = far_worst.max(max_diff(a, b));
                if max_diff(a, b) > 0 {
                    far_bad += 1;
                }
            }
        }
    }
    assert!(core_n > 200, "{backend}: too few core samples ({core_n}) at {center:?} R={radius_px}");
    let core_avg = core_sum as f32 / core_n as f32;
    let core_base_avg = core_base_sum as f32 / core_n as f32;
    assert!(core_avg < 25.0 && core_base_avg > core_avg + 100.0, "{backend}: core not dark: {core_avg:.1} vs base {core_base_avg:.1}");

    assert!(ring_n > 200, "{backend}: too few ring samples ({ring_n})");
    let ring_avg = ring_sum as f32 / ring_n as f32;
    let ring_base_avg = ring_base_sum as f32 / ring_n as f32;
    assert!(
        ring_max > 500 && ring_warm > 100 && ring_avg > ring_base_avg + 40.0,
        "{backend}: photon ring weak: max={ring_max} warm={ring_warm} avg={ring_avg:.1} vs base={ring_base_avg:.1}"
    );
    assert!(lens_diff > 5_000, "{backend}: surrounding lensing too weak: {lens_diff} pixels differ");
    // Exact on a GPU; llvmpipe's GL rounds a stray pixel differently on the way through the effect target.
    assert!(
        far_n > 50_000 && far_bad <= 3 && far_worst <= FAR_ROUNDING,
        "{backend}: far pixels changed outside influence: {far_bad}/{far_n}, by up to {far_worst}"
    );

    // HUD area unchanged (and strictly outside the hole's influence here).
    let mut hud_bad = 0usize;
    let mut hud_nonflat = 0usize;
    let first_hud = off.at(HUD_BOX.0, HUD_BOX.1);
    for y in HUD_BOX.1..HUD_BOX.3 {
        for x in HUD_BOX.0..HUD_BOX.2 {
            let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
            assert!(p.distance(center) > infl_px, "{backend}: HUD overlaps influence at {p:?}");
            if off.at(x, y) != first_hud {
                hud_nonflat += 1;
            }
            if on.at(x, y) != off.at(x, y) {
                hud_bad += 1;
            }
        }
    }
    assert!(hud_nonflat > 500, "{backend}: HUD box looks empty");
    assert_eq!(hud_bad, 0, "{backend}: HUD changed ({hud_bad} pixels)");

    // Unload restores the exact picture (advance off_engine by the exact same extra capture step).
    let report = on_engine.unload_mods();
    assert!(report.unloaded.iter().any(|n| n == mods::MOD_ID), "{backend}: mod did not unload: {:?}", report.unloaded);
    assert!(registry.snapshot().effects.is_empty(), "{backend}: effects remain right after unload");
    let unloaded = shoot_frames(&mut on_engine, 6);
    assert!(registry.snapshot().effects.is_empty(), "{backend}: effects remain after unload");
    let off_after = shoot_frames(&mut off_engine, 6);
    let mut restore_bad = 0usize;
    for y in 0..unloaded.height {
        for x in 0..unloaded.width {
            if unloaded.at(x, y) != off_after.at(x, y) {
                restore_bad += 1;
            }
        }
    }
    let (cx, cy) = (center.x as u32, center.y as u32);
    assert_eq!(
        restore_bad,
        0,
        "{backend}: unload did not restore picture ({restore_bad} px): on={:?} unloaded={:?} off={:?} off_after={:?}",
        on.at(cx, cy),
        unloaded.at(cx, cy),
        off.at(cx, cy),
        off_after.at(cx, cy),
    );

    // 3. Nearer object covers the hole (zero bleeding of shadow, ring or lensing over foreground).
    let occluder_pos = bh_pos + (eye - bh_pos).normalize() * 2.5;
    let mut occ_off_e = game_engine();
    spawn_blue_occluder(&mut occ_off_e, occluder_pos, 1.8);
    let occ_off = shoot(&mut occ_off_e, backend, "occ-off", 0.5);

    let mut occ_on_e = game_engine();
    spawn_blue_occluder(&mut occ_on_e, occluder_pos, 1.8);
    mods::load_bundled_bytes(&mut occ_on_e, mods::BUNDLED_FILE, &packed, true).expect("occ mod load");
    let occ_on = shoot(&mut occ_on_e, backend, "occ-on", 0.5);

    let mut blue_px = 0usize;
    let mut blue_bad = 0usize;
    for y in 0..occ_off.height {
        for x in 0..occ_off.width {
            let b = occ_off.at(x, y);
            let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
            if p.distance(center) < radius_px * 1.15 && b[2] > 180 && b[0] < 120 {
                blue_px += 1;
                if occ_on.at(x, y) != b {
                    blue_bad += 1;
                }
            }
        }
    }
    assert!(blue_px > 5_000, "{backend}: occluder did not cover the hole ({blue_px} blue px)");
    assert_eq!(blue_bad, 0, "{backend}: black hole bled over nearer object ({blue_bad}/{blue_px} px)");

    // 4. Denied grant: mod loaded, status Denied, exactly one denied log line, picture equal to mods off.
    let mut denied_e = game_engine();
    let denied_id = mods::load_bundled_bytes(&mut denied_e, mods::BUNDLED_FILE, &packed, false).expect("denied load");
    let pkg = denied_e.package(denied_id).expect("denied package stays loaded");
    assert!(!pkg.grant.shader.fragment, "{backend}: fragment grant must be false");
    let mut denied_off_e = game_engine();
    let denied_off = shoot(&mut denied_off_e, backend, "denied-off", 0.5);
    let denied = shoot(&mut denied_e, backend, "denied", 0.5);

    let denied_reg = denied_e.resources().get::<ShaderRegistry>().expect("ShaderRegistry");
    let denied_shader_id = (0u64..=4)
        .find_map(|generation| denied_reg.lookup(&ShaderOwner::Mod { module: denied_id, generation }, "black_hole"))
        .expect("denied shader should be registered");
    assert_eq!(denied_reg.status(denied_shader_id), ShaderStatus::Denied, "{backend}: status must be Denied");
    assert!(denied_reg.snapshot().effects.is_empty(), "{backend}: denied effect must not render");

    let denied_lines: Vec<String> =
        denied_e.scripting().log_lines().filter(|l| l.text.contains("shader.fragment permission denied")).map(|l| l.text.clone()).collect();
    assert_eq!(denied_lines.len(), 1, "{backend}: expected exactly one denied line, got {denied_lines:?}");
    let script_errs: Vec<String> =
        denied_e.scripting().log_lines().filter(|l| l.level == LogLevel::Error).map(|l| l.text.clone()).collect();
    assert!(script_errs.is_empty(), "{backend}: unexpected script errors: {script_errs:?}");

    let mut denied_bad = 0usize;
    for y in 0..denied.height {
        for x in 0..denied.width {
            if denied.at(x, y) != denied_off.at(x, y) {
                denied_bad += 1;
            }
        }
    }
    assert_eq!(denied_bad, 0, "{backend}: denied picture differs from mods off ({denied_bad} pixels)");

    println!(
        "checked black_hole on {backend}: core={core_avg:.1} (base {core_base_avg:.1}), ring_max={ring_max} warm={ring_warm}, lens_diff={lens_diff}, far_n={far_n}, blue_px={blue_px}"
    );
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
    for line in log.lines().filter(|l| l.starts_with("checked black_hole") || l.contains("skipped")) {
        eprintln!("{line}");
    }
}

#[test]
fn black_hole_on_vulkan() {
    on("vulkan", "black_hole_on_vulkan");
}

#[test]
fn black_hole_on_gl() {
    on("gl", "black_hole_on_gl");
}

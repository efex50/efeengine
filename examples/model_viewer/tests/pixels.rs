//! What the viewer puts on screen through an offscreen engine's real frame, on Vulkan and on GL:
//! fixed samples of the frozen scene, the order of the layers, culled counts, and shapes at
//! square, wide and portrait sizes. A backend without an adapter is skipped. The browser half is
//! `web/run.mjs`.
#![cfg(not(target_arch = "wasm32"))]

use std::process::Command;

use efeengine_core::capture::{self, CaptureConfig};
use efeengine_core::glam::Quat;
use efeengine_core::prelude::*;
use efeengine_core::render::OffscreenGpu;
use efeengine_render3d::contract::{MaterialAsset, ModelAsset, ModelNode, ModelPart};
use efeengine_render3d::{Assets3D, Diagnostics, Render3DPlugin, fixtures};
use efeengine_ui::UiTree;
use model_viewer::{Controls, Orbit};

const CHILD: &str = "EFE_VIEWER_PIXELS_CHILD";

struct Shot {
    width: u32,
    pixels: Vec<u8>,
}

impl Shot {
    fn at(&self, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * self.width + x) * 4) as usize;
        [self.pixels[i], self.pixels[i + 1], self.pixels[i + 2]]
    }

    fn count(&self, x: std::ops::Range<u32>, y: std::ops::Range<u32>, wanted: impl Fn([u8; 3]) -> bool) -> usize {
        y.flat_map(|y| x.clone().map(move |x| (x, y))).filter(|&(x, y)| wanted(self.at(x, y))).count()
    }

    /// Width and height of what matches, over the whole picture.
    fn extent(&self, wanted: impl Fn([u8; 3]) -> bool) -> (u32, u32) {
        let (mut min, mut max) = ((u32::MAX, u32::MAX), (0, 0));
        let height = self.pixels.len() as u32 / 4 / self.width;
        for y in 0..height {
            for x in 0..self.width {
                if wanted(self.at(x, y)) {
                    min = (min.0.min(x), min.1.min(y));
                    max = (max.0.max(x), max.1.max(y));
                }
            }
        }
        assert!(min.0 <= max.0, "nothing matches");
        (max.0 - min.0 + 1, max.1 - min.1 + 1)
    }
}

fn engine(size: (u32, u32)) -> Engine {
    Engine::with_config(EngineConfig { offscreen: true, size, ..EngineConfig::new("viewer pixels") }).unwrap()
}

fn shoot(e: &mut Engine, backend: &str) -> Shot {
    let dir = std::env::temp_dir().join(format!("efe-viewer-{}-{backend}", std::process::id()));
    let report = capture::run(e, &CaptureConfig { seconds: 0.5, fps: 30, ..CaptureConfig::new(&dir) }).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let wanted = if backend == "gl" { "(Gl)" } else { "(Vulkan)" };
    assert!(report.adapter.ends_with(wanted), "asked for {backend}, got {}", report.adapter);
    let (width, _, pixels) = capture::screenshot(e).unwrap();
    Shot { width, pixels }
}

/// The frozen scene with the engine-drawn UI.
fn viewer(size: (u32, u32)) -> Engine {
    let mut e = engine(size);
    model_viewer::install_with(&mut e, &Controls { freeze: Some(1.5), fallback_ui: true, ..Controls::default() });
    e
}

/// Name, spot, expected colour, tolerance per channel (4 for flat colours, 8 for lit ones).
const SAMPLES: &[(&str, u32, u32, [u8; 3], u8)] = &[
    ("clear colour", 600, 60, [33, 39, 53], 4),
    ("lit ground", 312, 372, [80, 73, 66], 8),
    ("red sphere", 280, 296, [244, 65, 56], 8),
    ("blue sphere", 404, 232, [62, 92, 176], 8),
    ("normal-mapped panel", 283, 200, [50, 113, 100], 8),
    ("unlit lamp marker", 248, 231, [255, 225, 149], 4),
    ("translucent sprite over the ground", 385, 328, [203, 74, 136], 4),
    ("debug line over the sprite", 385, 341, [26, 255, 26], 4),
    ("UI panel", 215, 100, [37, 42, 52], 4),
];

fn samples_and_order(backend: &str) {
    let mut e = viewer((640, 480));
    let shot = shoot(&mut e, backend);
    let wrong: Vec<String> = SAMPLES
        .iter()
        .filter_map(|&(name, x, y, want, tolerance)| {
            let got = shot.at(x, y);
            got.iter().zip(want).any(|(g, w)| g.abs_diff(w) > tolerance).then(|| format!("{name}: want {want:?}, got {got:?}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{backend}: {wrong:#?}");
    // the fetched crystal's teal stripes on the crate, and the world label's white over the sphere
    let teal = shot.count(300..345, 165..205, |[r, g, b]| r < 60 && g > 150 && b > 120);
    assert!(teal > 40, "fetched model: {teal} pixels");
    let label = shot.count(315..480, 280..298, |c| c.iter().all(|&v| v > 235));
    assert!(label > 100, "world label: {label} pixels");
    let stats = e.resources().get::<Diagnostics>().and_then(|d| d.stats(0)).unwrap();
    assert_eq!((stats.instances, stats.culled_parts), (9, 0));

    // under the panel there is mesh: without the panel the same spot shows it
    let mut e = viewer((640, 480));
    let ui = e.resources_mut().get_mut::<UiTree>().unwrap();
    let layer = ui.layer("viewer", efeengine_ui::Layer::top_left(0));
    ui.set_visible(layer, false);
    let bare = shoot(&mut e, backend);
    let under = bare.at(235, 200);
    assert!(under[1] > under[0] + 30, "the panel mesh is under the UI: {under:?}");
    assert_eq!(shot.at(235, 200), [37, 42, 52]);
}

/// Zoomed all the way in and then looking past the table, parts leave the view and are not drawn.
fn culling(backend: &str) {
    let counts = |target_x: f32| {
        let mut e = viewer((640, 480));
        let orbit = e.resources_mut().get_mut::<Orbit>().unwrap();
        orbit.target.x = target_x;
        orbit.zoom(100.0);
        shoot(&mut e, backend);
        let stats = e.resources().get::<Diagnostics>().and_then(|d| d.stats(0)).unwrap();
        assert_eq!(stats.instances + stats.culled_parts, 9);
        assert_eq!(stats.draw_calls, stats.instances);
        stats.culled_parts
    };
    let near = counts(0.0);
    let aside = counts(3.0);
    let away = counts(60.0);
    assert!(near < aside && aside < away, "culled: {near}, {aside}, {away}");
    assert_eq!(away, 9);
}

/// A red cube seen face on, turned about the view axis, keeps equal sides at any window shape.
fn shapes(backend: &str) {
    for size in [(480, 480), (800, 400), (400, 800)] {
        for turn in [0.0, std::f32::consts::FRAC_PI_4] {
            let mut e = engine(size);
            e.add_plugin(Render3DPlugin::default()).unwrap();
            let red = MaterialAsset { base_color: [1.0, 0.0, 0.0, 1.0], unlit: true, ..MaterialAsset::default() };
            let cube = ModelAsset {
                geometries: vec![fixtures::cube()],
                nodes: vec![ModelNode { parent: None, local: efeengine_core::glam::Mat4::IDENTITY.to_cols_array_2d() }],
                materials: vec![red],
                parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
                ..ModelAsset::default()
            };
            let model = e.resources_mut().get_mut::<Assets3D>().unwrap().add_glb(&fixtures::write_glb(&cube)).unwrap();
            let mut transform = Transform3D::default();
            transform.set_rotation(Quat::from_rotation_z(turn));
            e.world_mut().spawn((Camera::perspective_3d(), Transform3D::from_position(vec3(0.0, 0.0, 4.0))));
            e.world_mut().spawn((model, transform));
            let (w, h) = shoot(&mut e, backend).extent(|[r, g, _]| r > 200 && g < 40);
            assert!(w > 50 && w.abs_diff(h) <= 2, "{size:?}, turned {turn}: {w} x {h}");
        }
    }
}

fn check(backend: &str) {
    samples_and_order(backend);
    culling(backend);
    shapes(backend);
    println!("checked on {backend}");
}

/// Runs [`check`] in a child process: `WGPU_BACKEND` is per process, and GL must work without a
/// display server.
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
    for line in log.lines().filter(|l| l.starts_with("checked on") || l.contains("skipped")) {
        eprintln!("{line}");
    }
}

#[test]
fn viewer_on_vulkan() {
    on("vulkan", "viewer_on_vulkan");
}

#[test]
fn viewer_on_gl() {
    on("gl", "viewer_on_gl");
}

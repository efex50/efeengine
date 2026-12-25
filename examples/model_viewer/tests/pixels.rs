//! What the viewer puts on screen through an offscreen engine's real frame, on Vulkan and on GL:
//! fixed samples of the frozen scene, the order of the layers, culled counts, shapes at square,
//! wide and portrait sizes, where the shadows fall, that the sky is fixed in the world, behind
//! everything, and that the figure stands as its clips say and its shadow moves with it. A backend without an adapter is skipped. The browser half is
//! `web/run.mjs`.
#![cfg(not(target_arch = "wasm32"))]

use std::process::Command;

use efeengine_core::capture::{self, CaptureConfig};
use efeengine_core::glam::{Mat4, Quat};
use efeengine_core::prelude::*;
use efeengine_core::render::OffscreenGpu;
use efeengine_render3d::contract::{MaterialAsset, ModelAsset, ModelNode, ModelPart};
use efeengine_render3d::{Assets3D, Diagnostics, Render3DPlugin, fixtures};
use efeengine_ui::UiTree;
use model_viewer::{Controls, Orbit, character, sky};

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
    ("sky", 600, 60, [89, 111, 147], 8),
    ("lit ground", 265, 337, [183, 170, 155], 8),
    ("red sphere", 275, 270, [246, 78, 68], 8),
    ("blue sphere", 411, 225, [45, 75, 155], 8),
    ("chrome sphere under the sky", 400, 267, [76, 92, 124], 8),
    ("normal-mapped panel", 262, 172, [52, 121, 109], 8),
    ("the figure's shirt", 456, 236, [19, 73, 7], 8),
    ("translucent sprite over the ground", 385, 328, [203, 74, 136], 4),
    ("debug line over the sprite", 385, 341, [26, 255, 26], 4),
    ("UI panel", 215, 100, [37, 42, 52], 4),
];

const MARKER: [u8; 3] = [255, 225, 149];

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
    let teal = shot.count(300..345, 165..205, |[r, g, b]| r < 20 && g > 90 && b > 70);
    assert!(teal > 40, "fetched model: {teal} pixels");
    let label = shot.count(315..480, 280..298, |c| c.iter().all(|&v| v > 235));
    assert!(label > 100, "world label: {label} pixels");
    let stats = e.resources().get::<Diagnostics>().and_then(|d| d.stats(0)).unwrap();
    assert_eq!((stats.instances, stats.culled_parts), (13, 0));

    // under the panel there is mesh, the lamp's unlit marker among it: without the panel the same
    // spots show them
    let mut e = viewer((640, 480));
    let ui = e.resources_mut().get_mut::<UiTree>().unwrap();
    let layer = ui.layer("viewer", efeengine_ui::Layer::top_left(0));
    ui.set_visible(layer, false);
    let bare = shoot(&mut e, backend);
    let marker = bare.at(247, 222);
    assert!(marker.iter().zip(MARKER).all(|(g, w)| g.abs_diff(w) <= 4), "unlit lamp marker: {marker:?}");
    let under = bare.at(246, 200);
    assert!(under[1] > under[0] + 30, "the panel mesh is under the UI: {under:?}");
    assert_eq!(shot.at(246, 200), [37, 42, 52]);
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
        assert_eq!(stats.instances + stats.culled_parts, 13);
        assert_eq!(stats.draw_calls, stats.instances);
        stats.culled_parts
    };
    let near = counts(0.0);
    let aside = counts(3.0);
    let away = counts(60.0);
    assert!(near < aside && aside < away, "culled: {near}, {aside}, {away}");
    assert_eq!(away, 13);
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

/// The camera of a [`scene`] shot, to say where things of the world are on screen.
struct Projection {
    rotation: Quat,
    eye: Vec3,
    size: Vec2,
    /// Tangent of half the vertical field of view.
    half: f32,
}

impl Projection {
    fn new(yaw: f32) -> Self {
        let orbit = Orbit::default();
        let rotation = Quat::from_rotation_y(yaw) * Quat::from_rotation_x(-orbit.pitch);
        let half = (Camera::perspective_3d().fov_y * 0.5).tan();
        Self { rotation, eye: orbit.target + rotation * (Vec3::Z * orbit.distance), size: vec2(640.0, 480.0), half }
    }

    /// Pixel and depth in front of the camera.
    fn pixel(&self, world: Vec3) -> (Vec2, f32) {
        let view = Mat4::from_rotation_translation(self.rotation, self.eye).inverse().transform_point3(world);
        let aspect = self.size.x / self.size.y;
        let ndc = vec2(view.x / aspect, view.y) / (-view.z * self.half);
        (vec2(ndc.x + 1.0, 1.0 - ndc.y) * 0.5 * self.size, -view.z)
    }

    /// The direction seen through the centre of pixel `(x, y)`.
    fn ray(&self, x: u32, y: u32) -> Vec3 {
        let ndc = vec2(x as f32 + 0.5, y as f32 + 0.5) / self.size * vec2(2.0, -2.0) + vec2(-1.0, 1.0);
        (self.rotation * vec3(ndc.x * self.half * self.size.x / self.size.y, ndc.y * self.half, -1.0)).normalize()
    }
}

/// The frozen 3D scene without the panel. `clear` shows what is behind everything when the sky is
/// off.
fn scene(backend: &str, controls: Controls, clear: Option<[f32; 4]>) -> Shot {
    let mut e = engine((640, 480));
    model_viewer::install_with(&mut e, &Controls { freeze: Some(1.5), fallback_ui: true, panel: false, ..controls });
    if let Some(clear) = clear {
        for camera in &mut e.world_mut().query::<&mut Camera>() {
            camera.clear_color = clear;
        }
    }
    shoot(&mut e, backend)
}

/// Where the turntable's `local` point is at the frozen time.
fn turned(local: Vec3) -> Vec3 {
    Quat::from_rotation_y(0.75) * local
}

const RED: Vec3 = Vec3::new(-1.2, 0.3, 0.6);
const GOLD: Vec3 = Vec3::new(-0.45, 0.3, 1.2);
const CHROME: Vec3 = Vec3::new(0.45, 0.3, 1.2);

fn brightness(c: [u8; 3]) -> i32 {
    c.iter().map(|&v| i32::from(v)).sum()
}

/// The shadows only darken, and they darken the ground where the sun's direction says.
fn shadows(backend: &str) {
    let on = scene(backend, Controls::default(), None);
    let off = scene(backend, Controls { shadows: false, ..Controls::default() }, None);
    let mut darker = 0;
    for y in 0..480 {
        for x in 0..640 {
            let (a, b) = (on.at(x, y), off.at(x, y));
            assert!(a.iter().zip(b).all(|(&a, b)| a <= b.saturating_add(2)), "shadows brighten ({x}, {y}): {b:?} -> {a:?}");
            darker += usize::from(brightness(b) - brightness(a) > 12);
        }
    }
    assert!(darker > 1500, "{darker} pixels in shadow");

    let view = Projection::new(0.0);
    let sun = sky::sun_rotation() * Vec3::Z;
    let cast = |p: Vec3| p - sun * (p.y / sun.y);
    // the far half of each sphere's shadow, which the sphere itself does not hide
    let beyond = |centre: Vec3| {
        let ground = cast(centre);
        ground + (ground - vec3(centre.x, 0.0, centre.z)) * 0.6
    };
    let spots = [
        ("red sphere", beyond(turned(RED))),
        ("gold sphere", beyond(turned(GOLD))),
        ("cube", cast(vec3(0.0, 0.7, 0.0))),
        ("panel", cast(turned(vec3(0.0, 0.7, -1.4)))),
    ];
    for (name, spot) in spots {
        let (at, _) = view.pixel(spot);
        let (x, y) = (at.x as u32, at.y as u32);
        let (a, b) = (on.at(x, y), off.at(x, y));
        assert!(brightness(b) - brightness(a) > 25, "no shadow of the {name} at ({x}, {y}): {b:?} -> {a:?}");
    }
}

/// The sky is painted on the world: what is seen through a pixel is the cube map's colour in that
/// direction, however the camera is turned. It shows only where nothing else is, except that the
/// metals take their colour from it.
fn sky_stays(backend: &str) {
    let magenta = Some([1.0, 0.0, 1.0, 1.0]);
    let encode = |c: f32| {
        let c = c.clamp(0.0, 1.0);
        ((if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }) * 255.0).round() as u8
    };
    let mut seen = Vec::new();
    for yaw in [0.0, 0.9, 2.6] {
        let on = scene(backend, Controls { yaw, ..Controls::default() }, magenta);
        let off = scene(backend, Controls { yaw, sky: false, ..Controls::default() }, magenta);
        let view = Projection::new(yaw);
        let metals = [GOLD, CHROME].map(|c| {
            let (centre, depth) = view.pixel(turned(c));
            (centre, 0.3 / (depth * view.half) * view.size.y * 0.5 + 3.0)
        });
        let (mut background, mut worst) = (0, 0);
        for y in 0..480 {
            for x in 0..640 {
                let (a, b) = (on.at(x, y), off.at(x, y));
                if b == [255, 0, 255] {
                    background += 1;
                    // silhouettes aside: every eighth pixel
                    if x % 8 == 0 && y % 8 == 0 {
                        let want = sky::colour(view.ray(x, y)).to_array().map(encode);
                        worst = worst.max(a.iter().zip(want).map(|(&a, w)| a.abs_diff(w)).max().unwrap());
                    }
                } else if a != b {
                    let at = vec2(x as f32, y as f32);
                    assert!(metals.iter().any(|&(c, r)| c.distance(at) <= r), "yaw {yaw}: the sky changes ({x}, {y}): {b:?} -> {a:?}");
                }
            }
        }
        assert!(background > 100_000, "yaw {yaw}: {background} pixels of sky");
        assert!(worst <= 14, "yaw {yaw}: the sky is off by {worst} from its cube map");
        println!("sky at yaw {yaw}: {background} pixels, at most {worst} from the cube map's source");
        // the sky's blue in the polished metal
        let (centre, _) = view.pixel(turned(CHROME));
        let (x, y) = (centre.x as u32, centre.y as u32 + 4);
        let (a, b) = (on.at(x, y), off.at(x, y));
        assert!(a[2] > b[2].saturating_add(30), "yaw {yaw}: chrome {b:?} -> {a:?}");
        seen.push((0..640).step_by(40).map(|x| on.at(x, 30)).collect::<Vec<_>>());
    }
    assert!(seen[0] != seen[1] && seen[1] != seen[2], "the sky does not turn with the camera");
}

fn skin_coloured([r, g, b]: [u8; 3]) -> bool {
    r > 70 && u16::from(r) * 4 > u16::from(g) * 5 && g > b
}

/// The shirt and the shoes.
fn green([r, g, b]: [u8; 3]) -> bool {
    g > 30 && u16::from(g) * 2 > u16::from(r) * 3 && u16::from(g) * 2 > u16::from(b) * 3
}

type Wanted = fn([u8; 3]) -> bool;

/// At two times of each clip a hand or a foot is where the clip puts it, and not at the other time;
/// on the ground and on what stands on it, where nothing else moved, the shadow did.
fn figure(backend: &str) {
    let view = Projection::new(0.0);
    let phases = [0.25, 0.75];
    // the clip, what to look for, and the limb to find it at in either phase
    let limbs: [(&str, Wanted, _); 2] = [
        ("walk", green, [character::LEFT_FOOT, character::RIGHT_FOOT]),
        ("wave", skin_coloured, [character::LEFT_HAND, character::LEFT_HAND]),
    ];
    for (clip, (name, wanted, marks)) in (0u32..).zip(limbs) {
        let [on, off] = [true, false]
            .map(|shadows| phases.map(|t| scene(backend, Controls { clip, anim: Some(t), shadows, ..Controls::default() }, None)));
        for (i, &(joint, point)) in marks.iter().enumerate() {
            let at = view.pixel(character::world(name, phases[i] as f32, joint, point)).0;
            let (x, y) = (at.x as u32, at.y as u32);
            let (here, other) = (off[i].at(x, y), off[1 - i].at(x, y));
            assert!(wanted(here) && !wanted(other), "{name} at {}: ({x}, {y}) is {here:?}, {other:?} at the other time", phases[i]);
        }
        // pixels that look alike without shadows but not with them
        let mut moved = [0, 0];
        for y in 0..480 {
            for x in 0..640 {
                if off[0].at(x, y) == off[1].at(x, y) {
                    let change = brightness(on[1].at(x, y)) - brightness(on[0].at(x, y));
                    moved[0] += usize::from(change > 25);
                    moved[1] += usize::from(change < -25);
                }
            }
        }
        println!("{name}: the shadow left {} pixels and reached {}", moved[0], moved[1]);
        // a waving forearm is a few pixels wide: its shadow is some dozens
        assert!(moved[0] > 20 && moved[1] > 20, "{name}: the shadow does not move: {moved:?}");
    }
}

fn check(backend: &str) {
    figure(backend);
    shadows(backend);
    sky_stays(backend);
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

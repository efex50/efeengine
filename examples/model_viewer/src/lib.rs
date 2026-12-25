//! model_viewer: a model on a turntable under a fixed sun and a moving lamp, with a sprite and a
//! world label in front of it, debug lines around the sprite and a UI panel over everything. A small
//! model on the crate is fetched from the game's assets while the rest is built in.
//!
//! Drag or one finger turns the camera, the wheel or two fingers zoom. Everything that moves
//! follows the engine clock, so captures are the same from run to run.

use efeengine_core::glam::Quat;
use efeengine_core::prelude::*;
use efeengine_render3d::{Assets3D, DirectionalLight, PointLight, Render3DPlugin, fixtures};
use efeengine_ui::{UiPlugin, UiTree};
use efeengine_world_ui::{Anchor2D, Text2D, WorldUiPlugin};

pub mod content;
pub mod controls;
pub mod orbit;
pub mod panel;
pub mod remote;

pub use controls::Controls;
pub use orbit::Orbit;

/// Radians per second.
const TURN_SPEED: f32 = 0.5;
/// The sprite's side, and the colour of the debug lines on it.
const BADGE: f32 = 72.0;
const LINES: [f32; 4] = [0.1, 1.0, 0.1, 1.0];

/// Resource: the switches and what they act on.
#[derive(Debug)]
pub struct Viewer {
    /// The turning model, if it was accepted.
    pub model: Option<MeshHandle>,
    pub sun: bool,
    pub lamp: bool,
    /// Scene time that never moves ([`Controls::freeze`]).
    frozen: Option<f64>,
    paused_at: Option<f64>,
    /// Time spent paused before the current pause.
    paused_for: f64,
}

impl Viewer {
    pub fn paused(&self) -> bool {
        self.paused_at.is_some()
    }

    pub fn toggle_pause(&mut self, now: f64) {
        match self.paused_at.take() {
            Some(since) => self.paused_for += now - since,
            None => self.paused_at = Some(now),
        }
    }

    /// The model's rotation about +Y at engine time `now`.
    pub fn angle(&self, now: f64) -> f32 {
        let turned = self.frozen.unwrap_or_else(|| self.paused_at.unwrap_or(now) - self.paused_for);
        (turned * f64::from(TURN_SPEED)) as f32
    }
}

struct Turning;
struct Lamp;
/// The sprite kept near the bottom of the window.
struct Badge;

fn animate(cx: &mut Ctx<'_>) {
    let now = cx.time.elapsed();
    let Some((angle, frozen)) = cx.resources.get::<Viewer>().map(|v| (v.angle(now), v.frozen)) else { return };
    for (_, transform) in &mut cx.world.query::<(&Turning, &mut Transform3D)>() {
        transform.set_rotation(Quat::from_rotation_y(angle));
    }
    let around = (frozen.unwrap_or(now) * 1.3) as f32;
    for (_, transform) in &mut cx.world.query::<(&Lamp, &mut Transform3D)>() {
        transform.position = [around.cos() * 1.9, 1.3, around.sin() * 1.9];
    }
    let (width, height) = (cx.window.size.0 as f32, cx.window.size.1 as f32);
    let badge = vec2((height * 0.16).min(width * 0.25), -height * 0.21);
    for (_, transform) in &mut cx.world.query::<(&Badge, &mut Transform)>() {
        transform.position = badge;
    }
    // debug lines across the sprite: they are drawn over it
    if let Some(lines) = cx.resources.get_mut::<DebugDraw2D>() {
        lines.set_width(4.0).rect(badge - Vec2::splat(BADGE * 0.5), badge + Vec2::splat(BADGE * 0.5), LINES);
        lines.line(badge - vec2(BADGE * 0.5, 0.0), badge + vec2(BADGE * 0.5, 0.0), LINES);
    }
}

fn import(engine: &mut Engine, name: &str, glb: &[u8]) -> Option<MeshHandle> {
    let assets = engine.resources_mut().get_mut::<Assets3D>()?;
    match assets.add_glb(glb) {
        Ok(handle) => Some(handle),
        Err(error) => {
            global_error(&format!("[model_viewer] {name}: {error}"));
            None
        }
    }
}

/// Add the plugins, the scene and the systems, as the host's [`Controls`] say.
pub fn install(engine: &mut Engine) {
    install_with(engine, &Controls::from_host());
}

/// [`install`] with the switches given.
pub fn install_with(engine: &mut Engine, controls: &Controls) {
    let ui = if controls.fallback_ui { UiPlugin::fallback() } else { UiPlugin::new() };
    if let Err(error) = engine.add_plugin(Render3DPlugin::default()) {
        global_error(&format!("[model_viewer] {error}"));
    }
    if !engine.has_plugin("efeengine-ui")
        && let Err(error) = engine.add_plugin(ui)
    {
        global_error(&format!("[model_viewer] {error}"));
    }
    if let Err(error) = engine.add_plugin(WorldUiPlugin) {
        global_error(&format!("[model_viewer] {error}"));
    }

    let model = import(engine, content::MODEL_NAME, &fixtures::write_glb(&content::turntable()));
    let marker = import(engine, "lamp marker", &fixtures::write_glb(&content::marker()));
    let badge = engine.resources_mut().get_mut::<Textures>().map(|t| t.add(content::badge()));
    let fetched = engine.resources_mut().get_mut::<Assets3D>().and_then(|assets| remote::request(assets, &controls.fetch));

    let orbit = Orbit::default();
    let world = engine.world_mut();
    world.spawn((Camera { near: 0.1, far: 100.0, ..Camera::perspective_3d() }.clear_color([0.015, 0.02, 0.035, 1.0]), orbit.pose(1.0)));
    world.spawn((Camera::new_2d(), Transform::default()));

    // An id of 0 draws nothing: the scene stays whole if a model was refused.
    let none = MeshHandle { id: 0 };
    world.spawn((model.unwrap_or(none), Transform3D::default(), Turning));
    if let Some(fetched) = &fetched {
        world.spawn((fetched.model, Transform3D::from_position(remote::PLACE.into()), Turning));
    }
    let mut sun = Transform3D::default();
    sun.set_rotation(Quat::from_rotation_y(0.6) * Quat::from_rotation_x(-0.9));
    world.spawn((DirectionalLight { color: [1.0, 0.96, 0.9], intensity: 2.5, enabled: 1 }, sun));
    world.spawn((
        PointLight { color: [1.0, 0.75, 0.4], intensity: 5.0, range: 8.0, enabled: 1 },
        marker.unwrap_or(none),
        Transform3D::from_position(vec3(1.9, 1.3, 0.0)),
        Visibility { visible: 1 },
        Lamp,
    ));

    if let Some(texture) = badge {
        let sprite = world.spawn((Transform::default(), Sprite::new(texture).with_size(Vec2::splat(BADGE)), Badge));
        world.spawn((
            Anchor2D { offset: vec2(0.0, -52.0), ..Anchor2D::entity(sprite) },
            Text2D { text: "sprite and world label".into(), ..Text2D::default() },
        ));
    }

    engine.insert_resource(orbit);
    engine.insert_resource(Viewer { model, sun: true, lamp: true, frozen: controls.freeze, paused_at: None, paused_for: 0.0 });
    if let Some(fetched) = fetched {
        engine.insert_resource(fetched);
    }
    if controls.panel
        && let Some(panel) = engine.resources_mut().get_mut::<UiTree>().map(panel::build)
    {
        engine.insert_resource(panel);
    }
    engine.add_system(Stage::Update, panel::clicks);
    engine.add_system(Stage::Update, orbit::orbit_camera);
    engine.add_system(Stage::Update, animate).name("model_viewer_animate");
    engine.add_system(Stage::PostUpdate, panel::refresh);
    engine.add_system(Stage::PostUpdate, remote::report);
}

#[main]
fn main() {
    match Engine::new("Model Viewer") {
        Ok(mut engine) => {
            install(&mut engine);
            global_info("[model_viewer] drag or touch to turn, wheel or pinch to zoom");
            engine.game_loop();
        }
        Err(e) => eprintln!("engine init failed: {e}"),
    }
}

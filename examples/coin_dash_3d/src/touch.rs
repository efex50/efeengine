//! The floating stick: the first finger in the lower part of the window sets its centre, the
//! way the finger is dragged from there is the walk. Positions are logical pixels.

use efeengine_core::input::{InputEventKind, TouchPhase};
use efeengine_core::prelude::*;
use efeengine_world_ui::{Anchor2D, Rect2D};

use crate::session::Session;

/// How far the finger goes for full speed.
pub const REACH: f32 = 56.0;
/// The share of the reach that does nothing.
const DEADZONE: f32 = 0.12;
/// A finger starting below this share of the window height takes the stick.
const ZONE: f32 = 0.4;

/// The walk for a finger at `finger` with the stick centred at `origin`: length 0 to 1, +y down
/// the screen, which is +Z on the ground.
pub fn value(origin: Vec2, finger: Vec2) -> Vec2 {
    let d = (finger - origin) / REACH;
    let length = d.length();
    if length <= DEADZONE {
        return Vec2::ZERO;
    }
    d / length * ((length - DEADZONE) / (1.0 - DEADZONE)).min(1.0)
}

pub fn takes_stick(at: Vec2, size: Vec2) -> bool {
    at.y >= size.y * ZONE
}

/// Resource.
#[derive(Debug, Default)]
pub struct Stick {
    /// Draw it: a touch-first device, or a finger was seen.
    pub visible: bool,
    /// The finger holding it, its centre and where it is now.
    held: Option<(u64, Vec2, Vec2)>,
    shapes: Option<(Entity, Entity)>,
}

impl Stick {
    pub fn value(&self) -> Vec2 {
        self.held.map_or(Vec2::ZERO, |(_, origin, at)| value(origin, at))
    }

    pub fn finger(&mut self, id: u64, phase: TouchPhase, at: Vec2, size: Vec2) {
        match (phase, self.held) {
            (TouchPhase::Started, None) if takes_stick(at, size) => self.held = Some((id, at, at)),
            (TouchPhase::Moved, Some((held, origin, _))) if held == id => self.held = Some((id, origin, at)),
            (TouchPhase::Ended | TouchPhase::Cancelled, Some((held, ..))) if held == id => self.held = None,
            _ => {}
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn coarse_pointer() -> bool {
    web_sys::window().and_then(|w| w.match_media("(pointer: coarse)").ok().flatten()).is_some_and(|m| m.matches())
}

#[cfg(not(target_arch = "wasm32"))]
fn coarse_pointer() -> bool {
    false
}

fn read(cx: &mut Ctx<'_>) {
    let scale = (cx.window.scale_factor as f32).max(0.01);
    let size = vec2(cx.window.size.0 as f32, cx.window.size.1 as f32) / scale;
    let playing = cx.resources.get::<Session>().is_some_and(|s| s.playing());
    let Some(stick) = cx.resources.get_mut::<Stick>() else { return };
    for event in cx.input.events() {
        if let InputEventKind::Touch { id, phase, pos } = event.kind {
            stick.visible = true;
            stick.finger(id, phase, vec2(pos.0, pos.1) / scale, size);
        }
    }
    if !playing {
        stick.held = None;
    }
}

fn draw(cx: &mut Ctx<'_>) {
    let playing = cx.resources.get::<Session>().is_some_and(|s| s.playing());
    let size = vec2(cx.window.size.0 as f32, cx.window.size.1 as f32) / (cx.window.scale_factor as f32).max(0.01);
    let Some(stick) = cx.resources.get_mut::<Stick>() else { return };
    let shown = playing && stick.visible;
    if !shown && stick.shapes.is_none() {
        return;
    }
    let world = &mut cx.world;
    let (base, knob) = *stick.shapes.get_or_insert_with(|| {
        let at = Anchor2D::point(Vec2::ZERO);
        (world.spawn((at, Rect2D::default())), world.spawn((at, Rect2D::default())))
    });
    let (centre, offset) = match stick.held {
        Some((_, origin, at)) => (origin, (at - origin).clamp_length_max(REACH)),
        None => (vec2(size.x / 2.0, size.y - REACH - 34.0), Vec2::ZERO),
    };
    let alpha = |a: f32| if shown { a } else { 0.0 };
    for (entity, at, radius, fill, edge) in [(base, centre, REACH, 0.22, 0.6), (knob, centre + offset, REACH * 0.45, 0.6, 0.9)] {
        if let Ok((anchor, rect)) = world.query_one_mut::<(&mut Anchor2D, &mut Rect2D)>(entity) {
            // the 2D camera sits at the middle of the window, +y up, one unit per logical pixel
            *anchor = Anchor2D::point(vec2(at.x - size.x / 2.0, size.y / 2.0 - at.y));
            *rect = Rect2D {
                size: Vec2::splat(radius * 2.0),
                color: [0.9, 0.93, 1.0, alpha(fill)],
                radius,
                border: if shown { 2.0 } else { 0.0 },
                border_color: [1.0, 1.0, 1.0, alpha(edge)],
            };
        }
    }
}

pub(crate) fn setup(engine: &mut Engine) {
    engine.insert_resource(Stick { visible: coarse_pointer(), ..Stick::default() });
    engine.add_system(Stage::PreUpdate, read).order(order::LATE).name("coin_dash_3d_touch");
    engine.add_system(Stage::PostUpdate, draw).name("coin_dash_3d_touch_draw");
}

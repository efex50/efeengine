//! The floating joystick: the first finger in the lower part of the window spawns the base under
//! the thumb; dragging past the reach moves the base along so reversing takes only a short move
//! back, and release eases it back to the lower-left resting spot. Positions are logical pixels.

use efeengine_core::input::{InputEventKind, TouchPhase};
use efeengine_core::prelude::*;
use efeengine_world_ui::{Anchor2D, Rect2D};

use crate::menu::lost_focus;
use crate::session::{Session, insets};
use crate::walk::ease;

/// Default and minimum stick radius in logical pixels.
pub const REACH: f32 = 56.0;
/// Maximum stick radius in logical pixels on larger windows.
pub const MAX_REACH: f32 = 76.0;
/// Share of the shorter window side used as the stick radius.
const SIZE_SHARE: f32 = 0.18;
/// The share of the reach that does nothing.
const DEADZONE: f32 = 0.12;
/// A finger starting below this share of the window height takes the stick.
const ZONE: f32 = 0.4;
/// Logical-pixel gap between the resting ring and the safe-area edges.
const REST_MARGIN: f32 = 24.0;
/// Ease rate (per second) back to the resting place after release.
const RETURN_RATE: f32 = 12.0;

/// Stick radius in logical pixels for a window of `size`.
pub fn reach_for(size: Vec2) -> f32 {
    (size.x.min(size.y) * SIZE_SHARE).clamp(REACH, MAX_REACH)
}

/// Resting ring centre in the lower left, clear of `insets` (`[left, top, right, bottom]`).
pub fn rest_pos(size: Vec2, insets: [f32; 4], reach: f32) -> Vec2 {
    let x = insets[0] + REST_MARGIN + reach;
    let y = (size.y - insets[3] - REST_MARGIN - reach).max(insets[1] + REST_MARGIN + reach);
    vec2(x, y)
}

/// Move the base only as far as needed so `finger` stays within `reach` of it.
pub fn follow_base(origin: Vec2, finger: Vec2, reach: f32) -> Vec2 {
    let delta = finger - origin;
    let dist = delta.length();
    if reach > 0.0 && dist > reach { finger - delta / dist * reach } else { origin }
}

/// Pull strength from 0 (at rest) to 1 (at the ring edge).
pub fn pull(offset: Vec2, reach: f32) -> f32 {
    if reach > 0.0 { (offset.length() / reach).clamp(0.0, 1.0) } else { 0.0 }
}

/// The walk for a finger at `finger` with the stick centred at `origin` and radius `reach`:
/// length 0 to 1, +y down the screen, which is +Z on the ground.
pub fn value_with_reach(origin: Vec2, finger: Vec2, reach: f32) -> Vec2 {
    if reach <= 0.0 {
        return Vec2::ZERO;
    }
    let d = (finger - origin) / reach;
    let length = d.length();
    if length <= DEADZONE {
        return Vec2::ZERO;
    }
    d / length * ((length - DEADZONE) / (1.0 - DEADZONE)).min(1.0)
}

/// The walk using the default [`REACH`].
pub fn value(origin: Vec2, finger: Vec2) -> Vec2 {
    value_with_reach(origin, finger, REACH)
}

pub fn takes_stick(at: Vec2, size: Vec2) -> bool {
    at.y >= size.y * ZONE
}

/// Resource.
#[derive(Debug)]
pub struct Stick {
    /// Draw it: a touch-first device, or a finger was seen.
    pub visible: bool,
    /// Current stick radius in logical pixels.
    pub reach: f32,
    /// The finger holding it, its base centre and where the finger is now.
    held: Option<(u64, Vec2, Vec2)>,
    /// Displayed base centre; `None` snaps to the resting place.
    centre: Option<Vec2>,
    /// Displayed knob offset from `centre`, clamped to `reach`.
    offset: Vec2,
    shapes: Option<(Entity, Entity)>,
}

impl Default for Stick {
    fn default() -> Self {
        Self { visible: false, reach: REACH, held: None, centre: None, offset: Vec2::ZERO, shapes: None }
    }
}

impl Stick {
    pub fn value(&self) -> Vec2 {
        self.held.map_or(Vec2::ZERO, |(_, origin, at)| value_with_reach(origin, at, self.reach))
    }

    pub fn is_held(&self) -> bool {
        self.held.is_some()
    }

    pub fn base(&self) -> Option<Vec2> {
        self.centre
    }

    pub fn offset(&self) -> Vec2 {
        self.offset
    }

    /// Clear any active hold and snap back to the resting place on the next draw.
    pub fn reset(&mut self) {
        self.held = None;
        self.centre = None;
        self.offset = Vec2::ZERO;
    }

    /// Ease the released stick back toward `rest` and the knob back to centre.
    pub fn step(&mut self, dt: f32, rest: Vec2) {
        if self.held.is_some() {
            return;
        }
        let t = ease(RETURN_RATE, dt.max(0.0));
        let centre = match self.centre {
            Some(c) => c + (rest - c) * t,
            None => rest,
        };
        let offset = self.offset * (1.0 - t);
        self.centre = Some(if centre.distance_squared(rest) < 0.01 { rest } else { centre });
        self.offset = if offset.length_squared() < 0.01 { Vec2::ZERO } else { offset };
    }

    pub fn finger(&mut self, id: u64, phase: TouchPhase, at: Vec2, size: Vec2) {
        self.reach = reach_for(size);
        match (phase, self.held) {
            (TouchPhase::Started, None) if takes_stick(at, size) => {
                self.held = Some((id, at, at));
                self.centre = Some(at);
                self.offset = Vec2::ZERO;
            }
            (TouchPhase::Moved, Some((held, origin, _))) if held == id => {
                let origin = follow_base(origin, at, self.reach);
                self.held = Some((id, origin, at));
                self.centre = Some(origin);
                self.offset = (at - origin).clamp_length_max(self.reach);
            }
            (TouchPhase::Ended, Some((held, ..))) if held == id => self.held = None,
            (TouchPhase::Cancelled, Some((held, ..))) if held == id => self.reset(),
            _ => {}
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn coarse_pointer() -> bool {
    web_sys::window().and_then(|w| w.match_media("(pointer: coarse)").ok().flatten()).is_some_and(|m| m.matches())
}

#[cfg(target_os = "android")]
fn coarse_pointer() -> bool {
    true
}

#[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
fn coarse_pointer() -> bool {
    false
}

fn read(cx: &mut Ctx<'_>) {
    let scale = (cx.window.scale_factor as f32).max(0.01);
    let size = vec2(cx.window.size.0 as f32, cx.window.size.1 as f32) / scale;
    let playing = cx.resources.get::<Session>().is_some_and(|s| s.playing());
    let lost = lost_focus(cx) || cx.window.hidden;
    let Some(stick) = cx.resources.get_mut::<Stick>() else { return };
    stick.reach = reach_for(size);
    for event in cx.input.events() {
        if let InputEventKind::Touch { id, phase, pos } = event.kind {
            stick.visible = true;
            if !playing || lost || (event.captured && phase == TouchPhase::Started) {
                continue;
            }
            stick.finger(id, phase, vec2(pos.0, pos.1) / scale, size);
        }
    }
    if !playing || lost {
        stick.reset();
    } else if let Some((id, origin, at)) = stick.held {
        let origin = follow_base(origin, at, stick.reach);
        stick.held = Some((id, origin, at));
        stick.centre = Some(origin);
        stick.offset = (at - origin).clamp_length_max(stick.reach);
    }
}

fn draw(cx: &mut Ctx<'_>) {
    let playing = cx.resources.get::<Session>().is_some_and(|s| s.playing());
    let scale = (cx.window.scale_factor as f32).max(0.01);
    let size = vec2(cx.window.size.0 as f32, cx.window.size.1 as f32) / scale;
    let safe = insets(cx);
    let dt = cx.time.delta();
    let Some(stick) = cx.resources.get_mut::<Stick>() else { return };
    if !playing {
        stick.reset();
    }
    let shown = playing && stick.visible;
    if !shown && stick.shapes.is_none() {
        return;
    }
    let reach = reach_for(size);
    stick.reach = reach;
    let rest = rest_pos(size, safe, reach);
    if shown {
        stick.step(dt, rest);
    }
    let centre = stick.centre.unwrap_or(rest);
    let offset = stick.offset.clamp_length_max(reach);
    let strength = pull(offset, reach);
    let world = &mut cx.world;
    let (base, knob) = *stick.shapes.get_or_insert_with(|| {
        let at = Anchor2D::point(Vec2::ZERO);
        (world.spawn((at, Rect2D::default())), world.spawn((at, Rect2D::default())))
    });
    let alpha = |a: f32| if shown { a } else { 0.0 };
    let knob_rgb = [0.9 + 0.1 * strength, 0.93 + 0.01 * strength, 1.0 - 0.38 * strength];
    let layers = [
        (base, centre, reach, [0.9, 0.93, 1.0], 0.18 + 0.12 * strength, 0.45 + 0.45 * strength, 2.0 + strength),
        (knob, centre + offset, reach * 0.44, knob_rgb, 0.50 + 0.45 * strength, 0.75 + 0.25 * strength, 2.0),
    ];
    for (entity, at, radius, rgb, fill, edge, border) in layers {
        if let Ok((anchor, rect)) = world.query_one_mut::<(&mut Anchor2D, &mut Rect2D)>(entity) {
            // the 2D camera sits at the middle of the window, +y up, one unit per logical pixel
            *anchor = Anchor2D::point(vec2(at.x - size.x / 2.0, size.y / 2.0 - at.y));
            *rect = Rect2D {
                size: Vec2::splat(radius * 2.0),
                color: [rgb[0], rgb[1], rgb[2], alpha(fill)],
                radius,
                border: if shown { border } else { 0.0 },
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

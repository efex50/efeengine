//! A virtual stick for touch screens: put a finger down anywhere and drag. It steers like the
//! keys do, in any direction. A second finger is the dash button.

use efeengine_core::input::{InputEventKind, TouchPhase};
use efeengine_core::prelude::*;
use efeengine_multiplayer::client_system;
use efeengine_world_ui::{Anchor2D, Rect2D};

/// Logical pixels: the knob's travel, and the drag that counts as none.
const REACH: f32 = 48.0;
const DEAD: f32 = 8.0;

/// Positions in physical pixels, as touches report them.
#[derive(Default)]
pub(crate) struct Stick {
    /// The finger that steers, where it went down and where it is.
    finger: Option<(u64, Vec2, Vec2)>,
    /// The second finger while it is down, and whether one went down since the last events.
    second: Option<u64>,
    tapped: bool,
    /// The base and the knob, spawned on first use.
    shapes: Option<[Entity; 2]>,
}

impl Stick {
    /// The wanted direction, +y up; zero without a drag.
    pub(crate) fn direction(&self, scale: f32) -> Vec2 {
        let Some((_, from, to)) = self.finger else { return Vec2::ZERO };
        let drag = (to - from) / scale;
        if drag.length() < DEAD { Vec2::ZERO } else { vec2(drag.x, -drag.y).normalize_or_zero() }
    }

    pub(crate) fn dash(&self) -> bool {
        self.second.is_some() || self.tapped
    }

    pub(crate) fn follow(&mut self, events: impl Iterator<Item = (u64, TouchPhase, Vec2)>) {
        self.tapped = false;
        for (id, phase, at) in events {
            match (phase, &mut self.finger) {
                (TouchPhase::Started, None) => self.finger = Some((id, at, at)),
                (TouchPhase::Moved, Some(f)) if f.0 == id => f.2 = at,
                (TouchPhase::Ended | TouchPhase::Cancelled, Some(f)) if f.0 == id => self.finger = None,
                (TouchPhase::Started, Some(f)) if f.0 != id => (self.second, self.tapped) = (Some(id), true),
                (TouchPhase::Ended | TouchPhase::Cancelled, _) if self.second == Some(id) => self.second = None,
                _ => {}
            }
        }
    }
}

#[client_system(stage = PreUpdate, order = order::LATE - 1)]
pub fn read_stick(cx: &mut Ctx<'_>) {
    let events: Vec<(u64, TouchPhase, Vec2)> = cx
        .input
        .events()
        .iter()
        .filter_map(|e| match e.kind {
            InputEventKind::Touch { id, phase, pos } => Some((id, phase, vec2(pos.0, pos.1))),
            _ => None,
        })
        .collect();
    if let Some(stick) = cx.resources.get_mut::<Stick>() {
        stick.follow(events.into_iter());
    }
}

#[client_system(stage = PostUpdate)]
pub fn draw_stick(cx: &mut Ctx<'_>) {
    let Some(mut stick) = cx.resources.remove::<Stick>() else { return };
    if stick.finger.is_some() && stick.shapes.is_none() {
        let at = Anchor2D::point(Vec2::ZERO);
        stick.shapes = Some([cx.world.spawn((at, Rect2D::default())), cx.world.spawn((at, Rect2D::default()))]);
    }
    let camera = cx.world.query::<(&Camera, &Transform)>().iter().next().map(|(c, t)| (t.position, c.zoom));
    if let (Some(shapes), Some((camera, zoom))) = (stick.shapes, camera) {
        let scale = (cx.window.scale_factor as f32).max(0.01);
        let middle = vec2(cx.window.size.0 as f32, cx.window.size.1 as f32) / 2.0;
        let (from, to) = stick.finger.map_or((middle, middle), |f| (f.1, f.2));
        let knob = from + (to - from).clamp_length_max(REACH * scale);
        let looks = [(from, REACH, 0.12), (knob, REACH / 2.2, 0.45)];
        for (entity, (at, radius, alpha)) in shapes.into_iter().zip(looks) {
            let alpha = if stick.finger.is_some() { alpha } else { 0.0 };
            let world = (at - middle) / zoom;
            if let Ok((anchor, rect)) = cx.world.query_one_mut::<(&mut Anchor2D, &mut Rect2D)>(entity) {
                *anchor = Anchor2D::point(camera + vec2(world.x, -world.y));
                *rect = Rect2D {
                    size: Vec2::splat(radius * 2.0),
                    color: [0.85, 0.92, 1.0, alpha],
                    radius,
                    border: if alpha > 0.0 { 2.0 } else { 0.0 },
                    border_color: [0.85, 0.92, 1.0, alpha + 0.2],
                };
            }
        }
    }
    cx.resources.insert(stick);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(stick: &mut Stick, id: u64, phase: TouchPhase, x: f32, y: f32) {
        stick.follow(std::iter::once((id, phase, vec2(x, y))));
    }

    #[test]
    fn a_drag_steers_until_that_finger_lifts() {
        let mut stick = Stick::default();
        assert_eq!(stick.direction(2.0), Vec2::ZERO);
        touch(&mut stick, 1, TouchPhase::Started, 100.0, 100.0);
        touch(&mut stick, 1, TouchPhase::Moved, 110.0, 100.0);
        assert_eq!(stick.direction(2.0), Vec2::ZERO, "inside the dead zone");
        touch(&mut stick, 1, TouchPhase::Moved, 100.0, 40.0);
        assert_eq!(stick.direction(2.0), vec2(0.0, 1.0), "up on screen is up in the world");
        // another finger neither takes over nor lets go
        touch(&mut stick, 2, TouchPhase::Started, 500.0, 100.0);
        touch(&mut stick, 2, TouchPhase::Moved, 600.0, 100.0);
        touch(&mut stick, 2, TouchPhase::Ended, 600.0, 100.0);
        assert_eq!(stick.direction(2.0), vec2(0.0, 1.0));
        assert!(!stick.dash(), "that finger has lifted");
        // down and up within one frame still counts
        stick.follow([(3, TouchPhase::Started, Vec2::ZERO), (3, TouchPhase::Ended, Vec2::ZERO)].into_iter());
        assert!(stick.dash());
        stick.follow(std::iter::empty());
        assert!(!stick.dash());
        touch(&mut stick, 1, TouchPhase::Moved, 160.0, 160.0);
        assert!(stick.direction(2.0).distance(vec2(1.0, -1.0).normalize()) < 1e-6);
        touch(&mut stick, 1, TouchPhase::Cancelled, 160.0, 160.0);
        assert_eq!(stick.direction(2.0), Vec2::ZERO);
    }
}

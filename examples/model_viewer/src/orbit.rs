//! The orbit camera: mouse drag and wheel, one finger to turn, two to zoom.

use efeengine_core::glam::Quat;
use efeengine_core::input::{InputEventKind, TouchPhase};
use efeengine_core::prelude::*;
use efeengine_render3d::Render3DSettings;

/// Radians per physical pixel of drag.
const TURN: f32 = 0.008;
const PITCH: (f32, f32) = (-0.1, 1.45);
const DISTANCE: (f32, f32) = (2.5, 20.0);
/// How far from the target the table and what stands on it reach.
const SCENE_RADIUS: f32 = 3.6;

/// Resource.
#[derive(Debug)]
pub struct Orbit {
    pub target: Vec3,
    pub yaw: f32,
    /// Above the horizon.
    pub pitch: f32,
    pub distance: f32,
    /// Fingers on the canvas (not on the UI) and where they are.
    fingers: Vec<(u64, Vec2)>,
}

impl Default for Orbit {
    fn default() -> Self {
        Self { target: vec3(0.0, 0.35, 0.0), yaw: 0.0, pitch: 0.4, distance: 6.0, fingers: Vec::new() }
    }
}

impl Orbit {
    /// Turn by a drag in pixels.
    pub fn drag(&mut self, delta: Vec2) {
        self.yaw -= delta.x * TURN;
        self.pitch = (self.pitch + delta.y * TURN).clamp(PITCH.0, PITCH.1);
    }

    /// `factor` above 1 moves closer.
    pub fn zoom(&mut self, factor: f32) {
        if factor.is_finite() && factor > 0.0 {
            self.distance = (self.distance / factor).clamp(DISTANCE.0, DISTANCE.1);
        }
    }

    /// How far back the camera stands: a narrow (portrait) window moves it so the model still fits.
    fn standoff(&self, aspect: f32) -> f32 {
        self.distance / aspect.clamp(0.4, 1.0)
    }

    /// Where the camera goes.
    pub fn pose(&self, aspect: f32) -> Transform3D {
        let rotation = Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(-self.pitch);
        let distance = self.standoff(aspect);
        let mut pose = Transform3D::from_position(self.target + rotation * (Vec3::Z * distance));
        pose.set_rotation(rotation);
        pose
    }

    fn touch(&mut self, id: u64, phase: TouchPhase, at: Vec2, captured: bool) {
        let finger = self.fingers.iter().position(|f| f.0 == id);
        match (phase, finger) {
            (TouchPhase::Started, None) if !captured => self.fingers.push((id, at)),
            (TouchPhase::Moved, Some(i)) => {
                let from = self.fingers[i].1;
                match self.fingers.len() {
                    1 => self.drag(at - from),
                    2 => {
                        let other = self.fingers[1 - i].1;
                        self.zoom(at.distance(other) / from.distance(other).max(1.0));
                    }
                    _ => {}
                }
                self.fingers[i].1 = at;
            }
            (TouchPhase::Ended | TouchPhase::Cancelled, Some(i)) => {
                self.fingers.remove(i);
            }
            _ => {}
        }
    }
}

/// Input -> orbit -> the camera entity's transform.
pub fn orbit_camera(cx: &mut Ctx<'_>) {
    let Some(orbit) = cx.resources.get_mut::<Orbit>() else { return };
    for event in cx.input.events() {
        if let InputEventKind::Touch { id, phase, pos } = event.kind {
            orbit.touch(id, phase, vec2(pos.0, pos.1), event.captured);
        }
    }
    let input = cx.input.game_input();
    if input.mouse_pressed(MouseButton::Left) && orbit.fingers.is_empty() {
        let (x, y) = input.mouse_delta();
        orbit.drag(vec2(x, y));
    }
    orbit.zoom(1.1_f32.powf(input.wheel().1));

    let (w, h) = cx.window.size;
    let aspect = if h == 0 { 1.0 } else { w as f32 / h as f32 };
    let pose = orbit.pose(aspect);
    // The one shadow map covers the view up to here: no farther than the table, so its texels stay
    // small at any zoom.
    let reach = orbit.standoff(aspect) + SCENE_RADIUS;
    for (camera, transform) in &mut cx.world.query::<(&Camera, &mut Transform3D)>() {
        if camera.kind == Camera::PERSPECTIVE {
            *transform = pose;
        }
    }
    if let Some(settings) = cx.resources.get_mut::<Render3DSettings>() {
        settings.frame.shadows.distance = reach;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_finger_turns_two_fingers_zoom_and_the_ui_keeps_its_touches() {
        let mut orbit = Orbit::default();
        orbit.touch(1, TouchPhase::Started, vec2(0.0, 0.0), false);
        orbit.touch(1, TouchPhase::Moved, vec2(10.0, 0.0), false);
        assert!(orbit.yaw < 0.0);
        let (yaw, distance) = (orbit.yaw, orbit.distance);
        orbit.touch(2, TouchPhase::Started, vec2(110.0, 0.0), false);
        orbit.touch(2, TouchPhase::Moved, vec2(210.0, 0.0), false);
        assert_eq!((orbit.yaw, orbit.distance), (yaw, (distance / 2.0).max(DISTANCE.0)));
        orbit.touch(1, TouchPhase::Ended, vec2(10.0, 0.0), false);
        orbit.touch(2, TouchPhase::Cancelled, vec2(210.0, 0.0), false);
        orbit.touch(3, TouchPhase::Started, vec2(0.0, 0.0), true);
        orbit.touch(3, TouchPhase::Moved, vec2(50.0, 50.0), true);
        assert_eq!(orbit.yaw, yaw);
    }
}

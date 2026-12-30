//! Headless debug wireframe line extraction backed by Rapier's `DebugRenderPipeline`.
//!
//! Enabled by the `debug-draw` feature. Produces engine-math line segments (`Vec2` + linear RGBA)
//! without pulling in `efeengine-core`'s `client` feature, so `DebugDraw2D` or any custom renderer
//! can draw them.

use efeengine_core::math::Vec2;
use rapier2d::pipeline::{DebugColor, DebugRenderBackend, DebugRenderMode, DebugRenderObject};

use crate::convert::vec2_from_rapier;
use crate::world::Physics2D;

/// A single 2D debug wireframe segment in world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DebugLine2D {
    /// Segment start point in world space.
    pub start: Vec2,
    /// Segment end point in world space.
    pub end: Vec2,
    /// Linear RGBA color (`0.0..=1.0`).
    pub color: [f32; 4],
}

/// Bitmask selecting which 2D physics debug elements to emit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DebugRenderFlags2D(u32);

impl Default for DebugRenderFlags2D {
    fn default() -> Self {
        Self::COLLIDERS
    }
}

impl DebugRenderFlags2D {
    pub const COLLIDERS: Self = Self(DebugRenderMode::COLLIDER_SHAPES.bits());
    pub const RIGID_BODY_AXES: Self = Self(DebugRenderMode::RIGID_BODY_AXES.bits());
    pub const JOINTS: Self = Self(DebugRenderMode::IMPULSE_JOINTS.bits() | DebugRenderMode::MULTIBODY_JOINTS.bits());
    pub const CONTACTS: Self = Self(DebugRenderMode::CONTACTS.bits());
    pub const AABBS: Self = Self(DebugRenderMode::COLLIDER_AABBS.bits());
    pub const ALL: Self = Self(DebugRenderMode::all().bits());

    /// Combine two flag sets.
    pub const fn or(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    fn to_rapier(self) -> DebugRenderMode {
        DebugRenderMode::from_bits_truncate(self.0)
    }
}

struct LineCollector {
    lines: Vec<DebugLine2D>,
}

impl DebugRenderBackend for LineCollector {
    fn draw_line(&mut self, _object: DebugRenderObject, a: rapier2d::math::Vector, b: rapier2d::math::Vector, color: DebugColor) {
        self.lines.push(DebugLine2D { start: vec2_from_rapier(a), end: vec2_from_rapier(b), color: hsla_to_rgba(color) });
    }
}

/// Convert Rapier HSLA (`hue 0..=360`, `s/l/a 0..=1`) to RGBA (`0..=1`).
fn hsla_to_rgba(hsla: DebugColor) -> [f32; 4] {
    let h = hsla[0].rem_euclid(360.0) / 60.0;
    let s = hsla[1].clamp(0.0, 1.0);
    let l = hsla[2].clamp(0.0, 1.0);
    let a = hsla[3].clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (h.rem_euclid(2.0) - 1.0).abs());
    let (r1, g1, b1) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c * 0.5;
    [r1 + m, g1 + m, b1 + m, a]
}

impl Physics2D {
    /// Extract wireframe debug lines for the current 2D physics world state.
    pub fn debug_lines(&mut self, flags: DebugRenderFlags2D) -> Vec<DebugLine2D> {
        self.debug_pipeline.mode = flags.to_rapier();
        let mut collector = LineCollector { lines: Vec::new() };
        self.debug_pipeline.render(
            &mut collector,
            &self.bodies,
            &self.colliders,
            &self.impulse_joints,
            &self.multibody_joints,
            &self.narrow_phase,
            &self.soft_bodies,
        );
        collector.lines
    }
}

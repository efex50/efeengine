//! Optional 2D renderer bridge into `efeengine_core::render::DebugDraw2D` (feature `draw2d`).
//!
//! Converts linear RGBA colors produced by headless extraction into sRGB RGBA expected by
//! `DebugDraw2D` while keeping world `+Y` upward. `NavPoint::Three` points are projected onto the
//! top-down ground plane `(x, -z)` matching `QPoint::plane(NavMode::Ground3D)`.

use efeengine_core::math::Vec2;
use efeengine_core::render::DebugDraw2D;

use crate::debug::types::{NavDebugLine, NavDebugOptions, NavDebugSink, NavDebugStats, linear_rgba_to_srgb};
use crate::error::NavError;
use crate::ids::{MapId, RequestId};
use crate::runtime::scheduler::Navigation;
use crate::units::NavPoint;

/// [`NavDebugSink`] forwarding extracted lines into [`DebugDraw2D`] (sRGB, world `+Y` up).
pub struct DebugDraw2DSink<'a> {
    draw: &'a mut DebugDraw2D,
}

impl<'a> DebugDraw2DSink<'a> {
    /// Wrap a `DebugDraw2D` resource without changing its target window or line width.
    pub fn new(draw: &'a mut DebugDraw2D) -> Self {
        Self { draw }
    }
}

impl NavDebugSink for DebugDraw2DSink<'_> {
    fn line(&mut self, line: NavDebugLine) {
        let a = to_vec2(line.start);
        let b = to_vec2(line.end);
        self.draw.line(a, b, linear_rgba_to_srgb(line.color));
    }
}

fn to_vec2(point: NavPoint) -> Vec2 {
    match point {
        NavPoint::Two(v) => v,
        NavPoint::Three(v) => Vec2::new(v.x, -v.z),
    }
}

/// Extract `map` (and optional `options.request`) directly into `DebugDraw2D`.
pub fn emit_debug_2d(nav: &Navigation, map: MapId, options: &NavDebugOptions, out: &mut DebugDraw2D) -> Result<NavDebugStats, NavError> {
    let mut sink = DebugDraw2DSink::new(out);
    nav.debug_draw(map, options, &mut sink)
}

/// Extract a single scheduled request (live search or retained path) into `DebugDraw2D`.
pub fn emit_debug_request_2d(
    nav: &Navigation,
    request: RequestId,
    options: &NavDebugOptions,
    out: &mut DebugDraw2D,
) -> Result<NavDebugStats, NavError> {
    let mut sink = DebugDraw2DSink::new(out);
    nav.debug_draw_request(request, options, &mut sink)
}

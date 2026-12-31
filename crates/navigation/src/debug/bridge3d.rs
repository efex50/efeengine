//! Optional 3D renderer bridge into `efeengine_render3d::DebugLines3D` (feature `draw3d`).
//!
//! Passes linear RGBA colors and world-space 3D endpoints directly to `DebugLines3D::line`
//! (mapping 2D points to `(x, y, 0)`). Never reads or modifies `DebugLines3D::on_top`.

use efeengine_core::math::Vec3;
use efeengine_render3d::DebugLines3D;

use crate::debug::types::{NavDebugLine, NavDebugOptions, NavDebugSink, NavDebugStats};
use crate::error::NavError;
use crate::ids::{MapId, RequestId};
use crate::runtime::scheduler::Navigation;
use crate::units::NavPoint;

/// [`NavDebugSink`] forwarding extracted lines into [`DebugLines3D`] (linear RGBA).
///
/// Leaves [`DebugLines3D::on_top`] untouched so the game controls depth-testing policy.
pub struct DebugLines3DSink<'a> {
    lines: &'a mut DebugLines3D,
}

impl<'a> DebugLines3DSink<'a> {
    /// Wrap a `DebugLines3D` resource without changing `on_top`.
    pub fn new(lines: &'a mut DebugLines3D) -> Self {
        Self { lines }
    }
}

impl NavDebugSink for DebugLines3DSink<'_> {
    fn line(&mut self, line: NavDebugLine) {
        self.lines.line(to_vec3(line.start), to_vec3(line.end), line.color);
    }
}

fn to_vec3(point: NavPoint) -> Vec3 {
    match point {
        NavPoint::Three(v) => v,
        NavPoint::Two(v) => Vec3::new(v.x, v.y, 0.0),
    }
}

/// Extract `map` (and optional `options.request`) directly into `DebugLines3D`.
pub fn emit_debug_3d(nav: &Navigation, map: MapId, options: &NavDebugOptions, out: &mut DebugLines3D) -> Result<NavDebugStats, NavError> {
    let mut sink = DebugLines3DSink::new(out);
    nav.debug_draw(map, options, &mut sink)
}

/// Extract a single scheduled request (live search or retained path) into `DebugLines3D`.
pub fn emit_debug_request_3d(
    nav: &Navigation,
    request: RequestId,
    options: &NavDebugOptions,
    out: &mut DebugLines3D,
) -> Result<NavDebugStats, NavError> {
    let mut sink = DebugLines3DSink::new(out);
    nav.debug_draw_request(request, options, &mut sink)
}

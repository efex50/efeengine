//! Immediate-mode 3D debug line segments stored in a resource and cleared after extraction.

use efeengine_core::bytemuck::{self, Pod, Zeroable};
use efeengine_core::glam::Vec3;
use efeengine_core::prelude::global_warn;

/// Maximum number of line segments accepted per frame by [`DebugLines3D`].
///
/// Extra segments pushed beyond this cap are dropped with a single warning.
pub const MAX_DEBUG_LINE_SEGMENTS: usize = 131_072;

/// One vertex of a world-space debug line segment (linear RGBA).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "bytemuck")]
pub struct DebugLineVertex {
    /// World-space endpoint position.
    pub position: [f32; 3],
    /// Linear RGBA color (`0.0..=1.0`).
    pub color: [f32; 4],
}

/// Immediate-mode resource for drawing world-space 3D line segments for one frame.
///
/// Installed by [`Render3DPlugin`](crate::Render3DPlugin). Games push segments during update
/// systems with [`line`](Self::line) or [`Extend::extend`]; extraction copies them into the
/// frame payload and clears this buffer automatically. When empty, no GPU buffer, pipeline, or
/// draw call is created.
///
/// Segments containing non-finite positions or colors (NaN or infinity) are dropped silently.
#[derive(Clone, Debug, Default)]
pub struct DebugLines3D {
    /// Draw lines on top of all world geometry (ignoring depth) when `true`.
    /// Defaults to `false` (depth-tested with `LessEqual`, no depth write).
    pub on_top: bool,
    vertices: Vec<DebugLineVertex>,
    cap_warned: bool,
}

impl DebugLines3D {
    /// Maximum number of line segments kept per frame.
    pub const MAX_SEGMENTS: usize = MAX_DEBUG_LINE_SEGMENTS;

    /// Create an empty line buffer (depth-tested by default).
    pub fn new() -> Self {
        Self::default()
    }

    /// Push one world-space segment from `a` to `b` in linear RGBA `color`.
    ///
    /// Drops segments with any non-finite component and stops accepting segments past
    /// [`Self::MAX_SEGMENTS`] after logging one warning.
    pub fn line(&mut self, a: Vec3, b: Vec3, color: [f32; 4]) {
        if !a.is_finite() || !b.is_finite() || !color.iter().all(|c| c.is_finite()) {
            return;
        }
        if self.len() >= Self::MAX_SEGMENTS {
            if !self.cap_warned {
                self.cap_warned = true;
                global_warn(&format!("render3d: DebugLines3D reached cap of {} segments; dropping extra segments", Self::MAX_SEGMENTS));
            }
            return;
        }
        self.vertices.push(DebugLineVertex { position: a.to_array(), color });
        self.vertices.push(DebugLineVertex { position: b.to_array(), color });
    }

    /// Clear all queued segments while retaining the backing allocation.
    pub fn clear(&mut self) {
        self.vertices.clear();
    }

    /// Number of queued line segments.
    pub fn len(&self) -> usize {
        self.vertices.len() / 2
    }

    /// Whether no line segments are queued.
    pub fn is_empty(&self) -> bool {
        self.vertices.is_empty()
    }

    /// Raw vertex slice (two vertices per segment).
    pub(crate) fn vertices(&self) -> &[DebugLineVertex] {
        &self.vertices
    }
}

impl Extend<(Vec3, Vec3, [f32; 4])> for DebugLines3D {
    fn extend<I: IntoIterator<Item = (Vec3, Vec3, [f32; 4])>>(&mut self, iter: I) {
        for (a, b, color) in iter {
            self.line(a, b, color);
        }
    }
}

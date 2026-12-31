//! Pure layout, raster-size hysteresis, camera culling, and world-quad geometry helpers.

use efeengine_core::glam::Affine2;
use efeengine_core::prelude::Vec2;
use efeengine_core::render::{CameraView, Quad2D};
use efeengine_ui::text_kit::text::GlyphQuad;

use crate::component::{MAX_RASTER_PX, MIN_RASTER_PX};

/// Relative change threshold (`25%`) that triggers immediate re-rasterisation while zooming.
pub const RASTER_REBUILD_RATIO: f32 = 0.25;
/// Consecutive frames a changed wanted raster size must stay stable before settling.
pub const RASTER_SETTLE_FRAMES: u32 = 8;
/// Two wanted raster sizes within this pixel delta count as unchanged.
const STABLE_EPS_PX: f32 = 1e-3;

/// Oriented 2D camera bounds in world space used to cull text blocks.
#[derive(Clone, Copy, Debug)]
pub struct CullBounds {
    position: Vec2,
    right: Vec2,
    up: Vec2,
    half_w: f32,
    half_h: f32,
    /// Orthographic scale in physical pixels per world unit.
    pub zoom: f32,
}

impl CullBounds {
    /// Builds culling bounds from an active 2D [`CameraView`]. Returns `None` for non-finite cameras.
    pub fn from_camera(cam: &CameraView) -> Option<Self> {
        if !cam.position.is_finite() || !cam.rotation.is_finite() {
            return None;
        }
        let zoom = if cam.zoom.is_finite() && cam.zoom > 0.0 { cam.zoom } else { 1.0 };
        let w = cam.viewport.0.max(1) as f32;
        let h = cam.viewport.1.max(1) as f32;
        let half_w = w * 0.5 / zoom;
        let half_h = h * 0.5 / zoom;
        if !(half_w.is_finite() && half_h.is_finite()) {
            return None;
        }
        let (s, c) = cam.rotation.sin_cos();
        Some(Self { position: cam.position, right: Vec2::new(c, s), up: Vec2::new(-s, c), half_w, half_h, zoom })
    }

    /// Returns `true` when the circle `(center, radius)` may overlap this camera view.
    #[inline]
    pub fn contains_circle(&self, center: Vec2, radius: f32) -> bool {
        if !center.is_finite() || !radius.is_finite() || radius < 0.0 {
            return false;
        }
        let d = center - self.position;
        let lx = d.dot(self.right);
        let ly = d.dot(self.up);
        lx.abs() <= self.half_w + radius && ly.abs() <= self.half_h + radius
    }
}

/// Computes the clamped desired glyph raster size in physical pixels.
///
/// `size` is in world units per em, `max_zoom` is the largest zoom of all windows (physical px per
/// world unit), `entity_scale` is the largest axis scale of the entity's `GlobalTransform`, and
/// `overflow_scale` is the global atlas-pressure scale factor (`<= 1.0`).
pub fn wanted_raster_px(size: f32, max_zoom: f32, entity_scale: f32, overflow_scale: f32) -> f32 {
    let raw = size * max_zoom * entity_scale * overflow_scale;
    if !raw.is_finite() || raw <= MIN_RASTER_PX {
        MIN_RASTER_PX
    } else if raw >= MAX_RASTER_PX {
        MAX_RASTER_PX
    } else {
        raw
    }
}

/// Hysteresis tracker that keeps the atlas calm during continuous camera or entity zooms.
#[derive(Clone, Copy, Debug)]
pub struct RasterSize {
    /// Raster size currently stored in the glyph atlas (physical px, clamped `6..=128`).
    pub current_px: f32,
    pending_px: f32,
    stable_frames: u32,
}

impl RasterSize {
    /// Starts tracking at `initial_px`.
    pub fn new(initial_px: f32) -> Self {
        let px = initial_px.clamp(MIN_RASTER_PX, MAX_RASTER_PX);
        Self { current_px: px, pending_px: px, stable_frames: 0 }
    }

    /// Resets immediately to `px` (used when text content/style or overflow scale changes).
    pub fn reset(&mut self, px: f32) {
        let px = px.clamp(MIN_RASTER_PX, MAX_RASTER_PX);
        self.current_px = px;
        self.pending_px = px;
        self.stable_frames = 0;
    }

    /// Advances by one frame for `wanted_px`.
    ///
    /// Returns `Some(new_px)` when `wanted_px` differs from `current_px` by more than 25%, or when
    /// it has stayed unchanged for [`RASTER_SETTLE_FRAMES`] consecutive frames.
    pub fn update(&mut self, wanted_px: f32) -> Option<f32> {
        let wanted = wanted_px.clamp(MIN_RASTER_PX, MAX_RASTER_PX);
        if (wanted - self.pending_px).abs() <= STABLE_EPS_PX {
            self.stable_frames = self.stable_frames.saturating_add(1);
        } else {
            self.pending_px = wanted;
            self.stable_frames = 1;
        }
        let delta = (wanted - self.current_px).abs();
        let over_ratio = delta > self.current_px * RASTER_REBUILD_RATIO;
        let settled = self.stable_frames >= RASTER_SETTLE_FRAMES && delta > STABLE_EPS_PX;
        if over_ratio || settled {
            self.current_px = wanted;
            self.pending_px = wanted;
            self.stable_frames = 0;
            return Some(wanted);
        }
        None
    }
}

/// Largest linear axis scale of `affine`, falling back to `1.0` for non-finite matrices.
pub fn max_axis_scale(affine: Affine2) -> f32 {
    let sx = affine.matrix2.x_axis.length();
    let sy = affine.matrix2.y_axis.length();
    let s = sx.max(sy);
    if s.is_finite() && s > 0.0 { s } else { 1.0 }
}

/// World-space bounding circle `(center, radius)` of a local text box `[0..box_w, 0..box_h]`
/// anchored by `anchor` and transformed by `affine`.
pub fn text_bounds(box_size: Vec2, anchor: Vec2, affine: Affine2) -> (Vec2, f32) {
    let local_center = Vec2::new((0.5 - anchor.x) * box_size.x, (0.5 - anchor.y) * box_size.y);
    let center = affine.transform_point2(local_center);
    let half_x = affine.matrix2.x_axis * (box_size.x * 0.5);
    let half_y = affine.matrix2.y_axis * (box_size.y * 0.5);
    let radius = half_x.length() + half_y.length();
    (center, radius)
}

/// Converts local raster-pixel glyphs (top-left origin, y down) into world-space [`Quad2D`]s.
///
/// Positions are divided by `raster_scale` (physical px per world unit) before transforming the
/// whole block by `affine`, so camera or entity motion never snaps glyphs to screen pixels and
/// rotation / non-uniform scale apply uniformly to the whole block.
pub fn compute_world_quads(
    glyphs: &[GlyphQuad],
    box_size_px: (f32, f32),
    raster_scale: f32,
    anchor: Vec2,
    affine: Affine2,
    color: [f32; 4],
    out: &mut Vec<Quad2D>,
) {
    out.clear();
    if glyphs.is_empty() || !raster_scale.is_finite() || raster_scale <= 0.0 {
        return;
    }
    let inv_scale = 1.0 / raster_scale;
    let box_w = box_size_px.0 * inv_scale;
    let box_h = box_size_px.1 * inv_scale;
    let ax_off = anchor.x * box_w;
    let ay_off = anchor.y * box_h;
    let color_glyph_tint = [1.0, 1.0, 1.0, color[3]];
    let ex = affine.matrix2.x_axis;
    let ey = affine.matrix2.y_axis;

    out.reserve(glyphs.len());
    for g in glyphs {
        let lx0 = g.min[0] * inv_scale - ax_off;
        let lx1 = g.max[0] * inv_scale - ax_off;
        // Layout is y down; world space is y up.
        let ly_top = (box_h - g.min[1] * inv_scale) - ay_off;
        let ly_bot = (box_h - g.max[1] * inv_scale) - ay_off;
        let local_w = lx1 - lx0;
        let local_h = ly_top - ly_bot;
        if local_w <= 0.0 || local_h <= 0.0 {
            continue;
        }
        let local_center = Vec2::new(f32::midpoint(lx0, lx1), f32::midpoint(ly_top, ly_bot));
        out.push(Quad2D {
            center: affine.transform_point2(local_center).to_array(),
            axis_x: (ex * local_w).to_array(),
            axis_y: (ey * local_h).to_array(),
            uv_min: g.uv_min,
            uv_max: g.uv_max,
            color: if g.color { color_glyph_tint } else { color },
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raster_size_hysteresis_obeys_25_percent_and_8_stable_frames() {
        let mut r = RasterSize::new(16.0);
        // 10% change held for 7 frames must not rebuild yet.
        for _ in 0..7 {
            assert_eq!(r.update(17.6), None);
        }
        // 8th stable frame settles to 17.6.
        assert_eq!(r.update(17.6), Some(17.6));
        // Over +25% rebuilds immediately.
        assert_eq!(r.update(22.1), Some(22.1));
        // Below -25% rebuilds immediately.
        assert_eq!(r.update(16.0), Some(16.0));
        // Tiny jitter never triggers rebuild.
        for _ in 0..20 {
            assert_eq!(r.update(16.0), None);
        }
    }

    #[test]
    fn world_quads_transform_whole_block_without_snapping() {
        let glyphs = [
            GlyphQuad { min: [0.0, 2.0], max: [10.0, 12.0], uv_min: [0.0, 0.0], uv_max: [0.1, 0.1], color: false },
            GlyphQuad { min: [12.0, 2.0], max: [20.0, 12.0], uv_min: [0.2, 0.0], uv_max: [0.3, 0.1], color: true },
        ];
        let affine = Affine2::from_scale_angle_translation(Vec2::new(2.0, 0.5), std::f32::consts::FRAC_PI_2, Vec2::new(10.25, -3.75));
        let mut out = Vec::new();
        compute_world_quads(&glyphs, (20.0, 14.0), 2.0, Vec2::splat(0.5), affine, [0.2, 0.4, 0.8, 0.9], &mut out);
        assert_eq!(out.len(), 2);
        // Local box is 10x7 centred on origin; glyph 0 local center is (-2.5, 0.0).
        // Scale (2, 0.5) -> (-5.0, 0.0), rotate +90 deg -> (0.0, -5.0), translate -> (10.25, -8.75).
        assert!((out[0].center[0] - 10.25).abs() < 1e-4);
        assert!((out[0].center[1] - (-8.75)).abs() < 1e-4);
        // Glyph 0 local size is 5x5 -> scaled (10, 2.5) -> rotated axis_x=(0, 10), axis_y=(-2.5, 0).
        assert!((out[0].axis_x[0]).abs() < 1e-4 && (out[0].axis_x[1] - 10.0).abs() < 1e-4);
        assert!((out[0].axis_y[0] - (-2.5)).abs() < 1e-4 && (out[0].axis_y[1]).abs() < 1e-4);
        assert_eq!(out[0].color, [0.2, 0.4, 0.8, 0.9]);
        // Colour glyph keeps RGB untinted and multiplies alpha.
        assert_eq!(out[1].color, [1.0, 1.0, 1.0, 0.9]);
    }
}

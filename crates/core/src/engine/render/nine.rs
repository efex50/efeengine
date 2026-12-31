//! Shared 9-slice geometry used by core sprite extraction, world-space UI and the UI fallback.

use super::draw2d::Rect;

/// Maximum number of parts emitted by [`nine_slice`]. A repeat grid that needs more falls back to [`NineEdges::Stretch`].
pub const MAX_NINE_PARTS: usize = 1024;

/// How edge strips and the centre area fill the span between opposite corners.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum NineEdges {
    /// Stretch each edge strip and the centre to fill the span.
    #[default]
    Stretch,
    /// Tile each edge strip and the centre from the start, cutting the last tile through its UV.
    Repeat,
}

/// Parameters describing how to split an image rectangle into up to nine regions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NineSlice {
    /// `[left, top, right, bottom]` border insets in image pixels.
    pub insets: [f32; 4],
    /// Multiplier from image pixels to target units (`<= 0` or non-finite becomes `1.0`).
    pub scale: f32,
    /// Whether edges and the centre stretch or repeat.
    pub edges: NineEdges,
    /// Whether to emit the centre region (`false` produces a hollow frame).
    pub center: bool,
}

impl Default for NineSlice {
    fn default() -> Self {
        Self { insets: [0.0; 4], scale: 1.0, edges: NineEdges::Stretch, center: true }
    }
}

/// One emitted sub-rectangle of a 9-slice panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NinePart {
    /// Target-space rectangle with origin at top-left and y growing downwards.
    pub rect: Rect,
    /// Normalized texture coordinates `[u_min, v_min, u_max, v_max]` within the source image (`0..=1`).
    pub uv: [f32; 4],
}

/// Precomputed geometry along one axis (X or Y).
struct Axis {
    size: f32,
    /// Leading corner size in target units (`0` if omitted).
    da: f32,
    /// Trailing corner size in target units (`0` if omitted).
    db: f32,
    /// Start coordinate of the trailing corner (`size - db`).
    end_pos: f32,
    /// Span of the middle region in target units (`(end_pos - da).max(0.0)`).
    d_mid: f32,
    /// Normalized UV split points (`0.0 <= u1 <= u2 <= 1.0`).
    u1: f32,
    u2: f32,
    /// Size of one middle tile in target units (`0.0` when the source middle has zero size).
    tile: f64,
}

fn clean_inset(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

fn build_axis(size: f32, img: f32, inset_a: f32, inset_b: f32, scale: f32) -> Axis {
    let mut a = clean_inset(inset_a).min(img);
    let mut b = clean_inset(inset_b).min(img);
    let src_sum = (a as f64) + (b as f64);
    if src_sum > img as f64 {
        let k = (img as f64) / src_sum;
        a = (a as f64 * k) as f32;
        b = ((img as f64 - a as f64).max(0.0)) as f32;
    }
    let src_mid = ((img as f64) - (a as f64) - (b as f64)).max(0.0);

    let mut da = (a as f64) * (scale as f64);
    let mut db = (b as f64) * (scale as f64);
    let dst_sum = da + db;
    if dst_sum > size as f64 {
        let k = (size as f64) / dst_sum;
        da *= k;
        db *= k;
    }
    let da = (da as f32).min(size);
    let db = (db as f32).min((size - da).max(0.0));
    let end_pos = size - db;
    let d_mid = (end_pos - da).max(0.0);

    let u1 = (a / img).clamp(0.0, 1.0);
    let u2 = ((img - b) / img).clamp(u1, 1.0);
    let tile = src_mid * (scale as f64);

    Axis { size, da, db, end_pos, d_mid, u1, u2, tile }
}

impl Axis {
    /// Middle segment count for `repeat`, or `None` when it exceeds [`MAX_NINE_PARTS`].
    fn mid_count(&self, repeat: bool) -> Option<usize> {
        if self.d_mid <= 0.0 {
            return Some(0);
        }
        if !repeat || self.tile <= 0.0 {
            return Some(1);
        }
        let c = ((self.end_pos as f64) - (self.da as f64)).max(0.0) / self.tile;
        let ceil = c.ceil();
        if !ceil.is_finite() || ceil > MAX_NINE_PARTS as f64 {
            return None;
        }
        Some((ceil as usize).max(1))
    }

    /// Calls `f(start, len, uv0, uv1, is_mid)` for each non-empty segment along this axis.
    fn for_each_segment(&self, repeat: bool, mut f: impl FnMut(f32, f32, f32, f32, bool)) {
        if self.da > 0.0 {
            f(0.0, self.da, 0.0, self.u1, false);
        }
        if self.d_mid > 0.0 {
            if repeat
                && self.tile > 0.0
                && let Some(count) = self.mid_count(true)
            {
                let start_f64 = self.da as f64;
                let end_limit = self.end_pos as f64;
                let mut prev = self.da;
                for i in 0..count {
                    let pos = start_f64 + (i as f64) * self.tile;
                    let raw_end = pos + self.tile;
                    let (end, frac) = if raw_end < end_limit {
                        (raw_end, 1.0_f32)
                    } else {
                        (end_limit, ((end_limit - pos) / self.tile).clamp(0.0, 1.0) as f32)
                    };
                    let next = if i + 1 == count { self.end_pos } else { end as f32 };
                    let len = next - prev;
                    if len > 0.0 {
                        let uv_end = self.u1 + (self.u2 - self.u1) * frac;
                        f(prev, len, self.u1, uv_end, true);
                        prev = next;
                    }
                }
            } else {
                f(self.da, self.d_mid, self.u1, self.u2, true);
            }
        }
        if self.db > 0.0 && self.size > self.end_pos {
            f(self.end_pos, self.size - self.end_pos, self.u2, 1.0, false);
        }
    }
}

/// Clears `out` and fills it with up to [`MAX_NINE_PARTS`] non-empty parts for a 9-slice panel of
/// `size = [width, height]` drawn from an image of `image = [width, height]` pixels.
///
/// Rules:
/// - Corner size is `inset * scale`; if opposite corners do not fit, both shrink by the same factor.
/// - Negative, `NaN` and infinite insets become `0`; insets are clamped to the image (and shrunk
///   proportionally if opposite insets sum past the image size).
/// - `scale <= 0` or non-finite becomes `1.0`.
/// - [`NineEdges::Repeat`] tiles edges and the centre from the start and cuts the last tile via its UV;
///   more than [`MAX_NINE_PARTS`] parts (or a zero-size source middle) falls back to [`NineEdges::Stretch`].
/// - Non-positive or non-finite `size` or `image` emits nothing.
pub fn nine_slice(size: [f32; 2], image: [f32; 2], s: &NineSlice, out: &mut Vec<NinePart>) {
    out.clear();
    if !(size[0].is_finite() && size[1].is_finite() && size[0] > 0.0 && size[1] > 0.0) {
        return;
    }
    if !(image[0].is_finite() && image[1].is_finite() && image[0] > 0.0 && image[1] > 0.0) {
        return;
    }
    let scale = if s.scale.is_finite() && s.scale > 0.0 { s.scale } else { 1.0 };

    let ax = build_axis(size[0], image[0], s.insets[0], s.insets[2], scale);
    let ay = build_axis(size[1], image[1], s.insets[1], s.insets[3], scale);

    let mut repeat = s.edges == NineEdges::Repeat;
    if repeat {
        let edges_x = usize::from(ax.da > 0.0) + usize::from(ax.db > 0.0 && ax.size > ax.end_pos);
        let edges_y = usize::from(ay.da > 0.0) + usize::from(ay.db > 0.0 && ay.size > ay.end_pos);
        let fits = match (ax.mid_count(true), ay.mid_count(true)) {
            (Some(mx), Some(my)) => {
                let mut total = edges_x.saturating_mul(edges_y);
                total = total.saturating_add(mx.saturating_mul(edges_y));
                total = total.saturating_add(my.saturating_mul(edges_x));
                if s.center {
                    total = total.saturating_add(mx.saturating_mul(my));
                }
                total <= MAX_NINE_PARTS
            }
            _ => false,
        };
        if !fits {
            repeat = false;
        }
    }

    ay.for_each_segment(repeat, |y, h, v0, v1, mid_y| {
        ax.for_each_segment(repeat, |x, w, u0, u1, mid_x| {
            if !s.center && mid_x && mid_y {
                return;
            }
            out.push(NinePart { rect: Rect::new(x, y, w, h), uv: [u0, v0, u1, v1] });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    fn assert_rect(got: Rect, x: f32, y: f32, w: f32, h: f32) {
        assert!(
            approx(got.x, x) && approx(got.y, y) && approx(got.w, w) && approx(got.h, h),
            "expected rect ({x}, {y}, {w}, {h}), got {got:?}"
        );
    }

    fn assert_uv(got: [f32; 4], want: [f32; 4]) {
        assert!(got.iter().zip(want).all(|(a, b)| approx(*a, b)), "expected uv {want:?}, got {got:?}");
    }

    #[test]
    fn empty_and_non_finite_inputs_emit_nothing() {
        let mut out = vec![NinePart { rect: Rect::new(1.0, 2.0, 3.0, 4.0), uv: [0.0, 0.0, 1.0, 1.0] }];
        let s = NineSlice::default();
        for (size, image) in [
            ([0.0, 10.0], [10.0, 10.0]),
            ([10.0, -1.0], [10.0, 10.0]),
            ([f32::NAN, 10.0], [10.0, 10.0]),
            ([f32::INFINITY, 10.0], [10.0, 10.0]),
            ([10.0, 10.0], [0.0, 10.0]),
            ([10.0, 10.0], [10.0, -2.0]),
            ([10.0, 10.0], [10.0, f32::NAN]),
            ([10.0, 10.0], [f32::INFINITY, 10.0]),
        ] {
            nine_slice(size, image, &s, &mut out);
            assert!(out.is_empty(), "size={size:?} image={image:?} produced {out:?}");
        }
    }

    #[test]
    fn zero_insets_emit_single_full_rect_and_clear_previous_output() {
        let mut out = Vec::new();
        let s = NineSlice { insets: [0.0; 4], scale: 2.0, edges: NineEdges::Stretch, center: true };
        nine_slice([50.0, 30.0], [10.0, 10.0], &s, &mut out);
        assert_eq!(out.len(), 1);
        assert_rect(out[0].rect, 0.0, 0.0, 50.0, 30.0);
        assert_uv(out[0].uv, [0.0, 0.0, 1.0, 1.0]);

        // Second call clears the prior entry.
        nine_slice([20.0, 10.0], [10.0, 10.0], &NineSlice { center: false, ..s }, &mut out);
        assert!(out.is_empty(), "hollow zero-inset panel has neither border nor centre: {out:?}");
    }

    #[test]
    fn stretch_asymmetric_insets_and_scale() {
        let mut out = Vec::new();
        let s = NineSlice { insets: [2.0, 1.0, 4.0, 3.0], scale: 2.0, edges: NineEdges::Stretch, center: true };
        // image = 10x10; scaled corners: left=4, top=2, right=8, bottom=6; middle: 28x12
        nine_slice([40.0, 20.0], [10.0, 10.0], &s, &mut out);
        assert_eq!(out.len(), 9);
        assert_rect(out[0].rect, 0.0, 0.0, 4.0, 2.0);
        assert_uv(out[0].uv, [0.0, 0.0, 0.2, 0.1]);
        assert_rect(out[1].rect, 4.0, 0.0, 28.0, 2.0);
        assert_uv(out[1].uv, [0.2, 0.0, 0.6, 0.1]);
        assert_rect(out[2].rect, 32.0, 0.0, 8.0, 2.0);
        assert_uv(out[2].uv, [0.6, 0.0, 1.0, 0.1]);
        assert_rect(out[4].rect, 4.0, 2.0, 28.0, 12.0);
        assert_uv(out[4].uv, [0.2, 0.1, 0.6, 0.7]);
        assert_rect(out[8].rect, 32.0, 14.0, 8.0, 6.0);
        assert_uv(out[8].uv, [0.6, 0.7, 1.0, 1.0]);
    }

    #[test]
    fn invalid_scale_becomes_one_and_bad_insets_become_zero() {
        let mut out = Vec::new();
        for bad_scale in [0.0, -3.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let s = NineSlice { insets: [2.0, f32::NAN, -5.0, f32::INFINITY], scale: bad_scale, ..NineSlice::default() };
            nine_slice([20.0, 20.0], [10.0, 10.0], &s, &mut out);
            assert_eq!(out.len(), 2, "bad_scale={bad_scale}: {out:?}");
            assert_rect(out[0].rect, 0.0, 0.0, 2.0, 20.0);
            assert_uv(out[0].uv, [0.0, 0.0, 0.2, 1.0]);
            assert_rect(out[1].rect, 2.0, 0.0, 18.0, 20.0);
            assert_uv(out[1].uv, [0.2, 0.0, 1.0, 1.0]);
        }
    }

    #[test]
    fn oversized_insets_clamp_and_shrink_proportionally_in_image_space() {
        let mut out = Vec::new();
        // insets individually fit (6 <= 10, 9 <= 10) but sum to 15 > 10 -> shrunk to 4 and 6
        let s = NineSlice { insets: [6.0, 0.0, 9.0, 0.0], scale: 1.0, edges: NineEdges::Stretch, center: true };
        nine_slice([10.0, 5.0], [10.0, 10.0], &s, &mut out);
        assert_eq!(out.len(), 2);
        assert_rect(out[0].rect, 0.0, 0.0, 4.0, 5.0);
        assert_uv(out[0].uv, [0.0, 0.0, 0.4, 1.0]);
        assert_rect(out[1].rect, 4.0, 0.0, 6.0, 5.0);
        assert_uv(out[1].uv, [0.4, 0.0, 1.0, 1.0]);

        // 12 clamps to image width (10) first, then [8, 10] shrinks by 10/18 -> [40/9, 50/9]
        let s_clamp = NineSlice { insets: [8.0, 0.0, 12.0, 0.0], scale: 1.0, edges: NineEdges::Stretch, center: true };
        nine_slice([10.0, 5.0], [10.0, 10.0], &s_clamp, &mut out);
        assert_eq!(out.len(), 2);
        assert_rect(out[0].rect, 0.0, 0.0, 40.0 / 9.0, 5.0);
        assert_uv(out[0].uv, [0.0, 0.0, 4.0 / 9.0, 1.0]);
        assert_rect(out[1].rect, 40.0 / 9.0, 0.0, 50.0 / 9.0, 5.0);
        assert_uv(out[1].uv, [4.0 / 9.0, 0.0, 1.0, 1.0]);

        // Single inset past image clamps to image.
        let s2 = NineSlice { insets: [50.0, 0.0, 0.0, 0.0], scale: 1.0, edges: NineEdges::Stretch, center: true };
        nine_slice([10.0, 5.0], [10.0, 10.0], &s2, &mut out);
        assert_eq!(out.len(), 1);
        assert_rect(out[0].rect, 0.0, 0.0, 10.0, 5.0);
        assert_uv(out[0].uv, [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn opposite_corners_shrink_by_same_factor_when_they_do_not_fit() {
        let mut out = Vec::new();
        // left=6, right=12 (sum 18 > 9 -> factor 0.5 -> 3 and 6); top=4, bottom=4 (sum 8 > 4 -> factor 0.5 -> 2 and 2)
        let s = NineSlice { insets: [6.0, 4.0, 12.0, 4.0], scale: 1.0, edges: NineEdges::Stretch, center: true };
        nine_slice([9.0, 4.0], [20.0, 20.0], &s, &mut out);
        assert_eq!(out.len(), 4, "middle spans are empty and omitted: {out:?}");
        assert_rect(out[0].rect, 0.0, 0.0, 3.0, 2.0);
        assert_uv(out[0].uv, [0.0, 0.0, 0.3, 0.2]);
        assert_rect(out[1].rect, 3.0, 0.0, 6.0, 2.0);
        assert_uv(out[1].uv, [0.4, 0.0, 1.0, 0.2]);
        assert_rect(out[2].rect, 0.0, 2.0, 3.0, 2.0);
        assert_uv(out[2].uv, [0.0, 0.8, 0.3, 1.0]);
        assert_rect(out[3].rect, 3.0, 2.0, 6.0, 2.0);
        assert_uv(out[3].uv, [0.4, 0.8, 1.0, 1.0]);
    }

    #[test]
    fn repeat_tiles_and_cuts_last_tile_uv_and_exact_fit_has_no_extra_tile() {
        let mut out = Vec::new();
        // image 10x4: left=2, mid=4, right=4; top=0, bottom=0
        let s = NineSlice { insets: [2.0, 0.0, 4.0, 0.0], scale: 1.0, edges: NineEdges::Repeat, center: true };
        // Exact fit: middle = 8 = 2 * 4
        nine_slice([14.0, 4.0], [10.0, 4.0], &s, &mut out);
        assert_eq!(out.len(), 4, "{out:?}");
        assert_rect(out[1].rect, 2.0, 0.0, 4.0, 4.0);
        assert_uv(out[1].uv, [0.2, 0.0, 0.6, 1.0]);
        assert_rect(out[2].rect, 6.0, 0.0, 4.0, 4.0);
        assert_uv(out[2].uv, [0.2, 0.0, 0.6, 1.0]);

        // Non-multiple: middle = 10 = 4 + 4 + 2 (last tile cut at half UV: 0.2..0.4)
        nine_slice([16.0, 4.0], [10.0, 4.0], &s, &mut out);
        assert_eq!(out.len(), 5, "{out:?}");
        assert_rect(out[3].rect, 10.0, 0.0, 2.0, 4.0);
        assert_uv(out[3].uv, [0.2, 0.0, 0.4, 1.0]);
        assert_rect(out[4].rect, 12.0, 0.0, 4.0, 4.0);
        assert_uv(out[4].uv, [0.6, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn repeat_cap_at_max_parts_falls_back_to_stretch_and_hollow_counts_accurately() {
        let mut out = Vec::new();
        // 32 * 32 = 1024 exact limit -> tiles.
        let s = NineSlice { insets: [0.0; 4], scale: 1.0, edges: NineEdges::Repeat, center: true };
        nine_slice([32.0, 32.0], [1.0, 1.0], &s, &mut out);
        assert_eq!(out.len(), MAX_NINE_PARTS);

        // 33 * 32 = 1056 > 1024 -> falls back to Stretch (1 part).
        nine_slice([33.0, 32.0], [1.0, 1.0], &s, &mut out);
        assert_eq!(out.len(), 1);
        assert_rect(out[0].rect, 0.0, 0.0, 33.0, 32.0);
        assert_uv(out[0].uv, [0.0, 0.0, 1.0, 1.0]);

        // Hollow border with 100x100 centre tiles: only 4 + 200 + 200 = 404 parts <= 1024 -> still repeats.
        let hollow = NineSlice { insets: [1.0, 1.0, 1.0, 1.0], scale: 1.0, edges: NineEdges::Repeat, center: false };
        nine_slice([102.0, 102.0], [3.0, 3.0], &hollow, &mut out);
        assert_eq!(out.len(), 404);

        // Huge hostile size/scale never panics or overflows.
        let hostile = NineSlice { insets: [1.0, 1.0, 1.0, 1.0], scale: 1e35, edges: NineEdges::Repeat, center: true };
        nine_slice([1e30, 1e30], [10.0, 10.0], &hostile, &mut out);
        assert!(!out.is_empty() && out.len() <= 9);
    }

    #[test]
    fn hollow_skips_centre_only_and_zero_mid_image_in_repeat_does_not_divide_by_zero() {
        let mut out = Vec::new();
        let hollow = NineSlice { insets: [2.0, 2.0, 2.0, 2.0], scale: 1.0, edges: NineEdges::Stretch, center: false };
        nine_slice([10.0, 10.0], [8.0, 8.0], &hollow, &mut out);
        assert_eq!(out.len(), 8);
        assert!(out.iter().all(|p| !(approx(p.rect.x, 2.0) && approx(p.rect.y, 2.0))));

        // Insets cover the whole 10x10 image, target is larger (20x10) in Repeat mode.
        let full = NineSlice { insets: [5.0, 0.0, 5.0, 0.0], scale: 1.0, edges: NineEdges::Repeat, center: true };
        nine_slice([20.0, 10.0], [10.0, 10.0], &full, &mut out);
        assert_eq!(out.len(), 3);
        assert_rect(out[1].rect, 5.0, 0.0, 10.0, 10.0);
        assert_uv(out[1].uv, [0.5, 0.0, 0.5, 1.0]);
    }
}

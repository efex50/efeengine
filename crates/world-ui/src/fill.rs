//! Painting [`ExtractedFill`] backgrounds and bar fills (solid colour or 9-slice image) via
//! `Draw2D`. Geometry comes from `efeengine_core::render::nine_slice`.

use efeengine_core::prelude::{TextureHandle, Vec2};
use efeengine_core::render::{Draw2D, NinePart, NineSlice, Rect, nine_slice};
use efeengine_ui::text_kit::shapes::Mesh;

use crate::components::Color;
use crate::extract::ExtractedFill;

/// Placement and appearance of a fill in logical pixels, plus DPI and 3D distance scales.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FillRect {
    /// Top-left corner in logical pixels.
    pub origin: Vec2,
    /// Size in logical pixels (already multiplied by `ui_scale`).
    pub size: Vec2,
    /// Effective opacity multiplier (`0.0..=1.0`).
    pub alpha: f32,
    /// Window DPI scale factor (logical px -> physical px).
    pub scale: f32,
    /// Distance scale factor from `Depth3D` (`1.0` for 2D roots).
    pub ui_scale: f32,
}

impl FillRect {
    /// Physical-pixel rectangle covering this fill.
    pub(crate) fn physical(self) -> Rect {
        Rect::new(self.origin.x * self.scale, self.origin.y * self.scale, self.size.x * self.scale, self.size.y * self.scale)
    }
}

/// Orientation and visible fraction used to cut a bar's 9-slice fill without squeezing its frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BarClip {
    /// Visible fraction in `0.0..=1.0`.
    pub fraction: f32,
    /// `true` for vertical bars (fill upward from bottom, cut from top); `false` for horizontal
    /// bars (fill rightward from left, cut from right).
    pub vertical: bool,
}

/// Clamps a bar fraction to `0.0..=1.0`, mapping non-finite values to `0.0`.
pub(crate) fn clamp_frac(v: f32) -> f32 {
    if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
}

/// Sub-rectangle of `full` covering fraction range `a..b` (`0.0..=1.0`).
/// Vertical bars fill upward from the bottom edge.
pub(crate) fn bar_sub_rect(full: Rect, a: f32, b: f32, vertical: bool) -> Rect {
    if vertical {
        Rect::new(full.x, full.y + full.h * (1.0 - b), full.w, full.h * (b - a))
    } else {
        Rect::new(full.x + full.w * a, full.y, full.w * (b - a), full.h)
    }
}

/// Multiplies `c`'s alpha channel by `alpha`.
pub(crate) fn faded(c: Color, alpha: f32) -> Color {
    [c[0], c[1], c[2], c[3] * alpha]
}

/// Paints `fill` across `area`, optionally clipped to the visible portion of a bar.
///
/// Solid colours are queued into `mesh` so consecutive untextured shapes batch together.
/// 9-slice fills flush `mesh` first to preserve draw order, lay out the geometry across the full
/// `area` via [`nine_slice`], and then cut any bar fill by position and UV so borders do not
/// squeeze. When a 9-slice texture's size is unknown (`None`), a single full-UV quad is emitted
/// with `Some(texture)` so it draws the same fallback as a `Sprite2D` with a missing texture.
pub(crate) fn paint_fill(
    fill: &ExtractedFill,
    area: FillRect,
    clip: Option<BarClip>,
    parts: &mut Vec<NinePart>,
    mesh: &mut Mesh,
    out: &mut dyn Draw2D,
) {
    if area.size.x <= 0.0 || area.size.y <= 0.0 {
        return;
    }
    let clip = clip.map(|c| BarClip { fraction: clamp_frac(c.fraction), vertical: c.vertical });
    if clip.is_some_and(|c| c.fraction <= 0.0) {
        return;
    }
    let full = area.physical();
    let dest = match clip {
        None => full,
        Some(c) => bar_sub_rect(full, 0.0, c.fraction, c.vertical),
    };
    match fill {
        ExtractedFill::Color(c) => {
            mesh.rect(dest, faded(*c, area.alpha));
        }
        ExtractedFill::Nine { texture, slice, tint, tex_size } => {
            mesh.flush(out);
            let color = faded(*tint, area.alpha);
            let Some((tw, th)) = *tex_size else {
                out.quad(Some(*texture), dest, [0.0, 0.0, 1.0, 1.0], color);
                return;
            };
            paint_nine(*texture, full, [tw as f32, th as f32], slice, area.scale * area.ui_scale, clip, color, parts, out);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_nine(
    texture: TextureHandle,
    full: Rect,
    image: [f32; 2],
    slice: &NineSlice,
    px_scale: f32,
    clip: Option<BarClip>,
    color: Color,
    parts: &mut Vec<NinePart>,
    out: &mut dyn Draw2D,
) {
    // Normalize `slice.scale` before multiplying by `px_scale` so invalid values (0, negative,
    // NaN) still become 1.0 logical pixel per image pixel before DPI and distance scaling apply.
    let slice_scale = if slice.scale.is_finite() && slice.scale > 0.0 { slice.scale } else { 1.0 };
    let scaled = NineSlice { scale: slice_scale * px_scale, ..*slice };
    nine_slice([full.w, full.h], image, &scaled, parts);
    for &part in parts.iter() {
        let Some(p) = clip_part(part, full.w, full.h, clip) else { continue };
        let rect = Rect::new(full.x + p.rect.x, full.y + p.rect.y, p.rect.w, p.rect.h);
        out.quad(Some(texture), rect, p.uv, color);
    }
}

fn clip_part(part: NinePart, full_w: f32, full_h: f32, clip: Option<BarClip>) -> Option<NinePart> {
    let Some(c) = clip else { return Some(part) };
    if c.fraction >= 1.0 {
        return Some(part);
    }
    let r = part.rect;
    let [u0, v0, u1, v1] = part.uv;
    if c.vertical {
        // Vertical bars fill from the bottom: cut everything above `clip_y`.
        let clip_y = full_h * (1.0 - c.fraction);
        let y0 = r.y;
        let y1 = r.y + r.h;
        if y1 <= clip_y || r.h <= 0.0 {
            return None;
        }
        if y0 >= clip_y {
            return Some(part);
        }
        let t = ((clip_y - y0) / r.h).clamp(0.0, 1.0);
        Some(NinePart { rect: Rect::new(r.x, clip_y, r.w, y1 - clip_y), uv: [u0, v0 + (v1 - v0) * t, u1, v1] })
    } else {
        // Horizontal bars fill from the left: cut everything right of `clip_x`.
        let clip_x = full_w * c.fraction;
        let x0 = r.x;
        let x1 = r.x + r.w;
        if x0 >= clip_x || r.w <= 0.0 {
            return None;
        }
        if x1 <= clip_x {
            return Some(part);
        }
        let t = ((clip_x - x0) / r.w).clamp(0.0, 1.0);
        Some(NinePart { rect: Rect::new(x0, r.y, clip_x - x0, r.h), uv: [u0, v0, u0 + (u1 - u0) * t, v1] })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use efeengine_core::render::{DrawList, MAX_NINE_PARTS, NineEdges};

    use super::*;
    use crate::draw::WorldUiOverlay;
    use crate::extract::{Item, Snapshot};

    #[derive(Clone, Copy, Debug)]
    struct DrawnQuad {
        texture: u32,
        rect: Rect,
        uv: [f32; 4],
        color: Color,
    }

    fn extract_quads(list: &DrawList) -> Vec<DrawnQuad> {
        let mut out = Vec::new();
        let verts = list.vertices();
        let idx = list.indices();
        for cmd in list.commands() {
            let cv = &verts[cmd.verts.start as usize..cmd.verts.end as usize];
            let ci = &idx[cmd.indices.start as usize..cmd.indices.end as usize];
            assert_eq!(ci.len() % 6, 0, "expected quads, got {} indices", ci.len());
            for q in ci.as_chunks::<6>().0 {
                let (v0, v1, v2, v3) = (cv[q[0] as usize], cv[q[1] as usize], cv[q[2] as usize], cv[q[5] as usize]);
                assert_eq!(q[0], q[3]);
                assert_eq!(q[2], q[4]);
                out.push(DrawnQuad {
                    texture: cmd.state.texture,
                    rect: Rect::new(v0.pos[0], v0.pos[1], v2.pos[0] - v0.pos[0], v2.pos[1] - v0.pos[1]),
                    uv: [v0.uv[0], v0.uv[1], v2.uv[0], v2.uv[1]],
                    color: v0.color,
                });
                assert_eq!(v1.color, v0.color);
                assert_eq!(v3.color, v0.color);
            }
        }
        out
    }

    fn assert_quad(got: DrawnQuad, tex: u32, rect: [f32; 4], uv: [f32; 4], color: Color) {
        let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        assert_eq!(got.texture, tex, "texture id");
        let gr = [got.rect.x, got.rect.y, got.rect.w, got.rect.h];
        assert!(gr.iter().zip(rect).all(|(a, b)| near(*a, b)), "rect expected {rect:?}, got {gr:?}");
        assert!(got.uv.iter().zip(uv).all(|(a, b)| near(*a, b)), "uv expected {uv:?}, got {:?}", got.uv);
        assert!(got.color.iter().zip(color).all(|(a, b)| near(*a, b)), "color expected {color:?}, got {:?}", got.color);
    }

    fn run_paint(fill: &ExtractedFill, area: FillRect, clip: Option<BarClip>) -> Vec<DrawnQuad> {
        let mut list = DrawList::new();
        let mut mesh = Mesh::new();
        let mut parts = Vec::new();
        paint_fill(fill, area, clip, &mut parts, &mut mesh, &mut list);
        mesh.flush(&mut list);
        extract_quads(&list)
    }

    #[test]
    fn panel_exact_quads_at_scale_1_1_5_and_distance_scale() {
        let tex = TextureHandle { id: 12 };
        let fill = ExtractedFill::Nine {
            texture: tex,
            slice: NineSlice { insets: [2.0, 1.0, 4.0, 3.0], scale: 2.0, edges: NineEdges::Stretch, center: true },
            tint: [1.0; 4],
            tex_size: Some((10, 10)),
        };

        // scale 1.0, ui_scale 1.0: corners are 4, 2, 8, 6; middle is 28 x 12; shifted by (10, 5).
        let q1 = run_paint(
            &fill,
            FillRect { origin: Vec2::new(10.0, 5.0), size: Vec2::new(40.0, 20.0), alpha: 1.0, scale: 1.0, ui_scale: 1.0 },
            None,
        );
        assert_eq!(q1.len(), 9);
        assert_quad(q1[0], 12, [10.0, 5.0, 4.0, 2.0], [0.0, 0.0, 0.2, 0.1], [1.0; 4]);
        assert_quad(q1[1], 12, [14.0, 5.0, 28.0, 2.0], [0.2, 0.0, 0.6, 0.1], [1.0; 4]);
        assert_quad(q1[2], 12, [42.0, 5.0, 8.0, 2.0], [0.6, 0.0, 1.0, 0.1], [1.0; 4]);
        assert_quad(q1[3], 12, [10.0, 7.0, 4.0, 12.0], [0.0, 0.1, 0.2, 0.7], [1.0; 4]);
        assert_quad(q1[4], 12, [14.0, 7.0, 28.0, 12.0], [0.2, 0.1, 0.6, 0.7], [1.0; 4]);
        assert_quad(q1[5], 12, [42.0, 7.0, 8.0, 12.0], [0.6, 0.1, 1.0, 0.7], [1.0; 4]);
        assert_quad(q1[6], 12, [10.0, 19.0, 4.0, 6.0], [0.0, 0.7, 0.2, 1.0], [1.0; 4]);
        assert_quad(q1[7], 12, [14.0, 19.0, 28.0, 6.0], [0.2, 0.7, 0.6, 1.0], [1.0; 4]);
        assert_quad(q1[8], 12, [42.0, 19.0, 8.0, 6.0], [0.6, 0.7, 1.0, 1.0], [1.0; 4]);

        // scale 1.5, ui_scale 1.0: origin (15, 7.5), corners 6, 3, 12, 9; middle 42 x 18.
        let q15 = run_paint(
            &fill,
            FillRect { origin: Vec2::new(10.0, 5.0), size: Vec2::new(40.0, 20.0), alpha: 1.0, scale: 1.5, ui_scale: 1.0 },
            None,
        );
        assert_eq!(q15.len(), 9);
        assert_quad(q15[0], 12, [15.0, 7.5, 6.0, 3.0], [0.0, 0.0, 0.2, 0.1], [1.0; 4]);
        assert_quad(q15[1], 12, [21.0, 7.5, 42.0, 3.0], [0.2, 0.0, 0.6, 0.1], [1.0; 4]);
        assert_quad(q15[2], 12, [63.0, 7.5, 12.0, 3.0], [0.6, 0.0, 1.0, 0.1], [1.0; 4]);
        assert_quad(q15[4], 12, [21.0, 10.5, 42.0, 18.0], [0.2, 0.1, 0.6, 0.7], [1.0; 4]);
        assert_quad(q15[8], 12, [63.0, 28.5, 12.0, 9.0], [0.6, 0.7, 1.0, 1.0], [1.0; 4]);

        // scale 1.5, ui_scale 2.0 (distance scale: logical size is already scaled to 80 x 40):
        // corners double again to 12, 6, 24, 18; middle 84 x 36.
        let qd = run_paint(
            &fill,
            FillRect { origin: Vec2::new(10.0, 5.0), size: Vec2::new(80.0, 40.0), alpha: 1.0, scale: 1.5, ui_scale: 2.0 },
            None,
        );
        assert_eq!(qd.len(), 9);
        assert_quad(qd[0], 12, [15.0, 7.5, 12.0, 6.0], [0.0, 0.0, 0.2, 0.1], [1.0; 4]);
        assert_quad(qd[4], 12, [27.0, 13.5, 84.0, 36.0], [0.2, 0.1, 0.6, 0.7], [1.0; 4]);
        assert_quad(qd[8], 12, [111.0, 49.5, 24.0, 18.0], [0.6, 0.7, 1.0, 1.0], [1.0; 4]);
    }

    #[test]
    fn invalid_slice_scale_keeps_dpi_and_distance_scale() {
        for bad in [0.0, -2.0, f32::NAN, f32::INFINITY] {
            let fill = ExtractedFill::Nine {
                texture: TextureHandle { id: 3 },
                slice: NineSlice { insets: [2.0, 0.0, 2.0, 0.0], scale: bad, ..NineSlice::default() },
                tint: [1.0; 4],
                tex_size: Some((10, 10)),
            };
            // `bad` -> 1.0 logical px/img px, * (scale 1.5 * ui_scale 2.0) = 3.0 -> corner width 6.0.
            let q =
                run_paint(&fill, FillRect { origin: Vec2::ZERO, size: Vec2::new(40.0, 20.0), alpha: 1.0, scale: 1.5, ui_scale: 2.0 }, None);
            assert_eq!(q.len(), 3, "bad={bad}");
            assert_quad(q[0], 3, [0.0, 0.0, 6.0, 30.0], [0.0, 0.0, 0.2, 1.0], [1.0; 4]);
            assert_quad(q[1], 3, [6.0, 0.0, 48.0, 30.0], [0.2, 0.0, 0.8, 1.0], [1.0; 4]);
            assert_quad(q[2], 3, [54.0, 0.0, 6.0, 30.0], [0.8, 0.0, 1.0, 1.0], [1.0; 4]);
        }
    }

    #[test]
    fn horizontal_bar_clips_without_squeezing_at_0_005_05_and_1() {
        let fill = ExtractedFill::Nine {
            texture: TextureHandle { id: 5 },
            slice: NineSlice { insets: [6.0, 0.0, 6.0, 0.0], scale: 1.0, edges: NineEdges::Stretch, center: true },
            tint: [1.0; 4],
            tex_size: Some((16, 16)),
        };
        let area = FillRect { origin: Vec2::new(10.0, 20.0), size: Vec2::new(100.0, 20.0), alpha: 1.0, scale: 1.0, ui_scale: 1.0 };

        // 0.0: nothing.
        assert!(run_paint(&fill, area, Some(BarClip { fraction: 0.0, vertical: false })).is_empty());

        // 0.05 (5 px < left inset 6 px): left corner cut at x = 5, UV ends at 5/16 = 0.3125.
        let q05 = run_paint(&fill, area, Some(BarClip { fraction: 0.05, vertical: false }));
        assert_eq!(q05.len(), 1);
        assert_quad(q05[0], 5, [10.0, 20.0, 5.0, 20.0], [0.0, 0.0, 5.0 / 16.0, 1.0], [1.0; 4]);

        // 0.5 (50 px): full left corner + middle [6, 50] with UV [0.375, 0.375 + 0.25 * (44/88)].
        let q50 = run_paint(&fill, area, Some(BarClip { fraction: 0.5, vertical: false }));
        assert_eq!(q50.len(), 2);
        assert_quad(q50[0], 5, [10.0, 20.0, 6.0, 20.0], [0.0, 0.0, 0.375, 1.0], [1.0; 4]);
        assert_quad(q50[1], 5, [16.0, 20.0, 44.0, 20.0], [0.375, 0.0, 0.5, 1.0], [1.0; 4]);

        // 0.97 (97 px): cuts inside right corner [94, 100] at 97 -> UV ends at 0.625 + 0.375 * 0.5 = 0.8125.
        let q97 = run_paint(&fill, area, Some(BarClip { fraction: 0.97, vertical: false }));
        assert_eq!(q97.len(), 3);
        assert_quad(q97[2], 5, [104.0, 20.0, 3.0, 20.0], [0.625, 0.0, 0.8125, 1.0], [1.0; 4]);

        // 1.0: all 3 parts untouched.
        let q100 = run_paint(&fill, area, Some(BarClip { fraction: 1.0, vertical: false }));
        assert_eq!(q100.len(), 3);
        assert_quad(q100[0], 5, [10.0, 20.0, 6.0, 20.0], [0.0, 0.0, 0.375, 1.0], [1.0; 4]);
        assert_quad(q100[1], 5, [16.0, 20.0, 88.0, 20.0], [0.375, 0.0, 0.625, 1.0], [1.0; 4]);
        assert_quad(q100[2], 5, [104.0, 20.0, 6.0, 20.0], [0.625, 0.0, 1.0, 1.0], [1.0; 4]);

        // NaN fraction emits nothing.
        assert!(run_paint(&fill, area, Some(BarClip { fraction: f32::NAN, vertical: false })).is_empty());
    }

    #[test]
    fn vertical_bar_clips_from_top_at_0_005_05_and_1() {
        let fill = ExtractedFill::Nine {
            texture: TextureHandle { id: 6 },
            slice: NineSlice { insets: [0.0, 6.0, 0.0, 6.0], scale: 1.0, edges: NineEdges::Stretch, center: true },
            tint: [1.0; 4],
            tex_size: Some((16, 16)),
        };
        let area = FillRect { origin: Vec2::new(4.0, 8.0), size: Vec2::new(20.0, 100.0), alpha: 1.0, scale: 1.0, ui_scale: 1.0 };

        // 0.0: nothing.
        assert!(run_paint(&fill, area, Some(BarClip { fraction: 0.0, vertical: true })).is_empty());

        // 0.05 (bottom 5 px < bottom inset 6 px): cut from top at y = 95, UV starts at 11/16 = 0.6875.
        let q05 = run_paint(&fill, area, Some(BarClip { fraction: 0.05, vertical: true }));
        assert_eq!(q05.len(), 1);
        assert_quad(q05[0], 6, [4.0, 103.0, 20.0, 5.0], [0.0, 11.0 / 16.0, 1.0, 1.0], [1.0; 4]);

        // 0.5 (bottom 50 px): half middle [50, 94] + full bottom corner [94, 100].
        let q50 = run_paint(&fill, area, Some(BarClip { fraction: 0.5, vertical: true }));
        assert_eq!(q50.len(), 2);
        assert_quad(q50[0], 6, [4.0, 58.0, 20.0, 44.0], [0.0, 0.5, 1.0, 0.625], [1.0; 4]);
        assert_quad(q50[1], 6, [4.0, 102.0, 20.0, 6.0], [0.0, 0.625, 1.0, 1.0], [1.0; 4]);

        // 0.97 (bottom 97 px): cuts inside top corner [0, 6] at y = 3 -> UV starts at 0.375 * 0.5 = 0.1875.
        let q97 = run_paint(&fill, area, Some(BarClip { fraction: 0.97, vertical: true }));
        assert_eq!(q97.len(), 3);
        assert_quad(q97[0], 6, [4.0, 11.0, 20.0, 3.0], [0.0, 0.1875, 1.0, 0.375], [1.0; 4]);

        // 1.0: all 3 parts untouched.
        let q100 = run_paint(&fill, area, Some(BarClip { fraction: 1.0, vertical: true }));
        assert_eq!(q100.len(), 3);
        assert_quad(q100[0], 6, [4.0, 8.0, 20.0, 6.0], [0.0, 0.0, 1.0, 0.375], [1.0; 4]);
        assert_quad(q100[1], 6, [4.0, 14.0, 20.0, 88.0], [0.0, 0.375, 1.0, 0.625], [1.0; 4]);
        assert_quad(q100[2], 6, [4.0, 102.0, 20.0, 6.0], [0.0, 0.625, 1.0, 1.0], [1.0; 4]);
    }

    #[test]
    fn repeat_clipping_and_max_parts_cap() {
        let fill = ExtractedFill::Nine {
            texture: TextureHandle { id: 8 },
            slice: NineSlice { insets: [2.0, 0.0, 2.0, 0.0], scale: 1.0, edges: NineEdges::Repeat, center: true },
            tint: [1.0; 4],
            tex_size: Some((8, 4)),
        };
        // Middle tile is 4 px wide; full bar 16 px = corner(2) + tile(4) + tile(4) + tile(4) + corner(2).
        // Cut at 0.5 (8 px) keeps corner(2) + full tile(4) + half tile(2) with UV [0.25, 0.5].
        let area = FillRect { origin: Vec2::ZERO, size: Vec2::new(16.0, 4.0), alpha: 1.0, scale: 1.0, ui_scale: 1.0 };
        let q = run_paint(&fill, area, Some(BarClip { fraction: 0.5, vertical: false }));
        assert_eq!(q.len(), 3);
        assert_quad(q[0], 8, [0.0, 0.0, 2.0, 4.0], [0.0, 0.0, 0.25, 1.0], [1.0; 4]);
        assert_quad(q[1], 8, [2.0, 0.0, 4.0, 4.0], [0.25, 0.0, 0.75, 1.0], [1.0; 4]);
        assert_quad(q[2], 8, [6.0, 0.0, 2.0, 4.0], [0.25, 0.0, 0.5, 1.0], [1.0; 4]);

        // Huge repeat grid stays within MAX_NINE_PARTS (falls back to stretch).
        let huge = FillRect { origin: Vec2::ZERO, size: Vec2::new(10_000.0, 10_000.0), alpha: 1.0, scale: 1.0, ui_scale: 1.0 };
        let qh = run_paint(&fill, huge, None);
        assert!(qh.len() <= MAX_NINE_PARTS, "emitted {} parts", qh.len());
        assert_eq!(qh.len(), 3);
    }

    #[test]
    fn alpha_and_tint_multiply_into_every_quad() {
        let fill = ExtractedFill::Nine {
            texture: TextureHandle { id: 9 },
            slice: NineSlice { insets: [2.0, 2.0, 2.0, 2.0], scale: 1.0, edges: NineEdges::Stretch, center: true },
            tint: [0.5, 0.8, 1.0, 0.6],
            tex_size: Some((8, 8)),
        };
        let area = FillRect { origin: Vec2::ZERO, size: Vec2::new(20.0, 20.0), alpha: 0.5, scale: 1.0, ui_scale: 1.0 };
        let quads = run_paint(&fill, area, None);
        assert_eq!(quads.len(), 9);
        for q in quads {
            assert_eq!(q.color, [0.5, 0.8, 1.0, 0.3]);
        }
    }

    #[test]
    fn missing_texture_matches_sprite2d_quad() {
        let tex = TextureHandle { id: 77 };
        let tint = [0.2, 0.6, 0.9, 0.8];
        let alpha = 0.5;
        let missing = ExtractedFill::Nine {
            texture: tex,
            slice: NineSlice { insets: [4.0; 4], scale: 1.0, ..NineSlice::default() },
            tint,
            tex_size: None,
        };
        let area = FillRect { origin: Vec2::new(10.0, 12.0), size: Vec2::new(40.0, 16.0), alpha, scale: 1.5, ui_scale: 1.0 };
        let fill_quads = run_paint(&missing, area, None);

        // Compare against Sprite2D through WorldUiOverlay::paint.
        let mut ov = WorldUiOverlay::new(Rc::new(RefCell::new(Snapshot::default())));
        let mut sprite_list = DrawList::new();
        let sprite = Item::Sprite { texture: tex, size: Vec2::new(40.0, 16.0), tint };
        ov.paint(&sprite, area.origin, alpha, area.scale, area.ui_scale, TextureHandle { id: 999 }, &mut sprite_list);
        let sprite_quads = extract_quads(&sprite_list);

        assert_eq!(fill_quads.len(), 1);
        assert_eq!(sprite_quads.len(), 1);
        assert_quad(
            fill_quads[0],
            sprite_quads[0].texture,
            [sprite_quads[0].rect.x, sprite_quads[0].rect.y, sprite_quads[0].rect.w, sprite_quads[0].rect.h],
            sprite_quads[0].uv,
            sprite_quads[0].color,
        );

        // Clipped missing bar fill shows the shown fraction with full UV (and nothing at 0).
        let half = run_paint(&missing, area, Some(BarClip { fraction: 0.5, vertical: false }));
        assert_eq!(half.len(), 1);
        assert_quad(half[0], tex.id, [15.0, 18.0, 30.0, 24.0], [0.0, 0.0, 1.0, 1.0], [0.2, 0.6, 0.9, 0.4]);
        assert!(run_paint(&missing, area, Some(BarClip { fraction: 0.0, vertical: false })).is_empty());
    }

    #[test]
    fn bar_draw_order_is_always_back_ghost_fill() {
        let back_tex = TextureHandle { id: 10 };
        let fill_tex = TextureHandle { id: 20 };
        let nine = |t| ExtractedFill::Nine {
            texture: t,
            slice: NineSlice { insets: [2.0, 0.0, 2.0, 0.0], scale: 1.0, ..NineSlice::default() },
            tint: [1.0; 4],
            tex_size: Some((8, 8)),
        };
        let back_col = [0.1, 0.1, 0.1, 1.0];
        let ghost_col = [1.0, 0.9, 0.2, 1.0];
        let fill_col = [0.2, 0.9, 0.2, 1.0];

        let cases = [
            (ExtractedFill::Color(back_col), ExtractedFill::Color(fill_col), vec![(0, back_col), (0, ghost_col), (0, fill_col)]),
            (nine(back_tex), ExtractedFill::Color(fill_col), vec![(10, [1.0; 4]), (0, ghost_col), (0, fill_col)]),
            (ExtractedFill::Color(back_col), nine(fill_tex), vec![(0, back_col), (0, ghost_col), (20, [1.0; 4])]),
            (nine(back_tex), nine(fill_tex), vec![(10, [1.0; 4]), (0, ghost_col), (20, [1.0; 4])]),
        ];

        let mut ov = WorldUiOverlay::new(Rc::new(RefCell::new(Snapshot::default())));
        for (back, fill, expected) in cases {
            let item =
                Item::Bar { size: Vec2::new(40.0, 10.0), shown: 0.5, ghost: 0.8, back, fill, ghost_color: ghost_col, vertical: false };
            let mut list = DrawList::new();
            ov.paint(&item, Vec2::ZERO, 1.0, 1.0, 1.0, TextureHandle { id: 999 }, &mut list);
            let mut runs: Vec<(u32, Color)> = Vec::new();
            for q in extract_quads(&list) {
                let entry = (q.texture, q.color);
                if runs.last() != Some(&entry) {
                    runs.push(entry);
                }
            }
            assert_eq!(runs, expected);
        }
    }
}

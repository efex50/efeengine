//! World-space textured quads collected each frame and merged into the 2D pass by layer.
//!
//! Plugins push batches into the [`Quads2D`] resource during `Stage::RenderExtract` between
//! `order::USER + 1` and `order::LATE - 1`. At `order::LATE`, [`quads_extract`](super::quads_extract)
//! sorts the batches stably by `(layer, rank, entity)`, shares the resulting `Arc<QuadList>` with
//! every window's [`Frame2D::quads`](super::Frame2D::quads), and recycles the previous frame's
//! allocation when nothing else still holds it.

use std::ops::Range;
use std::sync::Arc;

use hecs::Entity;

use super::draw2d::{Blend, Filter};
use crate::engine::components::TextureHandle;

/// Maximum number of quads accepted in a single frame. Further quads are dropped with one warning.
pub const MAX_QUADS_PER_FRAME: usize = 65_536;

/// One world-space textured quad (56 bytes, `Pod`).
///
/// Corners lie at `center ± axis_x / 2 ± axis_y / 2`. `uv_min` maps to the top-left corner
/// (`center - axis_x / 2 + axis_y / 2`) and `uv_max` maps to the bottom-right corner
/// (`center + axis_x / 2 - axis_y / 2`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Quad2D {
    /// Quad centre in world units.
    pub center: [f32; 2],
    /// Full width vector in world units (rotation and size included).
    pub axis_x: [f32; 2],
    /// Full height vector in world units, pointing up (rotation and size included).
    pub axis_y: [f32; 2],
    /// Top-left texture coordinate (at `center - axis_x / 2 + axis_y / 2`).
    pub uv_min: [f32; 2],
    /// Bottom-right texture coordinate (at `center + axis_x / 2 - axis_y / 2`).
    pub uv_max: [f32; 2],
    /// Linear RGBA tint with straight alpha, like `Sprite::color`.
    pub color: [f32; 4],
}

impl Quad2D {
    /// True when every coordinate, UV and colour channel is finite.
    pub fn is_finite(&self) -> bool {
        self.center[0].is_finite()
            && self.center[1].is_finite()
            && self.axis_x[0].is_finite()
            && self.axis_x[1].is_finite()
            && self.axis_y[0].is_finite()
            && self.axis_y[1].is_finite()
            && self.uv_min[0].is_finite()
            && self.uv_min[1].is_finite()
            && self.uv_max[0].is_finite()
            && self.uv_max[1].is_finite()
            && self.color[0].is_finite()
            && self.color[1].is_finite()
            && self.color[2].is_finite()
            && self.color[3].is_finite()
    }
}

/// Draw state and ordering key of a [`QuadBatch`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct QuadStyle {
    /// 2D layer (ascending; drawn after sprites of the same layer and before shader hooks).
    pub layer: i32,
    /// Order within a layer (ascending: e.g. particles 10, text 20).
    pub rank: u8,
    /// Texture handle in [`Textures`](super::Textures); `NONE` (0) or unknown draws white.
    pub texture: TextureHandle,
    /// Blend mode used to composite the batch.
    pub blend: Blend,
    /// Sampling filter, or `None` to use the renderer's default filter.
    pub filter: Option<Filter>,
}

/// A contiguous range of [`Quad2D`] entries sharing one [`QuadStyle`] and owning entity id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuadBatch {
    pub style: QuadStyle,
    /// Owning entity id (`Entity::id()`), used to break ties within `(layer, rank)`.
    pub entity: u32,
    /// Index range into [`QuadList::quads`].
    pub range: Range<u32>,
}

/// One frame's world-space quads and their batches.
///
/// After [`quads_extract`](super::quads_extract) runs, `batches` is stably sorted by
/// `(style.layer, style.rank, entity)`. Quads themselves stay in submission order; each batch's
/// `range` points to its slice inside `quads`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuadList {
    pub quads: Vec<Quad2D>,
    pub batches: Vec<QuadBatch>,
}

impl QuadList {
    /// True when there are no batches to draw.
    pub fn is_empty(&self) -> bool {
        self.batches.is_empty()
    }

    /// Remove all quads and batches while keeping allocated capacity.
    pub fn clear(&mut self) {
        self.quads.clear();
        self.batches.clear();
    }
}

/// Resource collecting the current frame's [`Quad2D`] batches.
///
/// Push in `Stage::RenderExtract` between `order::USER + 1` and `order::LATE - 1`. At
/// `order::LATE`, [`quads_extract`](super::quads_extract) sorts the batches, puts an `Arc` of the
/// list into every window's [`Frame2D::quads`](super::Frame2D::quads), and starts a new empty list
/// reusing the previous frame's allocation when no other owner still holds it.
#[derive(Debug, Default)]
pub struct Quads2D {
    current: Arc<QuadList>,
    sort_scratch: Vec<QuadBatch>,
    warned_cap: bool,
}

impl Quads2D {
    /// Append `quads` under `entity` and `style`.
    ///
    /// Non-finite quads are dropped. Quads beyond [`MAX_QUADS_PER_FRAME`] are dropped with one
    /// warning. Empty batches are not recorded, and consecutive pushes with identical `style` and
    /// `entity` extend the last batch.
    pub fn push(&mut self, entity: Entity, style: QuadStyle, quads: impl IntoIterator<Item = Quad2D>) {
        let mut hit_cap = false;
        let list = Arc::make_mut(&mut self.current);
        let start = list.quads.len();
        for q in quads {
            if !q.is_finite() {
                continue;
            }
            if list.quads.len() >= MAX_QUADS_PER_FRAME {
                hit_cap = true;
                break;
            }
            list.quads.push(q);
        }
        let end = list.quads.len();
        if end > start {
            let entity_id = entity.id();
            match list.batches.last_mut() {
                Some(last) if last.style == style && last.entity == entity_id && last.range.end == start as u32 => {
                    last.range.end = end as u32;
                }
                _ => list.batches.push(QuadBatch { style, entity: entity_id, range: start as u32..end as u32 }),
            }
        }
        if hit_cap && !self.warned_cap {
            self.warned_cap = true;
            crate::global_warn(&format!("quad limit of {MAX_QUADS_PER_FRAME} per frame reached; extra quads were dropped"));
        }
    }

    /// Number of quads collected so far this frame.
    pub fn len(&self) -> usize {
        self.current.quads.len()
    }

    /// True when no quads have been collected yet this frame.
    pub fn is_empty(&self) -> bool {
        self.current.quads.is_empty()
    }

    /// Sort the collected batches stably by `(layer, rank, entity)` and return the shared list.
    pub(crate) fn finish(&mut self) -> Arc<QuadList> {
        let list = Arc::make_mut(&mut self.current);
        stable_sort_batches(&mut list.batches, &mut self.sort_scratch);
        Arc::clone(&self.current)
    }

    /// Reuse `old` as next frame's buffer when no other owner still holds a reference to it.
    pub(crate) fn recycle(&mut self, mut old: Arc<QuadList>) {
        if let Some(list) = Arc::get_mut(&mut old) {
            list.clear();
            self.current = old;
        } else {
            self.current = Arc::new(QuadList::default());
        }
    }
}

fn batch_key(b: &QuadBatch) -> (i32, u8, u32) {
    (b.style.layer, b.style.rank, b.entity)
}

/// Stable bottom-up merge sort that reuses `scratch` so steady frames never allocate.
fn stable_sort_batches(batches: &mut Vec<QuadBatch>, scratch: &mut Vec<QuadBatch>) {
    if batches.is_sorted_by_key(batch_key) {
        return;
    }
    let n = batches.len();
    scratch.clear();
    scratch.reserve(n);
    let mut src = std::mem::take(batches);
    let mut dst = std::mem::take(scratch);
    let mut width = 1usize;
    while width < n {
        dst.clear();
        let mut i = 0;
        while i < n {
            let mid = (i + width).min(n);
            let end = (mid + width).min(n);
            let (mut l, mut r) = (i, mid);
            while l < mid && r < end {
                if batch_key(&src[l]) <= batch_key(&src[r]) {
                    dst.push(src[l].clone());
                    l += 1;
                } else {
                    dst.push(src[r].clone());
                    r += 1;
                }
            }
            dst.extend_from_slice(&src[l..mid]);
            dst.extend_from_slice(&src[r..end]);
            i = end;
        }
        std::mem::swap(&mut src, &mut dst);
        width = width.saturating_mul(2);
    }
    *batches = src;
    *scratch = dst;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit_quad(x: f32) -> Quad2D {
        Quad2D { center: [x, 0.0], axis_x: [1.0, 0.0], axis_y: [0.0, 1.0], uv_min: [0.0, 0.0], uv_max: [1.0, 1.0], color: [1.0; 4] }
    }

    fn style(layer: i32, rank: u8, tex: u32) -> QuadStyle {
        QuadStyle { layer, rank, texture: TextureHandle { id: tex }, blend: Blend::Alpha, filter: None }
    }

    #[test]
    fn quad_layout_is_56_bytes_pod() {
        assert_eq!(std::mem::size_of::<Quad2D>(), 56);
        assert_eq!(std::mem::offset_of!(Quad2D, center), 0);
        assert_eq!(std::mem::offset_of!(Quad2D, axis_x), 8);
        assert_eq!(std::mem::offset_of!(Quad2D, axis_y), 16);
        assert_eq!(std::mem::offset_of!(Quad2D, uv_min), 24);
        assert_eq!(std::mem::offset_of!(Quad2D, uv_max), 32);
        assert_eq!(std::mem::offset_of!(Quad2D, color), 40);
    }

    #[test]
    fn drops_non_finite_quads_and_empty_batches() {
        let mut q = Quads2D::default();
        let bad_cases = [
            Quad2D { center: [f32::NAN, 0.0], ..unit_quad(0.0) },
            Quad2D { axis_x: [f32::INFINITY, 0.0], ..unit_quad(0.0) },
            Quad2D { axis_y: [0.0, f32::NEG_INFINITY], ..unit_quad(0.0) },
            Quad2D { uv_min: [f32::NAN, 0.0], ..unit_quad(0.0) },
            Quad2D { uv_max: [1.0, f32::INFINITY], ..unit_quad(0.0) },
            Quad2D { color: [1.0, 1.0, 1.0, f32::NAN], ..unit_quad(0.0) },
        ];
        q.push(Entity::DANGLING, style(0, 10, 1), bad_cases);
        assert!(q.is_empty());
        let list = q.finish();
        assert!(list.is_empty());

        q.push(Entity::DANGLING, style(0, 10, 1), [bad_cases[0], unit_quad(1.0), bad_cases[1], unit_quad(2.0)]);
        assert_eq!(q.len(), 2);
        let list = q.finish();
        assert_eq!(list.batches.len(), 1);
        assert_eq!(list.quads.len(), 2);
        assert_eq!(list.quads[0].center[0], 1.0);
        assert_eq!(list.quads[1].center[0], 2.0);
    }

    #[test]
    fn merges_consecutive_same_style_and_entity_only() {
        let mut q = Quads2D::default();
        q.push(Entity::DANGLING, style(1, 10, 2), [unit_quad(1.0)]);
        q.push(Entity::DANGLING, style(1, 10, 2), [unit_quad(2.0)]);
        q.push(Entity::DANGLING, style(1, 10, 3), [unit_quad(3.0)]);
        q.push(Entity::DANGLING, style(1, 10, 2), [unit_quad(4.0)]);
        let list = q.finish();
        assert_eq!(list.batches.len(), 3);
        assert_eq!(list.batches[0].range, 0..2);
        assert_eq!(list.batches[1].range, 2..3);
        assert_eq!(list.batches[2].range, 3..4);
    }

    #[test]
    fn stable_sort_by_layer_rank_entity() {
        // More than 20 batches so merge sort runs multiple passes.
        let mut list = QuadList::default();
        for i in 0..32u32 {
            let layer = if i % 4 == 0 {
                2
            } else if i % 4 == 1 {
                -1
            } else {
                0
            };
            let rank = if i % 3 == 0 { 20 } else { 10 };
            let entity = i % 5;
            let tex = 100 + i;
            list.quads.push(unit_quad(i as f32));
            list.batches.push(QuadBatch { style: style(layer, rank, tex), entity, range: i..i + 1 });
        }
        // Check stability explicitly: identical (layer, rank, entity) with distinct textures stay in push order.
        for (offset, tex) in [900u32, 901, 902].into_iter().enumerate() {
            let idx = 32 + offset as u32;
            list.quads.push(unit_quad(100.0 + offset as f32));
            list.batches.push(QuadBatch { style: style(0, 10, tex), entity: 7, range: idx..idx + 1 });
        }
        let mut scratch = Vec::new();
        let mut ref_sorted = list.batches.clone();
        ref_sorted.sort_by_key(batch_key);
        stable_sort_batches(&mut list.batches, &mut scratch);
        assert_eq!(list.batches, ref_sorted);
        let tied: Vec<u32> = list.batches.iter().filter(|b| b.entity == 7).map(|b| b.style.texture.id).collect();
        assert_eq!(tied, vec![900, 901, 902]);
    }

    #[test]
    fn enforces_max_quads_per_frame_cap() {
        let mut q = Quads2D::default();
        q.push(Entity::DANGLING, style(0, 10, 1), (0..MAX_QUADS_PER_FRAME + 25).map(|i| unit_quad(i as f32)));
        assert_eq!(q.len(), MAX_QUADS_PER_FRAME);
        assert!(q.warned_cap);
        q.push(Entity::DANGLING, style(1, 10, 1), [unit_quad(0.0)]);
        assert_eq!(q.len(), MAX_QUADS_PER_FRAME);
        let list = q.finish();
        assert_eq!(list.batches.len(), 1);
        assert_eq!(list.batches[0].range, 0..MAX_QUADS_PER_FRAME as u32);
    }

    #[test]
    fn recycle_reuses_allocation_unless_held_elsewhere() {
        let mut q = Quads2D::default();
        q.push(Entity::DANGLING, style(0, 10, 1), [unit_quad(1.0)]);
        let first = q.finish();
        let first_ptr = Arc::as_ptr(&first);
        let mut other = Arc::new(QuadList::default());
        let other_ptr = Arc::as_ptr(&other);
        // When exclusively owned, `other` becomes `q.current`.
        q.recycle(other);
        q.push(Entity::DANGLING, style(0, 10, 1), [unit_quad(2.0)]);
        let second = q.finish();
        assert_eq!(Arc::as_ptr(&second), other_ptr);
        assert_eq!(second.quads.len(), 1);
        assert_eq!(second.quads[0].center[0], 2.0);
        // When held elsewhere, a new allocation is created instead of mutating the shared one.
        other = Arc::clone(&first);
        q.recycle(first);
        q.push(Entity::DANGLING, style(0, 10, 1), [unit_quad(3.0)]);
        let third = q.finish();
        assert_ne!(Arc::as_ptr(&third), first_ptr);
        assert_eq!(other.quads[0].center[0], 1.0);
        assert_eq!(third.quads[0].center[0], 3.0);
    }
}

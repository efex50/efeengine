//! Layer merging shared by the wgpu and SDL 2D renderers, the [`SpriteLayerHook`] trait for
//! custom draws between layers, and the [`quads_extract`] system.
//!
//! Draw order ascends by layer (`i32`). Inside a single layer:
//! 1. sprites (and 9-slices) by entity id,
//! 2. [`QuadBatch`]es by `(rank, entity)`,
//! 3. [`SpriteLayerHook`] draws for that layer.
//!
//! Adjacent sprite layers with no quads or hook draws between them remain in one
//! [`LayerStep::Sprites`] range so batching stays unchanged.

use std::ops::Range;
use std::sync::Arc;

use super::Gpu;
use super::draw2d_wgpu::GpuTextures;
use super::frame::{Frame2D, RenderFrame, SpriteInstance};
use super::quads::{QuadBatch, Quads2D};
use crate::engine::schedule::Ctx;

/// One contiguous step produced by [`layer_steps`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayerStep {
    /// Index range into `sprites`.
    Sprites(Range<usize>),
    /// Index range into `batches`.
    Quads(Range<usize>),
    /// Call [`SpriteLayerHook::draw`] for this layer.
    Hook(i32),
}

/// Merge layer-sorted sprites, quad batches and distinct ascending hook layers into `out`.
///
/// `sprites` must be sorted by `layer`, `batches` by `style.layer`, and `hook_layers` in
/// ascending order. Sprites are split only at a layer where quads or a hook draw. `out` is
/// cleared and reused so steady frames do not allocate.
pub fn layer_steps(sprites: &[SpriteInstance], batches: &[QuadBatch], hook_layers: &[i32], out: &mut Vec<LayerStep>) {
    out.clear();
    let (mut si, mut bi, mut hi) = (0usize, 0usize, 0usize);
    let mut sprite_run: Option<Range<usize>> = None;

    loop {
        let sl = sprites.get(si).map(|s| s.layer);
        let bl = batches.get(bi).map(|b| b.style.layer);
        let hl = hook_layers.get(hi).copied();
        let Some(layer) = [sl, bl, hl].into_iter().flatten().min() else { break };

        let s_start = si;
        while sprites.get(si).is_some_and(|s| s.layer == layer) {
            si += 1;
        }
        if si > s_start {
            match &mut sprite_run {
                Some(r) => r.end = si,
                None => sprite_run = Some(s_start..si),
            }
        }

        let b_start = bi;
        while batches.get(bi).is_some_and(|b| b.style.layer == layer) {
            bi += 1;
        }
        let has_quads = bi > b_start;
        let has_hook = hook_layers.get(hi).is_some_and(|&l| l == layer);
        if has_hook {
            while hook_layers.get(hi).is_some_and(|&l| l == layer) {
                hi += 1;
            }
        }

        if has_quads || has_hook {
            if let Some(r) = sprite_run.take() {
                out.push(LayerStep::Sprites(r));
            }
            if has_quads {
                out.push(LayerStep::Quads(b_start..bi));
            }
            if has_hook {
                out.push(LayerStep::Hook(layer));
            }
        }
    }

    if let Some(r) = sprite_run.take() {
        out.push(LayerStep::Sprites(r));
    }
}

/// Draws custom content between sprite layers, inside [`SpriteRenderer`](super::SpriteRenderer)'s
/// render pass.
pub trait SpriteLayerHook {
    /// Called before the render pass on every [`SpriteRenderer::render_with`](super::SpriteRenderer::render_with)
    /// call (even when `frame.camera` is `None`). Upload GPU data and push the distinct layers to
    /// draw in, ascending, into `layers`.
    fn prepare(&mut self, gpu: &Gpu, frame: &Frame2D, textures: &GpuTextures, layers: &mut Vec<i32>);

    /// Record draws for `layer` into the active render pass (called only when `frame.camera` is
    /// `Some`). The renderer re-binds its own pipeline, bind groups, vertex buffer, scissor rect
    /// and viewport afterwards.
    fn draw(&mut self, layer: i32, pass: &mut wgpu::RenderPass<'_>, textures: &GpuTextures);
}

/// Finalise [`Quads2D`] for the frame at `Stage::RenderExtract` (`order::LATE`).
///
/// Always replaces [`Frame2D::quads`] on the main window and on every secondary window with the
/// shared `Arc`, and recycles the previous frame's allocation when nothing else still holds it.
pub fn quads_extract(cx: &mut Ctx<'_>) {
    let Some(next) = cx.resources.get_mut::<Quads2D>().map(Quads2D::finish) else {
        return;
    };
    let old = cx.resources.get_mut::<RenderFrame>().map(|frame| {
        let old = std::mem::replace(&mut frame.d2.quads, Arc::clone(&next));
        for w in &mut frame.windows {
            w.d2.quads = Arc::clone(&next);
        }
        old
    });
    drop(next);
    if let (Some(old), Some(quads)) = (old, cx.resources.get_mut::<Quads2D>()) {
        quads.recycle(old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::components::TextureHandle;
    use crate::engine::render::draw2d::Blend;
    use crate::engine::render::quads::QuadStyle;
    use hecs::Entity;

    fn sprite(layer: i32) -> SpriteInstance {
        SpriteInstance {
            entity: Entity::DANGLING,
            world: [[0.0; 4]; 4],
            size: [1.0, 1.0],
            uv_min: [0.0, 0.0],
            uv_max: [1.0, 1.0],
            color: [1.0; 4],
            texture: TextureHandle::NONE,
            layer,
            flip: 0,
        }
    }

    fn batch(layer: i32, rank: u8, entity: u32) -> QuadBatch {
        QuadBatch { style: QuadStyle { layer, rank, texture: TextureHandle::NONE, blend: Blend::Alpha, filter: None }, entity, range: 0..1 }
    }

    #[test]
    fn empty_produces_no_steps() {
        let mut out = vec![LayerStep::Hook(0)];
        layer_steps(&[], &[], &[], &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn sprites_only_stay_in_one_step() {
        let sprites = [sprite(-5), sprite(0), sprite(0), sprite(10)];
        let mut out = Vec::new();
        layer_steps(&sprites, &[], &[], &mut out);
        assert_eq!(out, vec![LayerStep::Sprites(0..4)]);
    }

    #[test]
    fn only_quads_groups_by_layer() {
        let batches = [batch(0, 10, 1), batch(0, 20, 2), batch(3, 10, 3)];
        let mut out = Vec::new();
        layer_steps(&[], &batches, &[], &mut out);
        assert_eq!(out, vec![LayerStep::Quads(0..2), LayerStep::Quads(2..3)]);
    }

    #[test]
    fn same_layer_orders_sprites_quads_hook() {
        let sprites = [sprite(0), sprite(1), sprite(1), sprite(2)];
        let batches = [batch(1, 10, 1), batch(1, 20, 2)];
        let hooks = [1];
        let mut out = Vec::new();
        layer_steps(&sprites, &batches, &hooks, &mut out);
        assert_eq!(out, vec![LayerStep::Sprites(0..3), LayerStep::Quads(0..2), LayerStep::Hook(1), LayerStep::Sprites(3..4),]);
    }

    #[test]
    fn hook_layers_without_sprites_or_quads() {
        let mut out = Vec::new();
        layer_steps(&[], &[], &[-1, 0, 5, 5], &mut out);
        assert_eq!(out, vec![LayerStep::Hook(-1), LayerStep::Hook(0), LayerStep::Hook(5)]);
    }

    #[test]
    fn extreme_layers_i32_min_and_max() {
        let sprites = [sprite(i32::MIN), sprite(0), sprite(i32::MAX)];
        let batches = [batch(i32::MIN, 10, 1), batch(i32::MAX, 10, 2)];
        let hooks = [i32::MIN, i32::MAX];
        let mut out = Vec::new();
        layer_steps(&sprites, &batches, &hooks, &mut out);
        assert_eq!(
            out,
            vec![
                LayerStep::Sprites(0..1),
                LayerStep::Quads(0..1),
                LayerStep::Hook(i32::MIN),
                LayerStep::Sprites(1..3),
                LayerStep::Quads(1..2),
                LayerStep::Hook(i32::MAX),
            ]
        );
    }

    #[test]
    fn hook_between_sprite_layers_splits_only_there() {
        let sprites = [sprite(0), sprite(1), sprite(3), sprite(4)];
        let hooks = [2];
        let mut out = Vec::new();
        layer_steps(&sprites, &[], &hooks, &mut out);
        assert_eq!(out, vec![LayerStep::Sprites(0..2), LayerStep::Hook(2), LayerStep::Sprites(2..4)]);
    }
}

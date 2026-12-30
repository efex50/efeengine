//! Shared pass descriptors, slice lookup helpers, and render-pass attachment builders used by
//! `gpu/passes.rs` and `gpu/mod.rs`.

use efeengine_core::render::{Gpu, Target};
use efeengine_core::wgpu;

#[cfg(feature = "sky")]
use super::sky::SkyDraw;
#[cfg(feature = "shadows")]
use crate::contract::PreparedShadow;
use crate::contract::{Batch, PipelineKey, PreparedDecalDraw, PreparedParticleDraw, TransparentDraw, ViewmodelDepth};
#[cfg(feature = "shader-registry")]
use crate::shader::ShaderId;

#[cfg(feature = "shader-registry")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BoundGroup2 {
    None,
    ReceiveEnv,
    Custom(ShaderId),
}

pub(super) struct ReadyBatch<'b> {
    pub(super) index: u32,
    pub(super) key: PipelineKey,
    pub(super) batch: &'b Batch,
    #[cfg(feature = "shader-registry")]
    pub(super) custom: Option<ShaderId>,
}

#[cfg(feature = "pbr")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ViewmodelReceive {
    None,
    Same,
    #[cfg(feature = "shadows")]
    NoShadow,
}

#[cfg(not(feature = "pbr"))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ViewmodelReceive {
    None,
}

pub(super) struct TransparentPass<'a, 'b> {
    pub(super) color_format: wgpu::TextureFormat,
    pub(super) surfaces: &'a [ReadyBatch<'b>],
    pub(super) particle_draws: &'a [PreparedParticleDraw],
    pub(super) order: &'a [TransparentDraw],
}

pub(super) struct FramePasses<'a, 'b> {
    pub(super) clear_color: [f32; 4],
    pub(super) scene_color_format: wgpu::TextureFormat,
    #[cfg(feature = "shadows")]
    pub(super) shadow: Option<&'a PreparedShadow>,
    #[cfg(feature = "shadows")]
    pub(super) casters: &'a [ReadyBatch<'b>],
    pub(super) surfaces: &'a [ReadyBatch<'b>],
    pub(super) transparent_surfaces: &'a [ReadyBatch<'b>],
    pub(super) particle_draws: &'a [PreparedParticleDraw],
    pub(super) transparent_order: &'a [TransparentDraw],
    pub(super) decal_draws: &'a [PreparedDecalDraw],
    pub(super) line_vertices: u32,
    pub(super) lines_on_top: bool,
    pub(super) vm_surfaces: &'a [ReadyBatch<'b>],
    pub(super) vm_transparent_surfaces: &'a [ReadyBatch<'b>],
    pub(super) vm_particle_draws: &'a [PreparedParticleDraw],
    pub(super) vm_transparent_order: &'a [TransparentDraw],
    pub(super) vm_color_format: wgpu::TextureFormat,
    pub(super) vm_use_own_uniform: bool,
    #[cfg(feature = "pbr")]
    pub(super) vm_receive_mode: ViewmodelReceive,
    pub(super) vm_apply_post_effects: bool,
    pub(super) vm_depth: ViewmodelDepth,
    #[cfg(feature = "sky")]
    pub(super) sky: Option<SkyDraw>,
    #[cfg(feature = "shader-registry")]
    pub(super) use_post: bool,
    #[cfg(feature = "shader-registry")]
    pub(super) ready_effects: &'a [usize],
}

pub(super) fn clamped_max_depth(max_depth: f32) -> f32 {
    if max_depth.is_finite() { max_depth.clamp(1e-4, 1.0) } else { 1.0 }
}

/// Slice `ready` to batches whose original index lies in `[first, first + count)`.
#[cfg(feature = "shadows")]
pub(super) fn slice_ready<'a, 'b>(ready: &'a [ReadyBatch<'b>], (first, count): (u32, u32)) -> &'a [ReadyBatch<'b>] {
    if count == 0 {
        return &[];
    }
    let end = first.saturating_add(count);
    let lo = ready.partition_point(|r| r.index < first);
    let hi = ready.partition_point(|r| r.index < end);
    &ready[lo..hi]
}

pub(super) fn find_ready<'a, 'b>(ready: &'a [ReadyBatch<'b>], index: u32) -> Option<&'a ReadyBatch<'b>> {
    let at = ready.partition_point(|r| r.index < index);
    ready.get(at).filter(|r| r.index == index)
}

/// Cleared to the far plane.
pub(super) fn depth_attachment(view: &wgpu::TextureView, store: wgpu::StoreOp) -> wgpu::RenderPassDepthStencilAttachment<'_> {
    wgpu::RenderPassDepthStencilAttachment {
        view,
        depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store }),
        stencil_ops: None,
    }
}

pub(super) fn color_attachment<'a>(target: &Target<'a>, clear_color: [f32; 4]) -> wgpu::RenderPassColorAttachment<'a> {
    wgpu::RenderPassColorAttachment {
        view: target.view,
        resolve_target: None,
        depth_slice: None,
        ops: wgpu::Operations { load: target.load_op(clear_color), store: wgpu::StoreOp::Store },
    }
}

pub(super) fn load_color_attachment<'a>(target: &Target<'a>) -> wgpu::RenderPassColorAttachment<'a> {
    load_color_attachment_view(target.view)
}

pub(super) fn load_color_attachment_view(view: &wgpu::TextureView) -> wgpu::RenderPassColorAttachment<'_> {
    wgpu::RenderPassColorAttachment {
        view,
        resolve_target: None,
        depth_slice: None,
        ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
    }
}

/// Initialise the target when there is nothing to draw.
pub(super) fn clear(gpu: &Gpu<'_>, target: &Target<'_>, clear_color: [f32; 4]) {
    let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("render3d clear") });
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("render3d clear"),
        color_attachments: &[Some(color_attachment(target, clear_color))],
        ..Default::default()
    });
    gpu.queue.submit([encoder.finish()]);
}

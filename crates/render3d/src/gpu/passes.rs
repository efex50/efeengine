//! Render pass recording for one window: directional cascade shadow pass, point-light shadow
//! atlas pass, main forward + sky pass, and optional post-processing passes.

use efeengine_core::render::{Gpu, Target};
use efeengine_core::wgpu;

use super::State;
#[cfg(feature = "shader-registry")]
use super::post::{DepthSlot, SCENE_COLOR_FORMAT, clear_color_attachment, run_effect_pass};
#[cfg(feature = "sky")]
use super::sky::SkyDraw;
#[cfg(feature = "skinning")]
use crate::contract::VertexKind;
use crate::contract::{AlphaMode, Batch, InstanceGpu, PassKind, PipelineKey, Render3DStats, Scene3DFrame};
#[cfg(feature = "shadows")]
use crate::contract::{MAX_CASCADES, PreparedShadow};
#[cfg(feature = "shader-registry")]
use crate::shader::ShaderId;

#[cfg(feature = "shader-registry")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum BoundGroup2 {
    None,
    ReceiveEnv,
    Custom(ShaderId),
}

pub(super) struct ReadyBatch<'b> {
    #[cfg(feature = "shadows")]
    pub(super) index: u32,
    pub(super) key: PipelineKey,
    pub(super) batch: &'b Batch,
    #[cfg(feature = "shader-registry")]
    pub(super) custom: Option<ShaderId>,
}

pub(super) struct FramePasses<'a, 'b> {
    pub(super) clear_color: [f32; 4],
    #[cfg(feature = "shadows")]
    pub(super) shadow: Option<&'a PreparedShadow>,
    #[cfg(feature = "shadows")]
    pub(super) casters: &'a [ReadyBatch<'b>],
    pub(super) surfaces: &'a [ReadyBatch<'b>],
    #[cfg(feature = "sky")]
    pub(super) sky: Option<SkyDraw>,
    #[cfg(feature = "shader-registry")]
    pub(super) use_post: bool,
    #[cfg(feature = "shader-registry")]
    pub(super) ready_effects: &'a [usize],
}

/// Slice `ready` to batches whose original index lies in `[first, first + count)`.
#[cfg(feature = "shadows")]
fn slice_ready<'a, 'b>(ready: &'a [ReadyBatch<'b>], (first, count): (u32, u32)) -> &'a [ReadyBatch<'b>] {
    if count == 0 {
        return &[];
    }
    let end = first.saturating_add(count);
    let lo = ready.partition_point(|r| r.index < first);
    let hi = ready.partition_point(|r| r.index < end);
    &ready[lo..hi]
}

impl State {
    /// Record the draws of `ready`; returns `(draw_calls, instances)`.
    pub(super) fn draw_batches(
        &mut self,
        gpu: &Gpu<'_>,
        pass: &mut wgpu::RenderPass<'_>,
        ready: &[ReadyBatch<'_>],
        #[cfg(feature = "shader-registry")] scene: &Scene3DFrame,
        #[cfg(feature = "shader-registry")] shadow_receive: Option<&wgpu::BindGroup>,
    ) -> (u32, u32) {
        let (mut draws, mut instances) = (0, 0);
        #[cfg(feature = "shader-registry")]
        let mut bound_group2 = if shadow_receive.is_some() { BoundGroup2::ReceiveEnv } else { BoundGroup2::None };
        for item in ready {
            let (key, batch) = (item.key, item.batch);
            let bare = key.pass == PassKind::Shadow && key.alpha == AlphaMode::Opaque;
            let (Some(geometry), Some(buffer)) = (self.cache.get_geometry(batch.geometry), self.instances.as_ref()) else { continue };
            if !bare {
                let Some(material) = self.cache.get_material(batch.material) else { continue };
                pass.set_bind_group(1, material, &[]);
            }
            let stride = size_of::<InstanceGpu>() as u64;
            let start = u64::from(batch.first_instance) * stride;
            let end = start + u64::from(batch.instance_count) * stride;
            #[cfg(feature = "skinning")]
            if key.vertex == VertexKind::Skinned {
                let Some(skin) = &geometry.skin else { continue };
                if !self.joints.bind(pass, batch.joints) {
                    continue;
                }
                pass.set_vertex_buffer(2, skin.slice(..));
            }
            #[cfg(feature = "shader-registry")]
            if let Some(id) = item.custom
                && let Some(draw) = scene.shaders.materials.get(&batch.material.owner)
                && let Some(pipeline) = self.custom.material_pipeline(draw, key)
                && let Some(group) = self.custom.material_group(id)
            {
                if bound_group2 != BoundGroup2::Custom(id) {
                    pass.set_bind_group(2, group, &[]);
                    bound_group2 = BoundGroup2::Custom(id);
                }
                pass.set_pipeline(pipeline);
            } else {
                if key.shadows
                    && let Some(receive) = shadow_receive
                    && bound_group2 != BoundGroup2::ReceiveEnv
                {
                    pass.set_bind_group(2, receive, &[]);
                    bound_group2 = BoundGroup2::ReceiveEnv;
                }
                pass.set_pipeline(self.pipelines.get(gpu.device, key));
            }
            #[cfg(not(feature = "shader-registry"))]
            pass.set_pipeline(self.pipelines.get(gpu.device, key));
            pass.set_vertex_buffer(0, geometry.vertices.slice(..));
            pass.set_vertex_buffer(1, buffer.slice(start..end));
            pass.set_index_buffer(geometry.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..batch.index_count.min(geometry.index_count), 0, 0..batch.instance_count);
            draws += 1;
            instances += batch.instance_count;
        }
        (draws, instances)
    }

    /// Record all GPU render passes for one window and submit the command buffer.
    pub(super) fn record_and_submit(
        &mut self,
        gpu: &Gpu<'_>,
        target: &Target<'_>,
        #[cfg(feature = "shader-registry")] scene: &Scene3DFrame,
        #[cfg(not(feature = "shader-registry"))] _scene: &Scene3DFrame,
        frame: FramePasses<'_, '_>,
        stats: &mut Render3DStats,
    ) {
        let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("render3d") });
        (stats.shadow_draw_calls, stats.shadow_instances) = (0, 0);
        // Taken out while the passes borrow `self` mutably.
        #[cfg(feature = "shadows")]
        let (dir_map, point_map) = (self.shadows.dir_map.take(), self.shadows.point_map.take());
        #[cfg(feature = "pbr")]
        let receive = self.receive.take();
        #[cfg(feature = "shadows")]
        if let Some(ps) = frame.shadow {
            if let Some(dir) = &dir_map {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("render3d shadow"),
                    color_attachments: &[],
                    depth_stencil_attachment: Some(depth_attachment(&dir.view, wgpu::StoreOp::Store)),
                    ..Default::default()
                });
                let tiles = ps.cascade_count.min(dir.cols * dir.rows);
                for c in 0..tiles {
                    let slice = slice_ready(frame.casters, ps.cascade_ranges[c as usize]);
                    if slice.is_empty() {
                        continue;
                    }
                    let x = (c % dir.cols) * dir.tile_size;
                    let y = (c / dir.cols) * dir.tile_size;
                    pass.set_viewport(x as f32, y as f32, dir.tile_size as f32, dir.tile_size as f32, 0.0, 1.0);
                    pass.set_scissor_rect(x, y, dir.tile_size, dir.tile_size);
                    pass.set_bind_group(0, &self.shadows.caster, &[self.shadows.caster_offset(c as usize)]);
                    let (draws, insts) = self.draw_batches(
                        gpu,
                        &mut pass,
                        slice,
                        #[cfg(feature = "shader-registry")]
                        scene,
                        #[cfg(feature = "shader-registry")]
                        None,
                    );
                    stats.shadow_draw_calls += draws;
                    stats.shadow_instances += insts;
                }
            }
            if let Some(pt) = &point_map {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("render3d point shadow"),
                    color_attachments: &[],
                    depth_stencil_attachment: Some(depth_attachment(&pt.view, wgpu::StoreOp::Store)),
                    ..Default::default()
                });
                let rows = ps.point_count.min(pt.rows);
                for p in 0..rows {
                    for f in 0..6u32 {
                        let pf = (p * 6 + f) as usize;
                        let slice = slice_ready(frame.casters, ps.point_ranges[pf]);
                        if slice.is_empty() {
                            continue;
                        }
                        let x = f * pt.tile_size;
                        let y = p * pt.tile_size;
                        pass.set_viewport(x as f32, y as f32, pt.tile_size as f32, pt.tile_size as f32, 0.0, 1.0);
                        pass.set_scissor_rect(x, y, pt.tile_size, pt.tile_size);
                        pass.set_bind_group(0, &self.shadows.caster, &[self.shadows.caster_offset(MAX_CASCADES + pf)]);
                        let (draws, insts) = self.draw_batches(
                            gpu,
                            &mut pass,
                            slice,
                            #[cfg(feature = "shader-registry")]
                            scene,
                            #[cfg(feature = "shader-registry")]
                            None,
                        );
                        stats.shadow_draw_calls += draws;
                        stats.shadow_instances += insts;
                    }
                }
            }
        }
        #[cfg(feature = "shader-registry")]
        let post_views = if frame.use_post { self.post.views(gpu.window) } else { None };
        #[cfg(feature = "shader-registry")]
        let forward_to_post = post_views.is_some();
        #[cfg(not(feature = "shader-registry"))]
        let forward_to_post = false;
        {
            #[cfg(feature = "shader-registry")]
            let (color_att, depth_att) = match post_views {
                Some((color_a, depth, _)) => {
                    (clear_color_attachment(color_a, frame.clear_color), DepthSlot::Borrowed(depth, wgpu::StoreOp::Store))
                }
                None => {
                    let depth = self.targets.depth(gpu.device, gpu.window, gpu.size).clone();
                    (color_attachment(target, frame.clear_color), DepthSlot::Owned(depth))
                }
            };
            #[cfg(not(feature = "shader-registry"))]
            let depth = self.targets.depth(gpu.device, gpu.window, gpu.size).clone();
            #[cfg(feature = "shader-registry")]
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("render3d forward"),
                color_attachments: &[Some(color_att)],
                depth_stencil_attachment: Some(depth_att.as_attachment()),
                ..Default::default()
            });
            #[cfg(not(feature = "shader-registry"))]
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("render3d forward"),
                color_attachments: &[Some(color_attachment(target, frame.clear_color))],
                depth_stencil_attachment: Some(depth_attachment(&depth, wgpu::StoreOp::Discard)),
                ..Default::default()
            });
            pass.set_bind_group(0, &self.view_group, &[]);
            #[cfg(feature = "pbr")]
            let shadow_receive = match &receive {
                Some(group) => {
                    pass.set_bind_group(2, group, &[]);
                    Some(group)
                }
                None => None,
            };
            #[cfg(not(feature = "pbr"))]
            let shadow_receive: Option<&wgpu::BindGroup> = None;
            #[cfg(not(feature = "shader-registry"))]
            let _ = shadow_receive;
            (stats.draw_calls, stats.instances) = self.draw_batches(
                gpu,
                &mut pass,
                frame.surfaces,
                #[cfg(feature = "shader-registry")]
                scene,
                #[cfg(feature = "shader-registry")]
                shadow_receive,
            );
            #[cfg(feature = "sky")]
            if let Some(sky) = frame.sky {
                self.sky.draw(&mut pass, &self.cache, sky);
            }
        }
        #[cfg(feature = "shader-registry")]
        if forward_to_post && let Some((color_a, _, color_b)) = self.post.views(gpu.window) {
            self.post.copy_depth(&mut encoder, gpu.window);
            for (pos, &eff_idx) in frame.ready_effects.iter().enumerate() {
                let draw = &scene.shaders.effects[eff_idx];
                let is_final = pos + 1 == frame.ready_effects.len();
                let src_is_b = pos % 2 == 1;
                let dst_format = if is_final { gpu.surface_format } else { SCENE_COLOR_FORMAT };
                let Some(pipeline) = self.custom.effect_pipeline(draw, dst_format) else { continue };
                let Some(group) = self.post.effect_group(gpu.window, draw.id, src_is_b) else { continue };
                let dst_attachment = if is_final {
                    color_attachment(target, frame.clear_color)
                } else {
                    clear_color_attachment(if src_is_b { color_a } else { color_b.unwrap_or(color_a) }, [0.0, 0.0, 0.0, 1.0])
                };
                run_effect_pass(&mut encoder, dst_attachment, pipeline, &self.view_group, group);
            }
        }
        #[cfg(not(feature = "shader-registry"))]
        let _ = forward_to_post;
        #[cfg(feature = "shadows")]
        {
            self.shadows.dir_map = dir_map;
            self.shadows.point_map = point_map;
        }
        #[cfg(feature = "pbr")]
        {
            self.receive = receive;
        }
        // Submitted per window, so the next one may overwrite the shared buffers.
        gpu.queue.submit([encoder.finish()]);
    }
}

/// Cleared to the far plane.
#[cfg(any(feature = "shadows", not(feature = "shader-registry")))]
fn depth_attachment(view: &wgpu::TextureView, store: wgpu::StoreOp) -> wgpu::RenderPassDepthStencilAttachment<'_> {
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

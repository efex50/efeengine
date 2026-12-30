//! Render pass recording for one window: directional cascade shadow pass, point-light shadow
//! atlas pass, main forward + sky pass, optional decal pass (unbound depth so `Depth32Float` can
//! be sampled safely on WebGL2), transparent + particle pass (inline when no decals run),
//! optional viewmodel pass (before or after post-processing), and optional post-processing passes.

use efeengine_core::render::{Gpu, Target};
use efeengine_core::wgpu;

use super::State;
#[cfg(feature = "shader-registry")]
use super::post::{DepthSlot, SCENE_COLOR_FORMAT, clear_color_attachment, run_effect_pass};
#[cfg(feature = "sky")]
use super::sky::SkyDraw;
#[cfg(feature = "skinning")]
use crate::contract::VertexKind;
use crate::contract::{
    AlphaMode, Batch, BlendMode, InstanceGpu, PassKind, PipelineKey, PreparedDecalDraw, PreparedParticleDraw, Render3DStats, Scene3DFrame,
    TransparentDraw, ViewmodelDepth,
};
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

struct TransparentPass<'a, 'b> {
    color_format: wgpu::TextureFormat,
    surfaces: &'a [ReadyBatch<'b>],
    particle_draws: &'a [PreparedParticleDraw],
    order: &'a [TransparentDraw],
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

fn clamped_max_depth(max_depth: f32) -> f32 {
    if max_depth.is_finite() { max_depth.clamp(1e-4, 1.0) } else { 1.0 }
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

fn find_ready<'a, 'b>(ready: &'a [ReadyBatch<'b>], index: u32) -> Option<&'a ReadyBatch<'b>> {
    let at = ready.partition_point(|r| r.index < index);
    ready.get(at).filter(|r| r.index == index)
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
            let (d, i) = self.draw_single_batch(
                gpu,
                pass,
                item,
                #[cfg(feature = "shader-registry")]
                scene,
                #[cfg(feature = "shader-registry")]
                shadow_receive,
                #[cfg(feature = "shader-registry")]
                &mut bound_group2,
            );
            draws += d;
            instances += i;
        }
        (draws, instances)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_single_batch(
        &mut self,
        gpu: &Gpu<'_>,
        pass: &mut wgpu::RenderPass<'_>,
        item: &ReadyBatch<'_>,
        #[cfg(feature = "shader-registry")] scene: &Scene3DFrame,
        #[cfg(feature = "shader-registry")] shadow_receive: Option<&wgpu::BindGroup>,
        #[cfg(feature = "shader-registry")] bound_group2: &mut BoundGroup2,
    ) -> (u32, u32) {
        let (key, batch) = (item.key, item.batch);
        let bare = key.pass == PassKind::Shadow && key.alpha == AlphaMode::Opaque;
        let (Some(geometry), Some(buffer)) = (self.cache.get_geometry(batch.geometry), self.instances.as_ref()) else {
            return (0, 0);
        };
        if !bare {
            let Some(material) = self.cache.get_material(batch.material) else { return (0, 0) };
            pass.set_bind_group(1, material, &[]);
        }
        let stride = size_of::<InstanceGpu>() as u64;
        let start = u64::from(batch.first_instance) * stride;
        let end = start + u64::from(batch.instance_count) * stride;
        #[cfg(feature = "skinning")]
        if key.vertex == VertexKind::Skinned {
            let Some(skin) = &geometry.skin else { return (0, 0) };
            if !self.joints.bind(pass, batch.joints) {
                return (0, 0);
            }
            pass.set_vertex_buffer(2, skin.slice(..));
        }
        #[cfg(feature = "shader-registry")]
        if let Some(id) = item.custom
            && let Some(draw) = scene.shaders.materials.get(&batch.material.owner)
            && let Some(pipeline) = self.custom.material_pipeline(draw, key)
            && let Some(group) = self.custom.material_group(id)
        {
            if *bound_group2 != BoundGroup2::Custom(id) {
                pass.set_bind_group(2, group, &[]);
                *bound_group2 = BoundGroup2::Custom(id);
            }
            pass.set_pipeline(pipeline);
        } else {
            if key.shadows
                && let Some(receive) = shadow_receive
                && *bound_group2 != BoundGroup2::ReceiveEnv
            {
                pass.set_bind_group(2, receive, &[]);
                *bound_group2 = BoundGroup2::ReceiveEnv;
            }
            pass.set_pipeline(self.pipelines.get(gpu.device, key));
        }
        #[cfg(not(feature = "shader-registry"))]
        pass.set_pipeline(self.pipelines.get(gpu.device, key));
        pass.set_vertex_buffer(0, geometry.vertices.slice(..));
        pass.set_vertex_buffer(1, buffer.slice(start..end));
        pass.set_index_buffer(geometry.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..batch.index_count.min(geometry.index_count), 0, 0..batch.instance_count);
        (1, batch.instance_count)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_transparents(
        &mut self,
        gpu: &Gpu<'_>,
        pass: &mut wgpu::RenderPass<'_>,
        layer: TransparentPass<'_, '_>,
        #[cfg(feature = "shader-registry")] scene: &Scene3DFrame,
        #[cfg(feature = "shader-registry")] shadow_receive: Option<&wgpu::BindGroup>,
    ) -> (u32, u32) {
        let (mut draws, mut instances) = (0, 0);
        #[cfg(feature = "shader-registry")]
        let mut bound_group2 = BoundGroup2::None;
        for &item in layer.order {
            match item {
                TransparentDraw::Mesh(idx) => {
                    if let Some(ready) = find_ready(layer.surfaces, idx) {
                        let (d, i) = self.draw_single_batch(
                            gpu,
                            pass,
                            ready,
                            #[cfg(feature = "shader-registry")]
                            scene,
                            #[cfg(feature = "shader-registry")]
                            shadow_receive,
                            #[cfg(feature = "shader-registry")]
                            &mut bound_group2,
                        );
                        draws += d;
                        instances += i;
                    }
                }
                TransparentDraw::Particle(idx) => {
                    if let (Some(particles), Some(draw)) = (self.particles.as_ref(), layer.particle_draws.get(idx as usize))
                        && let Some(count) = particles.draw_one(pass, &self.cache, layer.color_format, crate::contract::DEPTH_FORMAT, draw)
                    {
                        draws += 1;
                        instances += count;
                        #[cfg(feature = "shader-registry")]
                        {
                            bound_group2 = BoundGroup2::None;
                        }
                    }
                }
            }
        }
        (draws, instances)
    }

    fn draw_opaque_particles(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        color_format: wgpu::TextureFormat,
        draws: &[PreparedParticleDraw],
    ) -> (u32, u32) {
        let (mut count, mut instances) = (0, 0);
        if let Some(particles) = self.particles.as_ref() {
            for draw in draws {
                if draw.blend == BlendMode::Opaque
                    && let Some(n) = particles.draw_one(pass, &self.cache, color_format, crate::contract::DEPTH_FORMAT, draw)
                {
                    count += 1;
                    instances += n;
                }
            }
        }
        (count, instances)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_viewmodel_pass(
        &mut self,
        gpu: &Gpu<'_>,
        encoder: &mut wgpu::CommandEncoder,
        color_att: wgpu::RenderPassColorAttachment<'_>,
        depth_att: wgpu::RenderPassDepthStencilAttachment<'_>,
        viewport_max_depth: Option<f32>,
        frame: &FramePasses<'_, '_>,
        viewmodel_view: Option<&(wgpu::Buffer, wgpu::BindGroup)>,
        vm_shadow_receive: Option<&wgpu::BindGroup>,
        #[cfg(feature = "shader-registry")] scene: &Scene3DFrame,
    ) -> (u32, u32) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("render3d viewmodel"),
            color_attachments: &[Some(color_att)],
            depth_stencil_attachment: Some(depth_att),
            ..Default::default()
        });
        if let Some(max_depth) = viewport_max_depth {
            pass.set_viewport(0.0, 0.0, gpu.size.0 as f32, gpu.size.1 as f32, 0.0, max_depth);
        }
        let view_group = if frame.vm_use_own_uniform { viewmodel_view.map_or(&self.view_group, |(_, g)| g) } else { &self.view_group };
        pass.set_bind_group(0, view_group, &[]);
        if let Some(group) = vm_shadow_receive {
            pass.set_bind_group(2, group, &[]);
        }
        let (mut draws, mut instances) = self.draw_batches(
            gpu,
            &mut pass,
            frame.vm_surfaces,
            #[cfg(feature = "shader-registry")]
            scene,
            #[cfg(feature = "shader-registry")]
            vm_shadow_receive,
        );
        let (od, oi) = self.draw_opaque_particles(&mut pass, frame.vm_color_format, frame.vm_particle_draws);
        draws += od;
        instances += oi;
        if !frame.vm_transparent_order.is_empty() {
            let (d, i) = self.draw_transparents(
                gpu,
                &mut pass,
                TransparentPass {
                    color_format: frame.vm_color_format,
                    surfaces: frame.vm_transparent_surfaces,
                    particle_draws: frame.vm_particle_draws,
                    order: frame.vm_transparent_order,
                },
                #[cfg(feature = "shader-registry")]
                scene,
                #[cfg(feature = "shader-registry")]
                vm_shadow_receive,
            );
            draws += d;
            instances += i;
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
        let has_decals = !frame.decal_draws.is_empty() && self.decals.is_some();
        let has_transparents = !frame.transparent_order.is_empty();
        let has_viewmodel = !frame.vm_surfaces.is_empty()
            || !frame.vm_transparent_order.is_empty()
            || frame.vm_particle_draws.iter().any(|d| d.blend == BlendMode::Opaque);
        let vm_compressed_max = match frame.vm_depth {
            ViewmodelDepth::Compressed { max_depth } => Some(clamped_max_depth(max_depth)),
            ViewmodelDepth::Clear => None,
        };
        // Taken out while the passes borrow `self` mutably.
        #[cfg(feature = "shadows")]
        let (dir_map, point_map) = (self.shadows.dir_map.take(), self.shadows.point_map.take());
        #[cfg(feature = "pbr")]
        let receive = self.receive.take();
        #[cfg(all(feature = "pbr", feature = "shadows"))]
        let receive_no_shadow = self.receive_no_shadow.take();
        let viewmodel_view = self.viewmodel_view.take();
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
        let post_views = if frame.use_post { self.post.views(gpu.window).map(|(a, d, _)| (a.clone(), d.clone())) } else { None };
        #[cfg(feature = "shader-registry")]
        let forward_to_post = post_views.is_some();
        #[cfg(not(feature = "shader-registry"))]
        let forward_to_post = false;
        let vm_pre_post = has_viewmodel && (!forward_to_post || frame.vm_apply_post_effects);
        let vm_uses_world_depth = vm_pre_post && vm_compressed_max.is_some();
        let vm_depth_view = if has_viewmodel && forward_to_post && !vm_uses_world_depth {
            Some(self.targets.viewmodel_depth(gpu.device, gpu.window, gpu.size).clone())
        } else {
            self.targets.drop_viewmodel(gpu.window);
            None
        };
        let owned_depth = if forward_to_post {
            None
        } else {
            let (view, depth_gen) = self.targets.depth_with_usage(gpu.device, gpu.window, gpu.size, has_decals);
            Some((view.clone(), depth_gen))
        };
        if has_decals && let Some(decals) = self.decals.as_mut() {
            #[cfg(feature = "shader-registry")]
            if let Some((_, depth)) = &post_views
                && let Some(depth_gen) = self.post.depth_generation(gpu.window)
            {
                decals.prepare_group(gpu.device, gpu.window, true, depth_gen, depth);
            } else if let Some((depth, depth_gen)) = &owned_depth {
                decals.prepare_group(gpu.device, gpu.window, false, *depth_gen, depth);
            }
            #[cfg(not(feature = "shader-registry"))]
            if let Some((depth, depth_gen)) = &owned_depth {
                decals.prepare_group(gpu.device, gpu.window, false, *depth_gen, depth);
            }
        }

        // Pass 2: opaque + masked + sky (plus transparents inline when no decals run).
        {
            #[cfg(feature = "shader-registry")]
            let (color_att, depth_att) = match &post_views {
                Some((color_a, depth)) => {
                    (clear_color_attachment(color_a, frame.clear_color), DepthSlot::Borrowed(depth, wgpu::StoreOp::Store))
                }
                None => {
                    let depth = owned_depth.as_ref().expect("owned depth created");
                    let store = if has_decals || vm_uses_world_depth { wgpu::StoreOp::Store } else { wgpu::StoreOp::Discard };
                    (color_attachment(target, frame.clear_color), DepthSlot::Borrowed(&depth.0, store))
                }
            };
            #[cfg(not(feature = "shader-registry"))]
            let depth_store = if has_decals || vm_uses_world_depth { wgpu::StoreOp::Store } else { wgpu::StoreOp::Discard };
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
                depth_stencil_attachment: Some(depth_attachment(&owned_depth.as_ref().expect("owned depth").0, depth_store)),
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
            let (od, oi) = self.draw_opaque_particles(&mut pass, frame.scene_color_format, frame.particle_draws);
            stats.draw_calls += od;
            stats.instances += oi;
            #[cfg(feature = "sky")]
            let sky_drawn = if let Some(sky) = frame.sky {
                self.sky.draw(&mut pass, &self.cache, sky);
                true
            } else {
                false
            };
            #[cfg(not(feature = "sky"))]
            let sky_drawn = false;
            if !has_decals && has_transparents {
                if sky_drawn {
                    // `SkyPass::draw` replaces group 0 with an incompatible layout, invalidating group 2.
                    pass.set_bind_group(0, &self.view_group, &[]);
                    #[cfg(feature = "pbr")]
                    if let Some(group) = shadow_receive {
                        pass.set_bind_group(2, group, &[]);
                    }
                }
                let (d, i) = self.draw_transparents(
                    gpu,
                    &mut pass,
                    TransparentPass {
                        color_format: frame.scene_color_format,
                        surfaces: frame.transparent_surfaces,
                        particle_draws: frame.particle_draws,
                        order: frame.transparent_order,
                    },
                    #[cfg(feature = "shader-registry")]
                    scene,
                    #[cfg(feature = "shader-registry")]
                    shadow_receive,
                );
                stats.draw_calls += d;
                stats.instances += i;
            }
        }

        // Pass 3: projected box decals (depth unbound so `Depth32Float` can be sampled safely).
        if has_decals && let Some(decals) = self.decals.as_ref() {
            #[cfg(feature = "shader-registry")]
            let color_att = match &post_views {
                Some((color_a, _)) => load_color_attachment_view(color_a),
                None => load_color_attachment(target),
            };
            #[cfg(not(feature = "shader-registry"))]
            let color_att = load_color_attachment(target);
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("render3d decals"),
                color_attachments: &[Some(color_att)],
                depth_stencil_attachment: None,
                ..Default::default()
            });
            stats.draw_calls += decals.draw_all(&mut pass, gpu.window, &self.cache, frame.scene_color_format, frame.decal_draws);
        }

        // Pass 4: transparent meshes + particles after decals (re-attaching scene depth).
        if has_decals && has_transparents {
            #[cfg(feature = "shader-registry")]
            let (color_att, depth_view, depth_store) = match &post_views {
                Some((color_a, depth)) => (load_color_attachment_view(color_a), depth, wgpu::StoreOp::Store),
                None => (
                    load_color_attachment(target),
                    &owned_depth.as_ref().expect("owned depth").0,
                    if vm_uses_world_depth { wgpu::StoreOp::Store } else { wgpu::StoreOp::Discard },
                ),
            };
            #[cfg(not(feature = "shader-registry"))]
            let (color_att, depth_view, depth_store) = (
                load_color_attachment(target),
                &owned_depth.as_ref().expect("owned depth").0,
                if vm_uses_world_depth { wgpu::StoreOp::Store } else { wgpu::StoreOp::Discard },
            );
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("render3d transparent"),
                color_attachments: &[Some(color_att)],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth_view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: depth_store }),
                    stencil_ops: None,
                }),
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
            let (d, i) = self.draw_transparents(
                gpu,
                &mut pass,
                TransparentPass {
                    color_format: frame.scene_color_format,
                    surfaces: frame.transparent_surfaces,
                    particle_draws: frame.particle_draws,
                    order: frame.transparent_order,
                },
                #[cfg(feature = "shader-registry")]
                scene,
                #[cfg(feature = "shader-registry")]
                shadow_receive,
            );
            stats.draw_calls += d;
            stats.instances += i;
        }

        #[cfg(feature = "pbr")]
        let vm_shadow_receive = match frame.vm_receive_mode {
            ViewmodelReceive::None => None,
            ViewmodelReceive::Same => receive.as_ref(),
            #[cfg(feature = "shadows")]
            ViewmodelReceive::NoShadow => receive_no_shadow.as_ref(),
        };
        #[cfg(not(feature = "pbr"))]
        let vm_shadow_receive: Option<&wgpu::BindGroup> = None;

        // Pass 5a: viewmodel layer (before post effects, or direct onto target when post is off).
        if has_viewmodel && vm_pre_post {
            let (color_att, depth_att, max_depth) = if vm_uses_world_depth {
                #[cfg(feature = "shader-registry")]
                let (color_att, depth_view, store) = match &post_views {
                    Some((color_a, depth)) => (load_color_attachment_view(color_a), depth, wgpu::StoreOp::Store),
                    None => (load_color_attachment(target), &owned_depth.as_ref().expect("owned depth").0, wgpu::StoreOp::Discard),
                };
                #[cfg(not(feature = "shader-registry"))]
                let (color_att, depth_view, store) =
                    (load_color_attachment(target), &owned_depth.as_ref().expect("owned depth").0, wgpu::StoreOp::Discard);
                let depth_att = wgpu::RenderPassDepthStencilAttachment {
                    view: depth_view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store }),
                    stencil_ops: None,
                };
                (color_att, depth_att, vm_compressed_max)
            } else {
                #[cfg(feature = "shader-registry")]
                let (color_att, depth_view) = match &post_views {
                    Some((color_a, _)) => (load_color_attachment_view(color_a), vm_depth_view.as_ref().expect("viewmodel depth")),
                    None => (load_color_attachment(target), &owned_depth.as_ref().expect("owned depth").0),
                };
                #[cfg(not(feature = "shader-registry"))]
                let (color_att, depth_view) = (load_color_attachment(target), &owned_depth.as_ref().expect("owned depth").0);
                (color_att, depth_attachment(depth_view, wgpu::StoreOp::Discard), None)
            };
            let (d, i) = self.draw_viewmodel_pass(
                gpu,
                &mut encoder,
                color_att,
                depth_att,
                max_depth,
                &frame,
                viewmodel_view.as_ref(),
                vm_shadow_receive,
                #[cfg(feature = "shader-registry")]
                scene,
            );
            stats.draw_calls += d;
            stats.instances += i;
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

        // Pass 5b: viewmodel layer drawn after post effects directly onto the swapchain.
        if has_viewmodel && !vm_pre_post {
            let depth_view = vm_depth_view.as_ref().expect("viewmodel depth");
            let (d, i) = self.draw_viewmodel_pass(
                gpu,
                &mut encoder,
                load_color_attachment(target),
                depth_attachment(depth_view, wgpu::StoreOp::Discard),
                None,
                &frame,
                viewmodel_view.as_ref(),
                vm_shadow_receive,
                #[cfg(feature = "shader-registry")]
                scene,
            );
            stats.draw_calls += d;
            stats.instances += i;
        }

        #[cfg(feature = "shadows")]
        {
            self.shadows.dir_map = dir_map;
            self.shadows.point_map = point_map;
        }
        #[cfg(feature = "pbr")]
        {
            self.receive = receive;
        }
        #[cfg(all(feature = "pbr", feature = "shadows"))]
        {
            self.receive_no_shadow = receive_no_shadow;
        }
        self.viewmodel_view = viewmodel_view;
        // Submitted per window, so the next one may overwrite the shared buffers.
        gpu.queue.submit([encoder.finish()]);
    }
}

/// Cleared to the far plane.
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

fn load_color_attachment<'a>(target: &Target<'a>) -> wgpu::RenderPassColorAttachment<'a> {
    load_color_attachment_view(target.view)
}

fn load_color_attachment_view(view: &wgpu::TextureView) -> wgpu::RenderPassColorAttachment<'_> {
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

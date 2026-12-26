//! Render-thread GPU state for sprite shader passes: shared uniforms, parameter slots,
//! single instance upload, projected area limits, buffer budgets and render pass recording.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;

use efeengine_core::bytemuck;
use efeengine_core::glam::{Mat4, Vec4};
use efeengine_core::prelude::global_warn;
use efeengine_core::render::{Frame2D, Gpu, Target};
use efeengine_core::wgpu;
use efeengine_shaders::scopes::{ErrorScopes, ScopedCompilation, format_errors};
use efeengine_shaders::shader::{MAX_ERROR_BYTES, ShaderReporter};
use efeengine_shaders::{ShaderDraw, ShaderId, ShaderKind, ShaderOwner, ShaderParams, SpriteQuad, SpriteShaderFrame};

use crate::limits::{
    CAMERA_BYTES, INITIAL_INSTANCE_CAPACITY, MAX_GLOBAL_VIEWPORT_AREAS, MAX_OWNER_VIEWPORT_AREAS, SpriteShaderDiagnostics,
    WindowSpriteStats,
};
use crate::pipelines::{INSTANCE_BYTES, InstanceGpu, PARAMS_SIZE, PipelineKey, SharedResources, SpritePipelines};

struct ParamSlot {
    slot: u32,
    written: Option<(u64, ShaderParams)>,
    bind_group: Option<(u64, u64, wgpu::BindGroup)>,
}

/// Render-thread GPU state bound to a single wgpu device epoch.
pub(crate) struct SpriteGpu {
    pipelines: SpritePipelines,
    shared: Option<SharedResources>,
    shared_pending: Option<(SharedResources, ScopedCompilation)>,
    /// Fatal error from shared GPU resource creation (cleared only on device recreation).
    shared_error: Option<String>,
    /// Non-fatal per-frame budget error reported through diagnostics while active.
    budget_error: Option<String>,
    pending_buffer_checks: Vec<ScopedCompilation>,
    param_stride: u64,
    param_buffer: Option<wgpu::Buffer>,
    param_buffer_gen: u64,
    param_slots: BTreeMap<ShaderId, ParamSlot>,
    instance_buffer: Option<wgpu::Buffer>,
    instance_capacity: usize,
    max_buffer_bytes: u64,
    warned_param_budget: bool,
    warned_instance_budget: bool,
    last_frame: Option<u64>,
    windows_this_frame: BTreeSet<u32>,
    format_last_frame: HashMap<wgpu::TextureFormat, u64>,
    // Reused CPU scratch buffers to keep steady-state frames allocation-free.
    owner_areas: BTreeMap<ShaderOwner, f64>,
    staging: Vec<InstanceGpu>,
    runs: Vec<(ShaderId, Range<usize>)>,
}

impl SpriteGpu {
    pub(crate) fn new(gpu: &Gpu<'_>, device_epoch: u64, max_buffer_bytes: u64) -> Self {
        let align = u64::from(gpu.device.limits().min_uniform_buffer_offset_alignment.max(16));
        Self {
            pipelines: SpritePipelines::new(device_epoch),
            shared: None,
            shared_pending: None,
            shared_error: None,
            budget_error: None,
            pending_buffer_checks: Vec::new(),
            param_stride: PARAMS_SIZE.next_multiple_of(align),
            param_buffer: None,
            param_buffer_gen: 0,
            param_slots: BTreeMap::new(),
            instance_buffer: None,
            instance_capacity: 0,
            max_buffer_bytes,
            warned_param_budget: false,
            warned_instance_budget: false,
            last_frame: None,
            windows_this_frame: BTreeSet::new(),
            format_last_frame: HashMap::new(),
            owner_areas: BTreeMap::new(),
            staging: Vec::new(),
            runs: Vec::new(),
        }
    }

    pub(crate) fn set_buffer_budget(&mut self, max_buffer_bytes: u64) {
        self.max_buffer_bytes = max_buffer_bytes;
        self.warned_param_budget = false;
        self.warned_instance_budget = false;
        self.budget_error = None;
    }

    /// Reconcile pipelines for `sprite_frame.active` and, when a camera and ready commands exist,
    /// record and submit the additive/alpha sprite shader pass over `target`.
    pub(crate) fn render(
        &mut self,
        gpu: &Gpu<'_>,
        target: &Target<'_>,
        frame_2d: &Frame2D,
        sprite_frame: &SpriteShaderFrame,
        reporter: &ShaderReporter,
        diagnostics: &SpriteShaderDiagnostics,
    ) {
        let new_frame = self.last_frame != Some(sprite_frame.frame) || self.windows_this_frame.contains(&gpu.window);
        if new_frame {
            self.last_frame = Some(sprite_frame.frame);
            self.windows_this_frame.clear();
            self.pipelines.begin_frame();
            self.budget_error = None;
        }
        self.windows_this_frame.insert(gpu.window);
        self.format_last_frame.insert(gpu.surface_format, sprite_frame.frame);

        self.poll_buffer_checks();
        self.poll_shared();

        if new_frame {
            self.pipelines.poll_and_purge();
        }

        if let Some(err) = self.shared_error.clone() {
            self.publish_diagnostics(diagnostics, Some(err), Some((gpu.window, WindowSpriteStats::default())));
            return;
        }

        if sprite_frame.active.is_empty() {
            self.release_dynamic_buffers();
            self.publish_diagnostics(diagnostics, None, Some((gpu.window, WindowSpriteStats::default())));
            return;
        }

        if !self.ensure_shared(gpu.device) {
            self.publish_diagnostics(diagnostics, self.shared_error.clone(), Some((gpu.window, WindowSpriteStats::default())));
            return;
        }

        // Prepare enabled shaders even when there is no camera or zero submitted quads.
        if let Some(shared) = self.shared.as_ref() {
            self.pipelines.reconcile(
                gpu.device,
                shared,
                reporter,
                &sprite_frame.active,
                gpu.surface_format,
                &self.format_last_frame,
                sprite_frame.frame,
            );
        }

        let Some(camera) = frame_2d.camera.as_ref() else {
            self.publish_diagnostics(diagnostics, self.active_error(), Some((gpu.window, WindowSpriteStats::default())));
            return;
        };
        if gpu.size.0 == 0 || gpu.size.1 == 0 || sprite_frame.commands.is_empty() {
            self.publish_diagnostics(diagnostics, self.active_error(), Some((gpu.window, WindowSpriteStats::default())));
            return;
        }

        let mut stats = self.stage_commands(camera.view_projection, gpu.size, gpu.surface_format, sprite_frame);
        if self.staging.is_empty() {
            self.publish_diagnostics(diagnostics, self.active_error(), Some((gpu.window, stats)));
            return;
        }

        let effective_limit = self.max_buffer_bytes.min(gpu.device.limits().max_buffer_size);
        let needed_shader_ids: BTreeSet<ShaderId> = self.runs.iter().map(|(id, _)| *id).collect();
        if !self.upload_params(gpu.device, gpu.queue, &sprite_frame.active, &needed_shader_ids, effective_limit) {
            stats.dropped_budget = stats.dropped_budget.saturating_add(self.staging.len());
            self.publish_diagnostics(diagnostics, self.active_error(), Some((gpu.window, stats)));
            return;
        }

        if !self.ensure_and_upload_instances(gpu.device, gpu.queue, effective_limit, &mut stats) {
            self.publish_diagnostics(diagnostics, self.active_error(), Some((gpu.window, stats)));
            return;
        }

        let Some(shared) = self.shared.as_ref() else {
            self.publish_diagnostics(diagnostics, self.active_error(), Some((gpu.window, stats)));
            return;
        };
        let Some(instance_buffer) = self.instance_buffer.as_ref() else {
            self.publish_diagnostics(diagnostics, self.active_error(), Some((gpu.window, stats)));
            return;
        };

        gpu.queue.write_buffer(&shared.camera_buffer, 0, bytemuck::bytes_of(&camera.view_projection));

        let epoch = self.pipelines.device_epoch();
        let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("sprite-shaders") });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("sprite-shaders pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target.view,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &shared.camera_bind_group, &[]);
            let mut bound_shader: Option<ShaderId> = None;
            for (id, range) in &self.runs {
                let Some(draw) = sprite_frame.active.get(id) else { continue };
                let ShaderKind::Sprite { blend } = draw.source.kind else { continue };
                let key = PipelineKey { device_epoch: epoch, id: *id, revision: draw.revision, format: gpu.surface_format, blend };
                let Some(pipeline) = self.pipelines.get(key) else { continue };
                let Some(param_group) = self.param_slots.get(id).and_then(|s| s.bind_group.as_ref()).map(|(_, _, g)| g) else {
                    continue;
                };
                if bound_shader != Some(*id) {
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(1, param_group, &[]);
                    bound_shader = Some(*id);
                }
                let bytes = range.start as u64 * INSTANCE_BYTES..range.end as u64 * INSTANCE_BYTES;
                pass.set_vertex_buffer(0, instance_buffer.slice(bytes));
                pass.draw(0..6, 0..(range.end - range.start) as u32);
                stats.draw_calls += 1;
            }
        }
        gpu.queue.submit(std::iter::once(encoder.finish()));

        stats.drawn_quads = self.staging.len();
        self.publish_diagnostics(diagnostics, self.active_error(), Some((gpu.window, stats)));
    }

    fn ensure_shared(&mut self, device: &wgpu::Device) -> bool {
        if self.shared.is_some() {
            return true;
        }
        if self.shared_pending.is_none() {
            let (resources, compilation) = SharedResources::create_scoped(device);
            self.shared_pending = Some((resources, compilation));
        }
        self.poll_shared();
        self.shared.is_some()
    }

    fn poll_shared(&mut self) {
        let Some((resources, mut compilation)) = self.shared_pending.take() else { return };
        match compilation.poll() {
            None => self.shared_pending = Some((resources, compilation)),
            Some(errors) if errors.is_empty() => self.shared = Some(resources),
            Some(errors) => {
                let bounded = format_errors(&errors, MAX_ERROR_BYTES);
                global_warn(&format!("sprite-shaders: shared GPU resource creation failed; extra pass disabled: {bounded}"));
                self.shared_error = Some(bounded);
            }
        }
    }

    fn poll_buffer_checks(&mut self) {
        let checks = std::mem::take(&mut self.pending_buffer_checks);
        for mut check in checks {
            match check.poll() {
                None => self.pending_buffer_checks.push(check),
                Some(errors) if errors.is_empty() => {}
                Some(errors) => {
                    let bounded = format_errors(&errors, MAX_ERROR_BYTES);
                    if self.shared_error.is_none() {
                        global_warn(&format!("sprite-shaders: GPU buffer allocation failed; extra pass disabled: {bounded}"));
                        self.shared_error = Some(bounded);
                    }
                    self.release_dynamic_buffers();
                }
            }
        }
    }

    fn release_dynamic_buffers(&mut self) {
        self.param_slots.clear();
        self.param_buffer = None;
        self.instance_buffer = None;
        self.instance_capacity = 0;
        self.warned_param_budget = false;
        self.warned_instance_budget = false;
    }

    fn active_error(&self) -> Option<String> {
        self.shared_error.clone().or_else(|| self.budget_error.clone())
    }

    fn stage_commands(
        &mut self,
        view_projection: [[f32; 4]; 4],
        viewport: (u32, u32),
        surface_format: wgpu::TextureFormat,
        sprite_frame: &SpriteShaderFrame,
    ) -> WindowSpriteStats {
        let vp = Mat4::from_cols_array_2d(&view_projection);
        let viewport_area = f64::from(viewport.0) * f64::from(viewport.1);
        let owner_budget = MAX_OWNER_VIEWPORT_AREAS * viewport_area;
        let global_budget = MAX_GLOBAL_VIEWPORT_AREAS * viewport_area;
        let epoch = self.pipelines.device_epoch();

        self.owner_areas.clear();
        self.staging.clear();
        self.runs.clear();
        let mut stats = WindowSpriteStats { area_budget: global_budget, ..WindowSpriteStats::default() };

        for cmd in &sprite_frame.commands {
            let Some(draw) = sprite_frame.active.get(&cmd.id) else { continue };
            if draw.revision != cmd.revision {
                continue;
            }
            let ShaderKind::Sprite { blend } = draw.source.kind else { continue };
            let key = PipelineKey { device_epoch: epoch, id: cmd.id, revision: draw.revision, format: surface_format, blend };
            if self.pipelines.get(key).is_none() {
                continue;
            }
            let Some(area) = project_clipped_area(vp, &cmd.quad, viewport) else {
                stats.culled_empty += 1;
                continue;
            };
            let owner_used = self.owner_areas.get(&cmd.owner).copied().unwrap_or(0.0);
            if owner_used + area > owner_budget || stats.area_used + area > global_budget {
                stats.dropped_area += 1;
                continue;
            }
            self.owner_areas.insert(cmd.owner, owner_used + area);
            stats.area_used += area;

            let (sin, cos) = cmd.quad.radians.sin_cos();
            let idx = self.staging.len();
            self.staging.push(InstanceGpu {
                rect: [cmd.quad.center[0], cmd.quad.center[1], cmd.quad.size[0], cmd.quad.size[1]],
                rotation: [cos, sin],
                color: cmd.quad.color,
                data0: cmd.quad.data0,
                data1: cmd.quad.data1,
            });
            match self.runs.last_mut() {
                Some((id, range)) if *id == cmd.id => range.end = idx + 1,
                _ => self.runs.push((cmd.id, idx..idx + 1)),
            }
        }
        stats
    }

    fn upload_params(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        active: &BTreeMap<ShaderId, ShaderDraw>,
        needed_ids: &BTreeSet<ShaderId>,
        effective_limit: u64,
    ) -> bool {
        self.param_slots.retain(|id, _| active.contains_key(id));
        let slot_target_count = active.len();
        if self.param_slots.values().any(|s| s.slot as usize >= slot_target_count) {
            for (slot, entry) in self.param_slots.values_mut().enumerate() {
                entry.slot = slot as u32;
                entry.written = None;
                entry.bind_group = None;
            }
        }
        let mut used: BTreeSet<u32> = self.param_slots.values().map(|s| s.slot).collect();
        let mut next_free = 0u32;
        for &id in active.keys() {
            self.param_slots.entry(id).or_insert_with(|| {
                while used.contains(&next_free) {
                    next_free += 1;
                }
                used.insert(next_free);
                ParamSlot { slot: next_free, written: None, bind_group: None }
            });
        }

        let needed_bytes = slot_target_count as u64 * self.param_stride;
        let had = self.param_bytes();
        if needed_bytes > had {
            let available = effective_limit.saturating_sub(CAMERA_BYTES + self.instance_bytes());
            if needed_bytes > available {
                let msg = format!("sprite-shaders: parameter buffer ({needed_bytes} bytes) exceeds GPU budget ({effective_limit} bytes)");
                self.budget_error = Some(msg.clone());
                if !self.warned_param_budget {
                    self.warned_param_budget = true;
                    global_warn(&msg);
                }
                return false;
            }
            let size = (had * 2).max(needed_bytes).max(self.param_stride).min(available);
            match self.create_scoped_buffer(
                device,
                &wgpu::BufferDescriptor {
                    label: Some("sprite-shaders params"),
                    size,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
            ) {
                Some(buffer) => {
                    self.param_buffer = Some(buffer);
                    self.param_buffer_gen = self.param_buffer_gen.wrapping_add(1);
                }
                None => return false,
            }
        }
        self.warned_param_budget = false;

        let Some(buffer) = self.param_buffer.as_ref() else { return false };
        let Some(params_layout) = self.shared.as_ref().map(|s| &s.params_layout) else { return false };
        let buf_gen = self.param_buffer_gen;

        for &id in needed_ids {
            let Some(draw) = active.get(&id) else { continue };
            let Some(slot) = self.param_slots.get_mut(&id) else { continue };
            let offset = u64::from(slot.slot) * self.param_stride;
            if slot.written != Some((buf_gen, draw.params)) {
                queue.write_buffer(buffer, offset, bytemuck::bytes_of(&draw.params));
                slot.written = Some((buf_gen, draw.params));
            }
            if slot.bind_group.as_ref().is_none_or(|&(g, off, _)| g != buf_gen || off != offset) {
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("sprite-shaders params"),
                    layout: params_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer,
                            offset,
                            size: wgpu::BufferSize::new(PARAMS_SIZE),
                        }),
                    }],
                });
                slot.bind_group = Some((buf_gen, offset, group));
            }
        }
        true
    }

    fn ensure_and_upload_instances(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        effective_limit: u64,
        stats: &mut WindowSpriteStats,
    ) -> bool {
        let count = self.staging.len();
        if count > self.instance_capacity {
            let available = effective_limit.saturating_sub(CAMERA_BYTES + self.param_bytes());
            let max_fit = (available / INSTANCE_BYTES) as usize;
            if max_fit == 0 {
                let msg = format!("sprite-shaders: instance buffer exceeds GPU budget ({effective_limit} bytes)");
                self.budget_error = Some(msg.clone());
                stats.dropped_budget = stats.dropped_budget.saturating_add(count);
                if !self.warned_instance_budget {
                    self.warned_instance_budget = true;
                    global_warn(&msg);
                }
                return false;
            }
            let target_count = if count > max_fit {
                let msg = format!("sprite-shaders: instance count ({count}) exceeds GPU budget ({max_fit} fit in {effective_limit} bytes)");
                self.budget_error = Some(msg.clone());
                stats.dropped_budget = stats.dropped_budget.saturating_add(count - max_fit);
                if !self.warned_instance_budget {
                    self.warned_instance_budget = true;
                    global_warn(&msg);
                }
                self.staging.truncate(max_fit);
                trim_runs(&mut self.runs, max_fit);
                max_fit
            } else {
                self.warned_instance_budget = false;
                count
            };
            if target_count > self.instance_capacity {
                let new_cap = (self.instance_capacity * 2).max(target_count).max(INITIAL_INSTANCE_CAPACITY).min(max_fit);
                match self.create_scoped_buffer(
                    device,
                    &wgpu::BufferDescriptor {
                        label: Some("sprite-shaders instances"),
                        size: new_cap as u64 * INSTANCE_BYTES,
                        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    },
                ) {
                    Some(buffer) => {
                        self.instance_buffer = Some(buffer);
                        self.instance_capacity = new_cap;
                    }
                    None => {
                        stats.dropped_budget = stats.dropped_budget.saturating_add(self.staging.len());
                        return false;
                    }
                }
            }
        }
        let Some(buffer) = self.instance_buffer.as_ref() else { return false };
        queue.write_buffer(buffer, 0, bytemuck::cast_slice(&self.staging));
        true
    }

    fn create_scoped_buffer(&mut self, device: &wgpu::Device, desc: &wgpu::BufferDescriptor<'_>) -> Option<wgpu::Buffer> {
        let scopes = ErrorScopes::push(device);
        let buffer = device.create_buffer(desc);
        let mut compilation = scopes.pop(None);
        match compilation.poll() {
            Some(errors) if errors.is_empty() => Some(buffer),
            Some(errors) => {
                let bounded = format_errors(&errors, MAX_ERROR_BYTES);
                if self.shared_error.is_none() {
                    global_warn(&format!("sprite-shaders: GPU buffer allocation failed; extra pass disabled: {bounded}"));
                    self.shared_error = Some(bounded);
                }
                None
            }
            None => {
                self.pending_buffer_checks.push(compilation);
                Some(buffer)
            }
        }
    }

    fn param_bytes(&self) -> u64 {
        self.param_buffer.as_ref().map_or(0, wgpu::Buffer::size)
    }

    fn instance_bytes(&self) -> u64 {
        self.instance_buffer.as_ref().map_or(0, wgpu::Buffer::size)
    }

    fn total_buffer_bytes(&self) -> u64 {
        let camera = if self.shared.is_some() || self.shared_pending.is_some() { CAMERA_BYTES } else { 0 };
        camera + self.param_bytes() + self.instance_bytes()
    }

    fn publish_diagnostics(
        &self,
        diagnostics: &SpriteShaderDiagnostics,
        shared_error: Option<String>,
        window: Option<(u32, WindowSpriteStats)>,
    ) {
        diagnostics.update(
            shared_error,
            self.pipelines.pipeline_count(),
            self.pipelines.pending_count(),
            self.pipelines.failed_count(),
            self.total_buffer_bytes(),
            window,
        );
    }
}

/// Project the quad's four world corners, clip the resulting pixel bounding box to `viewport`,
/// and return the remaining area in pixels (or `None` when empty, non-finite or behind the camera).
pub(crate) fn project_clipped_area(vp: Mat4, quad: &SpriteQuad, viewport: (u32, u32)) -> Option<f64> {
    if viewport.0 == 0 || viewport.1 == 0 {
        return None;
    }
    if !quad.center[0].is_finite()
        || !quad.center[1].is_finite()
        || !quad.size[0].is_finite()
        || !quad.size[1].is_finite()
        || !quad.radians.is_finite()
        || quad.size[0] <= 0.0
        || quad.size[1] <= 0.0
    {
        return None;
    }
    let w = f64::from(viewport.0);
    let h = f64::from(viewport.1);
    let (sin, cos) = quad.radians.sin_cos();
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    for [ux, uy] in [[0.0f32, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]] {
        let px = (ux - 0.5) * quad.size[0];
        let py = (0.5 - uy) * quad.size[1];
        let wx = quad.center[0] + cos * px - sin * py;
        let wy = quad.center[1] + sin * px + cos * py;
        let clip = vp * Vec4::new(wx, wy, 0.0, 1.0);
        if !clip.is_finite() || clip.w <= 1e-6 {
            return None;
        }
        let inv_w = 1.0 / f64::from(clip.w);
        let screen_x = (f64::from(clip.x) * inv_w * 0.5 + 0.5) * w;
        let screen_y = (0.5 - f64::from(clip.y) * inv_w * 0.5) * h;
        min_x = min_x.min(screen_x);
        max_x = max_x.max(screen_x);
        min_y = min_y.min(screen_y);
        max_y = max_y.max(screen_y);
    }

    let ix0 = min_x.max(0.0);
    let ix1 = max_x.min(w);
    let iy0 = min_y.max(0.0);
    let iy1 = max_y.min(h);
    if ix1 <= ix0 || iy1 <= iy0 {
        return None;
    }
    let area = (ix1 - ix0) * (iy1 - iy0);
    (area.is_finite() && area > 0.0).then_some(area)
}

fn trim_runs(runs: &mut Vec<(ShaderId, Range<usize>)>, max_instances: usize) {
    runs.retain_mut(|(_, range)| {
        if range.start >= max_instances {
            false
        } else {
            range.end = range.end.min(max_instances);
            true
        }
    });
}

#[cfg(test)]
mod tests {
    use efeengine_core::glam::Vec3;

    use super::*;

    fn ortho(w: f32, h: f32) -> Mat4 {
        Mat4::from_cols(
            Vec4::new(2.0 / w, 0.0, 0.0, 0.0),
            Vec4::new(0.0, 2.0 / h, 0.0, 0.0),
            Vec4::new(0.0, 0.0, -1.0 / 20.0, 0.0),
            Vec4::new(-1.0, -1.0, 0.5, 1.0),
        )
    }

    fn quad(center: [f32; 2], size: [f32; 2], radians: f32) -> SpriteQuad {
        SpriteQuad { center, size, radians, color: [1.0; 4], data0: [0.0; 4], data1: [0.0; 4] }
    }

    #[test]
    fn projected_area_clips_to_viewport_and_rejects_empty() {
        let vp = ortho(100.0, 80.0);
        let full = project_clipped_area(vp, &quad([50.0, 40.0], [100.0, 80.0], 0.0), (100, 80)).unwrap();
        assert!((full - 8000.0).abs() < 1e-6);

        let half = project_clipped_area(vp, &quad([0.0, 40.0], [40.0, 20.0], 0.0), (100, 80)).unwrap();
        assert!((half - 400.0).abs() < 1e-3, "half area was {half}");

        assert!(project_clipped_area(vp, &quad([200.0, 40.0], [20.0, 20.0], 0.0), (100, 80)).is_none());
        assert!(project_clipped_area(vp, &quad([50.0, 40.0], [0.0, 20.0], 0.0), (100, 80)).is_none());

        // Rotated 40x20 quad at center has larger axis-aligned projected box (~42.4 x 42.4).
        let rot = project_clipped_area(vp, &quad([50.0, 40.0], [40.0, 20.0], std::f32::consts::FRAC_PI_4), (100, 80)).unwrap();
        assert!(rot > 1700.0 && rot < 1900.0, "rotated area was {rot}");

        // Negative w (behind camera) is rejected.
        let behind = Mat4::from_translation(Vec3::ZERO)
            * Mat4::from_cols_array_2d(&[[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, -1.0]]);
        assert!(project_clipped_area(behind, &quad([0.0, 0.0], [10.0, 10.0], 0.0), (100, 80)).is_none());
    }
}

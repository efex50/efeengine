//! Render-thread GPU state for sprite shader passes: shared uniforms, parameter slots,
//! submission-order area/buffer budgets, stable layer sorting, single instance upload and
//! [`SpriteLayerHook`] drawing inside `SpriteRenderer`'s pass.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::sync::Arc;

use efeengine_core::bytemuck;
use efeengine_core::glam::{Mat4, Vec4};
use efeengine_core::prelude::global_warn;
use efeengine_core::render::{Frame2D, Gpu, GpuTextures, SpriteLayerHook};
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

#[derive(Clone, Copy)]
struct StagedQuad {
    layer: i32,
    id: ShaderId,
    gpu: InstanceGpu,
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
    staged: Vec<StagedQuad>,
    order: Vec<usize>,
    order_scratch: Vec<usize>,
    needed_ids: Vec<ShaderId>,
    staging: Vec<InstanceGpu>,
    runs: Vec<(ShaderId, Range<usize>)>,
    layer_ranges: Vec<(i32, Range<usize>)>,
    // Per-render hook state borrowed during `SpriteRenderer::render_with`.
    current_frame: Option<Arc<SpriteShaderFrame>>,
    current_reporter: Option<ShaderReporter>,
    current_stats: WindowSpriteStats,
    current_window: u32,
    current_format: wgpu::TextureFormat,
    current_error: Option<String>,
    ready_to_draw: bool,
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
            staged: Vec::new(),
            order: Vec::new(),
            order_scratch: Vec::new(),
            needed_ids: Vec::new(),
            staging: Vec::new(),
            runs: Vec::new(),
            layer_ranges: Vec::new(),
            current_frame: None,
            current_reporter: None,
            current_stats: WindowSpriteStats::default(),
            current_window: gpu.window,
            current_format: gpu.surface_format,
            current_error: None,
            ready_to_draw: false,
        }
    }

    pub(crate) fn set_buffer_budget(&mut self, max_buffer_bytes: u64) {
        self.max_buffer_bytes = max_buffer_bytes;
        self.warned_param_budget = false;
        self.warned_instance_budget = false;
        self.budget_error = None;
    }

    /// Attach the immutable frame snapshot and reporter before `SpriteRenderer::render_with`.
    pub(crate) fn begin_render(&mut self, sprite_frame: Arc<SpriteShaderFrame>, reporter: ShaderReporter) {
        self.current_frame = Some(sprite_frame);
        self.current_reporter = Some(reporter);
        self.current_stats = WindowSpriteStats::default();
        self.current_error = None;
        self.ready_to_draw = false;
    }

    /// Publish diagnostics (with the actual recorded draw calls and quads) and release frame refs.
    pub(crate) fn finish_render(&mut self, diagnostics: &SpriteShaderDiagnostics) {
        let error = self.current_error.take();
        self.publish_diagnostics(diagnostics, error, Some((self.current_window, self.current_stats)));
        self.current_frame = None;
        self.current_reporter = None;
        self.ready_to_draw = false;
    }

    fn prepare_inner(&mut self, gpu: &Gpu<'_>, frame_2d: &Frame2D, layers: &mut Vec<i32>) {
        self.current_window = gpu.window;
        self.current_format = gpu.surface_format;
        self.current_stats = WindowSpriteStats::default();
        self.current_error = None;
        self.ready_to_draw = false;
        self.staged.clear();
        self.staging.clear();
        self.runs.clear();
        self.layer_ranges.clear();

        let (Some(sprite_frame), Some(reporter)) = (self.current_frame.clone(), self.current_reporter.clone()) else {
            return;
        };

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
            self.current_error = Some(err);
            return;
        }

        if sprite_frame.active.is_empty() {
            self.release_dynamic_buffers();
            self.current_error = None;
            return;
        }

        if !self.ensure_shared(gpu.device) {
            self.current_error = self.shared_error.clone();
            return;
        }

        // Prepare enabled shaders even when there is no camera or zero submitted quads.
        if let Some(shared) = self.shared.as_ref() {
            self.pipelines.reconcile(
                gpu.device,
                shared,
                &reporter,
                &sprite_frame.active,
                gpu.surface_format,
                &self.format_last_frame,
                sprite_frame.frame,
            );
        }

        let Some(camera) = frame_2d.camera.as_ref() else {
            self.current_error = self.active_error();
            return;
        };
        if gpu.size.0 == 0 || gpu.size.1 == 0 || sprite_frame.commands.is_empty() {
            self.current_error = self.active_error();
            return;
        }

        let mut stats = self.stage_commands(camera.view_projection, gpu.size, gpu.surface_format, &sprite_frame);
        if self.staged.is_empty() {
            self.current_stats = stats;
            self.current_error = self.active_error();
            return;
        }

        let effective_limit = self.max_buffer_bytes.min(gpu.device.limits().max_buffer_size);
        if !self.ensure_param_buffer(gpu.device, &sprite_frame.active, effective_limit) {
            stats.dropped_budget = stats.dropped_budget.saturating_add(self.staged.len());
            self.current_stats = stats;
            self.current_error = self.active_error();
            return;
        }

        // Charge instance buffer budget in submission order BEFORE the stable sort by layer.
        if !self.ensure_instance_buffer_and_truncate(gpu.device, effective_limit, &mut stats) {
            self.current_stats = stats;
            self.current_error = self.active_error();
            return;
        }

        self.needed_ids.clear();
        self.needed_ids.extend(self.staged.iter().map(|q| q.id));
        self.needed_ids.sort_unstable();
        self.needed_ids.dedup();
        if !self.write_params(gpu.device, gpu.queue, &sprite_frame.active) {
            stats.dropped_budget = stats.dropped_budget.saturating_add(self.staged.len());
            self.current_stats = stats;
            self.current_error = self.active_error();
            return;
        }

        pack_layered_runs(
            &self.staged,
            &mut self.order,
            &mut self.order_scratch,
            &mut self.staging,
            &mut self.runs,
            &mut self.layer_ranges,
            layers,
        );

        let Some(shared) = self.shared.as_ref() else {
            self.current_stats = stats;
            self.current_error = self.active_error();
            return;
        };
        let Some(instance_buffer) = self.instance_buffer.as_ref() else {
            self.current_stats = stats;
            self.current_error = self.active_error();
            return;
        };

        gpu.queue.write_buffer(instance_buffer, 0, bytemuck::cast_slice(&self.staging));
        gpu.queue.write_buffer(&shared.camera_buffer, 0, bytemuck::bytes_of(&camera.view_projection));

        self.current_stats = stats;
        self.current_error = self.active_error();
        self.ready_to_draw = !self.layer_ranges.is_empty();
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
        self.staged.clear();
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
            self.staged.push(StagedQuad {
                layer: cmd.quad.layer,
                id: cmd.id,
                gpu: InstanceGpu {
                    rect: [cmd.quad.center[0], cmd.quad.center[1], cmd.quad.size[0], cmd.quad.size[1]],
                    rotation: [cos, sin],
                    color: cmd.quad.color,
                    data0: cmd.quad.data0,
                    data1: cmd.quad.data1,
                },
            });
        }
        stats
    }

    fn ensure_param_buffer(&mut self, device: &wgpu::Device, active: &BTreeMap<ShaderId, ShaderDraw>, effective_limit: u64) -> bool {
        self.param_slots.retain(|id, _| active.contains_key(id));
        let slot_target_count = active.len();
        if self.param_slots.values().any(|s| s.slot as usize >= slot_target_count) {
            for (slot, entry) in self.param_slots.values_mut().enumerate() {
                entry.slot = slot as u32;
                entry.written = None;
                entry.bind_group = None;
            }
        }
        if self.param_slots.len() < slot_target_count {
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
        true
    }

    fn write_params(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, active: &BTreeMap<ShaderId, ShaderDraw>) -> bool {
        let Some(buffer) = self.param_buffer.as_ref() else { return false };
        let Some(params_layout) = self.shared.as_ref().map(|s| &s.params_layout) else { return false };
        let buf_gen = self.param_buffer_gen;

        for &id in &self.needed_ids {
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

    fn ensure_instance_buffer_and_truncate(&mut self, device: &wgpu::Device, effective_limit: u64, stats: &mut WindowSpriteStats) -> bool {
        let count = self.staged.len();
        let available = effective_limit.saturating_sub(CAMERA_BYTES + self.param_bytes());
        let max_fit = (available / INSTANCE_BYTES) as usize;
        if count > self.instance_capacity || count > max_fit {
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
                self.staged.truncate(max_fit);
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
                        stats.dropped_budget = stats.dropped_budget.saturating_add(self.staged.len());
                        return false;
                    }
                }
            }
        }
        self.instance_buffer.is_some()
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

impl SpriteLayerHook for SpriteGpu {
    fn prepare(&mut self, gpu: &Gpu, frame: &Frame2D, _textures: &GpuTextures, layers: &mut Vec<i32>) {
        self.prepare_inner(gpu, frame, layers);
    }

    fn draw(&mut self, layer: i32, pass: &mut wgpu::RenderPass<'_>, _textures: &GpuTextures) {
        if !self.ready_to_draw {
            return;
        }
        let Some(sprite_frame) = self.current_frame.as_ref() else { return };
        let Some(shared) = self.shared.as_ref() else { return };
        let Some(instance_buffer) = self.instance_buffer.as_ref() else { return };
        let Ok(li) = self.layer_ranges.binary_search_by_key(&layer, |&(l, _)| l) else { return };
        let run_range = self.layer_ranges[li].1.clone();
        if run_range.is_empty() {
            return;
        }

        let epoch = self.pipelines.device_epoch();
        pass.set_bind_group(0, &shared.camera_bind_group, &[]);
        let mut bound_shader: Option<ShaderId> = None;
        for (id, range) in &self.runs[run_range] {
            let Some(draw) = sprite_frame.active.get(id) else { continue };
            let ShaderKind::Sprite { blend } = draw.source.kind else { continue };
            let key = PipelineKey { device_epoch: epoch, id: *id, revision: draw.revision, format: self.current_format, blend };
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
            self.current_stats.draw_calls += 1;
            self.current_stats.drawn_quads += range.end - range.start;
        }
    }
}

/// Stable bottom-up merge sort of indices into `staged` by `layer`, reusing both buffers so
/// steady-state frames never allocate even when quads arrive in unsorted layer order.
fn stable_sort_indices_by_layer(staged: &[StagedQuad], order: &mut Vec<usize>, scratch: &mut Vec<usize>) {
    let n = staged.len();
    order.clear();
    order.extend(0..n);
    if n <= 1 || staged.windows(2).all(|w| w[0].layer <= w[1].layer) {
        return;
    }
    scratch.clear();
    scratch.resize(n, 0);
    let mut width = 1usize;
    while width < n {
        let mut start = 0usize;
        while start < n {
            let mid = (start + width).min(n);
            let end = (start + width * 2).min(n);
            let (mut l, mut r, mut out) = (start, mid, start);
            while l < mid && r < end {
                if staged[order[l]].layer <= staged[order[r]].layer {
                    scratch[out] = order[l];
                    l += 1;
                } else {
                    scratch[out] = order[r];
                    r += 1;
                }
                out += 1;
            }
            if l < mid {
                scratch[out..end].copy_from_slice(&order[l..mid]);
            } else if r < end {
                scratch[out..end].copy_from_slice(&order[r..end]);
            }
            start = end;
        }
        std::mem::swap(order, scratch);
        width *= 2;
    }
}

/// Stable-sort `staged` by `layer`, pack instances into `staging`, split `runs` on every layer or
/// shader change, and record distinct ascending layers into `layer_ranges` and `layers`.
fn pack_layered_runs(
    staged: &[StagedQuad],
    order: &mut Vec<usize>,
    order_scratch: &mut Vec<usize>,
    staging: &mut Vec<InstanceGpu>,
    runs: &mut Vec<(ShaderId, Range<usize>)>,
    layer_ranges: &mut Vec<(i32, Range<usize>)>,
    layers: &mut Vec<i32>,
) {
    staging.clear();
    runs.clear();
    layer_ranges.clear();
    if staged.is_empty() {
        return;
    }
    stable_sort_indices_by_layer(staged, order, order_scratch);
    for &src_idx in order.iter() {
        let item = staged[src_idx];
        let dst_idx = staging.len();
        staging.push(item.gpu);
        match layer_ranges.last_mut() {
            Some((layer, run_range)) if *layer == item.layer => match runs.last_mut() {
                Some((id, range)) if *id == item.id => range.end = dst_idx + 1,
                _ => {
                    runs.push((item.id, dst_idx..dst_idx + 1));
                    run_range.end = runs.len();
                }
            },
            _ => {
                let ridx = runs.len();
                runs.push((item.id, dst_idx..dst_idx + 1));
                layer_ranges.push((item.layer, ridx..ridx + 1));
                layers.push(item.layer);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use efeengine_core::glam::Vec3;
    use efeengine_shaders::SpriteBlend;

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
        SpriteQuad { center, size, radians, layer: 0, color: [1.0; 4], data0: [0.0; 4], data1: [0.0; 4] }
    }

    fn staged(layer: i32, id: ShaderId, marker: f32) -> StagedQuad {
        StagedQuad {
            layer,
            id,
            gpu: InstanceGpu { rect: [marker, 0.0, 1.0, 1.0], rotation: [1.0, 0.0], color: [1.0; 4], data0: [0.0; 4], data1: [0.0; 4] },
        }
    }

    #[test]
    fn pack_layered_runs_splits_at_layer_change_and_is_stable_without_alloc() {
        let reg = efeengine_shaders::ShaderRegistry::default();
        let src = "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";
        let mk = |n: &str| {
            reg.register(
                "t",
                efeengine_shaders::ShaderDesc {
                    name: n.into(),
                    kind: ShaderKind::Sprite { blend: SpriteBlend::Alpha },
                    wgsl: Arc::from(src),
                    vertex: None,
                    fragment: Some("fs_main".into()),
                    compute: None,
                    params: Vec::new(),
                },
            )
            .unwrap()
        };
        let a = mk("a");
        let b = mk("b");

        // Same shader across two layers splits runs; same layer keeps A -> B -> A submission order.
        let items = [staged(5, a, 1.0), staged(0, a, 2.0), staged(0, b, 3.0), staged(0, a, 4.0), staged(5, a, 5.0), staged(-3, b, 6.0)];
        let (mut order, mut scratch, mut staging, mut runs, mut layer_ranges, mut layers) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());

        pack_layered_runs(&items, &mut order, &mut scratch, &mut staging, &mut runs, &mut layer_ranges, &mut layers);
        assert_eq!(layers, vec![-3, 0, 5]);
        assert_eq!(layer_ranges, vec![(-3, 0..1), (0, 1..4), (5, 4..5)]);
        assert_eq!(runs, vec![(b, 0..1), (a, 1..2), (b, 2..3), (a, 3..4), (a, 4..6)]);
        let markers: Vec<f32> = staging.iter().map(|g| g.rect[0]).collect();
        assert_eq!(markers, vec![6.0, 2.0, 3.0, 4.0, 1.0, 5.0]);

        // Second identical frame reuses every allocation (order/scratch may swap, capacities unchanged).
        let caps = (order.capacity(), scratch.capacity(), staging.capacity(), runs.capacity(), layer_ranges.capacity(), layers.capacity());
        let order_bufs = [order.as_ptr(), scratch.as_ptr()];
        let other_ptrs = (staging.as_ptr(), runs.as_ptr(), layer_ranges.as_ptr());
        layers.clear();
        pack_layered_runs(&items, &mut order, &mut scratch, &mut staging, &mut runs, &mut layer_ranges, &mut layers);
        assert_eq!(
            (order.capacity(), scratch.capacity(), staging.capacity(), runs.capacity(), layer_ranges.capacity(), layers.capacity()),
            caps
        );
        assert!(order_bufs.contains(&order.as_ptr()) && order_bufs.contains(&scratch.as_ptr()));
        assert_eq!((staging.as_ptr(), runs.as_ptr(), layer_ranges.as_ptr()), other_ptrs);
    }

    #[test]
    fn buffer_size_truncation_happens_in_submission_order_before_sort() {
        let reg = efeengine_shaders::ShaderRegistry::default();
        let src = "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";
        let a = reg
            .register(
                "t",
                efeengine_shaders::ShaderDesc {
                    name: "a".into(),
                    kind: ShaderKind::Sprite { blend: SpriteBlend::Alpha },
                    wgsl: Arc::from(src),
                    vertex: None,
                    fragment: Some("fs_main".into()),
                    compute: None,
                    params: Vec::new(),
                },
            )
            .unwrap();
        let mut s1 = vec![staged(10, a, 1.0), staged(-5, a, 2.0), staged(-100, a, 3.0)];
        let mut s2 = vec![staged(-100, a, 1.0), staged(50, a, 2.0), staged(100, a, 3.0)];
        s1.truncate(2);
        s2.truncate(2);
        let (mut order, mut scratch, mut staging, mut runs, mut layer_ranges, mut layers) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        pack_layered_runs(&s1, &mut order, &mut scratch, &mut staging, &mut runs, &mut layer_ranges, &mut layers);
        let kept1: Vec<f32> = staging.iter().map(|g| g.rect[0]).collect();
        assert_eq!(kept1, vec![2.0, 1.0]);
        layers.clear();
        pack_layered_runs(&s2, &mut order, &mut scratch, &mut staging, &mut runs, &mut layer_ranges, &mut layers);
        let kept2: Vec<f32> = staging.iter().map(|g| g.rect[0]).collect();
        assert_eq!(kept2, vec![1.0, 2.0]);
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

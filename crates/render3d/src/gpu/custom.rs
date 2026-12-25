//! Custom shader modules, pipelines, error-scoped non-blocking compilation, and per-shader
//! parameter uniform regions (design sections 3, 6, 7 and 9).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

use efeengine_core::bytemuck;
use efeengine_core::prelude::global_warn;
use efeengine_core::wgpu;

use super::pipelines::{
    FULLSCREEN_WGSL, Pipelines, color_target, forward_depth, forward_primitive, group_layout, pipeline_layout, static_vertex_buffers,
    uniform_entry,
};
use super::post::SCENE_COLOR_FORMAT;
use crate::contract::{CullMode, DEPTH_FORMAT, PipelineKey};
use crate::shader::{MAX_ERROR_BYTES, ShaderDraw, ShaderFrame, ShaderId, ShaderParams, ShaderReporter, ShaderStatus, TrustLevel};

const PARAMS_SIZE: u64 = size_of::<ShaderParams>() as u64;

type ScopeFuture = Pin<Box<dyn Future<Output = Option<wgpu::Error>>>>;
type InfoFuture = Pin<Box<dyn Future<Output = wgpu::CompilationInfo>>>;

/// One material pipeline variant requested by a static batch in the current frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct MaterialRequest {
    pub(super) id: ShaderId,
    pub(super) color: wgpu::TextureFormat,
    pub(super) cull: CullMode,
    pub(super) mirrored: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct EffectKey {
    id: ShaderId,
    revision: u64,
    format: wgpu::TextureFormat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct MaterialKey {
    id: ShaderId,
    revision: u64,
    color: wgpu::TextureFormat,
    cull: CullMode,
    mirrored: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum VariantKey {
    Effect(EffectKey),
    Material(MaterialKey),
}

impl VariantKey {
    fn id(self) -> ShaderId {
        match self {
            VariantKey::Effect(k) => k.id,
            VariantKey::Material(k) => k.id,
        }
    }

    fn revision(self) -> u64 {
        match self {
            VariantKey::Effect(k) => k.revision,
            VariantKey::Material(k) => k.revision,
        }
    }
}

struct CachedModule {
    revision: u64,
    reporter: Option<ShaderReporter>,
    module: wgpu::ShaderModule,
}

struct PendingJob {
    key: VariantKey,
    reporter: Option<ShaderReporter>,
    module: wgpu::ShaderModule,
    store_module: bool,
    pipeline: wgpu::RenderPipeline,
    validation: Option<ScopeFuture>,
    oom: Option<ScopeFuture>,
    internal: Option<ScopeFuture>,
    info: Option<InfoFuture>,
    errors: Vec<String>,
}

/// Lazily created shared wgpu layouts and engine fullscreen vertex module.
struct SharedResources {
    fullscreen: wgpu::ShaderModule,
    effect_layout: wgpu::BindGroupLayout,
    effect_pipeline_layout: wgpu::PipelineLayout,
    effect_sampler: wgpu::Sampler,
    params_layout: wgpu::BindGroupLayout,
    material_pipeline_layout: wgpu::PipelineLayout,
}

impl SharedResources {
    fn new(device: &wgpu::Device, pipelines: &Pipelines) -> Self {
        let fullscreen = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("render3d fullscreen"),
            source: wgpu::ShaderSource::Wgsl(FULLSCREEN_WGSL.into()),
        });
        let tex_entry = |binding, sample_type| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let effect_layout = group_layout(
            device,
            "render3d effect",
            &[
                tex_entry(0, wgpu::TextureSampleType::Float { filterable: true }),
                tex_entry(1, wgpu::TextureSampleType::Float { filterable: false }),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                uniform_entry(3, wgpu::ShaderStages::FRAGMENT, size_of::<ShaderParams>()),
            ],
        );
        let effect_pipeline_layout = pipeline_layout(device, &[&pipelines.view_layout, &effect_layout]);
        let effect_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("render3d effect"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..wgpu::SamplerDescriptor::default()
        });
        let params_layout = group_layout(
            device,
            "render3d shader params",
            &[uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT, size_of::<ShaderParams>())],
        );
        let material_pipeline_layout = pipeline_layout(device, &[&pipelines.view_layout, &pipelines.material_layout, &params_layout]);
        Self { fullscreen, effect_layout, effect_pipeline_layout, effect_sampler, params_layout, material_pipeline_layout }
    }
}

struct ParamSlot {
    slot: u32,
    written: Option<(u64, ShaderParams)>,
    material_group: Option<(u64, u64, wgpu::BindGroup)>,
}

/// Manages custom effect and material compilation, caching, and parameter uniforms for one device.
#[derive(Default)]
pub(super) struct CustomShaders {
    shared: Option<SharedResources>,
    modules: BTreeMap<ShaderId, CachedModule>,
    effect_pipelines: HashMap<EffectKey, wgpu::RenderPipeline>,
    material_pipelines: HashMap<MaterialKey, wgpu::RenderPipeline>,
    pending: Vec<PendingJob>,
    /// `(id, failed_revision)` — never retried until revision changes or a new id is registered.
    failed: BTreeMap<ShaderId, (u64, Option<ShaderReporter>)>,
    /// `(id, revision)` latch for skinned-mesh fallback warnings.
    warned_skinned: BTreeSet<(ShaderId, u64)>,
    /// One-shot latch when the parameter buffer exceeds the GPU budget.
    warned_param_budget: bool,
    /// Distinct uniform region per active shader id.
    param_slots: BTreeMap<ShaderId, ParamSlot>,
    param_buffer: Option<wgpu::Buffer>,
    param_buffer_gen: u64,
    param_stride: u64,
    /// Rate-limit tracking for untrusted compilations (at most one per frame).
    last_frame: Option<u64>,
    windows_this_frame: BTreeSet<u32>,
    untrusted_started_this_frame: bool,
}

impl CustomShaders {
    pub(super) fn pipeline_count(&self) -> usize {
        self.effect_pipelines.len() + self.material_pipelines.len()
    }

    pub(super) fn param_bytes(&self) -> u64 {
        self.param_buffer.as_ref().map_or(0, wgpu::Buffer::size)
    }

    pub(super) fn effect_layout(&self) -> Option<&wgpu::BindGroupLayout> {
        self.shared.as_ref().map(|s| &s.effect_layout)
    }

    pub(super) fn effect_sampler(&self) -> Option<&wgpu::Sampler> {
        self.shared.as_ref().map(|s| &s.effect_sampler)
    }

    pub(super) fn param_buffer(&self) -> Option<(u64, &wgpu::Buffer)> {
        self.param_buffer.as_ref().map(|b| (self.param_buffer_gen, b))
    }

    pub(super) fn param_offset(&self, id: ShaderId) -> Option<u64> {
        self.param_slots.get(&id).map(|s| u64::from(s.slot) * self.param_stride)
    }

    pub(super) fn effect_pipeline(&self, draw: &ShaderDraw, format: wgpu::TextureFormat) -> Option<&wgpu::RenderPipeline> {
        self.effect_pipelines.get(&EffectKey { id: draw.id, revision: draw.revision, format })
    }

    pub(super) fn material_pipeline(&self, draw: &ShaderDraw, key: PipelineKey) -> Option<&wgpu::RenderPipeline> {
        self.material_pipelines.get(&MaterialKey {
            id: draw.id,
            revision: draw.revision,
            color: key.color,
            cull: key.cull,
            mirrored: key.mirrored,
        })
    }

    pub(super) fn material_group(&self, id: ShaderId) -> Option<&wgpu::BindGroup> {
        self.param_slots.get(&id).and_then(|s| s.material_group.as_ref()).map(|(_, _, g)| g)
    }

    /// Returns the ordered slice indices (into `shaders.effects`) of effects ready to execute for
    /// `surface_format`: non-final entries use `SCENE_COLOR_FORMAT`, the final entry uses `surface_format`.
    pub(super) fn ready_effects(&self, shaders: &ShaderFrame, surface_format: wgpu::TextureFormat) -> Vec<usize> {
        let candidates: Vec<usize> = shaders
            .effects
            .iter()
            .enumerate()
            .filter(|(_, d)| self.failed.get(&d.id).is_none_or(|&(rev, _)| rev != d.revision))
            .filter(|(_, d)| self.modules.get(&d.id).is_some_and(|m| m.revision == d.revision))
            .map(|(i, _)| i)
            .collect();
        if candidates.is_empty() {
            return Vec::new();
        }
        let all_ready = candidates.iter().enumerate().all(|(pos, &idx)| {
            let draw = &shaders.effects[idx];
            let fmt = if pos + 1 == candidates.len() { surface_format } else { SCENE_COLOR_FORMAT };
            self.effect_pipelines.contains_key(&EffectKey { id: draw.id, revision: draw.revision, format: fmt })
        });
        if all_ready {
            return candidates;
        }
        // Keep an already-ready single effect running while additional effects finish compiling.
        for idx in candidates {
            let draw = &shaders.effects[idx];
            if self.effect_pipelines.contains_key(&EffectKey { id: draw.id, revision: draw.revision, format: surface_format }) {
                return vec![idx];
            }
        }
        Vec::new()
    }

    pub(super) fn warn_skinned_material(&mut self, id: ShaderId, revision: u64) {
        if self.warned_skinned.insert((id, revision)) {
            global_warn(&format!(
                "render3d: custom material shader {id} (rev {revision}) is not supported on skinned meshes; falling back to the built-in material"
            ));
        }
    }

    /// Poll completed compilations, purge entries removed from their registry or superseded by a
    /// new revision, and purge pipeline variants whose window surface format is no longer live.
    pub(super) fn poll_and_purge(&mut self, shaders: &ShaderFrame, live_formats: &HashSet<wgpu::TextureFormat>) {
        self.poll_pending();

        let snapshot_ids: BTreeMap<ShaderId, u64> =
            shaders.effects.iter().chain(shaders.materials.values()).map(|d| (d.id, d.revision)).collect();
        let keep_entry = |id: ShaderId, rev: u64, reporter: Option<&ShaderReporter>| match reporter {
            Some(r) => r.is_live(id, rev),
            None => snapshot_ids.get(&id) == Some(&rev),
        };

        self.pending.retain(|job| keep_entry(job.key.id(), job.key.revision(), job.reporter.as_ref()));
        self.failed.retain(|&id, (rev, reporter)| keep_entry(id, *rev, reporter.as_ref()));
        self.modules.retain(|&id, m| keep_entry(id, m.revision, m.reporter.as_ref()));

        let modules = &self.modules;
        let module_matches = |id: ShaderId, rev: u64| modules.get(&id).is_some_and(|m| m.revision == rev);
        self.effect_pipelines.retain(|k, _| module_matches(k.id, k.revision));
        self.material_pipelines.retain(|k, _| module_matches(k.id, k.revision));
        self.warned_skinned.retain(|&(id, rev)| module_matches(id, rev) || snapshot_ids.get(&id) == Some(&rev));

        // Purge formats that belong to no live window (keep SCENE_COLOR_FORMAT while shaders exist).
        let keep_scene = !shaders.effects.is_empty() || !shaders.materials.is_empty();
        let keep_format = |fmt: wgpu::TextureFormat| live_formats.contains(&fmt) || (keep_scene && fmt == SCENE_COLOR_FORMAT);
        if !live_formats.is_empty() {
            self.effect_pipelines.retain(|k, _| keep_format(k.format));
            self.material_pipelines.retain(|k, _| keep_format(k.color));
        }

        self.param_slots.retain(|id, _| snapshot_ids.contains_key(id));
        if self.param_slots.is_empty() && shaders.effects.is_empty() && shaders.materials.is_empty() {
            self.param_buffer = None;
            self.warned_param_budget = false;
        }
    }

    /// Start needed compilations (at most one untrusted compilation per frame) and poll once
    /// without blocking so synchronous native backends finish right away.
    pub(super) fn reconcile(
        &mut self,
        device: &wgpu::Device,
        pipelines: &Pipelines,
        frame: u64,
        window: u32,
        shaders: &ShaderFrame,
        surface_format: wgpu::TextureFormat,
        material_color_format: wgpu::TextureFormat,
        material_requests: &[MaterialRequest],
    ) {
        if shaders.effects.is_empty() && shaders.materials.is_empty() {
            return;
        }
        if self.last_frame != Some(frame) || self.windows_this_frame.contains(&window) {
            self.last_frame = Some(frame);
            self.windows_this_frame.clear();
            self.untrusted_started_this_frame = false;
        }
        self.windows_this_frame.insert(window);

        let shared = self.shared.get_or_insert_with(|| SharedResources::new(device, pipelines));
        let _ = shared;

        // 1. Effects: non-final need SCENE_COLOR_FORMAT, final needs surface_format.
        let effect_count = shaders.effects.len();
        for (idx, draw) in shaders.effects.iter().enumerate() {
            let format = if idx + 1 == effect_count { surface_format } else { SCENE_COLOR_FORMAT };
            let key = VariantKey::Effect(EffectKey { id: draw.id, revision: draw.revision, format });
            self.maybe_start(device, pipelines, shaders.reporter.clone(), draw, key);
        }

        // 2. Materials: requested batch variants first, then a default variant so unused enabled
        // materials still compile and report Ready/Pipeline.
        for req in material_requests {
            if let Some(draw) = shaders.materials.values().find(|d| d.id == req.id) {
                let key = VariantKey::Material(MaterialKey {
                    id: draw.id,
                    revision: draw.revision,
                    color: req.color,
                    cull: req.cull,
                    mirrored: req.mirrored,
                });
                self.maybe_start(device, pipelines, shaders.reporter.clone(), draw, key);
            }
        }
        for draw in shaders.materials.values() {
            if self.has_any_material_variant(draw.id, draw.revision) || self.has_pending_for(draw.id) {
                continue;
            }
            let key = VariantKey::Material(MaterialKey {
                id: draw.id,
                revision: draw.revision,
                color: material_color_format,
                cull: CullMode::Back,
                mirrored: false,
            });
            self.maybe_start(device, pipelines, shaders.reporter.clone(), draw, key);
        }

        // Non-blocking poll so native `wgpu_core` completes immediately while wasm WebGPU stays pending.
        self.poll_pending();
    }

    fn has_any_material_variant(&self, id: ShaderId, revision: u64) -> bool {
        self.material_pipelines.keys().any(|k| k.id == id && k.revision == revision)
    }

    fn has_pending_for(&self, id: ShaderId) -> bool {
        self.pending.iter().any(|j| j.key.id() == id)
    }

    fn maybe_start(
        &mut self,
        device: &wgpu::Device,
        pipelines: &Pipelines,
        reporter: Option<ShaderReporter>,
        draw: &ShaderDraw,
        key: VariantKey,
    ) {
        if self.failed.get(&draw.id).is_some_and(|&(rev, _)| rev == draw.revision) {
            return;
        }
        let already_built = match key {
            VariantKey::Effect(k) => self.effect_pipelines.contains_key(&k),
            VariantKey::Material(k) => self.material_pipelines.contains_key(&k),
        };
        if already_built || self.has_pending_for(draw.id) {
            return;
        }
        let untrusted = draw.source.trust == TrustLevel::Untrusted;
        if untrusted && self.untrusted_started_this_frame {
            return;
        }
        let Some(shared) = self.shared.as_ref() else { return };
        let existing_module = self.modules.get(&draw.id).filter(|m| m.revision == draw.revision).map(|m| m.module.clone());
        let job = create_with_scopes(device, pipelines, shared, reporter, draw, key, existing_module);
        self.pending.push(job);
        if untrusted {
            self.untrusted_started_this_frame = true;
        }
    }

    fn poll_pending(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        for mut job in pending {
            if let Some(ref mut f) = job.validation
                && let Poll::Ready(res) = poll_future(f)
            {
                if let Some(err) = res {
                    job.errors.push(err.to_string());
                }
                job.validation = None;
            }
            if let Some(ref mut f) = job.oom
                && let Poll::Ready(res) = poll_future(f)
            {
                if let Some(err) = res {
                    job.errors.push(err.to_string());
                }
                job.oom = None;
            }
            if let Some(ref mut f) = job.internal
                && let Poll::Ready(res) = poll_future(f)
            {
                if let Some(err) = res {
                    job.errors.push(err.to_string());
                }
                job.internal = None;
            }
            if let Some(ref mut f) = job.info
                && let Poll::Ready(info) = poll_future(f)
            {
                for msg in info.messages {
                    if msg.message_type == wgpu::CompilationMessageType::Error {
                        job.errors.push(msg.message);
                    }
                }
                job.info = None;
            }

            let done = job.validation.is_none() && job.oom.is_none() && job.internal.is_none() && job.info.is_none();
            if !done {
                self.pending.push(job);
                continue;
            }
            self.finish_job(job);
        }
    }

    fn finish_job(&mut self, job: PendingJob) {
        let id = job.key.id();
        let revision = job.key.revision();
        if let Some(ref reporter) = job.reporter
            && !reporter.is_live(id, revision)
        {
            return;
        }

        if !job.errors.is_empty() {
            let joined = job.errors.join("; ");
            let bounded = truncate_utf8(&joined, MAX_ERROR_BYTES);
            global_warn(&format!("render3d: custom shader {id} (rev {revision}) pipeline failed: {bounded}"));
            self.modules.remove(&id);
            self.effect_pipelines.retain(|k, _| k.id != id);
            self.material_pipelines.retain(|k, _| k.id != id);
            self.failed.insert(id, (revision, job.reporter.clone()));
            if let Some(ref reporter) = job.reporter {
                reporter.report_status(id, revision, ShaderStatus::Pipeline);
            }
            return;
        }

        if job.store_module || !self.modules.contains_key(&id) {
            self.modules.insert(id, CachedModule { revision, reporter: job.reporter.clone(), module: job.module });
        }
        match job.key {
            VariantKey::Effect(k) => {
                self.effect_pipelines.insert(k, job.pipeline);
            }
            VariantKey::Material(k) => {
                self.material_pipelines.insert(k, job.pipeline);
            }
        }
        if let Some(ref reporter) = job.reporter {
            reporter.report_status(id, revision, ShaderStatus::Ready);
        }
    }

    /// Bytes required to hold one aligned uniform region per active shader id.
    pub(super) fn needed_param_bytes(&mut self, device: &wgpu::Device, shaders: &ShaderFrame) -> u64 {
        let count = self.active_shader_count(shaders);
        if count == 0 {
            return 0;
        }
        let stride = self.ensure_stride(device);
        let needed = count as u64 * stride;
        let had = self.param_bytes();
        if needed <= had {
            had
        } else {
            let grown = (had * 2).max(needed).max(stride);
            grown.min(device.limits().max_buffer_size)
        }
    }

    /// Drop the parameter buffer when it cannot fit within the GPU budget.
    pub(super) fn drop_params_for_budget(&mut self, needed: u64, limit: u64) {
        self.param_buffer = None;
        self.param_slots.clear();
        if !self.warned_param_budget {
            self.warned_param_budget = true;
            global_warn(&format!("render3d: shader parameter buffer ({needed} bytes) exceeds GPU budget ({limit} bytes); using fallbacks"));
        }
    }

    /// Assign a distinct uniform slot per active shader, write changed params, and ensure material
    /// group-2 bind groups match the current buffer generation and offset.
    pub(super) fn upload_params(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, shaders: &ShaderFrame) {
        let active: Vec<&ShaderDraw> = shaders.effects.iter().chain(shaders.materials.values()).collect();
        if active.is_empty() {
            self.param_slots.clear();
            self.param_buffer = None;
            self.warned_param_budget = false;
            return;
        }
        let stride = self.ensure_stride(device);
        let active_ids: BTreeSet<ShaderId> = active.iter().map(|d| d.id).collect();
        self.param_slots.retain(|id, _| active_ids.contains(id));

        // Compact slots when stale ids leave gaps past the active count.
        let need_compact = self.param_slots.values().any(|s| s.slot as usize >= active.len());
        if need_compact {
            for (slot, entry) in self.param_slots.values_mut().enumerate() {
                entry.slot = slot as u32;
                entry.written = None;
                entry.material_group = None;
            }
        }
        let mut used: BTreeSet<u32> = self.param_slots.values().map(|s| s.slot).collect();
        let mut next_free = 0u32;
        for draw in &active {
            self.param_slots.entry(draw.id).or_insert_with(|| {
                while used.contains(&next_free) {
                    next_free += 1;
                }
                used.insert(next_free);
                ParamSlot { slot: next_free, written: None, material_group: None }
            });
        }

        let needed = active.len() as u64 * stride;
        let had = self.param_bytes();
        if needed > had {
            let size = (had * 2).max(needed).max(stride).min(device.limits().max_buffer_size);
            self.param_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("render3d shader params"),
                size,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.param_buffer_gen = self.param_buffer_gen.wrapping_add(1);
        }
        self.warned_param_budget = false;

        let Some(buffer) = self.param_buffer.as_ref() else { return };
        let buf_gen = self.param_buffer_gen;
        let material_ids: BTreeSet<ShaderId> = shaders.materials.values().map(|d| d.id).collect();
        let params_layout = self.shared.as_ref().map(|s| &s.params_layout);

        for draw in active {
            let Some(slot) = self.param_slots.get_mut(&draw.id) else { continue };
            let offset = u64::from(slot.slot) * stride;
            if slot.written != Some((buf_gen, draw.params)) {
                queue.write_buffer(buffer, offset, bytemuck::bytes_of(&draw.params));
                slot.written = Some((buf_gen, draw.params));
            }
            if material_ids.contains(&draw.id)
                && let Some(layout) = params_layout
                && slot.material_group.as_ref().is_none_or(|&(g, off, _)| g != buf_gen || off != offset)
            {
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("render3d material params"),
                    layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer,
                            offset,
                            size: wgpu::BufferSize::new(PARAMS_SIZE),
                        }),
                    }],
                });
                slot.material_group = Some((buf_gen, offset, group));
            }
        }
    }

    fn active_shader_count(&self, shaders: &ShaderFrame) -> usize {
        let ids: BTreeSet<ShaderId> = shaders.effects.iter().chain(shaders.materials.values()).map(|d| d.id).collect();
        ids.len()
    }

    fn ensure_stride(&mut self, device: &wgpu::Device) -> u64 {
        if self.param_stride == 0 {
            let align = u64::from(device.limits().min_uniform_buffer_offset_alignment.max(16));
            self.param_stride = PARAMS_SIZE.next_multiple_of(align);
        }
        self.param_stride
    }
}

fn create_with_scopes(
    device: &wgpu::Device,
    pipelines: &Pipelines,
    shared: &SharedResources,
    reporter: Option<ShaderReporter>,
    draw: &ShaderDraw,
    key: VariantKey,
    existing_module: Option<wgpu::ShaderModule>,
) -> PendingJob {
    // Capture internal, allocation and validation errors; pop immediately in reverse order.
    let s_internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let s_oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let s_validation = device.push_error_scope(wgpu::ErrorFilter::Validation);

    let store_module = existing_module.is_none();
    let module = existing_module.unwrap_or_else(|| {
        // Safe create_shader_module only (checked shader runtime settings in wgpu 30).
        device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("render3d custom shader"),
            source: wgpu::ShaderSource::Wgsl(draw.source.wgsl.as_ref().into()),
        })
    });

    let pipeline = match key {
        VariantKey::Effect(k) => {
            let fs_entry = draw.source.fragment.as_deref().unwrap_or("fs_main");
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("render3d custom effect"),
                layout: Some(&shared.effect_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shared.fullscreen,
                    entry_point: Some("vs_fullscreen"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fs_entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(color_target(k.format))],
                }),
                multiview_mask: None,
                cache: None,
            })
        }
        VariantKey::Material(k) => {
            let buffers = static_vertex_buffers();
            let (vs_module, vs_entry) = match draw.source.vertex.as_deref() {
                Some(entry) => (&module, entry),
                None => (&pipelines.forward, "vs_main"),
            };
            let fs_entry = draw.source.fragment.as_deref().unwrap_or("fs_main");
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("render3d custom material"),
                layout: Some(&shared.material_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: vs_module,
                    entry_point: Some(vs_entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &buffers,
                },
                primitive: forward_primitive(k.cull, k.mirrored),
                depth_stencil: Some(forward_depth(DEPTH_FORMAT)),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fs_entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(color_target(k.color))],
                }),
                multiview_mask: None,
                cache: None,
            })
        }
    };

    let f_validation = s_validation.pop();
    let f_oom = s_oom.pop();
    let f_internal = s_internal.pop();
    let info = store_module.then(|| Box::pin(module.get_compilation_info()) as InfoFuture);

    PendingJob {
        key,
        reporter,
        module,
        store_module,
        pipeline,
        validation: Some(Box::pin(f_validation)),
        oom: Some(Box::pin(f_oom)),
        internal: Some(Box::pin(f_internal)),
        info,
        errors: Vec::new(),
    }
}

fn poll_future<T>(fut: &mut Pin<Box<dyn Future<Output = T>>>) -> Poll<T> {
    let mut cx = Context::from_waker(Waker::noop());
    fut.as_mut().poll(&mut cx)
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    const ELLIPSIS: &str = "...";
    if max_bytes <= ELLIPSIS.len() {
        let mut end = max_bytes;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        return text[..end].to_owned();
    }
    let mut end = max_bytes - ELLIPSIS.len();
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + ELLIPSIS.len());
    out.push_str(&text[..end]);
    out.push_str(ELLIPSIS);
    out
}

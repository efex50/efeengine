//! Trusted vertex stage, instance layout, blend states and error-scoped sprite pipeline cache.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use efeengine_core::bytemuck::{Pod, Zeroable};
use efeengine_core::prelude::global_warn;
use efeengine_core::wgpu;
use efeengine_shaders::scopes::{ErrorScopes, ScopedCompilation, create_shader_module, format_errors};
use efeengine_shaders::shader::{MAX_ERROR_BYTES, MAX_SPRITE_TEXTURES, ShaderReporter};
use efeengine_shaders::{ShaderDraw, ShaderId, ShaderKind, ShaderParams, ShaderStatus, SpriteBlend, SpriteFilter, SpriteWrap};

use crate::limits::{CAMERA_BYTES, MAX_CACHED_VARIANTS_PER_SHADER, MAX_IN_FLIGHT_PIPELINE_JOBS, MAX_NEW_PIPELINE_JOBS_PER_FRAME};

/// Trusted vertex stage source paired with untrusted fragment-only sprite shaders.
pub(crate) const TRUSTED_VERTEX_WGSL: &str = include_str!("sprite.wgsl");

/// Size in bytes of the shared fragment `Params` uniform region (`16 * vec4<f32>`).
pub(crate) const PARAMS_SIZE: u64 = size_of::<ShaderParams>() as u64;

/// Per-instance vertex layout matching `Instance` in `sprite.wgsl` (72 bytes, offsets `0, 16, 24, 40, 56`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub(crate) struct InstanceGpu {
    pub(crate) rect: [f32; 4],
    pub(crate) rotation: [f32; 2],
    pub(crate) color: [f32; 4],
    pub(crate) data0: [f32; 4],
    pub(crate) data1: [f32; 4],
}

/// Stride in bytes of [`InstanceGpu`].
pub(crate) const INSTANCE_BYTES: u64 = size_of::<InstanceGpu>() as u64;

/// Vertex attribute descriptors matching `Instance` in `sprite.wgsl`.
pub(crate) const INSTANCE_ATTRS: [wgpu::VertexAttribute; 5] = wgpu::vertex_attr_array![
    0 => Float32x4,
    1 => Float32x2,
    2 => Float32x4,
    3 => Float32x4,
    4 => Float32x4,
];

/// Cache key for one compiled sprite render pipeline variant.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) struct PipelineKey {
    pub(crate) device_epoch: u64,
    pub(crate) id: ShaderId,
    pub(crate) revision: u64,
    pub(crate) format: wgpu::TextureFormat,
    pub(crate) blend: SpriteBlend,
}

/// Index into [`SharedResources::samplers`] for a `(filter, wrap)` pair.
pub(crate) const fn sampler_index(filter: SpriteFilter, wrap: SpriteWrap) -> u8 {
    match (filter, wrap) {
        (SpriteFilter::Nearest, SpriteWrap::Clamp) => 0,
        (SpriteFilter::Linear, SpriteWrap::Clamp) => 1,
        (SpriteFilter::Nearest, SpriteWrap::Repeat) => 2,
        (SpriteFilter::Linear, SpriteWrap::Repeat) => 3,
    }
}

/// Shared layouts, samplers, trusted vertex module and camera uniform buffer owned per device.
pub(crate) struct SharedResources {
    pub(crate) vertex_module: wgpu::ShaderModule,
    pub(crate) params_layout: wgpu::BindGroupLayout,
    pub(crate) textures_layout: wgpu::BindGroupLayout,
    pub(crate) pipeline_layout: wgpu::PipelineLayout,
    pub(crate) pipeline_layout_textured: wgpu::PipelineLayout,
    /// `[nearest/clamp, linear/clamp, nearest/repeat, linear/repeat]`.
    pub(crate) samplers: [wgpu::Sampler; 4],
    pub(crate) camera_buffer: wgpu::Buffer,
    pub(crate) camera_bind_group: wgpu::BindGroup,
}

impl SharedResources {
    /// Create all shared sprite-shader GPU resources inside nested error scopes.
    pub(crate) fn create_scoped(device: &wgpu::Device) -> (Self, ScopedCompilation) {
        let scopes = ErrorScopes::push(device);

        let vertex_module = create_shader_module(device, "sprite-shaders trusted vertex", TRUSTED_VERTEX_WGSL);
        let camera_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sprite-shaders camera layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(CAMERA_BYTES),
                },
                count: None,
            }],
        });
        let params_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sprite-shaders params layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(PARAMS_SIZE),
                },
                count: None,
            }],
        });
        let mut tex_entries = Vec::with_capacity(MAX_SPRITE_TEXTURES * 2);
        for slot in 0..MAX_SPRITE_TEXTURES {
            let b = (slot * 2) as u32;
            tex_entries.push(wgpu::BindGroupLayoutEntry {
                binding: b,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            });
            tex_entries.push(wgpu::BindGroupLayoutEntry {
                binding: b + 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            });
        }
        let textures_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sprite-shaders textures layout"),
            entries: &tex_entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sprite-shaders pipeline layout"),
            bind_group_layouts: &[Some(&camera_layout), Some(&params_layout)],
            immediate_size: 0,
        });
        let pipeline_layout_textured = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sprite-shaders textured pipeline layout"),
            bind_group_layouts: &[Some(&camera_layout), Some(&params_layout), Some(&textures_layout)],
            immediate_size: 0,
        });
        let make_sampler = |filter: wgpu::FilterMode, wrap: wgpu::AddressMode, label: &str| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some(label),
                address_mode_u: wrap,
                address_mode_v: wrap,
                mag_filter: filter,
                min_filter: filter,
                ..Default::default()
            })
        };
        let samplers = [
            make_sampler(wgpu::FilterMode::Nearest, wgpu::AddressMode::ClampToEdge, "sprite-shaders nearest clamp"),
            make_sampler(wgpu::FilterMode::Linear, wgpu::AddressMode::ClampToEdge, "sprite-shaders linear clamp"),
            make_sampler(wgpu::FilterMode::Nearest, wgpu::AddressMode::Repeat, "sprite-shaders nearest repeat"),
            make_sampler(wgpu::FilterMode::Linear, wgpu::AddressMode::Repeat, "sprite-shaders linear repeat"),
        ];
        let camera_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sprite-shaders camera"),
            size: CAMERA_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let camera_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sprite-shaders camera"),
            layout: &camera_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: camera_buffer.as_entire_binding() }],
        });

        let compilation = scopes.pop(Some(&vertex_module));
        let resources = Self {
            vertex_module,
            params_layout,
            textures_layout,
            pipeline_layout,
            pipeline_layout_textured,
            samplers,
            camera_buffer,
            camera_bind_group,
        };
        (resources, compilation)
    }
}

struct CachedModule {
    revision: u64,
    reporter: ShaderReporter,
    module: wgpu::ShaderModule,
}

struct PendingJob {
    key: PipelineKey,
    reporter: ShaderReporter,
    module: wgpu::ShaderModule,
    store_module: bool,
    pipeline: wgpu::RenderPipeline,
    compilation: ScopedCompilation,
}

/// Manages asynchronous error-scoped sprite shader module and render pipeline compilation.
pub(crate) struct SpritePipelines {
    device_epoch: u64,
    modules: BTreeMap<ShaderId, CachedModule>,
    pipelines: HashMap<PipelineKey, wgpu::RenderPipeline>,
    pending: Vec<PendingJob>,
    /// Live `(id, revision)` pairs latched as failed so they are never retried.
    failed: BTreeMap<ShaderId, (u64, ShaderReporter)>,
    warned_variant_cap: BTreeSet<(ShaderId, u64)>,
    jobs_started_this_frame: usize,
    last_started_id: Option<ShaderId>,
}

impl SpritePipelines {
    pub(crate) fn new(device_epoch: u64) -> Self {
        Self {
            device_epoch,
            modules: BTreeMap::new(),
            pipelines: HashMap::new(),
            pending: Vec::new(),
            failed: BTreeMap::new(),
            warned_variant_cap: BTreeSet::new(),
            jobs_started_this_frame: 0,
            last_started_id: None,
        }
    }

    pub(crate) fn device_epoch(&self) -> u64 {
        self.device_epoch
    }

    pub(crate) fn pipeline_count(&self) -> usize {
        self.pipelines.len()
    }

    pub(crate) fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub(crate) fn failed_count(&self) -> usize {
        self.failed.len()
    }

    pub(crate) fn get(&self, key: PipelineKey) -> Option<&wgpu::RenderPipeline> {
        self.pipelines.get(&key)
    }

    pub(crate) fn begin_frame(&mut self) {
        self.jobs_started_this_frame = 0;
    }

    /// Poll all in-flight jobs and purge entries whose `(id, revision)` is no longer live in the registry.
    pub(crate) fn poll_and_purge(&mut self) {
        self.poll_pending();

        self.pending.retain(|job| job.reporter.is_live(job.key.id, job.key.revision));
        self.failed.retain(|&id, (rev, reporter)| reporter.is_live(id, *rev));
        self.modules.retain(|&id, module| module.reporter.is_live(id, module.revision));

        let modules = &self.modules;
        let failed = &self.failed;
        self.pipelines.retain(|k, _| {
            k.device_epoch == self.device_epoch
                && modules.get(&k.id).is_some_and(|m| m.revision == k.revision)
                && failed.get(&k.id).is_none_or(|&(rev, _)| rev != k.revision)
        });
        self.warned_variant_cap.retain(|&(id, rev)| {
            modules.get(&id).is_some_and(|m| m.revision == rev) || self.pending.iter().any(|j| j.key.id == id && j.key.revision == rev)
        });
    }

    /// Schedule up to the per-frame and in-flight compilation budgets across `active` shaders
    /// using round-robin selection, then poll once without blocking.
    pub(crate) fn reconcile(
        &mut self,
        device: &wgpu::Device,
        shared: &SharedResources,
        reporter: &ShaderReporter,
        active: &BTreeMap<ShaderId, ShaderDraw>,
        current_format: wgpu::TextureFormat,
        format_last_frame: &HashMap<wgpu::TextureFormat, u64>,
        current_frame: u64,
    ) {
        if active.is_empty()
            || self.jobs_started_this_frame >= MAX_NEW_PIPELINE_JOBS_PER_FRAME
            || self.pending.len() >= MAX_IN_FLIGHT_PIPELINE_JOBS
        {
            return;
        }

        // Check the rendering window's format first, then any other known window formats.
        let mut formats = Vec::with_capacity(format_last_frame.len() + 1);
        formats.push(current_format);
        for &fmt in format_last_frame.keys() {
            if fmt != current_format {
                formats.push(fmt);
            }
        }

        let ordered_ids = round_robin_ids(active, self.last_started_id);
        let mut started_any = false;

        for id in ordered_ids {
            if self.jobs_started_this_frame >= MAX_NEW_PIPELINE_JOBS_PER_FRAME || self.pending.len() >= MAX_IN_FLIGHT_PIPELINE_JOBS {
                break;
            }
            let Some(draw) = active.get(&id) else { continue };
            let ShaderKind::Sprite { blend } = draw.source.kind else { continue };
            if self.failed.get(&id).is_some_and(|&(rev, _)| rev == draw.revision) {
                continue;
            }
            if !reporter.is_live(id, draw.revision) || self.has_pending_for(id) {
                continue;
            }
            let Some(format) = formats.iter().copied().find(|&fmt| {
                let key = PipelineKey { device_epoch: self.device_epoch, id, revision: draw.revision, format: fmt, blend };
                !self.pipelines.contains_key(&key)
            }) else {
                continue;
            };
            if !self.ensure_variant_slot(id, draw.revision, current_format, format_last_frame, current_frame) {
                continue;
            }

            let key = PipelineKey { device_epoch: self.device_epoch, id, revision: draw.revision, format, blend };
            let existing_module = self.modules.get(&id).filter(|m| m.revision == draw.revision).map(|m| m.module.clone());
            let job = create_pipeline_with_scopes(device, shared, reporter.clone(), draw, key, existing_module);
            self.pending.push(job);
            self.jobs_started_this_frame += 1;
            self.last_started_id = Some(id);
            started_any = true;
        }

        // Non-blocking poll lets synchronous native backends report Ready/Pipeline immediately.
        if started_any {
            self.poll_pending();
        }
    }

    fn has_pending_for(&self, id: ShaderId) -> bool {
        self.pending.iter().any(|job| job.key.id == id)
    }

    /// Ensure space for one new variant under [`MAX_CACHED_VARIANTS_PER_SHADER`], evicting the
    /// stalest format from an earlier frame if possible.
    fn ensure_variant_slot(
        &mut self,
        id: ShaderId,
        revision: u64,
        current_format: wgpu::TextureFormat,
        format_last_frame: &HashMap<wgpu::TextureFormat, u64>,
        current_frame: u64,
    ) -> bool {
        let count = self.pipelines.keys().filter(|k| k.id == id && k.revision == revision).count();
        if count < MAX_CACHED_VARIANTS_PER_SHADER {
            return true;
        }
        let victim = self
            .pipelines
            .keys()
            .filter(|k| k.id == id && k.revision == revision && k.format != current_format)
            .filter_map(|k| {
                let last = format_last_frame.get(&k.format).copied().unwrap_or(0);
                (last < current_frame).then_some((last, *k))
            })
            .min_by_key(|&(last, _)| last)
            .map(|(_, k)| k);
        if let Some(key) = victim {
            self.pipelines.remove(&key);
            return true;
        }
        if self.warned_variant_cap.insert((id, revision)) {
            global_warn(&format!(
                "sprite-shaders: shader {id} (rev {revision}) reached the {MAX_CACHED_VARIANTS_PER_SHADER}-variant cache limit"
            ));
        }
        false
    }

    fn poll_pending(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        for mut job in pending {
            let Some(errors) = job.compilation.poll() else {
                self.pending.push(job);
                continue;
            };
            self.finish_job(job, errors);
        }
    }

    fn finish_job(&mut self, job: PendingJob, errors: Vec<String>) {
        let id = job.key.id;
        let revision = job.key.revision;
        if job.key.device_epoch != self.device_epoch || !job.reporter.is_live(id, revision) {
            return;
        }
        if !errors.is_empty() {
            let bounded = format_errors(&errors, MAX_ERROR_BYTES);
            global_warn(&format!("sprite-shaders: shader {id} (rev {revision}) pipeline failed: {bounded}"));
            self.modules.remove(&id);
            self.pipelines.retain(|k, _| k.id != id);
            self.failed.insert(id, (revision, job.reporter.clone()));
            job.reporter.report_status(id, revision, ShaderStatus::Pipeline);
            return;
        }
        if job.store_module || !self.modules.contains_key(&id) {
            self.modules.insert(id, CachedModule { revision, reporter: job.reporter.clone(), module: job.module });
        }
        self.pipelines.insert(job.key, job.pipeline);
        job.reporter.report_status(id, revision, ShaderStatus::Ready);
    }
}

fn round_robin_ids(active: &BTreeMap<ShaderId, ShaderDraw>, last_started: Option<ShaderId>) -> Vec<ShaderId> {
    let ids: Vec<ShaderId> = active.keys().copied().collect();
    let Some(last) = last_started else { return ids };
    let start = ids.iter().position(|&id| id > last).unwrap_or(0);
    let mut rotated = Vec::with_capacity(ids.len());
    rotated.extend_from_slice(&ids[start..]);
    rotated.extend_from_slice(&ids[..start]);
    rotated
}

fn blend_state(blend: SpriteBlend) -> wgpu::BlendState {
    let src_dst = match blend {
        SpriteBlend::Alpha => (wgpu::BlendFactor::SrcAlpha, wgpu::BlendFactor::OneMinusSrcAlpha),
        SpriteBlend::Additive => (wgpu::BlendFactor::SrcAlpha, wgpu::BlendFactor::One),
    };
    wgpu::BlendState {
        color: wgpu::BlendComponent { src_factor: src_dst.0, dst_factor: src_dst.1, operation: wgpu::BlendOperation::Add },
        alpha: wgpu::BlendComponent::OVER,
    }
}

fn create_pipeline_with_scopes(
    device: &wgpu::Device,
    shared: &SharedResources,
    reporter: ShaderReporter,
    draw: &ShaderDraw,
    key: PipelineKey,
    existing_module: Option<wgpu::ShaderModule>,
) -> PendingJob {
    // Capture internal, OOM and validation errors; pop immediately in reverse order.
    let scopes = ErrorScopes::push(device);

    let store_module = existing_module.is_none();
    let module = existing_module.unwrap_or_else(|| create_shader_module(device, "sprite-shaders fragment", draw.source.wgsl.as_ref()));
    let fs_entry = draw.source.fragment.as_deref().unwrap_or("fs_main");
    let layout = if draw.source.texture_slots != 0 { &shared.pipeline_layout_textured } else { &shared.pipeline_layout };
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("sprite-shaders pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shared.vertex_module,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: INSTANCE_BYTES,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &INSTANCE_ATTRS,
            })],
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some(fs_entry),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: key.format,
                blend: Some(blend_state(key.blend)),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });

    let compilation = scopes.pop(store_module.then_some(&module));
    PendingJob { key, reporter, module, store_module, pipeline, compilation }
}

#[cfg(test)]
mod tests {
    use std::mem::offset_of;

    use super::*;

    #[test]
    fn instance_layout_matches_abi_v1() {
        assert_eq!(INSTANCE_BYTES, 72);
        assert_eq!(offset_of!(InstanceGpu, rect), 0);
        assert_eq!(offset_of!(InstanceGpu, rotation), 16);
        assert_eq!(offset_of!(InstanceGpu, color), 24);
        assert_eq!(offset_of!(InstanceGpu, data0), 40);
        assert_eq!(offset_of!(InstanceGpu, data1), 56);
        assert_eq!(PARAMS_SIZE, 256);
        assert_eq!(INSTANCE_ATTRS.len(), 5);
        assert_eq!(INSTANCE_ATTRS[0].offset, 0);
        assert_eq!(INSTANCE_ATTRS[1].offset, 16);
        assert_eq!(INSTANCE_ATTRS[2].offset, 24);
        assert_eq!(INSTANCE_ATTRS[3].offset, 40);
        assert_eq!(INSTANCE_ATTRS[4].offset, 56);
    }

    #[test]
    fn round_robin_rotates_after_last_started() {
        let mut active = BTreeMap::new();
        // Verify ordering helper using a real registry so ShaderId remains opaque.
        let reg = efeengine_shaders::ShaderRegistry::default();
        let src = "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";
        let desc = |n: &str| efeengine_shaders::ShaderDesc {
            name: n.into(),
            kind: ShaderKind::Sprite { blend: SpriteBlend::Alpha },
            wgsl: std::sync::Arc::from(src),
            vertex: None,
            fragment: Some("fs_main".into()),
            compute: None,
            params: Vec::new(),
            textures: Vec::new(),
        };
        let a = reg.register("t", desc("a")).unwrap();
        let b = reg.register("t", desc("b")).unwrap();
        let c = reg.register("t", desc("c")).unwrap();
        reg.add_capabilities(efeengine_shaders::ShaderCapabilities { scene: false, sprite: true });
        reg.enable(a);
        reg.enable(b);
        reg.enable(c);
        active.extend(reg.sprite_snapshot());

        assert_eq!(round_robin_ids(&active, None), vec![a, b, c]);
        assert_eq!(round_robin_ids(&active, Some(a)), vec![b, c, a]);
        assert_eq!(round_robin_ids(&active, Some(b)), vec![c, a, b]);
        assert_eq!(round_robin_ids(&active, Some(c)), vec![a, b, c]);
    }
}

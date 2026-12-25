//! Per-window intermediate targets (colour A, sampled depth, lazy colour B) and bind groups for
//! full-screen post-processing effects (design section 6).

use std::collections::{BTreeMap, HashSet};

use efeengine_core::prelude::global_warn;
use efeengine_core::wgpu;

use crate::contract::DEPTH_FORMAT;
use crate::shader::ShaderId;

/// Offscreen scene colour format when one or more ready effects run.
pub(super) const SCENE_COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

const BYTES_PER_PIXEL: u64 = 4;

/// Copies `Depth32Float` into `R32Float` on GL/WebGL2 via a `Nearest` non-filtering sampler.
/// wgpu-hal's GLES backend leaves `Depth32Float` with `NEAREST_MIPMAP_LINEAR`, so WebGL2's
/// `texelFetch` without a bound sampler returns 0; `R32Float` gets `NEAREST` explicitly.
const DEPTH_COPY_WGSL: &str = r"
struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VsOut {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    var out: VsOut;
    out.position = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

@group(0) @binding(0) var src_depth: texture_2d<f32>;
@group(0) @binding(1) var src_sampler: sampler;

@fragment
fn fs_main(input: VsOut) -> @location(0) vec4<f32> {
    let d = textureSampleLevel(src_depth, src_sampler, input.uv, 0.0).x;
    return vec4<f32>(d, 0.0, 0.0, 1.0);
}
";

type CachedBindGroup = (u64, u64, u64, wgpu::BindGroup);

struct DepthCopy {
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    pipeline: wgpu::RenderPipeline,
}

impl DepthCopy {
    fn new(device: &wgpu::Device) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("render3d depth copy"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::NonFiltering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("render3d depth copy"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("render3d depth copy"),
            source: wgpu::ShaderSource::Wgsl(DEPTH_COPY_WGSL.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("render3d depth copy"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("render3d depth copy"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::R32Float,
                    blend: None,
                    write_mask: wgpu::ColorWrites::RED,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self { layout, sampler, pipeline }
    }

    fn bind_group(&self, device: &wgpu::Device, depth: &wgpu::TextureView) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("render3d depth copy"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(depth) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        })
    }
}

struct TargetEntry {
    size: (u32, u32),
    format: wgpu::TextureFormat,
    generation: u64,
    color_a: wgpu::TextureView,
    depth: wgpu::TextureView,
    depth_r32f: Option<wgpu::TextureView>,
    depth_copy_group: Option<wgpu::BindGroup>,
    color_b: Option<wgpu::TextureView>,
    bytes: u64,
    /// Keyed by `(effect_id, src_slot)` where `src_slot` is `0` for A and `1` for B.
    /// Value stores `(target_generation, param_buffer_gen, param_offset, bind_group)`.
    bind_groups: BTreeMap<(ShaderId, u8), CachedBindGroup>,
}

/// Manages offscreen attachments keyed by window, size and surface format.
#[derive(Default)]
pub(super) struct PostTargets {
    entries: BTreeMap<u32, TargetEntry>,
    depth_copy: Option<DepthCopy>,
    /// Last seen surface format of each live window, used to purge stale pipeline formats.
    window_formats: BTreeMap<u32, wgpu::TextureFormat>,
    /// Per-window latch so an allocation/budget failure logs only once until it recovers or resizes.
    warned_budget: BTreeMap<u32, (u32, u32)>,
    next_generation: u64,
}

impl PostTargets {
    pub(super) fn needs_depth_copy(adapter: &wgpu::Adapter, backend: wgpu::Backend) -> bool {
        backend == wgpu::Backend::Gl
            && adapter
                .get_texture_format_features(wgpu::TextureFormat::R32Float)
                .allowed_usages
                .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
    }

    pub(super) fn needed_bytes(size: (u32, u32), need_b: bool, copy_depth: bool) -> u64 {
        let pixels = u64::from(size.0).saturating_mul(u64::from(size.1));
        let textures = 2u64 + u64::from(need_b) + u64::from(copy_depth);
        pixels.saturating_mul(BYTES_PER_PIXEL).saturating_mul(textures)
    }

    pub(super) fn bytes(&self) -> u64 {
        self.entries.values().map(|e| e.bytes).sum()
    }

    pub(super) fn texture_count(&self) -> usize {
        self.entries.values().map(|e| 2 + usize::from(e.color_b.is_some()) + usize::from(e.depth_r32f.is_some())).sum()
    }

    pub(super) fn projected_bytes(&self, window: u32, size: (u32, u32), need_b: bool, copy_depth: bool) -> u64 {
        let others: u64 = self.entries.iter().filter(|&(&w, _)| w != window).map(|(_, e)| e.bytes).sum();
        others.saturating_add(Self::needed_bytes(size, need_b, copy_depth))
    }

    pub(super) fn note_window(&mut self, window: u32, format: wgpu::TextureFormat, live: &[u32]) {
        self.window_formats.insert(window, format);
        self.retain_windows(|w| w == window || live.is_empty() || live.contains(&w));
    }

    pub(super) fn retain_windows(&mut self, keep: impl Fn(u32) -> bool) {
        self.entries.retain(|&w, _| keep(w));
        self.window_formats.retain(|&w, _| keep(w));
        self.warned_budget.retain(|&w, _| keep(w));
    }

    pub(super) fn active_formats(&self) -> HashSet<wgpu::TextureFormat> {
        self.window_formats.values().copied().collect()
    }

    pub(super) fn drop_window(&mut self, window: u32) {
        self.entries.remove(&window);
        self.warned_budget.remove(&window);
    }

    pub(super) fn clear_targets(&mut self) {
        self.entries.clear();
        self.warned_budget.clear();
    }

    pub(super) fn warn_once(&mut self, window: u32, size: (u32, u32), message: &str) {
        if self.warned_budget.get(&window) != Some(&size) {
            self.warned_budget.insert(window, size);
            global_warn(&format!("render3d, window {window}: {message}"));
        }
    }

    pub(super) fn check_dimensions(device: &wgpu::Device, size: (u32, u32)) -> Result<(), String> {
        let limit = device.limits().max_texture_dimension_2d;
        if size.0 > limit || size.1 > limit {
            return Err(format!("post-processing targets of {}x{} exceed max_texture_dimension_2d ({limit})", size.0, size.1));
        }
        Ok(())
    }

    /// Ensure A and sampled depth (plus optional GL `R32Float` depth copy and lazy B) exist.
    pub(super) fn ensure(
        &mut self,
        device: &wgpu::Device,
        window: u32,
        size: (u32, u32),
        format: wgpu::TextureFormat,
        need_b: bool,
        copy_depth: bool,
    ) {
        if copy_depth && self.depth_copy.is_none() {
            self.depth_copy = Some(DepthCopy::new(device));
        }
        let recreate =
            self.entries.get(&window).is_none_or(|e| e.size != size || e.format != format || e.depth_r32f.is_some() != copy_depth);
        if recreate {
            self.next_generation = self.next_generation.wrapping_add(1);
            let generation = self.next_generation;
            let color_a = color_view(device, "render3d post A", size);
            let depth = depth_view(device, size);
            let (depth_r32f, depth_copy_group) = if copy_depth {
                let copy = self.depth_copy.as_ref().expect("depth_copy initialized");
                let view = r32f_view(device, size);
                let group = copy.bind_group(device, &depth);
                (Some(view), Some(group))
            } else {
                (None, None)
            };
            let color_b = need_b.then(|| color_view(device, "render3d post B", size));
            let bytes = Self::needed_bytes(size, need_b, copy_depth);
            self.entries.insert(
                window,
                TargetEntry {
                    size,
                    format,
                    generation,
                    color_a,
                    depth,
                    depth_r32f,
                    depth_copy_group,
                    color_b,
                    bytes,
                    bind_groups: BTreeMap::new(),
                },
            );
        } else if let Some(entry) = self.entries.get_mut(&window) {
            if need_b && entry.color_b.is_none() {
                entry.color_b = Some(color_view(device, "render3d post B", size));
                entry.bytes = Self::needed_bytes(size, true, copy_depth);
                self.next_generation = self.next_generation.wrapping_add(1);
                entry.generation = self.next_generation;
            } else if !need_b && entry.color_b.is_some() {
                entry.color_b = None;
                entry.bind_groups.retain(|&(_, src_slot), _| src_slot == 0);
                entry.bytes = Self::needed_bytes(size, false, copy_depth);
            }
        }
        self.warned_budget.remove(&window);
    }

    /// Get cached (or create) the group-1 bind group for effect `id` sampling from `src_is_b`.
    pub(super) fn prepare_effect_group(
        &mut self,
        device: &wgpu::Device,
        window: u32,
        effect_id: ShaderId,
        src_is_b: bool,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        param_buffer: &wgpu::Buffer,
        param_buffer_gen: u64,
        param_offset: u64,
        param_size: u64,
    ) {
        let Some(entry) = self.entries.get_mut(&window) else { return };
        let src_slot = u8::from(src_is_b);
        let target_gen = entry.generation;
        if entry
            .bind_groups
            .get(&(effect_id, src_slot))
            .is_some_and(|&(tg, pg, off, _)| tg == target_gen && pg == param_buffer_gen && off == param_offset)
        {
            return;
        }
        let color = if src_is_b {
            let Some(b) = entry.color_b.as_ref() else { return };
            b
        } else {
            &entry.color_a
        };
        let depth_view = entry.depth_r32f.as_ref().unwrap_or(&entry.depth);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("render3d effect"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(color) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(depth_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: param_buffer,
                        offset: param_offset,
                        size: wgpu::BufferSize::new(param_size),
                    }),
                },
            ],
        });
        entry.bind_groups.insert((effect_id, src_slot), (target_gen, param_buffer_gen, param_offset, group));
    }

    pub(super) fn views(&self, window: u32) -> Option<(&wgpu::TextureView, &wgpu::TextureView, Option<&wgpu::TextureView>)> {
        let e = self.entries.get(&window)?;
        Some((&e.color_a, &e.depth, e.color_b.as_ref()))
    }

    pub(super) fn effect_group(&self, window: u32, effect_id: ShaderId, src_is_b: bool) -> Option<&wgpu::BindGroup> {
        let e = self.entries.get(&window)?;
        e.bind_groups.get(&(effect_id, u8::from(src_is_b))).map(|(_, _, _, g)| g)
    }

    /// Drop cached effect bind groups referencing shader ids no longer live.
    pub(super) fn retain_shaders(&mut self, keep: impl Fn(ShaderId) -> bool) {
        for entry in self.entries.values_mut() {
            entry.bind_groups.retain(|&(id, _), _| keep(id));
        }
    }

    /// Run the GL/WebGL2 `Depth32Float -> R32Float` copy pass when active for `window`.
    pub(super) fn copy_depth(&self, encoder: &mut wgpu::CommandEncoder, window: u32) {
        let (Some(copy), Some(entry)) = (&self.depth_copy, self.entries.get(&window)) else { return };
        let (Some(dst), Some(group)) = (&entry.depth_r32f, &entry.depth_copy_group) else { return };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("render3d depth copy"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: dst,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&copy.pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..3, 0..1);
    }
}

fn r32f_view(device: &wgpu::Device, size: (u32, u32)) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("render3d post depth r32f"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

fn color_view(device: &wgpu::Device, label: &str, size: (u32, u32)) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SCENE_COLOR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

fn depth_view(device: &wgpu::Device, size: (u32, u32)) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("render3d post depth"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

pub(super) fn clear_color_attachment(view: &wgpu::TextureView, clear_color: [f32; 4]) -> wgpu::RenderPassColorAttachment<'_> {
    let [r, g, b, a] = clear_color;
    wgpu::RenderPassColorAttachment {
        view,
        resolve_target: None,
        depth_slice: None,
        ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color { r: r as f64, g: g as f64, b: b as f64, a: a as f64 }),
            store: wgpu::StoreOp::Store,
        },
    }
}

pub(super) fn run_effect_pass(
    encoder: &mut wgpu::CommandEncoder,
    dst: wgpu::RenderPassColorAttachment<'_>,
    pipeline: &wgpu::RenderPipeline,
    view_group: &wgpu::BindGroup,
    effect_group: &wgpu::BindGroup,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("render3d effect"),
        color_attachments: &[Some(dst)],
        ..Default::default()
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, view_group, &[]);
    pass.set_bind_group(1, effect_group, &[]);
    pass.draw(0..3, 0..1);
}

pub(super) enum DepthSlot<'a> {
    Borrowed(&'a wgpu::TextureView, wgpu::StoreOp),
    Owned(wgpu::TextureView),
}

impl DepthSlot<'_> {
    pub(super) fn as_attachment(&self) -> wgpu::RenderPassDepthStencilAttachment<'_> {
        let (view, store) = match self {
            DepthSlot::Borrowed(view, store) => (*view, *store),
            DepthSlot::Owned(view) => (view, wgpu::StoreOp::Discard),
        };
        wgpu::RenderPassDepthStencilAttachment {
            view,
            depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store }),
            stencil_ops: None,
        }
    }
}

pub(super) fn prepare_post_groups(
    device: &wgpu::Device,
    post: &mut PostTargets,
    window: u32,
    size: (u32, u32),
    format: wgpu::TextureFormat,
    need_b: bool,
    copy_depth: bool,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    param_buffer: (u64, &wgpu::Buffer),
    param_size: u64,
    effects: impl IntoIterator<Item = (ShaderId, u64, bool)>,
) {
    post.ensure(device, window, size, format, need_b, copy_depth);
    for (id, offset, src_is_b) in effects {
        post.prepare_effect_group(device, window, id, src_is_b, layout, sampler, param_buffer.1, param_buffer.0, offset, param_size);
    }
}

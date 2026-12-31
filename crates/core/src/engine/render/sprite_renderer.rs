//! `SpriteRenderer`: the built-in wgpu [`Renderer2D`] (and the engine's default): draws
//! `frame.sprites`, `frame.quads`, optional [`SpriteLayerHook`] layers, and `frame.draw`.
//!
//! Install a different one with `engine.set_renderer_2d(SpriteRenderer::new())` (it is already the
//! default, so this is only needed for another filter mode). It is meant to be read: the same
//! steps are what a hand-written renderer (`examples/custom_renderer`) has to do.
//!
//! * Textures: `textures` (added / updated / removed) is mirrored into GPU textures by
//!   [`GpuTextures`] (shared with the Draw2D pass), each with a bind group (texture + sampler).
//!   `TextureHandle { id: 0 }` is a 1x1 white texture.
//! * Camera: `frame.camera.view_projection` goes into a uniform; the target is cleared to
//!   the camera's `clear_color` (black, and nothing drawn, without a camera).
//! * Order: [`layer_steps`] merges sprites, quad batches and hook layers ascending by `i32` layer
//!   (within a layer: sprites -> quads -> hook). Sprites are split only at a layer where something
//!   else draws, so frames without quads or hooks emit the same draw calls as before.
//! * Sprites: each becomes one 112-byte instance in a vertex buffer (the world matrix, size,
//!   uv rectangle, tint, flip). One instanced draw of a 6-vertex quad per *batch*, where a
//!   batch is a run of consecutive sprites with the same texture.
//! * Quads: `frame.quads` packs 56-byte [`Quad2D`] instances in sorted batch order into a second
//!   vertex buffer (created on first use), coalescing adjacent batches with the same texture,
//!   blend and filter. Pipelines per [`Blend`] are compiled lazily on first use.
//! * Draw2D: after all layers, `frame.draw` (a [`DrawList`](super::DrawList) in screen pixels:
//!   debug draw) is drawn in the same pass by a [`WgpuDraw2D`].
//! * WebGL2: no storage buffers (instance data lives in vertex buffers), no `first_instance`
//!   (each batch binds its own slice of the buffer and draws instances `0..n`), and the
//!   texture size is checked against the device limit.
//! * Both instance buffers grow (power of two, clamped to `max_buffer_size`) when needed.

use std::ops::Range;

use super::draw2d::{Blend, Filter};
use super::draw2d_wgpu::{GpuTextures, WgpuDraw2D, blend_index, blend_state};
use super::frame::{Frame2D, SpriteInstance};
use super::layers::{LayerStep, SpriteLayerHook, layer_steps};
use super::quads::{Quad2D, QuadBatch};
use super::textures::TextureChanges;
use super::{Gpu, Renderer2D, Target};
use crate::engine::components::TextureHandle;

/// Per-instance vertex data; must match `Instance` in `sprite.wgsl` (location order).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct SpriteGpu {
    world: [[f32; 4]; 4],
    size: [f32; 2],
    uv_min: [f32; 2],
    uv_max: [f32; 2],
    color: [f32; 4],
    flip: u32,
    _pad: u32,
}

const INSTANCE_BYTES: u64 = std::mem::size_of::<SpriteGpu>() as u64;
const QUAD_BYTES: u64 = std::mem::size_of::<Quad2D>() as u64;

const INSTANCE_ATTRS: [wgpu::VertexAttribute; 9] = wgpu::vertex_attr_array![
    0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, // world matrix columns
    4 => Float32x2, // size
    5 => Float32x2, // uv_min
    6 => Float32x2, // uv_max
    7 => Float32x4, // color
    8 => Uint32,    // flip
];

const QUAD_ATTRS: [wgpu::VertexAttribute; 6] = wgpu::vertex_attr_array![
    0 => Float32x2, // center
    1 => Float32x2, // axis_x
    2 => Float32x2, // axis_y
    3 => Float32x2, // uv_min
    4 => Float32x2, // uv_max
    5 => Float32x4, // color
];

impl SpriteGpu {
    fn new(s: &SpriteInstance) -> Self {
        Self { world: s.world, size: s.size, uv_min: s.uv_min, uv_max: s.uv_max, color: s.color, flip: s.flip, _pad: 0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct QuadRun {
    tex: u32,
    blend: Blend,
    filter: Filter,
    start: usize,
    end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PassStep {
    Sprites(Range<usize>),
    Quads(Range<usize>),
    Hook(i32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BoundPipeline {
    Sprites,
    Quads(usize),
}

struct NoHook;

impl SpriteLayerHook for NoHook {
    fn prepare(&mut self, _gpu: &Gpu, _frame: &Frame2D, _textures: &GpuTextures, _layers: &mut Vec<i32>) {}
    fn draw(&mut self, _layer: i32, _pass: &mut wgpu::RenderPass<'_>, _textures: &GpuTextures) {}
}

/// Consecutive runs of sprites that share a texture, as `(texture, index range)`.
/// `resolve` maps a handle to the texture that will really be bound (unknown handles
/// become the white texture), so sprites that fall back to it batch together.
fn batches_into(
    sprites: &[SpriteInstance],
    resolve: impl Fn(TextureHandle) -> TextureHandle,
    out: &mut Vec<(TextureHandle, Range<usize>)>,
) {
    out.clear();
    for (i, s) in sprites.iter().enumerate() {
        let tex = resolve(s.texture);
        match out.last_mut() {
            Some((t, r)) if *t == tex => r.end = i + 1,
            _ => out.push((tex, i..i + 1)),
        }
    }
}

/// Pack quad batches in layer-step order into `quad_staging`, coalescing adjacent runs with the
/// same `(resolved texture, blend, resolved filter)` into a single GPU draw call.
fn pack_quad_steps(
    steps: &[LayerStep],
    batches: &[QuadBatch],
    quads: &[Quad2D],
    default_filter: Filter,
    max_quads: usize,
    has_texture: impl Fn(u32) -> bool,
    quad_staging: &mut Vec<Quad2D>,
    quad_runs: &mut Vec<QuadRun>,
    pass_steps: &mut Vec<PassStep>,
) {
    quad_staging.clear();
    quad_runs.clear();
    pass_steps.clear();
    for step in steps {
        match step {
            LayerStep::Sprites(r) => pass_steps.push(PassStep::Sprites(r.clone())),
            LayerStep::Hook(layer) => pass_steps.push(PassStep::Hook(*layer)),
            LayerStep::Quads(br) => {
                for b in &batches[br.clone()] {
                    let (start, end) = (b.range.start as usize, b.range.end as usize);
                    if start >= end || end > quads.len() {
                        continue;
                    }
                    let room = max_quads.saturating_sub(quad_staging.len());
                    if room == 0 {
                        break;
                    }
                    let take = (end - start).min(room);
                    let gpu_start = quad_staging.len();
                    quad_staging.extend_from_slice(&quads[start..start + take]);
                    let gpu_end = quad_staging.len();
                    let tex = if has_texture(b.style.texture.id) { b.style.texture.id } else { 0 };
                    let filter = b.style.filter.unwrap_or(default_filter);
                    let blend = b.style.blend;
                    let can_merge = matches!(pass_steps.last(), Some(PassStep::Quads(_)))
                        && quad_runs.last().is_some_and(|r| r.tex == tex && r.blend == blend && r.filter == filter && r.end == gpu_start);
                    if can_merge {
                        if let Some(last) = quad_runs.last_mut() {
                            last.end = gpu_end;
                        }
                    } else {
                        let idx = quad_runs.len();
                        quad_runs.push(QuadRun { tex, blend, filter, start: gpu_start, end: gpu_end });
                        if let Some(PassStep::Quads(rr)) = pass_steps.last_mut() {
                            rr.end = idx + 1;
                        } else {
                            pass_steps.push(PassStep::Quads(idx..idx + 1));
                        }
                    }
                }
            }
        }
    }
}

/// Everything created in `init`.
struct State {
    pipeline: wgpu::RenderPipeline,
    pipeline_layout: wgpu::PipelineLayout,
    surface_format: wgpu::TextureFormat,
    quad_shader: Option<wgpu::ShaderModule>,
    quad_pipelines: [Option<wgpu::RenderPipeline>; 4],
    camera_buffer: wgpu::Buffer,
    camera_bind_group: wgpu::BindGroup,
    filter: Filter,
    /// GPU textures by handle id (shared with `draw2d`).
    textures: GpuTextures,
    draw2d: WgpuDraw2D,
    instance_buffer: wgpu::Buffer,
    /// Capacity of `instance_buffer` in sprites.
    capacity: usize,
    /// Reused CPU staging for the sprite instances.
    staging: Vec<SpriteGpu>,
    /// Lazily allocated vertex buffer for `Quad2D` instances.
    quad_buffer: Option<wgpu::Buffer>,
    /// Capacity of `quad_buffer` in quads.
    quad_capacity: usize,
    /// Reused CPU staging for the quad instances in draw order.
    quad_staging: Vec<Quad2D>,
    hook_layers: Vec<i32>,
    layer_steps: Vec<LayerStep>,
    pass_steps: Vec<PassStep>,
    quad_runs: Vec<QuadRun>,
    sprite_runs: Vec<(TextureHandle, Range<usize>)>,
}

/// A built-in 2D sprite renderer. See the module docs.
pub struct SpriteRenderer {
    linear: bool,
    state: Option<State>,
}

impl Default for SpriteRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl SpriteRenderer {
    /// Nearest-neighbour texture sampling (crisp pixel art).
    pub fn new() -> Self {
        Self { linear: false, state: None }
    }

    /// Bilinear texture sampling (smooth scaling).
    pub fn with_linear_filtering() -> Self {
        Self { linear: true, state: None }
    }

    /// Render `frame` into `target` while letting `hook` draw custom layers inside the sprite
    /// pass (between sprites/quads of neighbouring layers).
    pub fn render_with(&mut self, gpu: &Gpu, target: &Target, frame: &Frame2D, textures: &TextureChanges, hook: &mut dyn SpriteLayerHook) {
        let linear = self.linear;
        self.state.get_or_insert_with(|| State::new(gpu, linear)).render_with(gpu, target, frame, textures, hook);
    }
}

fn create_vertex_buffer(device: &wgpu::Device, label: &str, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn create_quad_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    shader: &wgpu::ShaderModule,
    blend: Blend,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("quad pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: QUAD_BYTES,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &QUAD_ATTRS,
            })],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState { format, blend: blend_state(blend), write_mask: wgpu::ColorWrites::ALL })],
        }),
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

impl State {
    fn new(gpu: &Gpu, linear: bool) -> Self {
        let device = gpu.device;

        // group 0: camera
        let camera_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sprite camera layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            }],
        });
        let camera_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sprite camera"),
            size: 64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let camera_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sprite camera"),
            layout: &camera_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: camera_buffer.as_entire_binding() }],
        });

        // group 1: texture + sampler (layout owned by the shared texture table)
        let textures = GpuTextures::new(gpu);
        let draw2d = WgpuDraw2D::new(gpu, &textures);

        // pipeline: straight-alpha blending, no depth (the order of the draws is the order)
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sprite.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("sprite.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sprite pipeline layout"),
            bind_group_layouts: &[Some(&camera_layout), Some(textures.layout())],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sprite pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: INSTANCE_BYTES,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &INSTANCE_ATTRS,
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: gpu.surface_format,
                    blend: blend_state(Blend::Alpha),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let capacity = 256;
        Self {
            pipeline,
            pipeline_layout,
            surface_format: gpu.surface_format,
            quad_shader: None,
            quad_pipelines: [None, None, None, None],
            camera_buffer,
            camera_bind_group,
            filter: if linear { Filter::Linear } else { Filter::Nearest },
            textures,
            draw2d,
            instance_buffer: create_vertex_buffer(device, "sprite instances", capacity as u64 * INSTANCE_BYTES),
            capacity,
            staging: Vec::new(),
            quad_buffer: None,
            quad_capacity: 0,
            quad_staging: Vec::new(),
            hook_layers: Vec::new(),
            layer_steps: Vec::new(),
            pass_steps: Vec::new(),
            quad_runs: Vec::new(),
            sprite_runs: Vec::new(),
        }
    }

    fn render_with(&mut self, gpu: &Gpu, target: &Target, frame: &Frame2D, textures: &TextureChanges, hook: &mut dyn SpriteLayerHook) {
        self.textures.sync(gpu, textures);

        self.hook_layers.clear();
        hook.prepare(gpu, frame, &self.textures, &mut self.hook_layers);
        if !self.hook_layers.is_empty() && !self.hook_layers.windows(2).all(|w| w[0] < w[1]) {
            self.hook_layers.sort_unstable();
            self.hook_layers.dedup();
        }

        let clear_color = frame.camera.as_ref().map_or([0.0, 0.0, 0.0, 1.0], |c| c.clear_color);
        // Without a camera there is no projection: clear and draw nothing.
        let has_camera = frame.camera.is_some();
        let sprites: &[SpriteInstance] = if has_camera { &frame.sprites } else { &[] };
        let quad_list = &*frame.quads;
        let batches: &[QuadBatch] = if has_camera { &quad_list.batches } else { &[] };
        if !has_camera {
            self.hook_layers.clear();
        }

        // camera uniform
        if let Some(cam) = &frame.camera {
            gpu.queue.write_buffer(&self.camera_buffer, 0, bytemuck::bytes_of(&cam.view_projection));
        }

        // sprite instances: pack, grow the buffer if needed, upload once
        let max_sprites = (gpu.device.limits().max_buffer_size / INSTANCE_BYTES) as usize;
        let sprites = &sprites[..sprites.len().min(max_sprites)];
        self.staging.clear();
        self.staging.extend(sprites.iter().map(SpriteGpu::new));
        if self.staging.len() > self.capacity {
            self.capacity = self.staging.len().checked_next_power_of_two().unwrap_or(max_sprites).min(max_sprites.max(1));
            self.instance_buffer = create_vertex_buffer(gpu.device, "sprite instances", self.capacity as u64 * INSTANCE_BYTES);
        }
        if !self.staging.is_empty() {
            gpu.queue.write_buffer(&self.instance_buffer, 0, bytemuck::cast_slice(&self.staging));
        }

        // merge layers and pack quad instances in draw order, uploading once
        layer_steps(sprites, batches, &self.hook_layers, &mut self.layer_steps);
        let max_quads = (gpu.device.limits().max_buffer_size / QUAD_BYTES) as usize;
        pack_quad_steps(
            &self.layer_steps,
            batches,
            &quad_list.quads,
            self.filter,
            max_quads,
            |id| self.textures.contains(id),
            &mut self.quad_staging,
            &mut self.quad_runs,
            &mut self.pass_steps,
        );
        if !self.quad_staging.is_empty() {
            if self.quad_buffer.is_none() || self.quad_staging.len() > self.quad_capacity {
                self.quad_capacity =
                    self.quad_staging.len().max(256).checked_next_power_of_two().unwrap_or(max_quads).min(max_quads.max(1));
                self.quad_buffer = Some(create_vertex_buffer(gpu.device, "quad instances", self.quad_capacity as u64 * QUAD_BYTES));
            }
            if let Some(buf) = &self.quad_buffer {
                gpu.queue.write_buffer(buf, 0, bytemuck::cast_slice(&self.quad_staging));
            }
            for run in &self.quad_runs {
                let bi = blend_index(run.blend);
                if self.quad_pipelines[bi].is_none() {
                    let shader = self.quad_shader.get_or_insert_with(|| {
                        gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                            label: Some("quad.wgsl"),
                            source: wgpu::ShaderSource::Wgsl(include_str!("quad.wgsl").into()),
                        })
                    });
                    self.quad_pipelines[bi] =
                        Some(create_quad_pipeline(gpu.device, &self.pipeline_layout, self.surface_format, shader, run.blend));
                }
            }
        }

        self.draw2d.prepare(gpu, &frame.draw);

        let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("sprites") });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("sprite pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target.view,
                    resolve_target: None,
                    ops: wgpu::Operations { load: target.load_op(clear_color), store: wgpu::StoreOp::Store },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let mut bound_pipeline: Option<BoundPipeline> = None;
            let mut camera_bound = false;
            let mut bound_tex: Option<(u32, Filter)> = None;

            for step in &self.pass_steps {
                match step {
                    PassStep::Sprites(sr) => {
                        batches_into(
                            &sprites[sr.clone()],
                            |t| if self.textures.contains(t.id) { t } else { TextureHandle::NONE },
                            &mut self.sprite_runs,
                        );
                        if self.sprite_runs.is_empty() {
                            continue;
                        }
                        if bound_pipeline != Some(BoundPipeline::Sprites) {
                            pass.set_pipeline(&self.pipeline);
                            bound_pipeline = Some(BoundPipeline::Sprites);
                        }
                        if !camera_bound {
                            pass.set_bind_group(0, &self.camera_bind_group, &[]);
                            camera_bound = true;
                        }
                        for (tex, range) in &self.sprite_runs {
                            let key = (tex.id, self.filter);
                            let Some(bind_group) = self.textures.get_bind(tex.id, self.filter) else { continue };
                            if bound_tex != Some(key) {
                                pass.set_bind_group(1, bind_group, &[]);
                                bound_tex = Some(key);
                            }
                            // bind just this batch's slice, so every draw starts at instance 0
                            let start = (sr.start + range.start) as u64 * INSTANCE_BYTES;
                            let end = (sr.start + range.end) as u64 * INSTANCE_BYTES;
                            pass.set_vertex_buffer(0, self.instance_buffer.slice(start..end));
                            pass.draw(0..6, 0..(range.end - range.start) as u32);
                        }
                    }
                    PassStep::Quads(qr) => {
                        let Some(quad_buffer) = &self.quad_buffer else { continue };
                        for run in &self.quad_runs[qr.clone()] {
                            let bi = blend_index(run.blend);
                            let Some(pipeline) = &self.quad_pipelines[bi] else { continue };
                            if bound_pipeline != Some(BoundPipeline::Quads(bi)) {
                                pass.set_pipeline(pipeline);
                                bound_pipeline = Some(BoundPipeline::Quads(bi));
                            }
                            if !camera_bound {
                                pass.set_bind_group(0, &self.camera_bind_group, &[]);
                                camera_bound = true;
                            }
                            let key = (run.tex, run.filter);
                            let Some(bind_group) = self.textures.get_bind(run.tex, run.filter) else { continue };
                            if bound_tex != Some(key) {
                                pass.set_bind_group(1, bind_group, &[]);
                                bound_tex = Some(key);
                            }
                            let bytes = run.start as u64 * QUAD_BYTES..run.end as u64 * QUAD_BYTES;
                            pass.set_vertex_buffer(0, quad_buffer.slice(bytes));
                            pass.draw(0..6, 0..(run.end - run.start) as u32);
                        }
                    }
                    PassStep::Hook(layer) => {
                        hook.draw(*layer, &mut pass, &self.textures);
                        bound_pipeline = None;
                        camera_bound = false;
                        bound_tex = None;
                        if gpu.size.0 > 0 && gpu.size.1 > 0 {
                            pass.set_scissor_rect(0, 0, gpu.size.0, gpu.size.1);
                            pass.set_viewport(0.0, 0.0, gpu.size.0 as f32, gpu.size.1 as f32, 0.0, 1.0);
                        }
                    }
                }
            }
            self.draw2d.draw(&mut pass, &self.textures, &frame.draw);
        }
        gpu.queue.submit(std::iter::once(encoder.finish()));
    }
}

impl Renderer2D for SpriteRenderer {
    fn init(&mut self, gpu: &Gpu) {
        self.state = Some(State::new(gpu, self.linear));
    }

    fn render(&mut self, gpu: &Gpu, target: &Target, frame: &Frame2D, textures: &TextureChanges) {
        self.render_with(gpu, target, frame, textures, &mut NoHook);
    }

    fn attach_gpu_texture(&mut self, gpu: &Gpu, handle: TextureHandle, texture: &wgpu::Texture) {
        let linear = self.linear;
        self.state.get_or_insert_with(|| State::new(gpu, linear)).textures.attach(gpu, handle.id, texture.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::render::quads::QuadStyle;
    use hecs::Entity;

    fn sprite(tex: u32) -> SpriteInstance {
        SpriteInstance {
            entity: Entity::DANGLING,
            world: [[0.0; 4]; 4],
            size: [1.0, 1.0],
            uv_min: [0.0, 0.0],
            uv_max: [1.0, 1.0],
            color: [1.0; 4],
            texture: TextureHandle { id: tex },
            layer: 0,
            flip: 0,
        }
    }

    fn q() -> Quad2D {
        Quad2D { center: [0.0; 2], axis_x: [1.0, 0.0], axis_y: [0.0, 1.0], uv_min: [0.0; 2], uv_max: [1.0; 2], color: [1.0; 4] }
    }

    fn batches(sprites: &[SpriteInstance], resolve: impl Fn(TextureHandle) -> TextureHandle) -> Vec<(TextureHandle, Range<usize>)> {
        let mut out = Vec::new();
        batches_into(sprites, resolve, &mut out);
        out
    }

    #[test]
    fn batches_are_runs_of_one_texture() {
        let s: Vec<_> = [1, 1, 2, 1, 1, 1].into_iter().map(sprite).collect();
        let b = batches(&s, |t| t);
        assert_eq!(b.iter().map(|(t, r)| (t.id, r.clone())).collect::<Vec<_>>(), vec![(1, 0..2), (2, 2..3), (1, 3..6)]);
        assert!(batches(&[], |t| t).is_empty());
        // unknown textures fall back to white and batch with it
        let s: Vec<_> = [0, 7, 8].into_iter().map(sprite).collect();
        assert_eq!(batches(&s, |_| TextureHandle::NONE).len(), 1);
    }

    #[test]
    fn instance_and_quad_layouts_match_shaders() {
        assert_eq!(INSTANCE_BYTES, 112);
        let last = INSTANCE_ATTRS[8];
        assert_eq!((last.offset, last.shader_location), (104, 8));

        assert_eq!(QUAD_BYTES, 56);
        let qlast = QUAD_ATTRS[5];
        assert_eq!((qlast.offset, qlast.shader_location), (40, 5));
    }

    #[test]
    fn pack_quad_steps_coalesces_adjacent_matching_batches() {
        let quads = vec![q(); 6];
        let qb = |layer, tex, blend, filter, range: Range<u32>| QuadBatch {
            style: QuadStyle { layer, rank: 10, texture: TextureHandle { id: tex }, blend, filter },
            entity: 1,
            range,
        };
        // Batches 0 and 1 share tex/blend/filter across adjacent layers; batch 2 differs by blend;
        // batch 3 differs by filter; batches 4 and 5 use unknown textures and coalesce to id 0.
        let bs = vec![
            qb(0, 1, Blend::Alpha, None, 4..5),
            qb(1, 1, Blend::Alpha, Some(Filter::Nearest), 0..1),
            qb(1, 1, Blend::Add, None, 1..2),
            qb(1, 1, Blend::Add, Some(Filter::Linear), 2..3),
            qb(2, 99, Blend::Alpha, None, 3..4),
            qb(2, 100, Blend::Alpha, None, 5..6),
        ];
        let mut steps = Vec::new();
        layer_steps(&[], &bs, &[], &mut steps);
        let (mut staging, mut runs, mut pass) = (Vec::new(), Vec::new(), Vec::new());
        pack_quad_steps(&steps, &bs, &quads, Filter::Nearest, 64, |id| id == 1, &mut staging, &mut runs, &mut pass);
        assert_eq!(staging.len(), 6);
        assert_eq!(pass, vec![PassStep::Quads(0..4)]);
        assert_eq!(runs[0], QuadRun { tex: 1, blend: Blend::Alpha, filter: Filter::Nearest, start: 0, end: 2 });
        assert_eq!(runs[1], QuadRun { tex: 1, blend: Blend::Add, filter: Filter::Nearest, start: 2, end: 3 });
        assert_eq!(runs[2], QuadRun { tex: 1, blend: Blend::Add, filter: Filter::Linear, start: 3, end: 4 });
        assert_eq!(runs[3], QuadRun { tex: 0, blend: Blend::Alpha, filter: Filter::Nearest, start: 4, end: 6 });

        // A sprite or hook between matching quad batches keeps them separate.
        let mut steps2 = Vec::new();
        let sprites = [sprite(1)];
        let bs2 = [qb(0, 1, Blend::Alpha, None, 0..1), qb(2, 1, Blend::Alpha, None, 1..2)];
        layer_steps(&sprites, &bs2, &[1], &mut steps2);
        pack_quad_steps(&steps2, &bs2, &quads, Filter::Nearest, 64, |id| id == 1, &mut staging, &mut runs, &mut pass);
        assert_eq!(runs.len(), 2);
        assert_eq!(pass, vec![PassStep::Sprites(0..1), PassStep::Quads(0..1), PassStep::Hook(1), PassStep::Quads(1..2)]);
    }

    #[test]
    fn no_quads_or_hooks_keeps_single_sprite_pass_step() {
        let sprites = [sprite(1), sprite(1), sprite(2)];
        let mut steps = Vec::new();
        layer_steps(&sprites, &[], &[], &mut steps);
        let (mut staging, mut runs, mut pass) = (Vec::new(), Vec::new(), Vec::new());
        pack_quad_steps(&steps, &[], &[], Filter::Nearest, 64, |_| true, &mut staging, &mut runs, &mut pass);
        assert!(staging.is_empty());
        assert!(runs.is_empty());
        assert_eq!(pass, vec![PassStep::Sprites(0..3)]);
    }
}

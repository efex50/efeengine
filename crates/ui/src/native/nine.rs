//! Nine-slice panel rendering for the iced backend.
//!
//! Draws the exact same `efeengine_core::render::nine_slice` geometry as the fallback backend via
//! an `iced_wgpu` `Primitive`, so unscaled panels match pixel-for-pixel across both native
//! backends. Textures are uploaded as `Rgba8UnormSrgb` and sampled with `ClampToEdge`
//! (`Nearest` when `pixelated`, `Linear` otherwise), using straight-alpha blending matching
//! `Draw2D::quad`.

use std::collections::{HashMap, HashSet};

use efeengine_core::render::nine_slice;
use iced_core::image::{self, Handle};
use iced_core::layout::{self, Layout};
use iced_core::widget::{Operation, Tree, tree};
use iced_core::{
    Background, Border, Color as IColor, Element, Event, Length, Rectangle, Shell, Size, Widget, mouse, overlay, renderer, touch,
};
use iced_wgpu::primitive::{self, Pipeline, Primitive};
use iced_wgpu::{Renderer, wgpu};
use iced_widget::shader::Viewport;

use crate::backend::{ImageIdExt, to_core_nine_slice};
use crate::id::WidgetId;
use crate::style::{NineSliceStyle, Style};

use super::assets::Assets;
use super::model::{DISABLED, FOCUSED, HOVERED, NORMAL, PRESSED};

/// Resolved 9-slice image ready to draw in one interaction state.
#[derive(Clone)]
pub(super) struct NineHandle {
    pub handle: Handle,
    pub size: (u32, u32),
    pub style: NineSliceStyle,
}

/// Resolves `s.nine_slice` against `assets` (`None` if unset or texture missing/removed).
pub(super) fn resolve_handle(assets: &Assets, s: &Style) -> Option<NineHandle> {
    let ns = s.nine_slice?;
    let handle = assets.images.get(&ns.image.texture())?;
    let Handle::Rgba { width, height, .. } = handle else { return None };
    if *width == 0 || *height == 0 {
        return None;
    }
    Some(NineHandle { handle: handle.clone(), size: (*width, *height), style: ns })
}

/// Resolves all five state slots of a node.
pub(super) fn resolve_handles(assets: &Assets, styles: &[Style; 5]) -> [Option<NineHandle>; 5] {
    [
        resolve_handle(assets, &styles[0]),
        resolve_handle(assets, &styles[1]),
        resolve_handle(assets, &styles[2]),
        resolve_handle(assets, &styles[3]),
        resolve_handle(assets, &styles[4]),
    ]
}

fn rgba_color(c: crate::style::Color, op: f32) -> IColor {
    IColor::from_rgba(c.r, c.g, c.b, c.a * op)
}

fn make_border(s: &Style, op: f32) -> Border {
    match s.border {
        Some(b) => Border { color: rgba_color(b.color, op), width: b.width, radius: b.radius.into() },
        None => Border::default(),
    }
}

#[derive(Default)]
struct PressState {
    pressed: bool,
}

/// Wrapper widget that paints a node's 9-slice (or fallback `background`) and `border` underneath
/// `inner` without changing layout or hit testing. Picks the active interaction state for
/// hover / press / focus / disabled overlays.
pub(super) struct NineBox<'a, M> {
    id: WidgetId,
    styles: [Style; 5],
    handles: [Option<NineHandle>; 5],
    enabled: bool,
    focused: bool,
    /// When `true`, `NineBox` also draws `background` and `border` in states without a loaded
    /// 9-slice (`Container`, `Scroll`, `Text`, `Image`, `GpuView`). When `false`, the inner
    /// widget draws its own `background` and `border` in those states.
    own_fallback: bool,
    inner: Element<'a, M, iced_core::Theme, Renderer>,
}

impl<'a, M> NineBox<'a, M> {
    pub fn new(
        id: WidgetId,
        styles: [Style; 5],
        handles: [Option<NineHandle>; 5],
        enabled: bool,
        focused: bool,
        own_fallback: bool,
        inner: Element<'a, M, iced_core::Theme, Renderer>,
    ) -> Self {
        Self { id, styles, handles, enabled, focused, own_fallback, inner }
    }

    fn state_index(&self, pressed: bool, hovered: bool) -> usize {
        if !self.enabled {
            DISABLED
        } else if pressed {
            PRESSED
        } else if self.focused {
            FOCUSED
        } else if hovered {
            HOVERED
        } else {
            NORMAL
        }
    }
}

impl<M: Clone> Widget<M, iced_core::Theme, Renderer> for NineBox<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<PressState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(PressState::default())
    }

    fn size(&self) -> Size<Length> {
        self.inner.size()
    }

    fn diff(&mut self, t: &mut Tree) {
        if t.children.len() != 1 {
            t.children = vec![Tree::new(&self.inner)];
        }
        t.children[0].diff(&mut self.inner);
    }

    fn layout(&mut self, t: &mut Tree, renderer: &Renderer, limits: &layout::Limits) {
        self.inner.layout(&mut t.children[0], renderer, limits);
        t.size = t.children[0].size;
    }

    fn draw(
        &self,
        t: &Tree,
        renderer: &mut Renderer,
        theme: &iced_core::Theme,
        style: &renderer::Style,
        layout: Layout,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let st = t.state.downcast_ref::<PressState>();
        let idx = self.state_index(st.pressed, cursor.is_over(bounds));
        let s = &self.styles[idx];
        let op = s.opacity.unwrap_or(1.0).clamp(0.0, 1.0);
        let b = make_border(s, op);
        let Some((l, c)) = layout.iter(&t.children).next() else { return };

        if let Some(nh) = &self.handles[idx] {
            primitive::Renderer::draw_primitive(
                renderer,
                bounds,
                NineSlicePrimitive { key: self.id.to_bits(), handle: nh.handle.clone(), size: nh.size, style: nh.style, opacity: op },
            );
            // Put border and children in layers above the primitive (within one iced layer,
            // quads draw before primitives).
            if b.width > 0.0 {
                iced_core::Renderer::with_layer(renderer, *viewport, |r| {
                    iced_core::Renderer::fill_quad(
                        r,
                        renderer::Quad { bounds, border: b, ..renderer::Quad::default() },
                        Background::Color(IColor::TRANSPARENT),
                    );
                });
            }
            iced_core::Renderer::with_layer(renderer, *viewport, |r| {
                self.inner.draw(c, r, theme, style, l, cursor, viewport);
            });
        } else {
            if self.own_fallback {
                let bg = s.background.filter(|col| col.a > 0.0).map(|col| Background::Color(rgba_color(col, op)));
                if bg.is_some() || b.width > 0.0 {
                    iced_core::Renderer::fill_quad(
                        renderer,
                        renderer::Quad { bounds, border: b, ..renderer::Quad::default() },
                        bg.unwrap_or(Background::Color(IColor::TRANSPARENT)),
                    );
                }
            }
            self.inner.draw(c, renderer, theme, style, l, cursor, viewport);
        }
    }

    fn operate(&mut self, t: &mut Tree, layout: Layout, viewport: &Rectangle, renderer: &Renderer, op: &mut dyn Operation) {
        if let Some((l, c)) = layout.iter_mut(&mut t.children).next() {
            self.inner.operate(c, l, viewport, renderer, op);
        }
    }

    fn update(
        &mut self,
        t: &mut Tree,
        event: &Event,
        layout: Layout,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        if self.enabled {
            let st = t.state.downcast_mut::<PressState>();
            match event {
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) | Event::Touch(touch::Event::FingerPressed { .. })
                    if cursor.is_over(layout.bounds()) =>
                {
                    st.pressed = true;
                }
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                | Event::Touch(touch::Event::FingerLifted { .. } | touch::Event::FingerLost { .. }) => {
                    st.pressed = false;
                }
                _ => {}
            }
        }
        if let Some((l, c)) = layout.iter_mut(&mut t.children).next() {
            self.inner.update(c, event, l, cursor, renderer, shell, viewport);
        }
    }

    fn mouse_interaction(
        &self,
        t: &Tree,
        layout: Layout,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        match layout.iter(&t.children).next() {
            Some((l, c)) => self.inner.mouse_interaction(c, l, cursor, viewport, renderer),
            None => mouse::Interaction::None,
        }
    }

    fn overlay<'b>(
        &'b mut self,
        t: &'b mut Tree,
        layout: Layout,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: iced_core::Vector,
        window: Size,
    ) -> Vec<overlay::Element<'b, M, iced_core::Theme, Renderer>> {
        match layout.iter_mut(&mut t.children).next() {
            Some((l, c)) => self.inner.overlay(c, l, renderer, viewport, translation, window),
            None => Vec::new(),
        }
    }
}

impl<M: Clone> iced_core::widget::Meta for NineBox<'_, M> {}

#[derive(Debug)]
struct NineSlicePrimitive {
    key: u64,
    handle: Handle,
    size: (u32, u32),
    style: NineSliceStyle,
    opacity: f32,
}

struct CachedTex {
    _tex: wgpu::Texture,
    view: wgpu::TextureView,
    groups: [wgpu::BindGroup; 2], // [linear, nearest]
}

struct PreparedDraw {
    vertex_buffer: wgpu::Buffer,
    vertex_count: u32,
    image_id: image::Id,
    pixelated: bool,
}

pub(super) struct NineSlicePipeline {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    samplers: [wgpu::Sampler; 2], // [linear, nearest]
    textures: HashMap<image::Id, CachedTex>,
    used: HashSet<image::Id>,
    draws: HashMap<u64, PreparedDraw>,
}

const SHADER: &str = r#"
struct VIn {
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) alpha: f32,
};
struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
};
@vertex fn vs(v: VIn) -> VOut {
    return VOut(vec4<f32>(v.pos, 0.0, 1.0), v.uv, v.alpha);
}
@group(0) @binding(0) var t: texture_2d<f32>;
@group(0) @binding(1) var s: sampler;
@fragment fn fs(i: VOut) -> @location(0) vec4<f32> {
    let c = textureSample(t, s, i.uv);
    return vec4<f32>(c.rgb, c.a * i.alpha);
}
fn enc(c: f32) -> f32 {
    return select(1.055 * pow(c, 1.0 / 2.4) - 0.055, c * 12.92, c <= 0.0031308);
}
@fragment fn fs_encode(i: VOut) -> @location(0) vec4<f32> {
    let c = textureSample(t, s, i.uv);
    return vec4<f32>(enc(c.r), enc(c.g), enc(c.b), c.a * i.alpha);
}
"#;

impl Pipeline for NineSlicePipeline {
    fn new(device: &wgpu::Device, _queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("efeengine-ui nine-slice"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("efeengine-ui nine-slice"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let attrs = [
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 0, shader_location: 0 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 8, shader_location: 1 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32, offset: 16, shader_location: 2 },
        ];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("efeengine-ui nine-slice"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 20,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &attrs,
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(if format.is_srgb() { "fs" } else { "fs_encode" }),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend: Some(blend), write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = |mode| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("efeengine-ui nine-slice sampler"),
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                mag_filter: mode,
                min_filter: mode,
                ..Default::default()
            })
        };
        Self {
            pipeline,
            layout,
            samplers: [sampler(wgpu::FilterMode::Linear), sampler(wgpu::FilterMode::Nearest)],
            textures: HashMap::new(),
            used: HashSet::new(),
            draws: HashMap::new(),
        }
    }

    fn trim(&mut self) {
        self.draws.clear();
        if !self.used.is_empty() {
            let used = &self.used;
            self.textures.retain(|id, _| used.contains(id));
            self.used.clear();
        }
    }
}

impl NineSlicePipeline {
    fn ensure_texture(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, handle: &Handle) -> Option<image::Id> {
        let Handle::Rgba { id, width, height, pixels } = handle else { return None };
        let id = *id;
        self.used.insert(id);
        if self.textures.contains_key(&id) {
            return Some(id);
        }
        let expected = (*width as usize).saturating_mul(*height as usize).saturating_mul(4);
        if *width == 0 || *height == 0 || pixels.len() < expected {
            return None;
        }
        let extent = wgpu::Extent3d { width: *width, height: *height, depth_or_array_layers: 1 };
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("efeengine-ui nine-slice tex"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            tex.as_image_copy(),
            &pixels[..expected],
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(*width * 4), rows_per_image: Some(*height) },
            extent,
        );
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let make_group = |sampler: &wgpu::Sampler| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("efeengine-ui nine-slice bg"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                ],
            })
        };
        let groups = [make_group(&self.samplers[0]), make_group(&self.samplers[1])];
        self.textures.insert(id, CachedTex { _tex: tex, view, groups });
        Some(id)
    }
}

fn push_vert(out: &mut Vec<u8>, x: f32, y: f32, u: f32, v: f32, a: f32) {
    for f in [x, y, u, v, a] {
        out.extend_from_slice(&f.to_ne_bytes());
    }
}

impl Primitive for NineSlicePrimitive {
    type Pipeline = NineSlicePipeline;

    fn prepare(
        &self,
        pipeline: &mut NineSlicePipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bounds: &Rectangle,
        viewport: &Viewport,
    ) {
        let Some(image_id) = pipeline.ensure_texture(device, queue, &self.handle) else {
            let _ = pipeline.draws.remove(&self.key);
            return;
        };
        let dpi = viewport.scale_factor();
        let tw = bounds.width * dpi;
        let th = bounds.height * dpi;
        if !(tw > 0.0 && th > 0.0 && tw.is_finite() && th.is_finite()) {
            let _ = pipeline.draws.remove(&self.key);
            return;
        }
        let slice = to_core_nine_slice(&self.style, dpi);
        let mut parts = Vec::new();
        nine_slice([tw, th], [self.size.0 as f32, self.size.1 as f32], &slice, &mut parts);
        if parts.is_empty() {
            let _ = pipeline.draws.remove(&self.key);
            return;
        }
        let mut bytes = Vec::with_capacity(parts.len() * 6 * 20);
        let a = self.opacity.clamp(0.0, 1.0);
        for part in &parts {
            let x0 = (part.rect.x / tw) * 2.0 - 1.0;
            let x1 = ((part.rect.x + part.rect.w) / tw) * 2.0 - 1.0;
            let y0 = 1.0 - (part.rect.y / th) * 2.0;
            let y1 = 1.0 - ((part.rect.y + part.rect.h) / th) * 2.0;
            let [u0, v0, u1, v1] = part.uv;
            push_vert(&mut bytes, x0, y0, u0, v0, a);
            push_vert(&mut bytes, x1, y0, u1, v0, a);
            push_vert(&mut bytes, x1, y1, u1, v1, a);
            push_vert(&mut bytes, x0, y0, u0, v0, a);
            push_vert(&mut bytes, x1, y1, u1, v1, a);
            push_vert(&mut bytes, x0, y1, u0, v1, a);
        }
        let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("efeengine-ui nine-slice vb"),
            size: bytes.len() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&vertex_buffer, 0, &bytes);
        let _ = pipeline.draws.insert(
            self.key,
            PreparedDraw { vertex_buffer, vertex_count: (parts.len() * 6) as u32, image_id, pixelated: self.style.pixelated },
        );
    }

    fn draw(&self, pipeline: &NineSlicePipeline, pass: &mut wgpu::RenderPass<'_>) -> bool {
        let Some(draw) = pipeline.draws.get(&self.key) else { return true };
        let Some(tex) = pipeline.textures.get(&draw.image_id) else { return true };
        let _ = &tex.view;
        let group = &tex.groups[usize::from(draw.pixelated)];
        pass.set_pipeline(&pipeline.pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.set_vertex_buffer(0, draw.vertex_buffer.slice(..));
        pass.draw(0..draw.vertex_count, 0..1);
        true
    }
}

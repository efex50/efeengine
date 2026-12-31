//! Way 2: a custom wgpu `RenderOverlay` paired with an `InputFilter` (no `efeengine-ui`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use efeengine_core::input::{ElementState, Filter, InputCapture, InputEvent, InputEventKind, InputFilter, MouseButton, WindowEvent};
use efeengine_core::prelude::*;
use efeengine_core::render::{Gpu, RenderOverlay};
use efeengine_core::wgpu;

use crate::{BUTTON_RECT, Counters, OVERLAY_COLOR};

const SHADER: &str = r#"
struct Uniforms {
    rect: vec4<f32>,  // NDC: x0, y0, x1, y1
    color: vec4<f32>, // linear RGBA
};
@group(0) @binding(0) var<uniform> u: Uniforms;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    var corners = array<vec2<f32>, 6>(
        vec2(u.rect.x, u.rect.y),
        vec2(u.rect.z, u.rect.y),
        vec2(u.rect.x, u.rect.w),
        vec2(u.rect.z, u.rect.y),
        vec2(u.rect.z, u.rect.w),
        vec2(u.rect.x, u.rect.w),
    );
    return vec4<f32>(corners[i], 0.0, 1.0);
}

@fragment
fn fs() -> @location(0) vec4<f32> {
    return u.color;
}
"#;

const HOVER_COLOR: [f32; 4] = [0.95, 0.42, 0.20, 1.0];

struct Shared {
    ui_clicks: Arc<AtomicU32>,
    hovered: AtomicBool,
    button_held: AtomicBool,
    scale_bits: AtomicU32,
}

impl Shared {
    fn new(counters: &Counters) -> Self {
        Self {
            ui_clicks: counters.ui_clicks.clone(),
            hovered: AtomicBool::new(false),
            button_held: AtomicBool::new(false),
            scale_bits: AtomicU32::new(1.0f32.to_bits()),
        }
    }

    fn scale(&self) -> f32 {
        f32::from_bits(self.scale_bits.load(Ordering::Relaxed)).max(0.01)
    }

    fn hit(&self, pos: (f32, f32)) -> bool {
        let s = self.scale();
        let (x, y, w, h) = (BUTTON_RECT.0 * s, BUTTON_RECT.1 * s, BUTTON_RECT.2 * s, BUTTON_RECT.3 * s);
        pos.0 >= x && pos.0 <= x + w && pos.1 >= y && pos.1 <= y + h
    }
}

struct OverlayInput {
    shared: Arc<Shared>,
}

impl InputFilter for OverlayInput {
    fn filter(&mut self, ev: &InputEvent) -> Filter {
        if !ev.window.is_main() {
            return Filter::Pass;
        }
        match &ev.kind {
            InputEventKind::Window(WindowEvent::ScaleFactorChanged { scale }) => {
                if scale.is_finite() && *scale > 0.0 {
                    self.shared.scale_bits.store((*scale as f32).to_bits(), Ordering::Relaxed);
                }
                Filter::Pass
            }
            InputEventKind::MouseMotion { pos, .. } => {
                let inside = self.shared.hit(*pos);
                self.shared.hovered.store(inside, Ordering::Relaxed);
                if inside || self.shared.button_held.load(Ordering::Relaxed) { Filter::Captured } else { Filter::Pass }
            }
            InputEventKind::MouseButton { button: MouseButton::Left, state: ElementState::Pressed, pos } => {
                let inside = self.shared.hit(*pos);
                self.shared.hovered.store(inside, Ordering::Relaxed);
                if inside {
                    self.shared.button_held.store(true, Ordering::Relaxed);
                    self.shared.ui_clicks.fetch_add(1, Ordering::Relaxed);
                    Filter::Captured
                } else {
                    Filter::Pass
                }
            }
            InputEventKind::MouseButton { button: MouseButton::Left, state: ElementState::Released, pos } => {
                let inside = self.shared.hit(*pos);
                self.shared.hovered.store(inside, Ordering::Relaxed);
                let held = self.shared.button_held.swap(false, Ordering::Relaxed);
                if inside || held { Filter::Captured } else { Filter::Pass }
            }
            _ => Filter::Pass,
        }
    }
}

struct Pipeline {
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    format: wgpu::TextureFormat,
}

struct ButtonOverlay {
    shared: Arc<Shared>,
    gpu: Option<Pipeline>,
}

impl RenderOverlay for ButtonOverlay {
    fn init(&mut self, gpu: &Gpu) {
        if gpu.window != 0 {
            return;
        }
        self.shared.scale_bits.store(gpu.scale_factor.max(0.01).to_bits(), Ordering::Relaxed);
        let module = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("own_ui overlay"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let uniform = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("own_ui uniforms"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layout = gpu.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("own_ui bind group layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            }],
        });
        let bind_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("own_ui bind group"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() }],
        });
        let pipeline_layout = gpu.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("own_ui pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = gpu.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("own_ui pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: gpu.surface_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        self.gpu = Some(Pipeline { pipeline, uniform, bind_group, format: gpu.surface_format });
    }

    fn resize(&mut self, gpu: &Gpu) {
        if gpu.window == 0 {
            self.shared.scale_bits.store(gpu.scale_factor.max(0.01).to_bits(), Ordering::Relaxed);
        }
    }

    fn render(&mut self, gpu: &Gpu, target: &wgpu::TextureView) {
        if gpu.window != 0 || gpu.size.0 == 0 || gpu.size.1 == 0 {
            return;
        }
        if self.gpu.as_ref().is_none_or(|p| p.format != gpu.surface_format) {
            self.init(gpu);
        }
        let Some(p) = &self.gpu else { return };
        let (sw, sh) = (gpu.size.0 as f32, gpu.size.1 as f32);
        let s = gpu.scale_factor.max(0.01);
        let x0 = (BUTTON_RECT.0 * s) / sw * 2.0 - 1.0;
        let x1 = ((BUTTON_RECT.0 + BUTTON_RECT.2) * s) / sw * 2.0 - 1.0;
        let y0 = 1.0 - (BUTTON_RECT.1 * s) / sh * 2.0;
        let y1 = 1.0 - ((BUTTON_RECT.1 + BUTTON_RECT.3) * s) / sh * 2.0;
        let color = if self.shared.hovered.load(Ordering::Relaxed) { HOVER_COLOR } else { OVERLAY_COLOR };
        let floats = [x0, y0, x1, y1, color[0], color[1], color[2], color[3]];
        let mut bytes = [0u8; 32];
        for (i, f) in floats.into_iter().enumerate() {
            bytes[i * 4..(i + 1) * 4].copy_from_slice(&f.to_le_bytes());
        }
        gpu.queue.write_buffer(&p.uniform, 0, &bytes);

        let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("own_ui overlay") });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("own_ui overlay pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&p.pipeline);
            pass.set_bind_group(0, &p.bind_group, &[]);
            pass.draw(0..6, 0..1);
        }
        gpu.queue.submit([encoder.finish()]);
    }
}

pub fn install(engine: &mut Engine, counters: &Counters) {
    let shared = Arc::new(Shared::new(counters));
    engine.add_input_filter(OverlayInput { shared: shared.clone() });
    engine.add_render_overlay(ButtonOverlay { shared: shared.clone(), gpu: None });
    // Mirror hover/hold into `InputCapture` so `game_input().mouse_pos()` is also cleared while on the button.
    engine
        .add_system(Stage::PreUpdate, move |cx| {
            let pointer = shared.hovered.load(Ordering::Relaxed) || shared.button_held.load(Ordering::Relaxed);
            cx.input.set_capture(InputCapture { pointer, keyboard: false });
        })
        .order(order::INPUT + 10)
        .name("own_ui_overlay_capture");
}

//! Lazy GPU resources for immediate-mode 3D debug line segments (`LineList`, 1 px, linear RGBA).

use std::collections::HashMap;

use efeengine_core::bytemuck;
use efeengine_core::render::Gpu;
use efeengine_core::wgpu;

use super::pipelines::{Pipelines, color_target_with_blend, pipeline_layout};
use crate::contract::{BlendMode, DEPTH_FORMAT, RenderError};
use crate::lines::DebugLineVertex;

/// Generated debug line WGSL.
#[doc(hidden)]
pub const LINES_WGSL: &str = include_str!(concat!(env!("OUT_DIR"), "/lines.wgsl"));

/// Initial vertex capacity when the line buffer is first allocated (64 segments).
const MIN_LINE_VERTICES: u64 = 128;

const LINE_ATTRS: [wgpu::VertexAttribute; 2] = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4];

pub(super) struct LinePass {
    module: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    vertices: Option<wgpu::Buffer>,
    pipelines: HashMap<(wgpu::TextureFormat, wgpu::TextureFormat, bool), wgpu::RenderPipeline>,
}

impl LinePass {
    pub(super) fn new(device: &wgpu::Device, shared: &Pipelines) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("render3d debug lines"),
            source: wgpu::ShaderSource::Wgsl(LINES_WGSL.into()),
        });
        let layout = pipeline_layout(device, &[&shared.view_layout]);
        Self { module, layout, vertices: None, pipelines: HashMap::new() }
    }

    pub(super) fn pipeline_count(&self) -> usize {
        self.pipelines.len()
    }

    pub(super) fn buffer_capacity(&self) -> u64 {
        self.vertices.as_ref().map_or(0, wgpu::Buffer::size)
    }

    /// Upload line vertices (paired into segments) into the single dynamic vertex buffer,
    /// growing geometrically when needed. Returns `(uploaded_bytes, vertex_count)`.
    pub(super) fn upload(&mut self, gpu: &Gpu<'_>, vertices: &[DebugLineVertex], limit: u64) -> Result<(u64, u32), RenderError> {
        let even_len = vertices.len() & !1;
        if even_len == 0 {
            return Ok((0, 0));
        }
        let slice = &vertices[..even_len];
        let bytes: &[u8] = bytemuck::cast_slice(slice);
        let needed = bytes.len() as u64;
        let limit = limit.min(gpu.device.limits().max_buffer_size);
        if needed > limit {
            return Err(RenderError::Budget { what: "debug lines", needed, limit });
        }
        let had = self.vertices.as_ref().map_or(0, wgpu::Buffer::size);
        if needed > had {
            let stride = size_of::<DebugLineVertex>() as u64;
            let size = had.saturating_mul(2).max(MIN_LINE_VERTICES * stride).min(limit).max(needed);
            self.vertices = Some(gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("render3d debug lines"),
                size,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        if let Some(buffer) = &self.vertices {
            gpu.queue.write_buffer(buffer, 0, bytes);
        }
        Ok((needed, even_len as u32))
    }

    pub(super) fn ensure_pipeline(&mut self, device: &wgpu::Device, color: wgpu::TextureFormat, depth: wgpu::TextureFormat, on_top: bool) {
        let key = (color, depth, on_top);
        if self.pipelines.contains_key(&key) {
            return;
        }
        let depth_compare = if on_top { wgpu::CompareFunction::Always } else { wgpu::CompareFunction::LessEqual };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(if on_top { "render3d debug lines (on top)" } else { "render3d debug lines (depth)" }),
            layout: Some(&self.layout),
            vertex: wgpu::VertexState {
                module: &self.module,
                entry_point: Some("vs_line"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<DebugLineVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &LINE_ATTRS,
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
                cull_mode: None,
                ..wgpu::PrimitiveState::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth,
                depth_write_enabled: Some(false),
                depth_compare: Some(depth_compare),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &self.module,
                entry_point: Some("fs_line"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(color_target_with_blend(color, BlendMode::Alpha))],
            }),
            multiview_mask: None,
            cache: None,
        });
        self.pipelines.insert(key, pipeline);
    }

    pub(super) fn draw(&self, pass: &mut wgpu::RenderPass<'_>, color: wgpu::TextureFormat, on_top: bool, vertex_count: u32) -> u32 {
        let even = vertex_count & !1;
        if even == 0 {
            return 0;
        }
        let (Some(buffer), Some(pipeline)) = (self.vertices.as_ref(), self.pipelines.get(&(color, DEPTH_FORMAT, on_top))) else {
            return 0;
        };
        let end = u64::from(even) * size_of::<DebugLineVertex>() as u64;
        if end > buffer.size() {
            return 0;
        }
        pass.set_pipeline(pipeline);
        pass.set_vertex_buffer(0, buffer.slice(0..end));
        pass.draw(0..even, 0..1);
        1
    }
}

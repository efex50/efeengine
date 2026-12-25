//! The shadow map and the two bind groups over its uniform. One map for all windows: each window
//! is submitted on its own.

use efeengine_core::bytemuck;
use efeengine_core::wgpu;

use super::pipelines::Pipelines;
use crate::contract::{DEPTH_FORMAT, ShadowGpu};

pub(super) struct Map {
    pub(super) size: u32,
    pub(super) view: wgpu::TextureView,
    /// Group 2 of the forward pass.
    pub(super) receive: wgpu::BindGroup,
}

pub(super) struct Shadows {
    uniform: wgpu::Buffer,
    sampler: wgpu::Sampler,
    /// Group 0 of the shadow pass.
    pub(super) caster: wgpu::BindGroup,
    /// Only while something casts.
    pub(super) map: Option<Map>,
}

impl Shadows {
    pub(super) fn new(device: &wgpu::Device, pipelines: &Pipelines) -> Self {
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("render3d shadow"),
            size: size_of::<ShadowGpu>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // With a comparison, linear filtering of depth works everywhere (design section 14).
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("render3d shadow"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..wgpu::SamplerDescriptor::default()
        });
        let caster = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("render3d caster"),
            layout: &pipelines.caster_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() }],
        });
        Self { uniform, sampler, caster, map: None }
    }

    /// Write the uniform and have a map of `size`.
    pub(super) fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, pipelines: &Pipelines, size: u32, uniform: &ShadowGpu) {
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(uniform));
        if self.map.as_ref().is_some_and(|m| m.size == size) {
            return;
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("render3d shadow map"),
            size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let receive = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("render3d receive"),
            layout: &pipelines.receive_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        self.map = Some(Map { size, view, receive });
    }
}

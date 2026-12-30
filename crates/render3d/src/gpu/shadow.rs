//! Shadow atlases (directional cascades + point-light cube faces), dynamic caster uniform
//! buffer, and receiver group 2 bind group (bindings 0..=3). One set per device: each window is
//! submitted on its own.

use efeengine_core::bytemuck;
use efeengine_core::wgpu;

use super::pipelines::Pipelines;
use crate::contract::{
    CASTER_ALIGN, CasterGpu, DEPTH_FORMAT, MAX_CASCADES, MAX_CASTER_SLOTS, MAX_SHADOW_POINT_LIGHTS, PreparedShadow, ShadowGpu,
};

pub(super) struct Atlas {
    pub(super) cols: u32,
    pub(super) rows: u32,
    pub(super) tile_size: u32,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) view: wgpu::TextureView,
}

pub(super) struct Shadows {
    uniform: wgpu::Buffer,
    caster_buffer: wgpu::Buffer,
    caster_stride: usize,
    caster_staging: Vec<u8>,
    sampler: wgpu::Sampler,
    /// Group 0 of the shadow passes (dynamic offset per slot).
    pub(super) caster: wgpu::BindGroup,
    /// Directional cascade atlas (`1x1`, `2x1`, or `2x2` grid).
    pub(super) dir_map: Option<Atlas>,
    /// Point-light shadow atlas (`6 x point_count` grid).
    pub(super) point_map: Option<Atlas>,
    /// Lazy 1x1 initialized depth view used when only one of the two atlases is active.
    dummy: Option<wgpu::TextureView>,
    /// Group 2 of the forward pass (bindings 0..=3).
    pub(super) receive: Option<wgpu::BindGroup>,
}

impl Shadows {
    pub(super) fn new(device: &wgpu::Device, pipelines: &Pipelines) -> Self {
        let min_align = device.limits().min_uniform_buffer_offset_alignment as usize;
        let caster_stride = CASTER_ALIGN.max(min_align);
        let caster_size = caster_stride * MAX_CASTER_SLOTS;
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("render3d shadow"),
            size: size_of::<ShadowGpu>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let caster_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("render3d caster"),
            size: caster_size as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // With a comparison, linear filtering of depth works everywhere.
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
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &caster_buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(size_of::<CasterGpu>() as u64),
                }),
            }],
        });
        Self {
            uniform,
            caster_buffer,
            caster_stride,
            caster_staging: vec![0u8; caster_size],
            sampler,
            caster,
            dir_map: None,
            point_map: None,
            dummy: None,
            receive: None,
        }
    }

    pub(super) fn dir_tile_size(&self) -> u32 {
        self.dir_map.as_ref().map_or(0, |m| m.tile_size)
    }

    pub(super) fn point_tile_size(&self) -> u32 {
        self.point_map.as_ref().map_or(0, |m| m.tile_size)
    }

    pub(super) fn caster_offset(&self, slot: usize) -> u32 {
        (slot * self.caster_stride) as u32
    }

    /// Release the directional cascade atlas (and receiver bind group if it was allocated).
    pub(super) fn clear_dir(&mut self) {
        if self.dir_map.take().is_some() {
            self.receive = None;
        }
    }

    /// Release the point-light shadow atlas (and receiver bind group if it was allocated).
    pub(super) fn clear_point(&mut self) {
        if self.point_map.take().is_some() {
            self.receive = None;
        }
    }

    /// Upload shadow uniforms and caster matrices, and ensure both atlases and the receiver bind
    /// group match `shadow`.
    pub(super) fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, pipelines: &Pipelines, shadow: &PreparedShadow) {
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&shadow.uniform));
        let max_2d = device.limits().max_texture_dimension_2d;

        let dir_count = shadow.cascade_count.min(MAX_CASCADES as u32);
        let point_count = shadow.point_count.min(MAX_SHADOW_POINT_LIGHTS as u32);

        let want_dir = if dir_count > 0 && shadow.map_size > 0 {
            let (cols, rows) = match dir_count {
                1 => (1, 1),
                2 => (2, 1),
                _ => (2, 2),
            };
            let tile = shadow.map_size.min(max_2d / cols).max(1);
            Some((cols, rows, tile))
        } else {
            None
        };
        let want_point = if point_count > 0 && shadow.point_map_size > 0 && max_2d >= 6 {
            let tile = shadow.point_map_size.min(max_2d / 6).max(1);
            Some((6, point_count, tile))
        } else {
            None
        };

        // Pack active caster matrices into the pre-allocated staging slice in one upload.
        let mut max_slot = 0usize;
        for c in 0..dir_count as usize {
            let caster = CasterGpu { light_view_projection: shadow.caster_matrices[c] };
            let off = c * self.caster_stride;
            self.caster_staging[off..off + size_of::<CasterGpu>()].copy_from_slice(bytemuck::bytes_of(&caster));
            max_slot = max_slot.max(c + 1);
        }
        for pf in 0..(point_count as usize * 6) {
            let slot = MAX_CASCADES + pf;
            let caster = CasterGpu { light_view_projection: shadow.caster_matrices[slot] };
            let off = slot * self.caster_stride;
            self.caster_staging[off..off + size_of::<CasterGpu>()].copy_from_slice(bytemuck::bytes_of(&caster));
            max_slot = max_slot.max(slot + 1);
        }
        if max_slot > 0 {
            queue.write_buffer(&self.caster_buffer, 0, &self.caster_staging[..max_slot * self.caster_stride]);
        }

        let mut changed = false;
        match want_dir {
            Some((cols, rows, tile)) => {
                let (w, h) = (cols * tile, rows * tile);
                if self.dir_map.as_ref().is_none_or(|m| m.width != w || m.height != h || m.cols != cols || m.rows != rows) {
                    self.dir_map = Some(create_atlas(device, "render3d shadow map", cols, rows, tile));
                    changed = true;
                }
            }
            None => {
                if self.dir_map.take().is_some() {
                    changed = true;
                }
            }
        }
        match want_point {
            Some((cols, rows, tile)) => {
                let (w, h) = (cols * tile, rows * tile);
                if self.point_map.as_ref().is_none_or(|m| m.width != w || m.height != h || m.rows != rows) {
                    self.point_map = Some(create_atlas(device, "render3d point shadow map", cols, rows, tile));
                    changed = true;
                }
            }
            None => {
                if self.point_map.take().is_some() {
                    changed = true;
                }
            }
        }

        if self.dir_map.is_none() && self.point_map.is_none() {
            self.receive = None;
            return;
        }
        if changed || self.receive.is_none() {
            if (self.dir_map.is_none() || self.point_map.is_none()) && self.dummy.is_none() {
                self.dummy = Some(create_dummy_depth(device, queue));
            }
            let dir_view = self.dir_map.as_ref().map(|m| &m.view).or(self.dummy.as_ref());
            let point_view = self.point_map.as_ref().map(|m| &m.view).or(self.dummy.as_ref());
            if let (Some(dir_view), Some(point_view)) = (dir_view, point_view) {
                self.receive = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("render3d receive"),
                    layout: &pipelines.receive_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: self.uniform.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(dir_view) },
                        wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                        wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(point_view) },
                    ],
                }));
            }
        }
    }
}

fn create_atlas(device: &wgpu::Device, label: &str, cols: u32, rows: u32, tile_size: u32) -> Atlas {
    let (width, height) = (cols * tile_size, rows * tile_size);
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: DEPTH_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    Atlas { cols, rows, tile_size, width, height, view }
}

/// Lazily created 1x1 `Depth32Float` cleared once to `1.0` so unbound slots stay initialized on all
/// backends.
fn create_dummy_depth(device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::TextureView {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("render3d shadow dummy"),
        size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: DEPTH_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("render3d shadow dummy clear") });
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("render3d shadow dummy clear"),
        color_attachments: &[],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &view,
            depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
            stencil_ops: None,
        }),
        ..Default::default()
    });
    queue.submit([encoder.finish()]);
    view
}

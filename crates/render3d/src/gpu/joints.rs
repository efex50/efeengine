//! The joint palettes of a frame: one uniform buffer, each skinned draw at its own offset.

use efeengine_core::bytemuck;
use efeengine_core::render::Gpu;
use efeengine_core::wgpu;

use super::pipelines::PALETTE_BYTES;
use crate::contract::{JointGpu, PALETTE_ALIGN, RenderError};

#[derive(Default)]
pub(super) struct Joints {
    buffer: Option<(wgpu::Buffer, wgpu::BindGroup)>,
    /// Bytes written for the draw in progress.
    written: u64,
}

impl Joints {
    /// Write the palettes, growing the buffer geometrically up to `limit` bytes.
    pub(super) fn upload(
        &mut self,
        gpu: &Gpu<'_>,
        layout: &wgpu::BindGroupLayout,
        joints: &[JointGpu],
        limit: u64,
    ) -> Result<u64, RenderError> {
        self.written = 0;
        let bytes: &[u8] = bytemuck::cast_slice(joints);
        let needed = bytes.len() as u64;
        let limit = limit.min(gpu.device.limits().max_buffer_size);
        if needed > limit {
            return Err(RenderError::Budget { what: "joint palettes", needed, limit });
        }
        if needed == 0 {
            return Ok(0);
        }
        let had = self.buffer.as_ref().map_or(0, |(b, _)| b.size());
        if needed > had {
            // never smaller than one binding, whatever the limit
            let size = (had * 2).min(limit).max(needed).max(PALETTE_BYTES);
            let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("render3d joints"),
                size,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("render3d joints"),
                layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &buffer,
                        offset: 0,
                        size: wgpu::BufferSize::new(PALETTE_BYTES),
                    }),
                }],
            });
            self.buffer = Some((buffer, group));
        }
        if let Some((buffer, _)) = &self.buffer {
            gpu.queue.write_buffer(buffer, 0, bytes);
            self.written = needed;
        }
        Ok(needed)
    }

    fn offset(joint: u32) -> u64 {
        u64::from(joint) * size_of::<JointGpu>() as u64
    }

    /// Whether a palette starting at `joint` is usable.
    pub(super) fn holds(&self, joint: u32) -> bool {
        (joint as usize).is_multiple_of(PALETTE_ALIGN) && Self::offset(joint) + PALETTE_BYTES <= self.written
    }

    pub(super) fn bind(&self, pass: &mut wgpu::RenderPass<'_>, joint: u32) -> bool {
        let Some((_, group)) = self.buffer.as_ref().filter(|_| self.holds(joint)) else { return false };
        pass.set_bind_group(3, group, &[Self::offset(joint) as u32]);
        true
    }
}

//! One depth attachment per window, recreated whenever the window's size differs.

use std::collections::BTreeMap;

use efeengine_core::wgpu;

use crate::contract::DEPTH_FORMAT;

#[derive(Debug, Default)]
pub(super) struct Targets {
    windows: BTreeMap<u32, ((u32, u32), wgpu::TextureView)>,
}

impl Targets {
    pub(super) fn depth(&mut self, device: &wgpu::Device, window: u32, size: (u32, u32)) -> &wgpu::TextureView {
        if self.windows.get(&window).is_none_or(|(had, _)| *had != size) {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("render3d depth"),
                size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            self.windows.insert(window, (size, view));
        }
        &self.windows[&window].1
    }

    /// Drop the attachments of windows for which `keep` is false.
    pub(super) fn retain(&mut self, keep: impl Fn(u32) -> bool) {
        self.windows.retain(|&w, _| keep(w));
    }

    pub(super) fn len(&self) -> usize {
        self.windows.len()
    }
}

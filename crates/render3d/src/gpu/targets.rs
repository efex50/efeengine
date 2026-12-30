//! One depth attachment per window, recreated whenever the window's size differs.

use std::collections::BTreeMap;

use efeengine_core::wgpu;

use crate::contract::DEPTH_FORMAT;

#[derive(Debug)]
struct DepthTarget {
    size: (u32, u32),
    sampled: bool,
    generation: u64,
    view: wgpu::TextureView,
}

#[derive(Debug, Default)]
pub(super) struct Targets {
    next_generation: u64,
    windows: BTreeMap<u32, DepthTarget>,
}

impl Targets {
    /// Return `(view, generation)`, adding `TEXTURE_BINDING` lazily once a window needs sampled
    /// depth (for decals). Keeping `sampled` sticky avoids reallocating on toggling frames.
    pub(super) fn depth_with_usage(
        &mut self,
        device: &wgpu::Device,
        window: u32,
        size: (u32, u32),
        need_sampled: bool,
    ) -> (&wgpu::TextureView, u64) {
        let recreate = self.windows.get(&window).is_none_or(|t| t.size != size || (need_sampled && !t.sampled));
        if recreate {
            let sampled = need_sampled || self.windows.get(&window).is_some_and(|t| t.sampled);
            let usage = if sampled {
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING
            } else {
                wgpu::TextureUsages::RENDER_ATTACHMENT
            };
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("render3d depth"),
                size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            self.next_generation = self.next_generation.wrapping_add(1).max(1);
            self.windows.insert(window, DepthTarget { size, sampled, generation: self.next_generation, view });
        }
        let entry = &self.windows[&window];
        (&entry.view, entry.generation)
    }

    /// Drop the attachments of windows for which `keep` is false.
    pub(super) fn retain(&mut self, keep: impl Fn(u32) -> bool) {
        self.windows.retain(|&w, _| keep(w));
    }

    pub(super) fn len(&self) -> usize {
        self.windows.len()
    }
}

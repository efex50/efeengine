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
    viewmodel: BTreeMap<u32, DepthTarget>,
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
            let view = create_depth_view(device, "render3d depth", size, usage);
            self.next_generation = self.next_generation.wrapping_add(1).max(1);
            self.windows.insert(window, DepthTarget { size, sampled, generation: self.next_generation, view });
        }
        let entry = &self.windows[&window];
        (&entry.view, entry.generation)
    }

    /// Return the lazy per-window depth attachment used to render viewmodels without overwriting
    /// world depth.
    pub(super) fn viewmodel_depth(&mut self, device: &wgpu::Device, window: u32, size: (u32, u32)) -> &wgpu::TextureView {
        if self.viewmodel.get(&window).is_none_or(|t| t.size != size) {
            let view = create_depth_view(device, "render3d viewmodel depth", size, wgpu::TextureUsages::RENDER_ATTACHMENT);
            self.next_generation = self.next_generation.wrapping_add(1).max(1);
            self.viewmodel.insert(window, DepthTarget { size, sampled: false, generation: self.next_generation, view });
        }
        &self.viewmodel[&window].view
    }

    /// Drop only the world depth target of `window` (when post-processing owns world depth).
    #[cfg(feature = "shader-registry")]
    pub(super) fn drop_window_depth(&mut self, window: u32) {
        self.windows.remove(&window);
    }

    /// Drop the viewmodel depth target of `window` when it is no longer needed.
    pub(super) fn drop_viewmodel(&mut self, window: u32) {
        self.viewmodel.remove(&window);
    }

    /// Drop every window's viewmodel depth target (when the scene has no viewmodels).
    pub(super) fn clear_viewmodel(&mut self) {
        self.viewmodel.clear();
    }

    /// Drop the attachments of windows for which `keep` is false.
    pub(super) fn retain(&mut self, keep: impl Fn(u32) -> bool) {
        self.windows.retain(|&w, _| keep(w));
        self.viewmodel.retain(|&w, _| keep(w));
    }

    pub(super) fn len(&self) -> usize {
        self.windows.len() + self.viewmodel.len()
    }
}

fn create_depth_view(device: &wgpu::Device, label: &str, size: (u32, u32), usage: wgpu::TextureUsages) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

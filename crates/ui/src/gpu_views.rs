//! GPU views for Draw2D backends (the fallback UI) in wgpu mode: a `GpuPrepare` hook paints each
//! requested view into its own texture and attaches it under a GPU texture handle, which the
//! backend draws like any other quad. SDL mode never runs the hook, so the backend keeps its
//! placeholder there.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use efeengine_core::prelude::TextureHandle;
use efeengine_core::render::{Gpu, GpuAttachments, Textures};
use efeengine_core::wgpu;

use crate::backend::{GpuViewRequest, UiBackend};
use crate::id::WidgetId;
use crate::painter::{UiPainters, ViewTarget};

/// Painters write linear colour, the hardware encodes (API.md section 17.2).
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

struct View {
    handle: TextureHandle,
    texture: wgpu::Texture,
    /// The size and scale bits the painter's `resize` last saw.
    seen: ((u32, u32), u32),
}

#[derive(Default)]
pub(crate) struct GpuViewHost {
    views: HashMap<(u32, WidgetId), View>,
    live: HashSet<(u32, WidgetId)>,
    warned: HashSet<Arc<str>>,
}

impl GpuViewHost {
    /// Paints the views of one window's backend and hands it their textures. Call for every
    /// backend, then [`finish`](Self::finish).
    pub fn window(
        &mut self,
        window: u32,
        backend: &mut dyn UiBackend,
        painters: &UiPainters,
        gpu: &Gpu,
        textures: &mut Textures,
        attach: &mut GpuAttachments,
    ) {
        let mut encoder = None;
        let mut handles = HashMap::new();
        for r in backend.gpu_view_requests() {
            let key = (window, r.widget);
            if !painters.contains(&r.painter) {
                if self.warned.insert(r.painter.clone()) {
                    efeengine_core::prelude::global_warn(&format!(
                        "[efeengine-ui] GPU view uses painter \"{}\" but none is registered (add_ui_painter); the view stays transparent",
                        r.painter
                    ));
                }
                continue;
            }
            if r.visible && self.fits(gpu, &r) {
                let enc = encoder.get_or_insert_with(|| gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default()));
                self.paint(key, &r, painters, gpu, enc, textures, attach);
            }
            // A view scrolled out of sight keeps its texture without being painted.
            if let Some(v) = self.views.get(&key) {
                self.live.insert(key);
                handles.insert(r.widget, v.handle);
            }
        }
        if let Some(enc) = encoder {
            gpu.queue.submit([enc.finish()]);
        }
        backend.set_gpu_view_textures(&handles);
    }

    /// Frees the textures of views no backend asked for this frame.
    pub fn finish(&mut self, textures: &mut Textures) {
        let live = std::mem::take(&mut self.live);
        self.views.retain(|key, v| {
            let keep = live.contains(key);
            if !keep {
                textures.remove(v.handle);
            }
            keep
        });
    }

    fn fits(&self, gpu: &Gpu, r: &GpuViewRequest) -> bool {
        let max = gpu.device.limits().max_texture_dimension_2d;
        (1..=max).contains(&r.size.0) && (1..=max).contains(&r.size.1)
    }

    #[allow(clippy::too_many_arguments)] // one view's paint: what, with what, into what
    fn paint(
        &mut self,
        key: (u32, WidgetId),
        r: &GpuViewRequest,
        painters: &UiPainters,
        gpu: &Gpu,
        encoder: &mut wgpu::CommandEncoder,
        textures: &mut Textures,
        attach: &mut GpuAttachments,
    ) {
        let seen = (r.size, r.scale.to_bits());
        let resized = self.views.get(&key).is_none_or(|v| v.seen != seen);
        if self.views.get(&key).is_none_or(|v| v.seen.0 != r.size) {
            let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("efeengine-ui gpu view"),
                size: wgpu::Extent3d { width: r.size.0, height: r.size.1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let handle = self.views.get(&key).map_or_else(|| textures.add_gpu(r.size.0, r.size.1), |v| v.handle);
            if attach.attach(textures, handle, texture.clone()).is_err() {
                return;
            }
            self.views.insert(key, View { handle, texture, seen });
        }
        let Some(v) = self.views.get_mut(&key) else { return };
        v.seen = seen;
        let view = v.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let target = ViewTarget { view: &view, format: FORMAT, size: r.size, scale: r.scale, widget: r.widget };
        let _ = painters.with(&r.painter, |p| {
            if resized {
                p.resize(gpu, &target);
            }
            p.paint(gpu, encoder, &target);
        });
    }
}

#[cfg(all(test, feature = "fallback", not(target_arch = "wasm32")))]
mod tests;

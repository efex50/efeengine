//! [`MapRenderer`]: draws the world map first, then delegates sprites and debug draw to an owned
//! [`SpriteRenderer`]. Supports deferred map loading via [`MapSlot`].

use std::sync::Arc;

use efeengine_core::prelude::TextureHandle;
use efeengine_core::render::{Frame2D, Gpu, Renderer2D, SpriteRenderer, Target, TextureChanges};
use efeengine_core::wgpu;

use super::gpu::MapGpu;
use crate::view::{MapSlot, SharedMapView};

/// A [`Renderer2D`] that draws provinces, occupation stripes and anti-aliased borders from a
/// [`MapSlot`], followed by everything the built-in [`SpriteRenderer`] draws.
pub struct MapRenderer {
    slot: MapSlot,
    sprites: SpriteRenderer,
    gpu: Option<MapGpu>,
}

impl MapRenderer {
    /// Creates a map renderer using nearest-neighbour filtering for sprites.
    pub fn new(view: SharedMapView) -> Self {
        Self { slot: MapSlot::filled(view), sprites: SpriteRenderer::new(), gpu: None }
    }

    /// Creates a map renderer attached to a [`MapSlot`] that may start empty until loaded.
    pub fn pending(slot: MapSlot) -> Self {
        Self { slot, sprites: SpriteRenderer::new(), gpu: None }
    }

    /// Creates a map renderer wrapping a caller-configured [`SpriteRenderer`].
    pub fn with_sprite_renderer(view: SharedMapView, sprites: SpriteRenderer) -> Self {
        Self { slot: MapSlot::filled(view), sprites, gpu: None }
    }

    /// Total number of province state texture uploads performed so far.
    pub fn state_uploads(&self) -> u64 {
        self.gpu.as_ref().map_or(0, |g| g.state_uploads)
    }

    /// Total number of static mesh/border uploads performed so far (one per `init` or map swap).
    pub fn mesh_uploads(&self) -> u64 {
        self.gpu.as_ref().map_or(0, |g| g.mesh_uploads)
    }

    /// Index of the LOD selected on the most recent rendered frame.
    pub fn active_lod(&self) -> usize {
        self.gpu.as_ref().map_or(0, |g| g.active_lod)
    }

    /// Total number of frames where the map was actually drawn (frames with a camera and non-empty target).
    pub fn map_draws(&self) -> u64 {
        self.gpu.as_ref().map_or(0, |g| g.map_draws)
    }
}

impl Renderer2D for MapRenderer {
    fn init(&mut self, gpu: &Gpu<'_>) {
        self.sprites.init(gpu);
        if let Some(shared) = self.slot.get() {
            let view = shared.lock();
            self.gpu = Some(MapGpu::new(gpu, &view));
        }
    }

    fn resize(&mut self, gpu: &Gpu<'_>) {
        self.sprites.resize(gpu);
        if let Some(state) = &mut self.gpu {
            state.resize(gpu);
        }
    }

    fn attach_gpu_texture(&mut self, gpu: &Gpu<'_>, handle: TextureHandle, texture: &wgpu::Texture) {
        self.sprites.attach_gpu_texture(gpu, handle, texture);
    }

    fn render(&mut self, gpu: &Gpu<'_>, target: &Target<'_>, frame: &Frame2D, textures: &TextureChanges) {
        let Some(camera) = &frame.camera else {
            self.sprites.render(gpu, target, frame, textures);
            return;
        };
        if gpu.size.0 == 0 || gpu.size.1 == 0 {
            self.sprites.render(gpu, target, frame, textures);
            return;
        }

        let Some(shared) = self.slot.get() else {
            self.sprites.render(gpu, target, frame, textures);
            return;
        };

        // Lock only long enough to notice map swaps or upload changed province states.
        {
            let view = shared.lock();
            let rebuild = self.gpu.as_ref().is_none_or(|g| !Arc::ptr_eq(&g.map, &view.map));
            if rebuild {
                self.gpu = Some(MapGpu::new(gpu, &view));
            } else if let Some(state) = &mut self.gpu {
                state.sync_state(gpu, &view);
            }
        }

        if let Some(state) = &mut self.gpu {
            state.render_map(gpu, target, camera);
        }

        let overlay_target = Target { view: target.view, clear: false };
        self.sprites.render(gpu, &overlay_target, frame, textures);
    }
}

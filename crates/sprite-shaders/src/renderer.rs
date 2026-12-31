//! [`Renderer2D`] wrapper that interleaves custom sprite shader quads into the built-in
//! [`SpriteRenderer`] pass by `SpriteQuad::layer`.

use efeengine_core::prelude::TextureHandle;
use efeengine_core::render::{Frame2D, Gpu, Renderer2D, SpriteRenderer, Target, TextureChanges};
use efeengine_core::wgpu;
use efeengine_shaders::ShaderRegistry;

use crate::frame::PublishedSpriteFrame;
use crate::gpu::SpriteGpu;
use crate::limits::{MAX_SPRITE_BUFFER_BYTES, SpriteShaderDiagnostics};

/// Wraps [`SpriteRenderer`] and executes custom sprite shader quads as a
/// [`SpriteLayerHook`](efeengine_core::render::SpriteLayerHook) inside the built-in sprite pass.
///
/// Each shader quad draws on its `SpriteQuad::layer`, after sprites and quad batches on that layer
/// and before sprites of higher layers. `Frame2D::draw` debug geometry stays above all layers.
pub struct ShaderSpriteRenderer {
    base: SpriteRenderer,
    registry: ShaderRegistry,
    published: PublishedSpriteFrame,
    diagnostics: SpriteShaderDiagnostics,
    buffer_budget: u64,
    device_epoch: u64,
    gpu: Option<SpriteGpu>,
}

impl ShaderSpriteRenderer {
    pub(crate) fn new(base: SpriteRenderer, registry: ShaderRegistry, published: PublishedSpriteFrame) -> Self {
        Self {
            base,
            registry,
            published,
            diagnostics: SpriteShaderDiagnostics::new(),
            buffer_budget: MAX_SPRITE_BUFFER_BYTES,
            device_epoch: 0,
            gpu: None,
        }
    }

    pub(crate) fn with_diagnostics(mut self, diagnostics: SpriteShaderDiagnostics) -> Self {
        self.diagnostics = diagnostics;
        self
    }

    /// Construct a renderer directly for offscreen tests driven by hand-made frames.
    #[doc(hidden)]
    pub fn for_test(base: SpriteRenderer, registry: ShaderRegistry, published: PublishedSpriteFrame) -> Self {
        Self::new(base, registry, published)
    }

    /// Override the combined sprite GPU buffer byte limit (tests only).
    #[doc(hidden)]
    pub fn set_buffer_budget(&mut self, max_bytes: u64) {
        self.buffer_budget = max_bytes;
        if let Some(gpu) = &mut self.gpu {
            gpu.set_buffer_budget(max_bytes);
        }
    }

    /// Clone the shared diagnostics handle populated by this renderer.
    pub fn diagnostics(&self) -> SpriteShaderDiagnostics {
        self.diagnostics.clone()
    }

    /// Number of group-2 texture bind groups built since the last `init` (tests only).
    #[doc(hidden)]
    pub fn texture_bind_rebuilds(&self) -> u64 {
        self.gpu.as_ref().map_or(0, SpriteGpu::texture_bind_rebuilds)
    }
}

impl Renderer2D for ShaderSpriteRenderer {
    fn init(&mut self, gpu: &Gpu<'_>) {
        self.base.init(gpu);
        // New device or explicit re-init: drop every cached object, pipeline, pending job and latch.
        self.device_epoch = self.device_epoch.wrapping_add(1);
        self.gpu = Some(SpriteGpu::new(gpu, self.device_epoch, self.buffer_budget));
        self.diagnostics.clear();
    }

    fn resize(&mut self, gpu: &Gpu<'_>) {
        self.base.resize(gpu);
    }

    fn attach_gpu_texture(&mut self, gpu: &Gpu<'_>, handle: TextureHandle, texture: &wgpu::Texture) {
        self.base.attach_gpu_texture(gpu, handle, texture);
    }

    fn render(&mut self, gpu: &Gpu<'_>, target: &Target<'_>, frame: &Frame2D, textures: &TextureChanges) {
        let sprite_frame = self.published.get();
        let reporter = self.registry.reporter();
        let state = self.gpu.get_or_insert_with(|| {
            self.device_epoch = self.device_epoch.wrapping_add(1);
            SpriteGpu::new(gpu, self.device_epoch, self.buffer_budget)
        });
        state.begin_render(sprite_frame, reporter);
        self.base.render_with(gpu, target, frame, textures, state);
        state.finish_render(&self.diagnostics);
    }
}

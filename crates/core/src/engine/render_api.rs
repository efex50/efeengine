//! Renderers, overlays and GPU hooks.

use super::*;

impl Engine {
    /// Install the 2D renderer (replaces the default [`SpriteRenderer`](rendering::SpriteRenderer)
    /// and any [`CustomRenderer`]). If the GPU is already up, `init` runs at once; otherwise
    /// when it comes up.
    pub fn set_renderer_2d<R2: Renderer2D>(&mut self, renderer: R2) {
        let gpu = self.gpu.as_ref().map(|g| g.gpu());
        let builtin = std::any::TypeId::of::<R2>() == std::any::TypeId::of::<rendering::SpriteRenderer>();
        self.renderer.set_2d(Box::new(renderer), builtin, gpu.as_ref());
    }

    /// Install the 3D renderer (replaces any [`CustomRenderer`]). It runs before the 2D one on
    /// frames with an active perspective camera. `init` as in [`Engine::set_renderer_2d`].
    pub fn set_renderer_3d(&mut self, renderer: impl Renderer3D) {
        let gpu = self.gpu.as_ref().map(|g| g.gpu());
        self.renderer.set_3d(Box::new(renderer), gpu.as_ref());
    }

    /// Install a [`CustomRenderer`]: it gets the whole frame and surface and replaces both the
    /// 2D and the 3D renderer until one of those is set again. `init` as in
    /// [`Engine::set_renderer_2d`].
    pub fn set_renderer(&mut self, renderer: impl CustomRenderer) {
        let gpu = self.gpu.as_ref().map(|g| g.gpu());
        self.renderer.set_custom(Box::new(renderer), gpu.as_ref());
    }

    /// Add a [`RenderOverlay`]: drawn on top of the renderer's output every rendered frame, in
    /// add order. If the GPU is already up, `init` runs at once; otherwise when it comes up.
    /// Never called without a GPU (headless).
    pub fn add_render_overlay(&mut self, overlay: impl RenderOverlay) -> &mut Self {
        let mut overlay: Box<dyn RenderOverlay> = Box::new(overlay);
        if let Some(gpu) = &self.gpu {
            overlay.init(&gpu.gpu());
            for id in gpu.windows.keys() {
                if let Some(g) = gpu.gpu_for(*id) {
                    overlay.init(&g);
                }
            }
        }
        self.overlays.push(overlay);
        self
    }

    /// Runs `f` once, when graphics came up and the mode is known (`GraphicsMode::Wgpu` or `Sdl`;
    /// what `auto` resolved to), before the render overlays get their GPU `init` and before the
    /// first frame, so `f` may add overlays suited to the mode. Never runs without graphics
    /// (headless, or a failed init). Add it during setup.
    pub fn on_graphics_ready(&mut self, f: impl FnOnce(&mut Engine, crate::config::GraphicsMode) + 'static) -> &mut Self {
        self.graphics_hooks.push(Box::new(f));
        self
    }

    pub(super) fn run_graphics_hooks(&mut self, mode: crate::config::GraphicsMode) {
        for h in std::mem::take(&mut self.graphics_hooks) {
            h(self, mode);
        }
    }

    /// Add a [`Draw2DOverlay`]: extra 2D drawing over the frame through [`Draw2D`](rendering::Draw2D),
    /// in the wgpu and in the SDL mode, for every rendered window (SDL mode: the main one). Drawn after
    /// the [`RenderOverlay`]s, in add order. Never called without a window (headless). Texture
    /// changes from before the first rendered frame are visible to it; add overlays during setup.
    pub fn add_draw2d_overlay(&mut self, overlay: impl rendering::Draw2DOverlay) -> &mut Self {
        self.overlays_2d.add(Box::new(overlay));
        self
    }

    /// Add a Draw2DOverlay for world-space layers: drawn after the renderers and BEFORE the RenderOverlays (iced UI) and the other Draw2DOverlays, so menus and HUD stay on top of it. Same modes and rules as add_draw2d_overlay. Add during setup.
    pub fn add_world_overlay(&mut self, overlay: impl rendering::Draw2DOverlay) -> &mut Self {
        self.world_overlays_2d.add(Box::new(overlay));
        self
    }

    /// Add a [`GpuPrepare`](rendering::GpuPrepare) hook: runs on the main thread right before
    /// the renderers draw each frame (wgpu mode only), allowing plugins to update GPU-owned
    /// textures. The hook attaches a `wgpu::Texture` through the [`GpuAttachments`](rendering::GpuAttachments)
    /// it receives (never through [`Textures`]); the engine then forwards it on the main thread to
    /// the renderers and 2D overlays before `SpriteRenderer` and overlays sample it.
    pub fn add_gpu_prepare(&mut self, hook: impl rendering::GpuPrepare) -> &mut Self {
        self.gpu_prepares.push(Box::new(hook));
        self
    }

    /// Add an [`InputFilter`]: asked about every raw input event (also in headless mode and for
    /// injected events) before `InputState::apply`, in add order; any `Captured` marks the
    /// event (`InputEvent::captured`).
    pub fn add_input_filter(&mut self, f: impl InputFilter) -> &mut Self {
        self.input_filters.push(Box::new(f));
        self
    }
}

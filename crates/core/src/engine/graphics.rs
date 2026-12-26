//! Graphics initialisation.

use super::*;

impl Engine {
    /// Create the GPU context and the surface, then `init` the renderer. Without a window
    /// (headless) there is nothing to do; a failure is logged and the engine keeps ticking
    /// without rendering.
    pub async fn init_graphics(&mut self) {
        use crate::config::GpuMode;
        self.logger.info("Initializing Graphics Context...");
        let mode = GpuMode::effective();
        let offscreen = self.config.offscreen;
        #[cfg(not(target_arch = "wasm32"))]
        if mode == GpuMode::Sdl && offscreen {
            self.logger.warn("gpu mode \"sdl\" needs a window; offscreen rendering uses wgpu");
        } else if mode == GpuMode::Sdl {
            match self.init_sdl_mode() {
                Ok(()) => {
                    self.run_graphics_hooks(crate::config::GraphicsMode::Sdl);
                    self.logger.info("Graphics Context Initialized (SDL mode)!");
                }
                Err(e) => self.logger.error(&format!("graphics init failed: {e}")),
            }
            return;
        }
        #[cfg(target_arch = "wasm32")]
        if mode == GpuMode::Sdl {
            self.logger.warn("gpu mode \"sdl\" does not exist on the web (SDL_Renderer is native only); using wgpu");
        }
        match GpuContext::new(&self.windows, offscreen).await {
            Ok(gpu) => {
                self.run_graphics_hooks(crate::config::GraphicsMode::Wgpu);
                self.renderer.init(&gpu.gpu());
                for o in &mut self.overlays {
                    o.init(&gpu.gpu());
                }
                self.gpu = Some(gpu);
                self.sync_window_surfaces();
                self.logger.info("Graphics Context Initialized!");
            }
            #[cfg(not(target_arch = "wasm32"))]
            Err(e) if mode == GpuMode::Auto && !self.windows.is_headless() => {
                self.logger.warn(&format!("no usable wgpu graphics ({e}); falling back to SDL mode (2D only)"));
                match self.init_sdl_mode() {
                    Ok(()) => {
                        self.run_graphics_hooks(crate::config::GraphicsMode::Sdl);
                        self.logger.info("Graphics Context Initialized (SDL mode)!");
                    }
                    Err(e2) => self.logger.error(&format!("graphics init failed: wgpu: {e}; SDL: {e2}")),
                }
            }
            Err(e) => self.logger.error(&format!("graphics init failed: {e}")),
        }
    }

    /// Create the window's `SDL_Renderer` (SDL mode).
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn init_sdl_mode(&mut self) -> Result<(), String> {
        // SDL mode draws the main window only (an `SDL_Renderer` owns its textures, so every window
        // would need its own texture table): close secondary windows opened before graphics came up.
        let extra: Vec<WindowId> = self.windows.secondary().to_vec();
        if !extra.is_empty() {
            self.logger.error(&format!(
                "SDL mode (SDL_Renderer) draws the main window only; closing {} secondary window(s). Use the wgpu modes for multiple windows",
                extra.len()
            ));
            for id in extra {
                self.close_window(id);
            }
        }
        let window = self.windows.sdl_window_ptr(WindowId::MAIN);
        let keepalive = self.windows.keepalive(WindowId::MAIN);
        // SAFETY: the pointer is null (an error) or the live main window of `self.windows`, and
        // `SdlMode` keeps that window alive for as long as the renderer.
        let draw = unsafe { rendering::SdlDraw2D::for_window(window) }?;
        crate::global_info(&format!("graphics backend: SDL_Renderer ({})", draw.renderer_name()));
        self.sdl = Some(rendering::SdlMode::new(draw, keepalive));
        Ok(())
    }
}

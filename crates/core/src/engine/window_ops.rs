//! Secondary windows and window events.

use super::*;

impl Engine {
    /// Open a secondary window (`WindowDesc`): the id is returned at once; the window gets its
    /// first `Resized` / `ScaleFactorChanged` and a `Created` event in the next frame. The GPU
    /// surface is made now when graphics is up, else when it comes up. Fails when the platform
    /// cannot open the window, or in SDL mode (`docs/MULTI_WINDOW.md`).
    ///
    /// ```no_run
    /// # #[cfg(feature = "client")]
    /// # fn main() -> Result<(), efeengine_core::engine::error::EngineError> {
    /// use efeengine_core::prelude::*;
    /// use efeengine_core::window::WindowDesc;
    /// let mut engine = Engine::new("game")?;
    /// let map = engine.create_window(WindowDesc::new("Map").web_element("#sidebar").size(320, 240))?;
    /// engine.world_mut().spawn((Camera::new_2d().target(map), Transform::default()));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "client"))]
    /// # fn main() {}
    /// ```
    pub fn create_window(&mut self, desc: WindowDesc) -> Result<WindowId, EngineError> {
        let id = self.commands.alloc_window();
        self.open_window(id, desc)?;
        Ok(id)
    }

    pub(super) fn open_window(&mut self, id: WindowId, desc: WindowDesc) -> Result<(), EngineError> {
        #[cfg(all(feature = "client", not(target_arch = "wasm32")))]
        if self.sdl.is_some() {
            return Err(EngineError::Window(
                "SDL mode (SDL_Renderer) draws the main window only; use a wgpu GPU mode for more windows".into(),
            ));
        }
        #[cfg(target_os = "android")]
        {
            let _ = &desc;
            return Err(EngineError::Window("secondary windows are not supported on Android".into()));
        }
        #[cfg(target_arch = "wasm32")]
        if desc.web == crate::window::WebTarget::Popup {
            #[cfg(feature = "client")]
            match self.gpu.as_ref() {
                None => {
                    return Err(EngineError::Window("popup windows need graphics up: open them after the game has started".into()));
                }
                Some(gpu) if gpu.backend() == wgpu::Backend::Gl => {
                    return Err(EngineError::Window(
                        "Not Supported: popup windows need WebGPU; this page runs on WebGL2 (graphicsBackend)".into(),
                    ));
                }
                Some(_) => {}
            }
            #[cfg(not(feature = "client"))]
            return Err(EngineError::Window("Not Supported: popup windows need the client feature and WebGPU".into()));
        }
        self.windows.create_window(id, &desc)?;
        self.state.windows.insert(id, desc.size);
        let deferred = self.windows.defers_created(id);
        if !deferred {
            self.windows.inject(InputEvent::with_time(InputEventKind::Window(WindowEvent::Created), 0, id));
        }
        #[cfg(feature = "client")]
        if self.gpu.is_some() && !deferred {
            // Immediate surface creation: if a canvas already has an incompatible context, fail cleanly.
            if let Err(e) = self.add_window_surface(id) {
                self.windows.close_window(id);
                self.state.windows.remove(id);
                return Err(EngineError::Window(e));
            }
        }
        #[cfg(not(feature = "client"))]
        let _ = deferred;
        Ok(())
    }

    #[cfg(feature = "client")]
    /// A [`CustomRenderer`] is installed: it draws the main window only (secondary windows are
    /// cleared), so tools that need a second window with content (the in-game editor) check this.
    pub fn has_custom_renderer(&self) -> bool {
        self.renderer.has_custom()
    }

    /// Close a secondary window: its surface, camera targets and UI go away; a `Closed` event is
    /// delivered next frame. Ignored for the main window (use `commands.quit()`) and unknown ids.
    pub fn close_window(&mut self, id: WindowId) {
        if id.is_main() || !self.windows.exists(id) {
            return;
        }
        // The surface must go before the window it was created from.
        #[cfg(feature = "client")]
        if let Some(gpu) = &mut self.gpu {
            gpu.remove_window(id);
        }
        self.windows.close_window(id);
        self.state.windows.remove(id);
        self.windows.inject(InputEvent::with_time(InputEventKind::Window(WindowEvent::Closed), 0, id));
    }

    pub(super) fn handle_window_event(&mut self, ev: &InputEvent) {
        let InputEventKind::Window(w) = &ev.kind else { return };
        let id = ev.window;
        self.state.windows.apply(id, w);
        match *w {
            #[cfg(feature = "client")]
            WindowEvent::Resized { width, height } => self.resize_surface(id, (width, height)),
            #[cfg(feature = "client")]
            WindowEvent::ScaleFactorChanged { scale } => self.rescale_surface(id, scale),
            #[cfg(not(feature = "client"))]
            WindowEvent::Resized { .. } | WindowEvent::ScaleFactorChanged { .. } => {}
            #[cfg(all(feature = "client", target_os = "android"))]
            WindowEvent::Hidden(true) if id.is_main() => {
                if let Some(gpu) = &mut self.gpu {
                    gpu.drop_surface();
                }
            }
            WindowEvent::Focused(_)
            | WindowEvent::Hidden(_)
            | WindowEvent::FullscreenChanged(_)
            | WindowEvent::PointerLockChanged(_)
            | WindowEvent::SafeAreaChanged { .. } => {}
            #[cfg(feature = "client")]
            WindowEvent::Created => {
                if !id.is_main() {
                    self.sync_window_surfaces();
                }
            }
            #[cfg(not(feature = "client"))]
            WindowEvent::Created => {}
            WindowEvent::Closed => {
                // Backend-initiated close (e.g. popup blocked or timed out before opening): drop
                // state without re-emitting a duplicate `Closed`.
                if !id.is_main() && self.windows.exists(id) {
                    #[cfg(feature = "client")]
                    if let Some(gpu) = &mut self.gpu {
                        gpu.remove_window(id);
                    }
                    self.windows.close_window(id);
                    self.state.windows.remove(id);
                }
            }
            WindowEvent::CloseRequested => {
                if id.is_main() {
                    self.logger.info("close requested");
                    self.request_shutdown();
                } else {
                    // The event is delivered to the game this frame; the window goes now.
                    self.close_window(id);
                }
            }
        }
    }
}

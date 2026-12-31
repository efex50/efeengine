//! Window surfaces and per-frame rendering.

use super::*;

impl Engine {
    /// Create the GPU surface for secondary window `id` and run overlay `init` for it.
    pub(super) fn add_window_surface(&mut self, id: WindowId) -> Result<(), String> {
        let Some(gpu) = &mut self.gpu else { return Ok(()) };
        if gpu.windows.contains_key(&id.0) {
            return Ok(());
        }
        let size = self.windows.size(id);
        let scale = self.windows.scale_factor(id);
        gpu.add_window(&self.windows, id, size, scale)?;
        if let Some(g) = gpu.gpu_for(id.0) {
            for o in &mut self.overlays {
                o.init(&g);
            }
        }
        Ok(())
    }

    /// Give every open secondary window a GPU surface (and the overlays their `init` for it).
    pub(super) fn sync_window_surfaces(&mut self) {
        if self.gpu.is_none() {
            return;
        }
        let ids: Vec<WindowId> = self.windows.secondary().to_vec();
        let mut close_failed = Vec::new();
        for id in ids {
            if self.gpu.as_ref().is_some_and(|g| g.windows.contains_key(&id.0)) {
                continue;
            }
            #[cfg(target_arch = "wasm32")]
            if !self.windows.has_surface_target(id) {
                continue;
            }
            if let Err(e) = self.add_window_surface(id) {
                self.logger.error(&format!("window {}: no GPU surface ({e}); it will stay blank", id.0));
                if self.windows.defers_created(id) {
                    close_failed.push(id);
                }
            }
        }
        for id in close_failed {
            self.close_window(id);
        }
    }

    /// Reconfigure the surface of `window` and tell the renderer / overlays.
    pub(super) fn resize_surface(&mut self, window: WindowId, size: (u32, u32)) {
        let Some(gpu) = &mut self.gpu else { return };
        if window.is_main() {
            if gpu.resize(size) {
                self.renderer.resize(&gpu.gpu());
                for o in &mut self.overlays {
                    o.resize(&gpu.gpu());
                }
            }
        } else if gpu.resize_window(window, size)
            && let Some(g) = gpu.gpu_for(window.0)
        {
            for o in &mut self.overlays {
                o.resize(&g);
            }
        }
    }

    /// Acquire each window's surface, let the renderer draw its part of the frame, present. Skipped
    /// without a GPU (headless, failed init). If no window could be drawn, the frame's texture
    /// changes are put back so the renderer still sees them once.
    pub(super) fn render_frame_to_surface(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(sdl) = &mut self.sdl {
            let (w, h) = self.windows.size(WindowId::MAIN);
            if w > 0 && h > 0 && self.state.resources.contains::<RenderFrame>() {
                let frame = self.state.resources.get::<RenderFrame>().expect("RenderFrame resource");
                let scale = self.windows.scale_factor(WindowId::MAIN) as f32;
                sdl.render(
                    &frame,
                    self.renderer.has_custom(),
                    self.renderer.has_installed_2d(),
                    !self.overlays.is_empty(),
                    &mut self.world_overlays_2d,
                    &mut self.overlays_2d,
                    scale,
                );
            } else if let (Some(f), Some(t)) = (
                self.state.resources.get_mut::<RenderFrame>().map(|f| std::mem::take(&mut f.textures)),
                self.state.resources.get_mut::<Textures>(),
            ) {
                t.requeue(f);
            }
            return;
        }
        let Engine {
            renderer, overlays, overlays_2d, world_overlays_2d, gpu_prepares, gpu_attachments, gpu, state, logger, windows, ..
        } = self;
        let Some(gpu) = gpu else { return };
        if !state.resources.contains::<RenderFrame>() {
            return;
        }
        if !gpu_prepares.is_empty() && !gpu.is_suspended() {
            let extra = {
                let g = gpu.gpu();
                state.resources.get_mut::<Textures>().map(|mut textures| {
                    for p in gpu_prepares.iter_mut() {
                        p.prepare(&g, textures, gpu_attachments);
                    }
                    textures.drain_changes()
                })
            };
            // Attached GPU textures reach every renderer and 2D overlay (shared by all windows)
            // here, on the main thread, before any window is drawn or skipped.
            for (h, tex) in gpu_attachments.take() {
                let g = gpu.gpu();
                renderer.attach_gpu_texture(&g, h, &tex);
                world_overlays_2d.attach_gpu_texture(&g, h, &tex);
                overlays_2d.attach_gpu_texture(&g, h, &tex);
            }
            if let Some(extra) = extra
                && !extra.is_empty()
                && let Some(frame) = state.resources.get_mut::<RenderFrame>()
            {
                frame.textures.merge(extra);
            }
        }
        // The frame's texture changes go to the first window that gets drawn; later windows get none.
        let mut delivered = false;
        let mut warnings = state.resources.remove::<RenderWarnings>().unwrap_or_default();
        let main_hidden = cfg!(target_os = "android") && state.windows.main().hidden;
        if !main_hidden {
            #[cfg(target_os = "android")]
            let surface_ready = match gpu.ensure_main_surface(windows) {
                crate::engine::render::gpu::EnsureSurface::Ready => true,
                crate::engine::render::gpu::EnsureSurface::Recreated => {
                    renderer.resize(&gpu.gpu());
                    for o in overlays.iter_mut() {
                        o.resize(&gpu.gpu());
                    }
                    true
                }
                crate::engine::render::gpu::EnsureSurface::Missing => false,
            };
            #[cfg(not(target_os = "android"))]
            let surface_ready = {
                let _ = windows;
                true
            };
            let size = (gpu.config.width, gpu.config.height);
            if surface_ready && !gpu.is_suspended() && size.0 > 0 && size.1 > 0 {
                let output = match gpu.acquire() {
                    Acquired::Frame(f) => Some(f),
                    Acquired::Reconfigured => {
                        renderer.resize(&gpu.gpu());
                        for o in overlays.iter_mut() {
                            o.resize(&gpu.gpu());
                        }
                        None
                    }
                    Acquired::Skip => None,
                    Acquired::Invalid => {
                        logger.error("Render error: surface texture validation failed");
                        None
                    }
                };
                if let Some(output) = output {
                    let view = gpu.view(&output);
                    {
                        let frame = state.resources.get::<RenderFrame>().expect("RenderFrame resource");
                        renderer.render(&gpu.gpu(), &view, &frame, &frame.textures, &mut warnings);
                    }
                    {
                        let frame = state.resources.get::<RenderFrame>().expect("RenderFrame resource");
                        world_overlays_2d.sync_textures(&gpu.gpu(), &frame.textures);
                    }
                    world_overlays_2d.render_wgpu(&gpu.gpu(), &view);
                    for o in overlays.iter_mut() {
                        o.render(&gpu.gpu(), &view);
                    }
                    {
                        let frame = state.resources.get::<RenderFrame>().expect("RenderFrame resource");
                        overlays_2d.sync_textures(&gpu.gpu(), &frame.textures);
                    }
                    overlays_2d.render_wgpu(&gpu.gpu(), &view);
                    delivered = true;
                    gpu.present(output);
                }
            }
        }
        // Secondary windows (same device, one surface each).
        let ids: Vec<u32> = gpu.windows.keys().copied().collect();
        let empty = rendering::TextureChanges::default();
        for id in ids {
            let Some(mut w) = gpu.windows.remove(&id) else { continue };
            let g =
                rendering::Gpu { surface_format: w.surface.format(), size: w.size, scale_factor: w.scale_factor, window: id, ..gpu.gpu() };
            let main_format = gpu.gpu().surface_format;
            if g.surface_format != main_format {
                if !warnings.window_format_mismatch {
                    warnings.window_format_mismatch = true;
                    logger.error(&format!(
                        "window {id}: surface format {:?} differs from the main window's {:?}; secondary windows are not drawn",
                        g.surface_format, main_format
                    ));
                }
            } else if let Some(sf) = w.surface.acquire(&g) {
                {
                    let frame = state.resources.get::<RenderFrame>().expect("RenderFrame resource");
                    let tex = if delivered { &empty } else { &frame.textures };
                    renderer.render(&g, &sf.view, &frame, tex, &mut warnings);
                    world_overlays_2d.sync_textures(&g, tex);
                    overlays_2d.sync_textures(&g, tex);
                }
                delivered = true;
                world_overlays_2d.render_wgpu(&g, &sf.view);
                for o in overlays.iter_mut() {
                    o.render(&g, &sf.view);
                }
                overlays_2d.render_wgpu(&g, &sf.view);
                w.surface.present(&g, sf);
            }
            gpu.windows.insert(id, w);
        }
        state.resources.insert(warnings);
        if !delivered {
            let changes = state.resources.get_mut::<RenderFrame>().map(|f| std::mem::take(&mut f.textures));
            if let (Some(changes), Some(t)) = (changes, state.resources.get_mut::<Textures>()) {
                t.requeue(changes);
            }
        }
    }

    /// The scale factor of `window` changed: store it and let the overlays lay out again.
    pub(super) fn rescale_surface(&mut self, id: WindowId, scale: f64) {
        let Some(gpu) = &mut self.gpu else { return };
        let s = crate::engine::render::gpu::sanitize_scale(scale);
        if id.is_main() {
            if gpu.scale_factor != s {
                gpu.scale_factor = s;
                for o in &mut self.overlays {
                    o.resize(&gpu.gpu());
                }
            }
        } else if let Some(sw) = gpu.windows.get_mut(&id.0)
            && sw.scale_factor != s
        {
            sw.scale_factor = s;
            if let Some(g) = gpu.gpu_for(id.0) {
                for o in &mut self.overlays {
                    o.resize(&g);
                }
            }
        }
    }
}

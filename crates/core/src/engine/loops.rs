//! The native and web game loops.

use super::*;

impl Engine {
    /// takes ownership of the game and starts the game loop until killed
    pub fn game_loop(mut self) {
        #[cfg(not(target_family = "wasm"))]
        {
            // `EFE_API_EXPORT`: the game registered its functions between `new` and here, so
            // this is the place to write the index; no frame runs.
            if let Some(path) = self.api_export.take() {
                match self.write_api_index(&path) {
                    Ok(()) => self.logger.info(&format!("API index written to {}", path.display())),
                    Err(e) => self.logger.error(&format!("cannot write the API index to {}: {e}", path.display())),
                }
                // the component schema goes next to it: `<path>` with the extension `efschema.json`
                let schema = schema::schema_path(&path);
                match self.write_schema(&schema) {
                    Ok(()) => self.logger.info(&format!("component schema written to {}", schema.display())),
                    Err(e) => self.logger.error(&format!("cannot write the schema to {}: {e}", schema.display())),
                }
                return;
            }
            self.close_api();
            #[cfg(feature = "client")]
            match capture::CaptureConfig::from_env() {
                Ok(Some(c)) if self.config.offscreen => {
                    let result = capture::run(&mut self, &c);
                    drop(self);
                    match result {
                        Ok(r) => println!("capture: {} frames in {}", r.frames, c.dir.display()),
                        Err(e) => {
                            eprintln!("capture failed: {e}");
                            efeengine_platform::process::exit(1);
                        }
                    }
                }
                _ => self.sdl_loop(),
            }
            #[cfg(not(feature = "client"))]
            self.sdl_loop();
        }
        #[cfg(target_family = "wasm")]
        self.wasm_loop_start();
    }
    #[cfg(target_family = "wasm")]
    pub fn wasm_loop_start(mut self) {
        self.close_api();
        // The browser can't block on async GPU init (no pollster here), so init
        // graphics on the JS event loop first and start ticking once it is done.
        wasm_bindgen_futures::spawn_local(async move {
            #[cfg(feature = "client")]
            if !self.windows.is_headless() {
                self.init_graphics().await;
            }
            self.wasm_run_frames();
        });
    }

    /// The rAF loop. It keeps scheduling frames while paused (`Message::Stop`) and ends when
    /// the engine is killed or a frame request fails (Shutdown runs once).
    #[cfg(target_family = "wasm")]
    pub(super) fn wasm_run_frames(self) {
        use std::cell::RefCell;
        use std::rc::Rc;

        type Slot = Rc<RefCell<Option<Closure<dyn FnMut(f64)>>>>;
        type Shared = Rc<RefCell<Option<Engine>>>;

        // Ends the loop: finish the engine (Shutdown once) and drop it so its GPU resources are
        // released. The engine borrow is released before anything else runs.
        fn terminate(engine: &Shared) {
            let taken = engine.borrow_mut().take();
            if let Some(mut e) = taken {
                e.finish();
                e.logger.info("Killing the engine");
            }
        }

        // The engine lives in an `Option` so it can be taken (dropped) on termination.
        let engine: Shared = Rc::new(RefCell::new(Some(self)));
        let f: Slot = Rc::new(RefCell::new(None));
        let g = f.clone();
        let engine_c = engine.clone();
        *g.borrow_mut() = Some(Closure::<dyn FnMut(f64)>::new(move |timestamp_ms: f64| {
            let engine = &engine_c;
            // Run the frame in its own scope: no `engine` borrow is held while scheduling.
            let keep_going = {
                let mut guard = engine.borrow_mut();
                match guard.as_mut() {
                    Some(e) => {
                        e.clock = timestamp_ms / 1000.0;
                        e.frame(timestamp_ms / 1000.0);
                        e.is_running()
                    }
                    None => false,
                }
            };
            let scheduled = keep_going
                && match f.borrow().as_ref() {
                    Some(cb) => request_animation_frame(cb),
                    None => false,
                };
            if !scheduled {
                // Kill or a failed request: shut down and drop the engine.
                terminate(engine);
                // The closure slot owns this very closure (through `f` it captured: an Rc
                // cycle) and we are running inside it, so it must not be dropped here.
                // Drop it from a later microtask, after this call has returned.
                let slot = f.clone();
                wasm_bindgen_futures::spawn_local(async move {
                    slot.borrow_mut().take();
                });
            }
        }));

        // 3. Start the loop
        let started = match g.borrow().as_ref() {
            Some(cb) => request_animation_frame(cb),
            None => false,
        };
        if !started {
            // Nothing is running yet, so the closure can be dropped directly.
            terminate(&engine);
            g.borrow_mut().take();
        }
    }

    #[cfg(not(target_family = "wasm"))]
    pub(super) fn sdl_loop(&mut self) {
        #[cfg(feature = "client")]
        if !self.config.headless {
            pollster::block_on(self.init_graphics());
        }
        'main: loop {
            let frame_start = efeengine_platform::time::Instant::now();
            self.tick();
            // Leave the loop so `game_loop` returns and the engine is dropped normally.
            // Kill already ran Shutdown inside `frame`. A paused engine keeps looping.
            if !self.is_running() {
                break 'main;
            }
            if self.is_paused() && frame_budget(self.max_fps).is_none() {
                // Nothing renders while paused: do not spin.
                efeengine_platform::thread::sleep(std::time::Duration::from_millis(16));
            }
            // Frame limiter. vsync pacing comes with the renderer in Phase 4.
            if let Some(target) = frame_budget(self.max_fps)
                && let Some(rest) = target.checked_sub(frame_start.elapsed())
            {
                efeengine_platform::thread::sleep(rest);
            }
        }
    }
}

/// Time budget of one frame for the given cap; `None` when uncapped or the rate is invalid.
#[cfg(not(target_family = "wasm"))]
pub(super) fn frame_budget(max_fps: Option<f32>) -> Option<std::time::Duration> {
    let fps = sanitize_fps(max_fps?)?;
    std::time::Duration::try_from_secs_f64(1.0 / fps as f64).ok()
}

/// Returns `false` when the request could not be made (the frame loop must stop).
#[cfg(target_family = "wasm")]
pub(super) fn request_animation_frame(f: &Closure<dyn FnMut(f64)>) -> bool {
    use wasm_bindgen::JsCast;

    let Some(window) = web_sys::window() else {
        ::log::error!("no global `window` exists; the frame loop stops");
        return false;
    };
    if window.request_animation_frame(f.as_ref().unchecked_ref()).is_err() {
        ::log::error!("`requestAnimationFrame` failed; the frame loop stops");
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(not(target_family = "wasm"))]
    fn frame_budget_handles_invalid_rates() {
        use super::frame_budget;
        let d = frame_budget(Some(60.0)).expect("60 fps has a budget");
        assert!((d.as_secs_f64() * 1000.0 - 16.667).abs() < 0.01, "{d:?}");
        assert_eq!(frame_budget(None), None);
        for bad in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e-35] {
            assert_eq!(frame_budget(Some(bad)), None, "{bad}");
        }
    }
}

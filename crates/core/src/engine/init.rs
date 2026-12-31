//! Engine construction and configuration.

use super::*;

/// Where the API index should be exported at startup, if anywhere: the
/// `--efe-api-export=<path>` / `--efe-api-export <path>` argument wins over `EFE_API_EXPORT`.
/// Only that one engine-owned argument is read; the rest of the command line is the game's.
#[cfg(not(target_family = "wasm"))]
fn api_export_request(env: Option<std::ffi::OsString>, args: impl IntoIterator<Item = std::ffi::OsString>) -> Option<std::path::PathBuf> {
    const FLAG: &str = "--efe-api-export";
    let mut args = args.into_iter();
    let mut from_args = None;
    while let Some(a) = args.next() {
        let Some(s) = a.to_str() else { continue };
        if s == FLAG {
            from_args = args.next();
        } else if let Some(v) = s.strip_prefix(FLAG).and_then(|r| r.strip_prefix('=')) {
            from_args = Some(v.into());
        }
    }
    from_args.or(env).filter(|p| !p.is_empty()).map(std::path::PathBuf::from)
}

impl Engine {
    /// Create a new game instance with the given window title.
    ///
    /// ```no_run
    /// use efeengine_core::prelude::*;
    /// use efeengine_core::engine::error::EngineError;
    /// let engine = Engine::new("title")?;
    /// engine.game_loop();
    /// # Ok::<(), EngineError>(())
    /// ```
    pub fn new(title: impl Into<String>) -> Result<Engine, EngineError> {
        Self::with_config(EngineConfig::new(title))
    }

    /// Create a new game instance from a full [`EngineConfig`].
    ///
    /// With `cfg.headless` no thread pool, panic hook, `log` backend or SDL logger is set up.
    pub fn with_config(cfg: EngineConfig) -> Result<Engine, EngineError> {
        let mut cfg = cfg.merged_with_startup();
        // A build without `client` has no window or GPU code: it is always headless.
        #[cfg(not(feature = "client"))]
        {
            cfg.headless = true;
            cfg.offscreen = false;
        }
        cfg.validate()?;
        // `EFE_API_EXPORT=<path>` or `--efe-api-export=<path>`: write the API index instead of
        // running; never opens a window. Off with `cfg.api_export = false`.
        #[cfg(not(target_family = "wasm"))]
        let api_export = if cfg.api_export {
            let var = efeengine_platform::env::var_os("EFE_API_EXPORT").ok().flatten();
            api_export_request(var, efeengine_platform::env::args_os().into_iter().skip(1))
        } else {
            None
        };
        #[cfg(not(target_family = "wasm"))]
        if api_export.is_some() {
            cfg.headless = true;
        }
        // `EFE_CAPTURE=<dir>`: no window; `game_loop` runs the capture (docs/CAPTURE.md).
        #[cfg(all(feature = "client", not(target_family = "wasm")))]
        if !cfg.headless
            && let Some(c) = capture::CaptureConfig::from_env().map_err(EngineError::Config)?
        {
            cfg.offscreen = true;
            cfg.size = c.size.unwrap_or(cfg.size);
        }

        let headless = cfg.headless;
        if !headless {
            init_log_crate_logger();

            // init thread pool
            match cfg.threads {
                _ if !efeengine_platform::thread::BUILT_WITH_THREADS => {}
                Threads::Single | Threads::Fixed(1) => {}
                Threads::Fixed(n) => init_global_pool(n),
                Threads::Auto => init_global_pool_auto(),
            }

            #[cfg(target_family = "wasm")]
            {
                std::panic::set_hook(Box::new(console_error_panic_hook::hook));
            }
        }
        // A server has no other log backend, and its errors must not be silent.
        #[cfg(not(feature = "client"))]
        init_log_crate_logger();
        let w = GameWindowManager::new(&cfg)?;
        let logger: Box<dyn Logger> = if headless {
            Box::new(LogCrateLogger)
        } else {
            debug_info("engine initilazition finished");
            Box::new(NewDefaultLogger())
        };

        let mut scripting = Scripting::new(cfg.script_cache.clone());
        scripting.set_backend(cfg.script_backend, cfg.script_jit);
        scripting.set_game(&cfg.title);

        let state = EngineState {
            world: hecs::World::new(),
            types: TypeRegistry::new(),
            windows: Windows::new(),
            input: InputState::new(),
            gamepads: GamepadState::new(),
            time: Time::new(cfg.fixed_dt),
            resources: Resources::new(),
            scripting,
        };
        let mut state = state;
        #[cfg(feature = "client")]
        state.resources.insert(Textures::new());
        #[cfg(feature = "client")]
        state.resources.insert(rendering::DebugDraw2D::new());
        #[cfg(feature = "client")]
        state.resources.insert(rendering::Quads2D::default());
        #[cfg(feature = "client")]
        state.resources.insert(RenderFrame::default());
        #[cfg(feature = "client")]
        state.resources.insert(rendering::RenderWarnings::default());
        state.resources.insert(transform::HierarchyWarnings::default());
        let (msg_tx, msg_rx) = flume::unbounded();
        let exec = Executor::new(resolve_threads(cfg.threads, headless));
        let mut schedule = Schedule::new();
        // The reload check runs in `PreUpdate` so it keeps running while the game is frozen in the
        // editor (`docs/IN_GAME_EDITOR.md`); it drives the throttle by real wall-clock time.
        schedule.add(Stage::PreUpdate, Box::new(scripting::script_reload), "script_reload").order(order::INPUT + 20);
        // The script system runs first in `Update`; game systems added later run after it.
        schedule.add(Stage::Update, Box::new(scripting::script_system), "script_system").order(order::SCRIPTS);
        // Built-in systems: interpolation baseline, motion, hierarchy, render extract.
        schedule
            .add_par(
                Stage::FixedUpdate,
                transform::capture_previous_3d_access(),
                Box::new(transform::capture_previous_transforms_3d),
                "capture_previous_transforms_3d",
            )
            .order(order::INPUT);
        schedule
            .add_par(Stage::FixedUpdate, transform::velocity_access(), Box::new(transform::velocity_system), transform::VELOCITY_SYSTEM)
            .order(order::PHYSICS - 1);
        schedule
            .add_par(
                Stage::PostUpdate,
                transform::propagate_access(),
                Box::new(transform::propagate_transforms),
                transform::PROPAGATE_SYSTEM,
            )
            .order(order::TRANSFORM);
        #[cfg(feature = "client")]
        schedule.add(Stage::RenderExtract, Box::new(rendering::render_extract), "render_extract").order(order::USER);
        #[cfg(feature = "client")]
        schedule.add(Stage::RenderExtract, Box::new(rendering::quads_extract), "quads_extract").order(order::LATE);

        let mut engine = Self {
            #[cfg(feature = "client")]
            renderer: Renderers::new(),
            #[cfg(feature = "client")]
            overlays: Vec::new(),
            #[cfg(feature = "client")]
            overlays_2d: Default::default(),
            #[cfg(feature = "client")]
            world_overlays_2d: Default::default(),
            #[cfg(feature = "client")]
            gpu_prepares: Vec::new(),
            #[cfg(feature = "client")]
            gpu_attachments: Default::default(),
            #[cfg(feature = "client")]
            graphics_hooks: Vec::new(),
            input_filters: Vec::new(),
            #[cfg(feature = "client")]
            gpu: None,
            #[cfg(all(feature = "client", not(target_arch = "wasm32")))]
            sdl: None,
            windows: w,
            lifecycle: Lifecycle::Created,
            logger,
            state,
            event_buf: Vec::new(),
            // Without a window nothing else paces the native loop, so a server with no cap
            // runs one frame per fixed step instead of spinning.
            max_fps: cfg.max_fps.and_then(sanitize_fps).or(if cfg!(feature = "client") { None } else { Some((1.0 / cfg.fixed_dt) as f32) }),
            config: cfg,
            events: EventRegistry::new(),
            schedule,
            plugins: Vec::new(),
            exec,
            commands: Commands::default(),
            scene_state: scene::SceneState::default(),
            msg_tx,
            msg_rx,
            clock: 0.0,
            start: efeengine_platform::time::Instant::now(),
            #[cfg(not(target_family = "wasm"))]
            api_export,
        };
        engine.register::<Transform>().expect("built-in components register");
        engine.register::<Velocity>().expect("built-in components register");
        #[cfg(feature = "client")]
        engine.register::<MeshHandle>().expect("built-in components register");
        #[cfg(feature = "client")]
        engine.register::<TextureHandle>().expect("built-in components register");
        #[cfg(feature = "client")]
        engine.register::<Camera>().expect("built-in components register");
        #[cfg(feature = "client")]
        engine.register::<Sprite>().expect("built-in components register");
        #[cfg(feature = "client")]
        engine.register::<NineSlice2D>().expect("built-in components register");
        #[cfg(feature = "client")]
        engine.register::<Visibility>().expect("built-in components register");
        engine.register::<Parent>().expect("built-in components register");
        engine.register::<GlobalTransform>().expect("built-in components register");
        engine.register::<Transform3D>().expect("built-in components register");
        engine.register::<GlobalTransform3D>().expect("built-in components register");
        engine.register::<EditorId>().expect("built-in components register");
        Ok(engine)
    }

    /// The (merged and validated) configuration this engine was created with.
    pub fn config(&self) -> &EngineConfig {
        &self.config
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(not(target_family = "wasm"))]
    fn api_export_request_reads_only_its_own_argument() {
        use super::api_export_request;
        use std::ffi::OsString;
        let a = |v: &[&str]| v.iter().map(OsString::from).collect::<Vec<_>>();
        let p = |s: &str| Some(std::path::PathBuf::from(s));
        assert_eq!(api_export_request(None, a(&["--level", "2"])), None);
        assert_eq!(api_export_request(None, a(&["--efe-api-export=out.efapi"])), p("out.efapi"));
        assert_eq!(api_export_request(None, a(&["-v", "--efe-api-export", "x.efapi", "--fast"])), p("x.efapi"));
        assert_eq!(api_export_request(Some("env.efapi".into()), a(&[])), p("env.efapi"));
        assert_eq!(api_export_request(Some("env.efapi".into()), a(&["--efe-api-export=arg.efapi"])), p("arg.efapi"));
        assert_eq!(api_export_request(Some("".into()), a(&["--efe-api-export="])), None);
        assert_eq!(api_export_request(None, a(&["--efe-api-export"])), None);
        assert_eq!(api_export_request(None, a(&["--efe-api-exporter=x"])), None);
    }
}

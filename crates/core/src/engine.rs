use std::sync::{Arc, Mutex};

use once_cell::sync::{Lazy, OnceCell};
#[cfg(target_family = "wasm")]
use wasm_bindgen::prelude::*;

#[cfg(feature = "client")]
use crate::engine::components::{Camera, MeshHandle, NineSlice2D, Sprite, TextureHandle, Visibility};
use crate::engine::components::{EditorId, GlobalTransform, GlobalTransform3D, Parent, Transform, Transform3D, Velocity};
#[cfg(feature = "client")]
use crate::engine::render::{
    self as rendering, CustomRenderer, RenderFrame, RenderOverlay, RenderWarnings, Renderer2D, Renderer3D, Renderers, Textures,
    gpu::{Acquired, GpuContext},
};
use crate::{
    debug_info,
    engine::{
        config::{EngineConfig, Threads},
        error::EngineError,
        events::EventRegistry,
        input::{Filter, GamepadState, InputEvent, InputEventKind, InputFilter, InputState, WindowEvent, WindowId},
        messages::Message,
        parallel::Executor,
        plugin::{Plugin, PluginError},
        resources::{Res, Resources},
        schedule::{Access, Commands, Ctx, EngineCommand, ParCtx, Schedule, ScheduleError, Stage, SystemEntry},
        scripting::{
            AssetHandler, CACHE_FORMAT, CACHE_STORE_PREFIX, CacheConfig, CacheDir, CacheStats, LoadError, LoadInput, LoadReport, Loaded,
            ModError, ModOptions, ModPolicy, ModSource, ModuleId, PackageInfo, Reloaded, ScriptCache, ScriptError, ScriptEvent, Scripting,
            UnloadReport,
        },
        time::Time,
        types::{ScriptType, TypeError, TypeRegistry},
        window::{GameWindowManager, WindowDesc},
    },
    log::{LogCrateLogger, Logger, NewDefaultLogger},
    recv_messages,
};
use crate::{
    global_info,
    thread_pool::{init_global_pool, init_global_pool_auto},
};
mod access;
mod control;
mod frame;
#[cfg(feature = "client")]
mod graphics;
mod init;
mod loops;
mod mod_api;
mod registration;
#[cfg(feature = "client")]
mod render_api;
#[cfg(feature = "client")]
mod surface;
mod systems;
pub mod window;
mod window_ops;
pub mod windows;
pub use windows::{WindowActivity, WindowState, Windows};
#[cfg(all(feature = "client", not(target_family = "wasm")))]
pub mod capture;
pub mod commands;
pub mod components;
pub mod config;
pub mod error;
pub mod events;
pub mod flags;
pub mod input;
pub mod inspect;
pub mod log;
pub mod messages;
pub mod order;
pub mod parallel;
pub mod plugin;
pub mod prefab;
#[cfg(feature = "client")]
pub mod render;
pub mod resources;
pub mod scene;
mod scene_files;
mod scene_format;
pub mod schedule;
pub mod schema;
pub mod scripting;
pub mod thread_pool;
pub mod time;
pub mod transform;
pub mod types;
pub mod wire_vec;

pub static WASM_PATH: OnceCell<String> = OnceCell::new();
#[cfg(target_family = "wasm")]
#[wasm_bindgen]
#[allow(deprecated)]
#[deprecated(note = "pass `wasmJsPath` in the config given to `__engine_start` instead")]
pub fn set_wasmjs_path(path: String) {
    WASM_PATH.set(path);
}

/// Route the `log` crate (used by wgpu, naga and `config.rs`) somewhere visible:
/// the terminal on native (filter with `RUST_LOG`, default `warn`), logcat on Android
/// (installed earlier by `efeengine_platform::android::init`), the browser console on the web.
/// Without this, wgpu validation errors are silently dropped. Calling it more than once is harmless.
fn init_log_crate_logger() {
    #[cfg(all(not(target_family = "wasm"), not(target_os = "android")))]
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).try_init();
    #[cfg(target_family = "wasm")]
    let _ = console_log::init_with_level(::log::Level::Warn);
}

/// Where the engine is in its life. One value, no contradictory flag combinations.
///
/// `Created` -> `Running` (first frame; `Startup` runs there) <-> `Paused` (`Message::Stop` /
/// `Message::Start`) -> `ShuttingDown` (`Message::Kill`, `commands.quit()`, close request) ->
/// `Terminated` (`Shutdown` ran, once; every later `frame()` is a no-op).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lifecycle {
    /// Built, no frame ran yet.
    Created,
    /// Frames run their schedule and advance game time.
    Running,
    /// Window events and messages are still handled, but no stage runs, nothing renders and
    /// game time stands still.
    Paused,
    /// A shutdown was requested; `Shutdown` runs when the current frame is aborted.
    ShuttingDown,
    /// `Shutdown` has run. Terminal.
    Terminated,
}

/// How many participants the scheduler uses for `threads`. `Auto` is the pool size (from the
/// core count or `EFE_THREADS`), and `Single` headless.
fn resolve_threads(threads: Threads, headless: bool) -> usize {
    match threads {
        _ if !efeengine_platform::thread::BUILT_WITH_THREADS => 1,
        Threads::Single => 1,
        Threads::Fixed(n) => n.max(1),
        Threads::Auto if headless => 1,
        Threads::Auto => crate::thread_pool::global_pool_size().max(1),
    }
}

pub struct EngineState {
    /// The game world (entities and components).
    pub world: hecs::World,
    /// Script-visible types: built-in components are registered at engine creation. Only
    /// `Engine::register_component` / `register_struct` add to it (and to the API index); the
    /// registry's `register*` methods are crate-private, so a public `&mut` here cannot bypass them.
    pub types: TypeRegistry,
    /// Per-window state (size, scale, focus, fullscreen); the main window is also `Ctx::window`.
    pub windows: Windows,
    pub input: InputState,
    pub gamepads: GamepadState,
    pub time: Time,
    pub resources: Resources,
    /// The scripting runtime: host registry (the API index) and loaded modules.
    pub(crate) scripting: Scripting,
}

/// A one-shot hook for `Engine::on_graphics_ready`.
#[cfg(feature = "client")]
type GraphicsHook = Box<dyn FnOnce(&mut Engine, crate::config::GraphicsMode)>;

pub struct Engine {
    #[cfg(feature = "client")]
    // NOTE: field order matters. Fields drop in declaration order, and the surface inside
    // `gpu` was created from `windows`' raw window handle, so `renderer` and `gpu` must be
    // declared (and so dropped) before `windows`.
    renderer: Renderers,
    #[cfg(feature = "client")]
    /// Drawn after the renderers, before present, in add order.
    overlays: Vec<Box<dyn RenderOverlay>>,
    #[cfg(feature = "client")]
    /// Draw2D overlays (work in both rendering modes), drawn after `overlays`.
    overlays_2d: rendering::Overlays2D,
    #[cfg(feature = "client")]
    /// World-space Draw2D overlays, drawn after the renderers and before `overlays`.
    world_overlays_2d: rendering::Overlays2D,
    #[cfg(feature = "client")]
    /// Hooks run on the main thread right before rendering each frame (wgpu mode only).
    gpu_prepares: Vec<Box<dyn rendering::GpuPrepare>>,
    #[cfg(feature = "client")]
    /// GPU textures staged by the `gpu_prepares` hooks; forwarded to the renderers each frame.
    /// A plain main-thread field, never a resource (wgpu objects must not reach worker threads).
    gpu_attachments: rendering::GpuAttachments,
    #[cfg(feature = "client")]
    /// One-shot hooks run once graphics came up (see `on_graphics_ready`).
    graphics_hooks: Vec<GraphicsHook>,
    /// Run for every raw input event before `InputState::apply`, in add order.
    input_filters: Vec<Box<dyn InputFilter>>,
    #[cfg(feature = "client")]
    gpu: Option<GpuContext>,
    /// SDL mode (native only): the window's `SDL_Renderer` instead of `gpu`. Exactly one of the
    /// two is set once graphics is up. Declared before `windows` (the renderer needs the window).
    #[cfg(all(feature = "client", not(target_arch = "wasm32")))]
    sdl: Option<rendering::SdlMode>,
    pub windows: GameWindowManager,
    lifecycle: Lifecycle,
    pub logger: Box<dyn Logger>,
    pub state: EngineState,
    /// Input events of the current tick; reused every tick.
    event_buf: Vec<InputEvent>,
    config: EngineConfig,
    events: EventRegistry,
    schedule: Schedule,
    /// Names of the added plugins, in add order.
    plugins: Vec<String>,
    /// Runs the parallel batches of a stage.
    exec: Executor,
    commands: Commands,
    /// The active scene and the global systems (docs/SCENES.md, phase S2).
    scene_state: scene::SceneState,
    /// Frame-rate cap of the native loop; `None` = uncapped.
    max_fps: Option<f32>,
    /// This engine's own message queue.
    msg_tx: flume::Sender<Message>,
    msg_rx: flume::Receiver<Message>,
    /// Synthetic clock of `run_frames` (seconds); also the last wasm clock reading.
    clock: f64,
    start: efeengine_platform::time::Instant,
    /// `EFE_API_EXPORT` (or `set_api_export_path`): `game_loop` writes the API index there
    /// and returns without running frames.
    #[cfg(not(target_family = "wasm"))]
    api_export: Option<std::path::PathBuf>,
}

/// `Some(fps)` only for a finite, positive rate.
fn sanitize_fps(f: f32) -> Option<f32> {
    if f.is_finite() && f > 0.0 { Some(f) } else { None }
}

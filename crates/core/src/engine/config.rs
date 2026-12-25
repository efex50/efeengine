//! One-shot startup configuration, set before `Engine::new` runs.
//! On the web it is passed from JS as `__engine_start({ ... })`.

use once_cell::sync::OnceCell;
use serde::Deserialize;

/// Startup options. Every field is optional; JS uses camelCase names.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StartupConfig {
    /// Path of the wasm-bindgen JS glue, used to spawn thread-pool workers (web).
    pub wasm_js_path: Option<String>,
    /// Worker thread count; `None` means automatic.
    pub threads: Option<usize>,
    /// Id of the `<canvas>` to render to (web); `None` means "canvas".
    pub canvas_id: Option<String>,
    /// Id of the element the UI backend (`efeengine-ui`, web) builds its widgets in; `None`
    /// means "ui". Created inside the canvas's parent when the page has no such element.
    pub ui_layer_id: Option<String>,
    /// Reserved for a future external/extension API. Only stored for now.
    pub external_api: bool,
    /// Which browser graphics API to use (web only).
    pub graphics_backend: GraphicsBackend,
    /// Which GPU path to use (native; the web only has wgpu). On native the environment
    /// variable `EFE_GPU_MODE` (same values) is used when this is `auto`.
    pub gpu_mode: GpuMode,
}

/// GPU path, chosen once at startup. JS / env: `"auto" | "wgpu" | "wgpu-gl" | "sdl"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GpuMode {
    /// wgpu on Vulkan / Metal / DX12, then wgpu on GL when none works, then (native only) SDL mode
    /// when there is no wgpu adapter at all (a log line says so).
    #[default]
    Auto,
    /// Same native order as `auto`, but never falls back to SDL.
    Wgpu,
    /// wgpu on its GL backend only (GL 3.3+ / GLES 3.0); for old drivers and for testing.
    WgpuGl,
    /// SDL_Renderer, no wgpu context: 2D only, no iced UI (native only; on the web it warns and uses wgpu).
    Sdl,
}

/// The graphics path the engine actually came up with (reported to
/// [`Engine::on_graphics_ready`](crate::engine::Engine::on_graphics_ready) hooks): what `auto`
/// resolved to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphicsMode {
    /// wgpu (any backend, including GL).
    Wgpu,
    /// SDL_Renderer (native only).
    Sdl,
}

impl GpuMode {
    /// Parse the config / env spelling.
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "wgpu" => Some(Self::Wgpu),
            "wgpu-gl" => Some(Self::WgpuGl),
            "sdl" => Some(Self::Sdl),
            _ => None,
        }
    }

    /// The mode in effect: the startup config, or `EFE_GPU_MODE` (native) when that is `auto`.
    pub fn effective() -> Self {
        let cfg = startup_config().gpu_mode;
        #[cfg(not(target_arch = "wasm32"))]
        if cfg == Self::Auto
            && let Ok(Some(v)) = efeengine_platform::env::var("EFE_GPU_MODE")
        {
            match Self::parse(&v) {
                Some(m) => return m,
                None => crate::global_warn(&format!("EFE_GPU_MODE={v:?} is not one of auto, wgpu, wgpu-gl, sdl; using auto")),
            }
        }
        cfg
    }
}

/// Browser graphics API choice. JS: `"auto" | "webgpu" | "webgl"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GraphicsBackend {
    /// WebGPU when the browser has a working adapter, else WebGL2.
    /// Desktop Linux uses WebGL2: Chrome's WebGPU there sets up fine but then
    /// fails to present to the canvas (Dawn `ImportMemory` errors every frame).
    #[default]
    Auto,
    /// WebGPU, falling back to WebGL2 only if the browser has no WebGPU adapter.
    Webgpu,
    /// Always WebGL2.
    Webgl,
}

static STARTUP: OnceCell<StartupConfig> = OnceCell::new();

/// Set the startup config. Only the first call wins; later calls warn and return `Err`.
pub fn set_startup_config(cfg: StartupConfig) -> Result<(), StartupConfig> {
    // thread_pool/web.rs reads `WASM_PATH` directly; keep it in sync with the config.
    let path = cfg.wasm_js_path.clone();
    let res = STARTUP.set(cfg);
    if let (Ok(()), Some(p)) = (&res, path) {
        let _ = crate::engine::WASM_PATH.set(p);
    }
    if res.is_err() {
        log::warn!("startup config was already set; ignoring the new one");
    }
    res
}

/// The startup config (default if none was set; this also locks it in).
pub fn startup_config() -> &'static StartupConfig {
    STARTUP.get_or_init(StartupConfig::default)
}

/// Path of the wasm-bindgen JS glue: the startup config, else the deprecated
/// `set_wasmjs_path` value (both also end up in `WASM_PATH`).
pub fn wasm_js_path() -> Option<&'static str> {
    startup_config().wasm_js_path.as_deref().or_else(|| crate::engine::WASM_PATH.get().map(String::as_str))
}

/// How many threads run the parallel scheduler (see `docs/PARALLEL_SPEC.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Threads {
    /// Pool size from the core count (`worker_count`), or `EFE_THREADS`. Headless: `Single`.
    /// wasm without crossOriginIsolated: `Single`. A wasm build without atomics has no threads:
    /// every value behaves as `Single`.
    #[default]
    Auto,
    /// `n` participants in total (the calling thread plus `n - 1` pool workers).
    /// `Fixed(1)` is the same as `Single`.
    Fixed(usize),
    /// Everything runs on the calling thread; the pool is never touched.
    Single,
}

/// Engine configuration passed to `Engine::with_config`.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineConfig {
    /// Window title (and `document.title` on the web).
    pub title: String,
    /// Initial window size in logical pixels (native only; the web canvas keeps its CSS size).
    pub size: (u32, u32),
    /// Request vsync. Stored now, consumed by the renderer in Phase 4.
    pub vsync: bool,
    /// FixedUpdate step in seconds.
    pub fixed_dt: f64,
    /// Frame-rate cap for the native loop; `None` = uncapped. `Message::SetFrameRate` changes it.
    pub max_fps: Option<f32>,
    /// Parallelism of the scheduler; `Auto` takes the startup config's value, else automatic.
    pub threads: Threads,
    /// Id of the `<canvas>` (web); `None` = the startup config's value, else `"canvas"`.
    pub canvas_id: Option<String>,
    /// No window, no graphics, no global message queue: for tests and tools.
    pub headless: bool,
    /// No window, but everything else is real: the GPU renders into a texture, UI and video use their
    /// normal backends, and the audio mixer runs on demand (native only, see [`crate::capture`]).
    /// `EFE_CAPTURE` sets it. Ignored when `headless`.
    pub offscreen: bool,
    /// The script cache (memory and disk) of the engine.
    pub script_cache: crate::engine::scripting::CacheConfig,
    /// Which backend runs script code (see [`ScriptBackend`]). Only does something when the
    /// `jit` feature is compiled in on a native target; otherwise scripts always run in the
    /// interpreter.
    pub script_backend: ScriptBackend,
    /// Settings of the JIT when it is used.
    pub script_jit: JitConfig,
    /// Allow exporting the API index at startup: `EFE_API_EXPORT=<path>` or the command-line
    /// argument `--efe-api-export=<path>` (native only) make the engine headless and
    /// `game_loop` write the index and return without running frames. Default `true`, so mod
    /// authors can get the index from the shipped game. `false` ignores both;
    /// [`Engine::set_api_export_path`](crate::prelude::Engine::set_api_export_path) still works.
    pub api_export: bool,
}

/// Which backend runs the bytecode of scripts. The two produce the same results, memory,
/// traps and budget accounting; the JIT is faster. Mods only use the JIT when their
/// [`Grant`](crate::engine::scripting::Grant) says `jit: true` (mods are untrusted input).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScriptBackend {
    /// Always the interpreter.
    Interpreter,
    /// Ask for the JIT. When it is not compiled in (feature `jit`, native targets only) or a
    /// module fails to compile, the interpreter runs it and a warning is logged.
    Jit,
    /// The JIT when it is compiled in and the module compiles, else the interpreter (a failed
    /// compile is logged, a missing feature is not).
    #[default]
    Auto,
}

/// Settings passed to the JIT (`efevm_jit::JitOptions`); ignored without the `jit` feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JitConfig {
    /// Cranelift `opt_level=speed` (default) or `none` (faster to compile, slower code).
    pub optimize: bool,
    /// Native stack the generated code may use; when it runs out the fiber continues in the
    /// interpreter. The thread running scripts needs this much stack plus headroom for host
    /// functions, so the default (256 KiB) is lower than the crate's own.
    pub max_native_stack: usize,
}

impl Default for JitConfig {
    fn default() -> Self {
        JitConfig { optimize: true, max_native_stack: 256 * 1024 }
    }
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            title: "efeengine".to_string(),
            size: (800, 600),
            vsync: true,
            fixed_dt: 1.0 / 60.0,
            max_fps: Some(60.0),
            threads: Threads::Auto,
            canvas_id: None,
            headless: false,
            offscreen: false,
            script_cache: Default::default(),
            script_backend: ScriptBackend::default(),
            script_jit: JitConfig::default(),
            api_export: true,
        }
    }
}

impl EngineConfig {
    /// Default config with the given title.
    pub fn new(title: impl Into<String>) -> Self {
        Self { title: title.into(), ..Self::default() }
    }

    /// A headless config (see [`EngineConfig::headless`]).
    pub fn headless() -> Self {
        Self { headless: true, ..Self::default() }
    }

    /// Fill `threads` and `canvas_id` from the startup config (set from JS) where they are `None`.
    pub fn merged_with_startup(mut self) -> Self {
        let startup = startup_config();
        if self.threads == Threads::Auto
            && let Some(n) = startup.threads
        {
            self.threads = Threads::Fixed(n);
        }
        if self.canvas_id.is_none() {
            self.canvas_id.clone_from(&startup.canvas_id);
        }
        self
    }

    /// Check the values; called by `Engine::with_config`.
    pub fn validate(&self) -> Result<(), crate::engine::error::EngineError> {
        use crate::engine::error::EngineError;
        if !(self.fixed_dt.is_finite() && self.fixed_dt > 0.0) {
            return Err(EngineError::Config(format!("fixed_dt must be > 0, got {}", self.fixed_dt)));
        }
        if !self.headless && (self.size.0 == 0 || self.size.1 == 0) {
            return Err(EngineError::Config(format!("window size must be non-zero, got {:?}", self.size)));
        }
        if self.threads == Threads::Fixed(0) {
            return Err(EngineError::Config("threads must be >= 1".to_string()));
        }
        Ok(())
    }
}

/// Used by the `#[main]` macro's generated `__engine_start`. Not public API.
#[doc(hidden)]
#[cfg(target_arch = "wasm32")]
pub fn __start_from_js(config: wasm_bindgen::JsValue) -> Result<(), wasm_bindgen::JsValue> {
    if !(config.is_undefined() || config.is_null()) {
        let cfg: StartupConfig = serde_wasm_bindgen::from_value(config)?;
        let _ = set_startup_config(cfg);
    }
    Ok(())
}

/// Used by the `#[main]` macro's generated `SDL_main` on Android. Not public API.
///
/// # Safety
/// When `argc > 0` and `argv` is non-null, `argv` must point to `argc` valid pointers (each null
/// or a NUL-terminated C string) that stay alive for this call.
#[doc(hidden)]
#[cfg(target_os = "android")]
pub unsafe fn __start_from_android(argc: core::ffi::c_int, argv: *mut *mut core::ffi::c_char, run: fn()) -> core::ffi::c_int {
    use std::{
        ffi::{CStr, OsStr},
        os::unix::ffi::OsStrExt,
        path::PathBuf,
    };

    if argc < 4 || argv.is_null() {
        efeengine_platform::android::log_error(&format!(
            "SDL_main expected at least 4 arguments (prog, apk, files_dir, cache_dir), got {argc}"
        ));
        return 1;
    }
    let arg_cstr = |i: usize| -> Option<&CStr> {
        // SAFETY: caller guarantees `argv` has `argc` slots and `i < argc`.
        let ptr = unsafe { *argv.add(i) };
        if ptr.is_null() {
            None
        } else {
            // SAFETY: caller guarantees non-null `argv[i]` points to a NUL-terminated C string.
            Some(unsafe { CStr::from_ptr(ptr) })
        }
    };
    let path_arg = |i: usize| arg_cstr(i).map(|s| PathBuf::from(OsStr::from_bytes(s.to_bytes())));
    let (Some(apk), Some(files_dir), Some(cache_dir)) = (path_arg(1), path_arg(2), path_arg(3)) else {
        efeengine_platform::android::log_error("SDL_main received a null path argument");
        return 1;
    };

    // Apply `KEY=VALUE` env overrides before `android::init` reads `RUST_LOG`, and before any
    // Rust threads are spawned.
    let mut bad_env = Vec::new();
    for i in 4..(argc as usize) {
        let Some(raw) = arg_cstr(i) else { continue };
        match raw.to_str().ok().and_then(|s| s.split_once('=')) {
            Some((key, val)) => {
                // SAFETY: called synchronously in `SDL_main` before any Rust thread exists.
                if let Err(e) = unsafe { efeengine_platform::android::set_env_var(key, val) } {
                    bad_env.push(e.message);
                }
            }
            None => bad_env.push(format!("ignored invalid env arg: {:?}", raw.to_string_lossy())),
        }
    }

    efeengine_platform::android::init(apk, files_dir, cache_dir);
    for msg in bad_env {
        efeengine_platform::android::log_warn(&msg);
    }

    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
        Ok(()) => 0,
        Err(_) => {
            // The panic hook already wrote the full panic info and location to logcat.
            efeengine_platform::android::log_error("game exited due to panic");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_values() {
        let c = EngineConfig::default();
        assert_eq!(c.title, "efeengine");
        assert_eq!(c.size, (800, 600));
        assert_eq!(c.fixed_dt, 1.0 / 60.0);
        assert_eq!(c.max_fps, Some(60.0));
        assert!(!c.headless);
        assert_eq!(c.script_backend, ScriptBackend::Auto);
        assert_eq!(c.script_jit, JitConfig::default());
    }

    #[test]
    fn validate_rejects_bad_fixed_dt() {
        let mut c = EngineConfig { fixed_dt: 0.0, ..Default::default() };
        assert!(c.validate().is_err());
        c.fixed_dt = f64::NAN;
        assert!(c.validate().is_err());
    }

    #[test]
    fn validate_size_depends_on_headless() {
        let c = EngineConfig { size: (0, 600), ..Default::default() };
        assert!(c.validate().is_err());

        let mut h = EngineConfig::headless();
        h.size = (0, 0);
        assert!(h.validate().is_ok());
    }

    #[test]
    fn validate_rejects_zero_threads() {
        let c = EngineConfig { threads: Threads::Fixed(0), ..Default::default() };
        assert!(c.validate().is_err());
    }

    #[test]
    fn new_sets_title() {
        assert_eq!(EngineConfig::new("x").title, "x");
    }
}

#[cfg(test)]
mod gpu_mode_tests {
    use super::*;

    #[test]
    fn gpu_mode_spellings() {
        assert_eq!(GpuMode::parse("wgpu-gl"), Some(GpuMode::WgpuGl));
        assert_eq!(GpuMode::parse(" SDL "), Some(GpuMode::Sdl));
        assert_eq!(GpuMode::parse("gl"), None);
        let cfg: StartupConfig = serde_json::from_str(r#"{"gpuMode":"wgpu-gl"}"#).unwrap();
        assert_eq!(cfg.gpu_mode, GpuMode::WgpuGl);
        assert_eq!(StartupConfig::default().gpu_mode, GpuMode::Auto);
    }
}

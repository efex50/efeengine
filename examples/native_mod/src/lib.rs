//! Shared host logic for `native_mod`: runs the same `fastmath.efmod` package with its approved
//! in-process native library, with `--no-native` (`NativeMode::WasmOnly` EFVM fallback), or in the
//! browser (EFVM fallback with zero native dependencies).
//!
//! Notice the Büke caller is identical in all three modes (no `cfg` checks or branch logic).

use efeengine_core::efemod::{ModInspection, ReadLimits, inspect_mod};
use efeengine_core::mods::consent_request::ConsentContext;
use efeengine_core::mods::{Grant, LoadInput, NativeMode};
use efeengine_core::prelude::{Engine, EngineConfig};
#[cfg(all(feature = "window", target_arch = "wasm32"))]
mod browser;
#[cfg(not(target_arch = "wasm32"))]
pub mod launcher;
pub mod mod_sides;
#[cfg(all(feature = "window", not(target_arch = "wasm32")))]
pub mod window;

const GAME: &str = "native_mod";

fn context(source: &str, native: bool) -> ConsentContext<'_> {
    #[cfg(not(target_arch = "wasm32"))]
    let target = if native { efe_native_host::host_target().ok() } else { None };
    #[cfg(target_arch = "wasm32")]
    let target = {
        let _ = native;
        None
    };
    ConsentContext {
        game_id: GAME,
        source,
        native_target: target,
        native_host_mode: (!native).then_some(NativeMode::WasmOnly),
        browser: cfg!(target_arch = "wasm32"),
        grant: Grant::default(),
        dependencies: &[],
        user_provided: true,
    }
}

fn inspect(bytes: &[u8]) -> Result<ModInspection, String> {
    inspect_mod(bytes, &ReadLimits::HARD).map_err(|e| e.to_string())
}

fn config() -> EngineConfig {
    EngineConfig { title: GAME.into(), ..EngineConfig::headless() }
}

fn start_caller(engine: &mut Engine) -> Result<(), String> {
    if engine.scripting().module_id("caller").is_none() {
        engine.load_buke("caller", CALLER_BUKE).map_err(|e| format!("load Büke caller: {e}"))?;
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

/// Exact Büke caller shared by native, `--no-native`, and browser runs.
const CALLER_BUKE: &str = r#"
from engine import log
from fastmath import Vec3, dot, add_i32

var done: int = 0

func frame(dt: float):
    if done == 0:
        done = 1
        var a := Vec3(1.0, 2.0, 3.0)
        var b := Vec3(4.0, 5.0, 6.0)
        var d: float = dot(a, b)
        var s: int = add_i32(19, 23)
        log.info(f"fastmath dot={d} add={s}")
"#;

/// Summary returned after loading `fastmath.efmod` and executing one frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunOutput {
    /// Selected backend label (`in_process`, `efvm_fallback`, or `unavailable_stub`).
    pub backend: String,
    /// Selection reason label (for example `approved_in_process`, `wasm_only`, `browser_fallback`).
    pub reason: String,
    /// Native target triple when running in-process.
    pub target: Option<String>,
    /// Optional security warning printed when native code is approved.
    pub warning: Option<String>,
    /// Log lines produced by the Büke caller.
    pub logs: Vec<String>,
    /// `(mapped_image_count, mapped_image_bytes)` when `NativeHost` is installed.
    pub mapped_images: Option<(usize, u64)>,
}

impl RunOutput {
    /// Formats the output as readable lines (shared by CLI and browser).
    pub fn format_lines(&self) -> String {
        let mut out = String::new();
        if let Some(w) = &self.warning {
            out.push_str(w);
            out.push('\n');
        }
        match &self.target {
            Some(t) => out.push_str(&format!("backend: {} ({}, target {t})\n", self.backend, self.reason)),
            None => out.push_str(&format!("backend: {} ({})\n", self.backend, self.reason)),
        }
        for line in &self.logs {
            out.push_str(line);
            out.push('\n');
        }
        if let Some((count, bytes)) = self.mapped_images {
            out.push_str(&format!("mapped images: {count} ({bytes} bytes)\n"));
        }
        out
    }
}

fn finish_run(engine: &mut Engine, mod_id: efeengine_core::scripting::ModuleId, warning: Option<String>) -> Result<RunOutput, String> {
    let sel = engine.scripting().native_selection(mod_id).cloned().ok_or_else(|| "mod did not record a native selection".to_string())?;
    start_caller(engine)?;
    engine.run_frames(1, 1.0 / 60.0);
    let logs = engine.scripting().log_lines().map(|l| l.text.clone()).collect();
    #[cfg(not(target_arch = "wasm32"))]
    let mapped_images = engine.resources().get::<efe_native_host::NativeHost>().map(|h| {
        let s = h.stats();
        (s.count, s.total_bytes)
    });
    #[cfg(target_arch = "wasm32")]
    let mapped_images = None;
    Ok(RunOutput {
        backend: sel.backend.as_str().to_string(),
        reason: sel.reason.as_str().to_string(),
        target: sel.target,
        warning,
        logs,
        mapped_images,
    })
}

/// Loads `pkg_bytes` in a headless engine (in-process when allowed on native, or EFVM fallback
/// when `no_native` is `true` or on `wasm32`) and executes one frame of the Büke caller.
pub fn run_package_bytes(pkg_bytes: &[u8], no_native: bool) -> Result<RunOutput, String> {
    let mut engine = Engine::with_config(config()).map_err(|e| format!("create headless engine: {e}"))?;
    let warning = configure_engine(&mut engine, pkg_bytes, no_native, None)?;
    let mod_id = engine
        .load_input(LoadInput::Package { label: "fastmath.efmod", bytes: pkg_bytes })
        .map_err(|e| format!("could not load the mod: {e}"))?
        .id();
    finish_run(&mut engine, mod_id, warning)
}

/// Native entry loading `pkg_path` from disk so external native libraries placed beside the
/// `.efmod` are also found.
#[cfg(not(target_arch = "wasm32"))]
pub fn run_package_path(pkg_path: &Path, no_native: bool) -> Result<RunOutput, String> {
    let pkg_bytes = std::fs::read(pkg_path).map_err(|e| format!("read {}: {e}", pkg_path.display()))?;
    let mut engine = Engine::with_config(config()).map_err(|e| format!("create headless engine: {e}"))?;
    let inspection = inspect(&pkg_bytes)?;
    let library = if no_native { None } else { launcher::external_library(pkg_path, &inspection)? };
    let warning = configure_engine(&mut engine, &pkg_bytes, no_native, library.as_deref())?;
    let mod_id = engine.load(pkg_path).map_err(|e| format!("could not load the mod: {e}"))?.id();
    finish_run(&mut engine, mod_id, warning)
}

fn configure_engine(engine: &mut Engine, pkg_bytes: &[u8], no_native: bool, library: Option<&[u8]>) -> Result<Option<String>, String> {
    use efeengine_core::mods::consent_request::{Choice, NativeRiskAccepted};
    use efeengine_core::mods::consent_store::ConsentStore;

    let inspection = inspect(pkg_bytes)?;
    let native = !no_native && !cfg!(target_arch = "wasm32");
    #[cfg(not(target_arch = "wasm32"))]
    if native {
        engine.add_plugin(efe_native_host::NativeHostPlugin::new()).map_err(|e| e.to_string())?;
    }
    let mut store = ConsentStore::new(GAME);
    let request = store.request(&inspection, context("Local package", native)).map_err(|e| e.to_string())?;
    let choice = if inspection.native.is_none() {
        Choice::Script
    } else if native {
        Choice::Native(NativeRiskAccepted::player_confirmed())
    } else {
        Choice::Fallback
    };
    store
        .save(request.answer(choice, pkg_bytes, &context("Local package", native), library).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    engine.set_mod_policy(store.approval_policy());
    Ok((native && inspection.native.is_some()).then(|| efeengine_core::efemod::NATIVE_WARNING.to_owned()))
}

#[cfg(all(doctest, not(target_arch = "wasm32"), feature = "window"))]
#[doc = include_str!("../../../docs/NATIVE_MODS.md")]
struct NativeModDocumentation;

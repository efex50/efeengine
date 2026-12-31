//! Shared host logic for `native_mod`: runs the same `fastmath.efmod` package with its approved
//! in-process native library, with `--no-native` (`NativeMode::WasmOnly` EFVM fallback), or in the
//! browser (EFVM fallback with zero native dependencies).
//!
//! Notice the Büke caller is identical in all three modes (no `cfg` checks or branch logic).

use efeengine_core::mods::{LoadInput, NativeMode, PresetPolicy};
use efeengine_core::prelude::{Engine, EngineConfig};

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
    engine.load_buke("caller", CALLER_BUKE).map_err(|e| format!("load Büke caller: {e}"))?;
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
    let mut engine = Engine::with_config(EngineConfig::headless()).map_err(|e| format!("create headless engine: {e}"))?;
    let warning = configure_engine(&mut engine, pkg_bytes, no_native)?;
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
    let mut engine = Engine::with_config(EngineConfig::headless()).map_err(|e| format!("create headless engine: {e}"))?;
    let warning = configure_engine(&mut engine, &pkg_bytes, no_native)?;
    let mod_id = engine.load(pkg_path).map_err(|e| format!("could not load the mod: {e}"))?.id();
    finish_run(&mut engine, mod_id, warning)
}

fn configure_engine(engine: &mut Engine, pkg_bytes: &[u8], no_native: bool) -> Result<Option<String>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if !no_native {
        use efe_native_host::NativeHostPlugin;
        use efeengine_core::efemod::{ReadLimits, inspect_mod};
        use efeengine_core::mods::{ApprovalPolicy, ConsentDecision, Grant, approve_mod};

        let inspection = inspect_mod(pkg_bytes, &ReadLimits::HARD).map_err(|e| format!("inspect fastmath.efmod: {e}"))?;
        let target = efe_native_host::host_target().map_err(|e| format!("unsupported native platform: {e}"))?;
        let warning = format!(
            "WARNING: Approving native mod `{}` {} ({target}). It will run in-process and get the same access to the computer as the game.",
            inspection.manifest.id, inspection.manifest.version
        );
        // Visible opt-in: a game that omits this line links no dynamic loader.
        engine.add_plugin(NativeHostPlugin::new()).map_err(|e| format!("install NativeHostPlugin: {e}"))?;
        let consent = approve_mod(
            &inspection,
            ConsentDecision {
                game_id: engine.scripting().registry().game().to_string(),
                grant: Grant::default(),
                native_mode: NativeMode::InProcess,
                native_target: Some(target.to_string()),
                dependencies: Vec::new(),
                user_provided: false,
            },
        )
        .map_err(|e| format!("build BoundConsent: {e}"))?;
        engine.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted()).with_approval(consent));
        return Ok(Some(warning));
    }

    let _ = pkg_bytes;
    if no_native {
        engine.scripting_mut().set_native_host_mode(Some(NativeMode::WasmOnly));
    }
    // No native approval is installed: the EFVM fallback runs under ordinary script permissions.
    engine.set_mod_policy(PresetPolicy::restricted());
    Ok(None)
}

/// Browser entry point invoked by `web/index.html` with the fetched `fastmath.efmod` bytes.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn run_fastmath(pkg_bytes: &[u8]) -> Result<String, String> {
    let out = run_package_bytes(pkg_bytes, false)?;
    Ok(out.format_lines())
}

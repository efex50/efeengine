//! The bundled black hole shader mod for Coin Dash 3D.
//!
//! Only the bundled package (`target/mods/coin_dash_3d/black_hole-1.0.0.efmod` on desktop,
//! `mods/black_hole-1.0.0.efmod` from the asset store on the web and Android) is loaded; player-imported
//! mods are not exposed here. A policy guard grants `shader.fragment` only during the
//! synchronous load of that verified bundled package, never by claimed manifest id alone.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use efeengine_core::mods::{LoadError, LoadInput, Loaded, ModPolicy, ModRequest, PresetPolicy};
use efeengine_core::prelude::*;
use efeengine_core::scripting::ModuleId;

use crate::controls::Controls;

pub const GAME: &str = "coin_dash_3d";
pub const MOD_ID: &str = "black_hole";
pub const BUNDLED_FILE: &str = "black_hole-1.0.0.efmod";
#[cfg(any(target_arch = "wasm32", target_os = "android"))]
const BUNDLED_KEY: &str = "mods/black_hole-1.0.0.efmod";

/// Policy handle stored on the engine so only [`load_bundled_bytes`] can transiently authorize
/// the bundled package's fragment shader stage.
#[derive(Clone, Default)]
struct PolicyGate {
    allow_bundled_fragment: Arc<AtomicBool>,
}

struct GrantGuard(Arc<AtomicBool>);

impl Drop for GrantGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct CoinDashPolicy {
    gate: PolicyGate,
    pending_warnings: Vec<String>,
}

impl ModPolicy for CoinDashPolicy {
    fn grant(&mut self, r: &ModRequest<'_>) -> Result<efeengine_core::mods::Grant, String> {
        let fragment =
            self.gate.allow_bundled_fragment.load(Ordering::Acquire) && r.manifest.id == MOD_ID && r.manifest.game.as_deref() == Some(GAME);
        let mut policy = if fragment { PresetPolicy::visual() } else { PresetPolicy::restricted() };
        let res = policy.grant(r);
        self.pending_warnings = policy.drain_warnings();
        res
    }

    fn drain_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_warnings)
    }

    fn exact_namespaces(&self) -> bool {
        true
    }
}

/// Set the game name and install the default-deny mod policy (safe before `EFE_API_EXPORT`).
pub fn setup(engine: &mut Engine) {
    engine.set_game_name(GAME);
    let gate = PolicyGate::default();
    engine.set_mod_policy(CoinDashPolicy { gate: gate.clone(), pending_warnings: Vec::new() });
    engine.insert_resource(gate);
}

/// Load a package claiming to be the bundled black hole mod.
///
/// Only callers loading the game's bundled artifact should set `grant_fragment = true`.
/// Any subsequent load (including another package claiming `id = "black_hole"`) runs with
/// `allow_bundled_fragment == false` and receives no shader stage grants.
pub fn load_bundled_bytes(engine: &mut Engine, label: &str, bytes: &[u8], grant_fragment: bool) -> Result<ModuleId, LoadError> {
    if engine.resources().get::<PolicyGate>().is_none() {
        setup(engine);
    }
    let gate = engine.resources().get::<PolicyGate>().map(|g| g.allow_bundled_fragment.clone());
    let _guard = match gate {
        Some(flag) if grant_fragment => {
            flag.store(true, Ordering::Release);
            Some(GrantGuard(flag))
        }
        _ => None,
    };
    let loaded = engine.load_input(LoadInput::Package { label, bytes })?;
    let Loaded::Package(id) = loaded else {
        return Err(LoadError::Io(format!("{label}: expected a package")));
    };
    Ok(id)
}

/// Where the packed `.efmod` lives on desktop: `target/mods/coin_dash_3d/black_hole-1.0.0.efmod`
/// relative to `target/<profile>/<exe>`.
#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
pub fn bundled_path() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.parent()?.join("mods").join(GAME).join(BUNDLED_FILE))
}

#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
fn read_bundled() -> Option<(String, Vec<u8>)> {
    let path = bundled_path()?;
    if !path.is_file() {
        global_warn(&format!("[{GAME}] bundled mod missing at {} (run `cargo xtask mods {GAME}`)", path.display()));
        return None;
    }
    match std::fs::read(&path) {
        Ok(bytes) => Some((BUNDLED_FILE.to_string(), bytes)),
        Err(error) => {
            global_warn(&format!("[{GAME}] cannot read {}: {error}", path.display()));
            None
        }
    }
}

#[cfg(any(target_arch = "wasm32", target_os = "android"))]
fn read_bundled(engine: &Engine) -> Option<(String, Vec<u8>)> {
    let storage = engine.resources().get::<efeengine_storage::Storage>()?;
    let key = efeengine_platform::fs::Key::parse(BUNDLED_KEY).ok()?;
    match storage.mounts().assets.get_bytes(&key) {
        Ok(bytes) => Some((BUNDLED_FILE.to_string(), bytes.to_vec())),
        Err(error) => {
            global_warn(&format!("[{GAME}] bundled mod missing at {BUNDLED_KEY}: {error}"));
            None
        }
    }
}

/// Load the bundled black hole mod unless disabled by `controls.mods` or `EFE_API_EXPORT`.
/// A missing or failing package logs a warning and never stops the game.
pub fn load_bundled(engine: &mut Engine, controls: &Controls) -> Option<ModuleId> {
    #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
    if std::env::var_os("EFE_API_EXPORT").is_some() {
        return None;
    }
    if !controls.mods {
        global_info(&format!("[{GAME}] mods disabled"));
        return None;
    }
    #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
    let (label, bytes) = read_bundled()?;
    #[cfg(any(target_arch = "wasm32", target_os = "android"))]
    let (label, bytes) = read_bundled(engine)?;

    match load_bundled_bytes(engine, &label, &bytes, controls.shader_grant) {
        Ok(id) => {
            let grant = engine.package(id).is_some_and(|p| p.grant.shader.fragment);
            global_info(&format!("[{GAME}] loaded mod {label} (fragment grant: {grant})"));
            Some(id)
        }
        Err(error) => {
            global_warn(&format!("[{GAME}] mod {label} failed to load: {error}"));
            None
        }
    }
}

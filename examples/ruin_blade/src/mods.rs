//! The bundled `arcane_sparks` 2D shader mod for Ruin Blade.
//!
//! Only the bundled package (`target/mods/ruin_blade/arcane_sparks-1.0.0.efmod` on desktop,
//! `mods/arcane_sparks-1.0.0.efmod` from the asset store on the web and Android) is loaded;
//! player-imported mods are not exposed here. A transient policy guard grants `engine.shader`,
//! `engine.math`, `ruin_blade.spells`, and `shader.fragment` only during the synchronous load
//! of that bundled package, never by claimed manifest id alone.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use efeengine_core::mods::{DefaultPolicy, Grant, LoadError, LoadInput, Loaded, ModPolicy, ModRequest, PresetPolicy};
use efeengine_core::prelude::*;
use efeengine_core::scripting::ModuleId;

/// Game name recorded in the exported API index and mod manifest.
pub const GAME: &str = "ruin_blade";
/// Manifest id of the bundled reference shader mod.
pub const MOD_ID: &str = "arcane_sparks";
/// File name produced by `efescript::pack::pack_dir` / `cargo xtask mods ruin_blade`.
pub const BUNDLED_FILE: &str = "arcane_sparks-1.0.0.efmod";
/// Per-frame VM instruction budget granted to the bundled mod.
pub const VM_BUDGET: u64 = 1_000_000;
#[cfg(any(target_arch = "wasm32", target_os = "android"))]
const BUNDLED_KEY: &str = "mods/arcane_sparks-1.0.0.efmod";

/// Runtime switches for loading the bundled shader mod.
///
/// Natively controlled by environment variables (`RUIN_BLADE_MODS=0`,
/// `RUIN_BLADE_SHADER_GRANT=0`) or command-line arguments (`mods=0` / `--mods=0`,
/// `shader_grant=0` / `--shader_grant=0`); on the web by query parameters (`?mods=0`,
/// `?shader_grant=0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Controls {
    /// Load the bundled shader mod (`mods=0` disables it).
    pub mods: bool,
    /// Grant the bundled mod `shader.fragment` (`shader_grant=0` denies it to verify fallback).
    pub shader_grant: bool,
}

impl Default for Controls {
    fn default() -> Self {
        Self { mods: true, shader_grant: true }
    }
}

impl Controls {
    /// Parse switches from a `name -> value` lookup; missing values keep defaults.
    pub fn parse(get: impl Fn(&str) -> Option<String>) -> Self {
        let off = |name| get(name).is_some_and(|v| v == "0");
        Self { mods: !off("mods"), shader_grant: !off("shader_grant") }
    }

    /// Read switches from query parameters on wasm or env vars + CLI arguments on native.
    pub fn from_host() -> Self {
        #[cfg(target_arch = "wasm32")]
        {
            let search = web_sys::window().and_then(|w| w.location().search().ok());
            let query = search.and_then(|q| web_sys::UrlSearchParams::new_with_str(&q).ok());
            Self::parse(|name| query.as_ref().and_then(|q| q.get(name)))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let args: Vec<String> = std::env::args().skip(1).collect();
            Self::parse_native(|name| std::env::var(format!("RUIN_BLADE_{}", name.to_uppercase())).ok(), &args)
        }
    }

    /// Parse native switches where explicit CLI arguments (`name=val` or `--name=val`) override env vars.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn parse_native(env: impl Fn(&str) -> Option<String>, args: &[String]) -> Self {
        Self::parse(|name| {
            let prefix = format!("{name}=");
            let flag_prefix = format!("--{name}=");
            args.iter()
                .rev()
                .find_map(|arg| arg.strip_prefix(&flag_prefix).or_else(|| arg.strip_prefix(&prefix)).map(str::to_owned))
                .or_else(|| env(name))
        })
    }
}

/// Policy gate stored on the engine so only [`load_bundled_bytes`] can transiently authorize
/// the bundled mod's namespaces and fragment shader stage.
#[derive(Clone, Default)]
struct PolicyGate {
    allow_bundled: Arc<AtomicBool>,
    allow_fragment: Arc<AtomicBool>,
}

struct GrantGuard {
    allow_bundled: Arc<AtomicBool>,
    allow_fragment: Arc<AtomicBool>,
}

impl Drop for GrantGuard {
    fn drop(&mut self) {
        self.allow_fragment.store(false, Ordering::Release);
        self.allow_bundled.store(false, Ordering::Release);
    }
}

struct RuinBladePolicy {
    gate: PolicyGate,
    pending_warnings: Vec<String>,
}

impl ModPolicy for RuinBladePolicy {
    fn grant(&mut self, r: &ModRequest<'_>) -> Result<Grant, String> {
        let bundled =
            self.gate.allow_bundled.load(Ordering::Acquire) && r.manifest.id == MOD_ID && r.manifest.game.as_deref() == Some(GAME);
        if !bundled {
            self.pending_warnings.clear();
            return DefaultPolicy.grant(r);
        }
        let mut policy = PresetPolicy::visual().game("ruin_blade.spells").budget(VM_BUDGET);
        if !self.gate.allow_fragment.load(Ordering::Acquire) {
            policy = policy.without("shader.fragment");
        }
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
    engine.set_mod_policy(RuinBladePolicy { gate: gate.clone(), pending_warnings: Vec::new() });
    engine.insert_resource(gate);
}

/// Load a package claiming to be the bundled `arcane_sparks` mod.
///
/// Only callers loading the game's bundled artifact should call this helper. The transient
/// policy guard opens only for this synchronous call and closes on return (or error/panic),
/// granting only `engine.shader`, `engine.math`, `ruin_blade.spells`, and (when
/// `grant_fragment` is `true`) `shader.fragment` under the reference budget and default memory
/// limits. Any subsequent load (including another package claiming `id = "arcane_sparks"`)
/// receives [`Grant::default`].
pub fn load_bundled_bytes(engine: &mut Engine, label: &str, bytes: &[u8], grant_fragment: bool) -> Result<ModuleId, LoadError> {
    if engine.resources().get::<PolicyGate>().is_none() {
        setup(engine);
    }
    let _guard = engine.resources().get::<PolicyGate>().map(|g| {
        g.allow_fragment.store(grant_fragment, Ordering::Release);
        g.allow_bundled.store(true, Ordering::Release);
        GrantGuard { allow_bundled: Arc::clone(&g.allow_bundled), allow_fragment: Arc::clone(&g.allow_fragment) }
    });
    let loaded = engine.load_input(LoadInput::Package { label, bytes })?;
    let Loaded::Package(id) = loaded else {
        return Err(LoadError::Io(format!("{label}: expected a package")));
    };
    Ok(id)
}

/// Where the packed `.efmod` lives on desktop: `target/mods/ruin_blade/arcane_sparks-1.0.0.efmod`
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

/// Load the bundled `arcane_sparks` mod unless disabled by `controls.mods` or `EFE_API_EXPORT`.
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

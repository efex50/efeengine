//! Shared native + browser runner for the prepacked 4-counter mod-sides fixture (`mod_sides.efmod`).
//!
//! Runs the package for 10 frames under `Role::Server`, `Role::Client`, and no role (`None`),
//! returning `[server_tick, client_tick, hybrid_tick, frame]` hit counts for each role.

use std::sync::{Arc, Mutex};

use efeengine_core::efemod::Role;
use efeengine_core::efevm::api::ApiIndex;
use efeengine_core::efevm::{ApiType, HostFn, HostOk};
use efeengine_core::mods::{Grant, LoadInput, ModRequest};
use efeengine_core::prelude::{Engine, EngineConfig};
use efeengine_core::scripting::LogLevel;

const DT: f64 = 1.0 / 60.0;
const FRAMES: usize = 10;

/// Four `[server, client, hybrid, legacy]` hit counts collected across the three roles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModSidesReport {
    /// Counts under `Role::Server` (expected `[10, 0, 10, 10]`).
    pub server: [usize; 4],
    /// Counts under `Role::Client` (expected `[0, 10, 10, 10]`).
    pub client: [usize; 4],
    /// Counts with no `Role` resource (expected `[10, 10, 10, 10]`).
    pub none: [usize; 4],
}

impl ModSidesReport {
    /// Formats the report as a JSON object string shared by native tests and the browser page.
    pub fn to_json(&self) -> String {
        serde_json::json!({
            "server": self.server,
            "client": self.client,
            "none": self.none,
        })
        .to_string()
    }
}

/// Registers the `test` namespace and `test.hit(tag: i64)` counter hook on `engine`.
fn register_host(engine: &mut Engine, hits: Arc<Mutex<Vec<i64>>>) -> Result<(), String> {
    engine.define_namespace("test", 1, "mod_sides_host", "Mod-sides counter hooks.").map_err(|e| e.to_string())?;
    engine
        .register_host_fn(HostFn::new("test", "hit").doc("Record a numeric hit.").param("tag", ApiType::I64), move |_c, a, _r| {
            hits.lock().expect("hits lock").push(a.i64(0)?);
            Ok(HostOk::Continue)
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Builds the exact `ApiIndex` containing only the `test` namespace used by `mod_sides.efmod`.
pub fn test_api_index() -> Result<ApiIndex, String> {
    let mut engine = Engine::with_config(EngineConfig::headless()).map_err(|e| e.to_string())?;
    register_host(&mut engine, Arc::new(Mutex::new(Vec::new())))?;
    let full = engine.scripting().registry().index();
    let mut api = ApiIndex { game: "mod_sides_host".to_string(), ..ApiIndex::default() };
    api.namespaces = full.namespaces.into_iter().filter(|n| n.name == "test").collect();
    api.functions = full.functions.into_iter().filter(|f| f.namespace == "test").collect();
    Ok(api)
}

fn run_role(bytes: &[u8], role: Option<Role>) -> Result<[usize; 4], String> {
    let mut engine = Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).map_err(|e| e.to_string())?;
    let hits = Arc::new(Mutex::new(Vec::new()));
    register_host(&mut engine, Arc::clone(&hits))?;
    engine.set_mod_policy(|_: &ModRequest<'_>| Ok(Grant { namespaces: vec!["test".into()], ..Grant::default() }));
    if let Some(r) = role {
        engine.insert_resource(r);
    }
    engine.load_input(LoadInput::Package { label: "mod_sides.efmod", bytes }).map_err(|e| e.to_string())?;
    engine.run_frames(FRAMES, DT);
    let errs: Vec<String> = engine.scripting().log_lines().filter(|l| l.level == LogLevel::Error).map(|l| l.text.clone()).collect();
    if !errs.is_empty() {
        return Err(format!("mod_sides role={role:?} errors: {}", errs.join("; ")));
    }
    let log = hits.lock().expect("hits lock");
    let count = |tag: i64| log.iter().filter(|&&v| v == tag).count();
    Ok([count(1), count(2), count(3), count(4)])
}

/// Runs `mod_sides.efmod` bytes for 10 frames under `Server`, `Client`, and `None`.
pub fn run_mod_sides_bytes(bytes: &[u8]) -> Result<ModSidesReport, String> {
    Ok(ModSidesReport {
        server: run_role(bytes, Some(Role::Server))?,
        client: run_role(bytes, Some(Role::Client))?,
        none: run_role(bytes, None)?,
    })
}

/// Browser entry point: runs `mod_sides.efmod` for all three roles and returns the JSON counters.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn run_mod_sides(bytes: Vec<u8>) -> Result<String, String> {
    Ok(run_mod_sides_bytes(&bytes)?.to_json())
}

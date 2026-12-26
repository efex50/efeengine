//! J0.3: the import table of every script_demo module, in module order.
//! Run with `cargo test -p script_demo --features jit --test jit_imports`.
#![cfg(all(feature = "jit", not(target_family = "wasm")))]

use std::path::Path;

use efeengine_core::cache::{CacheConfig, CacheDir};
use efeengine_core::efa::asm::{AsmOptions, FsSource, assemble_program};
use efeengine_core::efa::mod_folder::{BuildLimits, build_mod, list_assets};
use efeengine_core::efevm::Module;
use efeengine_core::efevm_jit::import_table;
use efeengine_core::mods::{Grant, ModRequest};
use efeengine_core::prelude::*;
use script_demo::setup;

fn policy(r: &ModRequest<'_>) -> Result<Grant, String> {
    let ns: &[&str] = match r.manifest.id.as_str() {
        "inventory" => &["engine.log", "engine.events"],
        "shop" => &["engine.events", "game"],
        _ => &[],
    };
    Ok(Grant { namespaces: ns.iter().map(|s| s.to_string()).collect(), ..Grant::default() })
}

/// The table as `index ns.name` lines, after checking every entry against the engine's index.
fn table(e: &Engine, module: &Module) -> Vec<String> {
    let api = e.api_index();
    let table = import_table(module);
    assert_eq!(table.len(), module.data().imports.len());
    table
        .iter()
        .map(|d| {
            let f = api.function(d.namespace, d.name).unwrap_or_else(|| panic!("{}.{} is not in the index", d.namespace, d.name));
            assert_eq!(&f.func_type(), d.ty, "{}.{}", d.namespace, d.name);
            format!("{} {}.{}", d.index, d.namespace, d.name)
        })
        .collect()
}

#[test]
fn every_import_of_every_script_demo_module_is_listed() {
    let cfg = EngineConfig { script_cache: CacheConfig { disk: CacheDir::Off, ..Default::default() }, ..EngineConfig::headless() };
    let mut e = Engine::with_config(cfg).expect("headless engine");
    setup(&mut e);
    e.set_mod_policy(policy);
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    // A mod is built before it is loaded (afterwards its own structs are in the index), and
    // loaded before the mods and scripts that import what it provides.
    let mut mods = Vec::new();
    for name in ["adder", "inventory", "shop"] {
        let dir = root.join("mods").join(name);
        let assets = list_assets(&dir).expect("assets");
        let built = build_mod(&FsSource::new(&dir), Some(&e.api_index()), &assets, &BuildLimits::default())
            .unwrap_or_else(|err| panic!("{name}: {err}"));
        mods.push(table(&e, &built.module));
        e.load(&dir).unwrap_or_else(|err| panic!("{name}: {err}"));
    }
    let api = e.api_index();
    let script = |name: &str| {
        let opts = AsmOptions { api: Some(&api), ..AsmOptions::default() };
        assemble_program(name, &FsSource::new(root.join("scripts")), &opts).unwrap_or_else(|err| panic!("{name}: {err}"))
    };

    assert_eq!(table(&e, &script("mover.efa")), ["0 engine.log.info", "1 engine.world.get", "2 engine.world.set", "3 game.score_add"]);
    assert_eq!(table(&e, &script("mod_user.efa")), ["0 adder.add", "1 game.score_add"]);
    assert_eq!(mods[0], [""; 0], "adder");
    assert_eq!(mods[1], ["0 engine.log.info", "1 engine.events.send"], "inventory");
    assert_eq!(mods[2], ["0 inventory.give", "1 engine.events.count", "2 engine.events.read", "3 game.report"], "shop");
}

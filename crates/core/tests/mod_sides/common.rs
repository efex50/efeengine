//! Shared 4-counter fixture and helpers for the mod system sides acceptance suite (A6).

#![allow(dead_code)]

use std::collections::BTreeMap;
#[cfg(not(target_family = "wasm"))]
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use efeengine_core::cache::{CacheConfig, CacheDir};
use efeengine_core::efemod::{Manifest, Package, Role, Side, SystemDecl, SystemKind};
use efeengine_core::efevm::ValType::{F32, I64};
use efeengine_core::efevm::{ApiType, FuncType, FunctionBuilder, HostFn, Module, ModuleBuilder, Op};
use efeengine_core::mods::{Grant, LoadError, LoadInput, ModRequest};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{LogLevel, ModuleId, Script};

pub const DT: f64 = 1.0 / 60.0;

pub const HIT_SERVER: i64 = 1;
pub const HIT_CLIENT: i64 = 2;
pub const HIT_HYBRID: i64 = 3;
pub const HIT_LEGACY: i64 = 4;
pub const HIT_ENT_SERVER: i64 = 5;
pub const HIT_ENT_CLIENT: i64 = 6;
pub const HIT_ENT_HYBRID: i64 = 7;
pub const HIT_ENT_LEGACY: i64 = 8;
pub const HIT_INIT: i64 = 9;

pub type Hits = Arc<Mutex<Vec<i64>>>;

#[cfg(not(target_family = "wasm"))]
pub struct TempDir(pub PathBuf);

#[cfg(not(target_family = "wasm"))]
impl TempDir {
    pub fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("efe_mod_sides_{tag}_{}_{nanos}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        TempDir(dir)
    }
}

#[cfg(not(target_family = "wasm"))]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Writes `bytes` to `path` and advances its mtime so file watchers see a change immediately.
#[cfg(not(target_family = "wasm"))]
pub fn replace_file(path: &Path, bytes: &[u8], bump_secs: u64) {
    std::fs::write(path, bytes).expect("write replacement file");
    let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + bump_secs);
    let f = std::fs::File::options().write(true).open(path).expect("open replacement file");
    f.set_modified(t).expect("bump mtime");
}

/// Triggers file/source hot-reload checks reliably: advances past the 0.25 s `game_time`
/// throttle and runs one frame at `DT` so `Stage::PreUpdate` executes `script_reload`.
#[cfg(not(target_family = "wasm"))]
pub fn trigger_reload(e: &mut Engine) {
    e.run_frames(1, 0.3);
    e.run_frames(1, DT);
}

pub fn new_engine_with_cache(role: Option<Role>, threads: Threads, script_cache: CacheConfig) -> (Engine, Hits) {
    let mut e =
        Engine::with_config(EngineConfig { fixed_dt: DT, threads, script_cache, ..EngineConfig::headless() }).expect("headless engine");
    e.define_namespace("test", 1, "testgame", "Mod-sides acceptance hooks.").unwrap();
    let hits: Hits = Arc::new(Mutex::new(Vec::new()));
    let h = hits.clone();
    e.register_host_fn(HostFn::new("test", "hit").doc("Record a numeric hit.").param("tag", ApiType::I64), move |_c, a, _r| {
        h.lock().unwrap().push(a.i64(0)?);
        Ok(efeengine_core::efevm::HostOk::Continue)
    })
    .unwrap();
    e.set_mod_policy(|req: &ModRequest<'_>| {
        let mut ns = vec!["test".to_string()];
        for n in &req.manifest.permissions.namespaces {
            if n != "test" {
                ns.push(n.clone());
            }
        }
        Ok(Grant { namespaces: ns, budget: req.manifest.permissions.budget.unwrap_or(1_000_000), ..Grant::default() })
    });
    if let Some(r) = role {
        e.insert_resource(r);
    }
    (e, hits)
}

pub fn new_engine(role: Option<Role>, threads: Threads) -> (Engine, Hits) {
    new_engine_with_cache(role, threads, CacheConfig { disk: CacheDir::Off, ..Default::default() })
}

pub fn count(hits: &Hits, tag: i64) -> usize {
    hits.lock().unwrap().iter().filter(|&&v| v == tag).count()
}

pub fn clear_hits(hits: &Hits) {
    hits.lock().unwrap().clear();
}

pub fn errors(e: &Engine) -> Vec<String> {
    e.scripting().log_lines().filter(|l| l.level == LogLevel::Error).map(|l| l.text.clone()).collect()
}

pub fn warns(e: &Engine) -> Vec<String> {
    e.scripting().log_lines().filter(|l| l.level == LogLevel::Warn).map(|l| l.text.clone()).collect()
}

pub fn decl(export: &str, kind: SystemKind, side: Side) -> SystemDecl {
    SystemDecl { export: export.into(), kind, side }
}

pub fn manifest(id: &str, ver: &str, systems: Vec<SystemDecl>) -> Manifest {
    let mut m = Manifest::new(id, ver.parse().unwrap());
    m.permissions.namespaces = vec!["test".into()];
    m.systems = systems;
    m
}

pub fn pack(m: &Manifest, module: &Module) -> Vec<u8> {
    Package::write(m, &module.encode(), &BTreeMap::new()).unwrap()
}

pub fn load_pkg(e: &mut Engine, label: &str, bytes: &[u8]) -> Result<ModuleId, LoadError> {
    e.load_input(LoadInput::Package { label, bytes }).map(|l| l.id())
}

/// Expected `[server, client, hybrid, legacy]` counts after 10 frames for `role`.
pub const fn expected_counters(role: Option<Role>) -> [usize; 4] {
    match role {
        Some(Role::Server) => [10, 0, 10, 10],
        Some(Role::Client) => [0, 10, 10, 10],
        None => [10, 10, 10, 10],
    }
}

/// Runs 10 frames and returns `[server, client, hybrid, legacy]` hit counts (shifted by `offset`).
pub fn run_ten_frames_offset(e: &mut Engine, hits: &Hits, offset: i64) -> [usize; 4] {
    clear_hits(hits);
    e.run_frames(10, DT);
    [count(hits, HIT_SERVER + offset), count(hits, HIT_CLIENT + offset), count(hits, HIT_HYBRID + offset), count(hits, HIT_LEGACY + offset)]
}

/// Runs 10 frames and returns `[server, client, hybrid, legacy]` hit counts.
pub fn run_ten_frames(e: &mut Engine, hits: &Hits) -> [usize; 4] {
    run_ten_frames_offset(e, hits, 0)
}

/// Runs 10 frames and asserts `[server, client, hybrid, legacy]` against `expected_counters(role)`.
pub fn assert_ten_frames(e: &mut Engine, hits: &Hits, role: Option<Role>, ctx: &str) {
    let got = run_ten_frames(e, hits);
    assert!(errors(e).is_empty(), "{ctx}: unexpected errors: {:?}", errors(e));
    assert_eq!(got, expected_counters(role), "{ctx}: role={role:?}");
}

/// Runs 10 frames and returns `(frame_counters, entity_counters)` for `role`.
pub fn run_ten_frames_with_entities(e: &mut Engine, hits: &Hits) -> ([usize; 4], [usize; 4]) {
    clear_hits(hits);
    e.run_frames(10, DT);
    let frames = [count(hits, HIT_SERVER), count(hits, HIT_CLIENT), count(hits, HIT_HYBRID), count(hits, HIT_LEGACY)];
    let ents = [count(hits, HIT_ENT_SERVER), count(hits, HIT_ENT_CLIENT), count(hits, HIT_ENT_HYBRID), count(hits, HIT_ENT_LEGACY)];
    (frames, ents)
}

pub fn spawn_matrix_entities(e: &mut Engine, id: ModuleId) -> [Entity; 4] {
    [
        e.world_mut().spawn((Script::new(id, "srv_ent"),)),
        e.world_mut().spawn((Script::new(id, "cli_ent"),)),
        e.world_mut().spawn((Script::new(id, "hyb_ent"),)),
        e.world_mut().spawn((Script::new(id, "leg_ent"),)),
    ]
}

pub fn raw_counter_decls() -> Vec<SystemDecl> {
    vec![
        decl("server_tick", SystemKind::Frame, Side::Server),
        decl("client_tick", SystemKind::Frame, Side::Client),
        decl("hybrid_tick", SystemKind::Frame, Side::Hybrid),
        decl("srv_ent", SystemKind::Entity, Side::Server),
        decl("cli_ent", SystemKind::Entity, Side::Client),
        decl("hyb_ent", SystemKind::Entity, Side::Hybrid),
    ]
}

/// Builds the 4-counter EFVM fixture plus `init` and 4 entity entries (`srv_ent`, `cli_ent`,
/// `hyb_ent`, `leg_ent`). Entity entries record a hit and return `state + 1`.
pub fn raw_counter_module(tag_offset: i64) -> Module {
    let mut mb = ModuleBuilder::new();
    let hit = mb.import("test", "hit", FuncType::new([I64], []));

    let mut init = FunctionBuilder::new(2);
    init.const_i64(0, HIT_INIT + tag_offset);
    init.call(hit, 0);
    init.ret(0);
    let init_fn = mb.add_func(FuncType::new([], []), init);
    mb.export_func("init", init_fn);

    for (name, tag) in [("server_tick", HIT_SERVER), ("client_tick", HIT_CLIENT), ("hybrid_tick", HIT_HYBRID), ("frame", HIT_LEGACY)] {
        let mut f = FunctionBuilder::new(2);
        f.const_i64(1, tag + tag_offset);
        f.call(hit, 1);
        f.ret(0);
        let id = mb.add_func(FuncType::new([F32], []), f);
        mb.export_func(name, id);
    }

    for (name, tag) in [("srv_ent", HIT_ENT_SERVER), ("cli_ent", HIT_ENT_CLIENT), ("hyb_ent", HIT_ENT_HYBRID), ("leg_ent", HIT_ENT_LEGACY)]
    {
        let mut f = FunctionBuilder::new(5);
        f.const_i64(3, tag + tag_offset);
        f.call(hit, 3);
        f.const_i64(4, 1);
        f.op3(Op::I64Add, 3, 2, 4);
        f.ret(3);
        let id = mb.add_func(FuncType::new([I64, F32, I64], [I64]), f);
        mb.export_func(name, id);
    }

    mb.finish().unwrap()
}

#[cfg(feature = "buke")]
pub fn buke_counter_src() -> &'static str {
    "\
from test import hit

@server_system
func server_tick(dt: float):
    hit(1)

@client_system
func client_tick(dt: float):
    hit(2)

@hybrid_system
func hybrid_tick(dt: float):
    hit(3)

func frame(dt: float):
    hit(4)
"
}

#[cfg(feature = "buke")]
pub fn buke_counter_toml(id: &str, version: &str) -> String {
    format!(
        "\
[mod]
id = \"{id}\"
version = \"{version}\"

[permissions]
namespaces = [\"test\"]

[build]
entry = \"src/main.buke\"
"
    )
}

#[cfg(feature = "efa")]
pub fn efa_counter_src() -> &'static str {
    "\
import test.hit

export fn server_tick(dt: f32) {
    reg t
    const.i64 t, 1
    call test.hit(t)
    ret
}

export fn client_tick(dt: f32) {
    reg t
    const.i64 t, 2
    call test.hit(t)
    ret
}

export fn hybrid_tick(dt: f32) {
    reg t
    const.i64 t, 3
    call test.hit(t)
    ret
}

export fn frame(dt: f32) {
    reg t
    const.i64 t, 4
    call test.hit(t)
    ret
}
"
}

#[cfg(feature = "efa")]
pub fn efa_counter_toml(id: &str, version: &str) -> String {
    format!(
        "\
[mod]
id = \"{id}\"
version = \"{version}\"

[permissions]
namespaces = [\"test\"]

[[system]]
export = \"server_tick\"
kind = \"frame\"
side = \"Server\"

[[system]]
export = \"client_tick\"
kind = \"frame\"
side = \"Client\"

[[system]]
export = \"hybrid_tick\"
kind = \"frame\"
side = \"Hybrid\"
"
    )
}

#[cfg(all(feature = "wasm-mods", not(target_family = "wasm")))]
pub fn wasm_counter_toml(id: &str, version: &str, wasm_file: &str) -> String {
    format!(
        "\
[mod]
id = \"{id}\"
version = \"{version}\"

[permissions]
namespaces = [\"test\"]

[build]
wasm = \"{wasm_file}\"

[[system]]
export = \"server_tick\"
kind = \"frame\"
side = \"Server\"

[[system]]
export = \"client_tick\"
kind = \"frame\"
side = \"Client\"

[[system]]
export = \"hybrid_tick\"
kind = \"frame\"
side = \"Hybrid\"
"
    )
}

#[cfg(feature = "efa")]
pub fn pack_folder(e: &Engine, files: &efeengine_core::efa::asm::MemSource) -> Vec<u8> {
    let api = e.scripting().registry().index();
    let built =
        efeengine_core::efa::mod_folder::build_mod(files, Some(&api), &[], &efeengine_core::efa::mod_folder::BuildLimits::default())
            .expect("build_mod");
    Package::write_with_roots(&built.manifest, &built.module.encode(), built.roots.as_deref(), &built.assets).expect("write package")
}

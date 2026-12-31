//! Folder-build packaging and cache tests for explicit mod system sides (package A3).

use std::path::PathBuf;

use efa::asm::MemSource;
use efa::mod_folder::{BuildLimits, build_mod};
use efemod::{Package, ReadLimits, Role, Side, SystemDecl, SystemKind};

use crate::engine::scripting::Scripting;
use crate::engine::scripting::cache::{CacheConfig, CacheDir};
use crate::engine::scripting::load::LoadInput;
use crate::engine::scripting::packages::{Grant, ModRequest};
use crate::engine::{Engine, EngineConfig};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("efeengine-a3-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scripting_with_disk(dir: &TempDir) -> Scripting {
    Scripting::new(CacheConfig { disk: CacheDir::Path(dir.0.clone()), memory: true, max_disk_bytes: 16 * 1024 * 1024 })
}

#[test]
fn efa_build_folder_matches_in_memory_and_survives_stale_disk_cache() {
    let tmp = TempDir::new("efa-cache");
    let mut s = scripting_with_disk(&tmp);
    let efa_src = "\
export fn score_tick(dt: f32) {
    ret
}
export fn follow_camera(entity: i64, dt: f32, state: i64) -> i64 {
    ret state
}
";
    let toml_server = "\
[mod]
id = \"arena\"
version = \"1.0.0\"

[[system]]
export = \"score_tick\"
kind = \"frame\"
side = \"Server\"

[[system]]
export = \"follow_camera\"
kind = \"entity\"
side = \"Client\"
";
    let files_server = MemSource::new().with("mod.toml", toml_server).with("src/main.efa", efa_src);

    // Cold folder build matches in-memory `build_mod` + `Package::write_with_roots` -> `Package::read`.
    let cold = s.build_folder("arena", &files_server, &[], None).unwrap();
    let in_mem = build_mod(&files_server, Some(&s.registry.index()), &[], &BuildLimits::default()).unwrap();
    let pkg_bytes = Package::write_with_roots(&in_mem.manifest, &in_mem.module.encode(), in_mem.roots.as_deref(), &in_mem.assets).unwrap();
    let read_back = Package::read(&pkg_bytes, &ReadLimits::default()).unwrap();
    assert_eq!(cold.pkg.manifest.systems, read_back.manifest.systems);
    assert_eq!(cold.pkg.manifest.format_version(), 2);
    assert_eq!(s.cache.stats().disk_writes, 1);

    // Change only `mod.toml` side: disk cache hits, yet the returned declaration updates.
    let toml_client = toml_server.replace("side = \"Server\"", "side = \"Client\"");
    let files_client = MemSource::new().with("mod.toml", &toml_client).with("src/main.efa", efa_src);
    let warm = s.build_folder("arena", &files_client, &[], None).unwrap();
    assert_eq!(s.cache.stats().disk_hits, 1);
    assert_eq!(
        warm.pkg.manifest.systems,
        vec![
            SystemDecl { export: "score_tick".into(), kind: SystemKind::Frame, side: Side::Client },
            SystemDecl { export: "follow_camera".into(), kind: SystemKind::Entity, side: Side::Client },
        ]
    );

    // Remove all `[[system]]` entries while keeping the same cached `.efa`: reverts to format 1.
    let toml_untagged = "[mod]\nid = \"arena\"\nversion = \"1.0.0\"\n";
    let files_untagged = MemSource::new().with("mod.toml", toml_untagged).with("src/main.efa", efa_src);
    let untagged = s.build_folder("arena", &files_untagged, &[], None).unwrap();
    assert_eq!(s.cache.stats().disk_hits, 2);
    assert!(untagged.pkg.manifest.systems.is_empty());
    assert_eq!(untagged.pkg.manifest.format_version(), 1);

    // Change only `mod.toml` to declare a missing export: still fails on a cache hit.
    let toml_bad = format!("{toml_untagged}[[system]]\nexport = \"missing\"\nkind = \"frame\"\nside = \"Server\"\n");
    let files_bad = MemSource::new().with("mod.toml", &toml_bad).with("src/main.efa", efa_src);
    let err = s.build_folder("arena", &files_bad, &[], None).err().expect("expected error").to_string();
    assert_eq!(s.cache.stats().disk_hits, 3);
    assert!(err.contains("missing") && err.contains("not exported"), "{err}");
}

#[cfg(all(feature = "wasm-mods", not(target_family = "wasm")))]
#[test]
fn wasm_build_folder_survives_stale_disk_cache() {
    let mut wasm = Vec::new();
    wasm.extend_from_slice(b"\0asm\x01\0\0\0");
    wasm.extend_from_slice(&[1, 12, 2, 0x60, 1, 0x7d, 0, 0x60, 3, 0x7e, 0x7d, 0x7e, 1, 0x7e]);
    wasm.extend_from_slice(&[3, 3, 2, 0, 1]);
    wasm.extend_from_slice(&[5, 3, 1, 0, 1]);
    let ex0 = b"\x04tick\x00\x00";
    let ex1 = b"\x05mover\x00\x01";
    wasm.push(7);
    wasm.push((1 + ex0.len() + ex1.len()) as u8);
    wasm.push(2);
    wasm.extend_from_slice(ex0);
    wasm.extend_from_slice(ex1);
    wasm.extend_from_slice(&[10, 9, 2, 2, 0, 0x0b, 4, 0, 0x20, 2, 0x0b]);

    let tmp = TempDir::new("wasm-cache");
    let mut s = scripting_with_disk(&tmp);
    let toml_a = "\
[mod]
id = \"wmod\"
version = \"1.0.0\"

[build]
wasm = \"mod.wasm\"

[[system]]
export = \"tick\"
kind = \"frame\"
side = \"Server\"

[[system]]
export = \"mover\"
kind = \"entity\"
side = \"Client\"
";
    let files_a = MemSource::new().with("mod.toml", toml_a).with_bytes("mod.wasm", &wasm);
    let cold = s.build_folder("wmod", &files_a, &[], None).unwrap();
    let in_mem = build_mod(&files_a, Some(&s.registry.index()), &[], &BuildLimits::default()).unwrap();
    assert_eq!(cold.pkg.manifest.systems, in_mem.manifest.systems);
    assert_eq!(s.cache.stats().disk_writes, 1);

    let toml_b = toml_a.replace("side = \"Server\"", "side = \"Hybrid\"");
    let files_b = MemSource::new().with("mod.toml", &toml_b).with_bytes("mod.wasm", &wasm);
    let warm = s.build_folder("wmod", &files_b, &[], None).unwrap();
    assert_eq!(s.cache.stats().disk_hits, 1);
    assert_eq!(warm.pkg.manifest.systems[0].side, Side::Hybrid);
    assert_eq!(warm.pkg.manifest.systems[1].side, Side::Client);
}

#[cfg(feature = "buke")]
#[test]
fn buke_build_folder_matches_in_memory_and_invalidates_on_decorator_and_toml_changes() {
    let tmp = TempDir::new("buke-cache");
    let mut s = scripting_with_disk(&tmp);
    let toml = "[mod]\nid = \"bk\"\nversion = \"1.0.0\"\n\n[build]\nentry = \"src/main.buke\"\n";
    let src_server = "\
@server_system
func tick(dt: float):
    pass

@client_system
@script
class Cam:
    func update(e: Entity, dt: float):
        pass
";
    let files_server = MemSource::new().with("mod.toml", toml).with("src/main.buke", src_server);
    let cold = s.build_folder("bk", &files_server, &[], None).unwrap();
    let in_mem = build_mod(&files_server, Some(&s.registry.index()), &[], &BuildLimits::default()).unwrap();
    let pkg_bytes = Package::write_with_roots(&in_mem.manifest, &in_mem.module.encode(), in_mem.roots.as_deref(), &in_mem.assets).unwrap();
    let read_back = Package::read(&pkg_bytes, &ReadLimits::default()).unwrap();
    assert_eq!(cold.pkg.manifest.systems, read_back.manifest.systems);
    assert_eq!(cold.pkg.manifest.format_version(), 2);
    assert_eq!(s.cache.stats().compiles, 1);

    // Same folder hits the Buke memory cache and preserves declarations.
    let cached = s.build_folder("bk", &files_server, &[], None).unwrap();
    assert_eq!(s.cache.stats().mem_hits, 1);
    assert_eq!(cached.pkg.manifest.systems, cold.pkg.manifest.systems);

    // Change only the decorator: cache misses, compiles again, emits the new side.
    let src_client = src_server.replace("@server_system", "@client_system");
    let files_client = MemSource::new().with("mod.toml", toml).with("src/main.buke", &src_client);
    let recompiled = s.build_folder("bk", &files_client, &[], None).unwrap();
    assert_eq!(s.cache.stats().compiles, 2);
    assert_eq!(recompiled.pkg.manifest.systems[0], SystemDecl { export: "tick".into(), kind: SystemKind::Frame, side: Side::Client });

    // Change only `mod.toml` to contradict the cached compile: cache still hits, conflict fails.
    let toml_conflict = format!("{toml}\n[[system]]\nexport = \"tick\"\nkind = \"frame\"\nside = \"Server\"\n");
    let files_conflict = MemSource::new().with("mod.toml", &toml_conflict).with("src/main.buke", &src_client);
    let hits_before = s.cache.stats().mem_hits;
    let err = s.build_folder("bk", &files_conflict, &[], None).err().expect("expected error").to_string();
    assert_eq!(s.cache.stats().mem_hits, hits_before + 1);
    assert!(err.contains("src/main.buke") && err.contains("mod.toml") && err.contains("tick"), "{err}");

    // Fix `mod.toml` and bump version: cached compile keeps the new decorator's side.
    let toml_bumped = toml.replace("1.0.0", "1.0.1");
    let files_bumped = MemSource::new().with("mod.toml", &toml_bumped).with("src/main.buke", &src_client);
    let after = s.build_folder("bk", &files_bumped, &[], None).unwrap();
    assert_eq!(s.cache.stats().mem_hits, hits_before + 2);
    assert_eq!(after.pkg.manifest.version.to_string(), "1.0.1");
    assert_eq!(after.pkg.manifest.systems[0], SystemDecl { export: "tick".into(), kind: SystemKind::Frame, side: Side::Client });
}

/// Büke source to running systems: the decorators decide which functions run for each role, from
/// a folder and from the package built out of it.
#[cfg(feature = "buke")]
#[test]
fn buke_sides_run_by_role_from_folder_and_package() {
    const SRC: &str = "\
from engine import log

@server_system
func on_server(dt: float):
    log.info(\"server\")

@client_system
func on_client(dt: float):
    log.info(\"client\")

@hybrid_system
func on_both(dt: float):
    log.info(\"hybrid\")

func frame(dt: float):
    log.info(\"untagged\")
";
    let toml =
        "[mod]\nid = \"sided\"\nversion = \"1.0.0\"\n[permissions]\nnamespaces = [\"engine.log\"]\n[build]\nentry = \"src/main.buke\"\n";
    let files = MemSource::new().with("mod.toml", toml).with("src/main.buke", SRC);
    for role in [Some(Role::Server), Some(Role::Client), None] {
        for packed in [false, true] {
            let cfg = EngineConfig { script_cache: CacheConfig { disk: CacheDir::Off, ..Default::default() }, ..EngineConfig::headless() };
            let mut engine = Engine::with_config(cfg).expect("headless engine");
            engine.set_mod_policy(|_: &ModRequest<'_>| Ok(Grant { namespaces: vec!["engine.log".into()], ..Grant::default() }));
            if let Some(r) = role {
                engine.insert_resource(r);
            }
            let api = engine.scripting().registry().index();
            let built = build_mod(&files, Some(&api), &[], &BuildLimits::default()).unwrap();
            let bytes = Package::write_with_roots(&built.manifest, &built.module.encode(), built.roots.as_deref(), &built.assets).unwrap();
            let input = || {
                if packed {
                    LoadInput::Package { label: "sided", bytes: &bytes }
                } else {
                    LoadInput::Folder { label: "sided", files: &files, assets: &[] }
                }
            };
            engine.load_input(input()).unwrap();
            let count = |engine: &Engine, what: &str| engine.scripting().log_lines().filter(|l| l.text.ends_with(what)).count();
            engine.run_frames(3, 1.0 / 60.0);
            let runs = |side: Side| if side.runs_on(role) { 3 } else { 0 };
            let ctx = format!("role {role:?}, packed {packed}");
            assert_eq!(count(&engine, "server"), runs(Side::Server), "{ctx}");
            assert_eq!(count(&engine, "client"), runs(Side::Client), "{ctx}");
            assert_eq!(count(&engine, "hybrid"), 3, "{ctx}");
            assert_eq!(count(&engine, "untagged"), 3, "{ctx}");
        }
    }
}

/// A game script without a mod package follows its decorators too, and a reload takes the new ones.
#[cfg(feature = "buke")]
#[test]
fn buke_game_script_sides_run_by_role_and_follow_a_reload() {
    let src = |side: &str| format!("from engine import log\n\n@{side}_system\nfunc tick(dt: float):\n    log.info(\"tick\")\n");
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.insert_resource(Role::Server);
    let count = |engine: &Engine| engine.scripting().log_lines().filter(|l| l.text.ends_with("tick")).count();
    let id = engine.load_buke("game", &src("client")).unwrap();
    engine.run_frames(3, 1.0 / 60.0);
    assert_eq!(count(&engine), 0);
    engine.scripting_mut().reload_buke(id, &src("server")).unwrap();
    engine.run_frames(3, 1.0 / 60.0);
    assert_eq!(count(&engine), 3);
    engine.scripting_mut().reload_buke(id, &src("client")).unwrap();
    engine.run_frames(3, 1.0 / 60.0);
    assert_eq!(count(&engine), 3);
}

//! Mod system sides acceptance suite (package A6): shared 4-counter matrix across formats,
//! caches, reload modes, attached entity scripts, and serial/parallel execution.
//!
//! Design reference: `docs/reports/2026-12-31-net-physics-mods.md`, section 1.7.

mod additional;
mod common;
mod security;

use common::*;
#[cfg(not(target_family = "wasm"))]
use efeengine_core::cache::{CacheConfig, CacheDir};
use efeengine_core::efemod::Role;
#[cfg(not(target_family = "wasm"))]
use efeengine_core::mods::ModOptions;
use efeengine_core::prelude::*;
#[cfg(not(target_family = "wasm"))]
use efeengine_core::scripting::Script;

#[cfg(all(feature = "buke", not(target_family = "wasm")))]
#[test]
fn matrix_buke_folder_and_package_before_and_after_reload() {
    use efeengine_core::efa::asm::MemSource;
    use efeengine_core::mods::DirSource;

    let pkg_v1 = {
        let (e, _) = new_engine(None, Threads::Single);
        let mem = MemSource::new().with("mod.toml", &buke_counter_toml("buke_pkg", "1.0.0")).with("src/main.buke", buke_counter_src());
        pack_folder(&e, &mem)
    };
    let pkg_v2 = {
        let (e, _) = new_engine(None, Threads::Single);
        let mem = MemSource::new().with("mod.toml", &buke_counter_toml("buke_pkg", "1.0.1")).with("src/main.buke", buke_counter_src());
        pack_folder(&e, &mem)
    };

    for role in [Some(Role::Server), Some(Role::Client), None] {
        let tmp = TempDir::new("buke_matrix");
        let cache_dir = TempDir::new("buke_cache");
        let mod_dir = tmp.0.join("buke_sides");
        std::fs::create_dir_all(mod_dir.join("src")).unwrap();
        std::fs::write(mod_dir.join("mod.toml"), buke_counter_toml("buke_sides", "1.0.0")).unwrap();
        std::fs::write(mod_dir.join("src/main.buke"), buke_counter_src()).unwrap();

        // 1. Büke folder (cold cache -> in-place reload -> full unload + warm load).
        let cfg = CacheConfig { disk: CacheDir::Path(cache_dir.0.clone()), memory: true, max_disk_bytes: 16 * 1024 * 1024 };
        let (mut e, hits) = new_engine_with_cache(role, Threads::Single, cfg.clone());
        e.add_mod_source(DirSource::new(&tmp.0));
        let rep = e.load_mods();
        assert!(rep.failed.is_empty(), "role={role:?}: {:?}", rep.failed);
        assert_eq!(e.cache().stats().compiles, 1, "cold Büke compile");
        assert_ten_frames(&mut e, &hits, role, "buke folder before reload");

        // In-place reload (version bump keeps identical 4-counter behavior).
        let id = e.scripting().module_id("buke_sides").unwrap();
        replace_file(&mod_dir.join("mod.toml"), buke_counter_toml("buke_sides", "1.0.1").as_bytes(), 1);
        trigger_reload(&mut e);
        assert!(errors(&e).is_empty(), "role={role:?}: {:?}", errors(&e));
        assert_eq!(e.scripting().module_generation(id), Some(1), "buke folder in-place reload bumps generation");
        assert_ten_frames(&mut e, &hits, role, "buke folder after in-place reload");

        // Full unload + warm reload (same engine retains memory cache).
        let un = e.unload_mods();
        assert!(un.failed.is_empty(), "{:?}", un.failed);
        let hits_before = e.cache().stats().mem_hits;
        let rep2 = e.load_mods();
        assert!(rep2.failed.is_empty(), "{:?}", rep2.failed);
        assert!(e.cache().stats().mem_hits > hits_before, "warm Büke folder cache hit");
        assert_ten_frames(&mut e, &hits, role, "buke folder after unload+load");

        // 2. Büke packed `.efmod` (in-place `watch_package` + full unload + warm `read_package`).
        let pkg_path = tmp.0.join("buke_pkg.efmod");
        std::fs::write(&pkg_path, &pkg_v1).unwrap();
        let (mut ep, hp) = new_engine_with_cache(role, Threads::Single, cfg);
        let pid = load_pkg(&mut ep, "buke_pkg.efmod", &pkg_v1).unwrap();
        assert_eq!(ep.cache().stats().decodes, 1, "cold package decode");
        assert_ten_frames(&mut ep, &hp, role, "buke package before reload");

        ep.watch_package(pid, &pkg_path).unwrap();
        replace_file(&pkg_path, &pkg_v2, 2);
        trigger_reload(&mut ep);
        assert_eq!(ep.scripting().module_generation(pid), Some(1));
        assert_ten_frames(&mut ep, &hp, role, "buke package after in-place reload");

        let un_p = ep.unload_mods();
        assert!(un_p.failed.is_empty(), "{:?}", un_p.failed);
        let mem_hits_before = ep.cache().stats().mem_hits;
        load_pkg(&mut ep, "buke_pkg.efmod", &pkg_v2).unwrap();
        assert!(ep.cache().stats().mem_hits > mem_hits_before, "warm package memory hit");
        assert_ten_frames(&mut ep, &hp, role, "buke package after unload+load");
    }
}

#[cfg(all(feature = "efa", not(target_family = "wasm")))]
#[test]
fn matrix_efa_folder_and_package_before_and_after_reload() {
    use efeengine_core::efa::asm::MemSource;
    use efeengine_core::mods::DirSource;

    let pkg_v1 = {
        let (e, _) = new_engine(None, Threads::Single);
        let mem = MemSource::new().with("mod.toml", &efa_counter_toml("efa_pkg", "1.0.0")).with("src/main.efa", efa_counter_src());
        pack_folder(&e, &mem)
    };
    let pkg_v2 = {
        let (e, _) = new_engine(None, Threads::Single);
        let mem = MemSource::new().with("mod.toml", &efa_counter_toml("efa_pkg", "1.0.1")).with("src/main.efa", efa_counter_src());
        pack_folder(&e, &mem)
    };

    for role in [Some(Role::Server), Some(Role::Client), None] {
        let tmp = TempDir::new("efa_matrix");
        let cache_dir = TempDir::new("efa_cache");
        let mod_dir = tmp.0.join("efa_sides");
        std::fs::create_dir_all(mod_dir.join("src")).unwrap();
        std::fs::write(mod_dir.join("mod.toml"), efa_counter_toml("efa_sides", "1.0.0")).unwrap();
        std::fs::write(mod_dir.join("src/main.efa"), efa_counter_src()).unwrap();

        let cfg = CacheConfig { disk: CacheDir::Path(cache_dir.0.clone()), memory: true, max_disk_bytes: 16 * 1024 * 1024 };

        // 1. Cold disk cache folder load -> in-place reload -> unload.
        let (mut e, hits) = new_engine_with_cache(role, Threads::Single, cfg.clone());
        e.add_mod_source(DirSource::new(&tmp.0));
        let rep = e.load_mods();
        assert!(rep.failed.is_empty(), "role={role:?}: {:?}", rep.failed);
        assert_eq!(e.cache().stats().disk_writes, 1, "cold EFA disk write");
        assert_ten_frames(&mut e, &hits, role, "efa folder cold before reload");

        let id = e.scripting().module_id("efa_sides").unwrap();
        replace_file(&mod_dir.join("mod.toml"), efa_counter_toml("efa_sides", "1.0.1").as_bytes(), 1);
        trigger_reload(&mut e);
        assert_eq!(e.scripting().module_generation(id), Some(1));
        assert_ten_frames(&mut e, &hits, role, "efa folder after in-place reload");

        let un = e.unload_mods();
        assert!(un.failed.is_empty(), "{:?}", un.failed);

        // 2. Warm disk cache (fresh Engine instance reading the same CacheDir).
        let (mut ew, hw) = new_engine_with_cache(role, Threads::Single, cfg.clone());
        ew.add_mod_source(DirSource::new(&tmp.0));
        let rep_w = ew.load_mods();
        assert!(rep_w.failed.is_empty(), "{:?}", rep_w.failed);
        assert_eq!(ew.cache().stats().disk_hits, 1, "warm EFA disk hit");
        assert_ten_frames(&mut ew, &hw, role, "efa folder warm after unload+load");

        // 3. EFA packed `.efmod` (in-place `watch_package` + full unload + warm reload).
        let pkg_path = tmp.0.join("efa_pkg.efmod");
        std::fs::write(&pkg_path, &pkg_v1).unwrap();
        let (mut ep, hp) = new_engine_with_cache(role, Threads::Single, cfg);
        let pid = load_pkg(&mut ep, "efa_pkg.efmod", &pkg_v1).unwrap();
        assert_ten_frames(&mut ep, &hp, role, "efa package before reload");

        ep.watch_package(pid, &pkg_path).unwrap();
        replace_file(&pkg_path, &pkg_v2, 2);
        trigger_reload(&mut ep);
        assert_eq!(ep.scripting().module_generation(pid), Some(1));
        assert_ten_frames(&mut ep, &hp, role, "efa package after in-place reload");

        let un_p = ep.unload_mods();
        assert!(un_p.failed.is_empty(), "{:?}", un_p.failed);
        load_pkg(&mut ep, "efa_pkg.efmod", &pkg_v2).unwrap();
        assert_ten_frames(&mut ep, &hp, role, "efa package after unload+load");
    }
}

#[cfg(all(feature = "wasm-mods", not(target_family = "wasm")))]
fn run_wasm_guest_matrix(tag: &str, wasm_bytes: &[u8]) {
    use efeengine_core::efa::asm::MemSource;
    use efeengine_core::mods::DirSource;

    let pkg_v1 = {
        let (e, _) = new_engine(None, Threads::Single);
        let mem = MemSource::new().with("mod.toml", &wasm_counter_toml(tag, "1.0.0", "mod.wasm")).with_bytes("mod.wasm", wasm_bytes);
        pack_folder(&e, &mem)
    };
    let pkg_v2 = {
        let (e, _) = new_engine(None, Threads::Single);
        let mem = MemSource::new().with("mod.toml", &wasm_counter_toml(tag, "1.0.1", "mod.wasm")).with_bytes("mod.wasm", wasm_bytes);
        pack_folder(&e, &mem)
    };

    for role in [Some(Role::Server), Some(Role::Client), None] {
        let tmp = TempDir::new(tag);
        let cache_dir = TempDir::new(&format!("{tag}_cache"));
        let mod_dir = tmp.0.join(tag);
        std::fs::create_dir_all(&mod_dir).unwrap();
        std::fs::write(mod_dir.join("mod.toml"), wasm_counter_toml(tag, "1.0.0", "mod.wasm")).unwrap();
        std::fs::write(mod_dir.join("mod.wasm"), wasm_bytes).unwrap();
        let cfg = CacheConfig { disk: CacheDir::Path(cache_dir.0.clone()), memory: true, max_disk_bytes: 16 * 1024 * 1024 };

        // Cold folder translation -> in-place reload -> unload.
        let (mut e, hits) = new_engine_with_cache(role, Threads::Single, cfg.clone());
        e.add_mod_source(DirSource::new(&tmp.0));
        let rep = e.load_mods();
        assert!(rep.failed.is_empty(), "{tag} role={role:?}: {:?}", rep.failed);
        assert_eq!(e.cache().stats().disk_writes, 1, "{tag}: cold wasm translation writes disk cache");
        assert_ten_frames(&mut e, &hits, role, &format!("{tag} folder cold before reload"));

        let id = e.scripting().module_id(tag).unwrap();
        replace_file(&mod_dir.join("mod.toml"), wasm_counter_toml(tag, "1.0.1", "mod.wasm").as_bytes(), 1);
        trigger_reload(&mut e);
        assert_eq!(e.scripting().module_generation(id), Some(1), "{tag}: in-place reload bumps generation");
        assert_ten_frames(&mut e, &hits, role, &format!("{tag} folder after in-place reload"));
        assert!(e.unload_mods().failed.is_empty());

        // Warm folder translation (fresh Engine reading the same CacheDir).
        let (mut ew, hw) = new_engine_with_cache(role, Threads::Single, cfg.clone());
        ew.add_mod_source(DirSource::new(&tmp.0));
        let rep_w = ew.load_mods();
        assert!(rep_w.failed.is_empty(), "{tag}: {:?}", rep_w.failed);
        assert_eq!(ew.cache().stats().disk_hits, 1, "{tag}: warm wasm cache hit");
        assert_ten_frames(&mut ew, &hw, role, &format!("{tag} folder warm after unload+load"));

        // Packed `.efmod` from the translated wasm (in-place `watch_package` + full unload + load).
        let pkg_path = tmp.0.join(format!("{tag}.efmod"));
        std::fs::write(&pkg_path, &pkg_v1).unwrap();
        let (mut ep, hp) = new_engine_with_cache(role, Threads::Single, cfg);
        let pid = load_pkg(&mut ep, "guest.efmod", &pkg_v1).unwrap();
        assert_ten_frames(&mut ep, &hp, role, &format!("{tag} package before reload"));

        ep.watch_package(pid, &pkg_path).unwrap();
        replace_file(&pkg_path, &pkg_v2, 2);
        trigger_reload(&mut ep);
        assert_eq!(ep.scripting().module_generation(pid), Some(1));
        assert_ten_frames(&mut ep, &hp, role, &format!("{tag} package after in-place reload"));

        assert!(ep.unload_mods().failed.is_empty());
        load_pkg(&mut ep, "guest.efmod", &pkg_v2).unwrap();
        assert_ten_frames(&mut ep, &hp, role, &format!("{tag} package after unload+load"));
    }
}

#[cfg(all(feature = "wasm-mods", not(target_family = "wasm")))]
#[test]
fn matrix_c_wasm_translated_before_and_after_reload() {
    const C_WASM: &[u8] = include_bytes!("fixtures/c_counter.wasm");
    run_wasm_guest_matrix("c_wasm_sides", C_WASM);
}

#[cfg(all(feature = "wasm-mods", not(target_family = "wasm")))]
#[test]
fn matrix_rust_wasm_translated_before_and_after_reload() {
    const RUST_WASM: &[u8] = include_bytes!("fixtures/rust_counter.wasm");
    run_wasm_guest_matrix("rust_wasm_sides", RUST_WASM);
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn matrix_raw_efvm_before_and_after_reload() {
    let raw_v1 = raw_counter_module(0).encode();
    let raw_v2 = raw_counter_module(100).encode();
    let tmp = TempDir::new("raw_efvm");
    let raw_path = tmp.0.join("raw.efvm");

    for role in [Some(Role::Server), Some(Role::Client), None] {
        std::fs::write(&raw_path, &raw_v1).unwrap();
        let (mut e, hits) = new_engine(role, Threads::Single);
        let id = e.load_mod(&raw_v1, ModOptions::new("raw").allow("test").with_systems(raw_counter_decls())).unwrap();
        assert_ten_frames(&mut e, &hits, role, "raw before reload");

        // In-place watched `.efvm` reload retains `ModOptions::with_systems`.
        e.watch_module(id, &raw_path).unwrap();
        replace_file(&raw_path, &raw_v2, 1);
        trigger_reload(&mut e);
        assert!(errors(&e).is_empty(), "{:?}", errors(&e));
        assert_eq!(e.scripting().module_generation(id), Some(1));
        assert_eq!(run_ten_frames_offset(&mut e, &hits, 100), expected_counters(role), "raw after watch reload role={role:?}");

        // Full unload + reload with `ModOptions::with_systems`.
        e.unload_module(id).unwrap();
        let id2 = e.load_mod(&raw_v1, ModOptions::new("raw").allow("test").with_systems(raw_counter_decls())).unwrap();
        assert_ne!(id2, id);
        assert_ten_frames(&mut e, &hits, role, "raw after unload+load");
    }
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn matrix_attached_entity_scripts_before_and_after_reload() {
    let module = raw_counter_module(0);
    let pkg_v1 = pack(&manifest("ents", "1.0.0", raw_counter_decls()), &module);
    let pkg_v2 = pack(&manifest("ents", "1.0.1", raw_counter_decls()), &module);
    let tmp = TempDir::new("ents_matrix");
    let pkg_path = tmp.0.join("ents.efmod");

    for role in [Some(Role::Server), Some(Role::Client), None] {
        std::fs::write(&pkg_path, &pkg_v1).unwrap();
        let (mut e, hits) = new_engine(role, Threads::Single);
        let id = load_pkg(&mut e, "ents.efmod", &pkg_v1).unwrap();
        let ents = spawn_matrix_entities(&mut e, id);
        let want = expected_counters(role);

        let (frames, ec) = run_ten_frames_with_entities(&mut e, &hits);
        assert_eq!(frames, want, "frames before role={role:?}");
        assert_eq!(ec, want, "entities before role={role:?}");
        for (i, &ent) in ents.iter().enumerate() {
            assert_eq!(e.world().get::<&Script>(ent).unwrap().state, want[i] as i64, "state before i={i} role={role:?}");
        }

        // In-place reload resets `Script.state` to 0 and preserves exact role filtering.
        e.watch_package(id, &pkg_path).unwrap();
        replace_file(&pkg_path, &pkg_v2, 1);
        trigger_reload(&mut e);
        assert_eq!(e.scripting().module_generation(id), Some(1));
        for (i, &ent) in ents.iter().enumerate() {
            assert_eq!(e.world().get::<&Script>(ent).unwrap().state, usize::from(want[i] > 0) as i64, "state reset+1 i={i}");
        }
        let (frames2, ec2) = run_ten_frames_with_entities(&mut e, &hits);
        assert_eq!(frames2, want, "frames after in-place role={role:?}");
        assert_eq!(ec2, want, "entities after in-place role={role:?}");

        // Full unload + load with fresh attached scripts.
        assert!(e.unload_mods().failed.is_empty());
        let id2 = load_pkg(&mut e, "ents.efmod", &pkg_v2).unwrap();
        assert_ne!(id2, id);
        let ents2 = spawn_matrix_entities(&mut e, id2);
        let (frames3, ec3) = run_ten_frames_with_entities(&mut e, &hits);
        assert_eq!(frames3, want, "frames after unload+load role={role:?}");
        assert_eq!(ec3, want, "entities after unload+load role={role:?}");
        for (i, &ent) in ents2.iter().enumerate() {
            assert_eq!(e.world().get::<&Script>(ent).unwrap().state, want[i] as i64, "state after unload+load i={i}");
        }
    }
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn matrix_serial_and_parallel_multi_lane_before_and_after_reload() {
    let mod_a_v1 = pack(&manifest("lane_a", "1.0.0", raw_counter_decls()), &raw_counter_module(0));
    let mod_a_v2 = pack(&manifest("lane_a", "1.0.1", raw_counter_decls()), &raw_counter_module(0));
    let mod_b_v1 = pack(&manifest("lane_b", "1.0.0", raw_counter_decls()), &raw_counter_module(100));
    let mod_b_v2 = pack(&manifest("lane_b", "1.0.1", raw_counter_decls()), &raw_counter_module(100));
    let tmp = TempDir::new("parallel_matrix");
    let path_a = tmp.0.join("lane_a.efmod");
    let path_b = tmp.0.join("lane_b.efmod");

    for threads in [Threads::Single, Threads::Fixed(4)] {
        for role in [Some(Role::Server), Some(Role::Client), None] {
            std::fs::write(&path_a, &mod_a_v1).unwrap();
            std::fs::write(&path_b, &mod_b_v1).unwrap();
            let (mut e, hits) = new_engine(role, threads);
            let id_a = load_pkg(&mut e, "lane_a.efmod", &mod_a_v1).unwrap();
            let id_b = load_pkg(&mut e, "lane_b.efmod", &mod_b_v1).unwrap();
            // Two independent lanes so `Threads::Fixed(4)` takes the parallel execution branch.
            assert_eq!(e.scripting().lanes().len(), 2, "must have 2 independent lanes");

            let want = expected_counters(role);
            clear_hits(&hits);
            e.run_frames(10, DT);
            assert!(errors(&e).is_empty(), "{:?}", errors(&e));
            assert_eq!(
                [count(&hits, HIT_SERVER), count(&hits, HIT_CLIENT), count(&hits, HIT_HYBRID), count(&hits, HIT_LEGACY)],
                want,
                "lane_a before threads={threads:?} role={role:?}"
            );
            assert_eq!(
                [
                    count(&hits, HIT_SERVER + 100),
                    count(&hits, HIT_CLIENT + 100),
                    count(&hits, HIT_HYBRID + 100),
                    count(&hits, HIT_LEGACY + 100),
                ],
                want,
                "lane_b before threads={threads:?} role={role:?}"
            );

            // In-place reload both lanes.
            e.watch_package(id_a, &path_a).unwrap();
            e.watch_package(id_b, &path_b).unwrap();
            replace_file(&path_a, &mod_a_v2, 1);
            replace_file(&path_b, &mod_b_v2, 1);
            trigger_reload(&mut e);
            assert_eq!(e.scripting().module_generation(id_a), Some(1));
            assert_eq!(e.scripting().module_generation(id_b), Some(1));
            clear_hits(&hits);
            e.run_frames(10, DT);
            assert!(errors(&e).is_empty(), "{:?}", errors(&e));
            assert_eq!(
                [count(&hits, HIT_SERVER), count(&hits, HIT_CLIENT), count(&hits, HIT_HYBRID), count(&hits, HIT_LEGACY)],
                want,
                "lane_a after in-place threads={threads:?} role={role:?}"
            );
            assert_eq!(
                [
                    count(&hits, HIT_SERVER + 100),
                    count(&hits, HIT_CLIENT + 100),
                    count(&hits, HIT_HYBRID + 100),
                    count(&hits, HIT_LEGACY + 100),
                ],
                want,
                "lane_b after in-place threads={threads:?} role={role:?}"
            );

            // Full unload + load both lanes.
            assert!(e.unload_mods().failed.is_empty());
            load_pkg(&mut e, "lane_a.efmod", &mod_a_v2).unwrap();
            load_pkg(&mut e, "lane_b.efmod", &mod_b_v2).unwrap();
            assert_eq!(e.scripting().lanes().len(), 2);
            clear_hits(&hits);
            e.run_frames(10, DT);
            assert_eq!(
                [count(&hits, HIT_SERVER), count(&hits, HIT_CLIENT), count(&hits, HIT_HYBRID), count(&hits, HIT_LEGACY)],
                want,
                "lane_a after unload+load threads={threads:?} role={role:?}"
            );
            assert_eq!(
                [
                    count(&hits, HIT_SERVER + 100),
                    count(&hits, HIT_CLIENT + 100),
                    count(&hits, HIT_HYBRID + 100),
                    count(&hits, HIT_LEGACY + 100),
                ],
                want,
                "lane_b after unload+load threads={threads:?} role={role:?}"
            );
        }
    }
}

#[test]
fn matrix_warm_package_read_cache() {
    let pkg = pack(&manifest("cached", "1.0.0", raw_counter_decls()), &raw_counter_module(0));
    for role in [Some(Role::Server), Some(Role::Client), None] {
        let (mut e, hits) = new_engine(role, Threads::Single);
        // Cold package read.
        let id1 = load_pkg(&mut e, "cached.efmod", &pkg).unwrap();
        let cold = e.cache().stats();
        assert_eq!(cold.mem_misses, 1);
        assert_eq!(cold.decodes, 1);
        assert_eq!(cold.mem_hits, 0);
        assert_ten_frames(&mut e, &hits, role, "warm_cache cold load");

        // Unload + warm package read (same bytes -> memory cache hit, zero extra decode).
        assert!(e.unload_mods().failed.is_empty());
        let id2 = load_pkg(&mut e, "cached.efmod", &pkg).unwrap();
        assert_ne!(id2, id1);
        let warm = e.cache().stats();
        assert_eq!(warm.mem_hits, 1);
        assert_eq!(warm.decodes, 1);
        assert_ten_frames(&mut e, &hits, role, "warm_cache warm load");
    }
}

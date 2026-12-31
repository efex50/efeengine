//! Integration tests for package A5: reload integration of mod system sides.
//!
//! Covers behavioral-fingerprint dependent rebuilds (and skipping unchanged dependents),
//! metadata-only reloads (sides, permissions, dependencies, `[meta]`) across folder sources,
//! `watch_package` (including cascading to folder dependents), and `reload_mod` for every role,
//! surviving `Script` rebinding (including multi-mod rollback, disappear/return, kind and side
//! changes), invalid replacement survival, and refusal of raw watch/reload paths on packages.

#![cfg(not(target_family = "wasm"))]

mod common;
#[cfg(feature = "buke")]
mod tasks;

use common::*;
use efeengine_core::efemod::{Dependency, Role, Side, SystemDecl, SystemKind};
use efeengine_core::efevm::ValType::{F32, I64};
use efeengine_core::efevm::{FuncType, FunctionBuilder, ModuleBuilder, Op};
use efeengine_core::mods::{DirSource, Grant, LoadError, ModError, ModRequest, Reloaded, SpawnedBy};
use efeengine_core::prelude::*;
use efeengine_core::scripting::Script;

#[cfg(feature = "efa")]
fn app_efa() -> &'static str {
    "\
import base.ping
import test.hit
export fn init() {
    reg t, p
    call base.ping() -> p
    const.i64 t, 1
    call test.hit(t)
    ret
}
export fn srv_tick(dt: f32) {
    reg t
    const.i64 t, 2
    call test.hit(t)
    ret
}
export fn cli_tick(dt: f32) {
    reg t
    const.i64 t, 3
    call test.hit(t)
    ret
}
export fn hyb_tick(dt: f32) {
    reg t
    const.i64 t, 4
    call test.hit(t)
    ret
}
export fn ent(entity: i64, dt: f32, state: i64) -> i64 {
    reg one, next
    const.i64 one, 1
    i64.add next, state, one
    ret next
}
"
}

#[cfg(feature = "efa")]
fn app_toml(description: &str, budget: u64, extra_perm: &str, extra_dep: &str, swap_sides: bool) -> String {
    let (s1, s2, se) = if swap_sides { ("Client", "Server", "Server") } else { ("Server", "Client", "Client") };
    format!(
        "\
[mod]
id = \"app\"
version = \"1.0.0\"
description = \"{description}\"

[dependencies]
base = \"^1.0.0\"
{extra_dep}

[permissions]
namespaces = [\"test\"{extra_perm}]
budget = {budget}

[[system]]
export = \"srv_tick\"
kind = \"frame\"
side = \"{s1}\"

[[system]]
export = \"cli_tick\"
kind = \"frame\"
side = \"{s2}\"

[[system]]
export = \"hyb_tick\"
kind = \"frame\"
side = \"Hybrid\"

[[system]]
export = \"ent\"
kind = \"entity\"
side = \"{se}\"
"
    )
}

/// Dependent folder rebuilds skip unchanged (or doc/asset-only) dependents, yet reload when
/// sides, permissions, dependencies, `[meta]` or the active policy change even with identical
/// module bytes.
#[cfg(feature = "efa")]
#[test]
fn rebuild_dependents_reloads_on_metadata_only_change_and_skips_unchanged() {
    use common::folder_sources::{ControlledSource, MutableFolder};

    for role in [Some(Role::Server), Some(Role::Client), None] {
        let ctx = format!("role={role:?}");
        let (mut e, hits) = headless_engine(role);
        let src = ControlledSource::default();
        let base = MutableFolder::default().with("mod.toml", &base_toml("1.0.0")).with("src/main.efa", &base_efa(1));
        let extra =
            MutableFolder::default().with("mod.toml", &extra_toml("1.0.0")).with("src/main.efa", "export fn init() {\n    ret\n}\n");
        let app = MutableFolder::default().with("mod.toml", &app_toml("v1", 100_000, "", "", false)).with("src/main.efa", app_efa());
        let leaf = MutableFolder::default()
            .with(
                "mod.toml",
                "[mod]\nid = \"leaf\"\nversion = \"1.0.0\"\n[dependencies]\napp = \"^1.0.0\"\n[permissions]\nnamespaces = [\"test\"]\n[[system]]\nexport = \"tick\"\nkind = \"frame\"\nside = \"Server\"\n",
            )
            .with("src/main.efa", "import test.hit\nexport fn tick(dt: f32) {\n    reg t\n    const.i64 t, 50\n    call test.hit(t)\n    ret\n}\n");
        src.insert("base", base.clone());
        src.insert("extra", extra);
        src.insert("app", app.clone());
        src.insert("leaf", leaf.clone());
        e.add_mod_source(src.clone());
        let report = e.load_mods();
        assert!(report.failed.is_empty(), "{ctx}: {:?}", report.failed);

        let app_id = e.scripting().module_id("app").unwrap();
        let leaf_id = e.scripting().module_id("leaf").unwrap();
        let ent = e.world_mut().spawn((Script::new(app_id, "ent"),));
        e.run_frames(2, DT);
        assert!(errors(&e).is_empty(), "{ctx}: {:?}", errors(&e));
        assert_eq!(e.scripting().module_generation(app_id), Some(0), "{ctx}");
        let state_after_2 = e.world().get::<&Script>(ent).unwrap().state;
        assert_eq!(state_after_2, if Side::Client.runs_on(role) { 2 } else { 0 }, "{ctx}");

        // 1. Unchanged app (and doc/asset-only change in app) while base reloads: app is NOT rebuilt.
        app.set("mod.toml", &app_toml("doc-only-update", 100_000, "", "", false));
        app.set("assets/note.txt", "hello");
        base.set("src/main.efa", &base_efa(2));
        clear_hits(&hits);
        src.mark_changed("base");
        e.run_frames(1, 0.3);
        e.run_frames(1, DT);
        assert!(errors(&e).is_empty(), "{ctx}: {:?}", errors(&e));
        assert_eq!(e.scripting().module_generation(app_id), Some(0), "{ctx}: doc/asset-only change must not rebuild app");
        assert_eq!(e.scripting().module_generation(leaf_id), Some(0), "{ctx}: leaf must not rebuild");
        assert_eq!(count(&hits, 1), 0, "{ctx}: init must not re-run");

        // 2. Sides-only change in app/mod.toml (same EFVM bytes!) while base reloads: app reloads.
        // Keep `description` unchanged here so `app`'s `namespace_doc` (part of `ApiIndex::hash`)
        // does not alter `leaf`'s compiled module bytes.
        app.set("mod.toml", &app_toml("v1", 100_000, "", "", true));
        base.set("src/main.efa", &base_efa(3));
        src.mark_changed("base");
        e.run_frames(1, 0.3);
        clear_hits(&hits);
        e.run_frames(1, DT);
        assert!(errors(&e).is_empty(), "{ctx}: {:?}", errors(&e));
        assert_eq!(e.scripting().module_generation(app_id), Some(1), "{ctx}: sides-only change must reload app");
        assert_eq!(e.scripting().module_generation(leaf_id), Some(0), "{ctx}: unchanged leaf must stay skipped");
        assert_eq!(count(&hits, 1), 1, "{ctx}: app init re-runs once");
        assert_eq!(count(&hits, 2), usize::from(Side::Client.runs_on(role)), "{ctx}: srv_tick is now Client");
        assert_eq!(count(&hits, 3), usize::from(Side::Server.runs_on(role)), "{ctx}: cli_tick is now Server");
        assert_eq!(count(&hits, 4), 1, "{ctx}: hyb_tick always runs");
        assert_eq!(e.world().get::<&Script>(ent).unwrap().state, usize::from(Side::Server.runs_on(role)) as i64, "{ctx}");

        // 3. Permissions-only change (budget + namespace) while base reloads: app reloads.
        app.set("mod.toml", &app_toml("v1", 250_000, ", \"engine.time\"", "", true));
        base.set("src/main.efa", &base_efa(4));
        src.mark_changed("base");
        e.run_frames(1, 0.3);
        e.run_frames(1, DT);
        assert!(errors(&e).is_empty(), "{ctx}: {:?}", errors(&e));
        assert_eq!(e.scripting().module_generation(app_id), Some(2), "{ctx}: permissions change must reload app");
        assert_eq!(e.package(app_id).unwrap().grant.budget, 250_000, "{ctx}");
        assert_eq!(e.package(app_id).unwrap().grant.namespaces, vec!["engine.time".to_string(), "test".to_string()], "{ctx}");

        // 4. Dependencies-only change (add `extra`) while base reloads: app reloads.
        // Also flip leaf's side in the same step to verify transitive metadata-only rebuild.
        app.set("mod.toml", &app_toml("v1", 250_000, ", \"engine.time\"", "extra = \"^1.0.0\"", true));
        leaf.set(
            "mod.toml",
            "[mod]\nid = \"leaf\"\nversion = \"1.0.0\"\n[dependencies]\napp = \"^1.0.0\"\n[permissions]\nnamespaces = [\"test\"]\n[[system]]\nexport = \"tick\"\nkind = \"frame\"\nside = \"Client\"\n",
        );
        base.set("src/main.efa", &base_efa(5));
        src.mark_changed("base");
        e.run_frames(1, 0.3);
        clear_hits(&hits);
        e.run_frames(1, DT);
        assert!(errors(&e).is_empty(), "{ctx}: {:?}", errors(&e));
        assert_eq!(e.scripting().module_generation(app_id), Some(3), "{ctx}: dependency change must reload app");
        assert_eq!(e.scripting().module_generation(leaf_id), Some(1), "{ctx}: transitive leaf metadata change must reload");
        assert!(e.package(app_id).unwrap().manifest.dependencies.iter().any(|d| d.id == "extra"), "{ctx}");
        assert_eq!(count(&hits, 50), usize::from(Side::Client.runs_on(role)), "{ctx}: leaf tick is now Client");

        // 5. Dynamic policy change (same folder files) while base reloads: app reloads with new grant.
        e.set_mod_policy(|r: &ModRequest<'_>| {
            let budget = if r.manifest.id == "app" { 77_777 } else { 1_000_000 };
            Ok(Grant { namespaces: r.manifest.permissions.namespaces.clone(), budget, ..Grant::default() })
        });
        base.set("src/main.efa", &base_efa(6));
        src.mark_changed("base");
        e.run_frames(1, 0.3);
        e.run_frames(1, DT);
        assert!(errors(&e).is_empty(), "{ctx}: {:?}", errors(&e));
        assert_eq!(e.scripting().module_generation(app_id), Some(4), "{ctx}: policy change must reload app");
        assert_eq!(e.package(app_id).unwrap().grant.budget, 77_777, "{ctx}");

        // 6. `[meta]`-only change (non-component value read by `engine.mods.meta_f64`) reloads app.
        let with_meta = format!("{}\n[meta]\nspeed = 2.5\n", app_toml("v1", 250_000, ", \"engine.time\"", "extra = \"^1.0.0\"", true));
        app.set("mod.toml", &with_meta);
        base.set("src/main.efa", &base_efa(7));
        src.mark_changed("base");
        e.run_frames(1, 0.3);
        e.run_frames(1, DT);
        assert!(errors(&e).is_empty(), "{ctx}: {:?}", errors(&e));
        assert_eq!(e.scripting().module_generation(app_id), Some(5), "{ctx}: [meta] change must reload app");

        // 7. Broken dependent mod.toml during rebuild keeps old app plan running.
        app.set("mod.toml", &format!("{with_meta}[[system]]\nexport = \"missing\"\nkind = \"frame\"\nside = \"Server\"\n"));
        base.set("src/main.efa", &base_efa(8));
        src.mark_changed("base");
        e.run_frames(1, 0.3);
        clear_hits(&hits);
        e.run_frames(1, DT);
        assert!(errors(&e).iter().any(|l| l.contains("[app] reload failed")), "{ctx}: {:?}", errors(&e));
        assert_eq!(e.scripting().module_generation(app_id), Some(5), "{ctx}: old app stays live");
        assert_eq!(count(&hits, 2), usize::from(Side::Client.runs_on(role)), "{ctx}");
        assert_eq!(count(&hits, 3), usize::from(Side::Server.runs_on(role)), "{ctx}");
    }
}

/// Metadata-only reloads (sides, permissions, dependencies) take effect through folder `DirSource`,
/// `watch_package` (including rebuilding folder dependents), and `reload_mod` for every role.
#[cfg(feature = "efa")]
#[test]
fn metadata_only_reload_folder_package_and_reload_mod_by_role() {
    use common::folder_sources::{ControlledSource, MutableFolder};

    for role in [Some(Role::Server), Some(Role::Client), None] {
        let ctx = format!("role={role:?}");
        let dir = TempDir::new(&format!("meta_{}", role.map_or("none", |r| if r == Role::Server { "srv" } else { "cli" })));

        // A. Folder via DirSource (same-length Server <-> Client swap, permissions, dependencies).
        let (mut e, hits) = headless_engine(role);
        let base_dir = dir.0.join("base");
        let extra_dir = dir.0.join("extra");
        let app_dir = dir.0.join("app");
        std::fs::create_dir_all(base_dir.join("src")).unwrap();
        std::fs::create_dir_all(extra_dir.join("src")).unwrap();
        std::fs::create_dir_all(app_dir.join("src")).unwrap();
        std::fs::write(base_dir.join("mod.toml"), base_toml("1.0.0")).unwrap();
        std::fs::write(base_dir.join("src/main.efa"), base_efa(1)).unwrap();
        std::fs::write(extra_dir.join("mod.toml"), extra_toml("1.0.0")).unwrap();
        std::fs::write(extra_dir.join("src/main.efa"), "export fn init() {\n    ret\n}\n").unwrap();
        std::fs::write(app_dir.join("mod.toml"), app_toml("v1", 100_000, "", "", false)).unwrap();
        std::fs::write(app_dir.join("src/main.efa"), app_efa()).unwrap();

        e.add_mod_source(DirSource::new(&dir.0));
        let r = e.load_mods();
        assert!(r.failed.is_empty(), "{ctx}: {:?}", r.failed);
        let app_id = e.scripting().module_id("app").unwrap();
        let ent = e.world_mut().spawn((Script::new(app_id, "ent"),));
        e.run_frames(1, DT);

        // Swap sides (identical `.efa` bytes, same `mod.toml` byte length!).
        e.run_frames(1, 0.3);
        clear_hits(&hits);
        replace_file(&app_dir.join("mod.toml"), app_toml("v1", 100_000, "", "", true).as_bytes(), 1);
        e.run_frames(1, 0.3);
        assert!(errors(&e).is_empty(), "{ctx}: {:?}", errors(&e));
        assert_eq!(count(&hits, 2), usize::from(Side::Client.runs_on(role)), "{ctx}");
        assert_eq!(count(&hits, 3), usize::from(Side::Server.runs_on(role)), "{ctx}");

        // Change permissions & dependencies only.
        replace_file(&app_dir.join("mod.toml"), app_toml("v1", 300_000, ", \"engine.log\"", "extra = \"^1.0.0\"", true).as_bytes(), 2);
        e.run_frames(1, 0.3);
        assert!(errors(&e).is_empty(), "{ctx}: {:?}", errors(&e));
        assert_eq!(e.package(app_id).unwrap().grant.budget, 300_000, "{ctx}");
        assert!(e.package(app_id).unwrap().manifest.dependencies.iter().any(|d| d.id == "extra"), "{ctx}");

        // B. Package via watch_package (identical module bytes, changed manifest.json).
        let (mut ep, hp) = headless_engine(role);
        let extra_mod = ModuleBuilder::new().finish().unwrap();
        let extra_pkg = pack(&make_manifest("extra", "1.0.0", Vec::new()), &extra_mod);
        load_pkg(&mut ep, "extra.efmod", &extra_pkg).unwrap();

        let module = sided_module(true, false);
        let p1 = pack(&make_manifest("pk", "1.0.0", default_decls()), &module);
        let mut m2 = make_manifest("pk", "1.0.0", swapped_decls());
        m2.permissions.budget = Some(123_456);
        m2.permissions.namespaces.push("engine.time".into());
        m2.dependencies.push(Dependency { id: "extra".into(), req: "^1.0.0".parse().unwrap() });
        let p2 = pack(&m2, &module);
        let pkg_path = dir.0.join("pk.efmod");
        std::fs::write(&pkg_path, &p1).unwrap();
        let pk_id = load_pkg(&mut ep, "pk.efmod", &p1).unwrap();
        let pk_ent = ep.world_mut().spawn((Script::new(pk_id, "ent"),));
        ep.watch_package(pk_id, &pkg_path).unwrap();
        ep.run_frames(1, 0.3);

        clear_hits(&hp);
        replace_file(&pkg_path, &p2, 1);
        ep.run_frames(1, 0.3);
        assert!(errors(&ep).is_empty(), "{ctx}: {:?}", errors(&ep));
        assert_eq!(count(&hp, 2), usize::from(Side::Client.runs_on(role)), "{ctx}");
        assert_eq!(count(&hp, 3), usize::from(Side::Server.runs_on(role)), "{ctx}");
        assert_eq!(ep.package(pk_id).unwrap().grant.budget, 123_456, "{ctx}");
        assert!(ep.package(pk_id).unwrap().manifest.dependencies.iter().any(|d| d.id == "extra"), "{ctx}");
        assert_eq!(ep.world().get::<&Script>(pk_ent).unwrap().state, usize::from(Side::Server.runs_on(role)) as i64, "{ctx}");

        // C. `watch_package` on `base` also rebuilds a dependent folder mod whose metadata changed.
        let (mut ew, _) = headless_engine(role);
        let base_empty = ModuleBuilder::new().finish().unwrap();
        let wb1 = pack(&make_manifest("base", "1.0.0", Vec::new()), &base_empty);
        let wb2 = pack(&make_manifest("base", "1.0.1", Vec::new()), &base_empty);
        let wb_path = dir.0.join("base.efmod");
        std::fs::write(&wb_path, &wb1).unwrap();
        let wb_id = load_pkg(&mut ew, "base.efmod", &wb1).unwrap();
        ew.watch_package(wb_id, &wb_path).unwrap();
        let fsrc = ControlledSource::default();
        let fdep = MutableFolder::default()
            .with("mod.toml", "[mod]\nid = \"fdep\"\nversion = \"1.0.0\"\n[dependencies]\nbase = \"^1.0.0\"\n[permissions]\nnamespaces = [\"test\"]\n[[system]]\nexport = \"tick\"\nkind = \"frame\"\nside = \"Server\"\n")
            .with("src/main.efa", "export fn tick(dt: f32) {\n    ret\n}\n");
        fsrc.insert("fdep", fdep.clone());
        ew.add_mod_source(fsrc);
        assert!(ew.load_mods().failed.is_empty(), "{ctx}");
        let fdep_id = ew.scripting().module_id("fdep").unwrap();
        ew.run_frames(1, 0.3);
        fdep.set("mod.toml", "[mod]\nid = \"fdep\"\nversion = \"1.0.0\"\n[dependencies]\nbase = \"^1.0.0\"\n[permissions]\nnamespaces = [\"test\"]\n[[system]]\nexport = \"tick\"\nkind = \"frame\"\nside = \"Client\"\n");
        replace_file(&wb_path, &wb2, 1);
        ew.run_frames(1, 0.3);
        assert!(errors(&ew).is_empty(), "{ctx}: {:?}", errors(&ew));
        assert_eq!(ew.scripting().module_generation(fdep_id), Some(1), "{ctx}: watch_package cascades to folder dependent");
        assert_eq!(ew.package(fdep_id).unwrap().manifest.systems[0].side, Side::Client, "{ctx}");

        // D. `reload_mod` (metadata-only swap for package AND folder rebinds surviving `Script`).
        let mut m3 = m2.clone();
        m3.systems = default_decls();
        m3.permissions.budget = Some(654_321);
        let p3 = pack(&m3, &module);
        replace_file(&pkg_path, &p3, 2);
        let rel = ep.reload_mod(&pkg_path).unwrap();
        let Reloaded::Replaced { id: new_pk_id, .. } = rel else { panic!("{ctx}: expected Replaced, got {rel:?}") };
        assert_ne!(new_pk_id, pk_id, "{ctx}");
        assert_eq!(ep.world().get::<&Script>(pk_ent).unwrap().module, new_pk_id, "{ctx}: Script must rebind");
        assert_eq!(ep.world().get::<&Script>(pk_ent).unwrap().state, 0, "{ctx}: Script.state must reset");
        clear_hits(&hp);
        ep.run_frames(1, DT);
        assert_eq!(count(&hp, 2), usize::from(Side::Server.runs_on(role)), "{ctx}");
        assert_eq!(count(&hp, 3), usize::from(Side::Client.runs_on(role)), "{ctx}");
        assert_eq!(ep.package(new_pk_id).unwrap().grant.budget, 654_321, "{ctx}");

        let old_app_id = app_id;
        replace_file(&app_dir.join("mod.toml"), app_toml("v2", 420_000, ", \"engine.log\"", "extra = \"^1.0.0\"", false).as_bytes(), 3);
        let frel = e.reload_mod(&app_dir).unwrap();
        let Reloaded::Replaced { id: new_app_id, .. } = frel else { panic!("{ctx}: expected Replaced, got {frel:?}") };
        assert_ne!(new_app_id, old_app_id, "{ctx}");
        assert_eq!(e.world().get::<&Script>(ent).unwrap().module, new_app_id, "{ctx}");
        assert_eq!(e.world().get::<&Script>(ent).unwrap().state, 0, "{ctx}");
        assert_eq!(e.package(new_app_id).unwrap().grant.budget, 420_000, "{ctx}");
        clear_hits(&hits);
        e.run_frames(1, DT);
        assert_eq!(count(&hits, 2), usize::from(Side::Server.runs_on(role)), "{ctx}");
        assert_eq!(count(&hits, 3), usize::from(Side::Client.runs_on(role)), "{ctx}");
    }
}

/// A manifest-only dependent (no namespace imports from `base`) still blocks an incompatible
/// version bump of `base` during an in-place reload (`watch_package`).
#[test]
fn manifest_only_dependent_blocks_incompatible_in_place_version_bump() {
    let dir = TempDir::new("manifest_dep");
    let (mut e, _) = headless_engine(None);
    let empty = ModuleBuilder::new().finish().unwrap();
    let base_v1 = pack(&make_manifest("base", "1.0.0", Vec::new()), &empty);
    let base_v2 = pack(&make_manifest("base", "2.0.0", Vec::new()), &empty);
    let mut app_m = make_manifest("app", "1.0.0", Vec::new());
    app_m.dependencies.push(Dependency { id: "base".into(), req: "^1.0.0".parse().unwrap() });
    let app_pkg = pack(&app_m, &empty);

    let base_path = dir.0.join("base.efmod");
    std::fs::write(&base_path, &base_v1).unwrap();
    let base_id = load_pkg(&mut e, "base.efmod", &base_v1).unwrap();
    load_pkg(&mut e, "app.efmod", &app_pkg).unwrap();
    e.watch_package(base_id, &base_path).unwrap();

    replace_file(&base_path, &base_v2, 1);
    e.run_frames(1, 0.3);
    assert!(errors(&e).iter().any(|l| l.contains("[base] reload failed") && l.contains("2.0.0")), "{:?}", errors(&e));
    assert_eq!(e.package(base_id).unwrap().manifest.version.to_string(), "1.0.0");
}

/// Attached `Script`s rebind safely across in-place reload, `reload_mod`, and multi-mod rollback.
#[test]
fn attached_scripts_rebind_on_disappear_return_kind_side_and_rollback() {
    let dir = TempDir::new("rebind");
    let pkg_path = dir.0.join("entmod.efmod");

    let (mut e, hits) = headless_engine(Some(Role::Client));
    let other_mod = {
        let mut mb = ModuleBuilder::new();
        let spawn = mb.import("engine.world", "spawn", FuncType::new([], [I64]));
        let mut init = FunctionBuilder::new(2);
        init.call(spawn, 0);
        init.ret(0);
        let f = mb.add_func(FuncType::new([], []), init);
        mb.export_func("init", f);
        mb.finish().unwrap()
    };
    let mut other_m = make_manifest("other", "1.0.0", Vec::new());
    other_m.permissions.namespaces = vec!["engine.world".into()];
    let other_id = load_pkg(&mut e, "other.efmod", &pack(&other_m, &other_mod)).unwrap();

    let spawner_sided = || {
        let mut mb = ModuleBuilder::new();
        let hit = mb.import("test", "hit", FuncType::new([I64], []));
        let spawn = mb.import("engine.world", "spawn", FuncType::new([], [I64]));
        let mut init = FunctionBuilder::new(2);
        init.const_i64(0, 1);
        init.call(hit, 0);
        init.call(spawn, 0);
        init.ret(0);
        let init_fn = mb.add_func(FuncType::new([], []), init);
        mb.export_func("init", init_fn);
        for (name, tag) in [("srv_tick", 2), ("cli_tick", 3), ("hyb_tick", 4)] {
            let mut f = FunctionBuilder::new(2);
            f.const_i64(1, tag);
            f.call(hit, 1);
            f.ret(0);
            let id = mb.add_func(FuncType::new([F32], []), f);
            mb.export_func(name, id);
        }
        let mut f = FunctionBuilder::new(5);
        f.const_i64(3, 10);
        f.call(hit, 3);
        f.const_i64(4, 1);
        f.op3(Op::I64Add, 3, 2, 4);
        f.ret(3);
        let id = mb.add_func(FuncType::new([I64, F32, I64], [I64]), f);
        mb.export_func("ent", id);
        mb.finish().unwrap()
    };
    let mut v_client_m = make_manifest("entmod", "1.0.0", default_decls());
    v_client_m.permissions.namespaces.push("engine.world".into());
    let v_client = pack(&v_client_m, &spawner_sided());
    let v_missing = pack(&make_manifest("entmod", "1.0.0", default_decls().into_iter().take(3).collect()), &sided_module(false, false));
    let mut frame_decls: Vec<SystemDecl> = default_decls().into_iter().take(3).collect();
    frame_decls.push(decl("ent", SystemKind::Frame, Side::Client));
    let v_as_frame = pack(&make_manifest("entmod", "1.0.0", frame_decls), &sided_module(true, true));
    let v_server = pack(&make_manifest("entmod", "1.0.0", swapped_decls()), &sided_module(true, false));
    let v_untagged = pack(&make_manifest("entmod", "1.0.0", Vec::new()), &sided_module(true, false));

    std::fs::write(&pkg_path, &v_client).unwrap();
    let id = load_pkg(&mut e, "entmod.efmod", &v_client).unwrap();
    e.watch_package(id, &pkg_path).unwrap();

    let game_ent = e.world_mut().spawn((Script::new(id, "ent"),));
    let foreign_ent = e.world().query::<(Entity, &SpawnedBy)>().iter().find(|(_, s)| s.module() == other_id).unwrap().0;
    let own_ent = e.world().query::<(Entity, &SpawnedBy)>().iter().find(|(_, s)| s.module() == id).unwrap().0;
    e.world_mut().insert_one(foreign_ent, Script::new(id, "ent")).unwrap();
    e.world_mut().insert_one(own_ent, Script::new(id, "ent")).unwrap();

    e.run_frames(2, DT);
    assert_eq!(e.world().get::<&Script>(game_ent).unwrap().state, 2);
    assert_eq!(e.world().get::<&Script>(foreign_ent).unwrap().state, 2);

    // 1. Disappear -> Return -> Disappear again (warning re-fires after clearing per-module warnings).
    e.run_frames(1, 0.3);
    clear_hits(&hits);
    replace_file(&pkg_path, &v_missing, 1);
    e.run_frames(1, 0.3);
    assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    assert_eq!(warns(&e).iter().filter(|w| w.contains("no exported function `ent`")).count(), 1, "{:?}", warns(&e));
    assert_eq!(e.world().get::<&Script>(game_ent).unwrap().state, 0);
    assert_eq!(count(&hits, 10), 0);

    clear_hits(&hits);
    replace_file(&pkg_path, &v_client, 2);
    e.run_frames(1, 0.3);
    assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    assert_eq!(e.world().get::<&Script>(game_ent).unwrap().state, 1);
    assert_eq!(count(&hits, 10), 3);

    replace_file(&pkg_path, &v_missing, 3);
    e.run_frames(1, 0.3);
    assert_eq!(warns(&e).iter().filter(|w| w.contains("no exported function `ent`")).count(), 2, "{:?}", warns(&e));

    // 2. Kind change (`Entity` -> `Frame`), side change (`Client` -> `Server`), then untagged (`Hybrid`).
    clear_hits(&hits);
    replace_file(&pkg_path, &v_as_frame, 4);
    e.run_frames(1, 0.3);
    assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    assert!(warns(&e).iter().any(|w| w.contains("entry `ent` is")), "{:?}", warns(&e));
    assert_eq!(count(&hits, 11), 1);
    assert_eq!(count(&hits, 10), 0);
    assert_eq!(e.world().get::<&Script>(game_ent).unwrap().state, 0);

    clear_hits(&hits);
    replace_file(&pkg_path, &v_server, 5);
    e.run_frames(1, 0.3);
    assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    assert_eq!(count(&hits, 10), 0);
    assert_eq!(e.world().get::<&Script>(game_ent).unwrap().state, 0);

    clear_hits(&hits);
    replace_file(&pkg_path, &v_untagged, 6);
    e.run_frames(1, 0.3);
    assert!(errors(&e).is_empty(), "{:?}", errors(&e));
    assert_eq!(e.world().get::<&Script>(game_ent).unwrap().state, 1);
    assert_eq!(count(&hits, 10), 3);

    // 3. Full `reload_mod`: `game_ent` and `foreign_ent` survive and rebind; `own_ent` despawns.
    replace_file(&pkg_path, &v_client, 7);
    let Reloaded::Replaced { id: new_id, .. } = e.reload_mod(&pkg_path).unwrap() else { panic!("expected Replaced") };
    assert_ne!(new_id, id);
    assert!(e.world().get::<&Script>(own_ent).is_err(), "entity spawned by reloaded mod must despawn");
    assert_eq!(e.world().get::<&Script>(game_ent).unwrap().module, new_id);
    assert_eq!(e.world().get::<&Script>(game_ent).unwrap().state, 0);
    assert_eq!(e.world().get::<&Script>(foreign_ent).unwrap().module, new_id);
    assert_eq!(e.world().get::<&Script>(foreign_ent).unwrap().state, 0);
    e.run_frames(1, DT);
    assert_eq!(e.world().get::<&Script>(game_ent).unwrap().state, 1);
    assert_eq!(e.world().get::<&Script>(foreign_ent).unwrap().state, 1);

    // 4. Failed multi-mod `reload_mod` rollback: both `base` and dependent `app` rebind to restored ids.
    let (mut er, _) = headless_engine(Some(Role::Client));
    let base_v1 = pack(&make_manifest("base", "1.0.0", default_decls()), &sided_module(true, false));
    let base_v2 = pack(&make_manifest("base", "2.0.0", default_decls()), &sided_module(true, false));
    let mut app_m = make_manifest("app", "1.0.0", default_decls());
    app_m.dependencies.push(Dependency { id: "base".into(), req: "^1.0.0".parse().unwrap() });
    let app_pkg = pack(&app_m, &sided_module(true, false));
    let base_path = dir.0.join("rb_base.efmod");
    std::fs::write(&base_path, &base_v1).unwrap();
    let base_id = load_pkg(&mut er, "rb_base.efmod", &base_v1).unwrap();
    let app_id = load_pkg(&mut er, "rb_app.efmod", &app_pkg).unwrap();
    let e_base = er.world_mut().spawn((Script::new(base_id, "ent"),));
    let e_app = er.world_mut().spawn((Script::new(app_id, "ent"),));
    er.run_frames(2, DT);
    assert_eq!(er.world().get::<&Script>(e_base).unwrap().state, 2);
    assert_eq!(er.world().get::<&Script>(e_app).unwrap().state, 2);

    replace_file(&base_path, &base_v2, 8);
    let err = match er.reload_mod(&base_path).unwrap_err() {
        LoadError::Mod(m) => m,
        other => panic!("expected ModError, got {other}"),
    };
    assert!(matches!(err, ModError::ReloadFailed { restored: true, .. }), "{err:?}");
    let base_restored = er.scripting().module_id("base").unwrap();
    let app_restored = er.scripting().module_id("app").unwrap();
    assert_ne!(base_restored, base_id);
    assert_ne!(app_restored, app_id);
    assert_eq!(er.world().get::<&Script>(e_base).unwrap().module, base_restored);
    assert_eq!(er.world().get::<&Script>(e_app).unwrap().module, app_restored);
    assert_eq!(er.world().get::<&Script>(e_base).unwrap().state, 0);
    assert_eq!(er.world().get::<&Script>(e_app).unwrap().state, 0);
    er.run_frames(1, DT);
    assert_eq!(er.world().get::<&Script>(e_base).unwrap().state, 1);
    assert_eq!(er.world().get::<&Script>(e_app).unwrap().state, 1);
}

/// Invalid replacements leave the previous plan running, and raw watch/reload APIs refuse
/// package slots so package metadata cannot be silently discarded.
#[test]
fn invalid_replacements_keep_old_plan_and_refuse_raw_package_paths() {
    let dir = TempDir::new("invalid");
    let pkg_path = dir.0.join("guard.efmod");
    let (mut e, hits) = headless_engine(Some(Role::Server));
    let module = sided_module(true, false);
    let v1 = pack(&make_manifest("guard", "1.0.0", default_decls()), &module);
    std::fs::write(&pkg_path, &v1).unwrap();
    let id = load_pkg(&mut e, "guard.efmod", &v1).unwrap();
    let ent = e.world_mut().spawn((Script::new(id, "ent"),));

    let err_w = e.watch_module(id, &pkg_path).unwrap_err().to_string();
    assert!(err_w.contains("watch_package"), "{err_w}");
    #[cfg(feature = "efa")]
    {
        let err_ws = e.watch_source(id, &pkg_path).unwrap_err().to_string();
        assert!(err_ws.contains("watch_package"), "{err_ws}");
    }
    #[cfg(feature = "buke")]
    {
        let meta = std::sync::Arc::new(efeengine_core::buke::metadata::RuntimeMeta::default());
        let err_rm = e.scripting_mut().reload_module_with_meta(id, &module.encode(), meta).unwrap_err().to_string();
        assert!(err_rm.contains("package"), "{err_rm}");
        let err_rb = e.scripting_mut().reload_buke(id, "func frame(dt: float):\n    pass\n").unwrap_err().to_string();
        assert!(err_rb.contains("package"), "{err_rb}");
    }

    // Invalid format-2 manifest (duplicate export) fails `watch_package` and `reload_mod`.
    e.watch_package(id, &pkg_path).unwrap();
    let mut bad_m = make_manifest("guard", "2.0.0", default_decls());
    bad_m.systems.push(decl("srv_tick", SystemKind::Frame, Side::Client));
    let bad_bytes =
        efeengine_core::efemod::container::write(&[("manifest.json", bad_m.to_json().as_bytes()), ("module.efvm", &module.encode())]);
    replace_file(&pkg_path, &bad_bytes, 1);
    clear_hits(&hits);
    e.run_frames(1, 0.3);
    assert!(errors(&e).iter().any(|l| l.contains("reload failed")), "{:?}", errors(&e));
    assert_eq!(count(&hits, 2), 1);
    assert_eq!(count(&hits, 3), 0);
    assert_eq!(e.world().get::<&Script>(ent).unwrap().module, id);
    assert!(e.reload_mod(&pkg_path).is_err());

    // Undeclared import in manifest also fails without touching the active plan.
    let mut undecl = make_manifest("guard", "3.0.0", default_decls());
    undecl.permissions.namespaces.clear();
    replace_file(&pkg_path, &pack(&undecl, &module), 2);
    assert!(e.reload_mod(&pkg_path).is_err());
    clear_hits(&hits);
    e.run_frames(1, DT);
    assert_eq!(count(&hits, 2), 1);
    assert_eq!(count(&hits, 3), 0);
}

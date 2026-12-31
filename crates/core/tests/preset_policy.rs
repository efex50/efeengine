//! Tests for [`PresetPolicy`], [`Preset`], and [`ModOverride`].

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use efeengine_core::efemod::{Dependency, Manifest, Package, ShaderPermissions, VersionReq};
use efeengine_core::efevm::ValType::F32;
use efeengine_core::efevm::*;
use efeengine_core::mods::{
    DefaultPolicy, Grant, LoadError, LoadInput, ModBody, ModError, ModItem, ModPolicy, ModRequest, ModSource, Preset, PresetPolicy,
    Reloaded,
};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{LogLevel, ModuleId};

const ALL_KNOWN_PLUS_FUTURE: &[&str] = &[
    "engine.log",
    "engine.math",
    "engine.time",
    "engine.random",
    "engine.mods",
    "engine.world",
    "engine.input",
    "engine.events",
    "engine.script",
    "engine.shader",
    "buke",
    "audio",
    "ui",
    "video",
    "physics2d",
    "physics3d",
    "console",
    "game.spells",
    "engine.future",
    "engine.time.wall_clock",
    "future_plugin",
];

const ALL_SHADERS: ShaderPermissions = ShaderPermissions { vertex: true, fragment: true, compute: true, loops: true, textures: true };

fn engine() -> Engine {
    let mut e = Engine::with_config(EngineConfig { fixed_dt: 1.0 / 60.0, ..EngineConfig::headless() }).expect("headless engine");
    e.set_game_name("testgame");
    e.define_namespace("game.spells", 1, "testgame", "Spell helpers.").unwrap();
    e.define_namespace("game.debug", 1, "testgame", "Debug helpers.").unwrap();
    e.define_namespace("game.secret", 1, "testgame", "Secret helpers.").unwrap();
    e.define_namespace("engine.future", 1, "future", "Simulated future engine namespace.").unwrap();
    e.define_namespace("future_plugin", 1, "future", "Simulated future plugin namespace.").unwrap();
    e
}

fn manifest(id: &str, version: &str, namespaces: &[&str], shader: ShaderPermissions) -> Manifest {
    let mut m = Manifest::new(id, version.parse().unwrap());
    m.game = Some("testgame".into());
    m.permissions.namespaces = namespaces.iter().map(|s| (*s).to_string()).collect();
    m.permissions.shader = shader;
    m
}

fn empty_module() -> Module {
    let mut mb = ModuleBuilder::new();
    let mut f = FunctionBuilder::new(2);
    f.ret(0);
    let id = mb.add_func(FuncType::new([F32], []), f);
    mb.export_func("frame", id);
    mb.finish().unwrap()
}

fn module_importing(ns: &str, name: &str, ty: FuncType) -> Module {
    let mut mb = ModuleBuilder::new();
    let imp = mb.import(ns, name, ty);
    let mut f = FunctionBuilder::new(4);
    if ns == "engine.log" {
        mb.memory(1, None);
        mb.data(100, b"hi");
        f.const_i64(1, 100);
        f.const_i64(2, 2);
        f.call(imp, 1);
    } else if ns == "engine.time" || ns == "engine.world" {
        f.call(imp, 1);
    }
    f.ret(0);
    let id = mb.add_func(FuncType::new([F32], []), f);
    mb.export_func("frame", id);
    mb.finish().unwrap()
}

fn pack(m: &Manifest, module: &Module) -> Vec<u8> {
    Package::write(m, &module.encode(), &BTreeMap::new()).unwrap()
}

fn load_pkg(e: &mut Engine, label: &str, bytes: &[u8]) -> Result<ModuleId, ModError> {
    match e.load_input(LoadInput::Package { label, bytes }) {
        Ok(loaded) => Ok(loaded.id()),
        Err(LoadError::Mod(err)) => Err(err),
        Err(other) => panic!("unexpected load error: {other}"),
    }
}

fn sorted(items: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = items.iter().map(|s| (*s).to_string()).collect();
    v.sort();
    v
}

#[test]
fn each_preset_against_a_package_requesting_everything() {
    let cases = [
        (
            PresetPolicy::restricted().game("game.spells"),
            "restricted",
            sorted(&["engine.log", "engine.math", "engine.time", "engine.random", "engine.mods", "game.spells"]),
            ShaderPermissions::default(),
            &[
                "engine.world",
                "engine.input",
                "engine.events",
                "engine.future",
                "future_plugin",
                "console",
                "shader.vertex",
                "shader.fragment",
                "shader.compute",
                "shader.loops",
                "shader.textures",
            ][..],
        ),
        (
            PresetPolicy::visual().game("game.spells"),
            "visual",
            sorted(&["engine.log", "engine.math", "engine.time", "engine.random", "engine.mods", "game.spells"]),
            ShaderPermissions { vertex: true, fragment: true, compute: false, loops: false, textures: false },
            &[
                "engine.world",
                "engine.input",
                "engine.future",
                "future_plugin",
                "console",
                "shader.compute",
                "shader.loops",
                "shader.textures",
            ][..],
        ),
        (
            PresetPolicy::trusted().game("game.spells"),
            "trusted",
            sorted(&[
                "engine.log",
                "engine.math",
                "engine.time",
                "engine.random",
                "engine.mods",
                "engine.world",
                "engine.input",
                "engine.events",
                "engine.script",
                "audio",
                "ui",
                "video",
                "physics2d",
                "physics3d",
                "game.spells",
            ]),
            ALL_SHADERS,
            &["console", "engine.future", "engine.time.wall_clock", "future_plugin"][..],
        ),
    ];

    let req_manifest = manifest("ask_all", "1.0.0", ALL_KNOWN_PLUS_FUTURE, ALL_SHADERS);
    let pkg = pack(&req_manifest, &empty_module());

    for (policy, preset_name, expected_ns, expected_shader, must_warn_about) in cases {
        let mut e = engine();
        e.set_mod_policy(policy);
        let id = load_pkg(&mut e, "ask_all.efmod", &pkg).expect("empty module loads with warnings");
        let info = e.package(id).unwrap();
        assert_eq!(info.grant.namespaces, expected_ns, "preset {preset_name} namespaces");
        assert_eq!(info.grant.shader, expected_shader, "preset {preset_name} shader");
        assert!(!info.grant.jit, "preset {preset_name} keeps jit disabled by default");

        let warnings: Vec<String> = e.scripting().log_lines().filter(|l| l.level == LogLevel::Warn).map(|l| l.text.clone()).collect();
        assert_eq!(warnings.len(), 1, "preset {preset_name} expected one summary warning, got {warnings:?}");
        assert!(warnings[0].contains(&format!("preset `{preset_name}`")), "warning must name preset: {}", warnings[0]);
        for refused in must_warn_about {
            assert!(warnings[0].contains(refused), "preset {preset_name} warning missing `{refused}`: {}", warnings[0]);
        }
    }
}

#[test]
fn preset_never_grants_more_than_requested() {
    let mut e = engine();
    e.set_mod_policy(PresetPolicy::trusted().game("game.spells"));
    let m = manifest("minimal", "1.0.0", &["engine.log"], ShaderPermissions { fragment: true, ..ShaderPermissions::default() });
    let id = load_pkg(&mut e, "minimal.efmod", &pack(&m, &empty_module())).unwrap();
    let info = e.package(id).unwrap();
    assert_eq!(info.grant.namespaces, vec!["engine.log".to_string()]);
    assert_eq!(info.grant.shader, ShaderPermissions { fragment: true, ..ShaderPermissions::default() });
}

#[test]
fn single_with_and_without_and_prefix_descendant_protection() {
    // Idempotent `.without("engine.input")` on visual matches the documented one-liner.
    let mut e = engine();
    e.set_mod_policy(PresetPolicy::visual().game("game.spells").without("engine.input").with("engine.events").without("shader.vertex"));
    let m = manifest("fx", "1.0.0", &["engine.log", "engine.events", "game.spells"], ALL_SHADERS);
    let id = load_pkg(&mut e, "fx.efmod", &pack(&m, &empty_module())).unwrap();
    let info = e.package(id).unwrap();
    assert_eq!(info.grant.namespaces, sorted(&["engine.log", "engine.events", "game.spells"]));
    assert_eq!(info.grant.shader, ShaderPermissions { vertex: false, fragment: true, compute: false, loops: false, textures: false });

    // Rule order: last matching rule wins.
    let mut e2 = engine();
    e2.set_mod_policy(PresetPolicy::restricted().without("engine.math").with("engine.math").with("engine.input").without("engine.input"));
    let m2 = manifest("order_mod", "1.0.0", &["engine.math", "engine.input"], ShaderPermissions::default());
    let id2 = load_pkg(&mut e2, "order_mod.efmod", &pack(&m2, &empty_module())).unwrap();
    assert_eq!(e2.package(id2).unwrap().grant.namespaces, vec!["engine.math".to_string()]);

    // Prefix descendant protection: `.game("game").without("game.secret")` must not leak `game.secret`
    // via a broad request for `"game"`.
    let mut e3 = engine();
    e3.set_mod_policy(PresetPolicy::restricted().game("game").without("game.secret"));
    let m_broad = manifest("broad", "1.0.0", &["game", "game.spells"], ShaderPermissions::default());
    let id3 = load_pkg(&mut e3, "broad.efmod", &pack(&m_broad, &empty_module())).unwrap();
    assert_eq!(e3.package(id3).unwrap().grant.namespaces, vec!["game.spells".to_string()]);
    let warns: Vec<String> = e3.scripting().log_lines().filter(|l| l.level == LogLevel::Warn).map(|l| l.text.clone()).collect();
    assert!(warns.iter().any(|w| w.contains("restricted") && w.contains("game")), "expected warning for refused broad prefix: {warns:?}");
}

#[test]
fn refused_import_reports_permission_and_preset() {
    let mut e = engine();
    e.set_mod_policy(PresetPolicy::visual().game("game.spells").without("engine.input"));
    let spawn_ty = e.api_index().function("engine.world", "spawn").unwrap().func_type();
    let m = manifest("world_mod", "1.0.0", &["engine.world"], ShaderPermissions::default());
    let err = load_pkg(&mut e, "world_mod.efmod", &pack(&m, &module_importing("engine.world", "spawn", spawn_ty))).unwrap_err();
    match &err {
        ModError::Denied { id, reason } => {
            assert_eq!(id, "world_mod");
            assert!(reason.contains("visual"), "reason missing preset name: {reason}");
            assert!(reason.contains("engine.world"), "reason missing permission name: {reason}");
        }
        other => panic!("expected ModError::Denied, got {other:?}"),
    }

    // Opt-in `console` is refused by `trusted` unless added with `.with("console")`.
    let mut req = manifest("cons", "1.0.0", &["console"], ShaderPermissions::default());
    let imports = vec!["console".to_string()];
    let mut policy = PresetPolicy::trusted();
    let err = policy.grant(&ModRequest { manifest: &req, imports: &imports, events: &[], components: &[] }).unwrap_err();
    assert!(err.contains("trusted") && err.contains("console"), "{err}");

    // A future sub-namespace under a granted preset namespace is still refused.
    let sub_req = manifest("clock", "1.0.0", &["engine.time", "engine.time.wall_clock"], ShaderPermissions::default());
    let sub_imports = vec!["engine.time.wall_clock".to_string()];
    let mut restricted_clock = PresetPolicy::restricted();
    let err = restricted_clock.grant(&ModRequest { manifest: &sub_req, imports: &sub_imports, events: &[], components: &[] }).unwrap_err();
    assert!(err.contains("restricted") && err.contains("engine.time.wall_clock"), "{err}");

    let mut with_console = PresetPolicy::trusted().with("console");
    let granted = with_console.grant(&ModRequest { manifest: &req, imports: &imports, events: &[], components: &[] }).unwrap();
    assert_eq!(granted.namespaces, vec!["console".to_string()]);

    // Dependency namespace is importable without a grant or refusal.
    req.dependencies = vec![Dependency { id: "lib".into(), req: "^1".parse::<VersionReq>().unwrap() }];
    req.permissions.namespaces = vec![];
    let dep_imports = vec!["lib".to_string()];
    let mut restricted = PresetPolicy::restricted();
    assert!(restricted.grant(&ModRequest { manifest: &req, imports: &dep_imports, events: &[], components: &[] }).is_ok());
}

#[test]
fn per_mod_override_and_adjustable_limits() {
    let mut e = engine();
    e.set_mod_policy(
        PresetPolicy::restricted()
            .game("game.spells")
            .budget(250_000)
            .memory_pages(8)
            .max_component_types(4)
            .max_component_size(64)
            .max_heap_bytes(1 << 20)
            .max_objects(1000)
            .max_string_bytes(4096)
            .max_collection_len(128)
            .for_mod("artist", |m| m.preset(Preset::Visual).without("shader.vertex").budget(500_000).memory_pages(16))
            .for_mod("helper", |m| m.with("engine.events").game("game.debug"))
            .for_mod("banned", |m| m.deny("known bad")),
    );

    let m_plain = manifest("plain", "1.0.0", &["engine.log", "engine.events", "game.spells"], ALL_SHADERS);
    let plain_id = load_pkg(&mut e, "plain.efmod", &pack(&m_plain, &empty_module())).unwrap();
    let plain = &e.package(plain_id).unwrap().grant;
    assert_eq!(plain.namespaces, sorted(&["engine.log", "game.spells"]));
    assert_eq!(plain.shader, ShaderPermissions::default());
    assert_eq!((plain.budget, plain.memory_pages), (250_000, 8));
    assert_eq!((plain.max_component_types, plain.max_component_size), (4, 64));
    assert_eq!((plain.max_heap_bytes, plain.max_objects, plain.max_string_bytes, plain.max_collection_len), (1 << 20, 1000, 4096, 128));

    let m_artist = manifest("artist", "1.0.0", &["engine.log", "game.spells"], ALL_SHADERS);
    let artist_id = load_pkg(&mut e, "artist.efmod", &pack(&m_artist, &empty_module())).unwrap();
    let artist = &e.package(artist_id).unwrap().grant;
    assert_eq!(artist.shader, ShaderPermissions { vertex: false, fragment: true, compute: false, loops: false, textures: false });
    assert_eq!((artist.budget, artist.memory_pages), (500_000, 16));
    assert_eq!(artist.max_component_types, 4, "inherits unset base limits");

    let m_helper = manifest("helper", "1.0.0", &["engine.events", "game.spells", "game.debug"], ShaderPermissions::default());
    let helper_id = load_pkg(&mut e, "helper.efmod", &pack(&m_helper, &empty_module())).unwrap();
    assert_eq!(e.package(helper_id).unwrap().grant.namespaces, sorted(&["engine.events", "game.debug", "game.spells"]));

    let m_banned = manifest("banned", "1.0.0", &[], ShaderPermissions::default());
    let err = load_pkg(&mut e, "banned.efmod", &pack(&m_banned, &empty_module())).unwrap_err();
    match &err {
        ModError::Denied { id, reason } => {
            assert_eq!(id, "banned");
            assert!(reason.contains("restricted") && reason.contains("banned") && reason.contains("known bad"), "{reason}");
        }
        other => panic!("expected Denied, got {other:?}"),
    }
}

#[test]
fn user_provided_mod_clears_jit_even_when_preset_enables_it() {
    struct UserSource(Option<ModItem>);
    impl ModSource for UserSource {
        fn list(&mut self) -> Vec<ModItem> {
            self.0.take().into_iter().collect()
        }
    }

    let mut e = engine();
    e.set_mod_policy(PresetPolicy::trusted().jit(true));
    let m = manifest("user_mod", "1.0.0", &["engine.log"], ShaderPermissions::default());
    let bytes = pack(&m, &empty_module());
    e.add_mod_source(UserSource(Some(ModItem { label: "user_mod.efmod".into(), body: ModBody::Package(bytes), user_provided: true })));
    let report = e.load_mods();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    let id = report.loaded[0].1;
    assert!(!e.package(id).unwrap().grant.jit);
}

#[test]
fn reload_keeps_the_grant() {
    let mut e = engine();
    e.set_mod_policy(
        PresetPolicy::visual()
            .game("game.spells")
            .budget(333_333)
            .memory_pages(12)
            .for_mod("reloader", |o| o.with("engine.events").without("shader.vertex").budget(777_777)),
    );
    let m1 = manifest("reloader", "1.0.0", &["engine.log", "engine.events", "game.spells"], ALL_SHADERS);
    let info_ty = e.api_index().function("engine.log", "info").unwrap().func_type();
    let id1 = load_pkg(&mut e, "reloader.efmod", &pack(&m1, &module_importing("engine.log", "info", info_ty.clone()))).unwrap();
    let expected = Grant {
        namespaces: sorted(&["engine.events", "engine.log", "game.spells"]),
        budget: 777_777,
        memory_pages: 12,
        shader: ShaderPermissions { vertex: false, fragment: true, compute: false, loops: false, textures: false },
        ..Grant::default()
    };
    assert_eq!(e.package(id1).unwrap().grant, expected);

    let m2 = manifest("reloader", "1.1.0", &["engine.log", "engine.events", "game.spells"], ALL_SHADERS);
    let reloaded = e
        .reload_mod_input(LoadInput::Package {
            label: "reloader.efmod",
            bytes: &pack(&m2, &module_importing("engine.log", "info", info_ty)),
        })
        .unwrap();
    assert!(matches!(reloaded, Reloaded::Replaced { .. }));
    let info2 = e.package(reloaded.id()).unwrap();
    assert_eq!(info2.manifest.version.to_string(), "1.1.0");
    assert_eq!(info2.grant, expected);
}

#[test]
fn unknown_permission_names_fail_loudly() {
    let bad = PresetPolicy::visual().with("engine.inpt").without("shadr.fragment");
    assert_eq!(bad.unknown_permissions(), sorted(&["engine.inpt", "shadr.fragment"]));
    let err = bad.validate().unwrap_err();
    assert!(err.contains("visual") && err.contains("engine.inpt") && err.contains(".with()"), "{err}");

    let mut e = engine();
    e.set_mod_policy(PresetPolicy::trusted().without("engine.inpt"));
    let m = manifest("innocent", "1.0.0", &["engine.log"], ShaderPermissions::default());
    let err = load_pkg(&mut e, "innocent.efmod", &pack(&m, &empty_module())).unwrap_err();
    match &err {
        ModError::Denied { id, reason } => {
            assert_eq!(id, "innocent");
            assert!(reason.contains("trusted") && reason.contains("engine.inpt") && reason.contains(".without()"), "{reason}");
        }
        other => panic!("expected Denied on unknown .without name, got {other:?}"),
    }

    let bad_override = PresetPolicy::restricted().for_mod("fx", |o| o.preset(Preset::Visual).with("shader.bogus"));
    let err = bad_override.validate().unwrap_err();
    assert!(err.contains("visual") && err.contains("fx") && err.contains("shader.bogus"), "{err}");

    // `.with` called before `.game` for a game namespace is validated at grant/validate time, not prematurely.
    let reversed = PresetPolicy::restricted().with("game.spells").game("game.spells");
    assert!(reversed.unknown_permissions().is_empty());
    assert!(reversed.validate().is_ok());

    // DefaultPolicy and closures keep working alongside PresetPolicy.
    let mut e2 = engine();
    let seen = Arc::new(Mutex::new(false));
    let seen_c = seen.clone();
    assert!(DefaultPolicy.grant(&ModRequest { manifest: &m, imports: &[], events: &[], components: &[] }).unwrap().namespaces.is_empty());
    e2.set_mod_policy(move |_: &ModRequest<'_>| {
        *seen_c.lock().unwrap() = true;
        Ok(Grant { namespaces: vec!["engine.log".into()], ..Grant::default() })
    });
    load_pkg(&mut e2, "innocent.efmod", &pack(&m, &empty_module())).unwrap();
    assert!(*seen.lock().unwrap());
}

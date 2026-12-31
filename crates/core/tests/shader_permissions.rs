//! Loader tests for `ShaderPermissions`, exact `engine.shader` namespace exemption, and
//! `AssetHandler::{check_package, commit_granted}` across preflight, load, in-place reload,
//! and replacement.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use efeengine_core::ecs::Resources;
use efeengine_core::efemod::{Manifest, Package, PackageError, ShaderPermissions};
use efeengine_core::efevm::ValType::I32;
use efeengine_core::efevm::*;
use efeengine_core::mods::{AssetHandler, Grant, LoadError, LoadInput, ModBody, ModError, ModItem, ModOptions, ModRequest, ModSource};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{LogLevel, ModuleId, ScriptError};

fn engine() -> (Engine, Arc<Mutex<Vec<i32>>>) {
    let mut e = Engine::with_config(EngineConfig { fixed_dt: 1.0 / 60.0, ..EngineConfig::headless() }).expect("headless engine");
    let reports = Arc::new(Mutex::new(Vec::new()));
    let r = reports.clone();
    e.define_namespace("test", 1, "testgame", "Test helpers.").unwrap();
    e.register_host_fn(HostFn::new("test", "report").doc("Record an i32.").param("v", ApiType::I32), move |_c, a, _r| {
        r.lock().unwrap().push(a.i32(0)?);
        Ok(HostOk::Continue)
    })
    .unwrap();
    e.define_namespace("engine.shader", 1, "test_shader", "Shader control namespace.").unwrap();
    e.register_host_fn(HostFn::new("engine.shader", "enable").doc("Return denial.").result("status", ApiType::I32), |_c, _a, r| {
        r.set_i32(0, -1)?;
        Ok(HostOk::Continue)
    })
    .unwrap();
    for bad in ["engine.shaders", "engine.shader.x"] {
        e.define_namespace(bad, 1, "test_shader", "Prefix trap namespace.").unwrap();
        e.register_host_fn(HostFn::new(bad, "enable").doc("Must stay gated.").result("status", ApiType::I32), |_c, _a, r| {
            r.set_i32(0, 7)?;
            Ok(HostOk::Continue)
        })
        .unwrap();
    }
    (e, reports)
}

fn empty_mod() -> Module {
    ModuleBuilder::new().finish().unwrap()
}

fn call_enable_mod(ns: &str) -> Module {
    let mut mb = ModuleBuilder::new();
    let en = mb.import(ns, "enable", FuncType::new([], [I32]));
    let rep = mb.import("test", "report", FuncType::new([I32], []));
    let mut f = FunctionBuilder::new(2);
    f.call(en, 0);
    f.call(rep, 0);
    f.ret(0);
    let init = mb.add_func(FuncType::new([], []), f);
    mb.export_func("init", init);
    mb.finish().unwrap()
}

fn pack(id: &str, version: &str, shader: ShaderPermissions, namespaces: &[&str], module: &Module, assets: &[(&str, &[u8])]) -> Vec<u8> {
    let mut m = Manifest::new(id, version.parse().unwrap());
    m.permissions.shader = shader;
    m.permissions.namespaces = namespaces.iter().map(|s| (*s).to_string()).collect();
    let map: BTreeMap<String, Vec<u8>> = assets.iter().map(|(k, v)| ((*k).to_string(), v.to_vec())).collect();
    Package::write(&m, &module.encode(), &map).unwrap()
}

fn all_shader_combos() -> [ShaderPermissions; 32] {
    let mut out = [ShaderPermissions::default(); 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = ShaderPermissions {
            vertex: (i & 1) != 0,
            fragment: (i & 2) != 0,
            compute: (i & 4) != 0,
            loops: (i & 8) != 0,
            textures: (i & 16) != 0,
        };
    }
    out
}

fn load_err(r: Result<efeengine_core::mods::Loaded, LoadError>) -> ModError {
    match r.unwrap_err() {
        LoadError::Mod(e) => e,
        other => panic!("expected ModError, got {other}"),
    }
}

type PkgCheckLog = Arc<Mutex<Vec<(String, Vec<String>)>>>;

#[derive(Clone, Default)]
struct Log {
    pkg_checks: PkgCheckLog,
    checks: Arc<Mutex<Vec<String>>>,
    commits: Arc<Mutex<Vec<(ModuleId, String, ShaderPermissions)>>>,
    unloads: Arc<Mutex<Vec<ModuleId>>>,
    reject_version: Arc<Mutex<Option<String>>>,
}

struct ShaderSpy(Log);

impl AssetHandler for ShaderSpy {
    fn matches(&self, path: &str) -> bool {
        path.starts_with("shaders/")
    }

    fn check(&mut self, _m: &Manifest, path: &str, _bytes: &[u8]) -> Result<(), String> {
        self.0.checks.lock().unwrap().push(path.to_string());
        Ok(())
    }

    fn check_package(&mut self, m: &Manifest, assets: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
        self.0.pkg_checks.lock().unwrap().push((m.id.clone(), assets.keys().cloned().collect()));
        if self.0.reject_version.lock().unwrap().as_deref() == Some(&m.version.to_string()) {
            return Err("package check rejected".into());
        }
        Ok(())
    }

    fn commit(&mut self, _id: ModuleId, _m: &Manifest, _path: &str, _bytes: &[u8], _res: &mut Resources) {
        panic!("commit_granted is overridden and must be called instead of commit");
    }

    fn commit_granted(&mut self, id: ModuleId, _m: &Manifest, grant: &Grant, path: &str, _bytes: &[u8], _res: &mut Resources) {
        self.0.commits.lock().unwrap().push((id, path.to_string(), grant.shader));
    }

    fn unload(&mut self, id: ModuleId, _res: &mut Resources) {
        self.0.unloads.lock().unwrap().push(id);
    }
}

#[test]
fn default_policy_denies_all_shader_permissions_without_refusing() {
    let (mut e, _) = engine();
    let all = ShaderPermissions { vertex: true, fragment: true, compute: true, loops: true, textures: true };
    let pkg = pack("fx", "1.0.0", all, &[], &empty_mod(), &[]);
    let id = e.load_input(LoadInput::Package { label: "fx.efmod", bytes: &pkg }).unwrap().id();
    let info = e.package(id).unwrap();
    assert_eq!(info.manifest.permissions.shader, all);
    assert_eq!(info.grant.shader, ShaderPermissions::default());
    assert!(!info.grant.shader.any());
}

#[test]
fn all_thirty_two_request_and_grant_combinations_intersect_and_load() {
    let combos = all_shader_combos();
    for &req in &combos {
        for &granted in &combos {
            let expected = req.intersect(granted);
            assert!(req.contains(expected) && granted.contains(expected));
            assert_eq!(
                expected.any(),
                (req.vertex && granted.vertex)
                    || (req.fragment && granted.fragment)
                    || (req.compute && granted.compute)
                    || (req.loops && granted.loops)
                    || (req.textures && granted.textures)
            );
        }
    }
    let none = ShaderPermissions::default();
    let all = ShaderPermissions { vertex: true, fragment: true, compute: true, loops: true, textures: true };
    let sample_grants = [
        none,
        ShaderPermissions { textures: true, ..none },
        ShaderPermissions { fragment: true, ..none },
        ShaderPermissions { fragment: true, textures: true, ..none },
        ShaderPermissions { loops: true, ..none },
        ShaderPermissions { vertex: true, fragment: true, compute: true, loops: true, textures: false },
        ShaderPermissions { vertex: true, compute: true, textures: true, ..none },
        all,
    ];
    for (ri, req) in combos.iter().copied().enumerate() {
        for (gi, granted) in sample_grants.iter().copied().enumerate() {
            let (mut e, _) = engine();
            let log = Log::default();
            e.add_asset_handler(ShaderSpy(log.clone()));
            e.set_mod_policy(move |_r: &ModRequest<'_>| Ok(Grant { shader: granted, ..Grant::default() }));
            let pkg = pack(&format!("s_{ri}_{gi}"), "1.0.0", req, &[], &empty_mod(), &[("shaders/a.wgsl", b"// wgsl")]);
            let id = e.load_input(LoadInput::Package { label: "s.efmod", bytes: &pkg }).unwrap().id();
            let expected = req.intersect(granted);
            assert_eq!(e.package(id).unwrap().grant.shader, expected, "req={req:?} grant={granted:?}");
            assert_eq!(*log.commits.lock().unwrap(), vec![(id, "shaders/a.wgsl".to_string(), expected)], "req={req:?} grant={granted:?}");
        }
    }
}

#[test]
fn engine_shader_namespace_needs_no_grant_but_prefixes_stay_refused() {
    // 1. Bare load_mod (link gate).
    let (mut e, reports) = engine();
    let id = e.load_mod(&call_enable_mod("engine.shader").encode(), ModOptions::new("bare").allow("test")).unwrap();
    e.run_frames(1, 1.0 / 60.0);
    assert_eq!(*reports.lock().unwrap(), vec![-1]);
    e.unload_module(id).unwrap();

    for bad in ["engine.shaders", "engine.shader.x"] {
        let err = e.load_mod(&call_enable_mod(bad).encode(), ModOptions::new("bad").allow("test")).unwrap_err();
        assert!(matches!(err, ScriptError::Disallowed { ref namespaces, .. } if namespaces == &[bad.to_string()]), "{bad}: {err:?}");
    }

    // 2. Package under policy granting only `test` (not `engine.shader`).
    for declared in [false, true] {
        let (mut e, reports) = engine();
        e.set_mod_policy(|_: &ModRequest<'_>| Ok(Grant { namespaces: vec!["test".into()], ..Grant::default() }));
        let ns: Vec<&str> = if declared { vec!["test", "engine.shader"] } else { vec!["test"] };
        let pkg = pack("sh", "1.0.0", ShaderPermissions::default(), &ns, &call_enable_mod("engine.shader"), &[]);
        e.load_input(LoadInput::Package { label: "sh.efmod", bytes: &pkg }).unwrap();
        e.run_frames(1, 1.0 / 60.0);
        assert_eq!(*reports.lock().unwrap(), vec![-1]);
    }
    // Even with DefaultPolicy (no `test` import), an undeclared `engine.shader` package loads.
    let (mut e, _) = engine();
    let mut mb = ModuleBuilder::new();
    let en = mb.import("engine.shader", "enable", FuncType::new([], [I32]));
    let mut f = FunctionBuilder::new(1);
    f.call(en, 0);
    f.ret(0);
    let init = mb.add_func(FuncType::new([], []), f);
    mb.export_func("init", init);
    let m = mb.finish().unwrap();
    let pkg = pack("sh_min", "1.0.0", ShaderPermissions::default(), &[], &m, &[]);
    assert!(e.load_input(LoadInput::Package { label: "sh_min.efmod", bytes: &pkg }).is_ok());

    for bad in ["engine.shaders", "engine.shader.x"] {
        let (mut e, _) = engine();
        let pkg = pack("sh_bad", "1.0.0", ShaderPermissions::default(), &[bad, "test"], &call_enable_mod(bad), &[]);
        let err = load_err(e.load_input(LoadInput::Package { label: "sh_bad.efmod", bytes: &pkg }));
        assert!(matches!(err, ModError::NotGranted { ref namespaces, .. } if namespaces.contains(&bad.to_string())), "{bad}: {err:?}");

        let undeclared = pack("sh_undec", "1.0.0", ShaderPermissions::default(), &["test"], &call_enable_mod(bad), &[]);
        let err = load_err(e.load_input(LoadInput::Package { label: "sh_undec.efmod", bytes: &undeclared }));
        assert!(
            matches!(err, ModError::Package(PackageError::UndeclaredImport { ref namespaces }) if namespaces == &[bad.to_string()]),
            "{bad}: {err:?}"
        );
    }
}

struct MutableSource {
    bytes: Arc<Mutex<Vec<u8>>>,
    dirty: Arc<AtomicBool>,
}

impl ModSource for MutableSource {
    fn list(&mut self) -> Vec<ModItem> {
        vec![ModItem { label: "fx.efmod".into(), body: ModBody::Package(self.bytes.lock().unwrap().clone()), user_provided: false }]
    }

    fn changed(&mut self) -> Vec<String> {
        if self.dirty.swap(false, Ordering::SeqCst) { vec!["fx.efmod".into()] } else { Vec::new() }
    }
}

#[test]
fn handler_check_package_and_commit_granted_run_on_preflight_load_reload_and_replace() {
    let (mut e, _) = engine();
    let log = Log::default();
    e.add_asset_handler(ShaderSpy(log.clone()));

    let all = ShaderPermissions { vertex: true, fragment: true, compute: true, loops: true, textures: true };
    let vf = ShaderPermissions { vertex: true, fragment: true, compute: false, loops: true, textures: false };
    let frag = ShaderPermissions { vertex: false, fragment: true, compute: false, loops: false, textures: false };
    let policy_grant = Arc::new(Mutex::new(vf));
    let pg = policy_grant.clone();
    e.set_mod_policy(move |_r: &ModRequest<'_>| Ok(Grant { shader: *pg.lock().unwrap(), ..Grant::default() }));

    let v1 = pack("fx", "1.0.0", all, &[], &empty_mod(), &[("shaders/fx.wgsl", b"// v1")]);
    let v2 = pack("fx", "1.1.0", all, &[], &empty_mod(), &[("shaders/fx.wgsl", b"// v2")]);
    let v3 = pack("fx", "1.2.0", all, &[], &empty_mod(), &[("shaders/fx.wgsl", b"// v3")]);
    let v4 = pack("fx", "1.3.0", all, &[], &empty_mod(), &[("shaders/fx.wgsl", b"// v4")]);

    // 1. Preflight check_package (no commit).
    e.scripting_mut().check_package(&v1).unwrap();
    assert_eq!(log.pkg_checks.lock().unwrap().len(), 1);
    assert!(log.commits.lock().unwrap().is_empty());

    // 2. Initial load through ModSource.
    let src_bytes = Arc::new(Mutex::new(v1));
    let src_dirty = Arc::new(AtomicBool::new(false));
    e.add_mod_source(MutableSource { bytes: src_bytes.clone(), dirty: src_dirty.clone() });
    let report = e.load_mods();
    assert_eq!(report.loaded.len(), 1, "{:?}", report.failed);
    let id = report.loaded[0].1;
    assert_eq!(e.package(id).unwrap().grant.shader, vf);
    assert_eq!(log.pkg_checks.lock().unwrap().len(), 2);
    assert_eq!(log.commits.lock().unwrap().last().unwrap(), &(id, "shaders/fx.wgsl".to_string(), vf));

    // 3. In-place reload with a reduced grant.
    *policy_grant.lock().unwrap() = frag;
    *src_bytes.lock().unwrap() = v2;
    src_dirty.store(true, Ordering::SeqCst);
    e.run_frames(1, 0.3);
    assert_eq!(e.package(id).unwrap().manifest.version.to_string(), "1.1.0");
    assert_eq!(e.package(id).unwrap().grant.shader, frag);
    assert_eq!(log.pkg_checks.lock().unwrap().len(), 3);
    assert_eq!(*log.unloads.lock().unwrap(), vec![id]);
    assert_eq!(log.commits.lock().unwrap().last().unwrap(), &(id, "shaders/fx.wgsl".to_string(), frag));

    // 4. In-place reload rejected by check_package keeps the old version running.
    *log.reject_version.lock().unwrap() = Some("1.2.0".into());
    *src_bytes.lock().unwrap() = v3.clone();
    src_dirty.store(true, Ordering::SeqCst);
    e.run_frames(1, 0.3);
    assert_eq!(e.package(id).unwrap().manifest.version.to_string(), "1.1.0");
    assert_eq!(e.package(id).unwrap().grant.shader, frag);
    assert_eq!(log.pkg_checks.lock().unwrap().len(), 4);
    assert_eq!(log.unloads.lock().unwrap().len(), 1);
    assert!(e.scripting().log_lines().any(|l| l.level == LogLevel::Error && l.text.contains("package check rejected")));

    // 5. Replacement rejected by check_package rolls back and restores the old version.
    let err = load_err(
        e.reload_mod_input(LoadInput::Package { label: "fx.efmod", bytes: &v3 }).map(|_| efeengine_core::mods::Loaded::Package(id)),
    );
    assert!(matches!(err, ModError::ReloadFailed { restored: true, ref cause, .. } if cause.contains("package check rejected")), "{err:?}");
    let restored_id = e.scripting().module_id("fx").unwrap();
    assert_eq!(e.package(restored_id).unwrap().manifest.version.to_string(), "1.1.0");
    assert_eq!(e.package(restored_id).unwrap().grant.shader, frag);

    // 6. Replacement with an even further reduced grant (none).
    *log.reject_version.lock().unwrap() = None;
    *policy_grant.lock().unwrap() = ShaderPermissions::default();
    let new_id = e.reload_mod_input(LoadInput::Package { label: "fx.efmod", bytes: &v4 }).unwrap().id();
    assert_eq!(e.package(new_id).unwrap().manifest.version.to_string(), "1.3.0");
    assert_eq!(e.package(new_id).unwrap().grant.shader, ShaderPermissions::default());
    assert_eq!(log.commits.lock().unwrap().last().unwrap(), &(new_id, "shaders/fx.wgsl".to_string(), ShaderPermissions::default()));
}

#[test]
fn check_package_runs_even_with_no_matching_assets_and_default_methods_delegate() {
    let (mut e, _) = engine();
    let log = Log::default();
    *log.reject_version.lock().unwrap() = Some("1.0.0".into());
    e.add_asset_handler(ShaderSpy(log.clone()));

    let pkg = pack("no_sh", "1.0.0", ShaderPermissions::default(), &[], &empty_mod(), &[("notes.txt", b"hi")]);
    let err = e.scripting_mut().check_package(&pkg).unwrap_err();
    assert!(matches!(err, ModError::Asset { ref path, ref reason } if path.is_empty() && reason == "package check rejected"), "{err:?}");
    assert_eq!(err.to_string(), "assets: package check rejected");
    assert_eq!(*log.pkg_checks.lock().unwrap(), vec![("no_sh".to_string(), vec!["notes.txt".to_string()])]);

    let err = load_err(e.load_input(LoadInput::Package { label: "no_sh.efmod", bytes: &pkg }));
    assert!(matches!(err, ModError::Asset { ref path, .. } if path.is_empty()), "{err:?}");

    // Default check_package and commit_granted delegate to Ok(()) and commit().
    struct LegacyHandler(Arc<AtomicUsize>);
    impl AssetHandler for LegacyHandler {
        fn matches(&self, path: &str) -> bool {
            path.ends_with(".dat")
        }
        fn check(&mut self, _m: &Manifest, _path: &str, _bytes: &[u8]) -> Result<(), String> {
            Ok(())
        }
        fn commit(&mut self, _id: ModuleId, _m: &Manifest, _path: &str, _bytes: &[u8], _res: &mut Resources) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        fn unload(&mut self, _id: ModuleId, _res: &mut Resources) {}
    }

    let (mut e2, _) = engine();
    let commits = Arc::new(AtomicUsize::new(0));
    e2.add_asset_handler(LegacyHandler(commits.clone()));
    let pkg = pack("leg", "1.0.0", ShaderPermissions::default(), &[], &empty_mod(), &[("x.dat", b"1")]);
    e2.load_input(LoadInput::Package { label: "leg.efmod", bytes: &pkg }).unwrap();
    assert_eq!(commits.load(Ordering::SeqCst), 1);
}

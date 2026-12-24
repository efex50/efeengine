//! Imported mods: what is accepted, what is refused, and what survives a restart.

use std::sync::Arc;

use efeengine_core::efa::asm::MemSource;
use efeengine_core::efa::mod_folder::{BuildLimits, build_mod};
use efeengine_core::efemod::{Package, ReadLimits};
use efeengine_core::efevm::ApiIndex;
use efeengine_core::mods::{Grant, LoadInput, ModRequest};
use efeengine_core::prelude::*;
use efeengine_platform::fs::{
    Backend, Capabilities, Key, MemoryAssets, MemoryStorage, Mounts, Persistence, UserStorage, native::DirStorage,
};
use efeengine_platform::{Bytes, ErrorKind};
use efeengine_storage::{ModOrigin, Mods, ModsConfig, StoragePlugin, StorageStatus, add_mods_with, import_mod, import_mod_file};

/// A mod that logs `<id> <version> runs` when it starts.
fn package(id: &str, version: &str, extra: &str, namespaces: &str) -> Vec<u8> {
    let toml = format!("[mod]\nid = \"{id}\"\nversion = \"{version}\"\n{extra}\n[permissions]\nnamespaces = [{namespaces}]\n");
    let src = format!(
        "import engine.log.info\nm db \"{id} {version} runs\"\nexport fn init() {{\n    call engine.log.info(m, m.len)\n    ret\n}}\n"
    );
    let files = MemSource::new().with("mod.toml", &toml).with("src/main.efa", &src);
    let engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    let index = ApiIndex::from_json(&engine.export_api_index()).expect("index");
    let built = build_mod(&files, Some(&index), &[], &BuildLimits::default()).expect("builds");
    Package::write(&built.manifest, &built.module.encode(), &built.assets).expect("writes")
}

fn simple(id: &str, version: &str) -> Vec<u8> {
    package(id, version, "", "\"engine.log\"")
}

fn depends(id: &str, on: &str, req: &str) -> Vec<u8> {
    package(id, "1.0.0", &format!("[dependencies]\n{on} = \"{req}\""), "\"engine.log\"")
}

fn policy(r: &ModRequest<'_>) -> std::result::Result<Grant, String> {
    Ok(Grant { namespaces: vec!["engine.log".into()], jit: true, ..Grant::default() })
        .and_then(|g| if r.manifest.id == "banned" { Err("not welcome".to_string()) } else { Ok(g) })
}

fn bundle() -> Arc<MemoryAssets> {
    let base = (Key::parse("mods/base-1.0.0.efmod").unwrap(), Bytes::from(simple("base", "1.0.0")));
    Arc::new(MemoryAssets::new([base]))
}

fn start_with(user: Arc<dyn UserStorage>, config: ModsConfig) -> (Engine, Mods) {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    let mounts = Mounts {
        assets: bundle(),
        cache: Arc::new(MemoryStorage::new()),
        user,
        capabilities: Capabilities {
            backend: Backend::Native,
            persistence: Persistence::NativeDisk,
            offline_bundle: true,
            eviction_protected: false,
        },
    };
    engine.add_plugin(StoragePlugin::with_mounts(mounts)).unwrap();
    engine.define_namespace("taken", 1, "efeengine", "A namespace of the game.").unwrap();
    let mods = add_mods_with(&mut engine, config).unwrap();
    engine.set_mod_policy(policy);
    // What a game does: the saved files are read before the first load.
    run_until(&mut engine, |e| e.resources().get::<StorageStatus>().unwrap().is_ready());
    engine.load_mods();
    engine.run_frames(2, 1.0 / 60.0);
    (engine, mods)
}

fn start(user: &Arc<dyn UserStorage>) -> (Engine, Mods) {
    start_with(user.clone(), ModsConfig::default())
}

fn memory() -> Arc<dyn UserStorage> {
    Arc::new(MemoryStorage::new())
}

fn run_until(engine: &mut Engine, done: impl Fn(&Engine) -> bool) {
    for _ in 0..2000 {
        engine.run_frames(1, 1.0 / 60.0);
        if done(engine) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("timed out");
}

/// Waits for the queued writes, then for the reload they cause.
fn settle(engine: &mut Engine) {
    run_until(engine, |e| e.resources().get::<StorageStatus>().unwrap().pending() == 0);
    engine.run_frames(4, 1.0 / 60.0);
}

fn import(engine: &mut Engine, bytes: &[u8]) {
    import_mod(engine, bytes, "test.efmod").expect("accepted");
    settle(engine);
}

fn refused(engine: &mut Engine, bytes: &[u8]) -> (ErrorKind, String) {
    let Err(e) = import_mod(engine, bytes, "test.efmod") else { panic!("accepted") };
    settle(engine);
    (e.kind, e.message)
}

fn version(engine: &Engine, id: &str) -> Option<String> {
    let module = engine.scripting().module_id(id)?;
    Some(engine.package(module)?.manifest.version.to_string())
}

fn ran(engine: &Engine, line: &str) -> usize {
    engine.scripting().log_lines().filter(|l| l.text.contains(line)).count()
}

fn listed(mods: &Mods) -> Vec<String> {
    let list = mods.list().unwrap();
    list.iter().map(|m| format!("{} {:?} {}", m.id, m.origin, if m.enabled { "on" } else { "off" })).collect()
}

#[test]
fn an_imported_mod_runs_at_once_and_after_a_restart() {
    let dir = std::env::temp_dir().join(format!("efe-mods-restart-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let disk = || -> Arc<dyn UserStorage> { Arc::new(DirStorage::new(dir.clone()).unwrap()) };
    {
        let (mut engine, mods) = start(&disk());
        assert_eq!(version(&engine, "base").as_deref(), Some("1.0.0"), "the bundled mod runs");
        import(&mut engine, &simple("extra", "1.0.0"));
        assert_eq!(ran(&engine, "extra 1.0.0 runs"), 1);
        assert_eq!(listed(&mods), ["base Bundled on", "extra User on"]);
    }
    assert!(dir.join("mods/extra.efmod").is_file());
    let (engine, _) = start(&disk());
    assert_eq!(ran(&engine, "extra 1.0.0 runs"), 1);
    drop(engine);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_package_that_cannot_load_is_refused_and_not_stored() {
    let user = memory();
    let (mut engine, mods) = start(&user);
    let good = simple("extra", "1.0.0");
    for bad in [b"not a package".to_vec(), good[..good.len() / 2].to_vec()] {
        let (kind, message) = refused(&mut engine, &bad);
        assert_eq!(kind, ErrorKind::InvalidData, "{message}");
        assert!(message.starts_with("test.efmod was not imported: "), "{message}");
    }
    let (_, message) = refused(&mut engine, &package("banned", "1.0.0", "", "\"engine.log\""));
    assert!(message.contains("not welcome"), "{message}");
    let (_, message) = refused(&mut engine, &package("other", "1.0.0", "game = \"another\"", "\"engine.log\""));
    assert!(message.contains("another"), "{message}");
    let (_, message) = refused(&mut engine, &package("taken", "1.0.0", "", "\"engine.log\""));
    assert!(message.contains("clashes"), "{message}");
    assert_eq!(listed(&mods), ["base Bundled on"]);
    assert!(user.list(None).unwrap().wait().unwrap().is_empty());
}

#[test]
fn a_missing_or_mismatched_dependency_is_refused_until_it_is_there() {
    let user = memory();
    let (mut engine, _) = start(&user);
    let (_, message) = refused(&mut engine, &depends("addon", "library", "^1"));
    assert!(message.contains("dependency `library`") && message.contains("missing"), "{message}");
    let (_, message) = refused(&mut engine, &depends("addon", "base", "^2"));
    assert!(message.contains("requires ^2"), "{message}");

    import(&mut engine, &depends("on_base", "base", "^1"));
    import(&mut engine, &simple("library", "1.2.0"));
    import(&mut engine, &depends("addon", "library", "^1"));
    assert!(version(&engine, "on_base").is_some() && version(&engine, "addon").is_some());

    // An update that would strand a mod that loads now.
    let (_, message) = refused(&mut engine, &simple("library", "2.0.0"));
    assert!(message.contains("would break the mod `addon`"), "{message}");
    assert_eq!(version(&engine, "library").as_deref(), Some("1.2.0"));
}

#[test]
fn the_size_limits_of_the_game_apply() {
    let small = simple("extra", "1.0.0");
    let limits = ReadLimits { file_size: small.len() as u64 - 1, ..ReadLimits::default() };
    let (mut engine, mods) = start_with(memory(), ModsConfig { limits, ..ModsConfig::default() });
    let (kind, message) = refused(&mut engine, &small);
    assert_eq!(kind, ErrorKind::TooLarge, "{message}");
    let limits = ReadLimits { module_size: 16, ..ReadLimits::default() };
    let (mut engine2, _) = start_with(memory(), ModsConfig { limits, ..ModsConfig::default() });
    let (kind, message) = refused(&mut engine2, &small);
    assert_eq!(kind, ErrorKind::InvalidData, "{message}");
    assert_eq!(listed(&mods), ["base Bundled on"]);
}

#[test]
fn a_bundled_mod_wins_over_a_user_mod_of_the_same_id() {
    let user = memory();
    let (mut engine, _) = start(&user);
    let (kind, message) = refused(&mut engine, &simple("base", "9.0.0"));
    assert_eq!(kind, ErrorKind::AlreadyExists, "{message}");
    assert_eq!(version(&engine, "base").as_deref(), Some("1.0.0"));
    drop(engine);

    // A user mod that an update of the game turned into a duplicate.
    let key = Key::parse("mods/base.efmod").unwrap();
    user.write(&key, simple("base", "9.0.0").into()).unwrap().wait().unwrap();
    let (mut engine, mods) = start(&user);
    assert_eq!(version(&engine, "base").as_deref(), Some("1.0.0"));
    assert_eq!(ran(&engine, "base 9.0.0 runs"), 0);
    let report = engine.reload_mods();
    assert!(report.failed.is_empty(), "{report:?}");
    let entry = mods.list().unwrap().into_iter().find(|m| m.origin == ModOrigin::User).unwrap();
    assert!(entry.problem.as_deref().is_some_and(|p| p.contains("ships with the game")), "{entry:?}");
    assert!(!mods.is_user_mod("base"));
}

#[test]
fn importing_an_id_again_replaces_it() {
    let user = memory();
    let (mut engine, mods) = start(&user);
    import(&mut engine, &simple("extra", "1.0.0"));
    import(&mut engine, &simple("extra", "1.1.0"));
    assert_eq!(version(&engine, "extra").as_deref(), Some("1.1.0"));
    assert_eq!(ran(&engine, "extra 1.1.0 runs"), 1, "replaced once, not also hot reloaded");
    assert_eq!(listed(&mods), ["base Bundled on", "extra User on"]);
}

#[test]
fn disabled_mods_stay_off_over_a_restart() {
    let user = memory();
    let (mut engine, mods) = start(&user);
    import(&mut engine, &simple("extra", "1.0.0"));
    drop(mods.set_enabled("extra", false).unwrap());
    drop(mods.set_enabled("base", false).unwrap());
    assert_eq!(mods.set_enabled("nope", false).err().unwrap().kind, ErrorKind::NotFound);
    settle(&mut engine);
    assert!(version(&engine, "extra").is_none() && version(&engine, "base").is_none(), "unloaded");
    assert_eq!(listed(&mods), ["base Bundled off", "extra User off"]);
    let (_, message) = refused(&mut engine, &depends("addon", "extra", "^1"));
    assert!(message.contains("`extra` is disabled"), "{message}");
    drop(engine);

    let (mut engine, mods) = start(&user);
    assert!(version(&engine, "extra").is_none() && version(&engine, "base").is_none());
    drop(mods.set_enabled("base", true).unwrap());
    settle(&mut engine);
    assert!(version(&engine, "base").is_some() && version(&engine, "extra").is_none());
    // A new import of a disabled mod turns it on.
    import(&mut engine, &simple("extra", "1.0.1"));
    assert_eq!(listed(&mods), ["base Bundled on", "extra User on"]);
    assert!(version(&engine, "extra").is_some());
}

#[test]
fn a_removed_mod_unloads_and_stays_gone() {
    let user = memory();
    let (mut engine, mods) = start(&user);
    import(&mut engine, &simple("extra", "1.0.0"));
    assert_eq!(mods.remove("base").err().unwrap().kind, ErrorKind::PermissionDenied);
    assert_eq!(mods.remove("nope").err().unwrap().kind, ErrorKind::NotFound);
    drop(mods.remove("extra").unwrap());
    settle(&mut engine);
    assert!(version(&engine, "extra").is_none());
    assert_eq!(listed(&mods), ["base Bundled on"]);
    drop(engine);
    let (engine, _) = start(&user);
    assert!(version(&engine, "extra").is_none());
}

#[test]
fn imported_mods_never_get_the_jit() {
    // `policy` grants the JIT to everything and knows nothing about imports.
    let user = memory();
    let (mut engine, mods) = start(&user);
    let jit = |e: &Engine, id: &str| e.package(e.scripting().module_id(id).unwrap()).unwrap().grant.jit;
    let check = |e: &Engine| {
        assert!(jit(e, "base"), "the bundled mod keeps its grant");
        assert!(!jit(e, "library") && !jit(e, "addon"), "imported mods, the library they pull in included");
    };
    import(&mut engine, &simple("library", "1.0.0"));
    import(&mut engine, &depends("addon", "library", "^1"));
    check(&engine);
    assert!(mods.is_user_mod("addon"));

    // An update of the library swaps it and loads its dependent again.
    import(&mut engine, &simple("library", "1.1.0"));
    assert_eq!(ran(&engine, "library 1.1.0 runs"), 1);
    check(&engine);
    // A version the game hands over itself does not say where it is from: the mark stays.
    let bytes = simple("library", "1.2.0");
    engine.reload_mod_input(LoadInput::Package { label: "library.efmod", bytes: &bytes }).expect("reloads");
    assert_eq!(version(&engine, "library").as_deref(), Some("1.2.0"));
    check(&engine);
    drop(engine);

    let (engine, _) = start(&user);
    check(&engine);
}

#[test]
fn a_file_is_imported_by_path() {
    let path = std::env::temp_dir().join(format!("efe-mods-{}.efmod", std::process::id()));
    std::fs::write(&path, simple("extra", "1.0.0")).unwrap();
    let (mut engine, _) = start(&memory());
    import_mod_file(&mut engine, &path).expect("accepted");
    settle(&mut engine);
    assert!(version(&engine, "extra").is_some());
    std::fs::remove_file(&path).unwrap();
    assert_eq!(import_mod_file(&mut engine, &path).err().unwrap().kind, ErrorKind::NotFound);
}

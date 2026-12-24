//! Resolution order, queued saves and damaged files, through a headless engine.

use std::sync::{Arc, Mutex};

use efeengine_core::ecs::{Scene, SceneEntity, SceneError};
use efeengine_core::engine::prefab::{PREFAB_FORMAT, Prefab};
use efeengine_core::prelude::*;
use efeengine_platform::fs::{
    Backend, Capabilities, Entry, Estimate, Key, MemoryAssets, MemoryStorage, Mounts, Persistence, StorageInfo, UserStorage,
    native::{self, DirStorage},
};
use efeengine_platform::{Bytes, Completer, ErrorKind, Request, Result};
use efeengine_storage::{SaveState, Saves, Storage, StorageEvent, StoragePlugin, StorageStatus, Target};

const LEVEL: &str = "scenes/level.ron";

fn key(s: &str) -> Key {
    Key::parse(s).unwrap()
}

/// A scene of `entities` entities, each with a `Transform`.
fn scene(entities: usize) -> Scene {
    let mut entity = SceneEntity::default();
    entity.components.insert("Transform".into(), Default::default());
    Scene { format: 1, name: "level".into(), requires: Vec::new(), systems: Vec::new(), entities: vec![entity; entities] }
}

fn prefab(name: &str, entities: u64) -> Prefab {
    let entities = (1..=entities)
        .map(|id| {
            let mut e = SceneEntity { id: Some(id), ..Default::default() };
            e.components.insert("Transform".into(), Default::default());
            e
        })
        .collect();
    Prefab { format: PREFAB_FORMAT, name: name.into(), entities }
}

fn bundle() -> Arc<MemoryAssets> {
    let files = [(LEVEL, scene(1).to_ron()), ("prefabs/Crate.ron", prefab("Crate", 1).to_ron())];
    Arc::new(MemoryAssets::new(files.map(|(k, v)| (key(k), v.into_bytes().into()))))
}

fn mounts(user: Arc<dyn UserStorage>, persistence: Persistence) -> Mounts {
    Mounts {
        assets: bundle(),
        cache: Arc::new(MemoryStorage::new()),
        user,
        capabilities: Capabilities { backend: Backend::Native, persistence, offline_bundle: true, eviction_protected: false },
    }
}

fn engine_with(user: Arc<dyn UserStorage>) -> Engine {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(StoragePlugin::with_mounts(mounts(user, Persistence::NativeDisk))).unwrap();
    engine
}

/// Runs frames until `done`; the stores may complete on another thread.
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

fn status<T>(engine: &Engine, f: impl Fn(&StorageStatus) -> T) -> T {
    f(&engine.resources().get::<StorageStatus>().unwrap())
}

fn settle(engine: &mut Engine) {
    run_until(engine, |e| status(e, |s| s.is_ready() && s.pending() == 0));
}

fn loaded(engine: &mut Engine) -> usize {
    engine.load_scene_file(LEVEL).expect("scene loads").len()
}

fn saves(engine: &Engine) -> Saves {
    engine.resources().get::<Saves>().unwrap().clone()
}

fn put(user: &MemoryStorage, k: &str, data: impl Into<Vec<u8>>) {
    user.write(&key(k), data.into().into()).unwrap().wait().unwrap();
}

#[test]
fn registration_wins_over_saved_copy_which_wins_over_bundle() {
    let user = Arc::new(MemoryStorage::new());
    let mut engine = engine_with(user.clone());
    settle(&mut engine);
    assert_eq!(loaded(&mut engine), 1);

    efeengine_storage::save_scene_data(&mut engine, LEVEL, &scene(2)).unwrap();
    settle(&mut engine);
    assert_eq!(loaded(&mut engine), 2);

    let storage = engine.resources().get::<Storage>().unwrap().clone();
    storage.register_scene(LEVEL, &scene(3)).unwrap();
    assert_eq!(loaded(&mut engine), 3);
}

#[test]
fn deleting_the_saved_copy_reveals_the_bundled_file() {
    let user = Arc::new(MemoryStorage::new());
    let mut engine = engine_with(user.clone());
    settle(&mut engine);
    efeengine_storage::save_scene_data(&mut engine, LEVEL, &scene(2)).unwrap();
    efeengine_storage::save_prefab(&mut engine, &prefab("Crate", 2)).unwrap();
    efeengine_storage::save_prefab(&mut engine, &prefab("Barrel", 1)).unwrap();
    settle(&mut engine);
    assert_eq!(engine.load_prefab("Crate").unwrap().entities.len(), 2);
    assert_eq!(engine.prefab_names(), ["Barrel", "Crate"]);

    efeengine_storage::delete_overlay(&mut engine, LEVEL).unwrap();
    efeengine_storage::delete_overlay(&mut engine, "prefabs/Crate.ron").unwrap();
    // Not before the delete is stored.
    assert_eq!(loaded(&mut engine), 2);
    settle(&mut engine);
    assert_eq!(loaded(&mut engine), 1);
    assert_eq!(engine.load_prefab("Crate").unwrap().entities.len(), 1);
    assert_eq!(status(&engine, |s| s.state(&Target::File(key(LEVEL))).cloned()), Some(SaveState::Deleted));
}

#[test]
fn a_failed_write_changes_nothing_and_says_why() {
    // Room for the small slot, not for the scene.
    let user = Arc::new(MemoryStorage::with_quota(64));
    put(&user, "saves/slot", *b"old");
    let mut engine = engine_with(user.clone());
    settle(&mut engine);

    efeengine_storage::save_scene_data(&mut engine, LEVEL, &scene(2)).unwrap();
    assert_eq!(loaded(&mut engine), 1, "a queued write is not visible");
    settle(&mut engine);
    assert_eq!(loaded(&mut engine), 1);
    let target = Target::File(key(LEVEL));
    let state = status(&engine, |s| s.state(&target).cloned());
    assert!(matches!(state, Some(SaveState::Failed { kind: ErrorKind::QuotaExceeded, .. })), "{state:?}");
    assert!(status(&engine, |s| s.quota_exceeded()));

    let slots = saves(&engine);
    slots.set("slot", vec![0; 100]).unwrap();
    settle(&mut engine);
    assert_eq!(slots.get("slot").unwrap().as_deref(), Some(&b"old"[..]));

    slots.set("slot", *b"new").unwrap();
    settle(&mut engine);
    assert_eq!(slots.get("slot").unwrap().as_deref(), Some(&b"new"[..]));
    assert!(!status(&engine, |s| s.quota_exceeded()));
}

#[test]
fn a_damaged_saved_file_is_reported_and_the_bundled_one_used() {
    let user = Arc::new(MemoryStorage::new());
    put(&user, "overlay/scenes/level.ron", *b"Scene(format: 1, name: \"cut off");
    put(&user, "overlay/prefabs/Crate.ron", vec![0xff, 0xfe]);
    let mut engine = engine_with(user.clone());
    let errors = Arc::new(Mutex::new(Vec::new()));
    let seen = errors.clone();
    engine.add_system(Stage::Update, move |ctx| {
        for event in ctx.events::<StorageEvent>().iter() {
            if let StorageEvent::LoadFailed { target, .. } = event {
                seen.lock().unwrap().push(target.clone());
            }
        }
    });
    settle(&mut engine);
    engine.run_frames(2, 1.0 / 60.0);
    assert_eq!(loaded(&mut engine), 1);
    assert_eq!(engine.load_prefab("Crate").unwrap().entities.len(), 1);
    let mut errors = errors.lock().unwrap().clone();
    errors.sort();
    assert_eq!(errors, [Some(Target::File(key("prefabs/Crate.ron"))), Some(Target::File(key(LEVEL)))]);
    assert_eq!(status(&engine, |s| s.load_errors().len()), 2);
}

#[test]
fn saved_files_and_slots_survive_a_restart() {
    let dir = std::env::temp_dir().join(format!("efe-storage-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    {
        let mut engine = engine_with(Arc::new(DirStorage::new(dir.clone()).unwrap()));
        settle(&mut engine);
        efeengine_storage::save_scene_data(&mut engine, "./scenes/level.ron", &scene(2)).unwrap();
        saves(&engine).set_ron("level", &(3_u32, "cellar")).unwrap();
        saves(&engine).set("gone", *b"x").unwrap();
        saves(&engine).delete("gone").unwrap();
        settle(&mut engine);
    }
    let mut engine = engine_with(Arc::new(DirStorage::new(dir.clone()).unwrap()));
    settle(&mut engine);
    assert_eq!(loaded(&mut engine), 2);
    assert_eq!(saves(&engine).get_ron::<(u32, String)>("level").unwrap(), Some((3, "cellar".into())));
    assert_eq!(saves(&engine).names().unwrap(), ["level"]);
    assert!(saves(&engine).set("a/b", *b"x").is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

type Held = Vec<(Option<Key>, Completer<Vec<Entry>>)>;

/// A store whose startup listing completes when the test says so.
struct Slow {
    inner: MemoryStorage,
    held: Mutex<Held>,
}

impl Slow {
    fn release(&self) {
        for (prefix, done) in self.held.lock().unwrap().drain(..) {
            done.complete(self.inner.list(prefix.as_ref()).unwrap().wait());
        }
    }
}

impl UserStorage for Slow {
    fn read(&self, key: &Key) -> Result<Request<Bytes>> {
        self.inner.read(key)
    }
    fn write(&self, key: &Key, data: Bytes) -> Result<Request<()>> {
        self.inner.write(key, data)
    }
    fn delete(&self, key: &Key) -> Result<Request<()>> {
        self.inner.delete(key)
    }
    fn list(&self, prefix: Option<&Key>) -> Result<Request<Vec<Entry>>> {
        let (done, request) = Request::pending();
        self.held.lock().unwrap().push((prefix.cloned(), done));
        Ok(request)
    }
    fn estimate(&self) -> Result<Request<Estimate>> {
        self.inner.estimate()
    }
    fn request_persistence(&self) -> Result<Request<bool>> {
        self.inner.request_persistence()
    }
    fn flush(&self) -> Result<Request<()>> {
        self.inner.flush()
    }
}

#[test]
fn nothing_is_read_before_the_saved_files_are_loaded() {
    let user = Arc::new(Slow { inner: MemoryStorage::with_quota(4096), held: Mutex::new(Vec::new()) });
    put(&user.inner, "overlay/scenes/level.ron", scene(2).to_ron());
    put(&user.inner, "saves/slot", *b"saved");
    put(&user.inner, "saves/kept", *b"kept");
    let mut engine = engine_with(user.clone());
    engine.run_frames(3, 1.0 / 60.0);
    // Not the bundled file: the player's copy may still arrive.
    let error = engine.load_scene_file(LEVEL).unwrap_err();
    assert!(matches!(&error, SceneError::Io { msg, .. } if msg.contains("NotReady")), "{error}");
    assert_eq!(saves(&engine).get("slot").unwrap_err().kind, ErrorKind::NotReady);

    // A write issued while loading is not overwritten by the older content.
    saves(&engine).set("slot", *b"newer").unwrap();
    // One that fails must not hide what was there before.
    saves(&engine).set("kept", vec![0; 8192]).unwrap();
    engine.run_frames(1, 1.0 / 60.0);
    user.release();
    settle(&mut engine);
    assert_eq!(loaded(&mut engine), 2);
    assert_eq!(saves(&engine).get("slot").unwrap().as_deref(), Some(&b"newer"[..]));
    assert_eq!(saves(&engine).get("kept").unwrap().as_deref(), Some(&b"kept"[..]));
}

#[test]
fn memory_only_storage_is_announced() {
    let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
    let plugin = StoragePlugin::with_mounts(mounts(Arc::new(MemoryStorage::new()), Persistence::Memory));
    engine.add_plugin(plugin).unwrap();
    let warned = Arc::new(Mutex::new(false));
    let seen = warned.clone();
    engine.add_system(Stage::Update, move |ctx| {
        *seen.lock().unwrap() |= ctx.events::<StorageEvent>().iter().any(|e| *e == StorageEvent::MemoryOnly);
    });
    engine.run_frames(3, 1.0 / 60.0);
    assert!(status(&engine, |s| s.memory_only()));
    assert!(*warned.lock().unwrap());
}

#[test]
fn native_saves_of_trusted_paths_stay_synchronous() {
    let dir = std::env::temp_dir().join(format!("efe-storage-root-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("scenes")).unwrap();
    std::fs::write(dir.join(LEVEL), scene(1).to_ron()).unwrap();
    let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
    let id = format!("efe-storage-test-{}", std::process::id());
    engine.add_plugin(StoragePlugin::with_root(&id, &dir).unwrap()).unwrap();
    assert_eq!(loaded(&mut engine), 1, "ready as soon as the plugin is built");
    let entity = engine.spawn_scene_owned();
    engine.world_mut().insert_one(entity, Transform::default()).unwrap();
    engine.save_scene(LEVEL).unwrap();
    assert_eq!(Scene::from_ron(&std::fs::read_to_string(dir.join(LEVEL)).unwrap()).unwrap().entities.len(), 2);
    let outside = dir.join("scenes/../scenes/level.ron");
    assert!(engine.load_scene_file(&outside).is_ok(), "other paths are plain files");
    assert!(efeengine_storage::save_scene(&mut engine, "/elsewhere/level.ron").is_err());
    assert!(StoragePlugin::new("a/b").is_err());
    assert!(StoragePlugin::new("..").is_err());
    for made in [native::data_dir(&id), native::cache_dir(&id)] {
        let _ = std::fs::remove_dir_all(made.unwrap());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A store that counts the persistence requests and grants them.
struct Persisting(MemoryStorage, Mutex<u32>);

impl UserStorage for Persisting {
    fn read(&self, key: &Key) -> Result<Request<Bytes>> {
        self.0.read(key)
    }
    fn write(&self, key: &Key, data: Bytes) -> Result<Request<()>> {
        self.0.write(key, data)
    }
    fn delete(&self, key: &Key) -> Result<Request<()>> {
        self.0.delete(key)
    }
    fn list(&self, prefix: Option<&Key>) -> Result<Request<Vec<Entry>>> {
        self.0.list(prefix)
    }
    fn estimate(&self) -> Result<Request<Estimate>> {
        self.0.estimate()
    }
    fn request_persistence(&self) -> Result<Request<bool>> {
        *self.1.lock().unwrap() += 1;
        Ok(Request::ready(Ok(true)))
    }
    fn flush(&self) -> Result<Request<()>> {
        self.0.flush()
    }
}

#[test]
fn persistence_is_requested_once_after_the_first_save() {
    let store = Arc::new(Persisting(MemoryStorage::with_quota(1000), Mutex::new(0)));
    let mut engine = engine_with(store.clone());
    settle(&mut engine);
    engine.run_frames(3, 1.0 / 60.0);
    let info = |e: &Engine| *e.resources().get::<StorageInfo>().unwrap();
    assert_eq!(*store.1.lock().unwrap(), 0, "not before there is something to keep");
    assert!(!info(&engine).eviction_protected);
    assert_eq!(info(&engine).estimate, Some(Estimate { used: 0, quota: Some(1000) }));

    let saves = engine.resources().get::<Saves>().unwrap().clone();
    // A failed save is nothing to keep either.
    saves.set_ron("big", &vec![7_u8; 2000]).unwrap();
    settle(&mut engine);
    engine.run_frames(3, 1.0 / 60.0);
    assert_eq!(*store.1.lock().unwrap(), 0);

    for n in [1_u32, 2] {
        saves.set_ron("slot", &n).unwrap();
        settle(&mut engine);
        engine.run_frames(3, 1.0 / 60.0);
    }
    assert_eq!(*store.1.lock().unwrap(), 1);
    assert!(info(&engine).eviction_protected);
    assert!(info(&engine).estimate.unwrap().used > 0);
}

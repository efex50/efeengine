//! `ScriptReloadPolicy::defer_init` (docs/IN_GAME_EDITOR.md): while the game is frozen in the
//! in-game editor's Edit / Pause mode, a hot-reloaded script or mod must compile and swap in
//! place WITHOUT running its `init` (which could spawn entities into the frozen world); the
//! pending `init` runs on the next frame after `defer_init` goes false. Headless, native only
//! (the reload is a watched file).

use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use efeengine_core::prelude::*;
use efeengine_core::scripting::ScriptReloadPolicy;
use efevm::{FuncType, FunctionBuilder, HostFn, HostOk, ModuleBuilder, ValType};

/// A module whose `init` calls `test.mark` once (and whose `frame` does nothing).
fn module_bytes() -> Vec<u8> {
    let mut mb = ModuleBuilder::new();
    let mark = mb.import("test", "mark", FuncType::new([], []));
    let mut init = FunctionBuilder::new(4);
    init.call(mark, 0);
    init.ret(0);
    let init_id = mb.add_func(FuncType::new([], []), init);
    mb.export_func("init", init_id);
    let mut frame = FunctionBuilder::new(2);
    frame.ret(0);
    let frame_id = mb.add_func(FuncType::new([ValType::F32], []), frame);
    mb.export_func("frame", frame_id);
    mb.finish().unwrap().encode()
}

/// An engine whose `test.mark` host function increments a per-test counter (so the two tests in
/// this file can run in parallel without sharing a counter).
fn engine() -> (Engine, Arc<AtomicI32>) {
    let marks = Arc::new(AtomicI32::new(0));
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.define_namespace("test", 1, "testgame", "t").unwrap();
    let mark = marks.clone();
    e.register_host_fn(HostFn::new("test", "mark").doc("Increment the mark counter."), move |_c, _a, _r| {
        mark.fetch_add(1, Ordering::SeqCst);
        Ok(HostOk::Continue)
    })
    .unwrap();
    (e, marks)
}

/// Rewrites a watched file with bytes it may already hold. Equal bytes written in the same
/// millisecond as the first write leave length and modification time unchanged, so the watcher
/// sees no change; the modification time is set explicitly to a later time.
fn rewrite(path: &std::path::Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    std::fs::File::options().write(true).open(path).unwrap().set_modified(later).unwrap();
}

/// `test` keeps the directory private to one test: they run in parallel in one process, and
/// their module ids are equal, so pid and id alone would make them share (and rewrite) one file.
fn watched(e: &mut Engine, id: efeengine_core::scripting::ModuleId, bytes: &[u8], test: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("efe_reload_policy_{}_{test}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("m.efvm");
    std::fs::write(&path, bytes).unwrap();
    e.watch_module(id, &path).unwrap();
    path
}

#[test]
fn a_watched_module_reloads_without_init_while_deferred_and_runs_it_on_play() {
    let (mut e, marks) = engine();
    let bytes = module_bytes();
    let id = e.load_module("m", &bytes).unwrap();
    assert_eq!(marks.load(Ordering::SeqCst), 1, "load_module runs init at once");

    let path = watched(&mut e, id, &bytes, "deferred");
    marks.store(0, Ordering::SeqCst);
    e.insert_resource(ScriptReloadPolicy { defer_init: true });
    // The first reload check runs on the first frame (the throttle starts at 0).
    e.run_frames(2, 1.0 / 60.0);

    // Modify the watched file and wait past the 0.25 s wall-clock throttle.
    rewrite(&path, &bytes);
    std::thread::sleep(std::time::Duration::from_millis(300));
    e.run_frames(2, 1.0 / 60.0);

    // The module swapped in, but its `init` did not run while deferred.
    assert_eq!(marks.load(Ordering::SeqCst), 0, "init is deferred while defer_init is true");
    assert!(e.scripting().is_loaded(id), "the reloaded module stays loaded");

    // Flipping defer_init runs the deferred init on the next frame.
    e.resources_mut().get_mut::<ScriptReloadPolicy>().unwrap().defer_init = false;
    e.run_frames(2, 1.0 / 60.0);
    assert_eq!(marks.load(Ordering::SeqCst), 1, "the deferred init runs on the next frame");

    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// Without `defer_init`, a reload runs `init` at once (the historical behaviour, unchanged).
#[test]
fn a_watched_module_reloads_and_runs_init_immediately_without_deferral() {
    let (mut e, marks) = engine();
    let bytes = module_bytes();
    let id = e.load_module("m", &bytes).unwrap();
    assert_eq!(marks.load(Ordering::SeqCst), 1);

    let path = watched(&mut e, id, &bytes, "immediate");
    marks.store(0, Ordering::SeqCst);
    e.run_frames(2, 1.0 / 60.0);
    rewrite(&path, &bytes);
    std::thread::sleep(std::time::Duration::from_millis(300));
    e.run_frames(2, 1.0 / 60.0);

    assert_eq!(marks.load(Ordering::SeqCst), 1, "without deferral the reload runs init at once");

    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

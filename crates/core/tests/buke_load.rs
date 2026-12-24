//! Loading Buke programs through the engine's load paths (B2): `LoadInput::Buke`, `Engine::load`
//! of a `.buke` file, hot reload with `watch_source`, mod folders with a Buke entry and the GC
//! roots that go with each of them (root maps after load and after every reload, `Script.state`).
//! Headless; the script cache has no disk layer.
#![cfg(all(feature = "buke", feature = "efa"))]

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use efeengine_core::cache::{CacheConfig, CacheDir};
use efeengine_core::efa::asm::MemSource;
use efeengine_core::mods::{Grant, LoadError, LoadInput, Loaded, ModRequest};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{JitConfig, LogLevel, ModuleId, ScriptBackend};

const DT: f64 = 1.0 / 60.0;

fn engine() -> Engine {
    let cfg = EngineConfig {
        fixed_dt: 1.0 / 60.0,
        script_cache: CacheConfig { disk: CacheDir::Off, ..Default::default() },
        ..EngineConfig::headless()
    };
    let mut e = Engine::with_config(cfg).expect("headless engine");
    e.scripting_mut().set_backend(ScriptBackend::Interpreter, JitConfig::default());
    e
}

fn lines(e: &Engine) -> Vec<(LogLevel, String)> {
    e.scripting().log_lines().map(|l| (l.level, l.text.clone())).collect()
}

fn infos(e: &Engine) -> Vec<String> {
    lines(e).into_iter().filter(|l| l.0 == LogLevel::Info).map(|l| l.1).collect()
}

fn errors(e: &Engine) -> Vec<String> {
    lines(e).into_iter().filter(|l| l.0 == LogLevel::Error).map(|l| l.1).collect()
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("efe_buke_load_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Writes `text` to `path` and moves its modification time `secs` into the future (the file
/// systems' timestamp granularity must not hide the edit).
fn write_newer(path: &std::path::Path, text: &str, secs: u64) {
    std::fs::write(path, text).unwrap();
    let f = std::fs::File::options().write(true).open(path).unwrap();
    f.set_modified(SystemTime::now() + Duration::from_secs(secs)).unwrap();
}

/// Allocates a lot every frame so the collector runs, and prints what a global list holds.
const CHURN: &str = "\
var keep: List[str] = []
func init():
    for i in 0..10:
        keep.push(\"k\" + str(i))
    print(\"init TAG\")
func frame(dt: float):
    var n := 0
    for i in 0..20000:
        var s := \"x\" + str(i)
        n += len(s)
    print(len(keep))
    print(keep[9])
";

fn churn(tag: &str) -> String {
    CHURN.replace("TAG", tag)
}

fn big_budget(e: &mut Engine, id: ModuleId) {
    e.scripting_mut().set_budget(id, 2_000_000_000).unwrap();
}

#[test]
fn load_input_buke_runs_init_and_frame_and_logs() {
    let mut e = engine();
    let files = MemSource::new().with(
        "main.buke",
        "var n := 0\nfunc init():\n    print(\"hello\")\nfunc frame(dt: float):\n    n += 1\n    print(n)\n",
    );
    let loaded = e.load_input(LoadInput::Buke { name: "game", files: &files, root: "main.buke" }).unwrap_or_else(|err| panic!("{err}"));
    let Loaded::Module(id) = loaded else { panic!("a game module, got {loaded:?}") };
    assert_eq!(e.scripting().module_id("game"), Some(id));
    // `init` ran at once
    assert_eq!(infos(&e), ["[game] hello"]);
    e.run_frames(3, DT);
    assert_eq!(infos(&e), ["[game] hello", "[game] 1", "[game] 2", "[game] 3"], "{:?}", lines(&e));
    assert_eq!(errors(&e), Vec::<String>::new());
}

#[test]
fn load_input_buke_reports_compile_errors_and_is_not_a_mod() {
    let mut e = engine();
    let bad = MemSource::new().with("main.buke", "var x: int = \"a\"\n");
    let err = e.load_input(LoadInput::Buke { name: "bad", files: &bad, root: "main.buke" }).unwrap_err();
    assert!(matches!(err, LoadError::Buke(_)), "{err}");
    assert!(err.to_string().contains("mismatched types"), "{err}");
    let missing = MemSource::new();
    assert!(matches!(e.load_input(LoadInput::Buke { name: "m", files: &missing, root: "nope.buke" }), Err(LoadError::Io(_))));

    // only mods reload through reload_mod_input
    let ok = MemSource::new().with("main.buke", "func init():\n    print(1)\n");
    let err = e.reload_mod_input(LoadInput::Buke { name: "game", files: &ok, root: "main.buke" }).unwrap_err();
    assert!(matches!(err, LoadError::NotAMod(_)), "{err}");
}

#[test]
fn load_input_buke_sets_the_gc_roots() {
    let mut e = engine();
    let files = MemSource::new().with("main.buke", &churn("a"));
    let id = e.load_input(LoadInput::Buke { name: "game", files: &files, root: "main.buke" }).unwrap().id();
    big_budget(&mut e, id);
    e.run_frames(3, DT);
    assert_eq!(errors(&e), Vec::<String>::new());
    let st = e.scripting().buke_stats(id).expect("a heap");
    assert!(st.collections > 0 && st.skipped_collections == 0, "{st:?}");
    assert!(infos(&e).iter().filter(|l| *l == "[game] k9").count() >= 3, "{:?}", infos(&e));
}

#[test]
fn compile_buke_is_cached_in_memory() {
    let mut e = engine();
    let api = e.api_index();
    let src = churn("c");
    let (m1, r1) = e.cache().compile_buke("game", &src, &api).unwrap_or_else(|err| panic!("{err}"));
    let (m2, r2) = e.cache().compile_buke("game", &src, &api).unwrap();
    assert_eq!(e.cache().stats().compiles, 1, "the second call is a hit");
    assert_eq!(m1.encode(), m2.encode());
    assert_eq!(r1.encode(), r2.encode());
    // another name or another text is another entry
    e.cache().compile_buke("other", &src, &api).unwrap();
    e.cache().compile_buke("game", &churn("d"), &api).unwrap();
    assert_eq!(e.cache().stats().compiles, 3);
}

#[test]
fn load_of_a_buke_file_and_hot_reload_with_watch_source() {
    let dir = temp_dir("watch");
    let path = dir.join("game.buke");
    std::fs::write(&path, churn("v1")).unwrap();
    let mut e = engine();
    // with_path_input: `.buke` extension, the module is named after the file stem
    let id = e.load(&path).unwrap_or_else(|err| panic!("{err}")).id();
    assert_eq!(e.scripting().module_id("game"), Some(id));
    big_budget(&mut e, id);
    e.watch_source(id, &path).unwrap();
    e.run_frames(5, DT);
    assert!(infos(&e).contains(&"[game] init v1".to_string()), "{:?}", infos(&e));
    assert_eq!(e.cache().stats().compiles, 1);

    write_newer(&path, &churn("v2"), 5);
    e.run_frames(40, DT);
    assert_eq!(errors(&e), Vec::<String>::new());
    assert!(infos(&e).contains(&"[game] init v2".to_string()), "init ran again: {:?}", infos(&e));
    assert_eq!(e.scripting().module_id("game"), Some(id), "same module id");
    assert_eq!(e.cache().stats().compiles, 2);
    // the new heap collects with the new root maps (set after reload_module)
    let st = e.scripting().buke_stats(id).expect("a heap");
    assert!(st.collections > 0 && st.skipped_collections == 0, "{st:?}");

    // a source that does not compile keeps the old version
    write_newer(&path, "var x: int = \"a\"\n", 10);
    e.run_frames(40, DT);
    assert!(lines(&e).iter().any(|l| l.0 == LogLevel::Error && l.1.contains("keeping the old version")), "{:?}", lines(&e));
    let st = e.scripting().buke_stats(id).expect("a heap");
    assert!(st.skipped_collections == 0, "the old root maps stayed: {st:?}");
    let before = infos(&e).len();
    e.run_frames(2, DT);
    assert!(infos(&e).len() > before, "the old version still runs");
    let _ = std::fs::remove_dir_all(dir);
}

fn mod_policy(e: &mut Engine) {
    // `print` is the `buke` namespace, which needs no grant; the budget covers the churn loop
    e.set_mod_policy(|_: &ModRequest<'_>| Ok(Grant { budget: 2_000_000_000, ..Default::default() }));
}

fn buke_mod(src: &str) -> MemSource {
    MemSource::new()
        .with("mod.toml", "[mod]\nid = \"hold\"\nversion = \"1.0.0\"\n\n[build]\nentry = \"src/main.buke\"\n")
        .with("src/main.buke", src)
}

#[test]
fn a_mod_folder_with_a_buke_entry_loads_and_keeps_its_roots() {
    let mut e = engine();
    mod_policy(&mut e);
    let files = buke_mod(&churn("m1"));
    let loaded = e.load_input(LoadInput::Folder { label: "hold", files: &files, assets: &[] }).unwrap_or_else(|err| panic!("{err}"));
    let Loaded::Package(id) = loaded else { panic!("a package, got {loaded:?}") };
    e.run_frames(4, DT);
    assert_eq!(errors(&e), Vec::<String>::new());
    let out = infos(&e);
    assert!(out.contains(&"[hold] init m1".to_string()), "{out:?}");
    // the global list survived the collections that the churn forced
    assert!(out.iter().filter(|l| *l == "[hold] 10").count() >= 3, "{out:?}");
    assert!(out.iter().filter(|l| *l == "[hold] k9").count() >= 3, "{out:?}");
    let st = e.scripting().buke_stats(id).expect("a heap");
    assert!(st.collections > 0 && st.skipped_collections == 0, "{st:?}");
    // the package retains the encoded roots (they are what a rollback loads again)
    assert!(e.package(id).is_some());

    // reload_mod (unload + load of the new version): the new module has its roots too
    let files2 = buke_mod(&churn("m2"));
    let r = e.reload_mod_input(LoadInput::Folder { label: "hold", files: &files2, assets: &[] }).unwrap_or_else(|err| panic!("{err}"));
    let id2 = r.id();
    e.run_frames(4, DT);
    assert_eq!(errors(&e), Vec::<String>::new());
    assert!(infos(&e).contains(&"[hold] init m2".to_string()), "{:?}", infos(&e));
    let st = e.scripting().buke_stats(id2).expect("a heap");
    assert!(st.collections > 0 && st.skipped_collections == 0, "{st:?}");
}

/// NOTE (B2, adjust with the `@script class` syntax): `Holder` is exported as `Holder:
/// (i64, f32, i64) -> i64`; state 0 creates the instance and calls `ready`, later calls call
/// `update`. The module's `frame` forces a collection while the instance is referenced by
/// nothing but `Script.state`, so `update` only works if that state is a GC root.
#[test]
fn script_state_is_a_gc_root() {
    let mut e = engine();
    let src = "\
from engine import world, script, Transform
var ent: Entity
var step := 0

@script
class Holder:
    var items: List = []

    func ready(e: Entity):
        for i in 0..5:
            self.items.push(\"item\" + str(i))

    func update(e: Entity, dt: float):
        print(len(self.items))
        print(self.items[4])

func init():
    ent = world.spawn()
    world.insert(ent, Transform())

func frame(dt: float):
    step += 1
    var junk := \"a\" + \"b\"
    gc_collect()
    if step == 2:
        print(script.attach(ent, \"Holder\"))
";
    let id = e.scripting_mut().load_buke("game", src).unwrap_or_else(|err| panic!("{err}"));
    e.run_frames(8, DT);
    assert_eq!(errors(&e), Vec::<String>::new(), "{:?}", lines(&e));
    let out = infos(&e);
    assert_eq!(out[0], "[game] 0", "attach result: {out:?}");
    let fives = out.iter().filter(|l| *l == "[game] 5").count();
    let item4 = out.iter().filter(|l| *l == "[game] item4").count();
    assert!(fives >= 3 && fives == item4, "the instance survived every collection: {out:?}");
    let st = e.scripting().buke_stats(id).expect("a heap");
    assert!(st.collections >= 7 && st.skipped_collections == 0, "{st:?}");
}

// ---- @component, @event and @provide across mods --------------------------------------------

const LIB_TOML: &str = "\
[mod]
id = \"lib\"
version = \"1.0.0\"

[permissions]
namespaces = [\"engine.world\", \"engine.events\"]

[build]
entry = \"src/main.buke\"
";

const LIB_MAIN: &str = "\
from engine import world, events

@component
class Score:
    n: i32

@event
class Opened:
    holder: Entity
    n: i32

var total := 0
var sent := false

func frame(dt: float):
    if not sent:
        sent = true
        var e := world.spawn()
        world.insert(e, Score(n = 7))
        events.send(Opened(holder = e, n = 41))

@provide
func add(value: i32, who: str) -> int:
    \"\"\"Add to the total.\"\"\"
    total += value
    print(who + \" added \" + str(value))
    return total
";

const APP_TOML: &str = "\
[mod]
id = \"app\"
version = \"1.0.0\"

[dependencies]
lib = \"^1\"

[permissions]
namespaces = [\"engine.world\", \"engine.events\"]

[build]
entry = \"src/main.buke\"
";

const APP_MAIN: &str = "\
from engine import world, events
from lib import add, Score, Opened

func frame(dt: float):
    for ev in events.read(Opened):
        var s := world.get(ev.holder, Score)
        if s != null:
            print(\"score \" + str(s.n))
        print(\"total \" + str(add(ev.n, \"app\")))
        print(\"total \" + str(add(1, \"app\")))
";

fn two_mods() -> [MemSource; 2] {
    [(LIB_TOML, LIB_MAIN), (APP_TOML, APP_MAIN)].map(|(toml, main)| MemSource::new().with("mod.toml", toml).with("src/main.buke", main))
}

fn check_two_mods(mut e: Engine) {
    e.run_frames(5, DT);
    assert_eq!(errors(&e), Vec::<String>::new(), "{:?}", lines(&e));
    // per module: lines of different modules are not ordered by call time
    let of = |m: &str| infos(&e).into_iter().filter(|l| l.starts_with(m)).collect::<Vec<_>>();
    assert_eq!(of("[app]"), ["[app] score 7", "[app] total 41", "[app] total 42"], "{:?}", lines(&e));
    assert_eq!(of("[lib]"), ["[lib] app added 41", "[lib] app added 1"], "{:?}", lines(&e));
}

fn grant_requested(e: &mut Engine) {
    e.set_mod_policy(|r: &ModRequest<'_>| {
        Ok(Grant { namespaces: r.manifest.permissions.namespaces.clone(), budget: 50_000_000, ..Default::default() })
    });
}

#[test]
fn buke_mod_folders_share_components_events_and_provides() {
    let mut e = engine();
    grant_requested(&mut e);
    let [lib, app] = two_mods();
    for (label, files) in [("lib", &lib), ("app", &app)] {
        e.load_input(LoadInput::Folder { label, files, assets: &[] }).unwrap_or_else(|err| panic!("{label}: {err}"));
    }
    check_two_mods(e);
}

#[test]
fn packed_buke_mods_share_components_events_and_provides() {
    use efeengine_core::efa::mod_folder::{BuildLimits, build_mod};
    use efeengine_core::efemod::{Package, ReadLimits, api_fragment};
    use efeengine_core::efevm::ApiIndex;

    // packed against the game's index plus the fragment of the dependency, as `efescript pack` does
    let game = engine().api_index();
    let mut indices: Vec<ApiIndex> = vec![game];
    let mut packages = Vec::new();
    for files in two_mods() {
        let merged = ApiIndex::merge(&indices.iter().collect::<Vec<_>>()).expect("merge");
        let built = build_mod(&files, Some(&merged), &[], &BuildLimits::default()).unwrap_or_else(|err| panic!("{err}"));
        let bytes =
            Package::write_with_roots(&built.manifest, &built.module.encode(), built.roots.as_deref(), &built.assets).expect("write");
        let pkg = Package::read(&bytes, &ReadLimits::default()).expect("read back");
        assert!(pkg.roots.is_some());
        indices.push(api_fragment(&pkg.manifest, &pkg.module).expect("fragment"));
        packages.push(bytes);
    }

    let mut e = engine();
    grant_requested(&mut e);
    for (label, bytes) in ["lib", "app"].into_iter().zip(&packages) {
        e.load_input(LoadInput::Package { label, bytes }).unwrap_or_else(|err| panic!("{err}"));
    }
    check_two_mods(e);
}

#[test]
fn a_buke_component_may_not_repeat_one_of_mod_toml() {
    let mut e = engine();
    grant_requested(&mut e);
    let toml = format!("{LIB_TOML}\n[[meta.component]]\nname = \"Score\"\nfields = [{{ name = \"n\", type = \"i32\" }}]\n");
    let files = MemSource::new().with("mod.toml", &toml).with("src/main.buke", LIB_MAIN);
    let err = e.load_input(LoadInput::Folder { label: "lib", files: &files, assets: &[] }).unwrap_err();
    assert!(err.to_string().contains("`Score` is declared twice"), "{err}");
}

#[test]
fn compile_buke_with_keeps_the_components_on_a_cache_hit() {
    let mut e = engine();
    let api = e.api_index();
    let first = e.cache().compile_buke_with("lib", LIB_MAIN, &api, Some("lib")).unwrap_or_else(|err| panic!("{err}"));
    let hit = e.cache().compile_buke_with("lib", LIB_MAIN, &api, Some("lib")).unwrap();
    assert_eq!(e.cache().stats().compiles, 1);
    assert_eq!(first.components, hit.components);
    assert_eq!(hit.components.len(), 1);
    // the mod id is part of the key
    assert!(e.cache().compile_buke("lib", LIB_MAIN, &api).is_err());
}

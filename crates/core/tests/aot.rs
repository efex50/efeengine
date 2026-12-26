//! Ahead-of-time code in the engine (feature `aot`): which modules run it, what falls back and
//! who is never allowed to. The artifacts are made at run time by `efevm-aot-harness`; a table
//! linked by a build script is exercised by `examples/aot_demo`.
#![cfg(all(feature = "aot", target_os = "linux", target_arch = "x86_64"))]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use efeengine_core::cache::{CacheConfig, CacheDir};
use efeengine_core::efa::asm::{AsmOptions, MemSource};
use efeengine_core::efemod::{Manifest, Package};
use efeengine_core::efevm::{ApiType, HostFn, HostOk, Module};
use efeengine_core::efevm_jit::AotModule;
use efeengine_core::mods::{Grant, ModBody, ModItem, ModRequest, ModSource};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{JitConfig, ModuleId, ScriptBackend};
use efevm_aot_harness::{Tamper, aot_module, tampered_aot_module};

type Reports = Arc<Mutex<Vec<i64>>>;

fn temp(name: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!("efe-aot-it-{}-{name}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn engine() -> (Engine, Reports) {
    let cfg = EngineConfig {
        fixed_dt: 1.0 / 60.0,
        script_cache: CacheConfig { disk: CacheDir::Off, ..Default::default() },
        ..EngineConfig::headless()
    };
    let mut e = Engine::with_config(cfg).expect("headless engine");
    e.define_namespace("test", 1, "testgame", "Helpers of the test game.").unwrap();
    let got: Reports = Arc::new(Mutex::new(Vec::new()));
    let g = got.clone();
    e.register_host_fn(HostFn::new("test", "report").doc("Record `v`.").param("v", ApiType::I64), move |_c, a, _r| {
        g.lock().unwrap().push(a.i64(0)?);
        Ok(HostOk::Continue)
    })
    .unwrap();
    (e, got)
}

/// `init` reports `n`, `frame` reports `n + 1000`.
fn script(n: i64) -> String {
    format!(
        "import test.report\n\
         export fn init() {{\n    reg x\n    const.i64 x, {n}\n    call test.report(x)\n    ret\n}}\n\
         export fn frame(dt: f32) {{\n    reg x\n    const.i64 x, {}\n    call test.report(x)\n    ret\n}}\n",
        n + 1000
    )
}

/// What a build script would do: compile the game's source once.
fn compiled(e: &mut Engine, n: i64) -> (Module, Vec<u8>) {
    let index = e.scripting().registry().index();
    let files = MemSource::new().with("g.efa", &script(n));
    e.cache().compile("aot-test", "g.efa", &files, &index, &AsmOptions::default()).expect("compile")
}

fn table(name: &'static str, module: &Module) -> &'static [AotModule] {
    std::slice::from_ref(aot_module(name, module).expect("aot"))
}

fn take(got: &Reports) -> Vec<i64> {
    std::mem::take(&mut *got.lock().unwrap())
}

fn aot_warnings(e: &Engine) -> Vec<String> {
    e.scripting().log_lines().filter(|l| l.text.contains("ahead-of-time")).map(|l| l.text.clone()).collect()
}

#[test]
fn a_registered_module_runs_its_aot_code_without_compiling() {
    let (mut e, got) = engine();
    let (module, bytes) = compiled(&mut e, 7);
    // registered before the load, and after it
    let (mut late, late_got) = engine();
    let early = e.load_module("late", &bytes).unwrap();
    assert!(!e.scripting().runs_on_aot(early), "nothing registered yet");
    e.unload_module(early).unwrap();
    take(&got);
    let late_id = late.load_module("g", &bytes).unwrap();
    late.scripting_mut().register_aot(table("g", &module));
    assert!(late.scripting().runs_on_aot(late_id));
    late.run_frames(2, 1.0 / 60.0);
    assert_eq!(take(&late_got), [7, 1007, 1007]);

    e.scripting_mut().register_aot(table("g", &module));
    let compiles = e.scripting().stats().code.compiles;
    let id = e.load_module("g", &bytes).unwrap();
    assert!(e.scripting().runs_on_aot(id) && e.scripting().runs_on_jit(id));
    e.run_frames(2, 1.0 / 60.0);
    assert_eq!(take(&got), [7, 1007, 1007]);
    assert_eq!(e.scripting().stats().code.compiles, compiles, "nothing was compiled for it");
    assert!(aot_warnings(&e).is_empty());

    // the interpreter choice ignores the artifact, and switching back uses it again
    e.scripting_mut().set_backend(ScriptBackend::Interpreter, JitConfig::default());
    assert!(!e.scripting().runs_on_jit(id) && !e.scripting().runs_on_aot(id));
    e.scripting_mut().set_backend(ScriptBackend::Auto, JitConfig::default());
    assert!(e.scripting().runs_on_aot(id));
}

fn assert_falls_back(e: &mut Engine, got: &Reports, id: ModuleId, why: &str) {
    assert!(!e.scripting().runs_on_aot(id), "{why}");
    assert!(e.scripting().runs_on_jit(id), "{why}: the JIT takes over");
    e.run_frames(1, 1.0 / 60.0);
    assert!(!take(got).is_empty(), "{why}: the module still runs");
    let lines = aot_warnings(e);
    assert_eq!(lines.len(), 1, "{why}: {lines:?}");
    assert!(lines[0].contains(why), "{}", lines[0]);
}

#[test]
fn other_bytes_fall_back_with_one_line() {
    let (mut e, got) = engine();
    let (old, _) = compiled(&mut e, 1);
    let (_, new) = compiled(&mut e, 2);
    e.scripting_mut().register_aot(table("g", &old));
    let id = e.load_module("g", &new).unwrap();
    // re-attaching does not log again
    e.scripting_mut().set_backend(ScriptBackend::Auto, JitConfig::default());
    assert_falls_back(&mut e, &got, id, "bytes differ");
}

#[test]
fn an_artifact_for_another_runtime_is_refused_with_one_line() {
    for (what, why) in [
        (Tamper::Abi, "helper ABI"),
        (Tamper::HelperTable, "helper table"),
        (Tamper::CpuFeature, "no-such-feature"),
        (Tamper::Functions, "function count"),
    ] {
        let (mut e, got) = engine();
        let (module, bytes) = compiled(&mut e, 3);
        e.scripting_mut().register_aot(std::slice::from_ref(tampered_aot_module("g", &module, what)));
        let id = e.load_module("g", &bytes).unwrap();
        assert_falls_back(&mut e, &got, id, why);
    }
}

fn policy(jit: bool) -> impl FnMut(&ModRequest<'_>) -> Result<Grant, String> {
    move |_r: &ModRequest<'_>| Ok(Grant { namespaces: vec!["test".into()], jit, ..Grant::default() })
}

/// One `.efmod` holding `module`, as the player or the game provides it. It also carries a
/// file that looks like native code, which nothing reads.
struct One {
    bytes: Vec<u8>,
    user_provided: bool,
}

impl ModSource for One {
    fn list(&mut self) -> Vec<ModItem> {
        vec![ModItem { label: "one".into(), body: ModBody::Package(self.bytes.clone()), user_provided: self.user_provided }]
    }
}

fn package(id: &str, module: &[u8]) -> Vec<u8> {
    let mut manifest = Manifest::new(id, "1.0.0".parse().unwrap());
    manifest.permissions.namespaces = vec!["test".into()];
    let assets = BTreeMap::from([("native/module.so".to_string(), b"\x7fELF not code".to_vec())]);
    Package::write(&manifest, module, &assets).expect("package")
}

#[test]
fn only_a_shipped_mod_with_the_jit_grant_runs_aot_code() {
    for (user_provided, granted) in [(false, true), (false, false), (true, true), (true, false)] {
        let (mut e, got) = engine();
        let (module, bytes) = compiled(&mut e, 4);
        e.scripting_mut().register_aot(table("m", &module));
        e.set_mod_policy(policy(granted));
        e.add_mod_source(One { bytes: package("m", &bytes), user_provided });
        let report = e.load_mods();
        let id = e.scripting().module_id("m").unwrap_or_else(|| panic!("{report:?}"));
        let native = granted && !user_provided;
        assert_eq!(e.scripting().runs_on_aot(id), native, "user_provided={user_provided} granted={granted}");
        assert_eq!(e.scripting().runs_on_jit(id), native);
        e.run_frames(1, 1.0 / 60.0);
        assert_eq!(take(&got), [4, 1004]);
        // registering later does not reach a module that may not run natively either
        e.scripting_mut().register_aot(table("m", &module));
        assert_eq!(e.scripting().runs_on_aot(id), native);
    }
}

#[test]
fn a_hot_reloaded_module_leaves_the_aot_code() {
    let (mut e, got) = engine();
    let (module, bytes) = compiled(&mut e, 5);
    e.scripting_mut().register_aot(table("g", &module));
    let id = e.load_module("g", &bytes).unwrap();
    assert!(e.scripting().runs_on_aot(id));
    let dir = temp("reload");
    let file = dir.join("g.efa");
    std::fs::write(&file, script(5)).unwrap();
    e.watch_source(id, &file).unwrap();
    std::fs::write(&file, script(6)).unwrap();
    let f = std::fs::File::options().write(true).open(&file).unwrap();
    f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(10)).unwrap();
    take(&got);
    e.run_frames(30, 1.0 / 60.0);
    let seen = take(&got);
    assert!(seen.contains(&6) && seen.contains(&1006), "the new version runs: {seen:?}");
    assert!(!seen[seen.iter().position(|v| *v == 6).unwrap()..].contains(&1005), "the old code is gone");
    assert!(!e.scripting().runs_on_aot(id));
    assert!(e.scripting().runs_on_jit(id));
    assert_eq!(aot_warnings(&e).len(), 1, "{:?}", aot_warnings(&e));
    let _ = std::fs::remove_dir_all(dir);
}

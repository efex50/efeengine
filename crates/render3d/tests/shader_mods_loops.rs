//! End-to-end headless tests for the `shader.loops` permission in `shader-mods`.
#![cfg(all(feature = "shader-mods", not(target_arch = "wasm32")))]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use efeengine_core::efemod::{Manifest, Package, ShaderPermissions};
use efeengine_core::efevm::api::json;
use efeengine_core::efevm::{ApiType, FuncType, FunctionBuilder, HostFn, HostOk, Module, ModuleBuilder, Op};
use efeengine_core::glam::Vec3;
use efeengine_core::log::{LogMsg, Logger, set_global_logger};
use efeengine_core::mods::{Grant, LoadInput, ModBody, ModItem, ModRequest, ModSource};
use efeengine_core::prelude::*;
use efeengine_core::render::RenderFrame;
use efeengine_render3d::contract::Scene3DFrame;
use efeengine_render3d::{Render3DPlugin, ShaderRegistry, ShaderStatus};

const DT: f64 = 1.0 / 60.0;

const LOOP_EFFECT_WGSL: &str = r"
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    var acc = 0.0;
    for (var i = 0; i < 4; i++) {
        acc += 0.25;
    }
    return vec4<f32>(0.0, acc, 0.0, 1.0);
}
";

const DEAD_HELPER_LOOP_WGSL: &str = r"
fn unused() -> f32 {
    var i = 0;
    loop {
        i++;
        if (i > 1) { break; }
    }
    return f32(i);
}
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return vec4<f32>(1.0);
}
";

const PLAIN_EFFECT_WGSL: &str = r"
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return vec4<f32>(1.0);
}
";

const FX_META: &str = r#"{"shader":[{"abi":1,"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main"}]}"#;

static WARNS: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();

struct CaptureLogger(Arc<Mutex<Vec<String>>>);

impl Logger for CaptureLogger {
    fn logger_name(&self) -> &str {
        "shader_mods_loops_test"
    }
    fn info(&mut self, _: &str) {}
    fn warn(&mut self, msg: &str) {
        self.0.lock().unwrap().push(msg.to_owned());
    }
    fn error(&mut self, _: &str) {}
    fn alert(&mut self, _: &str) {}
    fn log(&mut self, log: &LogMsg) {
        if let LogMsg::Warn(msg) = log {
            self.0.lock().unwrap().push(msg.clone());
        }
    }
}

fn captured_warns() -> &'static Arc<Mutex<Vec<String>>> {
    WARNS.get_or_init(|| {
        let vec = Arc::new(Mutex::new(Vec::new()));
        set_global_logger(Box::new(CaptureLogger(Arc::clone(&vec))));
        vec
    })
}

fn wait_for_warn_count(needle: &str, expected: usize) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        let matched: Vec<String> = captured_warns().lock().unwrap().iter().filter(|l| l.contains(needle)).cloned().collect();
        if matched.len() >= expected || Instant::now() >= deadline {
            return matched;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

type Reports = Arc<Mutex<Vec<i64>>>;

fn engine(grant_shader: ShaderPermissions) -> (Engine, Reports) {
    let _ = captured_warns();
    let mut e = Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).unwrap();
    e.add_plugin(Render3DPlugin::default()).unwrap();
    e.define_namespace("test", 1, "testgame", "Test reporting helpers.").unwrap();
    let reports: Reports = Arc::new(Mutex::new(Vec::new()));
    let r = Arc::clone(&reports);
    e.register_host_fn(HostFn::new("test", "report").doc("Record status.").param("val", ApiType::I64), move |_c, a, _r| {
        r.lock().unwrap().push(a.i64(0)?);
        Ok(HostOk::Continue)
    })
    .unwrap();
    e.set_mod_policy(move |_req: &ModRequest<'_>| Ok(Grant { namespaces: vec!["test".into()], shader: grant_shader, ..Grant::default() }));
    e.world_mut().spawn((Camera::perspective_3d(), Transform3D::from_position(Vec3::new(0.0, 0.0, 5.0))));
    (e, reports)
}

fn import(mb: &mut ModuleBuilder, e: &Engine, ns: &str, name: &str) -> u32 {
    let idx = e.api_index();
    let f = idx.function(ns, name).unwrap_or_else(|| panic!("missing {ns}.{name}"));
    mb.import(ns, name, f.func_type())
}

fn enable_fx_mod(e: &Engine) -> Module {
    let mut mb = ModuleBuilder::new();
    let en = import(&mut mb, e, "engine.shader", "enable");
    let rep = import(&mut mb, e, "test", "report");
    mb.memory(1, None);
    mb.data(100, b"fx");
    let mut f = FunctionBuilder::new(16);
    f.const_i64(10, 100);
    f.const_i64(11, 2);
    f.call(en, 10);
    f.op2(Op::I64ExtendI32S, 12, 10);
    f.call(rep, 12);
    f.ret(0);
    let init = mb.add_func(FuncType::new([], []), f);
    mb.export_func("init", init);
    mb.finish().unwrap()
}

fn pack(id: &str, version: &str, shader: ShaderPermissions, module: &Module, wgsl: &str) -> Vec<u8> {
    let mut m = Manifest::new(id, version.parse().unwrap());
    m.permissions.shader = shader;
    m.permissions.namespaces = vec!["test".into(), "engine.shader".into()];
    m.meta = Some(json::parse(FX_META).unwrap());
    let mut assets = BTreeMap::new();
    assets.insert("shaders/fx.wgsl".to_string(), wgsl.as_bytes().to_vec());
    Package::write(&m, &module.encode(), &assets).unwrap()
}

fn effect_count(e: &Engine) -> usize {
    e.resources().get::<RenderFrame>().unwrap().d3.data::<Scene3DFrame>().expect("Scene3DFrame").shaders.effects.len()
}

struct MutableSource {
    bytes: Arc<Mutex<Vec<u8>>>,
    dirty: Arc<AtomicBool>,
}

impl ModSource for MutableSource {
    fn list(&mut self) -> Vec<ModItem> {
        vec![ModItem {
            label: "loop_reload.efmod".into(),
            body: ModBody::Package(self.bytes.lock().unwrap().clone()),
            user_provided: false,
        }]
    }
    fn changed(&mut self) -> Vec<String> {
        if self.dirty.swap(false, Ordering::SeqCst) { vec!["loop_reload.efmod".into()] } else { Vec::new() }
    }
}

#[test]
fn loop_shader_denied_without_grant_and_pending_with_grant() {
    let frag = ShaderPermissions { fragment: true, ..Default::default() };
    let frag_loops = ShaderPermissions { fragment: true, loops: true, ..Default::default() };

    // Loop + fragment only -> loads, Denied, single report naming shader.loops only, no pipeline.
    for (mod_id, wgsl) in [("loop_no_grant", LOOP_EFFECT_WGSL), ("dead_loop_no_grant", DEAD_HELPER_LOOP_WGSL)] {
        let (mut e, reports) = engine(frag);
        let pkg = pack(mod_id, "1.0.0", frag_loops, &enable_fx_mod(&e), wgsl);
        e.load_input(LoadInput::Package { label: "l.efmod", bytes: &pkg }).unwrap();
        assert_eq!(*reports.lock().unwrap(), vec![ShaderStatus::Denied as i64], "{mod_id}");
        e.run_frames(1, DT);
        assert!(e.resources().get::<ShaderRegistry>().unwrap().drain_reports().is_empty());
        assert_eq!(effect_count(&e), 0, "{mod_id}");
        let warns = wait_for_warn_count(mod_id, 1);
        assert_eq!(warns.len(), 1, "{mod_id}: {warns:?}");
        assert!(warns[0].contains("shader.loops"), "{}", warns[0]);
        assert!(!warns[0].contains("shader.fragment"), "{}", warns[0]);
    }

    // Loop + neither fragment nor loops -> single line naming both shader.fragment and shader.loops.
    let (mut e, reports) = engine(ShaderPermissions::default());
    let pkg = pack("loop_miss_both", "1.0.0", frag_loops, &enable_fx_mod(&e), LOOP_EFFECT_WGSL);
    e.load_input(LoadInput::Package { label: "b.efmod", bytes: &pkg }).unwrap();
    assert_eq!(*reports.lock().unwrap(), vec![ShaderStatus::Denied as i64]);
    e.run_frames(1, DT);
    assert_eq!(effect_count(&e), 0);
    let warns = wait_for_warn_count("loop_miss_both", 1);
    assert_eq!(warns.len(), 1, "{warns:?}");
    assert!(warns[0].contains("shader.fragment") && warns[0].contains("shader.loops"), "{}", warns[0]);

    // Loop + fragment + loops grant -> Pending headless.
    let (mut e, reports) = engine(frag_loops);
    let pkg = pack("loop_granted", "1.0.0", frag_loops, &enable_fx_mod(&e), LOOP_EFFECT_WGSL);
    e.load_input(LoadInput::Package { label: "g.efmod", bytes: &pkg }).unwrap();
    assert_eq!(*reports.lock().unwrap(), vec![ShaderStatus::Pending as i64]);
    e.run_frames(1, DT);
    assert_eq!(effect_count(&e), 1);

    // Loop-free shader does not need loops.
    let (mut e, reports) = engine(frag);
    let pkg = pack("plain_no_loops", "1.0.0", frag, &enable_fx_mod(&e), PLAIN_EFFECT_WGSL);
    e.load_input(LoadInput::Package { label: "p.efmod", bytes: &pkg }).unwrap();
    assert_eq!(*reports.lock().unwrap(), vec![ShaderStatus::Pending as i64]);
    e.run_frames(1, DT);
    assert_eq!(effect_count(&e), 1);
}

#[test]
fn reload_with_reduced_loops_grant_denies() {
    let frag = ShaderPermissions { fragment: true, ..Default::default() };
    let frag_loops = ShaderPermissions { fragment: true, loops: true, ..Default::default() };
    let (mut e, reports) = engine(frag_loops);
    let policy_grant = Arc::new(Mutex::new(frag_loops));
    let pg = Arc::clone(&policy_grant);
    e.set_mod_policy(move |_req: &ModRequest<'_>| {
        Ok(Grant { namespaces: vec!["test".into()], shader: *pg.lock().unwrap(), ..Grant::default() })
    });

    let probe = enable_fx_mod(&e);
    let v1 = pack("loop_reload", "1.0.0", frag_loops, &probe, LOOP_EFFECT_WGSL);
    let v2 = pack("loop_reload", "1.1.0", frag_loops, &probe, LOOP_EFFECT_WGSL);
    let src_bytes = Arc::new(Mutex::new(v1));
    let src_dirty = Arc::new(AtomicBool::new(false));
    e.add_mod_source(MutableSource { bytes: Arc::clone(&src_bytes), dirty: Arc::clone(&src_dirty) });
    assert_eq!(e.load_mods().loaded.len(), 1);
    assert_eq!(*reports.lock().unwrap(), vec![ShaderStatus::Pending as i64]);
    e.run_frames(1, DT);
    assert_eq!(effect_count(&e), 1);

    reports.lock().unwrap().clear();
    *policy_grant.lock().unwrap() = frag;
    *src_bytes.lock().unwrap() = v2;
    src_dirty.store(true, Ordering::SeqCst);
    e.run_frames(2, 0.3);
    assert_eq!(*reports.lock().unwrap(), vec![ShaderStatus::Denied as i64]);
    assert_eq!(effect_count(&e), 0);
    let warns = wait_for_warn_count("loop_reload", 1);
    assert_eq!(warns.len(), 1, "{warns:?}");
    assert!(warns[0].contains("shader.loops"), "{}", warns[0]);
}

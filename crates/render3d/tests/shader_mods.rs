//! End-to-end headless tests for `shader-mods`: `ShaderAssetHandler`, `[[meta.shader]]`,
//! `engine.shader` v1 host functions, denial warnings, fallback materials, unload and reload.
#![cfg(all(feature = "shader-mods", not(target_arch = "wasm32")))]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use efeengine_core::efemod::{Manifest, Package, ShaderPermissions};
use efeengine_core::efevm::api::json::{self, Value};
use efeengine_core::efevm::{ApiType, FuncType, FunctionBuilder, HostFn, HostOk, Module, ModuleBuilder, Op, ValType};
use efeengine_core::glam::Vec3;
use efeengine_core::log::{LogMsg, Logger, set_global_logger};
use efeengine_core::mods::{Grant, LoadError, LoadInput, ModBody, ModError, ModItem, ModRequest, ModSource};
use efeengine_core::prelude::*;
use efeengine_core::render::RenderFrame;
use efeengine_render3d::contract::Scene3DFrame;
use efeengine_render3d::{Assets3D, Render3DPlugin, ShaderRegistry, ShaderStatus};

const DT: f64 = 1.0 / 60.0;

const EFFECT_WGSL: &str = r"
struct Params { slots: array<vec4<f32>, 16> }
@group(1) @binding(3) var<uniform> params: Params;
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return params.slots[0];
}
";

const MATERIAL_HEADER: &str = r"
struct Light { position_kind: vec4<f32>, direction_range: vec4<f32>, color_intensity: vec4<f32> }
struct View {
    view_projection: mat4x4<f32>,
    view: mat4x4<f32>,
    eye_exposure: vec4<f32>,
    ambient: vec4<f32>,
    counts: vec4<u32>,
    lights: array<Light, 16>,
    sky: vec4<f32>,
}
struct Params { slots: array<vec4<f32>, 16> }
@group(0) @binding(0) var<uniform> view: View;
@group(2) @binding(0) var<uniform> params: Params;
struct VertexIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tangent: vec4<f32>,
    @location(4) model0: vec4<f32>,
    @location(5) model1: vec4<f32>,
    @location(6) model2: vec4<f32>,
    @location(7) model3: vec4<f32>,
    @location(8) normal0: vec4<f32>,
    @location(9) normal1: vec4<f32>,
    @location(10) normal2: vec4<f32>,
}
struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv: vec2<f32>,
}
";

fn material_fs_wgsl() -> String {
    format!(
        "{MATERIAL_HEADER}
        @fragment
        fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {{
            return vec4<f32>(in.uv, params.slots[0].xy);
        }}"
    )
}

fn material_vs_fs_wgsl() -> String {
    format!(
        "{MATERIAL_HEADER}
        @vertex
        fn vs_main(in: VertexIn) -> VertexOut {{
            var out: VertexOut;
            let p = vec4<f32>(in.position, 1.0);
            out.position = view.view_projection * p;
            out.world = in.position;
            out.normal = in.normal;
            out.tangent = in.tangent;
            out.uv = in.uv;
            return out;
        }}
        @fragment
        fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {{
            return vec4<f32>(in.uv, params.slots[0].xy);
        }}"
    )
}

const COMPUTE_WGSL: &str = r"
@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) id: vec3<u32>) {
    _ = id;
}
";

static WARNS: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();

struct CaptureLogger(Arc<Mutex<Vec<String>>>);

impl Logger for CaptureLogger {
    fn logger_name(&self) -> &str {
        "shader_mods_test"
    }
    fn info(&mut self, _log: &str) {}
    fn warn(&mut self, log: &str) {
        self.0.lock().unwrap().push(log.to_owned());
    }
    fn error(&mut self, _log: &str) {}
    fn alert(&mut self, _log: &str) {}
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

fn warns_matching(needle: &str) -> Vec<String> {
    captured_warns().lock().unwrap().iter().filter(|l| l.contains(needle)).cloned().collect()
}

fn wait_for_warn_count(needle: &str, expected: usize) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        let matched = warns_matching(needle);
        if matched.len() >= expected || Instant::now() >= deadline {
            return matched;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

type Reports = Arc<Mutex<Vec<(i64, i64)>>>;

fn engine(grant_shader: ShaderPermissions) -> (Engine, Reports) {
    let _ = captured_warns();
    let mut e = Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).unwrap();
    e.add_plugin(Render3DPlugin::default()).unwrap();
    e.define_namespace("test", 1, "testgame", "Test reporting helpers.").unwrap();
    let reports: Reports = Arc::new(Mutex::new(Vec::new()));
    let r = Arc::clone(&reports);
    e.register_host_fn(
        HostFn::new("test", "report").doc("Record (tag, value).").param("tag", ApiType::I64).param("val", ApiType::I64),
        move |_c, a, _r| {
            r.lock().unwrap().push((a.i64(0)?, a.i64(1)?));
            Ok(HostOk::Continue)
        },
    )
    .unwrap();
    e.set_mod_policy(move |_req: &ModRequest<'_>| Ok(Grant { namespaces: vec!["test".into()], shader: grant_shader, ..Grant::default() }));
    e.world_mut().spawn((Camera::perspective_3d(), Transform3D::from_position(Vec3::new(0.0, 0.0, 5.0))));
    (e, reports)
}

fn reported(reports: &Reports, tag: i64) -> Vec<i64> {
    reports.lock().unwrap().iter().filter(|(t, _)| *t == tag).map(|(_, v)| *v).collect()
}

fn clear_reports(reports: &Reports) {
    reports.lock().unwrap().clear();
}

fn meta_json(raw: &str) -> Value {
    json::parse(raw).unwrap_or_else(|e| panic!("invalid test meta JSON `{raw}`: {e}"))
}

fn pack(
    id: &str,
    version: &str,
    shader_perms: ShaderPermissions,
    meta: Option<&str>,
    module: &Module,
    assets: &[(&str, &[u8])],
) -> Vec<u8> {
    let mut m = Manifest::new(id, version.parse().unwrap());
    m.permissions.shader = shader_perms;
    m.permissions.namespaces = vec!["test".into(), "engine.shader".into()];
    m.meta = meta.map(meta_json);
    let map: BTreeMap<String, Vec<u8>> = assets.iter().map(|(k, v)| ((*k).to_string(), v.to_vec())).collect();
    Package::write(&m, &module.encode(), &map).unwrap()
}

fn empty_mod() -> Module {
    ModuleBuilder::new().finish().unwrap()
}

fn import(mb: &mut ModuleBuilder, e: &Engine, ns: &str, name: &str) -> u32 {
    let idx = e.api_index();
    let f = idx.function(ns, name).unwrap_or_else(|| panic!("missing {ns}.{name}"));
    mb.import(ns, name, f.func_type())
}

fn report_i32(f: &mut FunctionBuilder, report: u32, tag: i64, val_reg: u16) {
    f.const_i64(20, tag);
    f.op2(Op::I64ExtendI32S, 21, val_reg);
    f.call(report, 20);
}

fn report_i64(f: &mut FunctionBuilder, report: u32, tag: i64, val_reg: u16) {
    f.const_i64(20, tag);
    f.mov(21, val_reg);
    f.call(report, 20);
}

fn call_str_i32(f: &mut FunctionBuilder, func: u32, ptr: i64, len: i64) -> u16 {
    f.const_i64(10, ptr);
    f.const_i64(11, len);
    f.call(func, 10);
    10
}

/// Builds a mod whose `init` calls `enable(name)` twice (to verify single warning), `status(name)`
/// and `material_id(name)`, reporting tags 1 (first enable), 2 (second enable), 3 (status), 4 (material_id).
fn mod_enable_probe(e: &Engine, shader_name: &str) -> Module {
    let mut mb = ModuleBuilder::new();
    let en = import(&mut mb, e, "engine.shader", "enable");
    let st = import(&mut mb, e, "engine.shader", "status");
    let mat = import(&mut mb, e, "engine.shader", "material_id");
    let rep = import(&mut mb, e, "test", "report");
    mb.memory(1, None);
    mb.data(100, shader_name.as_bytes());
    let len = shader_name.len() as i64;

    let mut f = FunctionBuilder::new(32);
    let r = call_str_i32(&mut f, en, 100, len);
    report_i32(&mut f, rep, 1, r);
    let r = call_str_i32(&mut f, en, 100, len);
    report_i32(&mut f, rep, 2, r);
    let r = call_str_i32(&mut f, st, 100, len);
    report_i32(&mut f, rep, 3, r);
    let r = call_str_i32(&mut f, mat, 100, len);
    report_i64(&mut f, rep, 4, r);
    f.ret(0);
    let init = mb.add_func(FuncType::new([], []), f);
    mb.export_func("init", init);
    mb.finish().unwrap()
}

/// Builds a mod with `init` calling `enable` on `fx_b`, `fx_a`, `mat` and reporting tags 1..=3,
/// plus `frame` responding to a command slot or fixed schedule if needed.
fn mod_multi_shader(e: &Engine) -> Module {
    let mut mb = ModuleBuilder::new();
    let en = import(&mut mb, e, "engine.shader", "enable");
    let dis = import(&mut mb, e, "engine.shader", "disable");
    let st = import(&mut mb, e, "engine.shader", "status");
    let mat = import(&mut mb, e, "engine.shader", "material_id");
    let rep = import(&mut mb, e, "test", "report");
    mb.memory(1, None);
    mb.data(100, b"fx_a");
    mb.data(110, b"fx_b");
    mb.data(120, b"mat");
    mb.data(130, b"missing");

    // init: enable all three; check material_id before PostUpdate runs, plus effect and missing.
    let mut f = FunctionBuilder::new(32);
    let r = call_str_i32(&mut f, en, 110, 4);
    report_i32(&mut f, rep, 1, r);
    let r = call_str_i32(&mut f, en, 100, 4);
    report_i32(&mut f, rep, 2, r);
    let r = call_str_i32(&mut f, en, 120, 3);
    report_i32(&mut f, rep, 3, r);
    let r = call_str_i32(&mut f, mat, 120, 3);
    report_i64(&mut f, rep, 10, r);
    let r = call_str_i32(&mut f, mat, 100, 4);
    report_i64(&mut f, rep, 11, r);
    let r = call_str_i32(&mut f, mat, 130, 7);
    report_i64(&mut f, rep, 12, r);
    f.ret(0);
    let init = mb.add_func(FuncType::new([], []), f);
    mb.export_func("init", init);

    // frame 0 runs before PostUpdate (material handle not yet allocated)
    // frame 1: report material_id("mat") after fallback allocation (tag 20)
    // frame 2: disable fx_a and mat, report statuses (tags 30, 31)
    // frame 3: re-enable fx_a, report status (tag 40)
    let mut f = FunctionBuilder::new(48);
    let l1 = f.new_label();
    let l2 = f.new_label();
    let ldone = f.new_label();
    f.const_i64(1, 0);
    f.load(Op::I32Load, 2, 1, 256);
    f.const_i32(3, 1);
    f.op3(Op::I32Add, 4, 2, 3);
    f.store(Op::I32Store, 4, 1, 256);

    f.const_i32(5, 1);
    f.op3(Op::I32Eq, 6, 2, 5);
    f.br_ifz(6, l1);
    let r = call_str_i32(&mut f, mat, 120, 3);
    report_i64(&mut f, rep, 20, r);
    f.jmp(ldone);

    f.bind(l1);
    f.const_i32(5, 2);
    f.op3(Op::I32Eq, 6, 2, 5);
    f.br_ifz(6, l2);
    let r = call_str_i32(&mut f, dis, 100, 4);
    report_i32(&mut f, rep, 30, r);
    let r = call_str_i32(&mut f, dis, 120, 3);
    report_i32(&mut f, rep, 31, r);
    f.jmp(ldone);

    f.bind(l2);
    f.const_i32(5, 3);
    f.op3(Op::I32Eq, 6, 2, 5);
    f.br_ifz(6, ldone);
    let r = call_str_i32(&mut f, en, 100, 4);
    report_i32(&mut f, rep, 40, r);
    let r = call_str_i32(&mut f, st, 120, 3);
    report_i32(&mut f, rep, 41, r);

    f.bind(ldone);
    f.ret(0);
    let frame = mb.add_func(FuncType::new([ValType::F32], []), f);
    mb.export_func("frame", frame);
    mb.finish().unwrap()
}

fn mod_cross_probe(e: &Engine, own_name: &str, other_name: &str) -> Module {
    let mut mb = ModuleBuilder::new();
    let en = import(&mut mb, e, "engine.shader", "enable");
    let dis = import(&mut mb, e, "engine.shader", "disable");
    let set4 = import(&mut mb, e, "engine.shader", "set4");
    let st = import(&mut mb, e, "engine.shader", "status");
    let mat = import(&mut mb, e, "engine.shader", "material_id");
    let rep = import(&mut mb, e, "test", "report");
    mb.memory(1, None);
    mb.data(100, own_name.as_bytes());
    mb.data(140, other_name.as_bytes());
    let own_len = own_name.len() as i64;
    let other_len = other_name.len() as i64;

    let mut f = FunctionBuilder::new(32);
    // Probe another mod's shader with all 5 functions -> Unknown (3) / -3.
    let r = call_str_i32(&mut f, en, 140, other_len);
    report_i32(&mut f, rep, 1, r);
    let r = call_str_i32(&mut f, dis, 140, other_len);
    report_i32(&mut f, rep, 2, r);
    f.const_i64(10, 140);
    f.const_i64(11, other_len);
    f.const_i32(12, 0);
    f.const_f32(13, 1.0);
    f.const_f32(14, 1.0);
    f.const_f32(15, 1.0);
    f.const_f32(16, 1.0);
    f.call(set4, 10);
    report_i32(&mut f, rep, 3, 10);
    let r = call_str_i32(&mut f, st, 140, other_len);
    report_i32(&mut f, rep, 4, r);
    let r = call_str_i32(&mut f, mat, 140, other_len);
    report_i64(&mut f, rep, 5, r);
    // Enable own shader.
    let r = call_str_i32(&mut f, en, 100, own_len);
    report_i32(&mut f, rep, 6, r);
    f.ret(0);
    let init = mb.add_func(FuncType::new([], []), f);
    mb.export_func("init", init);
    mb.finish().unwrap()
}

fn scene_snapshot<T>(e: &Engine, f: impl FnOnce(&Scene3DFrame) -> T) -> T {
    let frame = e.resources().get::<RenderFrame>().unwrap();
    let scene = frame.d3.data::<Scene3DFrame>().expect("Scene3DFrame payload");
    f(scene)
}

fn load_err(r: Result<efeengine_core::mods::Loaded, LoadError>) -> ModError {
    match r.unwrap_err() {
        LoadError::Mod(e) => e,
        other => panic!("expected ModError, got {other}"),
    }
}

struct MutableSource {
    label: String,
    bytes: Arc<Mutex<Vec<u8>>>,
    dirty: Arc<AtomicBool>,
}

impl ModSource for MutableSource {
    fn list(&mut self) -> Vec<ModItem> {
        vec![ModItem { label: self.label.clone(), body: ModBody::Package(self.bytes.lock().unwrap().clone()), user_provided: false }]
    }

    fn changed(&mut self) -> Vec<String> {
        if self.dirty.swap(false, Ordering::SeqCst) { vec![self.label.clone()] } else { Vec::new() }
    }
}

#[test]
fn granted_effect_and_material_reach_scene_frame_and_allocate_fallback() {
    let frag = ShaderPermissions { vertex: false, fragment: true, compute: false, loops: false, textures: false };
    let (mut e, reports) = engine(frag);
    let meta = r#"{
        "shader": [
            { "abi": 1, "name": "fx_b", "kind": "effect", "path": "shaders/fx_b.wgsl", "fragment": "fs_main", "order": 20, "params": [[0.25, 0.5, 0.75, 1.0]] },
            { "abi": 1, "name": "fx_a", "kind": "effect", "path": "shaders/fx_a.wgsl", "fragment": "fs_main", "order": 10, "params": [[1.0, 2.0, 3.0, 4.0]] },
            { "abi": 1, "name": "mat", "kind": "material", "path": "shaders/mat.wgsl", "fragment": "fs_main", "params": [[0.1, 0.2, 0.3, 0.4]] }
        ]
    }"#;
    let mat_wgsl = material_fs_wgsl();
    let pkg = pack(
        "granted_mod",
        "1.0.0",
        frag,
        Some(meta),
        &mod_multi_shader(&e),
        &[
            ("shaders/fx_a.wgsl", EFFECT_WGSL.as_bytes()),
            ("shaders/fx_b.wgsl", EFFECT_WGSL.as_bytes()),
            ("shaders/mat.wgsl", mat_wgsl.as_bytes()),
        ],
    );
    e.load_input(LoadInput::Package { label: "granted_mod.efmod", bytes: &pkg }).unwrap();
    assert_eq!(reported(&reports, 1), vec![ShaderStatus::Pending as i64]);
    assert_eq!(reported(&reports, 2), vec![ShaderStatus::Pending as i64]);
    assert_eq!(reported(&reports, 3), vec![ShaderStatus::Pending as i64]);
    assert_eq!(reported(&reports, 10), vec![-(ShaderStatus::Pending as i64)]);
    assert_eq!(reported(&reports, 11), vec![-(ShaderStatus::BadArgument as i64)]);
    assert_eq!(reported(&reports, 12), vec![-(ShaderStatus::Unknown as i64)]);

    // Frame 1: PostUpdate allocates fallback material; RenderExtract snapshots effects and materials.
    // Frame 2: mod's frame(1) observes the allocated positive MaterialHandle id.
    e.run_frames(2, DT);
    let mat_id = reported(&reports, 20);
    assert_eq!(mat_id.len(), 1);
    let mat_id = u32::try_from(mat_id[0]).expect("positive material handle id");
    assert!(mat_id > 0);
    assert!(e.resources().get::<Assets3D>().unwrap().snapshot().materials.contains_key(&mat_id));

    scene_snapshot(&e, |scene| {
        assert_eq!(scene.shaders.effects.len(), 2);
        assert_eq!(scene.shaders.effects[0].params.slots[0], [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(scene.shaders.effects[1].params.slots[0], [0.25, 0.5, 0.75, 1.0]);
        assert_eq!(scene.shaders.materials.len(), 1);
        let draw = scene.shaders.materials.get(&mat_id).expect("material in frame");
        assert_eq!(draw.params.slots[0], [0.1, 0.2, 0.3, 0.4]);
    });

    // Frame 3: disable fx_a and mat.
    e.run_frames(1, DT);
    assert_eq!(reported(&reports, 30), vec![ShaderStatus::Disabled as i64]);
    assert_eq!(reported(&reports, 31), vec![ShaderStatus::Disabled as i64]);
    scene_snapshot(&e, |scene| {
        assert_eq!(scene.shaders.effects.len(), 1);
        assert_eq!(scene.shaders.effects[0].params.slots[0], [0.25, 0.5, 0.75, 1.0]);
        assert!(scene.shaders.materials.is_empty());
    });

    // Frame 4: re-enable fx_a -> Pending; mat remains Disabled.
    e.run_frames(1, DT);
    assert_eq!(reported(&reports, 40), vec![ShaderStatus::Pending as i64]);
    assert_eq!(reported(&reports, 41), vec![ShaderStatus::Disabled as i64]);
    scene_snapshot(&e, |scene| {
        assert_eq!(scene.shaders.effects.len(), 2);
    });
}

#[test]
fn missing_each_stage_denies_with_single_clear_warning_and_keeps_running() {
    let mat_fs = material_fs_wgsl();
    let mat_vs_fs = material_vs_fs_wgsl();
    let p = |vertex, fragment, compute| ShaderPermissions { vertex, fragment, compute, loops: false, textures: false };
    let fx_meta = r#"{"shader":[{"abi":1,"name":"glow","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main"}]}"#;
    let mat_meta = r#"{"shader":[{"abi":1,"name":"gloss","kind":"material","path":"shaders/m.wgsl","fragment":"fs_main"}]}"#;
    let mv_meta =
        r#"{"shader":[{"abi":1,"name":"warp","kind":"material","path":"shaders/m.wgsl","vertex":"vs_main","fragment":"fs_main"}]}"#;
    let c_meta = r#"{"shader":[{"abi":1,"name":"kernel","kind":"compute","path":"shaders/c.wgsl","compute":"cs_main"}]}"#;
    let cases = [
        (
            "deny_fx_frag",
            p(false, false, false),
            p(false, true, false),
            fx_meta,
            "shaders/fx.wgsl",
            EFFECT_WGSL.as_bytes(),
            "glow",
            vec!["shader.fragment"],
            vec!["shader.vertex", "shader.compute"],
            false,
        ),
        (
            "deny_mat_frag",
            p(false, false, false),
            p(false, true, false),
            mat_meta,
            "shaders/m.wgsl",
            mat_fs.as_bytes(),
            "gloss",
            vec!["shader.fragment"],
            vec!["shader.vertex", "shader.compute"],
            true,
        ),
        (
            "deny_mat_vertex",
            p(false, true, false),
            p(true, true, false),
            mv_meta,
            "shaders/m.wgsl",
            mat_vs_fs.as_bytes(),
            "warp",
            vec!["shader.vertex"],
            vec!["shader.fragment", "shader.compute"],
            true,
        ),
        (
            "deny_mat_vs_miss_frag",
            p(true, false, false),
            p(true, true, false),
            mv_meta,
            "shaders/m.wgsl",
            mat_vs_fs.as_bytes(),
            "warp",
            vec!["shader.fragment"],
            vec!["shader.vertex", "shader.compute"],
            true,
        ),
        (
            "deny_mat_both",
            p(false, false, false),
            p(true, true, false),
            mv_meta,
            "shaders/m.wgsl",
            mat_vs_fs.as_bytes(),
            "warp",
            vec!["shader.vertex", "shader.fragment"],
            vec!["shader.compute"],
            true,
        ),
        (
            "deny_compute",
            p(false, false, false),
            p(false, false, true),
            c_meta,
            "shaders/c.wgsl",
            COMPUTE_WGSL.as_bytes(),
            "kernel",
            vec!["shader.compute"],
            vec!["shader.vertex", "shader.fragment"],
            false,
        ),
    ];

    for (mod_id, grant, req, meta, asset_path, asset_bytes, shader_name, must_have, must_not_have, is_mat) in cases {
        let (mut e, reports) = engine(grant);
        let pkg = pack(mod_id, "1.0.0", req, Some(meta), &mod_enable_probe(&e, shader_name), &[(asset_path, asset_bytes)]);
        e.load_input(LoadInput::Package { label: "m.efmod", bytes: &pkg }).unwrap();

        assert_eq!(reported(&reports, 1), vec![ShaderStatus::Denied as i64], "{mod_id}");
        assert_eq!(reported(&reports, 2), vec![ShaderStatus::Denied as i64], "{mod_id}");
        assert_eq!(reported(&reports, 3), vec![ShaderStatus::Denied as i64], "{mod_id}");
        let expected_mat = if is_mat { -(ShaderStatus::Denied as i64) } else { -(ShaderStatus::BadArgument as i64) };
        assert_eq!(reported(&reports, 4), vec![expected_mat], "{mod_id}");

        e.run_frames(1, DT);
        assert!(e.resources().get::<ShaderRegistry>().unwrap().drain_reports().is_empty(), "{mod_id}: system must drain reports");
        assert!(
            e.resources().get::<Assets3D>().unwrap().snapshot().materials.is_empty(),
            "{mod_id}: denied shader must not allocate material"
        );
        scene_snapshot(&e, |scene| {
            assert!(scene.shaders.effects.is_empty(), "{mod_id}");
            assert!(scene.shaders.materials.is_empty(), "{mod_id}");
        });

        let warnings = wait_for_warn_count(mod_id, 1);
        assert_eq!(warnings.len(), 1, "{mod_id}: expected exactly one warning, got {warnings:?}");
        let line = &warnings[0];
        assert!(line.contains(mod_id), "{line}");
        assert!(line.contains(shader_name), "{line}");
        assert!(line.contains("policy") && line.contains("mod.toml"), "{line}");
        for perm in must_have {
            assert!(line.contains(perm), "{mod_id}: missing `{perm}` in `{line}`");
        }
        for perm in must_not_have {
            assert!(!line.contains(perm), "{mod_id}: unexpected `{perm}` in `{line}`");
        }
    }

    // DefaultPolicy (no namespaces granted, no shader grant) still lets engine.shader load and deny.
    let mut e = Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).unwrap();
    e.add_plugin(Render3DPlugin::default()).unwrap();
    let mut mb = ModuleBuilder::new();
    let en = import(&mut mb, &e, "engine.shader", "enable");
    mb.memory(1, None);
    mb.data(100, b"fx");
    let mut f = FunctionBuilder::new(16);
    call_str_i32(&mut f, en, 100, 2);
    f.ret(0);
    let init = mb.add_func(FuncType::new([], []), f);
    mb.export_func("init", init);
    let module = mb.finish().unwrap();
    let mut m = Manifest::new("default_policy_fx", "1.0.0".parse().unwrap());
    m.permissions.shader = ShaderPermissions { fragment: true, ..Default::default() };
    m.meta = Some(meta_json(r#"{"shader":[{"abi":1,"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main"}]}"#));
    let mut assets = BTreeMap::new();
    assets.insert("shaders/fx.wgsl".to_string(), EFFECT_WGSL.as_bytes().to_vec());
    let pkg = Package::write(&m, &module.encode(), &assets).unwrap();
    e.load_input(LoadInput::Package { label: "dp.efmod", bytes: &pkg }).unwrap();
    e.run_frames(1, DT);
    let warnings = wait_for_warn_count("default_policy_fx", 1);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("shader.fragment"), "{}", warnings[0]);
}

#[test]
fn compute_granted_is_unsupported_without_warning() {
    let comp = ShaderPermissions { compute: true, ..Default::default() };
    let (mut e, reports) = engine(comp);
    let meta = r#"{"shader":[{"abi":1,"name":"kern","kind":"compute","path":"shaders/c.wgsl","compute":"cs_main"}]}"#;
    let pkg =
        pack("comp_granted_mod", "1.0.0", comp, Some(meta), &mod_enable_probe(&e, "kern"), &[("shaders/c.wgsl", COMPUTE_WGSL.as_bytes())]);
    e.load_input(LoadInput::Package { label: "c.efmod", bytes: &pkg }).unwrap();
    assert_eq!(reported(&reports, 1), vec![ShaderStatus::Unsupported as i64]);
    assert_eq!(reported(&reports, 2), vec![ShaderStatus::Unsupported as i64]);
    assert_eq!(reported(&reports, 3), vec![ShaderStatus::Unsupported as i64]);
    assert_eq!(reported(&reports, 4), vec![-(ShaderStatus::BadArgument as i64)]);
    e.run_frames(1, DT);
    assert!(warns_matching("comp_granted_mod").is_empty());
}

#[test]
fn cross_mod_and_game_script_access_returns_unknown() {
    let frag = ShaderPermissions { fragment: true, ..Default::default() };
    let (mut e, reports) = engine(frag);
    let meta_a = r#"{"shader":[
        {"abi":1,"name":"shared","kind":"effect","path":"shaders/s.wgsl","fragment":"fs_main"},
        {"abi":1,"name":"only_a","kind":"effect","path":"shaders/a.wgsl","fragment":"fs_main"}
    ]}"#;
    let meta_b = r#"{"shader":[
        {"abi":1,"name":"shared","kind":"effect","path":"shaders/s.wgsl","fragment":"fs_main"}
    ]}"#;
    let pkg_a = pack(
        "mod_a",
        "1.0.0",
        frag,
        Some(meta_a),
        &empty_mod(),
        &[("shaders/s.wgsl", EFFECT_WGSL.as_bytes()), ("shaders/a.wgsl", EFFECT_WGSL.as_bytes())],
    );
    let pkg_b =
        pack("mod_b", "1.0.0", frag, Some(meta_b), &mod_cross_probe(&e, "shared", "only_a"), &[("shaders/s.wgsl", EFFECT_WGSL.as_bytes())]);
    let id_a = e.load_input(LoadInput::Package { label: "a.efmod", bytes: &pkg_a }).unwrap().id();
    e.load_input(LoadInput::Package { label: "b.efmod", bytes: &pkg_b }).unwrap();

    assert_eq!(reported(&reports, 1), vec![ShaderStatus::Unknown as i64]);
    assert_eq!(reported(&reports, 2), vec![ShaderStatus::Unknown as i64]);
    assert_eq!(reported(&reports, 3), vec![ShaderStatus::Unknown as i64]);
    assert_eq!(reported(&reports, 4), vec![ShaderStatus::Unknown as i64]);
    assert_eq!(reported(&reports, 5), vec![-(ShaderStatus::Unknown as i64)]);
    assert_eq!(reported(&reports, 6), vec![ShaderStatus::Pending as i64]);

    // Mod B enabling "shared" must not affect Mod A's "shared".
    e.run_frames(1, DT);
    scene_snapshot(&e, |scene| {
        assert_eq!(scene.shaders.effects.len(), 1);
    });

    // Game script calling engine.shader on Mod A's shader also gets Unknown.
    clear_reports(&reports);
    let game_mod = mod_cross_probe(&e, "only_a", "shared");
    e.load_input(LoadInput::Efvm { name: "game_script", bytes: &game_mod.encode() }).unwrap();
    assert_eq!(reported(&reports, 1), vec![ShaderStatus::Unknown as i64]);
    assert_eq!(reported(&reports, 6), vec![ShaderStatus::Unknown as i64]);

    e.unload_module(id_a).unwrap();
}

#[test]
fn unload_removes_shaders_and_releases_fallback_material() {
    let frag = ShaderPermissions { fragment: true, ..Default::default() };
    let (mut e, _) = engine(frag);
    let meta = r#"{"shader":[
        {"abi":1,"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main"},
        {"abi":1,"name":"mat","kind":"material","path":"shaders/mat.wgsl","fragment":"fs_main"}
    ]}"#;
    let mat_wgsl = material_fs_wgsl();
    let pkg = pack(
        "unload_mod",
        "1.0.0",
        frag,
        Some(meta),
        &mod_enable_probe(&e, "mat"),
        &[("shaders/fx.wgsl", EFFECT_WGSL.as_bytes()), ("shaders/mat.wgsl", mat_wgsl.as_bytes())],
    );
    let id = e.load_input(LoadInput::Package { label: "u.efmod", bytes: &pkg }).unwrap().id();
    e.run_frames(1, DT);
    assert_eq!(e.resources().get::<Assets3D>().unwrap().snapshot().materials.len(), 1);
    scene_snapshot(&e, |scene| assert_eq!(scene.shaders.materials.len(), 1));

    e.unload_module(id).unwrap();
    e.run_frames(1, DT);
    assert!(e.resources().get::<Assets3D>().unwrap().snapshot().materials.is_empty());
    scene_snapshot(&e, |scene| {
        assert!(scene.shaders.effects.is_empty());
        assert!(scene.shaders.materials.is_empty());
    });
}

#[test]
fn reload_keeps_old_on_failure_and_denies_on_reduced_grant() {
    let frag = ShaderPermissions { fragment: true, ..Default::default() };
    let (mut e, reports) = engine(frag);
    let policy_grant = Arc::new(Mutex::new(frag));
    let pg = Arc::clone(&policy_grant);
    e.set_mod_policy(move |_req: &ModRequest<'_>| {
        Ok(Grant { namespaces: vec!["test".into()], shader: *pg.lock().unwrap(), ..Grant::default() })
    });

    let meta_ok =
        r#"{"shader":[{"abi":1,"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main","params":[[1,0,0,1]]}]}"#;
    let meta_bad_abi = r#"{"shader":[{"abi":2,"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main"}]}"#;
    let probe = mod_enable_probe(&e, "fx");
    let v1 = pack("reload_fx", "1.0.0", frag, Some(meta_ok), &probe, &[("shaders/fx.wgsl", EFFECT_WGSL.as_bytes())]);
    let v2_bad = pack("reload_fx", "1.1.0", frag, Some(meta_ok), &probe, &[("shaders/fx.wgsl", b"not wgsl")]);
    let v3_reduced = pack("reload_fx", "1.2.0", frag, Some(meta_ok), &probe, &[("shaders/fx.wgsl", EFFECT_WGSL.as_bytes())]);
    let v4_bad_abi = pack("reload_fx", "1.3.0", frag, Some(meta_bad_abi), &probe, &[("shaders/fx.wgsl", EFFECT_WGSL.as_bytes())]);

    let src_bytes = Arc::new(Mutex::new(v1));
    let src_dirty = Arc::new(AtomicBool::new(false));
    e.add_mod_source(MutableSource { label: "reload_fx.efmod".into(), bytes: Arc::clone(&src_bytes), dirty: Arc::clone(&src_dirty) });
    assert_eq!(e.load_mods().loaded.len(), 1);
    assert_eq!(reported(&reports, 1), vec![ShaderStatus::Pending as i64]);
    e.run_frames(1, DT);
    scene_snapshot(&e, |scene| assert_eq!(scene.shaders.effects.len(), 1));

    // In-place reload with bad WGSL fails; old registration stays alive in Scene3DFrame.
    // `run_frames` advances `clock` after each frame, so 2 frames at 0.3s step past the 0.25s watch gate.
    *src_bytes.lock().unwrap() = v2_bad;
    src_dirty.store(true, Ordering::SeqCst);
    e.run_frames(2, 0.3);
    scene_snapshot(&e, |scene| assert_eq!(scene.shaders.effects.len(), 1));
    assert!(e.scripting().log_lines().any(|l| l.text.contains("WGSL parse error")));

    // Replacement reload with wrong ABI fails and restores v1 working.
    *policy_grant.lock().unwrap() = frag;
    let err = load_err(
        e.reload_mod_input(LoadInput::Package { label: "reload_fx.efmod", bytes: &v4_bad_abi })
            .map(|_| efeengine_core::mods::Loaded::Package(efeengine_core::scripting::ModuleId(0))),
    );
    assert!(
        matches!(err, ModError::ReloadFailed { restored: true, ref cause, .. } if cause.contains("unsupported shader ABI 2")),
        "{err:?}"
    );
    e.run_frames(1, DT);
    scene_snapshot(&e, |scene| assert_eq!(scene.shaders.effects.len(), 1));

    // In-place reload with reduced grant removes v1 and denies v2 with one warning.
    clear_reports(&reports);
    *policy_grant.lock().unwrap() = ShaderPermissions::default();
    *src_bytes.lock().unwrap() = v3_reduced;
    src_dirty.store(true, Ordering::SeqCst);
    e.run_frames(2, 0.3);
    assert_eq!(reported(&reports, 1), vec![ShaderStatus::Denied as i64]);
    scene_snapshot(&e, |scene| assert!(scene.shaders.effects.is_empty()));
    let warnings = wait_for_warn_count("reload_fx", 1);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("shader.fragment"), "{}", warnings[0]);
}

#[test]
fn unsupported_renderer_returns_unsupported_but_keeps_denied_precedence() {
    let frag = ShaderPermissions { fragment: true, ..Default::default() };
    let (mut e, reports) = engine(frag);
    e.resources().get::<ShaderRegistry>().unwrap().set_supported(false);
    let meta = r#"{"shader":[{"abi":1,"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main"}]}"#;
    let pkg = pack("sdl_granted", "1.0.0", frag, Some(meta), &mod_enable_probe(&e, "fx"), &[("shaders/fx.wgsl", EFFECT_WGSL.as_bytes())]);
    e.load_input(LoadInput::Package { label: "sg.efmod", bytes: &pkg }).unwrap();
    assert_eq!(reported(&reports, 1), vec![ShaderStatus::Unsupported as i64]);

    let (mut e2, reports2) = engine(ShaderPermissions::default());
    e2.resources().get::<ShaderRegistry>().unwrap().set_supported(false);
    let pkg2 = pack("sdl_denied", "1.0.0", frag, Some(meta), &mod_enable_probe(&e2, "fx"), &[("shaders/fx.wgsl", EFFECT_WGSL.as_bytes())]);
    e2.load_input(LoadInput::Package { label: "sd.efmod", bytes: &pkg2 }).unwrap();
    assert_eq!(reported(&reports2, 1), vec![ShaderStatus::Denied as i64]);
}

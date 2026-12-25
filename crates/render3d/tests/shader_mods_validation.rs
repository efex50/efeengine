//! Manifest, asset-correspondence, WGSL and quota rejection tests for `shader-mods`.
#![cfg(all(feature = "shader-mods", not(target_arch = "wasm32")))]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use efeengine_core::efemod::{Manifest, Package, ShaderPermissions};
use efeengine_core::efevm::api::json;
use efeengine_core::efevm::{ApiType, FuncType, FunctionBuilder, HostFn, HostOk, ModuleBuilder, Op};
use efeengine_core::glam::Vec3;
use efeengine_core::mods::{Grant, LoadError, LoadInput, ModError, ModRequest};
use efeengine_core::prelude::*;
use efeengine_core::render::RenderFrame;
use efeengine_render3d::contract::Scene3DFrame;
use efeengine_render3d::{Render3DPlugin, ShaderStatus};

const DT: f64 = 1.0 / 60.0;

const EFFECT_WGSL: &str = r"
struct Params { slots: array<vec4<f32>, 16> }
@group(1) @binding(3) var<uniform> params: Params;
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return params.slots[0];
}
";

const EFFECT_EXTRA_EP_WGSL: &str = r"
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return vec4<f32>(1.0);
}
@fragment
fn fs_sneaky() -> @location(0) vec4<f32> {
    return vec4<f32>(0.0);
}
";

fn engine() -> Engine {
    let mut e = Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).unwrap();
    e.add_plugin(Render3DPlugin::default()).unwrap();
    e.set_mod_policy(|_req: &ModRequest<'_>| {
        Ok(Grant { shader: ShaderPermissions { fragment: true, ..Default::default() }, ..Grant::default() })
    });
    e.world_mut().spawn((Camera::perspective_3d(), Transform3D::from_position(Vec3::new(0.0, 0.0, 5.0))));
    e
}

fn pack(id: &str, meta: &str, assets: &[(&str, &[u8])]) -> Vec<u8> {
    let mut m = Manifest::new(id, "1.0.0".parse().unwrap());
    m.permissions.shader = ShaderPermissions { fragment: true, ..Default::default() };
    m.meta = Some(json::parse(meta).unwrap_or_else(|e| panic!("invalid meta `{meta}`: {e}")));
    let module = ModuleBuilder::new().finish().unwrap();
    let map: BTreeMap<String, Vec<u8>> = assets.iter().map(|(k, v)| ((*k).to_string(), v.to_vec())).collect();
    Package::write(&m, &module.encode(), &map).unwrap()
}

#[test]
fn invalid_shaders_and_declarations_refuse_mod_with_clear_error() {
    let mut e = engine();
    let big_wgsl = format!("// {}\n{EFFECT_WGSL}", "a".repeat(65 * 1024));
    let near_cap_wgsl = format!("// {}\n{EFFECT_WGSL}", "b".repeat(55 * 1024));
    let nine_decls = (0..9)
        .map(|i| format!(r#"{{"abi":1,"name":"s{i}","kind":"effect","path":"shaders/s{i}.wgsl","fragment":"fs_main"}}"#))
        .collect::<Vec<_>>()
        .join(",");
    let nine_meta = format!(r#"{{"shader":[{nine_decls}]}}"#);
    let nine_assets: Vec<(String, Vec<u8>)> = (0..9).map(|i| (format!("shaders/s{i}.wgsl"), EFFECT_WGSL.as_bytes().to_vec())).collect();
    let nine_refs: Vec<(&str, &[u8])> = nine_assets.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();

    type BadCase<'a> = (&'a str, &'a str, Vec<(&'a str, &'a [u8])>, &'a str);
    let bad_cases: Vec<BadCase<'_>> = vec![
        (
            "bad_wgsl",
            r#"{"shader":[{"abi":1,"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main"}]}"#,
            vec![("shaders/fx.wgsl", b"@fragment fn fs_main( -> vec4<f32> {}")],
            "WGSL parse error",
        ),
        (
            "extra_ep",
            r#"{"shader":[{"abi":1,"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main"}]}"#,
            vec![("shaders/fx.wgsl", EFFECT_EXTRA_EP_WGSL.as_bytes())],
            "unexpected extra fragment entry point",
        ),
        (
            "undeclared_wgsl",
            r#"{"shader":[{"abi":1,"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main"}]}"#,
            vec![("shaders/fx.wgsl", EFFECT_WGSL.as_bytes()), ("shaders/extra.wgsl", EFFECT_WGSL.as_bytes())],
            "undeclared shader asset",
        ),
        ("undeclared_wesl", "{}", vec![("shaders/source.wesl", b"fn helper() {}")], "undeclared shader asset"),
        (
            "missing_asset",
            r#"{"shader":[{"abi":1,"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main"}]}"#,
            vec![],
            "missing asset",
        ),
        (
            "wrong_abi",
            r#"{"shader":[{"abi":2,"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main"}]}"#,
            vec![("shaders/fx.wgsl", EFFECT_WGSL.as_bytes())],
            "unsupported shader ABI 2",
        ),
        (
            "missing_abi",
            r#"{"shader":[{"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main"}]}"#,
            vec![("shaders/fx.wgsl", EFFECT_WGSL.as_bytes())],
            "missing required field `abi`",
        ),
        (
            "float_abi",
            r#"{"shader":[{"abi":1.0,"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main"}]}"#,
            vec![("shaders/fx.wgsl", EFFECT_WGSL.as_bytes())],
            "`abi` must be an integer",
        ),
        (
            "unknown_key",
            r#"{"shader":[{"abi":1,"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main","bogus":true}]}"#,
            vec![("shaders/fx.wgsl", EFFECT_WGSL.as_bytes())],
            "unknown key `bogus`",
        ),
        (
            "bad_kind",
            r#"{"shader":[{"abi":1,"name":"fx","kind":"geometry","path":"shaders/fx.wgsl","fragment":"fs_main"}]}"#,
            vec![("shaders/fx.wgsl", EFFECT_WGSL.as_bytes())],
            "invalid kind `geometry`",
        ),
        (
            "order_on_material",
            r#"{"shader":[{"abi":1,"name":"m","kind":"material","path":"shaders/m.wgsl","fragment":"fs_main","order":1}]}"#,
            vec![("shaders/m.wgsl", EFFECT_WGSL.as_bytes())],
            "`order` is only allowed when kind = \"effect\"",
        ),
        (
            "dup_name",
            r#"{"shader":[
                {"abi":1,"name":"fx","kind":"effect","path":"shaders/a.wgsl","fragment":"fs_main"},
                {"abi":1,"name":"fx","kind":"effect","path":"shaders/b.wgsl","fragment":"fs_main"}
            ]}"#,
            vec![("shaders/a.wgsl", EFFECT_WGSL.as_bytes()), ("shaders/b.wgsl", EFFECT_WGSL.as_bytes())],
            "duplicate shader name",
        ),
        (
            "dup_path",
            r#"{"shader":[
                {"abi":1,"name":"a","kind":"effect","path":"shaders/a.wgsl","fragment":"fs_main"},
                {"abi":1,"name":"b","kind":"effect","path":"shaders/a.wgsl","fragment":"fs_main"}
            ]}"#,
            vec![("shaders/a.wgsl", EFFECT_WGSL.as_bytes())],
            "duplicate shader path",
        ),
        (
            "bad_path_traversal",
            r#"{"shader":[{"abi":1,"name":"fx","kind":"effect","path":"shaders/../fx.wgsl","fragment":"fs_main"}]}"#,
            vec![],
            "invalid segment",
        ),
        (
            "bad_params_len",
            r#"{"shader":[{"abi":1,"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main","params":[[1,2,3]]}]}"#,
            vec![("shaders/fx.wgsl", EFFECT_WGSL.as_bytes())],
            "must have 4 numbers",
        ),
        (
            "bad_params_type",
            r#"{"shader":[{"abi":1,"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main","params":[[1,"2",3,4]]}]}"#,
            vec![("shaders/fx.wgsl", EFFECT_WGSL.as_bytes())],
            "must be a number",
        ),
        (
            "bad_params_overflow",
            r#"{"shader":[{"abi":1,"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main","params":[[1e40,0,0,0]]}]}"#,
            vec![("shaders/fx.wgsl", EFFECT_WGSL.as_bytes())],
            "not a finite float",
        ),
        ("too_many_shaders", &nine_meta, nine_refs, "limit is 8"),
        (
            "single_wgsl_too_large",
            r#"{"shader":[{"abi":1,"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main"}]}"#,
            vec![("shaders/fx.wgsl", big_wgsl.as_bytes())],
            "exceeds limit of 65536 bytes",
        ),
        (
            "total_wgsl_too_large",
            r#"{"shader":[
                {"abi":1,"name":"a","kind":"effect","path":"shaders/a.wgsl","fragment":"fs_main"},
                {"abi":1,"name":"b","kind":"effect","path":"shaders/b.wgsl","fragment":"fs_main"},
                {"abi":1,"name":"c","kind":"effect","path":"shaders/c.wgsl","fragment":"fs_main"},
                {"abi":1,"name":"d","kind":"effect","path":"shaders/d.wgsl","fragment":"fs_main"},
                {"abi":1,"name":"e","kind":"effect","path":"shaders/e.wgsl","fragment":"fs_main"}
            ]}"#,
            vec![
                ("shaders/a.wgsl", near_cap_wgsl.as_bytes()),
                ("shaders/b.wgsl", near_cap_wgsl.as_bytes()),
                ("shaders/c.wgsl", near_cap_wgsl.as_bytes()),
                ("shaders/d.wgsl", near_cap_wgsl.as_bytes()),
                ("shaders/e.wgsl", near_cap_wgsl.as_bytes()),
            ],
            "total shader size",
        ),
    ];

    for (id, meta, assets, needle) in bad_cases {
        let pkg = pack(id, meta, &assets);
        let err = match e.load_input(LoadInput::Package { label: "bad.efmod", bytes: &pkg }).unwrap_err() {
            LoadError::Mod(err) => err,
            other => panic!("{id}: expected ModError, got {other}"),
        };
        let msg = err.to_string();
        assert!(matches!(err, ModError::Asset { .. }), "{id}: expected ModError::Asset, got {err:?}");
        assert!(msg.contains(needle), "{id}: expected `{needle}` in `{msg}`");
    }

    e.run_frames(1, DT);
    let frame = e.resources().get::<RenderFrame>().unwrap();
    let scene = frame.d3.data::<Scene3DFrame>().expect("Scene3DFrame payload");
    assert!(scene.shaders.effects.is_empty());
    assert!(scene.shaders.materials.is_empty());
}

#[test]
fn api_index_contains_engine_shader_namespace() {
    let e = engine();
    let idx = e.api_index();
    let ns = idx.namespaces.iter().find(|n| n.name == "engine.shader").expect("engine.shader namespace");
    assert_eq!(ns.version, 1);
    assert_eq!(ns.owner, "render3d");

    for (name, params, ret) in [
        ("enable", vec![ApiType::Str], ApiType::I32),
        ("disable", vec![ApiType::Str], ApiType::I32),
        ("set4", vec![ApiType::Str, ApiType::I32, ApiType::F32, ApiType::F32, ApiType::F32, ApiType::F32], ApiType::I32),
        ("status", vec![ApiType::Str], ApiType::I32),
        ("material_id", vec![ApiType::Str], ApiType::I64),
    ] {
        let f = idx.function("engine.shader", name).unwrap_or_else(|| panic!("missing engine.shader.{name}"));
        let param_types: Vec<ApiType> = f.params.iter().map(|p| p.ty.clone()).collect();
        assert_eq!(param_types, params, "{name} params");
        let ret_types: Vec<ApiType> = f.results.iter().map(|r| r.ty.clone()).collect();
        assert_eq!(ret_types, vec![ret], "{name} return");
    }

    let exported = e.export_api_index();
    assert!(exported.contains("\"engine.shader\""), "{exported}");
}

#[test]
fn preflight_check_package_rejects_without_registering() {
    let mut e = engine();
    let pkg = pack(
        "preflight_bad",
        r#"{"shader":[{"abi":1,"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main"}]}"#,
        &[("shaders/fx.wgsl", EFFECT_EXTRA_EP_WGSL.as_bytes())],
    );
    let err = e.scripting_mut().check_package(&pkg).unwrap_err();
    assert!(matches!(err, ModError::Asset { .. }), "{err:?}");
    assert!(err.to_string().contains("unexpected extra fragment entry point"), "{err}");

    let valid = pack(
        "preflight_ok",
        r#"{"shader":[{"abi":1,"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main"}]}"#,
        &[("shaders/fx.wgsl", EFFECT_WGSL.as_bytes())],
    );
    e.scripting_mut().check_package(&valid).unwrap();
    assert!(e.scripting().module_id("preflight_ok").is_none());
}

#[test]
fn set4_validates_bounds_and_finiteness_without_trapping() {
    let mut e = engine();
    e.define_namespace("test", 1, "testgame", "Test reporting helpers.").unwrap();
    let reports: Arc<Mutex<Vec<(i64, i64)>>> = Arc::new(Mutex::new(Vec::new()));
    let r = Arc::clone(&reports);
    e.register_host_fn(
        HostFn::new("test", "report").doc("Record (tag, value).").param("tag", ApiType::I64).param("val", ApiType::I64),
        move |_c, a, _r| {
            r.lock().unwrap().push((a.i64(0)?, a.i64(1)?));
            Ok(HostOk::Continue)
        },
    )
    .unwrap();
    e.set_mod_policy(|_req: &ModRequest<'_>| {
        Ok(Grant {
            namespaces: vec!["test".into()],
            shader: ShaderPermissions { fragment: true, ..Default::default() },
            ..Grant::default()
        })
    });

    let idx = e.api_index();
    let mut mb = ModuleBuilder::new();
    let set4 = mb.import("engine.shader", "set4", idx.function("engine.shader", "set4").unwrap().func_type());
    let en = mb.import("engine.shader", "enable", idx.function("engine.shader", "enable").unwrap().func_type());
    let rep = mb.import("test", "report", idx.function("test", "report").unwrap().func_type());
    mb.memory(1, None);
    mb.data(100, b"fx");
    mb.data(110, b"missing");
    let call_set = |f: &mut FunctionBuilder, ptr: i64, len: i64, slot: i32, vals: [f32; 4], tag: i64| {
        f.const_i64(10, ptr);
        f.const_i64(11, len);
        f.const_i32(12, slot);
        f.const_f32(13, vals[0]);
        f.const_f32(14, vals[1]);
        f.const_f32(15, vals[2]);
        f.const_f32(16, vals[3]);
        f.call(set4, 10);
        f.const_i64(20, tag);
        f.op2(Op::I64ExtendI32S, 21, 10);
        f.call(rep, 20);
    };
    let mut f = FunctionBuilder::new(32);
    call_set(&mut f, 100, 2, 0, [1.0, 2.0, 3.0, 4.0], 1);
    call_set(&mut f, 100, 2, -1, [9.0, 9.0, 9.0, 9.0], 2);
    call_set(&mut f, 100, 2, 1, [9.0, 9.0, 9.0, 9.0], 3);
    call_set(&mut f, 100, 2, 0, [f32::NAN, 0.0, 0.0, 0.0], 4);
    call_set(&mut f, 100, 2, 0, [0.0, f32::INFINITY, 0.0, 0.0], 5);
    call_set(&mut f, 100, 2, 0, [0.0, 0.0, f32::NEG_INFINITY, 0.0], 6);
    call_set(&mut f, 110, 7, -1, [f32::NAN, 0.0, 0.0, 0.0], 7);
    f.const_i64(10, 100);
    f.const_i64(11, 2);
    f.call(en, 10);
    f.const_i64(20, 8);
    f.op2(Op::I64ExtendI32S, 21, 10);
    f.call(rep, 20);
    f.ret(0);
    let init = mb.add_func(FuncType::new([], []), f);
    mb.export_func("init", init);
    let module = mb.finish().unwrap();

    let mut m = Manifest::new("set4_mod", "1.0.0".parse().unwrap());
    m.permissions.shader = ShaderPermissions { fragment: true, ..Default::default() };
    m.permissions.namespaces = vec!["test".into(), "engine.shader".into()];
    m.meta = Some(
        json::parse(
            r#"{"shader":[{"abi":1,"name":"fx","kind":"effect","path":"shaders/fx.wgsl","fragment":"fs_main","params":[[0,0,0,0]]}]}"#,
        )
        .unwrap(),
    );
    let mut assets = BTreeMap::new();
    assets.insert("shaders/fx.wgsl".to_string(), EFFECT_WGSL.as_bytes().to_vec());
    let pkg = Package::write(&m, &module.encode(), &assets).unwrap();
    e.load_input(LoadInput::Package { label: "s.efmod", bytes: &pkg }).unwrap();

    let val = |tag: i64| reports.lock().unwrap().iter().filter(|(t, _)| *t == tag).map(|(_, v)| *v).collect::<Vec<_>>();
    assert_eq!(val(1), vec![ShaderStatus::Disabled as i64]);
    for tag in 2..=6 {
        assert_eq!(val(tag), vec![ShaderStatus::BadArgument as i64], "tag={tag}");
    }
    assert_eq!(val(7), vec![ShaderStatus::Unknown as i64]);
    assert_eq!(val(8), vec![ShaderStatus::Pending as i64]);

    e.run_frames(1, DT);
    let frame = e.resources().get::<RenderFrame>().unwrap();
    let scene = frame.d3.data::<Scene3DFrame>().expect("Scene3DFrame payload");
    assert_eq!(scene.shaders.effects.len(), 1);
    assert_eq!(scene.shaders.effects[0].params.slots[0], [1.0, 2.0, 3.0, 4.0]);
}

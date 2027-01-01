//! Format 2 package manifests, shared side types, golden format 1 bytes and `validate_systems`.

use std::collections::BTreeMap;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

use efemod::container;
use efemod::{
    MAX_SYSTEM_EXPORT_LEN, MAX_SYSTEMS, Manifest, Package, PackageError, ReadLimits, Role, Side, SystemDecl, SystemKind, Version,
    check_module, validate_systems,
};
use efevm::api::json::Value;
use efevm::{ApiType, FuncType, FunctionBuilder, Interface, Module, ModuleBuilder, Param, Provide, ValType};

// Exact canonical bytes produced by format 1 before A1 changed `Manifest`.
const GOLDEN_MIN_FORMAT1: &[u8] = &[
    55, 122, 188, 175, 39, 28, 0, 4, 15, 230, 40, 198, 117, 0, 0, 0, 0, 0, 0, 0, 97, 0, 0, 0, 0, 0, 0, 0, 2, 173, 231, 22, 224, 0, 101, 0,
    66, 93, 0, 61, 130, 128, 23, 28, 42, 144, 8, 134, 207, 164, 101, 207, 192, 195, 226, 144, 6, 97, 115, 120, 9, 88, 159, 6, 71, 2, 224,
    141, 250, 101, 38, 231, 78, 151, 210, 102, 176, 129, 6, 213, 229, 217, 236, 171, 243, 115, 51, 168, 195, 122, 159, 37, 23, 235, 185,
    81, 237, 4, 11, 184, 38, 212, 73, 231, 224, 0, 69, 70, 86, 77, 2, 0, 246, 133, 135, 118, 1, 5, 1, 1, 0, 1, 0, 3, 3, 1, 0, 1, 5, 3, 1,
    1, 4, 7, 8, 1, 4, 109, 97, 105, 110, 0, 0, 9, 4, 1, 1, 3, 0, 1, 4, 6, 0, 2, 9, 74, 43, 0, 7, 11, 2, 0, 1, 33, 33, 1, 0, 1, 1, 0, 12,
    102, 43, 0, 8, 10, 1, 154, 141, 236, 154, 233, 243, 149, 153, 0, 0, 5, 2, 17, 53, 0, 109, 0, 97, 0, 110, 0, 105, 0, 102, 0, 101, 0,
    115, 0, 116, 0, 46, 0, 106, 0, 115, 0, 111, 0, 110, 0, 0, 0, 109, 0, 111, 0, 100, 0, 117, 0, 108, 0, 101, 0, 46, 0, 101, 0, 102, 0,
    118, 0, 109, 0, 0, 0, 0, 0,
];

const GOLDEN_EXAMPLE_FORMAT1: &[u8] = &[
    55, 122, 188, 175, 39, 28, 0, 4, 188, 245, 30, 231, 87, 1, 0, 0, 0, 0, 0, 0, 230, 0, 0, 0, 0, 0, 0, 0, 70, 77, 64, 129, 224, 1, 107, 0,
    217, 93, 0, 61, 130, 128, 23, 28, 42, 144, 8, 134, 207, 164, 101, 207, 192, 195, 226, 144, 6, 97, 115, 120, 9, 88, 159, 6, 71, 2, 224,
    141, 250, 101, 38, 231, 78, 151, 210, 102, 176, 129, 6, 213, 229, 225, 0, 184, 103, 49, 132, 113, 30, 28, 135, 139, 184, 108, 255, 161,
    30, 192, 80, 235, 23, 13, 164, 195, 197, 195, 153, 13, 7, 151, 114, 69, 45, 189, 40, 61, 86, 81, 123, 1, 131, 127, 214, 12, 16, 0, 230,
    19, 186, 211, 14, 34, 29, 117, 6, 33, 46, 62, 41, 39, 150, 174, 10, 16, 176, 83, 69, 142, 48, 204, 79, 30, 219, 48, 253, 115, 220, 211,
    42, 245, 117, 4, 105, 107, 94, 179, 191, 203, 190, 77, 36, 15, 201, 38, 122, 118, 147, 148, 47, 228, 25, 169, 60, 72, 21, 88, 146, 133,
    70, 12, 204, 59, 37, 69, 222, 38, 79, 159, 197, 94, 207, 223, 104, 107, 6, 214, 151, 89, 186, 165, 155, 19, 82, 250, 6, 140, 206, 68,
    130, 68, 119, 14, 78, 154, 244, 110, 0, 15, 128, 98, 196, 225, 40, 14, 110, 191, 22, 167, 67, 109, 162, 43, 17, 87, 195, 169, 187, 82,
    215, 177, 65, 86, 253, 36, 101, 117, 0, 69, 70, 86, 77, 2, 0, 107, 201, 116, 51, 1, 9, 2, 2, 1, 1, 0, 1, 0, 1, 0, 2, 18, 1, 10, 101,
    110, 103, 105, 110, 101, 46, 108, 111, 103, 4, 105, 110, 102, 111, 0, 3, 3, 1, 1, 1, 5, 3, 1, 1, 4, 7, 8, 1, 4, 109, 97, 105, 110, 0,
    1, 9, 4, 1, 1, 3, 0, 13, 25, 0, 0, 1, 3, 114, 117, 110, 1, 7, 82, 117, 110, 32, 105, 116, 46, 1, 1, 120, 0, 1, 1, 114, 0, 0, 122, 224,
    1, 243, 0, 8, 93, 0, 3, 239, 251, 190, 73, 43, 224, 0, 0, 91, 49, 44, 50, 44, 51, 93, 1, 4, 6, 0, 5, 9, 128, 225, 94, 1, 16, 7, 0, 7,
    11, 5, 0, 1, 33, 33, 1, 0, 1, 1, 0, 1, 1, 0, 1, 33, 33, 1, 0, 1, 1, 0, 12, 129, 108, 94, 1, 129, 244, 7, 0, 8, 10, 1, 103, 135, 184,
    60, 249, 12, 51, 56, 175, 119, 210, 98, 64, 169, 203, 148, 233, 179, 109, 253, 0, 0, 5, 5, 17, 128, 153, 0, 109, 0, 97, 0, 110, 0, 105,
    0, 102, 0, 101, 0, 115, 0, 116, 0, 46, 0, 106, 0, 115, 0, 111, 0, 110, 0, 0, 0, 109, 0, 111, 0, 100, 0, 117, 0, 108, 0, 101, 0, 46, 0,
    101, 0, 102, 0, 118, 0, 109, 0, 0, 0, 97, 0, 115, 0, 115, 0, 101, 0, 116, 0, 115, 0, 47, 0, 90, 0, 101, 0, 100, 0, 46, 0, 116, 0, 120,
    0, 116, 0, 0, 0, 97, 0, 115, 0, 115, 0, 101, 0, 116, 0, 115, 0, 47, 0, 105, 0, 109, 0, 103, 0, 47, 0, 97, 0, 46, 0, 112, 0, 110, 0,
    103, 0, 0, 0, 97, 0, 115, 0, 115, 0, 101, 0, 116, 0, 115, 0, 47, 0, 105, 0, 116, 0, 101, 0, 109, 0, 115, 0, 46, 0, 106, 0, 115, 0, 111,
    0, 110, 0, 0, 0, 0, 0,
];

fn add_frame_fn(mb: &mut ModuleBuilder) -> u32 {
    let mut f = FunctionBuilder::new(1);
    f.ret(0);
    mb.add_func(FuncType::new([ValType::F32], []), f)
}

fn add_entity_fn(mb: &mut ModuleBuilder) -> u32 {
    let mut f = FunctionBuilder::new(3);
    f.ret(2);
    mb.add_func(FuncType::new([ValType::I64, ValType::F32, ValType::I64], [ValType::I64]), f)
}

fn add_init_fn(mb: &mut ModuleBuilder) -> u32 {
    let mut f = FunctionBuilder::new(0);
    f.ret(0);
    mb.add_func(FuncType::new([], []), f)
}

fn mixed_module() -> Module {
    let mut mb = ModuleBuilder::new();
    let score = add_frame_fn(&mut mb);
    let hud = add_frame_fn(&mut mb);
    let clock = add_frame_fn(&mut mb);
    let frame = add_frame_fn(&mut mb);
    let follow = add_entity_fn(&mut mb);
    let init = add_init_fn(&mut mb);
    mb.export_func("score_tick", score);
    mb.export_func("update_hud", hud);
    mb.export_func("update_clock", clock);
    mb.export_func("frame", frame);
    mb.export_func("follow_camera", follow);
    mb.export_func("init", init);
    mb.finish().unwrap()
}

fn decl(export: &str, kind: SystemKind, side: Side) -> SystemDecl {
    SystemDecl { export: export.into(), kind, side }
}

fn man_err(text: &str) -> String {
    match Manifest::from_json(text) {
        Err(PackageError::Manifest(m)) => m,
        other => panic!("expected manifest error for {text}, got {other:?}"),
    }
}

fn val_err(module: &Module, systems: &[SystemDecl]) -> String {
    match validate_systems(module, systems) {
        Err(PackageError::Manifest(m)) => m,
        other => panic!("expected validation error, got {other:?}"),
    }
}

fn base_v2_json(systems: &str) -> String {
    format!(
        "{{\n  \"format\": \"efmod\",\n  \"format_version\": 2,\n  \"id\": \"arena\",\n  \"version\": \"1.2.0\",\n  \"api_version\": 1,\n  \"systems\": {systems}\n}}\n"
    )
}

#[test]
fn format1_golden_bytes_are_unchanged() {
    let mut mb = ModuleBuilder::new();
    let mut f = FunctionBuilder::new(1);
    f.ret(0);
    let func = mb.add_func(FuncType::new([ValType::I32], [ValType::I32]), f);
    mb.export_func("main", func);
    mb.memory(1, Some(4));
    let min_bytes = Package::write(&Manifest::new("a", Version::new(0, 1, 0)), &mb.finish().unwrap().encode(), &BTreeMap::new()).unwrap();
    assert_eq!(min_bytes.as_slice(), GOLDEN_MIN_FORMAT1);

    let mut mb2 = ModuleBuilder::new();
    mb2.import("engine.log", "info", FuncType::new([ValType::I64, ValType::I64], []));
    let mut f2 = FunctionBuilder::new(1);
    f2.ret(0);
    let func2 = mb2.add_func(FuncType::new([ValType::I32], [ValType::I32]), f2);
    mb2.export_func("main", func2);
    mb2.memory(1, Some(4));
    mb2.interface(Interface {
        provides: vec![Provide {
            name: "run".into(),
            func: func2,
            doc: "Run it.".into(),
            params: vec![Param::new("x", ApiType::I32)],
            results: vec![Param::new("r", ApiType::I32)],
        }],
        ..Default::default()
    });
    let mut m = Manifest::new("inventory", Version::new(1, 2, 0));
    m.name = Some("Inventory".into());
    m.description = Some("Items, bags and a shop.".into());
    m.authors = vec!["Efe".into()];
    m.license = Some("MIT".into());
    m.game = Some("script_demo".into());
    m.permissions.namespaces = vec!["engine.log".into(), "engine.world".into()];
    m.permissions.budget = Some(2_000_000);
    m.permissions.memory_pages = Some(64);
    let mut assets = BTreeMap::new();
    assets.insert("items.json".to_string(), b"[1,2,3]".to_vec());
    assets.insert("img/a.png".to_string(), vec![7u8; 500]);
    assets.insert("Zed.txt".to_string(), b"z".to_vec());
    let ex_bytes = Package::write(&m, &mb2.finish().unwrap().encode(), &assets).unwrap();
    assert_eq!(ex_bytes.as_slice(), GOLDEN_EXAMPLE_FORMAT1);
    assert_eq!(m.format_version(), 1);
}

#[test]
fn side_runs_on_matrix_and_traits() {
    const _: bool = Side::Server.runs_on(Some(Role::Server));
    const _: bool = !Side::Server.runs_on(Some(Role::Client));
    assert_eq!(Side::default(), Side::Hybrid);

    let cases = [
        (Side::Server, Some(Role::Server), true),
        (Side::Server, Some(Role::Client), false),
        (Side::Server, None, true),
        (Side::Client, Some(Role::Server), false),
        (Side::Client, Some(Role::Client), true),
        (Side::Client, None, true),
        (Side::Hybrid, Some(Role::Server), true),
        (Side::Hybrid, Some(Role::Client), true),
        (Side::Hybrid, None, true),
    ];
    for (side, role, want) in cases {
        assert_eq!(side.runs_on(role), want, "{side:?} on {role:?}");
    }
    for side in [Side::Server, Side::Client, Side::Hybrid] {
        assert_eq!(Side::parse(side.as_str()), Some(side));
    }
    assert_eq!(Side::parse("server"), None);
    for kind in [SystemKind::Frame, SystemKind::Entity] {
        assert_eq!(SystemKind::parse(kind.as_str()), Some(kind));
    }
    assert_eq!(SystemKind::parse("Frame"), None);
}

#[test]
fn format2_exact_json_and_package_round_trip() {
    let mut m = Manifest::new("arena", Version::new(1, 2, 0));
    m.systems = vec![
        decl("score_tick", SystemKind::Frame, Side::Server),
        decl("update_hud", SystemKind::Frame, Side::Client),
        decl("update_clock", SystemKind::Frame, Side::Hybrid),
        decl("frame", SystemKind::Frame, Side::Hybrid),
        decl("follow_camera", SystemKind::Entity, Side::Client),
    ];
    assert_eq!(m.format_version(), 2);
    let expected = "{\n  \"format\": \"efmod\",\n  \"format_version\": 2,\n  \"id\": \"arena\",\n  \"version\": \"1.2.0\",\n  \"api_version\": 1,\n  \"systems\": [\n    { \"export\": \"score_tick\", \"kind\": \"frame\", \"side\": \"Server\" },\n    { \"export\": \"update_hud\", \"kind\": \"frame\", \"side\": \"Client\" },\n    { \"export\": \"update_clock\", \"kind\": \"frame\", \"side\": \"Hybrid\" },\n    { \"export\": \"frame\", \"kind\": \"frame\", \"side\": \"Hybrid\" },\n    { \"export\": \"follow_camera\", \"kind\": \"entity\", \"side\": \"Client\" }\n  ]\n}\n";
    assert_eq!(m.to_json(), expected);
    assert_eq!(Manifest::from_json(expected).unwrap(), m);

    let mb = mixed_module().encode();
    let bytes = Package::write(&m, &mb, &BTreeMap::new()).unwrap();
    let pkg = Package::read(&bytes, &ReadLimits::default()).unwrap();
    assert_eq!(pkg.manifest, m);
    assert_eq!(Package::write(&pkg.manifest, &pkg.module_bytes, &pkg.assets).unwrap(), bytes);

    // Explicit Hybrid alone still selects format version 2.
    let mut hybrid_only = Manifest::new("arena", Version::new(1, 0, 0));
    hybrid_only.systems = vec![decl("update_clock", SystemKind::Frame, Side::Hybrid)];
    assert_eq!(hybrid_only.format_version(), 2);
    assert!(hybrid_only.to_json().contains("\"format_version\": 2"));
    assert_eq!(Manifest::from_json(&hybrid_only.to_json()).unwrap(), hybrid_only);

    // `systems` appears before `meta` (which stays last).
    let mut with_meta = hybrid_only;
    with_meta.meta = Some(Value::Obj(vec![("k".into(), Value::Bool(true))]));
    let text = with_meta.to_json();
    assert!(text.find("\"systems\"").unwrap() < text.find("\"meta\"").unwrap(), "{text}");
    assert_eq!(Manifest::from_json(&text).unwrap(), with_meta);
}

#[test]
fn version_gates_and_reserved_fields() {
    let f1_systems =
        "{\n  \"format\": \"efmod\",\n  \"format_version\": 1,\n  \"id\": \"a\",\n  \"version\": \"1.0.0\",\n  \"systems\": []\n}\n";
    assert!(man_err(f1_systems).starts_with("systems:"));

    let f1_native =
        "{\n  \"format\": \"efmod\",\n  \"format_version\": 1,\n  \"id\": \"a\",\n  \"version\": \"1.0.0\",\n  \"native\": {}\n}\n";
    assert!(man_err(f1_native).starts_with("native:"));

    let f2_missing = "{\n  \"format\": \"efmod\",\n  \"format_version\": 2,\n  \"id\": \"a\",\n  \"version\": \"1.0.0\"\n}\n";
    assert!(man_err(f2_missing).starts_with("systems:"));

    assert!(man_err(&base_v2_json("[]")).starts_with("systems:"));

    let f2_native = "{\n  \"format\": \"efmod\",\n  \"format_version\": 2,\n  \"id\": \"a\",\n  \"version\": \"1.0.0\",\n  \"systems\": [{ \"export\": \"tick\", \"kind\": \"frame\", \"side\": \"Server\" }],\n  \"native\": {}\n}\n";
    assert!(man_err(f2_native).starts_with("native:"));

    let f3 = "{\n  \"format\": \"efmod\",\n  \"format_version\": 3,\n  \"id\": \"a\",\n  \"version\": \"1.0.0\"\n}\n";
    let err = man_err(f3);
    assert!(err.starts_with("native:") && err.contains("format_version 3"), "{err}");

    let f99 = "{\n  \"format\": \"efmod\",\n  \"format_version\": 99,\n  \"id\": \"a\",\n  \"version\": \"1.0.0\"\n}\n";
    assert!(man_err(f99).starts_with("format_version:"));
}

#[test]
fn strict_json_shape_for_systems() {
    let cases = [
        ("{}", "systems:"),
        ("\"tick\"", "systems:"),
        ("[\"tick\"]", "systems[0]:"),
        ("[{ \"kind\": \"frame\", \"side\": \"Server\" }]", "systems[0].export:"),
        ("[{ \"export\": \"tick\", \"side\": \"Server\" }]", "systems[0].kind:"),
        ("[{ \"export\": \"tick\", \"kind\": \"frame\" }]", "systems[0].side:"),
        ("[{ \"export\": 1, \"kind\": \"frame\", \"side\": \"Server\" }]", "systems[0].export:"),
        ("[{ \"export\": \"tick\", \"kind\": 1, \"side\": \"Server\" }]", "systems[0].kind:"),
        ("[{ \"export\": \"tick\", \"kind\": \"frame\", \"side\": 1 }]", "systems[0].side:"),
        ("[{ \"export\": \"tick\", \"kind\": \"frame\", \"side\": \"Server\", \"extra\": true }]", "systems[0]:"),
        ("[{ \"export\": \"tick\", \"kind\": \"startup\", \"side\": \"Server\" }]", "systems[0].kind:"),
        ("[{ \"export\": \"tick\", \"kind\": \"Frame\", \"side\": \"Server\" }]", "systems[0].kind:"),
        ("[{ \"export\": \"tick\", \"kind\": \"frame\", \"side\": \"server\" }]", "systems[0].side:"),
        ("[{ \"export\": \"tick\", \"kind\": \"frame\", \"side\": \"Both\" }]", "systems[0].side:"),
    ];
    for (systems, prefix) in cases {
        let msg = man_err(&base_v2_json(systems));
        assert!(msg.starts_with(prefix), "{systems}: got `{msg}`, want prefix `{prefix}`");
    }
    let dup_key = base_v2_json("[{ \"export\": \"tick\", \"export\": \"tick\", \"kind\": \"frame\", \"side\": \"Server\" }]");
    assert!(man_err(&dup_key).contains("JSON"));
}

#[test]
fn manifest_limits_names_reserved_and_duplicates() {
    let mut m = Manifest::new("arena", Version::new(1, 0, 0));
    m.systems = (0..MAX_SYSTEMS).map(|i| decl(&format!("sys_{i}"), SystemKind::Frame, Side::Server)).collect();
    assert!(m.validate().is_ok());
    assert_eq!(Manifest::from_json(&m.to_json()).unwrap(), m);

    m.systems.push(decl("sys_over", SystemKind::Frame, Side::Server));
    assert!(matches!(m.validate(), Err(PackageError::Manifest(s)) if s.starts_with("systems:")));
    assert!(man_err(&m.to_json()).starts_with("systems:"));

    let max_name = "a".repeat(MAX_SYSTEM_EXPORT_LEN);
    let too_long = "a".repeat(MAX_SYSTEM_EXPORT_LEN + 1);
    assert!(
        Manifest::from_json(&base_v2_json(&format!("[{{ \"export\": \"{max_name}\", \"kind\": \"frame\", \"side\": \"Client\" }}]")))
            .is_ok()
    );
    assert!(
        man_err(&base_v2_json(&format!("[{{ \"export\": \"{too_long}\", \"kind\": \"frame\", \"side\": \"Client\" }}]")))
            .starts_with("systems[0].export:")
    );

    for bad in ["", "1abc", "a-b", "a.b", "a b", "\u{e9}"] {
        let txt = base_v2_json(&format!("[{{ \"export\": \"{bad}\", \"kind\": \"frame\", \"side\": \"Server\" }}]"));
        assert!(man_err(&txt).starts_with("systems[0].export:"), "{bad}");
    }

    let init_txt = base_v2_json("[{ \"export\": \"init\", \"kind\": \"frame\", \"side\": \"Hybrid\" }]");
    let msg = man_err(&init_txt);
    assert!(msg.contains("init") && msg.contains("reserved"), "{msg}");

    let dup_same = "[{ \"export\": \"tick\", \"kind\": \"frame\", \"side\": \"Server\" }, { \"export\": \"tick\", \"kind\": \"frame\", \"side\": \"Client\" }]";
    assert!(man_err(&base_v2_json(dup_same)).contains("more than once"));

    let dup_kind = "[{ \"export\": \"tick\", \"kind\": \"frame\", \"side\": \"Server\" }, { \"export\": \"tick\", \"kind\": \"entity\", \"side\": \"Client\" }]";
    let msg = man_err(&base_v2_json(dup_kind));
    assert!(msg.contains("both") && msg.contains("frame") && msg.contains("entity"), "{msg}");
}

#[test]
fn validate_systems_enforces_all_module_rules() {
    let mut mb = ModuleBuilder::new();
    let imp = mb.import("engine.log", "tick", FuncType::new([ValType::F32], []));
    mb.export_func("imp_tick", imp);
    let g = mb.global(ValType::I32, false, 0);
    mb.export_global("g_tick", g);
    let init = add_init_fn(&mut mb);
    mb.export_func("init", init);
    mb.export_func("alias_init", init);
    let frame = add_frame_fn(&mut mb);
    mb.export_func("frame", frame);
    mb.export_func("alias_frame", frame);
    let s1 = add_frame_fn(&mut mb);
    mb.export_func("s1", s1);
    mb.export_func("s1_alias", s1);
    let prov = add_frame_fn(&mut mb);
    mb.export_func("prov_tick", prov);
    let bad_frame_void = add_init_fn(&mut mb);
    mb.export_func("bad_void", bad_frame_void);
    let mut f_ret = FunctionBuilder::new(1);
    f_ret.ret(0);
    let bad_frame_ret = mb.add_func(FuncType::new([ValType::F32], [ValType::F32]), f_ret);
    mb.export_func("bad_ret", bad_frame_ret);
    let mut f_ent_bad = FunctionBuilder::new(3);
    f_ent_bad.ret(0);
    let bad_ent = mb.add_func(FuncType::new([ValType::I64, ValType::F32, ValType::I64], []), f_ent_bad);
    mb.export_func("bad_ent", bad_ent);
    let good_ent = add_entity_fn(&mut mb);
    mb.export_func("good_ent", good_ent);
    mb.interface(Interface {
        provides: vec![Provide {
            name: "tick_api".into(),
            func: prov,
            doc: "Exposed provide.".into(),
            params: vec![Param::new("dt", ApiType::F32)],
            results: vec![],
        }],
        ..Default::default()
    });
    let module = mb.finish().unwrap();

    // Valid subset passes.
    assert!(
        validate_systems(&module, &[decl("s1", SystemKind::Frame, Side::Server), decl("good_ent", SystemKind::Entity, Side::Client)])
            .is_ok()
    );
    // Explicit `frame` passes.
    assert!(validate_systems(&module, &[decl("frame", SystemKind::Frame, Side::Client)]).is_ok());
    // Missing export.
    assert!(val_err(&module, &[decl("nope", SystemKind::Frame, Side::Server)]).contains("not exported"));
    // Global export.
    assert!(val_err(&module, &[decl("g_tick", SystemKind::Frame, Side::Server)]).contains("global"));
    // Imported function.
    assert!(val_err(&module, &[decl("imp_tick", SystemKind::Frame, Side::Server)]).contains("imported"));
    // Aliasing reserved `init`.
    assert!(val_err(&module, &[decl("alias_init", SystemKind::Frame, Side::Server)]).contains("init"));
    // Aliasing conventional `frame`.
    assert!(val_err(&module, &[decl("alias_frame", SystemKind::Frame, Side::Server)]).contains("frame"));
    // Aliasing another declared system.
    let alias_err = val_err(&module, &[decl("s1", SystemKind::Frame, Side::Server), decl("s1_alias", SystemKind::Frame, Side::Client)]);
    assert!(alias_err.contains("aliases") && alias_err.contains("s1"), "{alias_err}");
    // Conflict with section-13 provide.
    let prov_err = val_err(&module, &[decl("prov_tick", SystemKind::Frame, Side::Server)]);
    assert!(prov_err.contains("provide") && prov_err.contains("tick_api"), "{prov_err}");
    // Wrong signatures name export and expected signature.
    let e1 = val_err(&module, &[decl("bad_void", SystemKind::Frame, Side::Server)]);
    assert!(e1.contains("bad_void") && e1.contains("(f32) -> ()") && e1.contains("() -> ()"), "{e1}");
    let e2 = val_err(&module, &[decl("bad_ret", SystemKind::Frame, Side::Server)]);
    assert!(e2.contains("bad_ret") && e2.contains("(f32) -> ()") && e2.contains("(f32) -> f32"), "{e2}");
    let e3 = val_err(&module, &[decl("bad_ent", SystemKind::Entity, Side::Client)]);
    assert!(e3.contains("bad_ent") && e3.contains("(i64, f32, i64) -> i64") && e3.contains("-> ()"), "{e3}");

    // `Package::read` runs `check_module` -> `validate_systems` and includes mod id.
    let mut bad_m = Manifest::new("arena", Version::new(1, 0, 0));
    bad_m.permissions.namespaces = vec!["engine.log".into()];
    bad_m.systems = vec![decl("bad_void", SystemKind::Frame, Side::Server)];
    let raw = container::write(&[("manifest.json", bad_m.to_json().as_bytes()), ("module.efvm", &module.encode())]);
    match Package::read(&raw, &ReadLimits::default()) {
        Err(PackageError::Manifest(msg)) => {
            assert!(msg.contains("mod `arena`") && msg.contains("bad_void") && msg.contains("(f32) -> ()"), "{msg}");
        }
        other => panic!("expected Package::read manifest error, got {other:?}"),
    }

    // Legacy format 1 package with empty `systems` and mismatched implicit `frame` still passes `check_module`.
    let mut legacy_mb = ModuleBuilder::new();
    let bad_implicit_frame = add_init_fn(&mut legacy_mb);
    legacy_mb.export_func("frame", bad_implicit_frame);
    let legacy_mod = legacy_mb.finish().unwrap();
    let legacy_m = Manifest::new("legacy", Version::new(1, 0, 0));
    assert!(check_module(&legacy_m, &legacy_mod).is_ok());
}

#[test]
fn never_panics_on_mutated_format2_manifests() {
    let mut m = Manifest::new("arena", Version::new(1, 0, 0));
    m.systems = vec![decl("score_tick", SystemKind::Frame, Side::Server), decl("follow", SystemKind::Entity, Side::Client)];
    let base = m.to_json().into_bytes();
    let mut state: u64 = 0x5eed_cafe_1234_5678;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut ok = 0usize;
    for _ in 0..if cfg!(miri) { 30 } else { 1500 } {
        let mut buf = base.clone();
        if !buf.is_empty() {
            let idx = (next() as usize) % buf.len();
            match next() % 3 {
                0 => buf[idx] = (next() & 0xff) as u8,
                1 => {
                    buf.remove(idx);
                }
                _ => buf.insert(idx, (next() & 0xff) as u8),
            }
        }
        if Manifest::from_json(&String::from_utf8_lossy(&buf)).is_ok() {
            ok += 1;
        }
    }
    assert!(ok > 0, "some mutations should remain valid");
}

#[test]
fn format1_only_reader_rejects_format2_package() {
    /// Strict format-1-only manifest gate matching the pre-A1 reader contract.
    fn old_format1_only_accepts(manifest_json: &str) -> Result<(), String> {
        let root = efevm::api::json::parse(manifest_json).map_err(|e| format!("invalid JSON: {e}"))?;
        let Some(v) = root.get("format_version").and_then(Value::as_u64) else {
            return Err("missing integer format_version".into());
        };
        if v != 1 {
            return Err(format!("format_version {v} is not supported (format 1 only)"));
        }
        Ok(())
    }

    let module_bytes = mixed_module().encode();
    let cases = [
        vec![decl("score_tick", SystemKind::Frame, Side::Server), decl("update_hud", SystemKind::Frame, Side::Client)],
        vec![decl("update_clock", SystemKind::Frame, Side::Hybrid)],
    ];
    for systems in cases {
        let mut m = Manifest::new("arena", Version::new(1, 0, 0));
        m.systems = systems;
        let bytes = Package::write(&m, &module_bytes, &BTreeMap::new()).unwrap();
        let files = container::read(&bytes, &ReadLimits::default()).unwrap();
        let raw_manifest = files.iter().find(|e| e.name == "manifest.json").expect("manifest.json entry");
        let text = std::str::from_utf8(&raw_manifest.data).unwrap();
        let err = old_format1_only_accepts(text).expect_err("format-1-only reader must reject format-2 package");
        assert!(err.contains("format_version 2"), "{err}");
    }
}

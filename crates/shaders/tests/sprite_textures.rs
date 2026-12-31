//! Validation, permission, manifest, PNG asset handler, hot-reload and `engine.shader.set_texture`
//! tests for P4 sprite shader textures.
#![cfg(all(feature = "mods", not(target_arch = "wasm32")))]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use efeengine_core::efemod::{Manifest, Package, ShaderPermissions};
use efeengine_core::efevm::api::json;
use efeengine_core::efevm::{ApiType, FunctionBuilder, HostFn, HostOk, Module, ModuleBuilder};
use efeengine_core::engine::order;
use efeengine_core::mods::{Grant, LoadError, LoadInput, ModBody, ModError, ModItem, ModRequest, ModSource};
use efeengine_core::prelude::{Ctx, Engine, EngineConfig, Stage, TextureHandle};
use efeengine_core::render::{Image, encode_png};
use efeengine_core::scripting::ModuleId;
use efeengine_shaders::shader::{TrustLevel, validate_shader};
use efeengine_shaders::{
    MAX_SPRITE_TEXTURE_FILE_BYTES, ShaderAccess, ShaderCapabilities, ShaderDesc, ShaderKind, ShaderOwner, ShaderRegistry, ShaderStatus,
    SpriteBlend, SpriteFilter, SpriteTextureDesc, SpriteWrap, Stages, ensure_mod_bridge, ensure_registry,
};

const DT: f64 = 1.0 / 60.0;
const MIN_SPRITE_WGSL: &str = "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";
const TEX0_WGSL: &str = r"
@group(2) @binding(0) var tex0: texture_2d<f32>;
@group(2) @binding(1) var samp0: sampler;
@fragment fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return textureSample(tex0, samp0, uv);
}
";
const TEX0_AND_TEX2_WGSL: &str = r"
@group(2) @binding(0) var tex0: texture_2d<f32>;
@group(2) @binding(1) var samp0: sampler;
@group(2) @binding(4) var tex2: texture_2d<f32>;
@group(2) @binding(5) var samp2: sampler;
@fragment fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return textureSample(tex0, samp0, uv) * textureSample(tex2, samp2, uv);
}
";
const ALL_FOUR_WGSL: &str = r"
@group(2) @binding(0) var t0: texture_2d<f32>;
@group(2) @binding(1) var s0: sampler;
@group(2) @binding(2) var t1: texture_2d<f32>;
@group(2) @binding(3) var s1: sampler;
@group(2) @binding(4) var t2: texture_2d<f32>;
@group(2) @binding(5) var s2: sampler;
@group(2) @binding(6) var t3: texture_2d<f32>;
@group(2) @binding(7) var s3: sampler;
@fragment fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return textureSample(t0, s0, uv) + textureSample(t1, s1, uv) + textureSample(t2, s2, uv) + textureSample(t3, s3, uv);
}
";

fn sprite_tex_desc(name: &str, wgsl: &str, textures: Vec<SpriteTextureDesc>) -> ShaderDesc {
    ShaderDesc {
        name: name.into(),
        kind: ShaderKind::Sprite { blend: SpriteBlend::Alpha },
        wgsl: Arc::from(wgsl),
        vertex: None,
        fragment: Some("fs_main".into()),
        compute: None,
        params: Vec::new(),
        textures,
    }
}

fn slot() -> SpriteTextureDesc {
    SpriteTextureDesc::default()
}

fn solid_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..(w * h) {
        px.extend_from_slice(&rgba);
    }
    encode_png(w, h, &px)
}

fn empty_mod() -> Module {
    ModuleBuilder::new().finish().expect("empty module")
}

fn pack_raw(id: &str, version: &str, shader: ShaderPermissions, meta_json: &str, module: &Module, assets: &[(&str, &[u8])]) -> Vec<u8> {
    let mut m = Manifest::new(id, version.parse().expect("semver"));
    m.permissions.namespaces = vec!["engine.shader".into(), "test".into()];
    m.permissions.shader = shader;
    m.meta = Some(json::parse(meta_json).expect("meta json"));
    let mut map = BTreeMap::new();
    for &(k, v) in assets {
        map.insert(k.to_string(), v.to_vec());
    }
    Package::write(&m, &module.encode(), &map).expect("write efmod")
}

type Reports = Arc<Mutex<Vec<(i32, i32)>>>;

fn setup_engine(grant_shader: ShaderPermissions) -> (Engine, ShaderRegistry, Reports) {
    let mut engine = Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).expect("headless engine");
    let reg = ensure_registry(&mut engine);
    reg.add_capabilities(ShaderCapabilities { scene: true, sprite: true });
    ensure_mod_bridge(&mut engine).expect("mod bridge");

    let reports: Arc<Mutex<Vec<(i32, i32)>>> = Arc::new(Mutex::new(Vec::new()));
    let rep = Arc::clone(&reports);
    engine.define_namespace("test", 1, "testgame", "Test reporting.").expect("test ns");
    engine
        .register_host_fn(
            HostFn::new("test", "report").doc("Record (tag, status).").param("tag", ApiType::I32).param("status", ApiType::I32),
            move |_c, a, _r| {
                rep.lock().expect("reports lock").push((a.i32(0)?, a.i32(1)?));
                Ok(HostOk::Continue)
            },
        )
        .expect("register test.report");

    engine.set_mod_policy(move |_req: &ModRequest<'_>| {
        Ok(Grant { namespaces: vec!["test".into()], shader: grant_shader, ..Grant::default() })
    });
    (engine, reg, reports)
}

#[test]
fn validator_accepts_valid_group2_bindings_and_records_slot_mask() {
    let one = validate_shader(&sprite_tex_desc("t0", TEX0_WGSL, vec![slot()]), TrustLevel::Untrusted).expect("slot 0 valid");
    assert_eq!(one.texture_count, 1);
    assert_eq!(one.texture_slots, 0b0001);
    assert_eq!(one.required_access(), ShaderAccess { stages: Stages::FRAGMENT, loops: false, textures: true });

    let sparse = validate_shader(&sprite_tex_desc("t02", TEX0_AND_TEX2_WGSL, vec![slot(), slot(), slot()]), TrustLevel::Untrusted)
        .expect("0+2 valid");
    assert_eq!(sparse.texture_count, 3);
    assert_eq!(sparse.texture_slots, 0b0101);

    let all = validate_shader(&sprite_tex_desc("all", ALL_FOUR_WGSL, vec![slot(); 4]), TrustLevel::Untrusted).expect("all 4 valid");
    assert_eq!(all.texture_count, 4);
    assert_eq!(all.texture_slots, 0b1111);

    // Declared-but-unused slot is allowed and does not require `shader.textures`.
    let unused = validate_shader(&sprite_tex_desc("unused", MIN_SPRITE_WGSL, vec![slot(), slot()]), TrustLevel::Untrusted)
        .expect("declared unused allowed");
    assert_eq!(unused.texture_count, 2);
    assert_eq!(unused.texture_slots, 0);
    assert_eq!(unused.required_access(), ShaderAccess::stages(Stages::FRAGMENT));
}

#[test]
fn validator_rejects_bad_group2_types_bindings_undeclared_slots_and_other_kinds() {
    let bad_wgsl: &[(&str, &str)] = &[
        (
            "binding 8",
            "@group(2) @binding(8) var t: texture_2d<f32>; @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ),
        (
            "odd texture",
            "@group(2) @binding(1) var t: texture_2d<f32>; @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ),
        (
            "even sampler",
            "@group(2) @binding(0) var s: sampler; @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ),
        (
            "comparison sampler",
            "@group(2) @binding(1) var s: sampler_comparison; @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ),
        (
            "depth texture",
            "@group(2) @binding(0) var t: texture_depth_2d; @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ),
        (
            "array texture",
            "@group(2) @binding(0) var t: texture_2d_array<f32>; @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ),
        (
            "cube texture",
            "@group(2) @binding(0) var t: texture_cube<f32>; @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ),
        (
            "multisampled texture",
            "@group(2) @binding(0) var t: texture_multisampled_2d<f32>; @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ),
        (
            "storage texture",
            "@group(2) @binding(0) var t: texture_storage_2d<rgba8unorm, write>; @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ),
        (
            "u32 texture",
            "@group(2) @binding(0) var t: texture_2d<u32>; @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ),
        (
            "i32 texture",
            "@group(2) @binding(0) var t: texture_2d<i32>; @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ),
        (
            "3d texture",
            "@group(2) @binding(0) var t: texture_3d<f32>; @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ),
    ];
    for &(label, wgsl) in bad_wgsl {
        assert!(validate_shader(&sprite_tex_desc("bad", wgsl, vec![slot(); 4]), TrustLevel::Untrusted).is_err(), "accepted {label}");
    }

    // Undeclared slot (only 1 declared, shader uses slot 2).
    assert!(validate_shader(&sprite_tex_desc("undecl", TEX0_AND_TEX2_WGSL, vec![slot()]), TrustLevel::Untrusted).is_err());
    // More than 4 slots declared.
    assert!(validate_shader(&sprite_tex_desc("five", MIN_SPRITE_WGSL, vec![slot(); 5]), TrustLevel::Untrusted).is_err());
    // Non-sprite shaders may not declare texture slots or use group 2 textures.
    for kind in [ShaderKind::Effect { order: 0 }, ShaderKind::Material, ShaderKind::Compute] {
        let desc = ShaderDesc {
            name: "bad_kind".into(),
            kind,
            wgsl: Arc::from(MIN_SPRITE_WGSL),
            vertex: None,
            fragment: if matches!(kind, ShaderKind::Compute) { None } else { Some("fs_main".into()) },
            compute: if matches!(kind, ShaderKind::Compute) { Some("cs_main".into()) } else { None },
            params: Vec::new(),
            textures: vec![slot()],
        };
        assert!(validate_shader(&desc, TrustLevel::Untrusted).is_err(), "non-sprite accepted textures: {kind:?}");
    }
    let effect_g2 = ShaderDesc {
        name: "eff_g2".into(),
        kind: ShaderKind::Effect { order: 0 },
        wgsl: Arc::from(TEX0_WGSL),
        vertex: None,
        fragment: Some("fs_main".into()),
        compute: None,
        params: Vec::new(),
        textures: Vec::new(),
    };
    assert!(validate_shader(&effect_g2, TrustLevel::Untrusted).is_err());
}

#[test]
fn permissions_and_set_texture_guards() {
    let reg = ShaderRegistry::default();
    reg.add_capabilities(ShaderCapabilities { scene: true, sprite: true });

    // Trusted plugin shader needs no permission.
    let trusted = reg.register("game", sprite_tex_desc("t", TEX0_WGSL, vec![slot()])).expect("trusted");
    assert_eq!(reg.enable(trusted), ShaderStatus::Pending);
    assert_eq!(reg.set_texture(trusted, 0, TextureHandle { id: 7 }), ShaderStatus::Pending);
    assert_eq!(reg.set_texture(trusted, 1, TextureHandle { id: 9 }), ShaderStatus::BadArgument);
    assert_eq!(reg.sprite_snapshot()[&trusted].textures[0], TextureHandle { id: 7 });
    assert_eq!(reg.set_texture(trusted, 0, TextureHandle::NONE), ShaderStatus::Pending);
    assert_eq!(reg.sprite_snapshot()[&trusted].textures[0], TextureHandle::NONE);

    // Mod with fragment only: denied on enable and set_texture.
    let frag_only = ShaderAccess::stages(Stages::FRAGMENT);
    let m_denied = reg.register_mod(ModuleId(1), 1, "m1", frag_only, sprite_tex_desc("t", TEX0_WGSL, vec![slot()])).unwrap();
    assert_eq!(reg.enable(m_denied), ShaderStatus::Denied);
    assert_eq!(reg.set_texture(m_denied, 0, TextureHandle { id: 3 }), ShaderStatus::Denied);
    let reports = reg.drain_reports();
    assert!(reports.iter().any(|r| r.contains("shader.textures")), "{reports:?}");

    // Mod with textures only (no fragment): denied on enable mentioning shader.fragment.
    let tex_only = ShaderAccess { stages: Stages::NONE, loops: false, textures: true };
    let m_no_frag = reg.register_mod(ModuleId(2), 1, "m2", tex_only, sprite_tex_desc("t", TEX0_WGSL, vec![slot()])).unwrap();
    assert_eq!(reg.enable(m_no_frag), ShaderStatus::Denied);
    let reports = reg.drain_reports();
    assert!(reports.iter().any(|r| r.contains("shader.fragment")), "{reports:?}");

    // Mod with fragment + textures: allowed.
    let both = ShaderAccess { stages: Stages::FRAGMENT, loops: false, textures: true };
    let m_ok = reg.register_mod(ModuleId(3), 1, "m3", both, sprite_tex_desc("t", TEX0_WGSL, vec![slot()])).unwrap();
    assert_eq!(reg.enable(m_ok), ShaderStatus::Pending);
    assert_eq!(reg.set_texture(m_ok, 0, TextureHandle { id: 42 }), ShaderStatus::Pending);
    assert_eq!(reg.sprite_snapshot()[&m_ok].textures[0], TextureHandle { id: 42 });

    // Mod with no texture bindings needs only fragment.
    let m_plain = reg.register_mod(ModuleId(4), 1, "m4", frag_only, sprite_tex_desc("p", MIN_SPRITE_WGSL, Vec::new())).unwrap();
    assert_eq!(reg.enable(m_plain), ShaderStatus::Pending);

    // Unknown shader and non-sprite shader return Unknown / BadArgument.
    let eff = reg
        .register(
            "game",
            ShaderDesc {
                name: "e".into(),
                kind: ShaderKind::Effect { order: 0 },
                wgsl: Arc::from(MIN_SPRITE_WGSL),
                vertex: None,
                fragment: Some("fs_main".into()),
                compute: None,
                params: Vec::new(),
                textures: Vec::new(),
            },
        )
        .unwrap();
    assert_eq!(reg.set_texture(eff, 0, TextureHandle::NONE), ShaderStatus::BadArgument);
    assert_eq!(reg.set_texture(trusted, 99, TextureHandle::NONE), ShaderStatus::BadArgument);
}

#[test]
fn manifest_asset_limits_shared_paths_and_commit_order() {
    let grant = ShaderPermissions { fragment: true, textures: true, ..Default::default() };
    let (mut e, reg, _) = setup_engine(grant);
    let base_len = e.textures().len();

    // Commit order: shader BEFORE png (`a.wgsl`, `z.png`), and png BEFORE shader (`a_tex.png`, `z_sp.wgsl`).
    let png = solid_png(2, 2, [20, 40, 60, 255]);
    let meta_orders = r#"{"shader":[
        {"abi":1,"name":"first","kind":"sprite","path":"shaders/a.wgsl","fragment":"fs_main","textures":[{"path":"shaders/z.png","filter":"linear","wrap":"repeat"}]},
        {"abi":1,"name":"second","kind":"sprite","path":"shaders/z_sp.wgsl","fragment":"fs_main","textures":[{"path":"shaders/a_tex.png"}]}
    ]}"#;
    let pkg = pack_raw(
        "order",
        "1.0.0",
        grant,
        meta_orders,
        &empty_mod(),
        &[
            ("shaders/a.wgsl", TEX0_WGSL.as_bytes()),
            ("shaders/z.png", &png),
            ("shaders/z_sp.wgsl", TEX0_WGSL.as_bytes()),
            ("shaders/a_tex.png", &png),
        ],
    );
    let id = e.load_input(LoadInput::Package { label: "order.efmod", bytes: &pkg }).expect("load order mod").id();
    assert_eq!(e.textures().len(), base_len + 2);
    let first_id = reg.lookup(&ShaderOwner::Mod { module: id, generation: 1 }, "first").expect("first");
    let second_id = reg.lookup(&ShaderOwner::Mod { module: id, generation: 1 }, "second").expect("second");
    assert_eq!(reg.enable(first_id), ShaderStatus::Pending);
    assert_eq!(reg.enable(second_id), ShaderStatus::Pending);
    let snap = reg.sprite_snapshot();
    let h1 = snap[&first_id].textures[0];
    let h2 = snap[&second_id].textures[0];
    assert!(h1.id != 0 && h2.id != 0 && h1 != h2);
    assert!(e.textures().contains(h1) && e.textures().contains(h2));
    assert_eq!(snap[&first_id].source.texture_modes[0], (SpriteFilter::Linear, SpriteWrap::Repeat));
    assert_eq!(snap[&second_id].source.texture_modes[0], (SpriteFilter::Nearest, SpriteWrap::Clamp));

    // Shared 1024x1024 PNG (4 MiB decoded) across two shaders counts ONCE -> accepted.
    let big_1024 = solid_png(1024, 1024, [10, 20, 30, 255]);
    let meta_shared = r#"{"shader":[
        {"abi":1,"name":"s1","kind":"sprite","path":"shaders/s1.wgsl","fragment":"fs_main","textures":[{"path":"shaders/shared.png"}]},
        {"abi":1,"name":"s2","kind":"sprite","path":"shaders/s2.wgsl","fragment":"fs_main","textures":[{"path":"shaders/shared.png"}]}
    ]}"#;
    let shared_pkg = pack_raw(
        "shared",
        "1.0.0",
        grant,
        meta_shared,
        &empty_mod(),
        &[("shaders/s1.wgsl", TEX0_WGSL.as_bytes()), ("shaders/s2.wgsl", TEX0_WGSL.as_bytes()), ("shaders/shared.png", &big_1024)],
    );
    let sid = e.load_input(LoadInput::Package { label: "shared.efmod", bytes: &shared_pkg }).expect("shared 4 MiB accepted").id();
    assert_eq!(e.textures().len(), base_len + 3);
    let s1 = reg.lookup(&ShaderOwner::Mod { module: sid, generation: 2 }, "s1").unwrap();
    let s2 = reg.lookup(&ShaderOwner::Mod { module: sid, generation: 2 }, "s2").unwrap();
    assert_eq!(reg.enable(s1), ShaderStatus::Pending);
    assert_eq!(reg.enable(s2), ShaderStatus::Pending);
    assert_eq!(reg.sprite_snapshot()[&s1].textures[0], reg.sprite_snapshot()[&s2].textures[0]);

    // Refused packages must leave texture count unchanged.
    let before_bad = e.textures().len();

    // Two distinct 1024x1024 PNGs (8 MiB > 4 MiB).
    let meta_two_big = r#"{"shader":[
        {"abi":1,"name":"a","kind":"sprite","path":"shaders/a.wgsl","fragment":"fs_main","textures":[{"path":"shaders/a.png"},{"path":"shaders/b.png"}]}
    ]}"#;
    let two_big = pack_raw(
        "bad_total",
        "1.0.0",
        grant,
        meta_two_big,
        &empty_mod(),
        &[("shaders/a.wgsl", TEX0_WGSL.as_bytes()), ("shaders/a.png", &big_1024), ("shaders/b.png", &big_1024)],
    );
    assert!(e.load_input(LoadInput::Package { label: "bad_total.efmod", bytes: &two_big }).is_err());

    // Oversized header (1025x1 forged header; refused before decoding).
    let mut forged_1025 = png.clone();
    forged_1025[16..20].copy_from_slice(&1025u32.to_be_bytes());
    let meta_one = r#"{"shader":[{"abi":1,"name":"a","kind":"sprite","path":"shaders/a.wgsl","fragment":"fs_main","textures":[{"path":"shaders/t.png"}]}]}"#;
    let oversized = pack_raw(
        "bad_dim",
        "1.0.0",
        grant,
        meta_one,
        &empty_mod(),
        &[("shaders/a.wgsl", TEX0_WGSL.as_bytes()), ("shaders/t.png", &forged_1025)],
    );
    assert!(e.load_input(LoadInput::Package { label: "bad_dim.efmod", bytes: &oversized }).is_err());

    // Missing declared file.
    let missing = pack_raw("bad_miss", "1.0.0", grant, meta_one, &empty_mod(), &[("shaders/a.wgsl", TEX0_WGSL.as_bytes())]);
    assert!(e.load_input(LoadInput::Package { label: "bad_miss.efmod", bytes: &missing }).is_err());

    // Undeclared PNG under shaders/.
    let meta_no_tex = r#"{"shader":[{"abi":1,"name":"a","kind":"sprite","path":"shaders/a.wgsl","fragment":"fs_main"}]}"#;
    let undeclared = pack_raw(
        "bad_undec",
        "1.0.0",
        grant,
        meta_no_tex,
        &empty_mod(),
        &[("shaders/a.wgsl", MIN_SPRITE_WGSL.as_bytes()), ("shaders/extra.png", &png)],
    );
    assert!(e.load_input(LoadInput::Package { label: "bad_undec.efmod", bytes: &undeclared }).is_err());

    // Non-PNG bytes disguised as .png.
    let fake_jpeg = b"\xFF\xD8\xFF\xE0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00fakejpegpaddingbyteshere1234567890";
    let not_png = pack_raw(
        "bad_fmt",
        "1.0.0",
        grant,
        meta_one,
        &empty_mod(),
        &[("shaders/a.wgsl", TEX0_WGSL.as_bytes()), ("shaders/t.png", fake_jpeg)],
    );
    assert!(e.load_input(LoadInput::Package { label: "bad_fmt.efmod", bytes: &not_png }).is_err());

    // Truncated PNG (valid header, missing IDAT/IEND).
    let truncated = &png[..33];
    let trunc_pkg = pack_raw(
        "bad_trunc",
        "1.0.0",
        grant,
        meta_one,
        &empty_mod(),
        &[("shaders/a.wgsl", TEX0_WGSL.as_bytes()), ("shaders/t.png", truncated)],
    );
    assert!(e.load_input(LoadInput::Package { label: "bad_trunc.efmod", bytes: &trunc_pkg }).is_err());

    // Compressed file > MAX_SPRITE_TEXTURE_FILE_BYTES.
    let too_big_file = vec![0u8; MAX_SPRITE_TEXTURE_FILE_BYTES + 1];
    let big_file_pkg = pack_raw(
        "bad_file_sz",
        "1.0.0",
        grant,
        meta_one,
        &empty_mod(),
        &[("shaders/a.wgsl", TEX0_WGSL.as_bytes()), ("shaders/t.png", &too_big_file)],
    );
    assert!(e.load_input(LoadInput::Package { label: "bad_file_sz.efmod", bytes: &big_file_pkg }).is_err());

    // Bad manifest keys / non-sprite textures / >4 / bad path / bad filter / bad wrap.
    for bad_meta in [
        r#"{"shader":[{"abi":1,"name":"a","kind":"effect","path":"shaders/a.wgsl","fragment":"fs_main","textures":[{}]}]}"#,
        r#"{"shader":[{"abi":1,"name":"a","kind":"sprite","path":"shaders/a.wgsl","fragment":"fs_main","textures":[{},{},{},{},{}]}]}"#,
        r#"{"shader":[{"abi":1,"name":"a","kind":"sprite","path":"shaders/a.wgsl","fragment":"fs_main","textures":[{"bogus":1}]}]}"#,
        r#"{"shader":[{"abi":1,"name":"a","kind":"sprite","path":"shaders/a.wgsl","fragment":"fs_main","textures":[{"filter":"trilinear"}]}]}"#,
        r#"{"shader":[{"abi":1,"name":"a","kind":"sprite","path":"shaders/a.wgsl","fragment":"fs_main","textures":[{"wrap":"mirror"}]}]}"#,
        r#"{"shader":[{"abi":1,"name":"a","kind":"sprite","path":"shaders/a.wgsl","fragment":"fs_main","textures":[{"path":"other/a.png"}]}]}"#,
        r#"{"shader":[{"abi":1,"name":"a","kind":"sprite","path":"shaders/a.wgsl","fragment":"fs_main","textures":[{"path":"shaders/../a.png"}]}]}"#,
        r#"{"shader":[{"abi":1,"name":"a","kind":"sprite","path":"shaders/a.wgsl","fragment":"fs_main","textures":[{"path":"shaders/a.jpg"}]}]}"#,
    ] {
        let p = pack_raw("bad_meta", "1.0.0", grant, bad_meta, &empty_mod(), &[("shaders/a.wgsl", MIN_SPRITE_WGSL.as_bytes())]);
        assert!(e.load_input(LoadInput::Package { label: "bad_meta.efmod", bytes: &p }).is_err(), "accepted {bad_meta}");
    }

    assert_eq!(e.textures().len(), before_bad, "failed packages must not leak textures");
}

struct MutableSource {
    label: String,
    bytes: Arc<Mutex<Vec<u8>>>,
    dirty: Arc<std::sync::atomic::AtomicBool>,
}

impl ModSource for MutableSource {
    fn list(&mut self) -> Vec<ModItem> {
        vec![ModItem { label: self.label.clone(), body: ModBody::Package(self.bytes.lock().unwrap().clone()), user_provided: false }]
    }

    fn changed(&mut self) -> Vec<String> {
        if self.dirty.swap(false, std::sync::atomic::Ordering::SeqCst) { vec![self.label.clone()] } else { Vec::new() }
    }
}

#[test]
fn hot_reload_and_failed_reload_leave_no_textures_behind() {
    let grant = ShaderPermissions { fragment: true, textures: true, ..Default::default() };
    let (mut e, reg, _) = setup_engine(grant);
    let base = e.textures().len();

    let meta = r#"{"shader":[{"abi":1,"name":"sp","kind":"sprite","path":"shaders/sp.wgsl","fragment":"fs_main","textures":[{"path":"shaders/a.png"},{"path":"shaders/b.png"}]}]}"#;
    let png_for = |c: u8| solid_png(2, 2, [c, 10, 20, 255]);
    let pkg = |ver: &str, c: u8| {
        pack_raw(
            "reload_tex",
            ver,
            grant,
            meta,
            &empty_mod(),
            &[("shaders/sp.wgsl", TEX0_WGSL.as_bytes()), ("shaders/a.png", &png_for(c)), ("shaders/b.png", &png_for(c + 1))],
        )
    };

    let src_bytes = Arc::new(Mutex::new(pkg("1.0.0", 10)));
    let src_dirty = Arc::new(std::sync::atomic::AtomicBool::new(false));
    e.add_mod_source(MutableSource { label: "reload_tex.efmod".into(), bytes: src_bytes.clone(), dirty: src_dirty.clone() });
    let report = e.load_mods();
    assert_eq!(report.loaded.len(), 1, "{:?}", report.failed);
    let id = report.loaded[0].1;
    assert_eq!(e.textures().len(), base + 2);

    let mut prev_handles = Vec::new();
    let sid0 = reg.lookup(&ShaderOwner::Mod { module: id, generation: 1 }, "sp").unwrap();
    assert_eq!(reg.enable(sid0), ShaderStatus::Pending);
    prev_handles.extend_from_slice(&reg.sprite_snapshot()[&sid0].textures[..2]);

    // Three hot reloads in a row: texture count stays base + 2, old handles are gone.
    for (n, c) in [(2u64, 20u8), (3, 30), (4, 40)] {
        *src_bytes.lock().unwrap() = pkg(&format!("1.{n}.0"), c);
        src_dirty.store(true, std::sync::atomic::Ordering::SeqCst);
        e.run_frames(1, 0.3);
        assert_eq!(e.textures().len(), base + 2, "leak on reload {n}");
        for old in &prev_handles {
            assert!(!e.textures().contains(*old), "old handle {old:?} still live after reload {n}");
        }
        let sid = reg.lookup(&ShaderOwner::Mod { module: id, generation: n }, "sp").unwrap();
        assert_eq!(reg.enable(sid), ShaderStatus::Pending);
        prev_handles = reg.sprite_snapshot()[&sid].textures[..2].to_vec();
    }

    // Failed in-place hot reload (oversized header): old version and exact handles stay untouched.
    let mut bad_png = png_for(50);
    bad_png[16..20].copy_from_slice(&1025u32.to_be_bytes());
    let bad_pkg = pack_raw(
        "reload_tex",
        "1.9.0",
        grant,
        meta,
        &empty_mod(),
        &[("shaders/sp.wgsl", TEX0_WGSL.as_bytes()), ("shaders/a.png", &bad_png), ("shaders/b.png", &png_for(51))],
    );
    *src_bytes.lock().unwrap() = bad_pkg.clone();
    src_dirty.store(true, std::sync::atomic::Ordering::SeqCst);
    e.run_frames(1, 0.3);
    assert_eq!(e.textures().len(), base + 2);
    for h in &prev_handles {
        assert!(e.textures().contains(*h), "old handle lost after failed in-place reload");
    }

    // Failed replacement reload (oversized header): rolls back with no leaked textures.
    let err = e.reload_mod_input(LoadInput::Package { label: "reload_tex.efmod", bytes: &bad_pkg }).unwrap_err();
    assert!(matches!(err, LoadError::Mod(ModError::ReloadFailed { restored: true, .. })), "{err:?}");
    assert_eq!(e.textures().len(), base + 2);
    let restored_mod = e.scripting().module_id("reload_tex").unwrap();
    let restored_sid = reg.lookup(&ShaderOwner::Mod { module: restored_mod, generation: 5 }, "sp").unwrap();
    assert_eq!(reg.enable(restored_sid), ShaderStatus::Pending);
    let restored_handles = reg.sprite_snapshot()[&restored_sid].textures[..2].to_vec();
    for h in &restored_handles {
        assert!(e.textures().contains(*h), "restored handle {h:?} missing after rollback");
    }

    // Unload removes every texture owned by the mod.
    e.unload_mods();
    assert_eq!(e.textures().len(), base);
}

#[test]
fn script_set_texture_validates_ids_slots_and_cross_mod_isolation() {
    let grant = ShaderPermissions { fragment: true, textures: true, ..Default::default() };
    let (mut e, reg, reports) = setup_engine(grant);
    let idx = e.api_index();
    let ns = idx.namespaces.iter().find(|n| n.name == "engine.shader").expect("engine.shader ns");
    assert_eq!(ns.version, 2);
    assert!(idx.function("engine.shader", "set_texture").is_some());

    let game_tex = e.textures_mut().add(Image::solid(2, 2, [255, 0, 0, 255]));
    let en_ty = idx.function("engine.shader", "enable").unwrap().func_type();
    let st_ty = idx.function("engine.shader", "set_texture").unwrap().func_type();
    let rep_ty = idx.function("test", "report").unwrap().func_type();

    // Mod A owns a private shader PNG (slot 0 of `a_sp`).
    let meta_a = r#"{"shader":[{"abi":1,"name":"a_sp","kind":"sprite","path":"shaders/a.wgsl","fragment":"fs_main","textures":[{"path":"shaders/priv.png"}]}]}"#;
    let pkg_a = pack_raw(
        "mod_a",
        "1.0.0",
        grant,
        meta_a,
        &empty_mod(),
        &[("shaders/a.wgsl", TEX0_WGSL.as_bytes()), ("shaders/priv.png", &solid_png(2, 2, [0, 255, 0, 255]))],
    );
    let mod_a_id = e.load_input(LoadInput::Package { label: "mod_a.efmod", bytes: &pkg_a }).unwrap().id();
    let a_shader = reg.lookup(&ShaderOwner::Mod { module: mod_a_id, generation: 1 }, "a_sp").unwrap();
    assert_eq!(reg.enable(a_shader), ShaderStatus::Pending);
    let priv_tex = reg.sprite_snapshot()[&a_shader].textures[0];
    assert_ne!(priv_tex.id, 0);

    // Mod B tries valid game_tex, invalid slot (-1, 1), negative tex (-1), unknown tex (9999),
    // Mod A's private tex, foreign shader name, and clearing to 0.
    let mut mb = ModuleBuilder::new();
    let en = mb.import("engine.shader", "enable", en_ty);
    let set_tex = mb.import("engine.shader", "set_texture", st_ty);
    let rep = mb.import("test", "report", rep_ty);
    mb.memory(1, None);
    mb.data(100, b"b_sp");
    mb.data(120, b"a_sp");

    let mut f = FunctionBuilder::new(40);
    f.const_i64(10, 100);
    f.const_i64(11, 4);
    f.call(en, 10);

    let call_st = |f: &mut FunctionBuilder, name_ptr: i64, name_len: i64, slot: i32, tex: i32, tag: i32| {
        f.const_i64(10, name_ptr);
        f.const_i64(11, name_len);
        f.const_i32(12, slot);
        f.const_i32(13, tex);
        f.call(set_tex, 10);
        f.const_i32(20, tag);
        f.mov(21, 10);
        f.call(rep, 20);
    };
    call_st(&mut f, 100, 4, 0, game_tex.id as i32, 1); // ok (Pending = 1)
    call_st(&mut f, 100, 4, -1, game_tex.id as i32, 2); // BadArgument = 6
    call_st(&mut f, 100, 4, 1, game_tex.id as i32, 3); // BadArgument = 6
    call_st(&mut f, 100, 4, 0, -5, 4); // BadArgument = 6
    call_st(&mut f, 100, 4, 0, 99999, 5); // BadArgument = 6
    call_st(&mut f, 100, 4, 0, priv_tex.id as i32, 6); // BadArgument = 6 (other mod's private PNG)
    call_st(&mut f, 120, 4, 0, game_tex.id as i32, 7); // Unknown = 3 (other mod's shader)
    call_st(&mut f, 100, 4, 0, 0, 8); // ok (clears to NONE, Pending = 1)
    f.ret(0);
    let fi = mb.add_func(efeengine_core::efevm::FuncType::new([efeengine_core::efevm::ValType::F32], []), f);
    mb.export_func("frame", fi);
    let mod_b = mb.finish().expect("mod_b module");

    let meta_b = r#"{"shader":[{"abi":1,"name":"b_sp","kind":"sprite","path":"shaders/b.wgsl","fragment":"fs_main","textures":[{}]}]}"#;
    let pkg_b = pack_raw("mod_b", "1.0.0", grant, meta_b, &mod_b, &[("shaders/b.wgsl", TEX0_WGSL.as_bytes())]);
    let mod_b_id = e.load_input(LoadInput::Package { label: "mod_b.efmod", bytes: &pkg_b }).unwrap().id();

    let check_bound = Arc::new(Mutex::new(Vec::new()));
    let cb = Arc::clone(&check_bound);
    let reg_c = reg.clone();
    e.add_system(Stage::Update, move |_cx: &mut Ctx<'_>| {
        let b_shader = reg_c.lookup(&ShaderOwner::Mod { module: mod_b_id, generation: 2 }, "b_sp").unwrap();
        cb.lock().unwrap().push(reg_c.sprite_snapshot()[&b_shader].textures[0]);
    })
    .order(order::SCRIPTS + 1);

    e.run_frames(1, DT);
    assert_eq!(
        *reports.lock().unwrap(),
        vec![(1, 1), (2, 6), (3, 6), (4, 6), (5, 6), (6, 6), (7, 3), (8, 1)],
        "unexpected statuses from engine.shader.set_texture"
    );
    assert_eq!(check_bound.lock().unwrap()[0], TextureHandle::NONE, "tag 8 must clear back to NONE");
}

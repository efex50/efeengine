//! Tests for `efeengine-shader-build`: `efe::` contract imports, determinism, stripping, and
//! rejection of traversal, collisions, cycles, invalid WGSL, and limit violations.

use std::collections::BTreeMap;

use efeengine_shader_build::{MAX_SHADER_ASSETS, MAX_SHADER_SOURCE_BYTES, ShaderBuildError, compile_mod_assets};

const EFFECT_FX: &str = r"
import efe::view::view;
import efe::effect::{EffectIn, scene_color, scene_depth, scene_sampler, params};
import package::a_help::a_fn;
import package::b_help::b_fn;
import package::c_help::c_fn;
import package::d_help::d_fn;

@fragment
fn fs_main(input: EffectIn) -> @location(0) vec4<f32> {
    let base = textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0);
    let d = textureLoad(scene_depth, vec2<i32>(input.position.xy), 0).x;
    let s = a_fn(d) + b_fn(view.eye_exposure.w) + c_fn(params.slots[0].x) + d_fn(0.5);
    return vec4<f32>(base.rgb * s, 1.0);
}
";

const MATERIAL_FX: &str = r"
import efe::view::view;
import efe::material::{VertexOut, material, base_texture, base_sampler, params};

@fragment
fn fs_mat(input: VertexOut) -> @location(0) vec4<f32> {
    let base = textureSample(base_texture, base_sampler, input.uv) * material.base_color;
    let tint = params.slots[0].rgb * view.eye_exposure.w;
    return vec4<f32>(base.rgb * tint, 1.0);
}
";

#[test]
fn compiles_efe_effect_and_material_deterministically_and_strips_helpers() {
    let make = || {
        let mut assets = BTreeMap::new();
        assets.insert("shaders/effect.wesl".into(), EFFECT_FX.as_bytes().to_vec());
        assets.insert("shaders/sub/mat.wesl".into(), MATERIAL_FX.as_bytes().to_vec());
        assets.insert(
            "shaders/a_help.wesl".into(),
            b"fn a_fn(x: f32) -> f32 { return x; }\nfn dead_unused() -> f32 { return 9.0; }\n".to_vec(),
        );
        assets.insert("shaders/b_help.wesl".into(), b"fn b_fn(x: f32) -> f32 { return x; }\nfn helper() -> f32 { return 1.0; }\n".to_vec());
        assets.insert("shaders/c_help.wesl".into(), b"fn c_fn(x: f32) -> f32 { return x; }\nfn helper() -> f32 { return 2.0; }\n".to_vec());
        assets.insert("shaders/d_help.wesl".into(), b"fn d_fn(x: f32) -> f32 { return x; }\n".to_vec());
        assets.insert("data/keep.txt".into(), b"keep".to_vec());
        assets
    };

    let mut first = make();
    compile_mod_assets(&mut first).expect("compiles");
    let keys: Vec<&str> = first.keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["data/keep.txt", "shaders/effect.wgsl", "shaders/sub/mat.wgsl"]);
    let effect_wgsl = std::str::from_utf8(&first["shaders/effect.wgsl"]).unwrap();
    assert!(effect_wgsl.contains("fn fs_main"));
    assert!(!effect_wgsl.contains("dead_unused"));
    assert_eq!(&first["data/keep.txt"], b"keep");

    for _ in 0..10 {
        let mut again = make();
        compile_mod_assets(&mut again).expect("compiles");
        assert_eq!(first, again);
    }
}

#[test]
fn leaves_assets_without_shaders_untouched() {
    let mut assets = BTreeMap::new();
    assets.insert("data/items.json".into(), b"{\"a\":1}".to_vec());
    assets.insert("textures/icon.bin".into(), vec![0, 1, 2, 3]);
    let before = assets.clone();
    compile_mod_assets(&mut assets).expect("ok");
    assert_eq!(assets, before);
}

#[test]
fn rejects_path_traversal_and_wesl_outside_shaders() {
    for bad in [
        "shaders/../escape.wesl",
        "../shaders/escape.wesl",
        "/shaders/abs.wesl",
        "shaders/a\\b.wesl",
        "shaders/./dot.wesl",
        "shaders//empty.wesl",
        "other/foo.wesl",
        "foo.wesl",
    ] {
        let mut assets = BTreeMap::new();
        assets.insert(bad.to_string(), b"fn f() {}".to_vec());
        let err = compile_mod_assets(&mut assets).unwrap_err();
        assert!(matches!(err, ShaderBuildError::InvalidPath { .. }), "{bad}: {err:?}");
    }

    // Relative import escaping `shaders/`.
    let mut assets = BTreeMap::new();
    assets.insert(
        "shaders/sub/fx.wesl".into(),
        b"import super::super::super::secret::x;\n@fragment fn fs() -> @location(0) vec4<f32> { return vec4<f32>(x); }".to_vec(),
    );
    assert!(matches!(compile_mod_assets(&mut assets), Err(ShaderBuildError::InvalidPath { .. })));

    // External package other than `efe`.
    let mut assets = BTreeMap::new();
    assets.insert(
        "shaders/fx.wesl".into(),
        b"import other::thing::x;\n@fragment fn fs() -> @location(0) vec4<f32> { return vec4<f32>(x); }".to_vec(),
    );
    assert!(matches!(compile_mod_assets(&mut assets), Err(ShaderBuildError::Compile { .. })));
}

#[test]
fn rejects_collisions() {
    let mut assets = BTreeMap::new();
    assets.insert("shaders/fx.wesl".into(), b"@fragment fn fs() -> @location(0) vec4<f32> { return vec4<f32>(0.0); }".to_vec());
    assets.insert("shaders/fx.wgsl".into(), b"@fragment fn fs() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }".to_vec());
    assert!(matches!(compile_mod_assets(&mut assets), Err(ShaderBuildError::Collision { .. })));

    let mut assets = BTreeMap::new();
    assets.insert("shaders/Fx.wesl".into(), b"fn a() -> f32 { return 1.0; }".to_vec());
    assets.insert("shaders/fx.wesl".into(), b"fn b() -> f32 { return 2.0; }".to_vec());
    assert!(matches!(compile_mod_assets(&mut assets), Err(ShaderBuildError::Collision { .. })));
}

#[test]
fn rejects_module_cycles() {
    // 3-module cycle.
    let mut assets = BTreeMap::new();
    assets.insert("shaders/a.wesl".into(), b"import package::b::fb;\nfn fa() -> f32 { return fb(); }".to_vec());
    assets.insert("shaders/b.wesl".into(), b"import package::c::fc;\nfn fb() -> f32 { return fc(); }".to_vec());
    assets.insert("shaders/c.wesl".into(), b"import package::a::fa;\nfn fc() -> f32 { return fa(); }".to_vec());
    assert!(matches!(compile_mod_assets(&mut assets), Err(ShaderBuildError::Cycle { .. })));

    // Self-import cycle.
    let mut assets = BTreeMap::new();
    assets.insert("shaders/self_mod.wesl".into(), b"import package::self_mod::f;\nfn f() -> f32 { return 1.0; }".to_vec());
    assert!(matches!(compile_mod_assets(&mut assets), Err(ShaderBuildError::Cycle { .. })));

    // Re-export cycle.
    let mut assets = BTreeMap::new();
    assets.insert("shaders/a.wesl".into(), b"public import package::b::x;\n".to_vec());
    assets.insert("shaders/b.wesl".into(), b"public import package::a::x;\n".to_vec());
    assert!(matches!(compile_mod_assets(&mut assets), Err(ShaderBuildError::Cycle { .. })));
}

#[test]
fn rejects_invalid_existing_wgsl_and_limits() {
    let mut assets = BTreeMap::new();
    assets.insert("shaders/broken.wgsl".into(), b"not valid wgsl".to_vec());
    assert!(matches!(compile_mod_assets(&mut assets), Err(ShaderBuildError::Validate { .. })));

    let mut assets = BTreeMap::new();
    for i in 0..=MAX_SHADER_ASSETS {
        assets.insert(format!("shaders/s{i}.wesl"), b"@fragment fn fs() -> @location(0) vec4<f32> { return vec4<f32>(0.0); }".to_vec());
    }
    assert!(matches!(compile_mod_assets(&mut assets), Err(ShaderBuildError::Limit { .. })));

    let mut assets = BTreeMap::new();
    assets.insert("shaders/big.wesl".into(), vec![b' '; MAX_SHADER_SOURCE_BYTES + 1]);
    assert!(matches!(compile_mod_assets(&mut assets), Err(ShaderBuildError::Limit { .. })));
}

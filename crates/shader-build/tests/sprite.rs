//! Tests for the `efe::sprite` fragment-only ABI contract, stripping, determinism,
//! Naga validation, and mod asset packing via `compile_mod_assets`.

use std::collections::BTreeMap;

use efeengine_shader_build::{EFE_SPRITE, compile_mod_assets, compile_sources};
use naga::{
    AddressSpace, ArraySize, Binding, BuiltIn, Interpolation, Module, ResourceBinding, Sampling, ScalarKind, ShaderStage, TypeInner,
    VectorSize,
};

const SPRITE_WITH_PARAMS: &str = r"
import efe::sprite::{SpriteIn, params};
import package::helper::pulse;

@fragment
fn fs_main(input: SpriteIn) -> @location(0) vec4<f32> {
    let p = input.position.xy * 0.0 + input.uv + input.world * 0.01;
    let tint = input.color * params.slots[0];
    let free = input.data0 + input.data1;
    let k = pulse(p.x + p.y + free.x);
    return vec4<f32>(tint.rgb * k, tint.a);
}
";

const SPRITE_WITHOUT_PARAMS_IMPORT: &str = r"
import efe::sprite::SpriteIn;

@fragment
fn fs_main(input: SpriteIn) -> @location(0) vec4<f32> {
    let d = length(input.uv - vec2<f32>(0.5, 0.5));
    let alpha = clamp(1.0 - d * 2.0, 0.0, 1.0);
    return vec4<f32>(input.color.rgb, input.color.a * alpha);
}
";

const SPRITE_UNUSED_PARAMS_IMPORT: &str = r"
import efe::sprite::{SpriteIn, params};

@fragment
fn fs_main(input: SpriteIn) -> @location(0) vec4<f32> {
    return input.color * vec4<f32>(input.uv, 1.0, 1.0);
}
";

const SPRITE_SUBSET_AND_PARAMS: &str = r"
import efe::sprite::{Params, params};

struct SmallIn {
    @location(0) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
}

fn read_gain(p: Params) -> f32 {
    return p.slots[0].x;
}

@fragment
fn fs_main(input: SmallIn) -> @location(0) vec4<f32> {
    let gain = read_gain(params);
    return vec4<f32>(input.color.rgb * input.uv.x * gain, input.color.a);
}
";

const HELPER_MOD: &str = r"
fn pulse(x: f32) -> f32 {
    return 0.5 + 0.5 * sin(x);
}

fn dead_unused() -> f32 {
    return 42.0;
}
";

fn parse_and_validate(wgsl: &str) -> Module {
    let module = naga::front::wgsl::parse_str(wgsl).unwrap_or_else(|e| panic!("wgsl parse failed:\n{}", e.emit_to_string(wgsl)));
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
        .validate(&module)
        .unwrap_or_else(|e| panic!("wgsl validation failed:\n{}", e.emit_to_string(wgsl)));
    module
}

fn assert_vec_f32(module: &Module, ty: naga::Handle<naga::Type>, expected_size: VectorSize) {
    assert_eq!(
        module.types[ty].inner,
        TypeInner::Vector { size: expected_size, scalar: naga::Scalar { kind: ScalarKind::Float, width: 4 } }
    );
}

fn assert_sprite_in_abi(module: &Module) {
    assert_eq!(module.entry_points.len(), 1);
    let ep = &module.entry_points[0];
    assert_eq!(ep.stage, ShaderStage::Fragment);
    assert_eq!(ep.name, "fs_main");
    assert_eq!(ep.function.arguments.len(), 1);

    let arg_ty = ep.function.arguments[0].ty;
    let TypeInner::Struct { members, .. } = &module.types[arg_ty].inner else {
        panic!("expected SpriteIn struct argument");
    };
    assert_eq!(members.len(), 6);

    let expected: &[(Binding, VectorSize)] = &[
        (Binding::BuiltIn(BuiltIn::Position { invariant: false }), VectorSize::Quad),
        (
            Binding::Location {
                location: 0,
                interpolation: Some(Interpolation::Perspective),
                sampling: Some(Sampling::Center),
                blend_src: None,
                per_primitive: false,
            },
            VectorSize::Bi,
        ),
        (
            Binding::Location {
                location: 1,
                interpolation: Some(Interpolation::Perspective),
                sampling: Some(Sampling::Center),
                blend_src: None,
                per_primitive: false,
            },
            VectorSize::Bi,
        ),
        (
            Binding::Location {
                location: 2,
                interpolation: Some(Interpolation::Perspective),
                sampling: Some(Sampling::Center),
                blend_src: None,
                per_primitive: false,
            },
            VectorSize::Quad,
        ),
        (
            Binding::Location {
                location: 3,
                interpolation: Some(Interpolation::Perspective),
                sampling: Some(Sampling::Center),
                blend_src: None,
                per_primitive: false,
            },
            VectorSize::Quad,
        ),
        (
            Binding::Location {
                location: 4,
                interpolation: Some(Interpolation::Perspective),
                sampling: Some(Sampling::Center),
                blend_src: None,
                per_primitive: false,
            },
            VectorSize::Quad,
        ),
    ];

    for (member, (expected_binding, expected_size)) in members.iter().zip(expected.iter()) {
        assert_eq!(member.binding.as_ref(), Some(expected_binding), "member {:?}", member.name);
        assert_vec_f32(module, member.ty, *expected_size);
    }

    let result = ep.function.result.as_ref().expect("fragment output");
    assert_eq!(
        result.binding,
        Some(Binding::Location {
            location: 0,
            interpolation: Some(Interpolation::Perspective),
            sampling: Some(Sampling::Center),
            blend_src: None,
            per_primitive: false,
        })
    );
    assert_vec_f32(module, result.ty, VectorSize::Quad);
}

fn assert_only_params_binding(module: &Module) {
    let bound: Vec<_> = module.global_variables.iter().filter(|(_, gv)| gv.binding.is_some()).collect();
    assert_eq!(bound.len(), 1, "expected only params binding, got {bound:?}");
    let (_, gv) = bound[0];
    assert_eq!(gv.binding, Some(ResourceBinding { group: 1, binding: 0 }));
    assert_eq!(gv.space, AddressSpace::Uniform);
    let TypeInner::Struct { members, span } = &module.types[gv.ty].inner else {
        panic!("expected uniform Params struct");
    };
    assert_eq!(*span, 256);
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].name.as_deref(), Some("slots"));
    let TypeInner::Array { base, size, stride } = module.types[members[0].ty].inner else {
        panic!("expected array<vec4<f32>, 16>");
    };
    assert_vec_f32(module, base, VectorSize::Quad);
    assert_eq!(size, ArraySize::Constant(std::num::NonZeroU32::new(16).unwrap()));
    assert_eq!(stride, 16);
}

fn assert_no_view_contract(wgsl: &str) {
    assert!(!wgsl.contains("@group(0)"), "{wgsl}");
    assert!(!wgsl.contains("var<uniform> view"), "{wgsl}");
    assert!(!wgsl.contains("efe_view_view"), "{wgsl}");
    assert!(!wgsl.contains("struct View"), "{wgsl}");
    assert!(!wgsl.contains("efe_view_View"), "{wgsl}");
    assert!(!wgsl.contains("struct Light"), "{wgsl}");
    assert!(!wgsl.contains("efe_view_Light"), "{wgsl}");
}

fn assert_no_bindings(module: &Module, wgsl: &str) {
    let bound: Vec<_> = module.global_variables.iter().filter(|(_, gv)| gv.binding.is_some()).collect();
    assert!(bound.is_empty(), "expected no bindings, got {bound:?}\n{wgsl}");
    assert!(!wgsl.contains("@group"), "{wgsl}");
    assert!(!wgsl.contains("@binding"), "{wgsl}");
    assert!(!wgsl.contains("view"), "{wgsl}");
    assert!(!wgsl.contains("params"), "{wgsl}");
    assert!(!wgsl.contains("Params"), "{wgsl}");
    assert!(!wgsl.contains("View"), "{wgsl}");
    assert!(!wgsl.contains("Light"), "{wgsl}");
}

#[test]
fn efe_sprite_constant_exposes_expected_contract() {
    assert!(EFE_SPRITE.contains("public struct SpriteIn"));
    assert!(EFE_SPRITE.contains("@group(1) @binding(0) public var<uniform> params: Params;"));
    for slot in 0..4 {
        let tb = slot * 2;
        let sb = tb + 1;
        assert!(EFE_SPRITE.contains(&format!("@group(2) @binding({tb}) public var tex{slot}: texture_2d<f32>;")));
        assert!(EFE_SPRITE.contains(&format!("@group(2) @binding({sb}) public var samp{slot}: sampler;")));
    }
}

#[test]
fn sprite_with_params_compiles_deterministically_with_exact_abi_and_no_view() {
    for mangle in [false, true] {
        let modules = [("package::spark", SPRITE_WITH_PARAMS), ("package::helper", HELPER_MOD)];
        let wgsl = compile_sources("package::spark", &modules, &[], mangle).expect("compiles");
        for _ in 0..10 {
            let again = compile_sources("package::spark", &modules, &[], mangle).expect("compiles");
            assert_eq!(wgsl, again);
        }

        assert!(!wgsl.contains("dead_unused"), "{wgsl}");
        assert_no_view_contract(&wgsl);

        let module = parse_and_validate(&wgsl);
        assert_sprite_in_abi(&module);
        assert_only_params_binding(&module);
    }
}

#[test]
fn sprite_without_params_has_no_bindings() {
    for (name, src) in [("package::no_params", SPRITE_WITHOUT_PARAMS_IMPORT), ("package::unused_params", SPRITE_UNUSED_PARAMS_IMPORT)] {
        for mangle in [false, true] {
            let wgsl = compile_sources(name, &[(name, src)], &[], mangle).expect("compiles");
            let again = compile_sources(name, &[(name, src)], &[], mangle).expect("compiles");
            assert_eq!(wgsl, again);

            let module = parse_and_validate(&wgsl);
            assert_sprite_in_abi(&module);
            assert_no_bindings(&module, &wgsl);
        }
    }
}

#[test]
fn sprite_subset_inputs_and_reexported_params_compile() {
    let wgsl = compile_sources("package::small", &[("package::small", SPRITE_SUBSET_AND_PARAMS)], &[], false).expect("compiles");
    let module = parse_and_validate(&wgsl);
    assert_eq!(module.entry_points.len(), 1);
    assert_only_params_binding(&module);
    assert!(!wgsl.contains("view"), "{wgsl}");
}

#[test]
fn compile_mod_assets_packs_sprite_mod_source() {
    let make = || {
        let mut assets = BTreeMap::new();
        assets.insert("shaders/spark.wesl".into(), SPRITE_WITH_PARAMS.as_bytes().to_vec());
        assets.insert("shaders/helper.wesl".into(), HELPER_MOD.as_bytes().to_vec());
        assets.insert("data/info.txt".into(), b"kind=sprite".to_vec());
        assets
    };

    let mut first = make();
    compile_mod_assets(&mut first).expect("compiles sprite mod assets");
    let keys: Vec<&str> = first.keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["data/info.txt", "shaders/spark.wgsl"]);
    assert_eq!(&first["data/info.txt"], b"kind=sprite");

    let wgsl = std::str::from_utf8(&first["shaders/spark.wgsl"]).expect("utf8");
    assert!(wgsl.contains("fn fs_main"), "{wgsl}");
    assert!(!wgsl.contains("dead_unused"), "{wgsl}");
    assert_no_view_contract(wgsl);

    let module = parse_and_validate(wgsl);
    assert_sprite_in_abi(&module);
    assert_only_params_binding(&module);

    let mut second = make();
    compile_mod_assets(&mut second).expect("compiles sprite mod assets again");
    assert_eq!(first, second);
}

#[test]
fn arcane_sparks_compiles_unchanged_with_only_params_binding() {
    const BASELINE_SPARK_WGSL: &str = r"struct efe_sprite_SpriteIn {
    @builtin(position)
    position: vec4<f32>,
    @location(0)
    uv: vec2<f32>,
    @location(1)
    world: vec2<f32>,
    @location(2)
    color: vec4<f32>,
    @location(3)
    data0: vec4<f32>,
    @location(4)
    data1: vec4<f32>
}

@group(1) @binding(0)
var<uniform> efe_sprite_params: efe_view_Params;

struct efe_view_Params {
    slots: array<vec4<f32>, 16>
}

@fragment
fn fs_main(i: efe_sprite_SpriteIn) -> @location(0) vec4<f32> {
    let p = i.uv * 2.0 - vec2f(1.0);
    let r2 = dot(p, p);
    let age = clamp(i.data0.x, 0.0, 1.0);
    let one_minus_age = 1.0 - age;
    let fade = one_minus_age * one_minus_age;
    let core = 1.0 - smoothstep(0.0, 0.08, r2);
    let raw_halo = 1.0 - smoothstep(0.0, 1.0, r2);
    let halo = raw_halo * raw_halo * (0.65 + 0.35 * raw_halo);
    let pulse = 0.88 + 0.12 * sin(i.data0.y + age * 12.0);
    let is_burst = clamp(i.data0.z, 0.0, 1.0);
    let core_hot = mix(0.42, 0.56, is_burst) * one_minus_age;
    let gain = efe_sprite_params.slots[0].x * i.data0.w;
    let rgb = mix(i.color.rgb, vec3f(1.0), core * core_hot);
    let alpha = (0.42 * halo + 0.58 * core) * pulse * fade;
    return vec4f(rgb * gain, i.color.a * alpha);
}
";
    let spark_src = include_str!("../../../examples/ruin_blade/mods/arcane_sparks/assets/shaders/spark.wesl");
    let mut assets = BTreeMap::new();
    assets.insert("shaders/spark.wesl".into(), spark_src.as_bytes().to_vec());
    assets.insert("shaders/noise.png".into(), vec![0x89, b'P', b'N', b'G']);
    compile_mod_assets(&mut assets).expect("arcane_sparks compiles");
    let keys: Vec<&str> = assets.keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["shaders/noise.png", "shaders/spark.wgsl"]);
    let wgsl = std::str::from_utf8(&assets["shaders/spark.wgsl"]).expect("utf8");
    assert_eq!(wgsl, BASELINE_SPARK_WGSL, "packed arcane_sparks WGSL changed:\n{wgsl}");
    let module = parse_and_validate(wgsl);
    assert_sprite_in_abi(&module);
    assert_only_params_binding(&module);
    assert_no_view_contract(wgsl);
    assert!(!wgsl.contains("@group(2)"), "{wgsl}");
}

#[test]
fn sprite_textures_keep_only_used_bindings_and_strip_unused() {
    let used_one = r"
import efe::sprite::{SpriteIn, tex0, samp0};

@fragment
fn fs_main(i: SpriteIn) -> @location(0) vec4<f32> {
    return textureSample(tex0, samp0, i.uv) * i.color;
}
";
    let wgsl = compile_sources("package::t", &[("package::t", used_one)], &[], true).expect("compiles");
    let module = parse_and_validate(&wgsl);
    assert_sprite_in_abi(&module);
    let mut bound: Vec<ResourceBinding> = module.global_variables.iter().filter_map(|(_, gv)| gv.binding).collect();
    bound.sort_by_key(|b| (b.group, b.binding));
    assert_eq!(bound, vec![ResourceBinding { group: 2, binding: 0 }, ResourceBinding { group: 2, binding: 1 }]);
    assert!(!wgsl.contains("params"), "{wgsl}");
    assert!(!wgsl.contains("tex1"), "{wgsl}");
    assert!(!wgsl.contains("samp1"), "{wgsl}");

    let unused_all = r"
import efe::sprite::{SpriteIn, tex0, samp0, tex1, samp1, tex2, samp2, tex3, samp3};

@fragment
fn fs_main(i: SpriteIn) -> @location(0) vec4<f32> {
    return i.color;
}
";
    let wgsl_unused = compile_sources("package::u", &[("package::u", unused_all)], &[], true).expect("compiles");
    let module_unused = parse_and_validate(&wgsl_unused);
    assert_sprite_in_abi(&module_unused);
    assert_no_bindings(&module_unused, &wgsl_unused);
}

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

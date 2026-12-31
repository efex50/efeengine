#![cfg(feature = "shader-registry")]

use std::sync::Arc;

use efeengine_render3d::shader::{
    MAX_ERROR_BYTES, ShaderBinding, ShaderDesc, ShaderError, ShaderKind, ShaderLimits, Stages, TrustLevel, validate_shader,
    validate_shader_with_limits,
};

const VIEW_STRUCT: &str = r"
struct Light {
    position_kind: vec4<f32>,
    direction_range: vec4<f32>,
    color_intensity: vec4<f32>,
}
struct View {
    view_projection: mat4x4<f32>,
    view: mat4x4<f32>,
    eye_exposure: vec4<f32>,
    ambient: vec4<f32>,
    counts: vec4<u32>,
    lights: array<Light, 16>,
    sky: vec4<f32>,
}
struct Params {
    slots: array<vec4<f32>, 16>,
}
";

const EFFECT_FULL: &str = r"
struct Light {
    position_kind: vec4<f32>,
    direction_range: vec4<f32>,
    color_intensity: vec4<f32>,
}
struct View {
    view_projection: mat4x4<f32>,
    view: mat4x4<f32>,
    eye_exposure: vec4<f32>,
    ambient: vec4<f32>,
    counts: vec4<u32>,
    lights: array<Light, 16>,
    sky: vec4<f32>,
}
struct Params {
    slots: array<vec4<f32>, 16>,
}
@group(0) @binding(0) var<uniform> view: View;
@group(1) @binding(0) var scene_color: texture_2d<f32>;
@group(1) @binding(1) var scene_depth: texture_2d<f32>;
@group(1) @binding(2) var scene_sampler: sampler;
@group(1) @binding(3) var<uniform> params: Params;

struct EffectIn {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@fragment
fn fs_main(input: EffectIn) -> @location(0) vec4<f32> {
    let dims = vec2<f32>(textureDimensions(scene_color));
    let px = clamp(vec2<i32>(input.uv * dims), vec2<i32>(0), vec2<i32>(dims) - vec2<i32>(1));
    let d = textureLoad(scene_depth, px, 0).x;
    let c = textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0);
    return vec4<f32>(c.rgb * (0.5 + d * 0.5) + params.slots[0].rgb + view.ambient.rgb * 0.0, 1.0);
}
";

const MATERIAL_HEADER: &str = r"
struct Light {
    position_kind: vec4<f32>,
    direction_range: vec4<f32>,
    color_intensity: vec4<f32>,
}
struct View {
    view_projection: mat4x4<f32>,
    view: mat4x4<f32>,
    eye_exposure: vec4<f32>,
    ambient: vec4<f32>,
    counts: vec4<u32>,
    lights: array<Light, 16>,
    sky: vec4<f32>,
}
struct Material {
    base_color: vec4<f32>,
    factors: vec4<f32>,
    flags: vec4<u32>,
}
struct Params {
    slots: array<vec4<f32>, 16>,
}
@group(0) @binding(0) var<uniform> view: View;
@group(1) @binding(0) var<uniform> material: Material;
@group(1) @binding(1) var base_texture: texture_2d<f32>;
@group(1) @binding(2) var base_sampler: sampler;
@group(1) @binding(3) var mr_texture: texture_2d<f32>;
@group(1) @binding(4) var mr_sampler: sampler;
@group(1) @binding(5) var normal_texture: texture_2d<f32>;
@group(1) @binding(6) var normal_sampler: sampler;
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

const COMPUTE_EMPTY: &str = r"
@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) id: vec3<u32>) {
    _ = id;
}
";

fn effect_desc(wgsl: &str) -> ShaderDesc {
    ShaderDesc {
        name: "fx".into(),
        kind: ShaderKind::Effect { order: 0 },
        wgsl: Arc::from(wgsl),
        vertex: None,
        fragment: Some("fs_main".into()),
        compute: None,
        params: vec![[1.0, 2.0, 3.0, 4.0]],
        textures: Vec::new(),
    }
}

fn material_desc(wgsl: &str, vertex: Option<&str>) -> ShaderDesc {
    ShaderDesc {
        name: "mat".into(),
        kind: ShaderKind::Material,
        wgsl: Arc::from(wgsl),
        vertex: vertex.map(str::to_owned),
        fragment: Some("fs_main".into()),
        compute: None,
        params: vec![[0.5, 0.5, 0.5, 1.0]],
        textures: Vec::new(),
    }
}

fn compute_desc(wgsl: &str) -> ShaderDesc {
    ShaderDesc {
        name: "comp".into(),
        kind: ShaderKind::Compute,
        wgsl: Arc::from(wgsl),
        vertex: None,
        fragment: None,
        compute: Some("cs_main".into()),
        params: Vec::new(),
        textures: Vec::new(),
    }
}

#[test]
fn valid_effect_full_and_stripped_bindings() {
    let full = validate_shader(&effect_desc(EFFECT_FULL), TrustLevel::Untrusted).expect("valid effect");
    assert_eq!(full.stages, Stages::FRAGMENT);
    assert_eq!(full.param_count, 1);
    assert_eq!(
        full.bindings,
        vec![
            ShaderBinding { group: 0, binding: 0, visibility: Stages::FRAGMENT },
            ShaderBinding { group: 1, binding: 0, visibility: Stages::FRAGMENT },
            ShaderBinding { group: 1, binding: 1, visibility: Stages::FRAGMENT },
            ShaderBinding { group: 1, binding: 2, visibility: Stages::FRAGMENT },
            ShaderBinding { group: 1, binding: 3, visibility: Stages::FRAGMENT },
        ]
    );

    let minimal = "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";
    let stripped = validate_shader(&effect_desc(minimal), TrustLevel::Untrusted).expect("stripped effect");
    assert!(stripped.bindings.is_empty());
    assert_eq!(stripped.stages, Stages::FRAGMENT);
}

#[test]
fn valid_material_fragment_only_and_custom_vertex() {
    let frag_only = format!(
        "{MATERIAL_HEADER}
        @fragment
        fn fs_main(in: VertexOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {{
            let b = textureSample(base_texture, base_sampler, in.uv);
            let m = textureSample(mr_texture, mr_sampler, in.uv);
            let n = textureSample(normal_texture, normal_sampler, in.uv);
            let tint = select(0.5, 1.0, front);
            return vec4<f32>((b.rgb + m.rgb + n.rgb) * material.base_color.rgb * tint + params.slots[0].rgb + view.ambient.rgb, 1.0);
        }}"
    );
    let res = validate_shader(&material_desc(&frag_only, None), TrustLevel::Untrusted).expect("frag material");
    assert_eq!(res.stages, Stages::FRAGMENT);
    assert_eq!(res.bindings.len(), 9);
    assert!(res.bindings.iter().all(|b| b.visibility == Stages::FRAGMENT));

    let with_vs = format!(
        "{MATERIAL_HEADER}
        @vertex
        fn vs_main(v: VertexIn) -> VertexOut {{
            let model = mat4x4<f32>(v.model0, v.model1, v.model2, v.model3);
            let world = model * vec4<f32>(v.position + params.slots[0].xyz, 1.0);
            var out: VertexOut;
            out.position = view.view_projection * world;
            out.world = world.xyz;
            out.normal = mat3x3<f32>(v.normal0.xyz, v.normal1.xyz, v.normal2.xyz) * v.normal;
            out.tangent = v.tangent;
            out.uv = v.uv;
            return out;
        }}
        @fragment
        fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {{
            return material.base_color + params.slots[0] + view.ambient;
        }}"
    );
    let res = validate_shader(&material_desc(&with_vs, Some("vs_main")), TrustLevel::Untrusted).expect("vs+fs material");
    let vf = Stages { vertex: true, fragment: true, compute: false };
    assert_eq!(res.stages, vf);
    assert_eq!(res.bindings.iter().find(|b| b.group == 0 && b.binding == 0).unwrap().visibility, vf);
    assert_eq!(res.bindings.iter().find(|b| b.group == 1 && b.binding == 0).unwrap().visibility, Stages::FRAGMENT);
    assert_eq!(res.bindings.iter().find(|b| b.group == 2 && b.binding == 0).unwrap().visibility, vf);
}

#[test]
fn valid_compute_registers_structurally() {
    let res = validate_shader(&compute_desc(COMPUTE_EMPTY), TrustLevel::Untrusted).expect("valid compute");
    assert_eq!(res.stages, Stages::COMPUTE);
    assert!(res.bindings.is_empty());
}

#[test]
fn renamed_abi_structs_pass_by_structural_layout() {
    let mangled = r"
    struct L_0 { a: vec4<f32>, b: vec4<f32>, c: vec4<f32> }
    struct V_1 {
        m0: mat4x4<f32>, m1: mat4x4<f32>,
        v0: vec4<f32>, v1: vec4<f32>,
        u0: vec4<u32>,
        ls: array<L_0, 16>,
        s0: vec4<f32>,
    }
    struct P_2 { data: array<vec4<f32>, 16> }
    @group(0) @binding(0) var<uniform> v: V_1;
    @group(1) @binding(3) var<uniform> p: P_2;
    @fragment fn fs_main() -> @location(0) vec4<f32> {
        return v.ambient_unused_noop_check_workaround_removed + p.data[0];
    }
    "
    .replace("ambient_unused_noop_check_workaround_removed", "v1");
    validate_shader(&effect_desc(&mangled), TrustLevel::Untrusted).expect("structural match");
}

#[test]
fn rejects_hidden_extra_entry_points_and_mismatched_declarations() {
    let hidden_vs = r"
    @vertex fn hidden_vs() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0); }
    @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }
    ";
    let err = validate_shader(&effect_desc(hidden_vs), TrustLevel::Untrusted).unwrap_err();
    assert!(err.to_string().contains("hidden_vs"), "{err}");

    let hidden_cs = r"
    @compute @workgroup_size(1) fn hidden_cs() {}
    @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }
    ";
    let err = validate_shader(&effect_desc(hidden_cs), TrustLevel::Untrusted).unwrap_err();
    assert!(err.to_string().contains("hidden_cs"), "{err}");

    let extra_fs = r"
    @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }
    @fragment fn fs_sneaky() -> @location(0) vec4<f32> { return vec4<f32>(0.0); }
    ";
    let err = validate_shader(&effect_desc(extra_fs), TrustLevel::Untrusted).unwrap_err();
    assert!(err.to_string().contains("fs_sneaky"), "{err}");

    let mat_hidden_vs = format!(
        "{MATERIAL_HEADER}
        @vertex fn sneaky_vs() -> @builtin(position) vec4<f32> {{ return vec4<f32>(0.0); }}
        @fragment fn fs_main() -> @location(0) vec4<f32> {{ return vec4<f32>(1.0); }}"
    );
    let err = validate_shader(&material_desc(&mat_hidden_vs, None), TrustLevel::Untrusted).unwrap_err();
    assert!(err.to_string().contains("sneaky_vs"), "{err}");

    let wrong_name = "@fragment fn other() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";
    let err = validate_shader(&effect_desc(wrong_name), TrustLevel::Untrusted).unwrap_err();
    assert!(err.to_string().contains("fs_main") && err.to_string().contains("other"), "{err}");

    let mut bad_kind = effect_desc(wrong_name);
    bad_kind.vertex = Some("vs_main".into());
    assert!(matches!(validate_shader(&bad_kind, TrustLevel::Trusted), Err(ShaderError::Abi(_))));
}

#[test]
fn rejects_wrong_bindings_visibility_and_struct_layouts() {
    let extra_binding = r"
    @group(1) @binding(4) var extra: texture_2d<f32>;
    @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }
    ";
    let err = validate_shader(&effect_desc(extra_binding), TrustLevel::Untrusted).unwrap_err();
    assert!(err.to_string().contains("extra") && err.to_string().contains("@binding(4)"), "{err}");

    let wrong_params_group = format!(
        "{VIEW_STRUCT}
        @group(1) @binding(3) var<uniform> params: Params;
        @fragment fn fs_main() -> @location(0) vec4<f32> {{ return params.slots[0]; }}"
    );
    let err = validate_shader(&material_desc(&wrong_params_group, None), TrustLevel::Untrusted).unwrap_err();
    assert!(err.to_string().contains("@group(1) @binding(3)"), "{err}");

    let wrong_tex_type = r"
    @group(1) @binding(0) var scene_color: texture_2d<u32>;
    @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }
    ";
    let err = validate_shader(&effect_desc(wrong_tex_type), TrustLevel::Untrusted).unwrap_err();
    assert!(err.to_string().contains("texture_2d<f32>"), "{err}");

    let cmp_sampler = r"
    @group(1) @binding(2) var scene_sampler: sampler_comparison;
    @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }
    ";
    let err = validate_shader(&effect_desc(cmp_sampler), TrustLevel::Untrusted).unwrap_err();
    assert!(err.to_string().contains("non-comparison sampler"), "{err}");

    let short_params = r"
    struct Params { slots: array<vec4<f32>, 8> }
    @group(1) @binding(3) var<uniform> params: Params;
    @fragment fn fs_main() -> @location(0) vec4<f32> { return params.slots[0]; }
    ";
    let err = validate_shader(&effect_desc(short_params), TrustLevel::Untrusted).unwrap_err();
    assert!(err.to_string().contains("128") || err.to_string().contains("256"), "{err}");

    let bad_view = r"
    struct Light { position_kind: vec4<f32>, direction_range: vec4<f32>, color_intensity: vec4<u32> }
    struct View {
        view_projection: mat4x4<f32>,
        view: mat4x4<f32>,
        eye_exposure: vec4<f32>,
        ambient: vec4<f32>,
        counts: vec4<u32>,
        lights: array<Light, 16>,
        sky: vec4<f32>,
    }
    @group(0) @binding(0) var<uniform> view: View;
    @fragment fn fs_main() -> @location(0) vec4<f32> { return view.ambient; }
    ";
    let err = validate_shader(&effect_desc(bad_view), TrustLevel::Untrusted).unwrap_err();
    assert!(err.to_string().contains("color_intensity"), "{err}");

    let bad_material = r"
    struct Material { base_color: vec4<f32>, factors: vec4<f32>, flags: vec4<f32> }
    @group(1) @binding(0) var<uniform> material: Material;
    @fragment fn fs_main() -> @location(0) vec4<f32> { return material.base_color; }
    ";
    let err = validate_shader(&material_desc(bad_material, None), TrustLevel::Untrusted).unwrap_err();
    assert!(err.to_string().contains("flags") && err.to_string().contains("vec4<u32>"), "{err}");

    let vs_reads_material = format!(
        "{MATERIAL_HEADER}
        @vertex
        fn vs_main(v: VertexIn) -> VertexOut {{
            var out: VertexOut;
            out.position = view.view_projection * vec4<f32>(v.position, 1.0) + material.base_color;
            out.world = v.position;
            out.normal = v.normal;
            out.tangent = v.tangent;
            out.uv = v.uv;
            return out;
        }}
        @fragment fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {{ return vec4<f32>(1.0); }}"
    );
    let err = validate_shader(&material_desc(&vs_reads_material, Some("vs_main")), TrustLevel::Untrusted).unwrap_err();
    assert!(err.to_string().contains("material") && err.to_string().contains("vs_main"), "{err}");

    let compute_binding = r"
    @group(0) @binding(0) var<uniform> x: vec4<f32>;
    @compute @workgroup_size(1) fn cs_main() { _ = x; }
    ";
    assert!(matches!(validate_shader(&compute_desc(compute_binding), TrustLevel::Untrusted), Err(ShaderError::Abi(_))));
}

#[test]
fn rejects_bad_stage_io_and_forbidden_constructs() {
    let depth_out = r"
    struct Out { @location(0) color: vec4<f32>, @builtin(frag_depth) depth: f32 }
    @fragment fn fs_main() -> Out { return Out(vec4<f32>(1.0), 0.5); }
    ";
    let err = validate_shader(&effect_desc(depth_out), TrustLevel::Untrusted).unwrap_err();
    assert!(err.to_string().contains("only @location(0)"), "{err}");

    let mrt = r"
    struct Out { @location(0) a: vec4<f32>, @location(1) b: vec4<f32> }
    @fragment fn fs_main() -> Out { return Out(vec4<f32>(1.0), vec4<f32>(0.0)); }
    ";
    assert!(matches!(validate_shader(&effect_desc(mrt), TrustLevel::Untrusted), Err(ShaderError::Abi(_))));

    let bad_effect_in = r"
    @fragment fn fs_main(@location(1) bad: vec2<f32>) -> @location(0) vec4<f32> { return vec4<f32>(bad, 0.0, 1.0); }
    ";
    assert!(matches!(validate_shader(&effect_desc(bad_effect_in), TrustLevel::Untrusted), Err(ShaderError::Abi(_))));

    let skin_loc = r"
    struct VOut { @builtin(position) p: vec4<f32>, @location(0) w: vec3<f32>, @location(1) n: vec3<f32>, @location(2) t: vec4<f32>, @location(3) u: vec2<f32> }
    @vertex fn vs_main(@location(11) j: vec4<u32>) -> VOut {
        return VOut(vec4<f32>(0.0), vec3<f32>(0.0), vec3<f32>(0.0), vec4<f32>(0.0), vec2<f32>(0.0));
    }
    @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }
    ";
    let err = validate_shader(&material_desc(skin_loc, Some("vs_main")), TrustLevel::Untrusted).unwrap_err();
    assert!(err.to_string().contains("@location(11)"), "{err}");

    let missing_tangent = r"
    struct VOut { @builtin(position) p: vec4<f32>, @location(0) w: vec3<f32>, @location(1) n: vec3<f32>, @location(3) u: vec2<f32> }
    @vertex fn vs_main(@location(0) pos: vec3<f32>) -> VOut {
        return VOut(vec4<f32>(pos, 1.0), pos, pos, vec2<f32>(0.0));
    }
    @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }
    ";
    let err = validate_shader(&material_desc(missing_tangent, Some("vs_main")), TrustLevel::Untrusted).unwrap_err();
    assert!(err.to_string().contains("@location(2)"), "{err}");

    let bad_bi = r"
    @fragment fn fs_main(@builtin(sample_index) s: u32) -> @location(0) vec4<f32> { return vec4<f32>(f32(s)); }
    ";
    assert!(validate_shader(&effect_desc(bad_bi), TrustLevel::Untrusted).is_err());

    let effect_front_facing = r"
    @fragment fn fs_main(@builtin(front_facing) f: bool) -> @location(0) vec4<f32> { return vec4<f32>(select(0.0, 1.0, f)); }
    ";
    let err = validate_shader(&effect_desc(effect_front_facing), TrustLevel::Untrusted).unwrap_err();
    assert!(matches!(err, ShaderError::Abi(_)) && err.to_string().contains("FrontFacing"), "{err}");

    let mat_bad_out = r"
    @fragment fn fs_main() -> @location(0) vec3<f32> { return vec3<f32>(1.0); }
    ";
    assert!(matches!(validate_shader(&material_desc(mat_bad_out, None), TrustLevel::Untrusted), Err(ShaderError::Abi(_))));

    let mat_vs_bad_in = r"
    struct VOut { @builtin(position) p: vec4<f32>, @location(0) w: vec3<f32>, @location(1) n: vec3<f32>, @location(2) t: vec4<f32>, @location(3) u: vec2<f32> }
    @vertex fn vs_main(@location(0) pos: vec4<f32>) -> VOut {
        return VOut(pos, pos.xyz, pos.xyz, pos, pos.xy);
    }
    @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }
    ";
    assert!(matches!(validate_shader(&material_desc(mat_vs_bad_in, Some("vs_main")), TrustLevel::Untrusted), Err(ShaderError::Abi(_))));

    let big_wg = "@compute @workgroup_size(16, 17, 1) fn cs_main() {}";
    assert!(matches!(validate_shader(&compute_desc(big_wg), TrustLevel::Untrusted), Err(ShaderError::Limit { .. })));

    let forbidden = [
        ("override", "override k: f32 = 1.0; @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(k); }"),
        (
            "storage",
            "@group(1) @binding(0) var<storage, read> s: array<vec4<f32>>; @fragment fn fs_main() -> @location(0) vec4<f32> { return s[0]; }",
        ),
        ("workgroup", "var<workgroup> w: array<f32, 8>; @compute @workgroup_size(1) fn cs_main() { w[0] = 1.0; }"),
        (
            "atomic",
            "@group(1) @binding(0) var<storage, read_write> a: atomic<u32>; @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(f32(atomicLoad(&a))); }",
        ),
        (
            "binding_array",
            "@group(1) @binding(0) var t: binding_array<texture_2d<f32>, 2>; @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ),
        (
            "storage_texture",
            "@group(1) @binding(0) var o: texture_storage_2d<rgba8unorm, write>; @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ),
        ("enable_f16", "enable f16; @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }"),
    ];
    for (label, wgsl) in forbidden {
        let desc = if label == "workgroup" { compute_desc(wgsl) } else { effect_desc(wgsl) };
        let res = validate_shader(&desc, TrustLevel::Untrusted);
        assert!(res.is_err(), "expected {label} to fail");
    }
}

#[test]
fn loops_detected_for_for_while_loop_and_dead_helper_without_refusal() {
    let cases = [
        (
            "for",
            "@fragment fn fs_main() -> @location(0) vec4<f32> { var s = 0.0; for (var i = 0; i < 4; i++) { s += 0.25; } return vec4<f32>(s); }",
        ),
        (
            "while",
            "@fragment fn fs_main() -> @location(0) vec4<f32> { var i = 0; while (i < 4) { i++; } return vec4<f32>(f32(i) * 0.25); }",
        ),
        (
            "loop",
            "@fragment fn fs_main() -> @location(0) vec4<f32> { var i = 0; loop { i++; if (i >= 4) { break; } } return vec4<f32>(f32(i) * 0.25); }",
        ),
        (
            "dead_helper",
            "fn unused() -> f32 { var i = 0; loop { i++; if (i > 1) { break; } } return f32(i); }
             @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ),
        (
            "nested_if_switch",
            "@fragment fn fs_main() -> @location(0) vec4<f32> {
                 var x = 0;
                 if (x == 0) {
                     switch (x) {
                         case 0: { for (var i = 0; i < 2; i++) { x += i; } }
                         default: {}
                     }
                 }
                 return vec4<f32>(f32(x));
             }",
        ),
    ];
    for (label, wgsl) in cases {
        let desc = effect_desc(wgsl);
        let untrusted = validate_shader(&desc, TrustLevel::Untrusted).expect(label);
        assert!(untrusted.uses_loops, "{label}: untrusted must record uses_loops");
        assert!(untrusted.required_access().loops, "{label}: required_access must include loops");
        let trusted = validate_shader(&desc, TrustLevel::Trusted).expect(label);
        assert!(trusted.uses_loops, "{label}: trusted must also record uses_loops");
    }

    let plain =
        validate_shader(&effect_desc("@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }"), TrustLevel::Untrusted)
            .expect("loop-free effect");
    assert!(!plain.uses_loops);
    assert!(!plain.required_access().loops);
}

#[test]
fn quotas_apply_only_to_untrusted() {
    // WGSL size quota
    let padding = " ".repeat(ShaderLimits::default().max_wgsl_bytes + 16);
    let huge_src = format!("{padding}@fragment fn fs_main() -> @location(0) vec4<f32> {{ return vec4<f32>(1.0); }}");
    let huge_desc = effect_desc(&huge_src);
    assert!(matches!(validate_shader(&huge_desc, TrustLevel::Untrusted), Err(ShaderError::Limit { what: "WGSL bytes", .. })));
    validate_shader(&huge_desc, TrustLevel::Trusted).expect("trusted ignores wgsl quota");

    // Function count quota
    let mut fns = String::new();
    for i in 0..70 {
        fns.push_str(&format!("fn h{i}(x: f32) -> f32 {{ return x + 1.0; }}\n"));
    }
    fns.push_str("@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(h0(0.0)); }");
    let many_fns = effect_desc(&fns);
    assert!(matches!(validate_shader(&many_fns, TrustLevel::Untrusted), Err(ShaderError::Limit { what: "functions", .. })));
    validate_shader(&many_fns, TrustLevel::Trusted).expect("trusted ignores function quota");

    // Call depth quota
    let mut chain = String::from("fn c0(x: f32) -> f32 { return x + 1.0; }\n");
    for i in 1..20 {
        chain.push_str(&format!("fn c{i}(x: f32) -> f32 {{ return c{}(x); }}\n", i - 1));
    }
    chain.push_str("@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(c19(0.0)); }");
    let deep = effect_desc(&chain);
    assert!(matches!(validate_shader(&deep, TrustLevel::Untrusted), Err(ShaderError::Limit { what: "call depth", .. })));
    validate_shader(&deep, TrustLevel::Trusted).expect("trusted ignores call depth");

    // Expression count quota (using tight custom limit)
    let mut expr = String::from("var x = 1.0;\n");
    for _ in 0..40 {
        expr.push_str("x = x + 1.0;\n");
    }
    let expr_src = format!("@fragment fn fs_main() -> @location(0) vec4<f32> {{ {expr} return vec4<f32>(x); }}");
    let tight = ShaderLimits { max_expressions: 32, ..ShaderLimits::default() };
    let expr_desc = effect_desc(&expr_src);
    assert!(matches!(
        validate_shader_with_limits(&expr_desc, TrustLevel::Untrusted, &tight),
        Err(ShaderError::Limit { what: "IR expressions", .. })
    ));
    validate_shader_with_limits(&expr_desc, TrustLevel::Trusted, &tight).expect("trusted ignores expr quota");

    // Aggregate local bytes quota (20 KiB > 16 KiB)
    let big_local = r"
    @fragment fn fs_main() -> @location(0) vec4<f32> {
        var buf: array<vec4<f32>, 1280>;
        buf[0] = vec4<f32>(1.0);
        return buf[0];
    }
    ";
    let big_local_desc = effect_desc(big_local);
    assert!(matches!(
        validate_shader(&big_local_desc, TrustLevel::Untrusted),
        Err(ShaderError::Limit { what: "aggregate local bytes", .. })
    ));
    validate_shader(&big_local_desc, TrustLevel::Trusted).expect("trusted ignores local quota");

    // Oversized unused type (80 KiB > 64 KiB)
    let big_type = r"
    alias Huge = array<vec4<f32>, 5000>;
    @fragment fn fs_main() -> @location(0) vec4<f32> {
        _ = Huge();
        return vec4<f32>(1.0);
    }
    ";
    let big_type_desc = effect_desc(big_type);
    assert!(matches!(validate_shader(&big_type_desc, TrustLevel::Untrusted), Err(ShaderError::Limit { what: "type bytes", .. })));
    validate_shader(&big_type_desc, TrustLevel::Trusted).expect("trusted ignores type quota");

    // Huge private variable (8 KiB > 4 KiB)
    let big_private = r"
    var<private> scratch: array<vec4<f32>, 512>;
    @fragment fn fs_main() -> @location(0) vec4<f32> { return scratch[0]; }
    ";
    let big_private_desc = effect_desc(big_private);
    assert!(matches!(
        validate_shader(&big_private_desc, TrustLevel::Untrusted),
        Err(ShaderError::Limit { what: "private variable bytes", .. })
    ));
    validate_shader(&big_private_desc, TrustLevel::Trusted).expect("trusted ignores private quota");
}

#[test]
fn descriptor_checks_and_bounded_utf8_errors() {
    let valid_wgsl = "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";

    let mut empty_name = effect_desc(valid_wgsl);
    empty_name.name.clear();
    assert!(matches!(validate_shader(&empty_name, TrustLevel::Trusted), Err(ShaderError::Invalid(_))));

    let mut ctrl_name = effect_desc(valid_wgsl);
    ctrl_name.name = "bad\nname".into();
    assert!(matches!(validate_shader(&ctrl_name, TrustLevel::Trusted), Err(ShaderError::Invalid(_))));

    let mut too_many_params = effect_desc(valid_wgsl);
    too_many_params.params = vec![[0.0; 4]; 17];
    assert!(matches!(validate_shader(&too_many_params, TrustLevel::Trusted), Err(ShaderError::Limit { what: "param slots", .. })));

    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut d = effect_desc(valid_wgsl);
        d.params = vec![[0.0, bad, 0.0, 0.0]];
        assert!(matches!(validate_shader(&d, TrustLevel::Trusted), Err(ShaderError::Invalid(_))));
    }

    // Put multi-byte UTF-8 text on the failing line so Naga emits more than MAX_ERROR_BYTES.
    let long_utf8 = format!("@fragment fn fs_main() -> @location(0) vec4<f32> {{ /* {} */ broken $$$ }}", "şğiüöç".repeat(120));
    let err = validate_shader(&effect_desc(&long_utf8), TrustLevel::Untrusted).unwrap_err();
    let msg = err.to_string();
    assert!(msg.len() <= MAX_ERROR_BYTES, "len={} > {MAX_ERROR_BYTES}: {msg}", msg.len());
    assert!(msg.ends_with("..."), "{msg}");
}

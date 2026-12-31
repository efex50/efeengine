//! Integration tests for `ShaderKind::Sprite`, ABI validation, capabilities, grants, limits,
//! snapshot isolation, idempotent dual-plugin installation and the frozen submission API.
#![cfg(feature = "registry")]

use std::sync::Arc;

use efeengine_core::prelude::*;
use efeengine_core::scripting::ModuleId;
use efeengine_shaders::shader::{
    MAX_GLOBAL_ACTIVE_SPRITES, MAX_OWNER_ACTIVE_SPRITES, ShaderAccess, ShaderBinding, ShaderCapabilities, ShaderDesc, ShaderError,
    ShaderKind, ShaderLimits, ShaderOwner, ShaderRegistry, ShaderStatus, SpriteBlend, SpriteQuad, SpriteShaderFrame, Stages, TrustLevel,
    validate_shader,
};
use efeengine_shaders::{MaterialHandle, ensure_registry};

const FULL_SPRITE_WGSL: &str = r"
struct Params { slots: array<vec4<f32>, 16> }
@group(1) @binding(0) var<uniform> params: Params;

struct SpriteIn {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) world: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) data0: vec4<f32>,
    @location(4) data1: vec4<f32>,
}

@fragment
fn fs_main(in: SpriteIn) -> @location(0) vec4<f32> {
    let k = in.position.x * 0.0 + in.world.y * 0.0 + params.slots[0].x;
    return (in.color + in.data0 * 0.0 + in.data1 * 0.0) * vec4<f32>(in.uv, k, 1.0);
}
";

const MIN_SPRITE_WGSL: &str = "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";

const LOOP_SPRITE_WGSL: &str = r"
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    var acc = 0.0;
    for (var i = 0; i < 4; i = i + 1) {
        acc = acc + uv.x;
    }
    return vec4<f32>(acc, uv.y, 0.0, 1.0);
}
";

const MIN_EFFECT_WGSL: &str = "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";

fn sprite_desc(name: &str, blend: SpriteBlend, wgsl: &str) -> ShaderDesc {
    ShaderDesc {
        name: name.into(),
        kind: ShaderKind::Sprite { blend },
        wgsl: Arc::from(wgsl),
        vertex: None,
        fragment: Some("fs_main".into()),
        compute: None,
        params: vec![[1.0, 0.0, 0.0, 0.0]],
        textures: Vec::new(),
    }
}

fn effect_desc(name: &str) -> ShaderDesc {
    ShaderDesc {
        name: name.into(),
        kind: ShaderKind::Effect { order: 0 },
        wgsl: Arc::from(MIN_EFFECT_WGSL),
        vertex: None,
        fragment: Some("fs_main".into()),
        compute: None,
        params: vec![[1.0, 0.0, 0.0, 0.0]],
        textures: Vec::new(),
    }
}

fn unit_quad() -> SpriteQuad {
    SpriteQuad {
        center: [1.0, 2.0],
        size: [4.0, 5.0],
        radians: 0.5,
        layer: 0,
        color: [1.0, 0.5, 0.25, 0.75],
        data0: [0.1, 0.2, 0.3, 0.4],
        data1: [-1.0, 0.0, 1.0, 2.0],
    }
}

#[test]
fn sprite_abi_accepts_full_subset_no_bindings_and_explicit_default_interpolation() {
    let full = validate_shader(&sprite_desc("full", SpriteBlend::Additive, FULL_SPRITE_WGSL), TrustLevel::Untrusted).unwrap();
    assert_eq!(full.kind, ShaderKind::Sprite { blend: SpriteBlend::Additive });
    assert_eq!(full.stages, Stages::FRAGMENT);
    assert!(!full.uses_loops);
    assert_eq!(full.required_access(), ShaderAccess::stages(Stages::FRAGMENT));
    assert_eq!(full.bindings, vec![ShaderBinding { group: 1, binding: 0, visibility: Stages::FRAGMENT }]);

    let minimal = validate_shader(&sprite_desc("min", SpriteBlend::Alpha, MIN_SPRITE_WGSL), TrustLevel::Untrusted).unwrap();
    assert!(minimal.bindings.is_empty());
    assert_eq!(minimal.required_access(), ShaderAccess::stages(Stages::FRAGMENT));

    let subset = r"
        @fragment
        fn fs_main(
            @location(0) @interpolate(perspective, center) uv: vec2<f32>,
            @location(3) d0: vec4<f32>,
        ) -> @location(0) vec4<f32> {
            return vec4<f32>(uv, d0.xy);
        }
    ";
    validate_shader(&sprite_desc("subset", SpriteBlend::Alpha, subset), TrustLevel::Untrusted).unwrap();

    let unused_params = r"
        struct Params { slots: array<vec4<f32>, 16> }
        @group(1) @binding(0) var<uniform> params: Params;
        @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }
    ";
    let up = validate_shader(&sprite_desc("unused", SpriteBlend::Alpha, unused_params), TrustLevel::Untrusted).unwrap();
    assert_eq!(up.bindings, vec![ShaderBinding { group: 1, binding: 0, visibility: Stages::NONE }]);

    let looped = validate_shader(&sprite_desc("loop", SpriteBlend::Alpha, LOOP_SPRITE_WGSL), TrustLevel::Untrusted).unwrap();
    assert!(looped.uses_loops);
    assert_eq!(looped.required_access(), ShaderAccess { stages: Stages::FRAGMENT, loops: true, textures: false });
}

#[test]
fn sprite_abi_rejects_wrong_bindings_stages_inputs_outputs_and_interpolation() {
    let mut bad_desc = sprite_desc("with_vert", SpriteBlend::Alpha, MIN_SPRITE_WGSL);
    bad_desc.vertex = Some("vs_main".into());
    assert!(matches!(validate_shader(&bad_desc, TrustLevel::Untrusted), Err(ShaderError::Abi(_))));

    let mut bad_comp = sprite_desc("with_comp", SpriteBlend::Alpha, MIN_SPRITE_WGSL);
    bad_comp.compute = Some("cs_main".into());
    assert!(matches!(validate_shader(&bad_comp, TrustLevel::Untrusted), Err(ShaderError::Abi(_))));

    let mut no_frag = sprite_desc("no_frag", SpriteBlend::Alpha, MIN_SPRITE_WGSL);
    no_frag.fragment = None;
    assert!(matches!(validate_shader(&no_frag, TrustLevel::Untrusted), Err(ShaderError::Abi(_))));

    let mut bad_params = sprite_desc("many_params", SpriteBlend::Alpha, MIN_SPRITE_WGSL);
    bad_params.params = vec![[0.0; 4]; 17];
    assert!(matches!(validate_shader(&bad_params, TrustLevel::Untrusted), Err(ShaderError::Limit { .. })));

    let cases: &[(&str, &str)] = &[
        // Extra or wrong entry points
        (
            "extra_fragment",
            "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }\n@fragment fn fs_2() -> @location(0) vec4<f32> { return vec4<f32>(0.0); }",
        ),
        (
            "undeclared_vertex",
            "@vertex fn vs_main() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0); }\n@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ),
        (
            "undeclared_compute",
            "@compute @workgroup_size(1) fn cs_main() {}\n@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ),
        ("wrong_fragment_name", "@fragment fn other() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }"),
        // Forbidden bindings
        (
            "camera_binding_g0b0",
            "struct Cam { vp: mat4x4<f32> }\n@group(0) @binding(0) var<uniform> cam: Cam;\n@fragment fn fs_main() -> @location(0) vec4<f32> { return cam.vp[0]; }",
        ),
        (
            "params_wrong_group",
            "struct Params { slots: array<vec4<f32>, 16> }\n@group(2) @binding(0) var<uniform> p: Params;\n@fragment fn fs_main() -> @location(0) vec4<f32> { return p.slots[0]; }",
        ),
        (
            "params_wrong_binding",
            "struct Params { slots: array<vec4<f32>, 16> }\n@group(1) @binding(1) var<uniform> p: Params;\n@fragment fn fs_main() -> @location(0) vec4<f32> { return p.slots[0]; }",
        ),
        (
            "params_wrong_len",
            "struct Params { slots: array<vec4<f32>, 8> }\n@group(1) @binding(0) var<uniform> p: Params;\n@fragment fn fs_main() -> @location(0) vec4<f32> { return p.slots[0]; }",
        ),
        (
            "texture_binding",
            "@group(1) @binding(1) var tex: texture_2d<f32>;\n@fragment fn fs_main() -> @location(0) vec4<f32> { return textureLoad(tex, vec2<i32>(0), 0); }",
        ),
        (
            "sampler_binding",
            "@group(1) @binding(2) var samp: sampler;\n@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ),
        (
            "storage_buffer",
            "@group(1) @binding(0) var<storage, read> buf: array<vec4<f32>>;\n@fragment fn fs_main() -> @location(0) vec4<f32> { return buf[0]; }",
        ),
        // Wrong inputs / interpolation / builtins
        ("uv_wrong_type", "@fragment fn fs_main(@location(0) uv: vec4<f32>) -> @location(0) vec4<f32> { return uv; }"),
        ("world_wrong_type", "@fragment fn fs_main(@location(1) w: vec3<f32>) -> @location(0) vec4<f32> { return vec4<f32>(w, 1.0); }"),
        (
            "color_wrong_type",
            "@fragment fn fs_main(@location(2) c: vec2<f32>) -> @location(0) vec4<f32> { return vec4<f32>(c, 0.0, 1.0); }",
        ),
        ("data0_wrong_type", "@fragment fn fs_main(@location(3) d: f32) -> @location(0) vec4<f32> { return vec4<f32>(d); }"),
        ("data1_wrong_type", "@fragment fn fs_main(@location(4) d: vec3<f32>) -> @location(0) vec4<f32> { return vec4<f32>(d, 1.0); }"),
        ("loc_5", "@fragment fn fs_main(@location(5) x: vec4<f32>) -> @location(0) vec4<f32> { return x; }"),
        (
            "builtin_front_facing",
            "@fragment fn fs_main(@builtin(front_facing) f: bool) -> @location(0) vec4<f32> { return vec4<f32>(f32(f)); }",
        ),
        (
            "builtin_sample_index",
            "@fragment fn fs_main(@builtin(sample_index) i: u32) -> @location(0) vec4<f32> { return vec4<f32>(f32(i)); }",
        ),
        (
            "interp_flat",
            "@fragment fn fs_main(@location(0) @interpolate(flat) uv: vec2<f32>) -> @location(0) vec4<f32> { return vec4<f32>(uv, 0.0, 1.0); }",
        ),
        (
            "interp_linear",
            "@fragment fn fs_main(@location(0) @interpolate(linear) uv: vec2<f32>) -> @location(0) vec4<f32> { return vec4<f32>(uv, 0.0, 1.0); }",
        ),
        (
            "interp_sample",
            "@fragment fn fs_main(@location(0) @interpolate(perspective, sample) uv: vec2<f32>) -> @location(0) vec4<f32> { return vec4<f32>(uv, 0.0, 1.0); }",
        ),
        (
            "interp_centroid",
            "@fragment fn fs_main(@location(0) @interpolate(perspective, centroid) uv: vec2<f32>) -> @location(0) vec4<f32> { return vec4<f32>(uv, 0.0, 1.0); }",
        ),
        (
            "dup_location",
            "@fragment fn fs_main(@location(0) a: vec2<f32>, @location(0) b: vec2<f32>) -> @location(0) vec4<f32> { return vec4<f32>(a + b, 0.0, 1.0); }",
        ),
        // Wrong outputs
        ("no_output", "@fragment fn fs_main() {}"),
        ("output_loc1", "@fragment fn fs_main() -> @location(1) vec4<f32> { return vec4<f32>(1.0); }"),
        ("output_vec3", "@fragment fn fs_main() -> @location(0) vec3<f32> { return vec3<f32>(1.0); }"),
        (
            "output_mrt",
            "struct Out { @location(0) a: vec4<f32>, @location(1) b: vec4<f32> }\n@fragment fn fs_main() -> Out { return Out(vec4<f32>(1.0), vec4<f32>(0.0)); }",
        ),
        (
            "output_depth",
            "struct Out { @location(0) c: vec4<f32>, @builtin(frag_depth) d: f32 }\n@fragment fn fs_main() -> Out { return Out(vec4<f32>(1.0), 0.5); }",
        ),
        (
            "output_sample_mask",
            "struct Out { @location(0) c: vec4<f32>, @builtin(sample_mask) m: u32 }\n@fragment fn fs_main() -> Out { return Out(vec4<f32>(1.0), 1u); }",
        ),
    ];

    for &(label, wgsl) in cases {
        let err = validate_shader(&sprite_desc(label, SpriteBlend::Alpha, wgsl), TrustLevel::Untrusted)
            .expect_err(&format!("case `{label}` must be rejected"));
        assert!(!matches!(err, ShaderError::Parse(_)), "case `{label}` failed with parse error instead of ABI/validation: {err}");
    }

    // Dual-source blending is rejected up front by the parser with Capabilities::empty().
    for wgsl in [
        "struct Out { @location(0) @blend_src(0) a: vec4<f32>, @location(0) @blend_src(1) b: vec4<f32> }\n@fragment fn fs_main() -> Out { return Out(vec4<f32>(1.0), vec4<f32>(0.0)); }",
        "enable dual_source_blending;\nstruct Out { @location(0) @blend_src(0) a: vec4<f32>, @location(0) @blend_src(1) b: vec4<f32> }\n@fragment fn fs_main() -> Out { return Out(vec4<f32>(1.0), vec4<f32>(0.0)); }",
    ] {
        let err = validate_shader(&sprite_desc("output_dual_source", SpriteBlend::Alpha, wgsl), TrustLevel::Untrusted)
            .expect_err("dual-source output must be rejected");
        assert!(err.to_string().contains("dual_source_blending"), "unexpected error: {err}");
    }
}

#[test]
fn capabilities_and_grants_gate_sprite_and_scene_independently() {
    // Standalone default registry keeps scene=true, sprite=false.
    let standalone = ShaderRegistry::default();
    let s_id = standalone.register("p", sprite_desc("s", SpriteBlend::Alpha, MIN_SPRITE_WGSL)).unwrap();
    let e_id = standalone.register("p", effect_desc("e")).unwrap();
    assert_eq!(standalone.enable(s_id), ShaderStatus::Unsupported);
    assert!(standalone.sprite_snapshot().is_empty());
    assert_eq!(standalone.enable(e_id), ShaderStatus::Pending);

    // Engine-managed registry starts empty: both scene and sprite are Unsupported.
    let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
    let reg = ensure_registry(&mut engine);
    let sp = reg.register("p", sprite_desc("s", SpriteBlend::Alpha, MIN_SPRITE_WGSL)).unwrap();
    let fx = reg.register("p", effect_desc("e")).unwrap();
    assert_eq!(reg.enable(sp), ShaderStatus::Unsupported);
    assert_eq!(reg.enable(fx), ShaderStatus::Unsupported);

    // Denied takes precedence over Unsupported.
    let denied_sp =
        reg.register_mod(ModuleId(1), 1, "m", ShaderAccess::NONE, sprite_desc("d", SpriteBlend::Alpha, MIN_SPRITE_WGSL)).unwrap();
    assert_eq!(reg.enable(denied_sp), ShaderStatus::Denied);

    // Sprite-only capability enables sprite while scene stays Unsupported.
    reg.add_capabilities(ShaderCapabilities { scene: false, sprite: true });
    assert_eq!(reg.enable(sp), ShaderStatus::Pending);
    assert_eq!(reg.enable(fx), ShaderStatus::Unsupported);
    assert!(reg.sprite_snapshot().contains_key(&sp));
    assert!(reg.snapshot().effects.is_empty());

    // Loop shader requires shader.loops grant even when shader.fragment is granted.
    let frag_only = ShaderAccess::stages(Stages::FRAGMENT);
    let loop_denied = reg.register_mod(ModuleId(2), 1, "l", frag_only, sprite_desc("ld", SpriteBlend::Alpha, LOOP_SPRITE_WGSL)).unwrap();
    assert_eq!(reg.enable(loop_denied), ShaderStatus::Denied);

    let frag_and_loops = ShaderAccess { stages: Stages::FRAGMENT, loops: true, textures: false };
    let loop_ok =
        reg.register_mod(ModuleId(3), 1, "l2", frag_and_loops, sprite_desc("lo", SpriteBlend::Additive, LOOP_SPRITE_WGSL)).unwrap();
    assert_eq!(reg.enable(loop_ok), ShaderStatus::Pending);

    // Global disable transitions enabled authorized sprite shaders to Unsupported.
    reg.set_supported(false);
    assert_eq!(reg.status(sp), ShaderStatus::Unsupported);
    assert_eq!(reg.status(loop_ok), ShaderStatus::Unsupported);
    assert_eq!(reg.status(denied_sp), ShaderStatus::Denied);
    assert!(reg.sprite_snapshot().is_empty());
}

#[test]
fn sprite_active_limits_and_snapshot_isolation() {
    let reg = ShaderRegistry::with_limits(ShaderLimits::default());
    reg.add_capabilities(ShaderCapabilities { scene: true, sprite: true });

    let fx = reg.register("core", effect_desc("fx")).unwrap();
    assert_eq!(reg.enable(fx), ShaderStatus::Pending);
    let scene_snap0 = reg.snapshot();

    // Per-owner cap (4) applies to plugin owners too.
    let mut plugin_ids = Vec::new();
    for i in 0..MAX_OWNER_ACTIVE_SPRITES {
        let id = reg.register("core", sprite_desc(&format!("sp{i}"), SpriteBlend::Alpha, MIN_SPRITE_WGSL)).unwrap();
        assert_eq!(reg.enable(id), ShaderStatus::Pending);
        plugin_ids.push(id);
    }
    let extra_plugin = reg.register("core", sprite_desc("sp_extra", SpriteBlend::Alpha, MIN_SPRITE_WGSL)).unwrap();
    assert_eq!(reg.enable(extra_plugin), ShaderStatus::Limit);
    assert!(!reg.sprite_snapshot().contains_key(&extra_plugin));

    // Parameter update, Ready report, disable and Pipeline report never dirty the 3D snapshot.
    assert_eq!(reg.set_param(plugin_ids[0], 0, [2.0, 3.0, 4.0, 5.0]), ShaderStatus::Pending);
    assert_eq!(reg.sprite_snapshot()[&plugin_ids[0]].params.slots[0], [2.0, 3.0, 4.0, 5.0]);
    let reporter = reg.reporter();
    assert!(reporter.report_status(plugin_ids[0], 1, ShaderStatus::Ready));
    assert!(!reporter.report_status(plugin_ids[0], 1, ShaderStatus::DeviceLost));
    assert!(reg.sprite_snapshot().contains_key(&plugin_ids[0]));
    assert!(reporter.report_status(plugin_ids[1], 1, ShaderStatus::Pipeline));
    assert!(!reg.sprite_snapshot().contains_key(&plugin_ids[1]));
    assert!(Arc::ptr_eq(&scene_snap0, &reg.snapshot()));

    // Disabling frees a slot for the same owner.
    assert_eq!(reg.disable(plugin_ids[0]), ShaderStatus::Disabled);
    assert_eq!(reg.enable(extra_plugin), ShaderStatus::Pending);
    assert_eq!(reg.enable(plugin_ids[0]), ShaderStatus::Limit);
    assert!(Arc::ptr_eq(&scene_snap0, &reg.snapshot()));

    // Material APIs ignore sprite shaders.
    assert!(reg.material(plugin_ids[2]).is_none());
    assert!(!reg.set_material(plugin_ids[2], MaterialHandle { id: 1 }));
    let (needing, gone) = reg.sync_materials(&[]);
    assert!(needing.is_empty());
    assert!(gone.is_empty());

    // Global cap (32): already have 4 active under "core"; fill 7 more owners x 4 = 28 -> 32 total.
    let frag = ShaderAccess::stages(Stages::FRAGMENT);
    let mut active = MAX_OWNER_ACTIVE_SPRITES;
    for m in 0..8 {
        for i in 0..MAX_OWNER_ACTIVE_SPRITES {
            let id = reg
                .register_mod(ModuleId(m + 1), 1, format!("m{m}"), frag, sprite_desc(&format!("s{i}"), SpriteBlend::Alpha, MIN_SPRITE_WGSL))
                .unwrap();
            let got = reg.enable(id);
            if active < MAX_GLOBAL_ACTIVE_SPRITES {
                assert_eq!(got, ShaderStatus::Pending, "active={active}");
                active += 1;
            } else {
                assert_eq!(got, ShaderStatus::Limit, "expected global limit at active={active}");
            }
        }
    }
    assert_eq!(active, MAX_GLOBAL_ACTIVE_SPRITES);
    assert!(Arc::ptr_eq(&scene_snap0, &reg.snapshot()));
}

#[test]
fn sprite_submissions_validate_and_invalidate_across_reenable() {
    let empty = SpriteShaderFrame::default();
    assert_eq!(empty.frame, 0);
    assert!(empty.active.is_empty());
    assert!(empty.commands.is_empty());

    let reg = ShaderRegistry::default();
    reg.add_capabilities(ShaderCapabilities { scene: true, sprite: true });
    let fx = reg.register("core", effect_desc("fx")).unwrap();
    let sp = reg.register("core", sprite_desc("sp", SpriteBlend::Additive, MIN_SPRITE_WGSL)).unwrap();
    let gone = reg.register("core", sprite_desc("gone", SpriteBlend::Alpha, MIN_SPRITE_WGSL)).unwrap();
    assert!(reg.remove(gone));
    let denied = reg.register_mod(ModuleId(1), 1, "d", ShaderAccess::NONE, sprite_desc("ds", SpriteBlend::Alpha, MIN_SPRITE_WGSL)).unwrap();
    let subs = reg.sprite_submissions();

    subs.reset(7);
    assert_eq!(subs.submit(sp, unit_quad()), ShaderStatus::BadArgument); // closed
    subs.open();
    assert_eq!(subs.submit(gone, unit_quad()), ShaderStatus::Unknown);
    assert_eq!(subs.submit(fx, unit_quad()), ShaderStatus::BadArgument);
    assert_eq!(subs.submit(denied, unit_quad()), ShaderStatus::Denied);
    assert_eq!(subs.submit(sp, unit_quad()), ShaderStatus::Disabled);

    assert_eq!(reg.enable(sp), ShaderStatus::Pending);
    let mut bad = unit_quad();
    bad.size[0] = 0.0;
    assert_eq!(subs.submit(sp, bad), ShaderStatus::BadArgument);
    bad = unit_quad();
    bad.color[3] = 1.5;
    assert_eq!(subs.submit(sp, bad), ShaderStatus::BadArgument);
    bad = unit_quad();
    bad.data0[0] = 1e7;
    assert_eq!(subs.submit(sp, bad), ShaderStatus::BadArgument);
    bad = unit_quad();
    bad.center[0] = f32::NAN;
    assert_eq!(subs.submit(sp, bad), ShaderStatus::BadArgument);

    // First command uses activation=1; disable+re-enable bumps activation to 2 and drops the old command.
    assert_eq!(subs.submit(sp, unit_quad()), ShaderStatus::Pending);
    assert_eq!(reg.disable(sp), ShaderStatus::Disabled);
    assert_eq!(reg.enable(sp), ShaderStatus::Pending);
    let mut newer = unit_quad();
    newer.center = [10.0, 20.0];
    assert_eq!(subs.submit(sp, newer), ShaderStatus::Pending);
    subs.close();

    let frame = subs.finish();
    assert_eq!(frame.frame, 7);
    assert!(frame.active.contains_key(&sp));
    assert_eq!(frame.commands.len(), 1);
    assert_eq!(frame.commands[0].owner, ShaderOwner::Plugin("core"));
    assert_eq!(frame.commands[0].quad, newer);
    assert_eq!(frame.commands[0].activation, 2);
}

#[cfg(feature = "mods")]
#[test]
fn both_install_orders_share_one_registry_and_one_bridge() {
    for scene_first in [true, false] {
        let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
        let install_scene = |e: &mut Engine| {
            let reg = ensure_registry(e);
            reg.add_capabilities(ShaderCapabilities { scene: true, sprite: false });
            efeengine_shaders::ensure_mod_bridge(e).unwrap();
            reg
        };
        let install_sprite = |e: &mut Engine| {
            let reg = ensure_registry(e);
            reg.add_capabilities(ShaderCapabilities { scene: false, sprite: true });
            efeengine_shaders::ensure_mod_bridge(e).unwrap();
            reg
        };

        let (r1, r2) = if scene_first {
            (install_scene(&mut engine), install_sprite(&mut engine))
        } else {
            (install_sprite(&mut engine), install_scene(&mut engine))
        };

        // Shared registry state across both handles.
        let sp = r1.register("sp_plugin", sprite_desc("spark", SpriteBlend::Additive, MIN_SPRITE_WGSL)).unwrap();
        let fx = r2.register("fx_plugin", effect_desc("post")).unwrap();
        assert_eq!(r2.enable(sp), ShaderStatus::Pending);
        assert_eq!(r1.enable(fx), ShaderStatus::Pending);
        assert!(r2.sprite_snapshot().contains_key(&sp));
        assert_eq!(r1.snapshot().effects.len(), 1);

        // Single engine.shader v2 namespace owned by render3d.
        let idx = engine.api_index();
        let matches: Vec<_> = idx.namespaces.iter().filter(|n| n.name == "engine.shader").collect();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].version, 2);
        assert_eq!(matches[0].owner, "render3d");

        // Denial report drained in PostUpdate.
        let denied =
            r1.register_mod(ModuleId(1), 1, "m", ShaderAccess::NONE, sprite_desc("d", SpriteBlend::Alpha, MIN_SPRITE_WGSL)).unwrap();
        assert_eq!(r2.enable(denied), ShaderStatus::Denied);
        engine.run_frames(1, 1.0 / 60.0);
        assert!(r1.drain_reports().is_empty());
    }
}

#![cfg(feature = "shader-registry")]

use std::sync::Arc;
use std::thread;

use efeengine_core::scripting::ModuleId;
use efeengine_render3d::{
    MaterialHandle, ShaderAccess, ShaderDesc, ShaderError, ShaderKind, ShaderOwner, ShaderParams, ShaderRegistry, ShaderStatus, Stages,
};

const EFFECT_WGSL: &str = r"
struct Params { slots: array<vec4<f32>, 16> }
@group(1) @binding(3) var<uniform> params: Params;
@fragment fn fs_main() -> @location(0) vec4<f32> {
    return params.slots[0];
}
";

const EFFECT_LOOP_WGSL: &str = r"
struct Params { slots: array<vec4<f32>, 16> }
@group(1) @binding(3) var<uniform> params: Params;
@fragment fn fs_main() -> @location(0) vec4<f32> {
    var acc = 0.0;
    for (var i = 0; i < 4; i++) {
        acc += 0.25;
    }
    return params.slots[0] * acc;
}
";

const MATERIAL_FRAG_WGSL: &str = r"
struct Params { slots: array<vec4<f32>, 16> }
@group(2) @binding(0) var<uniform> params: Params;
@fragment fn fs_main() -> @location(0) vec4<f32> {
    return params.slots[0];
}
";

const MATERIAL_VS_FS_WGSL: &str = r"
struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv: vec2<f32>,
}
@vertex
fn vs_main(@location(0) pos: vec3<f32>) -> VertexOut {
    return VertexOut(vec4<f32>(pos, 1.0), pos, vec3<f32>(0.0, 1.0, 0.0), vec4<f32>(1.0, 0.0, 0.0, 1.0), vec2<f32>(0.0));
}
@fragment fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    return vec4<f32>(in.uv, 0.0, 1.0);
}
";

const COMPUTE_WGSL: &str = r"
@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) id: vec3<u32>) {
    _ = id;
}
";

fn effect_desc(name: &str, order: i16) -> ShaderDesc {
    ShaderDesc {
        name: name.into(),
        kind: ShaderKind::Effect { order },
        wgsl: Arc::from(EFFECT_WGSL),
        vertex: None,
        fragment: Some("fs_main".into()),
        compute: None,
        params: vec![[1.0, 2.0, 3.0, 4.0], [0.0, 0.0, 0.0, 1.0]],
        textures: Vec::new(),
    }
}

fn effect_loop_desc(name: &str, order: i16) -> ShaderDesc {
    ShaderDesc {
        name: name.into(),
        kind: ShaderKind::Effect { order },
        wgsl: Arc::from(EFFECT_LOOP_WGSL),
        vertex: None,
        fragment: Some("fs_main".into()),
        compute: None,
        params: vec![[1.0, 0.0, 0.0, 1.0]],
        textures: Vec::new(),
    }
}

fn mat_frag_desc(name: &str) -> ShaderDesc {
    ShaderDesc {
        name: name.into(),
        kind: ShaderKind::Material,
        wgsl: Arc::from(MATERIAL_FRAG_WGSL),
        vertex: None,
        fragment: Some("fs_main".into()),
        compute: None,
        params: vec![[0.2, 0.3, 0.4, 1.0]],
        textures: Vec::new(),
    }
}

fn mat_vs_fs_desc(name: &str) -> ShaderDesc {
    ShaderDesc {
        name: name.into(),
        kind: ShaderKind::Material,
        wgsl: Arc::from(MATERIAL_VS_FS_WGSL),
        vertex: Some("vs_main".into()),
        fragment: Some("fs_main".into()),
        compute: None,
        params: Vec::new(),
        textures: Vec::new(),
    }
}

fn compute_desc(name: &str) -> ShaderDesc {
    ShaderDesc {
        name: name.into(),
        kind: ShaderKind::Compute,
        wgsl: Arc::from(COMPUTE_WGSL),
        vertex: None,
        fragment: None,
        compute: Some("cs_main".into()),
        params: Vec::new(),
        textures: Vec::new(),
    }
}

#[test]
fn status_codes_and_params_layout_match_design() {
    assert_eq!(ShaderStatus::Ready as i32, 0);
    assert_eq!(ShaderStatus::Pending as i32, 1);
    assert_eq!(ShaderStatus::Disabled as i32, 2);
    assert_eq!(ShaderStatus::Unknown as i32, 3);
    assert_eq!(ShaderStatus::Denied as i32, 4);
    assert_eq!(ShaderStatus::Unsupported as i32, 5);
    assert_eq!(ShaderStatus::BadArgument as i32, 6);
    assert_eq!(ShaderStatus::Limit as i32, 7);
    assert_eq!(ShaderStatus::Pipeline as i32, 8);
    assert_eq!(ShaderStatus::DeviceLost as i32, 9);

    assert_eq!(size_of::<ShaderParams>(), 256);
    assert_eq!(align_of::<ShaderParams>(), 16);
}

#[test]
fn all_thirty_two_access_grant_combinations_for_every_shader_kind() {
    for mask in 0u8..32 {
        let granted = ShaderAccess {
            stages: Stages { vertex: mask & 1 != 0, fragment: mask & 2 != 0, compute: mask & 4 != 0 },
            loops: mask & 8 != 0,
            textures: mask & 16 != 0,
        };
        let cases = [
            ("fx", effect_desc("fx", 0), ShaderAccess::stages(Stages::FRAGMENT), false),
            ("fx_loop", effect_loop_desc("fx_loop", 0), ShaderAccess { stages: Stages::FRAGMENT, loops: true, textures: false }, false),
            ("mat_fs", mat_frag_desc("mat_fs"), ShaderAccess::stages(Stages::FRAGMENT), false),
            (
                "mat_vs_fs",
                mat_vs_fs_desc("mat_vs_fs"),
                ShaderAccess::stages(Stages { vertex: true, fragment: true, compute: false }),
                false,
            ),
            ("comp", compute_desc("comp"), ShaderAccess::stages(Stages::COMPUTE), true),
        ];
        for (name, desc, required, is_compute) in cases {
            let reg = ShaderRegistry::default();
            let id = reg.register_mod(ModuleId(1), 1, "test_mod", granted, desc).expect("registers");
            assert_eq!(reg.status(id), ShaderStatus::Disabled);
            assert!(reg.drain_reports().is_empty(), "no report before enable");

            let missing = granted.missing(required);
            let got = reg.enable(id);
            if !missing.is_empty() {
                assert_eq!(got, ShaderStatus::Denied, "mask={mask} shader={name}");
                assert_eq!(reg.status(id), ShaderStatus::Denied);
                let reports = reg.drain_reports();
                assert_eq!(reports.len(), 1, "mask={mask} shader={name}: {reports:?}");
                assert!(reports[0].contains(name), "{}", reports[0]);
                assert!(reports[0].contains("denied"), "{}", reports[0]);
                assert_eq!(reports[0].contains("shader.vertex"), missing.stages.vertex, "{}", reports[0]);
                assert_eq!(reports[0].contains("shader.fragment"), missing.stages.fragment, "{}", reports[0]);
                assert_eq!(reports[0].contains("shader.compute"), missing.stages.compute, "{}", reports[0]);
                assert_eq!(reports[0].contains("shader.loops"), missing.loops, "{}", reports[0]);

                // Repeated enable emits no duplicate report.
                assert_eq!(reg.enable(id), ShaderStatus::Denied);
                assert!(reg.drain_reports().is_empty());
                assert!(reg.snapshot().effects.is_empty());
                assert!(reg.snapshot().materials.is_empty());
            } else if is_compute {
                assert_eq!(got, ShaderStatus::Unsupported, "mask={mask} shader={name}");
                assert!(reg.drain_reports().is_empty());
            } else {
                assert_eq!(got, ShaderStatus::Pending, "mask={mask} shader={name}");
                assert!(reg.drain_reports().is_empty());
            }
        }
    }
}

#[test]
fn denied_before_unsupported_before_limit() {
    let reg = ShaderRegistry::default();
    let frag = ShaderAccess::stages(Stages::FRAGMENT);

    // Missing stage or loop grant + SDL unsupported => Denied (not Unsupported).
    let unauth = reg.register_mod(ModuleId(1), 1, "m1", ShaderAccess::NONE, effect_desc("unauth", 0)).unwrap();
    let loop_unauth = reg.register_mod(ModuleId(1), 1, "m1", frag, effect_loop_desc("loop_unauth", 0)).unwrap();
    reg.set_supported(false);
    assert_eq!(reg.enable(unauth), ShaderStatus::Denied);
    assert_eq!(reg.enable(loop_unauth), ShaderStatus::Denied);
    assert_eq!(reg.drain_reports().len(), 2);

    // Authorized + SDL unsupported => Unsupported.
    let auth = reg.register_mod(ModuleId(1), 1, "m1", frag, effect_desc("auth", 1)).unwrap();
    assert_eq!(reg.enable(auth), ShaderStatus::Unsupported);

    // Fill global effect cap (4) with supported mode, then check Denied > Unsupported > Limit.
    let reg = ShaderRegistry::default();
    for i in 0..4 {
        let id = reg.register("core", effect_desc(&format!("e{i}"), i)).unwrap();
        assert_eq!(reg.enable(id), ShaderStatus::Pending);
    }
    let denied_at_cap = reg.register_mod(ModuleId(2), 1, "m2", ShaderAccess::NONE, effect_desc("no_grant", 5)).unwrap();
    assert_eq!(reg.enable(denied_at_cap), ShaderStatus::Denied);

    let loop_denied_at_cap = reg.register_mod(ModuleId(2), 1, "m2", frag, effect_loop_desc("no_loop_grant", 5)).unwrap();
    assert_eq!(reg.enable(loop_denied_at_cap), ShaderStatus::Denied);

    let comp_at_cap = reg.register_mod(ModuleId(2), 1, "m2", ShaderAccess::stages(Stages::COMPUTE), compute_desc("cs")).unwrap();
    assert_eq!(reg.enable(comp_at_cap), ShaderStatus::Unsupported);

    let limited = reg.register("core", effect_desc("e4", 6)).unwrap();
    assert_eq!(reg.enable(limited), ShaderStatus::Limit);

    reg.set_supported(false);
    let auth_while_sdl = reg.register("core", effect_desc("e5", 7)).unwrap();
    assert_eq!(reg.enable(auth_while_sdl), ShaderStatus::Unsupported);
}

#[test]
fn mod_and_global_quotas_enforced() {
    let frag = ShaderAccess::stages(Stages::FRAGMENT);
    // 8 shader assets per mod.
    let reg = ShaderRegistry::default();
    for i in 0..8 {
        reg.register_mod(ModuleId(1), 1, "m1", frag, effect_desc(&format!("s{i}"), i)).unwrap();
    }
    let err = reg.register_mod(ModuleId(1), 1, "m1", frag, effect_desc("s8", 8)).unwrap_err();
    assert!(matches!(err, ShaderError::Limit { what: "mod shaders", .. }), "{err}");

    // 256 KiB total WGSL per mod (4 x 64 KiB allowed, 5th rejected).
    let reg = ShaderRegistry::default();
    let pad = " ".repeat(64 * 1024 - EFFECT_WGSL.len());
    let big_wgsl: Arc<str> = Arc::from(format!("{pad}{EFFECT_WGSL}"));
    for i in 0..4 {
        let mut d = effect_desc(&format!("b{i}"), i);
        d.wgsl = Arc::clone(&big_wgsl);
        reg.register_mod(ModuleId(1), 1, "m1", frag, d).unwrap();
    }
    let err = reg.register_mod(ModuleId(1), 1, "m1", frag, effect_desc("b4", 4)).unwrap_err();
    assert!(matches!(err, ShaderError::Limit { what: "mod total WGSL bytes", .. }), "{err}");

    // 2 active effects per mod, 4 globally.
    let reg = ShaderRegistry::default();
    let a0 = reg.register_mod(ModuleId(1), 1, "m1", frag, effect_desc("a0", 0)).unwrap();
    let a1 = reg.register_mod(ModuleId(1), 1, "m1", frag, effect_desc("a1", 1)).unwrap();
    let a2 = reg.register_mod(ModuleId(1), 1, "m1", frag, effect_desc("a2", 2)).unwrap();
    assert_eq!(reg.enable(a0), ShaderStatus::Pending);
    assert_eq!(reg.enable(a1), ShaderStatus::Pending);
    assert_eq!(reg.enable(a2), ShaderStatus::Limit);
    assert_eq!(reg.disable(a0), ShaderStatus::Disabled);
    assert_eq!(reg.enable(a2), ShaderStatus::Pending);

    let b0 = reg.register_mod(ModuleId(2), 1, "m2", frag, effect_desc("b0", 3)).unwrap();
    let b1 = reg.register_mod(ModuleId(2), 1, "m2", frag, effect_desc("b1", 4)).unwrap();
    let p0 = reg.register("plugin", effect_desc("p0", 5)).unwrap();
    assert_eq!(reg.enable(b0), ShaderStatus::Pending);
    assert_eq!(reg.enable(b1), ShaderStatus::Pending);
    assert_eq!(reg.enable(p0), ShaderStatus::Limit);

    // 8 active materials per mod; plugins are not capped by per-mod quota.
    let reg = ShaderRegistry::default();
    let mut mat_ids = Vec::new();
    for i in 0..8 {
        let mut d = mat_frag_desc(&format!("m{i}"));
        d.name = format!("m{i}");
        let id = reg.register_mod(ModuleId(3), 1, "m3", frag, d).unwrap();
        mat_ids.push(id);
    }
    let reg_extra = reg.register_mod(ModuleId(3), 2, "m3", frag, mat_frag_desc("m_gen2")).unwrap();
    assert_eq!(reg.enable(reg_extra), ShaderStatus::Pending);
    // Same mod/generation cap applies to all 8 in gen 1.
    for id in mat_ids {
        assert_eq!(reg.enable(id), ShaderStatus::Pending);
    }
    // Plugin can enable > 8 materials.
    for i in 0..10 {
        let id = reg.register("core", mat_frag_desc(&format!("pm{i}"))).unwrap();
        assert_eq!(reg.enable(id), ShaderStatus::Pending);
    }
    // Add one more in gen 2 (total 9? Wait: gen 1 had 8 shaders, so register a 2nd mod with 9 using small custom limits).
    let reg_mat = ShaderRegistry::with_limits(efeengine_render3d::shader::ShaderLimits { max_mod_shaders: 10, ..Default::default() });
    for i in 0..8 {
        let id = reg_mat.register_mod(ModuleId(4), 1, "m4", frag, mat_frag_desc(&format!("x{i}"))).unwrap();
        assert_eq!(reg_mat.enable(id), ShaderStatus::Pending);
    }
    let ninth = reg_mat.register_mod(ModuleId(4), 1, "m4", frag, mat_frag_desc("x8")).unwrap();
    assert_eq!(reg_mat.enable(ninth), ShaderStatus::Limit);
}

#[test]
fn params_bounds_finiteness_and_snapshot_revision_semantics() {
    let reg = ShaderRegistry::default();
    let id = reg.register("core", effect_desc("fx", 0)).unwrap();

    // Unknown id returns Unknown even for invalid args.
    let bogus = ShaderIdExt::missing(&reg);
    assert_eq!(reg.set_param(bogus, 0, [f32::NAN; 4]), ShaderStatus::Unknown);
    assert_eq!(reg.set_param(bogus, 99, [0.0; 4]), ShaderStatus::Unknown);

    // Out-of-range and non-finite retain previous value.
    assert_eq!(reg.set_param(id, 2, [9.0; 4]), ShaderStatus::BadArgument);
    assert_eq!(reg.set_param(id, 16, [9.0; 4]), ShaderStatus::BadArgument);
    assert_eq!(reg.set_param(id, u32::MAX, [9.0; 4]), ShaderStatus::BadArgument);
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(reg.set_param(id, 0, [bad, 0.0, 0.0, 0.0]), ShaderStatus::BadArgument);
    }

    // Valid write before activation persists.
    assert_eq!(reg.set_param(id, 0, [5.0, 6.0, 7.0, 8.0]), ShaderStatus::Disabled);
    assert_eq!(reg.enable(id), ShaderStatus::Pending);
    let snap1 = reg.snapshot();
    assert_eq!(snap1.effects[0].params.slots[0], [5.0, 6.0, 7.0, 8.0]);
    assert_eq!(snap1.effects[0].params.slots[1], [0.0, 0.0, 0.0, 1.0]);
    assert_eq!(snap1.effects[0].params.slots[2], [0.0; 4]);
    let rev1 = snap1.effects[0].revision;

    // Identical write does not reallocate snapshot.
    assert_eq!(reg.set_param(id, 0, [5.0, 6.0, 7.0, 8.0]), ShaderStatus::Pending);
    let snap2 = reg.snapshot();
    assert!(Arc::ptr_eq(&snap1, &snap2));

    // Changed write updates snapshot without changing revision.
    assert_eq!(reg.set_param(id, 1, [9.0, 8.0, 7.0, 6.0]), ShaderStatus::Pending);
    let snap3 = reg.snapshot();
    assert!(!Arc::ptr_eq(&snap2, &snap3));
    assert_eq!(snap3.effects[0].revision, rev1);
    assert_eq!(snap3.effects[0].params.slots[1], [9.0, 8.0, 7.0, 6.0]);

    // Invalid write while enabled leaves previous value and snapshot untouched.
    assert_eq!(reg.set_param(id, 0, [f32::NAN; 4]), ShaderStatus::BadArgument);
    assert_eq!(reg.set_param(id, 2, [1.0; 4]), ShaderStatus::BadArgument);
    let snap4 = reg.snapshot();
    assert!(Arc::ptr_eq(&snap3, &snap4));
    assert_eq!(snap4.effects[0].params.slots[0], [5.0, 6.0, 7.0, 8.0]);
}

#[test]
fn report_status_handles_ready_pipeline_unsupported_and_ignores_stale() {
    let reg = ShaderRegistry::default();
    let id = reg.register("core", effect_desc("fx", 0)).unwrap();
    assert_eq!(reg.enable(id), ShaderStatus::Pending);
    let snap1 = reg.snapshot();
    let rev = snap1.effects[0].revision;

    // Stale revisions and non-renderer status codes are ignored.
    assert!(!reg.report_status(id, rev + 1, ShaderStatus::Ready));
    assert!(!reg.report_status(id, rev.wrapping_sub(1), ShaderStatus::Ready));
    assert!(!reg.report_status(id, rev, ShaderStatus::Pending));
    assert!(!reg.report_status(id, rev, ShaderStatus::Disabled));
    assert!(!reg.report_status(id, rev, ShaderStatus::Denied));
    assert!(!reg.report_status(id, rev, ShaderStatus::Limit));
    assert!(!reg.report_status(id, rev, ShaderStatus::DeviceLost));
    assert_eq!(reg.status(id), ShaderStatus::Pending);

    // Ready does not reallocate snapshot.
    assert!(reg.report_status(id, rev, ShaderStatus::Ready));
    assert_eq!(reg.status(id), ShaderStatus::Ready);
    assert!(Arc::ptr_eq(&snap1, &reg.snapshot()));

    // Disable then enable on an already-prepared shader returns Ready immediately.
    assert_eq!(reg.disable(id), ShaderStatus::Disabled);
    assert_eq!(reg.disable(id), ShaderStatus::Disabled);
    assert_eq!(reg.enable(id), ShaderStatus::Ready);

    // Pipeline drops it from snapshot and suppresses repeat attempts on enable.
    let snap_ready = reg.snapshot();
    assert!(reg.report_status(id, rev, ShaderStatus::Pipeline));
    assert_eq!(reg.status(id), ShaderStatus::Pipeline);
    assert_eq!(reg.enable(id), ShaderStatus::Pipeline);
    let snap_after_fail = reg.snapshot();
    assert!(!Arc::ptr_eq(&snap_ready, &snap_after_fail));
    assert!(snap_after_fail.effects.is_empty());

    // Denied shader ignores renderer reports.
    let denied = reg.register_mod(ModuleId(1), 1, "m1", ShaderAccess::NONE, effect_desc("d", 1)).unwrap();
    assert_eq!(reg.enable(denied), ShaderStatus::Denied);
    assert!(!reg.report_status(denied, 1, ShaderStatus::Ready));
    assert_eq!(reg.status(denied), ShaderStatus::Denied);

    // Unsupported report drops enabled entry from snapshot.
    let fx2 = reg.register("core", effect_desc("fx2", 2)).unwrap();
    assert_eq!(reg.enable(fx2), ShaderStatus::Pending);
    assert_eq!(reg.snapshot().effects.len(), 1);
    assert!(reg.report_status(fx2, 1, ShaderStatus::Unsupported));
    assert_eq!(reg.status(fx2), ShaderStatus::Unsupported);
    assert!(reg.snapshot().effects.is_empty());

    // Reload: failed gen 2 keeps gen 1; successful gen 2 + remove_owner(gen 1) drops gen 1 and stale report.
    let frag = ShaderAccess::stages(Stages::FRAGMENT);
    let g1 = reg.register_mod(ModuleId(9), 1, "reload_mod", frag, effect_desc("r", 10)).unwrap();
    assert_eq!(reg.enable(g1), ShaderStatus::Pending);
    let mut bad = effect_desc("r", 10);
    bad.wgsl = Arc::from("not valid wgsl");
    assert!(reg.register_mod(ModuleId(9), 2, "reload_mod", frag, bad).is_err());
    assert_eq!(reg.status(g1), ShaderStatus::Pending);
    let g2 = reg.register_mod(ModuleId(9), 2, "reload_mod", frag, effect_desc("r", 10)).unwrap();
    assert_eq!(reg.enable(g2), ShaderStatus::Pending);
    assert_eq!(reg.remove_owner(&ShaderOwner::Mod { module: ModuleId(9), generation: 1 }), 1);
    assert!(!reg.report_status(g1, 1, ShaderStatus::Ready));
    assert_eq!(reg.status(g1), ShaderStatus::Unknown);
    assert_eq!(reg.status(g2), ShaderStatus::Pending);
    assert_eq!(reg.snapshot().effects.len(), 1);
    assert_eq!(reg.snapshot().effects[0].id, g2);
}

#[test]
fn ordering_is_independent_of_registration_order() {
    #[derive(Clone)]
    struct Spec {
        is_mod: bool,
        owner: &'static str,
        local: &'static str,
        order: i16,
    }

    let specs = [
        Spec { is_mod: true, owner: "beta", local: "z", order: 10 },
        Spec { is_mod: false, owner: "alpha", local: "b", order: 0 },
        Spec { is_mod: false, owner: "alpha", local: "a", order: 0 },
        Spec { is_mod: true, owner: "alpha", local: "a", order: 0 },
        Spec { is_mod: false, owner: "gamma", local: "c", order: -5 },
    ];
    let expected = [("gamma", "c", -5), ("alpha", "a", 0), ("alpha", "a", 0), ("alpha", "b", 0), ("beta", "z", 10)];

    let orders: [&[usize]; 3] = [&[0, 1, 2, 3, 4], &[4, 3, 2, 1, 0], &[2, 4, 0, 3, 1]];
    for perm in orders {
        let reg =
            ShaderRegistry::with_limits(efeengine_render3d::shader::ShaderLimits { max_global_active_effects: 8, ..Default::default() });
        let mut meta = std::collections::HashMap::new();
        for (idx, &p) in perm.iter().enumerate() {
            let s = &specs[p];
            let id = if s.is_mod {
                reg.register_mod(
                    ModuleId(idx as u32 + 1),
                    1,
                    s.owner,
                    ShaderAccess::stages(Stages::FRAGMENT),
                    effect_desc(s.local, s.order),
                )
                .unwrap()
            } else {
                reg.register(s.owner, effect_desc(s.local, s.order)).unwrap()
            };
            assert_eq!(reg.enable(id), ShaderStatus::Pending);
            meta.insert(id, (s.owner, s.local, s.order, s.is_mod));
        }
        let snap = reg.snapshot();
        let got: Vec<(&str, &str, i16)> = snap
            .effects
            .iter()
            .map(|d| {
                let (owner, local, order, _) = meta[&d.id];
                (owner, local, order)
            })
            .collect();
        assert_eq!(got, expected);
        // Tie-breaker puts plugin before mod when (order, owner, local) match.
        let is_mods: Vec<bool> = snap.effects.iter().map(|d| meta[&d.id].3).collect();
        assert_eq!((is_mods[1], is_mods[2]), (false, true));
    }
}

#[test]
fn lookup_duplicates_materials_and_snapshot_reuse() {
    let reg = ShaderRegistry::default();
    let snap0 = reg.snapshot();
    assert!(Arc::ptr_eq(&snap0, &reg.snapshot()));

    let p_owner = ShaderOwner::Plugin("core");
    let m_owner = ShaderOwner::Mod { module: ModuleId(7), generation: 3 };

    let fx_p = reg.register("core", effect_desc("shared", 0)).unwrap();
    let fx_m = reg.register_mod(ModuleId(7), 3, "m7", ShaderAccess::stages(Stages::FRAGMENT), effect_desc("shared", 1)).unwrap();
    assert_eq!(reg.lookup(&p_owner, "shared"), Some(fx_p));
    assert_eq!(reg.lookup(&m_owner, "shared"), Some(fx_m));
    assert_eq!(reg.lookup(&p_owner, "missing"), None);
    assert!(matches!(reg.register("core", effect_desc("shared", 2)), Err(ShaderError::Duplicate(_))));

    // Registering disabled shaders does not reallocate snapshot.
    assert!(Arc::ptr_eq(&snap0, &reg.snapshot()));

    // Removing a disabled shader does not reallocate snapshot.
    assert!(reg.remove(fx_p));
    assert!(!reg.remove(fx_p));
    assert_eq!(reg.lookup(&p_owner, "shared"), None);
    assert!(Arc::ptr_eq(&snap0, &reg.snapshot()));

    // Material handle binding rules.
    let mat_id = reg.register("core", mat_frag_desc("gold")).unwrap();
    let mat2_id = reg.register("core", mat_frag_desc("silver")).unwrap();
    let unauth_mat = reg.register_mod(ModuleId(8), 1, "m8", ShaderAccess::NONE, mat_frag_desc("nope")).unwrap();
    assert_eq!(reg.material(mat_id), None);
    assert!(!reg.set_material(mat_id, MaterialHandle { id: 0 }));
    assert!(!reg.set_material(fx_m, MaterialHandle { id: 10 }));
    assert!(reg.set_material(mat_id, MaterialHandle { id: 10 }));
    assert!(!reg.set_material(mat2_id, MaterialHandle { id: 10 }));
    assert!(reg.set_material(unauth_mat, MaterialHandle { id: 11 }));
    assert_eq!(reg.material(mat_id), Some(MaterialHandle { id: 10 }));
    assert_eq!(reg.material(unauth_mat), None);
    assert!(Arc::ptr_eq(&snap0, &reg.snapshot()));

    assert_eq!(reg.enable(mat_id), ShaderStatus::Pending);
    let snap1 = reg.snapshot();
    assert!(!Arc::ptr_eq(&snap0, &snap1));
    assert_eq!(snap1.materials.len(), 1);
    assert_eq!(snap1.materials[&10].id, mat_id);
    assert_eq!(snap1.materials[&10].blend, efeengine_render3d::BlendMode::Opaque);
    assert!(Arc::ptr_eq(&snap1, &reg.snapshot()));

    assert!(!reg.set_material_blend(fx_m, efeengine_render3d::BlendMode::Additive));
    assert!(reg.set_material_blend(mat_id, efeengine_render3d::BlendMode::Additive));
    let snap2 = reg.snapshot();
    assert!(!Arc::ptr_eq(&snap1, &snap2));
    assert_eq!(snap2.materials[&10].blend, efeengine_render3d::BlendMode::Additive);
    assert!(reg.set_material_blend(mat_id, efeengine_render3d::BlendMode::Additive));
    assert!(Arc::ptr_eq(&snap2, &reg.snapshot()));

    // Cloning shares state across threads safely.
    let clones: Vec<_> = (0..4).map(|_| reg.clone()).collect();
    let handles: Vec<_> = clones
        .into_iter()
        .map(|r| {
            thread::spawn(move || {
                for _ in 0..50 {
                    let _ = r.snapshot();
                    let _ = r.status(mat_id);
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }

    // Monotonic ids are never reused.
    let fx_new = reg.register("core", effect_desc("new", 0)).unwrap();
    assert!(fx_new > unauth_mat);
    assert!(fx_new > fx_p);
}

struct ShaderIdExt;

impl ShaderIdExt {
    fn missing(reg: &ShaderRegistry) -> efeengine_render3d::ShaderId {
        let id = reg.register("tmp", effect_desc("tmp_missing", 0)).unwrap();
        assert!(reg.remove(id));
        id
    }
}

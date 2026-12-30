//! The generated WGSL declares the layouts the Rust side fills, and omits disabled features.
//! Reflected with naga; needs no adapter.

use std::mem::offset_of;

#[cfg(feature = "pbr")]
use efeengine_render3d::contract::EnvGpu;
#[cfg(feature = "sky")]
use efeengine_render3d::contract::SkyGpu;
#[cfg(feature = "shadows")]
use efeengine_render3d::contract::{CascadeGpu, CasterGpu, MAX_CASCADES, MAX_SHADOW_POINT_LIGHTS, PointShadowGpu, ShadowGpu};
#[cfg(feature = "skinning")]
use efeengine_render3d::contract::{JointGpu, MAX_JOINTS};
use efeengine_render3d::contract::{LightGpu, MaterialGpu, ViewGpu};
use efeengine_render3d::gpu::shaders;
use naga::{Binding, TypeInner};

fn module() -> naga::Module {
    parse(shaders::FORWARD)
}

fn parse(source: &str) -> naga::Module {
    let module = naga::front::wgsl::parse_str(source).expect("parses");
    // without any capability: nothing beyond what every backend has
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
        .validate(&module)
        .expect("validates");
    module
}

fn members(module: &naga::Module, name: &str) -> (Vec<(String, u32)>, u32) {
    let (_, ty) = module.types.iter().find(|(_, t)| t.name.as_deref() == Some(name)).expect(name);
    let TypeInner::Struct { members, span } = &ty.inner else { panic!("{name} is not a struct") };
    (members.iter().map(|m| (m.name.clone().unwrap(), m.offset)).collect(), *span)
}

fn expect(module: &naga::Module, name: &str, size: usize, fields: &[(&str, usize)]) {
    let (found, span) = members(module, name);
    let want: Vec<(String, u32)> = fields.iter().map(|&(n, o)| (n.to_owned(), o as u32)).collect();
    assert_eq!((found, span as usize), (want, size), "{name}");
}

#[test]
fn uniform_structs_match() {
    let module = module();
    expect(
        &module,
        "Light",
        size_of::<LightGpu>(),
        &[
            ("position_kind", offset_of!(LightGpu, position_kind)),
            ("direction_range", offset_of!(LightGpu, direction_range)),
            ("color_intensity", offset_of!(LightGpu, color_intensity)),
        ],
    );
    expect(
        &module,
        "View",
        size_of::<ViewGpu>(),
        &[
            ("view_projection", offset_of!(ViewGpu, view_projection)),
            ("view", offset_of!(ViewGpu, view)),
            ("eye_exposure", offset_of!(ViewGpu, eye_exposure)),
            ("ambient", offset_of!(ViewGpu, ambient)),
            ("counts", offset_of!(ViewGpu, counts)),
            ("lights", offset_of!(ViewGpu, lights)),
            ("sky", offset_of!(ViewGpu, sky)),
        ],
    );
    expect(
        &module,
        "Material",
        size_of::<MaterialGpu>(),
        &[
            ("base_color", offset_of!(MaterialGpu, base_color)),
            ("factors", offset_of!(MaterialGpu, factors)),
            ("flags", offset_of!(MaterialGpu, flags)),
        ],
    );
}

#[test]
fn vertex_inputs_cover_locations_0_to_10() {
    let module = module();
    let vertex = module.entry_points.iter().find(|e| e.name == "vs_main").expect("vs_main");
    let TypeInner::Struct { members, .. } = &module.types[vertex.function.arguments[0].ty].inner else { panic!("struct") };
    let found: Vec<(u32, u32)> = members
        .iter()
        .map(|m| {
            let Some(Binding::Location { location, .. }) = m.binding else { panic!("location") };
            (location, module.types[m.ty].inner.size(module.to_ctx()) / 4)
        })
        .collect();
    let widths = [3, 3, 2, 4, 4, 4, 4, 4, 4, 4, 4];
    assert_eq!(found, widths.iter().enumerate().map(|(i, &w)| (i as u32, w)).collect::<Vec<_>>());
}

#[test]
fn fullscreen_vertex_contract_matches() {
    let module = parse(shaders::FULLSCREEN);
    let vertex = module.entry_points.iter().find(|e| e.name == "vs_fullscreen").expect("vs_fullscreen");
    let result = vertex.function.result.as_ref().expect("result");
    let TypeInner::Struct { members, .. } = &module.types[result.ty].inner else { panic!("EffectIn struct") };
    assert_eq!(members.len(), 2);
    assert_eq!(members[0].binding, Some(Binding::BuiltIn(naga::BuiltIn::Position { invariant: false })));
    assert!(matches!(members[1].binding, Some(Binding::Location { location: 0, .. })));
    assert_eq!(module.types[members[1].ty].inner.size(module.to_ctx()), 8);
}

#[test]
fn entry_points_and_bindings_match_features() {
    let forward = module();
    let has_entry = |m: &naga::Module, name: &str| m.entry_points.iter().any(|e| e.name == name);
    let has_binding = |m: &naga::Module, group: u32, binding: u32| {
        m.global_variables.iter().any(|(_, v)| v.binding.as_ref().is_some_and(|b| b.group == group && b.binding == binding))
    };

    assert!(has_entry(&forward, "vs_main"));
    assert!(has_entry(&forward, "fs_unlit"));
    assert!(has_binding(&forward, 0, 0));
    assert!(has_binding(&forward, 1, 0));
    assert!(has_binding(&forward, 1, 1));
    assert!(has_binding(&forward, 1, 2));

    assert_eq!(has_entry(&forward, "fs_pbr"), cfg!(feature = "pbr"));
    assert_eq!(has_entry(&forward, "fs_pbr_env"), cfg!(feature = "pbr") && !cfg!(feature = "shadows"));
    for binding in 3..=6 {
        assert_eq!(has_binding(&forward, 1, binding), cfg!(feature = "pbr"), "material binding {binding}");
    }
    for binding in 4..=7 {
        assert_eq!(has_binding(&forward, 2, binding), cfg!(feature = "pbr"), "env binding {binding}");
    }
    if !cfg!(feature = "pbr") {
        assert!(!shaders::FORWARD.contains("pbr_neutral"));
        assert!(!shaders::FORWARD.contains("fn lighting("));
        assert!(!shaders::FORWARD.contains("ibl_lighting"));
        assert!(!shaders::FORWARD.contains("struct Env"));
    }

    assert_eq!(has_entry(&forward, "fs_pbr_shadowed"), cfg!(feature = "shadows"));
    for binding in 0..=3 {
        assert_eq!(has_binding(&forward, 2, binding), cfg!(feature = "shadows"), "shadow binding {binding}");
    }
    if !cfg!(feature = "shadows") {
        assert!(!shaders::FORWARD.contains("light_visibility"));
        assert!(!shaders::FORWARD.contains("point_light_visibility"));
        assert!(!shaders::FORWARD.contains("struct Cascade"));
        assert!(!shaders::FORWARD.contains("struct PointShadow"));
        assert!(!shaders::FORWARD.contains("struct Shadow"));
    }

    assert_eq!(has_entry(&forward, "vs_skinned"), cfg!(feature = "skinning"));
    assert_eq!(has_binding(&forward, 3, 0), cfg!(feature = "skinning"));
    if !cfg!(feature = "skinning") {
        assert!(!shaders::FORWARD.contains("joint_blend"));
        assert!(!shaders::FORWARD.contains("struct SkinIn"));
    }
}

#[cfg(feature = "pbr")]
#[test]
fn env_struct_matches() {
    assert_eq!(size_of::<EnvGpu>(), 192);
    expect(
        &module(),
        "Env",
        size_of::<EnvGpu>(),
        &[
            ("params", offset_of!(EnvGpu, params)),
            ("sky", offset_of!(EnvGpu, sky)),
            ("ground", offset_of!(EnvGpu, ground)),
            ("sh", offset_of!(EnvGpu, sh)),
        ],
    );
}

#[cfg(feature = "shadows")]
#[test]
fn shadow_structs_match() {
    assert_eq!(size_of::<CascadeGpu>(), 112);
    assert_eq!(size_of::<PointShadowGpu>(), 64);
    assert_eq!(size_of::<ShadowGpu>(), 720);
    assert_eq!(size_of::<CasterGpu>(), 64);
    assert_eq!(MAX_CASCADES, 4);
    assert_eq!(MAX_SHADOW_POINT_LIGHTS, 4);

    let forward = module();
    expect(
        &forward,
        "Cascade",
        size_of::<CascadeGpu>(),
        &[
            ("light_view_projection", offset_of!(CascadeGpu, light_view_projection)),
            ("atlas_rect", offset_of!(CascadeGpu, atlas_rect)),
            ("params", offset_of!(CascadeGpu, params)),
            ("more", offset_of!(CascadeGpu, more)),
        ],
    );
    expect(
        &forward,
        "PointShadow",
        size_of::<PointShadowGpu>(),
        &[
            ("pos_near", offset_of!(PointShadowGpu, pos_near)),
            ("range_bias", offset_of!(PointShadowGpu, range_bias)),
            ("pcf_tile", offset_of!(PointShadowGpu, pcf_tile)),
            ("info", offset_of!(PointShadowGpu, info)),
        ],
    );
    expect(
        &forward,
        "Shadow",
        size_of::<ShadowGpu>(),
        &[
            ("counts", offset_of!(ShadowGpu, counts)),
            ("cascades", offset_of!(ShadowGpu, cascades)),
            ("points", offset_of!(ShadowGpu, points)),
        ],
    );
    let caster = parse(shaders::CASTER);
    expect(&caster, "Caster", size_of::<CasterGpu>(), &[("light_view_projection", offset_of!(CasterGpu, light_view_projection))]);
    let (_, binding) =
        caster.global_variables.iter().find(|(_, v)| v.binding.as_ref().is_some_and(|b| b.group == 0 && b.binding == 0)).unwrap();
    assert_eq!(caster.types[binding.ty].inner.size(caster.to_ctx()) as usize, size_of::<CasterGpu>());
    if !cfg!(feature = "skinning") {
        assert!(!shaders::CASTER.contains("vs_caster_skinned"));
        assert!(!shaders::CASTER.contains("joint_blend"));
    }
}

#[cfg(feature = "sky")]
#[test]
fn sky_struct_matches() {
    expect(
        &parse(shaders::SKY),
        "Sky",
        size_of::<SkyGpu>(),
        &[
            ("inverse_view_projection", offset_of!(SkyGpu, inverse_view_projection)),
            ("top", offset_of!(SkyGpu, top)),
            ("bottom", offset_of!(SkyGpu, bottom)),
            ("padding", offset_of!(SkyGpu, padding)),
        ],
    );
}

#[cfg(feature = "skinning")]
#[test]
fn skinned_stages_read_the_skin_stream_and_a_whole_palette() {
    #[allow(unused_mut)]
    let mut checks = vec![(shaders::FORWARD, "vs_skinned")];
    #[cfg(feature = "shadows")]
    checks.push((shaders::CASTER, "vs_caster_skinned"));
    for (source, entry) in checks {
        let module = parse(source);
        let vertex = module.entry_points.iter().find(|e| e.name == entry).expect(entry);
        let mut skin = Vec::new();
        for argument in &vertex.function.arguments {
            let TypeInner::Struct { members, .. } = &module.types[argument.ty].inner else { panic!("struct") };
            for member in members {
                let Some(Binding::Location { location, .. }) = member.binding else { panic!("location") };
                if location > 10 {
                    skin.push((location, module.types[member.ty].inner.clone()));
                }
            }
        }
        let [(11, TypeInner::Vector { scalar: joints, .. }), (12, TypeInner::Vector { scalar: weights, .. })] = &skin[..] else {
            panic!("{skin:?}")
        };
        assert_eq!((joints.kind, weights.kind), (naga::ScalarKind::Uint, naga::ScalarKind::Float));
        let (_, palette) = module.global_variables.iter().find(|(_, v)| v.binding.as_ref().is_some_and(|b| b.group == 3)).unwrap();
        assert_eq!(module.types[palette.ty].inner.size(module.to_ctx()) as usize, MAX_JOINTS * size_of::<JointGpu>());
    }
}

#[test]
fn particle_and_decal_structs_and_shaders_match() {
    use efeengine_render3d::contract::{DecalInstanceGpu, DecalPassGpu, ParticleInstanceGpu};

    assert_eq!(size_of::<ParticleInstanceGpu>(), 48);
    assert_eq!(size_of::<DecalPassGpu>(), 144);
    assert_eq!(size_of::<DecalInstanceGpu>(), 144);

    let particle = parse(shaders::PARTICLE);
    let vs = particle.entry_points.iter().find(|e| e.name == "vs_particle").expect("vs_particle");
    assert!(particle.entry_points.iter().any(|e| e.name == "fs_particle"));
    let TypeInner::Struct { members, .. } = &particle.types[vs.function.arguments[0].ty].inner else { panic!("struct") };
    let attrs: Vec<(u32, u32)> = members
        .iter()
        .map(|m| {
            let Some(Binding::Location { location, .. }) = m.binding else { panic!("location") };
            (location, particle.types[m.ty].inner.size(particle.to_ctx()) / 4)
        })
        .collect();
    assert_eq!(attrs, [(0, 2), (1, 2), (2, 4), (3, 4), (4, 4)]);
    assert!(particle.global_variables.iter().any(|(_, v)| v.binding.as_ref().is_some_and(|b| b.group == 0 && b.binding == 0)));
    for b in 0..=2 {
        assert!(particle.global_variables.iter().any(|(_, v)| v.binding.as_ref().is_some_and(|bd| bd.group == 1 && bd.binding == b)));
    }

    let decal = parse(shaders::DECAL);
    expect(
        &decal,
        "DecalPass",
        size_of::<DecalPassGpu>(),
        &[
            ("inv_view_projection", offset_of!(DecalPassGpu, inv_view_projection)),
            ("view_projection", offset_of!(DecalPassGpu, view_projection)),
            ("viewport", offset_of!(DecalPassGpu, viewport)),
        ],
    );
    let vs = decal.entry_points.iter().find(|e| e.name == "vs_decal").expect("vs_decal");
    assert!(decal.entry_points.iter().any(|e| e.name == "fs_decal"));
    let TypeInner::Struct { members, .. } = &decal.types[vs.function.arguments[0].ty].inner else { panic!("struct") };
    let attrs: Vec<(u32, u32)> = members
        .iter()
        .map(|m| {
            let Some(Binding::Location { location, .. }) = m.binding else { panic!("location") };
            (location, decal.types[m.ty].inner.size(decal.to_ctx()) / 4)
        })
        .collect();
    assert_eq!(attrs, [(0, 3), (1, 4), (2, 4), (3, 4), (4, 4), (5, 4), (6, 4), (7, 4), (8, 4), (9, 4)]);
    for b in 0..=2 {
        assert!(decal.global_variables.iter().any(|(_, v)| v.binding.as_ref().is_some_and(|bd| bd.group == 0 && bd.binding == b)));
        assert!(decal.global_variables.iter().any(|(_, v)| v.binding.as_ref().is_some_and(|bd| bd.group == 1 && bd.binding == b)));
    }
}

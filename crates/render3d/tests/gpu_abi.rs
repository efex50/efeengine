//! The WGSL declares the layouts the Rust side fills. Reflected with naga; needs no adapter.

use std::mem::offset_of;

use efeengine_render3d::contract::{JointGpu, LightGpu, MAX_JOINTS, MaterialGpu, ShadowGpu, SkyGpu, ViewGpu};
use naga::{Binding, TypeInner};

const SHADER: &str = concat!(
    include_str!("../src/shaders/forward.wgsl"),
    include_str!("../src/shaders/lighting.wgsl"),
    include_str!("../src/shaders/receive.wgsl"),
    include_str!("../src/shaders/skin.wgsl"),
    include_str!("../src/shaders/skin_forward.wgsl")
);
const CASTER: &str = concat!(
    include_str!("../src/shaders/caster.wgsl"),
    include_str!("../src/shaders/skin.wgsl"),
    include_str!("../src/shaders/skin_caster.wgsl")
);
const SKY: &str = include_str!("../src/shaders/sky.wgsl");

fn module() -> naga::Module {
    parse(SHADER)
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
fn shadow_and_sky_structs_match() {
    let shadow = [
        ("light_view_projection", offset_of!(ShadowGpu, light_view_projection)),
        ("params", offset_of!(ShadowGpu, params)),
        ("more", offset_of!(ShadowGpu, more)),
        ("light", offset_of!(ShadowGpu, light)),
    ];
    // the receiver and the caster read the same buffer
    expect(&module(), "Shadow", size_of::<ShadowGpu>(), &shadow);
    expect(&parse(CASTER), "Shadow", size_of::<ShadowGpu>(), &shadow);
    expect(
        &parse(SKY),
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

#[test]
fn skinned_stages_read_the_skin_stream_and_a_whole_palette() {
    for (source, entry) in [(SHADER, "vs_skinned"), (CASTER, "vs_caster_skinned")] {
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

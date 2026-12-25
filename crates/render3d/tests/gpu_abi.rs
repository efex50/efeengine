//! The WGSL declares the layouts the Rust side fills. Reflected with naga; needs no adapter.

use std::mem::offset_of;

use efeengine_render3d::contract::{LightGpu, MaterialGpu, ViewGpu};
use naga::{Binding, TypeInner};

const SHADER: &str = concat!(include_str!("../src/shaders/forward.wgsl"), include_str!("../src/shaders/lighting.wgsl"));

fn module() -> naga::Module {
    let module = naga::front::wgsl::parse_str(SHADER).expect("parses");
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

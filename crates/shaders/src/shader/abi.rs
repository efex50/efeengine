//! ABI v1 checks for shader bindings, struct layouts and stage I/O (design section 3).

use std::mem::offset_of;

use naga::valid::ModuleInfo;
use naga::{
    AddressSpace, ArraySize, Binding, BuiltIn, GlobalVariable, Handle, ImageClass, ImageDimension, Interpolation, Module, Sampling, Scalar,
    ScalarKind, ShaderStage, StructMember, Type, TypeInner, VectorSize,
};

use crate::contract::{LightGpu, MAX_LIGHTS, MaterialGpu, ViewGpu};

use super::types::{MAX_PARAM_SLOTS, ShaderError, ShaderKind, ShaderParams, Stages};

/// One resource binding present in a validated shader and the stages that really use it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct ShaderBinding {
    pub group: u32,
    pub binding: u32,
    pub visibility: Stages,
}

#[derive(Clone, Copy)]
enum BindingKind {
    View,
    Params,
    Material,
    Texture2dF32,
    FilteringSampler,
}

pub(super) fn check_bindings(module: &Module, info: &ModuleInfo, kind: ShaderKind) -> Result<Vec<ShaderBinding>, ShaderError> {
    let mut bindings = Vec::new();
    for (handle, gv) in module.global_variables.iter() {
        let Some(rb) = gv.binding else {
            continue;
        };
        let var_name = gv.name.as_deref().unwrap_or("<unnamed>");
        let (expected_kind, allowed_vis) = expected_binding(kind, rb.group, rb.binding)
            .ok_or_else(|| ShaderError::abi(format!("unexpected binding `{var_name}` at @group({}) @binding({})", rb.group, rb.binding)))?;

        check_binding_type(module, gv, var_name, rb.group, rb.binding, expected_kind)?;
        let visibility = binding_visibility(module, info, handle, var_name, rb.group, rb.binding, allowed_vis)?;
        bindings.push(ShaderBinding { group: rb.group, binding: rb.binding, visibility });
    }
    bindings.sort();
    Ok(bindings)
}

fn expected_binding(kind: ShaderKind, group: u32, binding: u32) -> Option<(BindingKind, Stages)> {
    let vf = Stages { vertex: true, fragment: true, compute: false };
    match kind {
        ShaderKind::Effect { .. } => match (group, binding) {
            (0, 0) => Some((BindingKind::View, vf)),
            (1, 0) => Some((BindingKind::Texture2dF32, Stages::FRAGMENT)),
            (1, 1) => Some((BindingKind::Texture2dF32, Stages::FRAGMENT)),
            (1, 2) => Some((BindingKind::FilteringSampler, Stages::FRAGMENT)),
            (1, 3) => Some((BindingKind::Params, Stages::FRAGMENT)),
            _ => None,
        },
        ShaderKind::Material => match (group, binding) {
            (0, 0) => Some((BindingKind::View, vf)),
            (1, 0) => Some((BindingKind::Material, Stages::FRAGMENT)),
            (1, 1 | 3 | 5) => Some((BindingKind::Texture2dF32, Stages::FRAGMENT)),
            (1, 2 | 4 | 6) => Some((BindingKind::FilteringSampler, Stages::FRAGMENT)),
            (2, 0) => Some((BindingKind::Params, vf)),
            _ => None,
        },
        // Compute has no resource model in v1 (design section 7).
        ShaderKind::Compute => None,
        // Camera at group 0 binding 0 belongs exclusively to the trusted vertex module.
        // Group 2 bindings 0..=7 carry up to 4 (texture_2d<f32>, filtering sampler) pairs.
        ShaderKind::Sprite { .. } => match (group, binding) {
            (1, 0) => Some((BindingKind::Params, Stages::FRAGMENT)),
            (2, b @ 0..=7) if b % 2 == 0 => Some((BindingKind::Texture2dF32, Stages::FRAGMENT)),
            (2, 0..=7) => Some((BindingKind::FilteringSampler, Stages::FRAGMENT)),
            _ => None,
        },
    }
}

fn binding_visibility(
    module: &Module,
    info: &ModuleInfo,
    handle: Handle<GlobalVariable>,
    var_name: &str,
    group: u32,
    binding: u32,
    allowed: Stages,
) -> Result<Stages, ShaderError> {
    let mut used = Stages::NONE;
    for (idx, ep) in module.entry_points.iter().enumerate() {
        let uses = info.get_entry_point(idx)[handle];
        if uses.is_empty() {
            continue;
        }
        if uses.contains(naga::valid::GlobalUse::WRITE) || uses.contains(naga::valid::GlobalUse::ATOMIC) {
            return Err(ShaderError::forbidden(format!(
                "binding `{var_name}` (@group({group}) @binding({binding})) is written or used atomically by `{}`",
                ep.name
            )));
        }
        match ep.stage {
            ShaderStage::Vertex => {
                if !allowed.vertex {
                    return Err(ShaderError::abi(format!(
                        "binding `{var_name}` (@group({group}) @binding({binding})) is used in vertex entry `{}` (allowed: {allowed})",
                        ep.name
                    )));
                }
                used.vertex = true;
            }
            ShaderStage::Fragment => {
                if !allowed.fragment {
                    return Err(ShaderError::abi(format!(
                        "binding `{var_name}` (@group({group}) @binding({binding})) is used in fragment entry `{}` (allowed: {allowed})",
                        ep.name
                    )));
                }
                used.fragment = true;
            }
            ShaderStage::Compute => {
                if !allowed.compute {
                    return Err(ShaderError::abi(format!(
                        "binding `{var_name}` (@group({group}) @binding({binding})) is used in compute entry `{}` (allowed: {allowed})",
                        ep.name
                    )));
                }
                used.compute = true;
            }
            _ => {}
        }
    }
    Ok(used)
}

fn check_binding_type(
    module: &Module,
    gv: &GlobalVariable,
    var_name: &str,
    group: u32,
    binding: u32,
    expected: BindingKind,
) -> Result<(), ShaderError> {
    let where_str = format!("binding `{var_name}` (@group({group}) @binding({binding}))");
    let ty = &module.types[gv.ty].inner;
    match expected {
        BindingKind::View => {
            if gv.space != AddressSpace::Uniform {
                return Err(ShaderError::abi(format!("{where_str} must be var<uniform>")));
            }
            check_view_struct(module, gv.ty, &where_str)
        }
        BindingKind::Params => {
            if gv.space != AddressSpace::Uniform {
                return Err(ShaderError::abi(format!("{where_str} must be var<uniform>")));
            }
            check_params_struct(module, gv.ty, &where_str)
        }
        BindingKind::Material => {
            if gv.space != AddressSpace::Uniform {
                return Err(ShaderError::abi(format!("{where_str} must be var<uniform>")));
            }
            check_material_struct(module, gv.ty, &where_str)
        }
        BindingKind::Texture2dF32 => {
            if gv.space != AddressSpace::Handle
                || !matches!(
                    ty,
                    TypeInner::Image {
                        dim: ImageDimension::D2,
                        arrayed: false,
                        class: ImageClass::Sampled { kind: ScalarKind::Float, multi: false }
                    }
                )
            {
                return Err(ShaderError::abi(format!("{where_str} must be texture_2d<f32>")));
            }
            Ok(())
        }
        BindingKind::FilteringSampler => {
            if gv.space != AddressSpace::Handle || !matches!(ty, TypeInner::Sampler { comparison: false }) {
                return Err(ShaderError::abi(format!("{where_str} must be a non-comparison sampler")));
            }
            Ok(())
        }
    }
}

fn struct_members<'a>(module: &'a Module, ty: Handle<Type>, ctx: &str) -> Result<(&'a [StructMember], u32), ShaderError> {
    match &module.types[ty].inner {
        TypeInner::Struct { members, span } => Ok((members, *span)),
        _ => Err(ShaderError::abi(format!("{ctx} must be a struct"))),
    }
}

fn check_struct_header(
    members: &[StructMember],
    span: u32,
    expected_len: usize,
    expected_span: usize,
    label: &str,
) -> Result<(), ShaderError> {
    if members.len() != expected_len {
        return Err(ShaderError::abi(format!("{label} has {} fields, expected {expected_len}", members.len())));
    }
    if span as usize != expected_span {
        return Err(ShaderError::abi(format!("{label} has size {span} bytes, expected {expected_span}")));
    }
    Ok(())
}

fn check_member_offset(member: &StructMember, expected_offset: usize, field_label: &str) -> Result<(), ShaderError> {
    if member.offset as usize != expected_offset {
        return Err(ShaderError::abi(format!("{field_label} is at offset {}, expected {expected_offset}", member.offset)));
    }
    Ok(())
}

fn is_vec(inner: &TypeInner, size: VectorSize, kind: ScalarKind) -> bool {
    matches!(inner, TypeInner::Vector { size: s, scalar: Scalar { kind: k, width: 4 } } if *s == size && *k == kind)
}

fn is_mat4f(inner: &TypeInner) -> bool {
    matches!(
        inner,
        TypeInner::Matrix { columns: VectorSize::Quad, rows: VectorSize::Quad, scalar: Scalar { kind: ScalarKind::Float, width: 4 } }
    )
}

fn check_vec_field(
    module: &Module,
    member: &StructMember,
    offset: usize,
    size: VectorSize,
    kind: ScalarKind,
    label: &str,
) -> Result<(), ShaderError> {
    check_member_offset(member, offset, label)?;
    if !is_vec(&module.types[member.ty].inner, size, kind) {
        let scalar = if kind == ScalarKind::Uint { "u32" } else { "f32" };
        return Err(ShaderError::abi(format!("{label} must be vec{}<{scalar}>", size as u8)));
    }
    Ok(())
}

fn check_light_struct(module: &Module, ty: Handle<Type>, ctx: &str) -> Result<(), ShaderError> {
    let (members, span) = struct_members(module, ty, ctx)?;
    check_struct_header(members, span, 3, size_of::<LightGpu>(), ctx)?;
    check_vec_field(
        module,
        &members[0],
        offset_of!(LightGpu, position_kind),
        VectorSize::Quad,
        ScalarKind::Float,
        &format!("{ctx}.position_kind"),
    )?;
    check_vec_field(
        module,
        &members[1],
        offset_of!(LightGpu, direction_range),
        VectorSize::Quad,
        ScalarKind::Float,
        &format!("{ctx}.direction_range"),
    )?;
    check_vec_field(
        module,
        &members[2],
        offset_of!(LightGpu, color_intensity),
        VectorSize::Quad,
        ScalarKind::Float,
        &format!("{ctx}.color_intensity"),
    )?;
    Ok(())
}

fn check_view_struct(module: &Module, ty: Handle<Type>, ctx: &str) -> Result<(), ShaderError> {
    let (members, span) = struct_members(module, ty, ctx)?;
    check_struct_header(members, span, 7, size_of::<ViewGpu>(), ctx)?;

    check_member_offset(&members[0], offset_of!(ViewGpu, view_projection), &format!("{ctx}.view_projection"))?;
    if !is_mat4f(&module.types[members[0].ty].inner) {
        return Err(ShaderError::abi(format!("{ctx}.view_projection must be mat4x4<f32>")));
    }
    check_member_offset(&members[1], offset_of!(ViewGpu, view), &format!("{ctx}.view"))?;
    if !is_mat4f(&module.types[members[1].ty].inner) {
        return Err(ShaderError::abi(format!("{ctx}.view must be mat4x4<f32>")));
    }
    check_vec_field(
        module,
        &members[2],
        offset_of!(ViewGpu, eye_exposure),
        VectorSize::Quad,
        ScalarKind::Float,
        &format!("{ctx}.eye_exposure"),
    )?;
    check_vec_field(module, &members[3], offset_of!(ViewGpu, ambient), VectorSize::Quad, ScalarKind::Float, &format!("{ctx}.ambient"))?;
    check_vec_field(module, &members[4], offset_of!(ViewGpu, counts), VectorSize::Quad, ScalarKind::Uint, &format!("{ctx}.counts"))?;

    check_member_offset(&members[5], offset_of!(ViewGpu, lights), &format!("{ctx}.lights"))?;
    match module.types[members[5].ty].inner {
        TypeInner::Array { base, size: ArraySize::Constant(n), stride } => {
            if n.get() as usize != MAX_LIGHTS {
                return Err(ShaderError::abi(format!("{ctx}.lights length is {}, expected {MAX_LIGHTS}", n.get())));
            }
            if stride as usize != size_of::<LightGpu>() {
                return Err(ShaderError::abi(format!("{ctx}.lights stride is {stride}, expected {}", size_of::<LightGpu>())));
            }
            check_light_struct(module, base, &format!("{ctx}.lights[]"))?;
        }
        _ => return Err(ShaderError::abi(format!("{ctx}.lights must be array<Light, {MAX_LIGHTS}>"))),
    }
    check_vec_field(module, &members[6], offset_of!(ViewGpu, sky), VectorSize::Quad, ScalarKind::Float, &format!("{ctx}.sky"))?;
    Ok(())
}

fn check_params_struct(module: &Module, ty: Handle<Type>, ctx: &str) -> Result<(), ShaderError> {
    let (members, span) = struct_members(module, ty, ctx)?;
    check_struct_header(members, span, 1, size_of::<ShaderParams>(), ctx)?;
    check_member_offset(&members[0], offset_of!(ShaderParams, slots), &format!("{ctx}.slots"))?;
    match module.types[members[0].ty].inner {
        TypeInner::Array { base, size: ArraySize::Constant(n), stride } => {
            if n.get() as usize != MAX_PARAM_SLOTS {
                return Err(ShaderError::abi(format!("{ctx}.slots length is {}, expected {MAX_PARAM_SLOTS}", n.get())));
            }
            if stride != 16 {
                return Err(ShaderError::abi(format!("{ctx}.slots stride is {stride}, expected 16")));
            }
            if !is_vec(&module.types[base].inner, VectorSize::Quad, ScalarKind::Float) {
                return Err(ShaderError::abi(format!("{ctx}.slots element must be vec4<f32>")));
            }
            Ok(())
        }
        _ => Err(ShaderError::abi(format!("{ctx}.slots must be array<vec4<f32>, {MAX_PARAM_SLOTS}>"))),
    }
}

fn check_material_struct(module: &Module, ty: Handle<Type>, ctx: &str) -> Result<(), ShaderError> {
    let (members, span) = struct_members(module, ty, ctx)?;
    check_struct_header(members, span, 3, size_of::<MaterialGpu>(), ctx)?;
    check_vec_field(
        module,
        &members[0],
        offset_of!(MaterialGpu, base_color),
        VectorSize::Quad,
        ScalarKind::Float,
        &format!("{ctx}.base_color"),
    )?;
    check_vec_field(module, &members[1], offset_of!(MaterialGpu, factors), VectorSize::Quad, ScalarKind::Float, &format!("{ctx}.factors"))?;
    check_vec_field(module, &members[2], offset_of!(MaterialGpu, flags), VectorSize::Quad, ScalarKind::Uint, &format!("{ctx}.flags"))?;
    Ok(())
}

struct IoItem<'a> {
    binding: &'a Binding,
    inner: &'a TypeInner,
}

fn collect_io<'a>(module: &'a Module, ty: Handle<Type>, binding: Option<&'a Binding>, ctx: &str) -> Result<Vec<IoItem<'a>>, ShaderError> {
    if let Some(binding) = binding {
        return Ok(vec![IoItem { binding, inner: &module.types[ty].inner }]);
    }
    match &module.types[ty].inner {
        TypeInner::Struct { members, .. } => {
            let mut out = Vec::with_capacity(members.len());
            for member in members {
                let Some(ref b) = member.binding else {
                    let f = member.name.as_deref().unwrap_or("<field>");
                    return Err(ShaderError::abi(format!("{ctx} field `{f}` is missing @location or @builtin")));
                };
                out.push(IoItem { binding: b, inner: &module.types[member.ty].inner });
            }
            Ok(out)
        }
        _ => Err(ShaderError::abi(format!("{ctx} is missing @location or @builtin"))),
    }
}

fn check_location_flags(
    interpolation: Option<Interpolation>,
    blend_src: Option<u32>,
    per_primitive: bool,
    ctx: &str,
) -> Result<(), ShaderError> {
    if blend_src.is_some() {
        return Err(ShaderError::forbidden(format!("{ctx} uses dual-source blend_src")));
    }
    if per_primitive {
        return Err(ShaderError::forbidden(format!("{ctx} uses per_primitive mesh binding")));
    }
    if interpolation == Some(Interpolation::PerVertex) {
        return Err(ShaderError::forbidden(format!("{ctx} uses per_vertex interpolation")));
    }
    Ok(())
}

pub(super) fn check_stage_io(module: &Module, kind: ShaderKind) -> Result<(), ShaderError> {
    for ep in &module.entry_points {
        let mut inputs = Vec::new();
        for arg in &ep.function.arguments {
            inputs.extend(collect_io(module, arg.ty, arg.binding.as_ref(), &format!("entry `{}` input", ep.name))?);
        }
        let outputs = match &ep.function.result {
            Some(res) => collect_io(module, res.ty, res.binding.as_ref(), &format!("entry `{}` output", ep.name))?,
            None => Vec::new(),
        };

        match (kind, ep.stage) {
            (ShaderKind::Effect { .. }, ShaderStage::Fragment) => check_effect_fragment_io(&ep.name, &inputs, &outputs)?,
            (ShaderKind::Material, ShaderStage::Vertex) => check_material_vertex_io(&ep.name, &inputs, &outputs)?,
            (ShaderKind::Material, ShaderStage::Fragment) => check_material_fragment_io(&ep.name, &inputs, &outputs)?,
            (ShaderKind::Compute, ShaderStage::Compute) => check_compute_io(&ep.name, &inputs, &outputs)?,
            (ShaderKind::Sprite { .. }, ShaderStage::Fragment) => check_sprite_fragment_io(&ep.name, &inputs, &outputs)?,
            _ => return Err(ShaderError::abi(format!("unexpected stage {:?} for entry `{}`", ep.stage, ep.name))),
        }
    }
    Ok(())
}

fn check_effect_fragment_io(name: &str, inputs: &[IoItem<'_>], outputs: &[IoItem<'_>]) -> Result<(), ShaderError> {
    for item in inputs {
        let ctx = format!("effect `{name}` input");
        match *item.binding {
            Binding::BuiltIn(BuiltIn::Position { .. }) => {
                if !is_vec(item.inner, VectorSize::Quad, ScalarKind::Float) {
                    return Err(ShaderError::abi(format!("{ctx} @builtin(position) must be vec4<f32>")));
                }
            }
            Binding::Location { location: 0, interpolation, blend_src, per_primitive, .. } => {
                check_location_flags(interpolation, blend_src, per_primitive, &ctx)?;
                if !is_vec(item.inner, VectorSize::Bi, ScalarKind::Float) {
                    return Err(ShaderError::abi(format!("{ctx} @location(0) must be vec2<f32>")));
                }
            }
            Binding::Location { location, .. } => return Err(ShaderError::abi(format!("{ctx} has unexpected @location({location})"))),
            Binding::BuiltIn(bi) => return Err(ShaderError::abi(format!("{ctx} uses unsupported @builtin({bi:?})"))),
        }
    }
    check_fragment_color_output(name, outputs)
}

fn check_material_vertex_io(name: &str, inputs: &[IoItem<'_>], outputs: &[IoItem<'_>]) -> Result<(), ShaderError> {
    const VERTEX_IN_SIZES: [VectorSize; 11] = [
        VectorSize::Tri,  // 0: position
        VectorSize::Tri,  // 1: normal
        VectorSize::Bi,   // 2: uv
        VectorSize::Quad, // 3: tangent
        VectorSize::Quad, // 4..=7: model0..model3
        VectorSize::Quad,
        VectorSize::Quad,
        VectorSize::Quad,
        VectorSize::Quad, // 8..=10: normal0..normal2
        VectorSize::Quad,
        VectorSize::Quad,
    ];
    for item in inputs {
        let ctx = format!("material vertex `{name}` input");
        match *item.binding {
            Binding::Location { location, interpolation, blend_src, per_primitive, .. } => {
                check_location_flags(interpolation, blend_src, per_primitive, &ctx)?;
                let Some(&want_size) = VERTEX_IN_SIZES.get(location as usize) else {
                    return Err(ShaderError::abi(format!("{ctx} has unexpected @location({location}) (allowed 0..=10)")));
                };
                if !is_vec(item.inner, want_size, ScalarKind::Float) {
                    return Err(ShaderError::abi(format!("{ctx} @location({location}) must be vec{}<f32>", want_size as u8)));
                }
            }
            Binding::BuiltIn(bi) => return Err(ShaderError::abi(format!("{ctx} uses unsupported @builtin({bi:?})"))),
        }
    }

    let mut has_position = false;
    let mut seen_locs = [false; 4];
    for item in outputs {
        let ctx = format!("material vertex `{name}` output");
        match *item.binding {
            Binding::BuiltIn(BuiltIn::Position { .. }) => {
                if !is_vec(item.inner, VectorSize::Quad, ScalarKind::Float) {
                    return Err(ShaderError::abi(format!("{ctx} @builtin(position) must be vec4<f32>")));
                }
                has_position = true;
            }
            Binding::Location { location, interpolation, blend_src, per_primitive, .. } => {
                check_location_flags(interpolation, blend_src, per_primitive, &ctx)?;
                let want_size = vertex_out_size(location)
                    .ok_or_else(|| ShaderError::abi(format!("{ctx} has unexpected @location({location}) (allowed 0..=3)")))?;
                if !is_vec(item.inner, want_size, ScalarKind::Float) {
                    return Err(ShaderError::abi(format!("{ctx} @location({location}) must be vec{}<f32>", want_size as u8)));
                }
                seen_locs[location as usize] = true;
            }
            Binding::BuiltIn(bi) => return Err(ShaderError::abi(format!("{ctx} uses unsupported @builtin({bi:?})"))),
        }
    }
    if !has_position {
        return Err(ShaderError::abi(format!("material vertex `{name}` output is missing @builtin(position)")));
    }
    for (loc, seen) in seen_locs.into_iter().enumerate() {
        if !seen {
            return Err(ShaderError::abi(format!("material vertex `{name}` output is missing @location({loc})")));
        }
    }
    Ok(())
}

const fn vertex_out_size(location: u32) -> Option<VectorSize> {
    match location {
        0 | 1 => Some(VectorSize::Tri), // world, normal
        2 => Some(VectorSize::Quad),    // tangent
        3 => Some(VectorSize::Bi),      // uv
        _ => None,
    }
}

fn check_material_fragment_io(name: &str, inputs: &[IoItem<'_>], outputs: &[IoItem<'_>]) -> Result<(), ShaderError> {
    for item in inputs {
        let ctx = format!("material fragment `{name}` input");
        match *item.binding {
            Binding::BuiltIn(BuiltIn::Position { .. }) => {
                if !is_vec(item.inner, VectorSize::Quad, ScalarKind::Float) {
                    return Err(ShaderError::abi(format!("{ctx} @builtin(position) must be vec4<f32>")));
                }
            }
            Binding::BuiltIn(BuiltIn::FrontFacing) => {
                if !matches!(item.inner, TypeInner::Scalar(Scalar { kind: ScalarKind::Bool, .. })) {
                    return Err(ShaderError::abi(format!("{ctx} @builtin(front_facing) must be bool")));
                }
            }
            Binding::Location { location, interpolation, blend_src, per_primitive, .. } => {
                check_location_flags(interpolation, blend_src, per_primitive, &ctx)?;
                let want_size = vertex_out_size(location)
                    .ok_or_else(|| ShaderError::abi(format!("{ctx} has unexpected @location({location}) (allowed 0..=3)")))?;
                if !is_vec(item.inner, want_size, ScalarKind::Float) {
                    return Err(ShaderError::abi(format!("{ctx} @location({location}) must be vec{}<f32>", want_size as u8)));
                }
            }
            Binding::BuiltIn(bi) => return Err(ShaderError::abi(format!("{ctx} uses unsupported @builtin({bi:?})"))),
        }
    }
    check_fragment_color_output(name, outputs)
}

fn sprite_in_size(location: u32) -> Option<VectorSize> {
    match location {
        0 | 1 => Some(VectorSize::Bi),   // uv, world
        2..=4 => Some(VectorSize::Quad), // color, data0, data1
        _ => None,
    }
}

fn check_sprite_fragment_io(name: &str, inputs: &[IoItem<'_>], outputs: &[IoItem<'_>]) -> Result<(), ShaderError> {
    let mut seen_position = false;
    let mut seen_locs = [false; 5];
    for item in inputs {
        let ctx = format!("sprite fragment `{name}` input");
        match *item.binding {
            Binding::BuiltIn(BuiltIn::Position { .. }) => {
                if seen_position {
                    return Err(ShaderError::abi(format!("{ctx} has duplicate @builtin(position)")));
                }
                if !is_vec(item.inner, VectorSize::Quad, ScalarKind::Float) {
                    return Err(ShaderError::abi(format!("{ctx} @builtin(position) must be vec4<f32>")));
                }
                seen_position = true;
            }
            Binding::Location { location, interpolation, sampling, blend_src, per_primitive } => {
                check_location_flags(interpolation, blend_src, per_primitive, &ctx)?;
                if !matches!(interpolation, None | Some(Interpolation::Perspective)) {
                    return Err(ShaderError::abi(format!("{ctx} @location({location}) must use default perspective interpolation")));
                }
                if !matches!(sampling, None | Some(Sampling::Center)) {
                    return Err(ShaderError::abi(format!("{ctx} @location({location}) must use default center sampling")));
                }
                let want_size = sprite_in_size(location)
                    .ok_or_else(|| ShaderError::abi(format!("{ctx} has unexpected @location({location}) (allowed 0..=4)")))?;
                if seen_locs[location as usize] {
                    return Err(ShaderError::abi(format!("{ctx} has duplicate @location({location})")));
                }
                if !is_vec(item.inner, want_size, ScalarKind::Float) {
                    return Err(ShaderError::abi(format!("{ctx} @location({location}) must be vec{}<f32>", want_size as u8)));
                }
                seen_locs[location as usize] = true;
            }
            Binding::BuiltIn(bi) => return Err(ShaderError::abi(format!("{ctx} uses unsupported @builtin({bi:?})"))),
        }
    }
    check_fragment_color_output(name, outputs)
}

fn check_fragment_color_output(name: &str, outputs: &[IoItem<'_>]) -> Result<(), ShaderError> {
    if outputs.len() != 1 {
        return Err(ShaderError::abi(format!("fragment `{name}` must return only @location(0) vec4<f32> (got {} outputs)", outputs.len())));
    }
    let out = &outputs[0];
    match *out.binding {
        Binding::Location { location: 0, blend_src, per_primitive, .. } => {
            check_location_flags(None, blend_src, per_primitive, &format!("fragment `{name}` output"))?;
            if !is_vec(out.inner, VectorSize::Quad, ScalarKind::Float) {
                return Err(ShaderError::abi(format!("fragment `{name}` @location(0) output must be vec4<f32>")));
            }
            Ok(())
        }
        Binding::Location { location, .. } => {
            Err(ShaderError::abi(format!("fragment `{name}` must output @location(0), got @location({location})")))
        }
        Binding::BuiltIn(bi) => Err(ShaderError::abi(format!("fragment `{name}` output @builtin({bi:?}) is not allowed"))),
    }
}

fn check_compute_io(name: &str, inputs: &[IoItem<'_>], outputs: &[IoItem<'_>]) -> Result<(), ShaderError> {
    for item in inputs {
        let ctx = format!("compute `{name}` input");
        match *item.binding {
            Binding::BuiltIn(
                BuiltIn::GlobalInvocationId
                | BuiltIn::LocalInvocationId
                | BuiltIn::LocalInvocationIndex
                | BuiltIn::WorkGroupId
                | BuiltIn::NumWorkGroups,
            ) => {}
            Binding::BuiltIn(bi) => return Err(ShaderError::abi(format!("{ctx} uses unsupported @builtin({bi:?})"))),
            Binding::Location { location, .. } => return Err(ShaderError::abi(format!("{ctx} has unexpected @location({location})"))),
        }
    }
    if !outputs.is_empty() {
        return Err(ShaderError::abi(format!("compute `{name}` must not return outputs")));
    }
    Ok(())
}

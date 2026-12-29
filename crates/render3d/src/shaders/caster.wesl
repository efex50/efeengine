// The depth-only pass of a shadow view (directional cascade or point-light cube face). Opaque
// casters need no fragment stage; masked ones cut their holes like the forward pass does.

import efe::material::{base_sampler, base_texture, material};
@if(skinning)
import package::skin::{SkinIn, joint_blend};

struct Caster {
    light_view_projection: mat4x4<f32>,
}

@group(0) @binding(0) var<uniform> caster: Caster;

struct CasterIn {
    @location(0) position: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(4) model0: vec4<f32>,
    @location(5) model1: vec4<f32>,
    @location(6) model2: vec4<f32>,
    @location(7) model3: vec4<f32>,
}

struct CasterOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_caster(v: CasterIn) -> CasterOut {
    return cast_vertex(v);
}

fn cast_vertex(v: CasterIn) -> CasterOut {
    let model = mat4x4<f32>(v.model0, v.model1, v.model2, v.model3);
    var out: CasterOut;
    out.position = caster.light_view_projection * (model * vec4<f32>(v.position, 1.0));
    out.uv = v.uv;
    return out;
}

@fragment
fn fs_caster_masked(in: CasterOut) {
    let alpha = textureSample(base_texture, base_sampler, in.uv).a * material.base_color.a;
    if (alpha < material.factors.w) {
        discard;
    }
}

@if(skinning)
@vertex
fn vs_caster_skinned(v: CasterIn, s: SkinIn) -> CasterOut {
    var moved = v;
    moved.position = vec4<f32>(v.position, 1.0) * joint_blend(s);
    return cast_vertex(moved);
}

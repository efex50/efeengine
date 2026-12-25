// The depth-only pass of the light. Opaque casters need no fragment stage; masked ones cut their
// holes like the forward pass does.

struct Shadow {
    light_view_projection: mat4x4<f32>,
    params: vec4<f32>,
    more: vec4<f32>,
    light: vec4<u32>,
}
struct Material {
    base_color: vec4<f32>,
    // metallic, roughness, normal scale, alpha cutoff
    factors: vec4<f32>,
    flags: vec4<u32>,
}

@group(0) @binding(0) var<uniform> shadow: Shadow;
@group(1) @binding(0) var<uniform> material: Material;
@group(1) @binding(1) var base_texture: texture_2d<f32>;
@group(1) @binding(2) var base_sampler: sampler;

struct VertexIn {
    @location(0) position: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(4) model0: vec4<f32>,
    @location(5) model1: vec4<f32>,
    @location(6) model2: vec4<f32>,
    @location(7) model3: vec4<f32>,
}

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_caster(v: VertexIn) -> VertexOut {
    return cast_vertex(v);
}

fn cast_vertex(v: VertexIn) -> VertexOut {
    let model = mat4x4<f32>(v.model0, v.model1, v.model2, v.model3);
    var out: VertexOut;
    out.position = shadow.light_view_projection * (model * vec4<f32>(v.position, 1.0));
    out.uv = v.uv;
    return out;
}

@fragment
fn fs_caster_masked(in: VertexOut) {
    let alpha = textureSample(base_texture, base_sampler, in.uv).a * material.base_color.a;
    if (alpha < material.factors.w) {
        discard;
    }
}

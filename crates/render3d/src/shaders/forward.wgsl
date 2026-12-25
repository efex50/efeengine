// Forward pass: the vertex stage, the material inputs and the two fragment entry points. The
// lighting (lighting.wgsl) and the shadow receiver (receive.wgsl) are appended to this file. Layouts: `contract.rs`, design section 5.
// Output is linear; the target is an sRGB view.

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
    // what metals reflect of the sky; w: 0 without one
    sky: vec4<f32>,
}
struct Material {
    base_color: vec4<f32>,
    // metallic, roughness, normal scale, alpha cutoff
    factors: vec4<f32>,
    flags: vec4<u32>,
}

// `MaterialGpu::FLAG_*` (unlit and double-sided are decided by the pipeline)
const FLAG_MASK: u32 = 2u;
const FLAG_NORMAL_TEXTURE: u32 = 16u;

@group(0) @binding(0) var<uniform> view: View;
@group(1) @binding(0) var<uniform> material: Material;
@group(1) @binding(1) var base_texture: texture_2d<f32>;
@group(1) @binding(2) var base_sampler: sampler;
@group(1) @binding(3) var mr_texture: texture_2d<f32>;
@group(1) @binding(4) var mr_sampler: sampler;
@group(1) @binding(5) var normal_texture: texture_2d<f32>;
@group(1) @binding(6) var normal_sampler: sampler;

struct VertexIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tangent: vec4<f32>,
    @location(4) model0: vec4<f32>,
    @location(5) model1: vec4<f32>,
    @location(6) model2: vec4<f32>,
    @location(7) model3: vec4<f32>,
    // w: the sign of the model determinant
    @location(8) normal0: vec4<f32>,
    @location(9) normal1: vec4<f32>,
    @location(10) normal2: vec4<f32>,
}

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    // w: handedness of the bitangent in world space
    @location(2) tangent: vec4<f32>,
    @location(3) uv: vec2<f32>,
}

@vertex
fn vs_main(v: VertexIn) -> VertexOut {
    return transform(v);
}

fn transform(v: VertexIn) -> VertexOut {
    let model = mat4x4<f32>(v.model0, v.model1, v.model2, v.model3);
    let world = model * vec4<f32>(v.position, 1.0);
    var out: VertexOut;
    out.position = view.view_projection * world;
    out.world = world.xyz;
    out.normal = mat3x3<f32>(v.normal0.xyz, v.normal1.xyz, v.normal2.xyz) * v.normal;
    let tangent = mat3x3<f32>(v.model0.xyz, v.model1.xyz, v.model2.xyz) * v.tangent.xyz;
    out.tangent = vec4<f32>(tangent, v.tangent.w * v.normal0.w);
    out.uv = v.uv;
    return out;
}

// Alpha-tested materials discard here; both entry points sample before this, so the implicit
// derivatives stay in uniform control flow.
fn masked_out(alpha: f32) -> bool {
    return (material.flags.x & FLAG_MASK) != 0u && alpha < material.factors.w;
}

@fragment
fn fs_unlit(in: VertexOut) -> @location(0) vec4<f32> {
    let base = textureSample(base_texture, base_sampler, in.uv) * material.base_color;
    if (masked_out(base.a)) {
        discard;
    }
    return vec4<f32>(base.rgb, 1.0);
}

// The shading normal in world space. `front` is false for the back of a double-sided surface,
// where the whole tangent basis is reversed.
fn surface_normal(in: VertexOut, sampled: vec3<f32>, front: bool) -> vec3<f32> {
    let n = safe_normalize(in.normal, vec3<f32>(0.0, 0.0, 1.0));
    var result = n;
    if ((material.flags.x & FLAG_NORMAL_TEXTURE) != 0u) {
        let t = in.tangent.xyz - n * dot(n, in.tangent.xyz);
        if (dot(t, t) > 1e-12) {
            let tangent = normalize(t);
            let bitangent = cross(n, tangent) * in.tangent.w;
            var m = sampled * 2.0 - 1.0;
            m = vec3<f32>(m.xy * material.factors.z, m.z);
            result = safe_normalize(tangent * m.x + bitangent * m.y + n * m.z, n);
        }
    }
    return select(-result, result, front);
}

struct Surface {
    base: vec3<f32>,
    metallic: f32,
    roughness: f32,
    normal: vec3<f32>,
}

// Samples the material; masked texels are discarded.
fn sample_surface(in: VertexOut, front: bool) -> Surface {
    let base = textureSample(base_texture, base_sampler, in.uv) * material.base_color;
    let mr = textureSample(mr_texture, mr_sampler, in.uv);
    let sampled_normal = textureSample(normal_texture, normal_sampler, in.uv).xyz;
    if (masked_out(base.a)) {
        discard;
    }
    let metallic = clamp(material.factors.x * mr.b, 0.0, 1.0);
    let roughness = clamp(material.factors.y * mr.g, MIN_ROUGHNESS, 1.0);
    return Surface(base.rgb, metallic, roughness, surface_normal(in, sampled_normal, front));
}

fn shaded(s: Surface, world: vec3<f32>, shadowed: u32, visibility: f32) -> vec4<f32> {
    let lit = lighting(s.base, s.metallic, s.roughness, s.normal, world, shadowed, visibility);
    return vec4<f32>(pbr_neutral(lit * view.eye_exposure.w), 1.0);
}

@fragment
fn fs_pbr(in: VertexOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    return shaded(sample_surface(in, front), in.world, NO_LIGHT, 1.0);
}

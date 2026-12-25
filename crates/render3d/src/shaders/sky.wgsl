// The sky: one triangle at the far plane, drawn after the opaque surfaces where nothing is.
// Colours come out as written, without exposure or tone curve.

struct Sky {
    // clip space to world direction
    inverse_view_projection: mat4x4<f32>,
    top: vec4<f32>,
    bottom: vec4<f32>,
    padding: vec4<f32>,
}

@group(0) @binding(0) var<uniform> sky: Sky;
@group(0) @binding(1) var sky_map: texture_cube<f32>;
@group(0) @binding(2) var sky_sampler: sampler;

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) direction: vec3<f32>,
}

@vertex
fn vs_sky(@builtin(vertex_index) i: u32) -> VertexOut {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    var out: VertexOut;
    out.position = vec4<f32>(p, 1.0, 1.0);
    // affine across the screen: the far plane's w does not depend on x or y
    let far = sky.inverse_view_projection * vec4<f32>(p, 1.0, 1.0);
    out.direction = far.xyz / far.w;
    return out;
}

@fragment
fn fs_gradient(in: VertexOut) -> @location(0) vec4<f32> {
    let height = normalize(in.direction).y * 0.5 + 0.5;
    return vec4<f32>(mix(sky.bottom.rgb, sky.top.rgb, height), 1.0);
}

@fragment
fn fs_cube(in: VertexOut) -> @location(0) vec4<f32> {
    // cube map faces are left-handed: with z negated they read unmirrored from inside
    let d = in.direction * vec3<f32>(1.0, 1.0, -1.0);
    return vec4<f32>(textureSampleLevel(sky_map, sky_sampler, d, 0.0).rgb * sky.top.rgb, 1.0);
}

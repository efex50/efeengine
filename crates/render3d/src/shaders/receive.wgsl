// The receiving side of the directional shadow (group 2), and the fragment entry point of the
// surfaces that get it. Appended after forward.wgsl and lighting.wgsl; pipelines without
// shadows use entry points that touch none of this.

struct Shadow {
    light_view_projection: mat4x4<f32>,
    // world size of a texel, 1 / world depth range, normal bias, depth bias
    params: vec4<f32>,
    // slope bias, 1 / map size
    more: vec4<f32>,
    // x: the slot of the shadowed light
    light: vec4<u32>,
}

@group(2) @binding(0) var<uniform> shadow: Shadow;
@group(2) @binding(1) var shadow_map: texture_depth_2d;
@group(2) @binding(2) var shadow_sampler: sampler_comparison;

// How much of the shadowed light reaches `world`; `n` is the surface's own normal, towards the
// side that is looked at. Biases: along the normal by the sine of the light's angle to it, and
// towards the light by a constant and the tangent, all in texels.
fn light_visibility(world: vec3<f32>, n: vec3<f32>) -> f32 {
    let l = safe_normalize(-view.lights[min(shadow.light.x, 15u)].direction_range.xyz, n);
    let cosine = clamp(dot(n, l), 0.0, 1.0);
    let sine = sqrt(1.0 - cosine * cosine);
    let texel = shadow.params.x;
    let at = world + n * (shadow.params.z * sine * texel);
    let clip = shadow.light_view_projection * vec4<f32>(at, 1.0);
    let slope = min(sine / max(cosine, 1e-4), 8.0);
    let depth = clip.z - (shadow.params.w + shadow.more.x * slope) * texel * shadow.params.y;
    let uv = vec2<f32>(clip.x * 0.5 + 0.5, 0.5 - clip.y * 0.5);
    if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || depth > 1.0) {
        return 1.0;
    }
    // 3x3 comparisons a texel apart, each already filtered over 2x2 by the sampler
    var lit = 0.0;
    for (var y = -1; y <= 1; y += 1) {
        for (var x = -1; x <= 1; x += 1) {
            let offset = vec2<f32>(f32(x), f32(y)) * shadow.more.y;
            lit += textureSampleCompareLevel(shadow_map, shadow_sampler, uv + offset, depth);
        }
    }
    return lit / 9.0;
}

@fragment
fn fs_pbr_shadowed(in: VertexOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let surface = sample_surface(in, front);
    let face = safe_normalize(in.normal, vec3<f32>(0.0, 0.0, 1.0));
    let visibility = light_visibility(in.world, select(-face, face, front));
    return shaded(surface, in.world, shadow.light.x, visibility);
}

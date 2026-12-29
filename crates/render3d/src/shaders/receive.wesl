// The receiving side of directional cascade and point-light shadows (group 2, bindings 0..=3).
// Bindings 4..=7 are reserved for environment lighting.

import efe::view::view;
import package::lighting::safe_normalize;

struct Cascade {
    light_view_projection: mat4x4<f32>,
    // Atlas sub-rect: (u_min, v_min, u_scale, v_scale).
    atlas_rect: vec4<f32>,
    // (world_texel, 1 / world_depth_range, normal_bias, depth_bias).
    params: vec4<f32>,
    // (slope_bias, pcf_step_u, pcf_step_v, split_far_view_z).
    more: vec4<f32>,
}

struct PointShadow {
    // xyz: light world position, w: near plane.
    pos_near: vec4<f32>,
    // (far/range, depth_bias, slope_bias, normal_bias).
    range_bias: vec4<f32>,
    // (pcf_step_u, pcf_step_v, tile_scale_u, tile_scale_v).
    pcf_tile: vec4<f32>,
    // x: light slot in View::lights, y: atlas row (0..4), z: pcf enabled (0|1), w: 0.
    info: vec4<u32>,
}

struct Shadow {
    // x: directional light slot (NO_LIGHT if none), y: cascade count (0..=4),
    // z: point shadow count (0..=4), w: flags (bit 0 = directional PCF enabled).
    counts: vec4<u32>,
    cascades: array<Cascade, 4>,
    points: array<PointShadow, 4>,
}

@group(2) @binding(0) var<uniform> shadow: Shadow;
@group(2) @binding(1) var dir_shadow_map: texture_depth_2d;
@group(2) @binding(2) var shadow_sampler: sampler_comparison;
@group(2) @binding(3) var point_shadow_map: texture_depth_2d;

// How much of the shadowed directional light reaches `world`; `n` is the surface's own normal,
// towards the side that is looked at. Biases: along the normal by the sine of the light's angle
// to it, and towards the light by a constant and the tangent, all in texels.
fn light_visibility(world: vec3<f32>, n: vec3<f32>) -> f32 {
    let count = min(shadow.counts.y, 4u);
    if (count == 0u || shadow.counts.x >= 16u) {
        return 1.0;
    }
    let view_z = -(view.view * vec4<f32>(world, 1.0)).z;
    if (count > 1u && view_z > shadow.cascades[count - 1u].more.w) {
        return 1.0;
    }
    var idx = 0u;
    for (var c = 0u; c < count; c += 1u) {
        if (view_z <= shadow.cascades[c].more.w || c + 1u == count) {
            idx = c;
            break;
        }
    }
    let cascade = shadow.cascades[idx];
    let l = safe_normalize(-view.lights[min(shadow.counts.x, 15u)].direction_range.xyz, n);
    let cosine = clamp(dot(n, l), 0.0, 1.0);
    let sine = sqrt(1.0 - cosine * cosine);
    let texel = cascade.params.x;
    let at = world + n * (cascade.params.z * sine * texel);
    let clip = cascade.light_view_projection * vec4<f32>(at, 1.0);
    let slope = min(sine / max(cosine, 1e-4), 8.0);
    let depth = clip.z - (cascade.params.w + cascade.more.x * slope) * texel * cascade.params.y;
    let local_uv = vec2<f32>(clip.x * 0.5 + 0.5, 0.5 - clip.y * 0.5);
    if (any(local_uv < vec2<f32>(0.0)) || any(local_uv > vec2<f32>(1.0)) || depth > 1.0) {
        return 1.0;
    }
    let uv = cascade.atlas_rect.xy + local_uv * cascade.atlas_rect.zw;
    let half_texel = vec2<f32>(0.5) / vec2<f32>(textureDimensions(dir_shadow_map));
    let tile_min = cascade.atlas_rect.xy + half_texel;
    let tile_max = cascade.atlas_rect.xy + cascade.atlas_rect.zw - half_texel;
    if ((shadow.counts.w & 1u) == 0u) {
        return textureSampleCompareLevel(dir_shadow_map, shadow_sampler, clamp(uv, tile_min, tile_max), depth);
    }
    // 3x3 comparisons spaced by `pcf_radius` texels, each filtered over 2x2 by the sampler.
    var lit = 0.0;
    let step = cascade.more.yz;
    for (var y = -1; y <= 1; y += 1) {
        for (var x = -1; x <= 1; x += 1) {
            let sample_uv = clamp(uv + vec2<f32>(f32(x), f32(y)) * step, tile_min, tile_max);
            lit += textureSampleCompareLevel(dir_shadow_map, shadow_sampler, sample_uv, depth);
        }
    }
    return lit / 9.0;
}

// How much of point shadow light `index` reaches `world`; matches `POINT_FACES` in
// `prepare/shadow.rs` and avoids cube depth arrays for WebGL2 compatibility.
fn point_light_visibility(index: u32, world: vec3<f32>, n: vec3<f32>) -> f32 {
    let ps = shadow.points[index];
    let raw_vec = world - ps.pos_near.xyz;
    let far = ps.range_bias.x;
    if (dot(raw_vec, raw_vec) >= far * far) {
        return 1.0;
    }
    let l = safe_normalize(-raw_vec, n);
    let cosine = dot(n, l);
    if (cosine <= 0.0) {
        return 1.0;
    }
    let sine = sqrt(max(1.0 - cosine * cosine, 0.0));
    let slope = min(sine / max(cosine, 1e-4), 8.0);
    let atlas_dim = vec2<f32>(textureDimensions(point_shadow_map));
    let tile_px = max(atlas_dim.x * ps.pcf_tile.z, 1.0);
    let raw_axis = max(abs(raw_vec.x), max(abs(raw_vec.y), abs(raw_vec.z)));
    let raw_texel = 2.0 * raw_axis / tile_px;
    let v = (world + n * (ps.range_bias.w * sine * raw_texel)) - ps.pos_near.xyz;
    let a = abs(v);
    var face = 0.0;
    var px = 0.0;
    var py = 0.0;
    var d = 1.0;
    if (a.x >= a.y && a.x >= a.z) {
        if (v.x >= 0.0) {
            face = 0.0;
            px = v.z;
            py = v.y;
            d = v.x;
        } else {
            face = 1.0;
            px = -v.z;
            py = v.y;
            d = -v.x;
        }
    } else if (a.y >= a.z) {
        if (v.y >= 0.0) {
            face = 2.0;
            px = v.x;
            py = v.z;
            d = v.y;
        } else {
            face = 3.0;
            px = v.x;
            py = -v.z;
            d = -v.y;
        }
    } else if (v.z >= 0.0) {
        face = 4.0;
        px = -v.x;
        py = v.y;
        d = v.z;
    } else {
        face = 5.0;
        px = v.x;
        py = v.y;
        d = -v.z;
    }
    let near = ps.pos_near.w;
    if (d <= near || d > far) {
        return 1.0;
    }
    let texel_world = 2.0 * d / tile_px;
    let d_biased = max(d - (ps.range_bias.y + ps.range_bias.z * slope) * texel_world, near);
    let depth = far / (far - near) - (near * far) / ((far - near) * d_biased);
    let local_uv = vec2<f32>(0.5 + 0.5 * (px / d), 0.5 - 0.5 * (py / d));
    let tile_origin = vec2<f32>(face * ps.pcf_tile.z, f32(ps.info.y) * ps.pcf_tile.w);
    let tile_size = ps.pcf_tile.zw;
    let half_texel = vec2<f32>(0.5) / atlas_dim;
    let tile_min = tile_origin + half_texel;
    let tile_max = tile_origin + tile_size - half_texel;
    let uv = tile_origin + local_uv * tile_size;
    if (ps.info.z == 0u) {
        return textureSampleCompareLevel(point_shadow_map, shadow_sampler, clamp(uv, tile_min, tile_max), depth);
    }
    var lit = 0.0;
    let step = ps.pcf_tile.xy;
    for (var y = -1; y <= 1; y += 1) {
        for (var x = -1; x <= 1; x += 1) {
            let sample_uv = clamp(uv + vec2<f32>(f32(x), f32(y)) * step, tile_min, tile_max);
            lit += textureSampleCompareLevel(point_shadow_map, shadow_sampler, sample_uv, depth);
        }
    }
    return lit / 9.0;
}

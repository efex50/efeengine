// Projected box decals reading `Depth32Float` directly with a non-filtering nearest sampler.
// Group 0: DecalPass (binding 0), scene_depth (binding 1), depth_sampler (binding 2).
// Group 1: Material + base_texture/base_sampler (bindings 0..=2).

import efe::material::{base_sampler, base_texture, material};

const FLAG_MASK: u32 = 2u;

struct DecalPass {
    inv_view_projection: mat4x4<f32>,
    view_projection: mat4x4<f32>,
    // x: origin_x, y: origin_y, z: width, w: height.
    viewport: vec4<f32>,
}

@group(0) @binding(0) var<uniform> decal_pass: DecalPass;
@group(0) @binding(1) var scene_depth: texture_2d<f32>;
@group(0) @binding(2) var depth_sampler: sampler;

struct DecalIn {
    @location(0) position: vec3<f32>,
    @location(1) model0: vec4<f32>,
    @location(2) model1: vec4<f32>,
    @location(3) model2: vec4<f32>,
    @location(4) model3: vec4<f32>,
    @location(5) inv0: vec4<f32>,
    @location(6) inv1: vec4<f32>,
    @location(7) inv2: vec4<f32>,
    @location(8) inv3: vec4<f32>,
    @location(9) params: vec4<f32>,
}

struct DecalOut {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) inv0: vec4<f32>,
    @location(1) @interpolate(flat) inv1: vec4<f32>,
    @location(2) @interpolate(flat) inv2: vec4<f32>,
    @location(3) @interpolate(flat) inv3: vec4<f32>,
    @location(4) @interpolate(flat) params: vec4<f32>,
}

@vertex
fn vs_decal(v: DecalIn) -> DecalOut {
    let model = mat4x4<f32>(v.model0, v.model1, v.model2, v.model3);
    let world = model * vec4<f32>(v.position, 1.0);
    var out: DecalOut;
    out.position = decal_pass.view_projection * world;
    out.inv0 = v.inv0;
    out.inv1 = v.inv1;
    out.inv2 = v.inv2;
    out.inv3 = v.inv3;
    out.params = v.params;
    return out;
}

@fragment
fn fs_decal(in: DecalOut) -> @location(0) vec4<f32> {
    let screen_uv = (in.position.xy - decal_pass.viewport.xy) / max(decal_pass.viewport.zw, vec2<f32>(1.0));
    let d = textureSampleLevel(scene_depth, depth_sampler, screen_uv, 0.0).x;
    let ndc = vec4<f32>(screen_uv.x * 2.0 - 1.0, 1.0 - screen_uv.y * 2.0, d, 1.0);
    let w_h = decal_pass.inv_view_projection * ndc;
    let valid_w = abs(w_h.w) > 1e-6;
    let inv_w = select(0.0, 1.0 / w_h.w, valid_w);
    let world = w_h.xyz * inv_w;

    // Evaluate derivatives and texture sample before any non-uniform discard.
    let dx = dpdx(world);
    let dy = dpdy(world);
    let inv_model = mat4x4<f32>(in.inv0, in.inv1, in.inv2, in.inv3);
    let local = (inv_model * vec4<f32>(world, 1.0)).xyz;
    let uv = vec2<f32>(local.x + 0.5, local.z + 0.5);
    let base = textureSample(base_texture, base_sampler, uv) * material.base_color;

    if (!valid_w || d >= 1.0 || any(abs(local) > vec3<f32>(0.5))) {
        discard;
    }
    if ((material.flags.x & FLAG_MASK) != 0u && base.a < material.factors.w) {
        discard;
    }

    let n_raw = cross(dy, dx);
    let n_len2 = dot(n_raw, n_raw);
    let up_raw = vec3<f32>(in.inv0.y, in.inv1.y, in.inv2.y);
    let up_len2 = dot(up_raw, up_raw);
    if (n_len2 <= 1e-20 || up_len2 <= 1e-20) {
        discard;
    }
    let n = n_raw * inverseSqrt(n_len2);
    let decal_up = up_raw * inverseSqrt(up_len2);
    let facing = dot(n, decal_up);
    let nf = in.params.y;
    var fade = 1.0;
    if (nf > 0.0) {
        fade = smoothstep(0.0, clamp(nf, 0.001, 1.0), facing);
    } else if (facing <= 0.001) {
        discard;
    }
    let alpha = base.a * in.params.x * fade;
    if (alpha <= 0.0) {
        discard;
    }
    return vec4<f32>(base.rgb, alpha);
}

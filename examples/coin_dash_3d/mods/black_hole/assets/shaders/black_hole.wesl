// Screen-space gravitational lensing black hole (effect ABI v1, loop-free).
//
// Params:
//   slots[0] = (world_x, world_y, world_z, event_horizon_radius_m)
//   slots[1] = (phase_s, influence_multiplier, disc_tilt_rad, intensity)
//
// Output stays in display-referred linear colour (no second tone map).

import efe::view::view;
import efe::effect::{EffectIn, scene_color, scene_depth, scene_sampler, params};

// Interleaved gradient noise for subtle anti-banding dither (no visible grain).
fn dither(pos: vec2<f32>) -> f32 {
    return (fract(52.9829189 * fract(dot(pos, vec2<f32>(0.06711056, 0.00583715)))) - 0.5) / 255.0;
}

// Smooth analytic Keplerian spiral streaks using integer angular harmonics (no atan2 seam, no loops).
// Higher frequencies are faded by their analytic phase change per pixel (px_scale) so disc detail
// stays crisp with no shimmer and no non-uniform derivative calls.
fn spiral_pattern(angle: f32, radius: f32, phase: f32, px_scale: f32) -> f32 {
    let shear = phase * (1.15 / (radius + 0.35));
    let log_r = log(max(radius, 0.25));
    let a1 = 2.0 * (angle - shear) + log_r * 5.6;
    let a2 = 3.0 * (angle - shear * 1.15) - log_r * 4.4 + phase * 0.22;
    let a3 = 5.0 * (angle - shear * 0.85) + log_r * 8.2;
    let a4 = 7.0 * (angle - shear * 0.70) - log_r * 10.5 + phase * 0.14;

    let inv_r = px_scale / max(radius, 0.25);
    let w2 = 1.0 - smoothstep(0.6, 2.0, 5.33 * inv_r);
    let w3 = 1.0 - smoothstep(0.5, 1.7, 9.60 * inv_r);
    let w4 = 1.0 - smoothstep(0.4, 1.4, 12.62 * inv_r);

    let band1 = 0.5 + 0.5 * sin(a1);
    let band2 = 0.5 + 0.5 * cos(a2);
    let band3 = 0.5 + 0.5 * sin(a3);
    let band4 = 0.5 + 0.5 * cos(a4);
    let fine = mix(0.5, band2, w2) * 0.17 + mix(0.5, band3, w3) * 0.11 + mix(0.5, band4, w4) * 0.06;
    return 0.44 + 0.28 * band1 + fine;
}

// Linear-space blackbody ramp for the accretion plasma.
fn plasma_color(heat: f32) -> vec3<f32> {
    let h = clamp(heat, 0.0, 1.0);
    let ember = vec3<f32>(0.42, 0.045, 0.005);
    let orange = vec3<f32>(1.0, 0.22, 0.018);
    let gold = vec3<f32>(1.0, 0.56, 0.12);
    let hot = vec3<f32>(1.0, 0.88, 0.62);
    let c0 = mix(ember, orange, smoothstep(0.0, 0.42, h));
    let c1 = mix(c0, gold, smoothstep(0.35, 0.78, h));
    return mix(c1, hot, smoothstep(0.72, 1.0, h));
}

// Evaluate the thin equatorial accretion band in tilted disc coordinates `q` (units: horizon radii).
// Returns (linear_rgb_premul, alpha).
fn eval_disc(q: vec2<f32>, phase: f32, aa_r: f32, radius_px: f32, side_sign: f32) -> vec4<f32> {
    let squash = 0.19;
    let disc_p = vec2<f32>(q.x, q.y / squash);
    let r_disc = length(disc_p);
    let inner = 1.06;
    let outer = 2.38;

    let fade_in = smoothstep(inner - 0.08 - aa_r, inner + 0.08, r_disc);
    let fade_out = 1.0 - smoothstep(outer - 0.68, outer, r_disc);
    let radial = fade_in * fade_out;
    if (radial <= 0.001) {
        return vec4<f32>(0.0);
    }

    let safe_x = select(disc_p.x, 1e-4, abs(disc_p.x) < 1e-4 && abs(disc_p.y) < 1e-4);
    let angle = atan2(disc_p.y, safe_x);
    let px_scale = 1.0 / max(radius_px * squash, 1.0);
    let swirl = spiral_pattern(angle, r_disc, phase, px_scale);

    // Subtle concentric plasma filaments with analytic Nyquist fade.
    let ring_arg1 = r_disc * 11.0 - phase * 0.55;
    let ring_arg2 = r_disc * 21.0 - phase * 0.80;
    let rw1 = 1.0 - smoothstep(0.6, 2.0, 11.0 * px_scale);
    let rw2 = 1.0 - smoothstep(0.5, 1.6, 21.0 * px_scale);
    let rings = 0.78 + 0.14 * sin(ring_arg1) * rw1 + 0.08 * cos(ring_arg2) * rw2;
    let profile = radial * swirl * rings;

    // Relativistic Doppler beaming: approaching side (q.x < 0) is hotter and brighter.
    let doppler_t = clamp((-q.x * side_sign) / max(r_disc, 0.45), -1.0, 1.0);
    let boost = 0.46 + 0.72 * smoothstep(-1.0, 1.0, doppler_t) / (0.82 + 0.28 * r_disc);

    // Inner edge glows white-gold; outer edge cools to deep ember orange without flat white clipping.
    let heat_base = 1.0 - smoothstep(inner, outer - 0.12, r_disc);
    let heat = clamp(heat_base * 0.78 + boost * 0.24 + (swirl - 0.5) * 0.28 - 0.08, 0.0, 1.0);
    let col = plasma_color(heat) * (0.36 + 0.78 * boost);
    let alpha = clamp(profile * (0.72 + 0.26 * heat_base), 0.0, 0.94);
    return vec4<f32>(col * alpha, alpha);
}

// Gravitationally lensed warp of the back half of the disc bending over/under the horizon shadow.
fn eval_lensed_arch(q: vec2<f32>, r: f32, phase: f32, aa_r: f32, radius_px: f32) -> vec4<f32> {
    // Upper arch hugs the photon ring tightly so the bent scene around it stays clear.
    let is_upper = smoothstep(0.24, -0.16, q.y);
    let is_lower = smoothstep(-0.24, 0.18, q.y);
    let span = 1.0 - smoothstep(0.95, 1.98, abs(q.x));

    let target_upper = 1.07 + 0.19 * smoothstep(0.0, 1.4, abs(q.x));
    let target_lower = 1.04 + 0.13 * smoothstep(0.0, 1.2, abs(q.x));
    let w_upper = max(0.115, aa_r * 1.25);
    let w_lower = max(0.085, aa_r * 1.05);

    let d_upper = (r - target_upper) / w_upper;
    let d_lower = (r - target_lower) / w_lower;
    let arch_u = exp(-d_upper * d_upper) * is_upper;
    let arch_l = exp(-d_lower * d_lower) * is_lower * 0.44;
    let arch = (arch_u + arch_l) * span;
    if (arch <= 0.002) {
        return vec4<f32>(0.0);
    }

    let safe_x = select(q.x, 1e-4, abs(q.x) < 1e-4 && abs(q.y) < 1e-4);
    let ang = atan2(q.y, safe_x);
    let swirl = spiral_pattern(ang, r + 0.45, phase * 0.85, 1.0 / max(radius_px, 1.0));
    let doppler_t = clamp(-q.x / max(r, 0.45), -1.0, 1.0);
    let boost = 0.50 + 0.66 * smoothstep(-1.0, 1.0, doppler_t);
    let heat = clamp(0.45 + 0.38 * arch_u + 0.22 * boost + (swirl - 0.5) * 0.24, 0.0, 1.0);
    let col = plasma_color(heat) * (0.34 + 0.68 * boost);
    let alpha = clamp(arch * swirl * 0.82, 0.0, 0.86);
    return vec4<f32>(col * alpha, alpha);
}

@fragment
fn fs_main(input: EffectIn) -> @location(0) vec4<f32> {
    let base = textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0);

    let bh_world = params.slots[0].xyz;
    let world_radius = max(params.slots[0].w, 0.001);
    let phase = params.slots[1].x;
    let infl_mul = clamp(params.slots[1].y, 2.0, 6.0);
    let tilt = params.slots[1].z;
    let intensity = max(params.slots[1].w, 0.0);

    if (intensity <= 0.0001) {
        return base;
    }

    // Project black hole centre into clip space; ignore if behind camera or outside WebGPU depth range.
    let clip = view.view_projection * vec4<f32>(bh_world, 1.0);
    if (clip.w <= 0.05) {
        return base;
    }
    let ndc = clip.xyz / clip.w;
    if (ndc.z < 0.0 || ndc.z > 1.0) {
        return base;
    }

    let dims_u = textureDimensions(scene_color);
    let dims = vec2<f32>(dims_u);
    let dims_i = vec2<i32>(dims_u);
    if (dims.x < 1.0 || dims.y < 1.0) {
        return base;
    }

    // Convert NDC to top-left UV and compute physical pixel offset (circular at every aspect ratio).
    let center_uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    let delta_px = (input.uv - center_uv) * dims;
    let dist_px = length(delta_px);

    // Measure projected event-horizon radius in physical pixels along camera right vector.
    let cam_right = vec3<f32>(view.view[0].x, view.view[1].x, view.view[2].x);
    let right_len = max(length(cam_right), 1e-4);
    let edge_world = bh_world + (cam_right / right_len) * world_radius;
    let edge_clip = view.view_projection * vec4<f32>(edge_world, 1.0);
    if (edge_clip.w <= 0.05) {
        return base;
    }
    let edge_ndc = edge_clip.xy / edge_clip.w;
    let edge_uv = vec2<f32>(edge_ndc.x * 0.5 + 0.5, 0.5 - edge_ndc.y * 0.5);
    let radius_px = min(length((edge_uv - center_uv) * dims), max(dims.x, dims.y) * 2.0);
    if (radius_px < 1.0) {
        return base;
    }

    let r = dist_px / radius_px;
    if (r >= infl_mul) {
        return base;
    }

    // Preserve geometry standing in front of the black hole (WebGPU depth: smaller is nearer).
    let hole_d = ndc.z;
    let px_coord = clamp(vec2<i32>(input.position.xy), vec2<i32>(0), dims_i - vec2<i32>(1));
    let scene_d = textureLoad(scene_depth, px_coord, 0).x;
    let depth_bias = 0.00008;
    if (scene_d < hole_d - depth_bias) {
        return base;
    }

    // Smooth radial weight hitting 0 value and 0 derivative at r = infl_mul (no visible border).
    let u_edge = clamp(r / infl_mul, 0.0, 1.0);
    let one_minus_u2 = 1.0 - u_edge * u_edge;
    let edge_w = one_minus_u2 * one_minus_u2;
    let t_glow = clamp((infl_mul - r) / (infl_mul - 1.0), 0.0, 1.0);
    let env = t_glow * t_glow * (3.0 - 2.0 * t_glow);
    let env_soft = env * env;

    // Physically inspired gravitational lensing: r_src = r - (k / r) * edge_w.
    // Smoothly crosses 0 near the Einstein ring (~1.5 R) to smear background arcs around the ring,
    // and converges continuously (value and slope) to r_src = r at r = infl_mul.
    let dir = delta_px / max(dist_px, 1e-4);
    let lens_k = 2.65;
    let deflect_r = (lens_k / max(r, 0.25)) * edge_w;
    let r_src = r - deflect_r;
    let half_texel = vec2<f32>(0.5) / dims;
    let raw_src_uv = center_uv + dir * (r_src * radius_px) / dims;
    let src_uv = clamp(raw_src_uv, half_texel, vec2<f32>(1.0) - half_texel);

    // Avoid duplicating foreground geometry that lies in front of the black hole.
    let src_coord = clamp(vec2<i32>(src_uv * dims), vec2<i32>(0), dims_i - vec2<i32>(1));
    let src_d = textureLoad(scene_depth, src_coord, 0).x;
    let lensed_ok = smoothstep(hole_d - 0.00045, hole_d - 0.00005, src_d);
    let lensed_sample = textureSampleLevel(scene_color, scene_sampler, src_uv, 0.0).rgb;
    var col = mix(base.rgb, lensed_sample, lensed_ok);

    // Very tight light-extinction rim right next to the event horizon so bent arcs stay bright.
    let aa_r = max(1.4 / radius_px, 0.016);
    let halo_t = exp(-max(r - 1.0, 0.0) * 6.0) * env;
    col *= 1.0 - 0.10 * halo_t;

    // Tilted local coordinates for the accretion disc and lensed arches.
    let p = delta_px / radius_px;
    let ct = cos(tilt);
    let st = sin(tilt);
    let q = vec2<f32>(p.x * ct - p.y * st, p.x * st + p.y * ct);

    // Tight warm scatter hugging the photon ring, clipped cleanly outside the event horizon.
    let outside_halo = smoothstep(0.96, 1.02, r);
    let doppler_glow = 0.68 + 0.32 * clamp(-q.x / max(r, 0.4), -1.0, 1.0);
    let glow = exp(-max(r - 1.0, 0.0) * 4.5) * env_soft * doppler_glow * 0.18 * outside_halo;
    col += vec3<f32>(1.0, 0.30, 0.04) * glow;

    // Back lensed arch and back equatorial half of the accretion disc (occluded by event horizon).
    let arch = eval_lensed_arch(q, r, phase, aa_r, radius_px);
    let disc = eval_disc(q, phase, aa_r, radius_px, 1.0);
    let back_mask = smoothstep(aa_r, -aa_r, q.y);
    let outside_shadow = smoothstep(1.0 - aa_r, 1.0 + aa_r, r);

    col = col * (1.0 - arch.a * env) + arch.rgb * env;
    let db_a = disc.a * back_mask * env;
    col = col * (1.0 - db_a) + disc.rgb * (back_mask * env);

    // Event horizon dark shadow core.
    let shadow_mask = 1.0 - outside_shadow;
    let core_col = vec3<f32>(0.002, 0.001, 0.003);
    col = mix(col, core_col, shadow_mask);

    // Thin incandescent photon ring hugging the outside of the crisp dark shadow rim.
    let pr_sigma = max(0.030, 1.25 / radius_px);
    let pr_d = (r - 1.02) / pr_sigma;
    let photon_core = exp(-pr_d * pr_d) * smoothstep(0.97, 1.01, r);
    let pr_halo_d = (r - 1.04) / max(0.10, 3.0 / radius_px);
    let photon_halo = exp(-pr_halo_d * pr_halo_d) * 0.24 * outside_halo;
    let pr_doppler = 0.76 + 0.36 * smoothstep(-1.0, 1.0, clamp(-q.x / max(r, 0.4), -1.0, 1.0));
    let photon_rgb = (vec3<f32>(1.0, 0.78, 0.42) * photon_core + vec3<f32>(1.0, 0.30, 0.04) * photon_halo)
        * pr_doppler * env;
    col += photon_rgb * 0.88;

    // Front equatorial half of the accretion disc sweeps in front of the dark centre.
    let front_mask = smoothstep(-aa_r * 0.6, aa_r * 0.8, q.y);
    let df_a = disc.a * front_mask * env;
    col = col * (1.0 - df_a) + disc.rgb * (front_mask * env);

    // Smoothly apply overall intensity and subtle anti-banding dither inside the influence region.
    let blended = mix(base.rgb, col, clamp(intensity, 0.0, 1.0));
    let d = dither(input.position.xy) * env;
    let final_rgb = clamp(blended + vec3<f32>(d), vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(final_rgb, base.a);
}

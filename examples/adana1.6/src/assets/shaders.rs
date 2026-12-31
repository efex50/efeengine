//! Custom WGSL 3D shaders for Adana 1.6:
//! 1. Fullscreen Post-Process Effect (`ShaderKind::Effect`):
//!    - Edge-directed AA and depth-gated distant texture smoothing
//!    - Depth-driven Atmospheric Distance Fog (warm desert dust on de_dust2, urban mist on cs_assault)
//!    - Screen-space Depth-Edge Contact AO (creases, wall-floor joints, crate bases)
//!    - Near-depth Weapon Muzzle-Flash Illumination & Tactical Rim Highlight
//!    - AWP Sniper Scope lens, circular black mask, crisp crosshair + mil-dots
//!    - Flashbang whiteout blind, Damage red vignette, Smoke immersion haze
//! 2. Custom Weapon Muzzle Flash Material (`ShaderKind::Material`):
//!    - Animated flickering radial plasma core + fiery orange edge bloom!

use std::sync::Arc;

use efeengine_core::prelude::*;
use efeengine_shaders::{ShaderDesc, ShaderId, ShaderKind, ShaderRegistry};

const POST_FX_WGSL: &str = r"
struct EffectIn {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}
struct Params {
    slots: array<vec4<f32>, 16>,
}
@group(1) @binding(0) var scene_color: texture_2d<f32>;
@group(1) @binding(1) var scene_depth: texture_2d<f32>;
@group(1) @binding(2) var scene_sampler: sampler;
@group(1) @binding(3) var<uniform> params: Params;

fn linearize_depth(d: f32) -> f32 {
    let near = 0.06;
    let far = 260.0;
    return (near * far) / max(far - d * (far - near), 0.0001);
}

fn luma(rgb: vec3<f32>) -> f32 {
    return dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// Share exact texels between AA (rgb) and the bilateral filter (weight in w).
// Hardware interpolation before the depth test could pull in a foreground texel.
fn scene_tap(pixel: vec2<i32>, last: vec2<i32>, center: vec3<f32>, depth: f32, spatial: f32) -> vec4<f32> {
    let p = clamp(pixel, vec2<i32>(0), last);
    let rgb = textureLoad(scene_color, p, 0).rgb;
    if (depth <= 10.0) {
        return vec4<f32>(rgb, 0.0);
    }

    let raw = textureLoad(scene_depth, p, 0).x;
    let delta = linearize_depth(raw) - depth;
    let tolerance = min(0.012 * depth, 0.35);
    // Let AA soften silhouettes from the foreground side only.
    if (delta <= -tolerance) {
        return vec4<f32>(center, 0.0);
    }
    if (raw >= 0.9995 || delta >= tolerance) {
        return vec4<f32>(rgb, 0.0);
    }

    let diff = rgb - center;
    let range_weight = 1.0 - smoothstep(0.01, 0.24, dot(diff, diff));
    let depth_weight = 1.0 - smoothstep(0.0, tolerance, abs(delta));
    return vec4<f32>(rgb, spatial * depth_weight * range_weight);
}

fn filter_scene(px: vec2<i32>, last: vec2<i32>, center: vec3<f32>, depth: f32) -> vec3<f32> {
    let nw = scene_tap(px + vec2<i32>(-1, -1), last, center, depth, 0.5);
    let n  = scene_tap(px + vec2<i32>( 0, -1), last, center, depth, 0.7);
    let ne = scene_tap(px + vec2<i32>( 1, -1), last, center, depth, 0.5);
    let w  = scene_tap(px + vec2<i32>(-1,  0), last, center, depth, 0.7);
    let e  = scene_tap(px + vec2<i32>( 1,  0), last, center, depth, 0.7);
    let sw = scene_tap(px + vec2<i32>(-1,  1), last, center, depth, 0.5);
    let s  = scene_tap(px + vec2<i32>( 0,  1), last, center, depth, 0.7);
    let se = scene_tap(px + vec2<i32>( 1,  1), last, center, depth, 0.5);

    let mid = luma(center);
    let top = vec3<f32>(luma(nw.rgb), luma(n.rgb), luma(ne.rgb));
    let row = vec3<f32>(luma(w.rgb), mid, luma(e.rgb));
    let bot = vec3<f32>(luma(sw.rgb), luma(s.rgb), luma(se.rgb));
    let lo = min(top, min(row, bot));
    let hi = max(top, max(row, bot));
    let peak = max(hi.x, max(hi.y, hi.z));
    let contrast = peak - min(lo.x, min(lo.y, lo.z));
    var aa = center;
    if (contrast > max(0.025, peak * 0.10)) {
        // Rotate the Sobel gradient, then sample both ends of the tangent
        // by interpolating the already depth-checked 3x3 perimeter.
        let weights = vec3<f32>(1.0, 2.0, 1.0);
        let cols = top + 2.0 * row + bot;
        let tangent = vec2<f32>(dot(top - bot, weights), cols.z - cols.x);
        let axis = abs(tangent);
        let diagonal = select(ne.rgb + sw.rgb, nw.rgb + se.rgb, tangent.x * tangent.y >= 0.0);
        let axial = select(n.rgb + s.rgb, w.rgb + e.rgb, axis.x > axis.y);
        let strength = max(axis.x, axis.y);
        let along = mix(axial, diagonal, min(axis.x, axis.y) / max(strength, 0.0001)) * 0.5;
        let edge = smoothstep(0.5, 2.0, strength / contrast);
        aa = mix(center, along, 0.48 * edge);

        // A thin line can have opposing gradients. Limit subpixel coverage
        // correction so a one-pixel cable retains its contrast.
        let avg = (2.0 * (n.rgb + s.rgb + w.rgb + e.rgb) + nw.rgb + ne.rgb + sw.rgb + se.rgb) / 12.0;
        let subpixel = smoothstep(0.2, 0.8, abs(luma(avg) - mid) / contrast);
        aa = mix(aa, avg, 0.28 * subpixel);
    }

    if (depth > 10.0) {
        let sum = center + n.rgb * n.w + s.rgb * s.w + w.rgb * w.w + e.rgb * e.w
            + nw.rgb * nw.w + ne.rgb * ne.w + sw.rgb * sw.w + se.rgb * se.w;
        let total = 1.0 + n.w + s.w + w.w + e.w + nw.w + ne.w + sw.w + se.w;
        let amount = smoothstep(10.0, 48.0, depth) * smoothstep(1.0, 4.0, total);
        aa = mix(aa, sum / total, 0.86 * amount);
    }
    return aa;
}

@fragment
fn fs_main(in: EffectIn) -> @location(0) vec4<f32> {
    let base = textureSample(scene_color, scene_sampler, in.uv);

    // slot[0]: x = flash_alpha, y = hurt_flash, z = scope_on, w = aspect
    // slot[1]: x = smoke_density, y = low_hp, z = time, w = muzzle_flash (0..1)
    // slot[2]: rgb = fog_color, a = fog_density
    let p0 = params.slots[0];
    let p1 = params.slots[1];
    let p2 = params.slots[2];

    let flash_a = clamp(p0.x, 0.0, 1.0);
    let hurt_a = clamp(p0.y, 0.0, 1.0);
    let scope_on = p0.z;
    let aspect = max(p0.w, 0.5);
    let smoke_a = clamp(p1.x, 0.0, 1.0);
    let low_hp = clamp(p1.y, 0.0, 1.0);
    let muzzle_a = clamp(p1.w, 0.0, 1.0);
    let fog_col = p2.rgb;
    let fog_dens = p2.a;

    // Sample depth for Contact AO, Atmospheric Fog, and Near-Depth Weapon Muzzle Bounce
    let dims = vec2<i32>(textureDimensions(scene_depth, 0));
    let px = clamp(vec2<i32>(in.position.xy), vec2<i32>(0, 0), dims - vec2<i32>(1, 1));
    let raw_d = textureLoad(scene_depth, px, 0).x;
    let lin_d = linearize_depth(raw_d);
    // Sky participates in roofline AA only.
    var col = filter_scene(px, dims - vec2<i32>(1), base.rgb, select(0.0, lin_d, raw_d < 0.9995));

    if (raw_d < 0.9995) {

        // 1. Screen-space contact darkening (depth discontinuity crease AO; world depth stays clean with ViewmodelDepth::Clear)
        let px_l = clamp(px + vec2<i32>(-2, 0), vec2<i32>(0, 0), dims - vec2<i32>(1, 1));
        let px_r = clamp(px + vec2<i32>(2, 0), vec2<i32>(0, 0), dims - vec2<i32>(1, 1));
        let px_u = clamp(px + vec2<i32>(0, -2), vec2<i32>(0, 0), dims - vec2<i32>(1, 1));
        let px_d = clamp(px + vec2<i32>(0, 2), vec2<i32>(0, 0), dims - vec2<i32>(1, 1));
        let avg_d = (
            linearize_depth(textureLoad(scene_depth, px_l, 0).x) +
            linearize_depth(textureLoad(scene_depth, px_r, 0).x) +
            linearize_depth(textureLoad(scene_depth, px_u, 0).x) +
            linearize_depth(textureLoad(scene_depth, px_d, 0).x)
        ) * 0.25;
        let crease = clamp((lin_d - avg_d) * 0.34, 0.0, 0.22);
        if (lin_d > 0.35 && lin_d < 58.0) {
            col = col * (1.0 - crease);
        }

        // 2. Subtle close-range warm muzzle-flash bounce on nearby world surfaces
        if (muzzle_a > 0.01 && lin_d < 2.8) {
            let bounce = smoothstep(2.8, 0.2, lin_d) * muzzle_a * 0.28;
            col = col + vec3<f32>(1.0, 0.58, 0.20) * bounce;
        }

        // 3. Atmospheric distance haze (breaks walls into foreground/mid/skyline depth layers)
        if (fog_dens > 0.0001 && lin_d > 9.0) {
            let fog_f = 1.0 - exp(-(lin_d - 9.0) * fog_dens);
            col = mix(col, fog_col, clamp(fog_f, 0.0, 0.58));
        }
    }

    // 4. Inside-smoke dense grey haze
    if (smoke_a > 0.01) {
        col = mix(col, vec3<f32>(0.68, 0.71, 0.73), smoke_a * 0.88);
    }

    // 5. Classic AWP Sniper Scope overlay
    if (scope_on > 0.5) {
        let centered = vec2<f32>((in.uv.x - 0.5) * aspect, in.uv.y - 0.5);
        let r = length(centered);
        let radius = 0.43;
        if (r > radius) {
            col = vec3<f32>(0.0, 0.0, 0.0);
        } else {
            let edge = smoothstep(radius - 0.06, radius, r);
            col = col * (1.0 - edge * 0.45);
            let ax = abs(centered.x);
            let ay = abs(centered.y);
            let line = (ax < 0.0016 || ay < 0.0016);
            let thick = (ax < 0.0042 && ay > 0.14) || (ay < 0.0042 && ax > 0.14);
            let tick_x = (ay < 0.006 && ax > 0.04 && ax < 0.14 && fract(ax * 25.0) < 0.18);
            let tick_y = (ax < 0.006 && ay > 0.04 && ay < 0.14 && fract(ay * 25.0) < 0.18);
            if (line || thick || tick_x || tick_y) {
                col = vec3<f32>(0.02, 0.02, 0.02);
            }
            if (r < 0.0038) {
                col = vec3<f32>(0.95, 0.12, 0.10);
            }
        }
    }

    // 6. Damage & Low-HP crimson edge vignette
    let vig_dist = length((in.uv - vec2<f32>(0.5, 0.5)) * vec2<f32>(1.3, 1.3));
    let vig = smoothstep(0.32, 0.92, vig_dist);
    let red_strength = clamp(hurt_a * 0.85 + low_hp * 0.35, 0.0, 0.92);
    if (red_strength > 0.01) {
        col = mix(col, vec3<f32>(0.78, 0.04, 0.04), vig * red_strength);
    }

    // 7. Flashbang whiteout blind
    if (flash_a > 0.005) {
        col = mix(col, vec3<f32>(0.99, 0.98, 0.95), flash_a);
    }

    return vec4<f32>(col, 1.0);
}
";

const MUZZLE_MAT_WGSL: &str = r"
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
    sky: vec4<f32>,
}
struct Material {
    base_color: vec4<f32>,
    factors: vec4<f32>,
    flags: vec4<u32>,
}
struct Params {
    slots: array<vec4<f32>, 16>,
}
struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv: vec2<f32>,
}
@group(0) @binding(0) var<uniform> view: View;
@group(1) @binding(0) var<uniform> material: Material;
@group(1) @binding(1) var base_texture: texture_2d<f32>;
@group(1) @binding(2) var base_sampler: sampler;
@group(1) @binding(3) var mr_texture: texture_2d<f32>;
@group(1) @binding(4) var mr_sampler: sampler;
@group(1) @binding(5) var normal_texture: texture_2d<f32>;
@group(1) @binding(6) var normal_sampler: sampler;
@group(2) @binding(0) var<uniform> params: Params;

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let t = params.slots[0].x;
    let d = distance(in.uv, vec2<f32>(0.5, 0.5)) * 2.0;
    let pulse = 0.8 + 0.2 * sin(t * 95.0);
    let hot = clamp(1.0 - d * 0.85, 0.0, 1.0) * pulse;
    let core = mix(vec3<f32>(1.0, 0.35, 0.05), vec3<f32>(1.0, 0.96, 0.72), hot);
    return vec4<f32>(core * 1.4, 1.0);
}
";

pub struct PostFxShader {
    pub id: Option<ShaderId>,
    pub muzzle_mat_id: Option<ShaderId>,
    pub muzzle_mat_applied: bool,
}

impl PostFxShader {
    pub fn install(engine: &mut Engine) -> Self {
        let (id, muzzle_mat_id) = engine
            .resources()
            .get::<ShaderRegistry>()
            .map(|reg| {
                let fx_desc = ShaderDesc {
                    name: "adana_post_fx".into(),
                    kind: ShaderKind::Effect { order: 0 },
                    wgsl: Arc::from(POST_FX_WGSL),
                    vertex: None,
                    fragment: Some("fs_main".into()),
                    compute: None,
                    params: vec![
                        [0.0, 0.0, 0.0, 1.77],
                        [0.0, 0.0, 0.0, 0.0],
                        [0.84, 0.75, 0.58, 0.0085],
                    ],
                    textures: Vec::new(),
                };
                let fx_id = match reg.register("adana1.6", fx_desc) {
                    Ok(i) => {
                        reg.enable(i);
                        Some(i)
                    }
                    Err(e) => {
                        global_error(&format!("[adana1.6] post_fx shader error: {e}"));
                        None
                    }
                };

                let muz_desc = ShaderDesc {
                    name: "adana_muzzle_mat".into(),
                    kind: ShaderKind::Material,
                    wgsl: Arc::from(MUZZLE_MAT_WGSL),
                    vertex: None,
                    fragment: Some("fs_main".into()),
                    compute: None,
                    params: vec![[0.0, 0.0, 0.0, 1.0]],
                    textures: Vec::new(),
                };
                let muz_id = match reg.register("adana1.6", muz_desc) {
                    Ok(i) => {
                        reg.enable(i);
                        Some(i)
                    }
                    Err(e) => {
                        global_error(&format!("[adana1.6] muzzle material shader error: {e}"));
                        None
                    }
                };
                (fx_id, muz_id)
            })
            .unwrap_or((None, None));
        Self { id, muzzle_mat_id, muzzle_mat_applied: false }
    }

    pub fn update(
        &self,
        reg: &ShaderRegistry,
        flash_alpha: f32,
        hurt_flash: f32,
        scoped: bool,
        aspect: f32,
        smoke_density: f32,
        low_hp: f32,
        time: f32,
        muzzle_flash: f32,
        fog_color: [f32; 3],
        fog_density: f32,
    ) {
        if let Some(id) = self.id {
            reg.set_param(id, 0, [flash_alpha, hurt_flash, if scoped { 1.0 } else { 0.0 }, aspect]);
            reg.set_param(id, 1, [smoke_density, low_hp, time, muzzle_flash]);
            reg.set_param(id, 2, [fog_color[0], fog_color[1], fog_color[2], fog_density]);
        }
        if let Some(mid) = self.muzzle_mat_id {
            reg.set_param(mid, 0, [time, muzzle_flash, 0.0, 1.0]);
        }
    }
}

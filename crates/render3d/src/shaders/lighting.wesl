// Metallic-roughness direct lighting (GGX, height-correlated Smith, Schlick), constant ambient,
// for metals the sky's mean colour, and the Khronos PBR Neutral curve.

import efe::view::view;

const PI: f32 = 3.14159265358979;
const MIN_ROUGHNESS: f32 = 0.045;
const DIELECTRIC_F0: f32 = 0.04;
// a light slot that no light has
const NO_LIGHT: u32 = 0xffffffffu;

fn safe_normalize(v: vec3<f32>, fallback: vec3<f32>) -> vec3<f32> {
    let length2 = dot(v, v);
    if (length2 > 1e-20) {
        return v * inverseSqrt(length2);
    }
    return fallback;
}

// Radiance leaving towards the eye, before exposure. The directional light in slot `shadowed` is
// scaled by `visibility`; up to four point lights in `point_slots` are scaled by `point_vis`.
// When `use_ibl` is true, `ibl` replaces both the flat ambient diffuse and flat sky-average reflection terms.
fn lighting(
    base: vec3<f32>,
    metallic: f32,
    roughness: f32,
    n: vec3<f32>,
    world: vec3<f32>,
    shadowed: u32,
    visibility: f32,
    point_slots: vec4<u32>,
    point_vis: vec4<f32>,
    use_ibl: bool,
    ibl: vec3<f32>,
) -> vec3<f32> {
    let v = safe_normalize(view.eye_exposure.xyz - world, n);
    let n_v = max(dot(n, v), 1e-4);
    let alpha = roughness * roughness;
    let alpha2 = alpha * alpha;
    let f0 = mix(vec3<f32>(DIELECTRIC_F0), base, metallic);
    let diffuse = base * (1.0 - metallic);
    var color = vec3<f32>(0.0);
    if (use_ibl) {
        color = ibl;
    } else {
        color = view.ambient.rgb * diffuse;
        // Metals have no diffuse term: they reflect the sky's mean colour, or the ambient radiance
        // where there is no sky.
        let surroundings = select(view.ambient.rgb, view.sky.rgb, view.sky.w > 0.5);
        color += surroundings * f0 * metallic;
    }

    let count = min(view.counts.x, 16u);
    for (var i = 0u; i < count; i += 1u) {
        let light = view.lights[i];
        var l: vec3<f32>;
        var radiance = light.color_intensity.rgb * light.color_intensity.w;
        if (light.position_kind.w > 0.5) {
            let delta = light.position_kind.xyz - world;
            let distance2 = max(dot(delta, delta), 0.0001);
            let range = max(light.direction_range.w, 0.0001);
            let x2 = distance2 / (range * range);
            let window = max(1.0 - x2 * x2, 0.0);
            radiance *= window * window / distance2;
            l = safe_normalize(delta, n);
        } else {
            l = safe_normalize(-light.direction_range.xyz, n);
        }
        if (i == shadowed) {
            radiance *= visibility;
        }
        @if(shadows)
        {
            if (i == point_slots.x) {
                radiance *= point_vis.x;
            } else if (i == point_slots.y) {
                radiance *= point_vis.y;
            } else if (i == point_slots.z) {
                radiance *= point_vis.z;
            } else if (i == point_slots.w) {
                radiance *= point_vis.w;
            }
        }
        let n_l = dot(n, l);
        if (n_l <= 0.0) {
            continue;
        }
        let h = safe_normalize(v + l, n);
        let n_h = clamp(dot(n, h), 0.0, 1.0);
        let v_h = clamp(dot(v, h), 0.0, 1.0);
        // |n x h|^2 is 1 - (n.h)^2 without the cancellation that ruins sharp highlights
        let nxh = cross(n, h);
        let denominator = dot(nxh, nxh) + n_h * n_h * alpha2;
        let d = alpha2 / (PI * max(denominator * denominator, 1e-20));
        let smith_v = n_l * sqrt(n_v * n_v * (1.0 - alpha2) + alpha2);
        let smith_l = n_v * sqrt(n_l * n_l * (1.0 - alpha2) + alpha2);
        let masking = 0.5 / max(smith_v + smith_l, 1e-7);
        let fresnel = f0 + (1.0 - f0) * pow(1.0 - v_h, 5.0);
        let specular = fresnel * (d * masking);
        color += ((1.0 - fresnel) * diffuse / PI + specular) * radiance * n_l;
    }
    return color;
}

// https://github.com/KhronosGroup/ToneMapping (PBR Neutral)
fn pbr_neutral(input: vec3<f32>) -> vec3<f32> {
    let start_compression = 0.8 - 0.04;
    let desaturation = 0.15;
    let x = min(input.r, min(input.g, input.b));
    let offset = select(0.04, x - 6.25 * x * x, x < 0.08);
    var color = input - offset;
    let peak = max(color.r, max(color.g, color.b));
    if (peak < start_compression) {
        return color;
    }
    let d = 1.0 - start_compression;
    let new_peak = 1.0 - d * d / (peak + d - start_compression);
    color *= new_peak / peak;
    let g = 1.0 - 1.0 / (desaturation * (peak - new_peak) + 1.0);
    return mix(color, vec3<f32>(new_peak), g);
}

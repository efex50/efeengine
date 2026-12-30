// Shared bindings and lookups for map shaders. All province state and palette reads go through
// `province_state` and `country_color` using `textureLoad` (no storage buffers: WebGL2 limits).

const NO_COUNTRY: u32 = 65535u;
const NO_PROVINCE: u32 = 65535u;
const FLAG_HOVERED: u32 = 1u;
const FLAG_SELECTED: u32 = 2u;

struct Uniforms {
    view_projection: mat4x4<f32>,
    viewport: vec2<f32>,
    scale_factor: f32,
    ppwu: f32,
    stripe_period: f32,
    province_count: u32,
    country_count: u32,
    target_srgb: u32,
    state_mask: u32,
    state_shift: u32,
    palette_mask: u32,
    palette_shift: u32,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var state_tex: texture_2d<u32>;
@group(0) @binding(2) var palette_tex: texture_2d<f32>;

fn province_state(id: u32) -> vec4<u32> {
    if (id >= u.province_count) {
        return vec4<u32>(NO_COUNTRY, NO_COUNTRY, 0u, NO_COUNTRY);
    }
    let coord = vec2<i32>(i32(id & u.state_mask), i32(id >> u.state_shift));
    return textureLoad(state_tex, coord, 0);
}

fn country_color(id: u32) -> vec4<f32> {
    if (id >= u.country_count) {
        return vec4<f32>(0.5, 0.5, 0.5, 1.0);
    }
    let coord = vec2<i32>(i32(id & u.palette_mask), i32(id >> u.palette_shift));
    return textureLoad(palette_tex, coord, 0);
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let clamped = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    let lo = clamped * 12.92;
    let hi = 1.055 * pow(clamped, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(hi, lo, clamped <= vec3<f32>(0.0031308));
}

fn encode_target(linear_rgb: vec3<f32>) -> vec3<f32> {
    if (u.target_srgb != 0u) {
        return linear_rgb;
    }
    return linear_to_srgb(linear_rgb);
}

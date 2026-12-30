// Fullscreen composite for the offscreen border coverage masks:
//   `border_mask`: R=province, G=coast, B=country/front outer, A=front inner.
//   `home_mask`:   R=former country border (when ownership has changed).
// Outputs premultiplied RGBA. Concatenated after `common.wgsl`.

@group(1) @binding(0) var border_mask: texture_2d<f32>;
@group(1) @binding(1) var home_mask: texture_2d<f32>;

struct FsIn {
    @builtin(position) pos: vec4<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> FsIn {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    var out: FsIn;
    out.pos = vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
    return out;
}

fn over(dst: vec4<f32>, color: vec3<f32>, alpha: f32) -> vec4<f32> {
    return vec4<f32>(color * alpha + dst.rgb * (1.0 - alpha), alpha + dst.a * (1.0 - alpha));
}

fn finalize_premultiplied(dst: vec4<f32>) -> vec4<f32> {
    if (u.target_srgb != 0u || dst.a <= 0.0) {
        return dst;
    }
    return vec4<f32>(linear_to_srgb(dst.rgb / dst.a) * dst.a, dst.a);
}

@fragment
fn fs_composite(in: FsIn) -> @location(0) vec4<f32> {
    let px = vec2<i32>(in.pos.xy);
    let mask = textureLoad(border_mask, px, 0);
    let home_cov = textureLoad(home_mask, px, 0).r;
    if (all(mask == vec4<f32>(0.0)) && home_cov <= 0.0) {
        discard;
    }

    let scale = max(u.scale_factor, 1e-3);
    let logical_ppwu = u.ppwu / scale;
    let t_mid = smoothstep(0.45, 1.60, logical_ppwu);
    let t_close = smoothstep(1.60, 3.00, logical_ppwu);

    let prov_alpha = mix(0.24, 0.36, smoothstep(2.2, 5.0, logical_ppwu));
    let home_alpha = mix(mix(0.28, 0.36, t_mid), 0.44, t_close);
    let coast_alpha = mix(mix(0.46, 0.66, t_mid), 0.82, t_close);
    let country_alpha = mix(mix(0.56, 0.78, t_mid), 0.92, t_close);

    let prov_rgb = srgb_to_linear(vec3<f32>(24.0, 24.0, 28.0) / 255.0);
    let home_rgb = srgb_to_linear(vec3<f32>(26.0, 22.0, 32.0) / 255.0);
    let coast_rgb = srgb_to_linear(vec3<f32>(26.0, 42.0, 62.0) / 255.0);
    let country_rgb = srgb_to_linear(vec3<f32>(20.0, 20.0, 26.0) / 255.0);
    let front_rgb = srgb_to_linear(vec3<f32>(248.0, 204.0, 76.0) / 255.0);

    // Priority: front > country > home > province (coasts sit between home and country).
    var dst = vec4<f32>(0.0);
    dst = over(dst, prov_rgb, mask.r * prov_alpha);
    dst = over(dst, home_rgb, home_cov * home_alpha);
    dst = over(dst, coast_rgb, mask.g * coast_alpha);
    dst = over(dst, country_rgb, mask.b * country_alpha);
    dst = over(dst, front_rgb, mask.a * 0.96);
    return finalize_premultiplied(dst);
}

@fragment
fn fs_composite_selected(in: FsIn) -> @location(0) vec4<f32> {
    let cov = textureLoad(border_mask, vec2<i32>(in.pos.xy), 0).r;
    if (cov <= 0.0) {
        discard;
    }
    let sel_rgb = srgb_to_linear(vec3<f32>(255.0, 245.0, 200.0) / 255.0);
    let dst = over(vec4<f32>(0.0), sel_rgb, cov * 0.95);
    return finalize_premultiplied(dst);
}

// Fullscreen composite for the offscreen border coverage mask (R=province, G=coast,
// B=country, A=front line). Outputs premultiplied RGBA. Concatenated after `common.wgsl`.

@group(1) @binding(0) var border_mask: texture_2d<f32>;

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
    let mask = textureLoad(border_mask, vec2<i32>(in.pos.xy), 0);
    if (all(mask == vec4<f32>(0.0))) {
        discard;
    }

    let prov_rgb = srgb_to_linear(vec3<f32>(24.0, 24.0, 28.0) / 255.0);
    let coast_rgb = srgb_to_linear(vec3<f32>(26.0, 42.0, 62.0) / 255.0);
    let country_rgb = srgb_to_linear(vec3<f32>(20.0, 20.0, 26.0) / 255.0);
    let front_rgb = srgb_to_linear(vec3<f32>(248.0, 204.0, 76.0) / 255.0);

    var dst = vec4<f32>(0.0);
    dst = over(dst, prov_rgb, mask.r * 0.34);
    dst = over(dst, coast_rgb, mask.g * 0.82);
    dst = over(dst, country_rgb, mask.b * 0.92);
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

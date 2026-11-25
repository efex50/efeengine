// yuv.wgsl: YUV 4:2:0 (R8Unorm or R16Float Y, U, V planes) -> linear RGBA render target (Rgba8UnormSrgb).
//
// 8-bit planes are R8Unorm (sample * 255 = the raw value). 10-bit planes are R16Float holding the
// raw integer sample (0..1023, exact in half floats), so `raw_scale` is 1 there.
//
// Draws a fullscreen 3-vertex triangle with no vertex buffer.
// group(0): Y, U, V plane textures, a linear sampler, and YuvParams uniform.

struct YuvParams {
    // 0 = BT.709, 1 = BT.601
    matrix: u32,
    // 0 = limited range (16..235 / 16..240), non-zero = full range (0..255)
    full_range: u32,
    // sample -> raw integer value: 255.0 for R8Unorm, 1.0 for R16Float
    raw_scale: f32,
    // 1 << (bit_depth - 8): 1.0 for 8-bit, 4.0 for 10-bit
    depth_k: f32,
};

@group(0) @binding(0) var y_tex: texture_2d<f32>;
@group(0) @binding(1) var u_tex: texture_2d<f32>;
@group(0) @binding(2) var v_tex: texture_2d<f32>;
@group(0) @binding(3) var samp: sampler;
@group(0) @binding(4) var<uniform> params: YuvParams;

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    // Fullscreen triangle covering NDC [-1, 1]^2:
    // idx 0 -> uv (0, 0), pos (-1,  1)
    // idx 1 -> uv (0, 2), pos (-1, -3)
    // idx 2 -> uv (2, 0), pos ( 3,  1)
    let uv = vec2<f32>(f32(idx & 2u), f32((idx & 1u) << 1u));
    var out: VsOut;
    out.position = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    out.uv = uv;
    return out;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let low = c / vec3<f32>(12.92);
    let high = pow((c + vec3<f32>(0.055)) / vec3<f32>(1.055), vec3<f32>(2.4));
    return select(high, low, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let k = params.depth_k;
    let y_raw = textureSample(y_tex, samp, in.uv).r * params.raw_scale;
    let u_raw = textureSample(u_tex, samp, in.uv).r * params.raw_scale;
    let v_raw = textureSample(v_tex, samp, in.uv).r * params.raw_scale;

    var y: f32;
    var u: f32;
    var v: f32;
    if (params.full_range == 0u) {
        y = (y_raw - 16.0 * k) / (219.0 * k);
        u = (u_raw - 128.0 * k) / (224.0 * k);
        v = (v_raw - 128.0 * k) / (224.0 * k);
    } else {
        let full = 256.0 * k - 1.0;
        y = y_raw / full;
        u = (u_raw - 128.0 * k) / full;
        v = (v_raw - 128.0 * k) / full;
    }

    var rgb: vec3<f32>;
    if (params.matrix == 0u) {
        // BT.709
        rgb = vec3<f32>(
            y + 1.5748 * v,
            y - 0.187324 * u - 0.468124 * v,
            y + 1.8556 * u,
        );
    } else {
        // BT.601
        rgb = vec3<f32>(
            y + 1.402 * v,
            y - 0.344136 * u - 0.714136 * v,
            y + 1.772 * u,
        );
    }

    let srgb = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let linear_rgb = srgb_to_linear(srgb);
    return vec4<f32>(linear_rgb, 1.0);
}

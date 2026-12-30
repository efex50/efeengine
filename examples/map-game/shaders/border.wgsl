// Border segment capsule shader: expands each static segment instance into a screen-space quad
// with round caps and writes per-style coverage channels into offscreen masks blended with
// `BlendOperation::Max`, so overlapping translucent joints never double-darken.
// `@location(0)` holds R=province, G=coast, B=country/front outer, A=front inner.
// `@location(1)` holds R=home border (original country border after ownership changed).
// Concatenated after `common.wgsl`.

const CLASS_PROVINCE: u32 = 0u;
const CLASS_COAST: u32 = 1u;
const CLASS_COUNTRY: u32 = 2u;
const CLASS_FRONT: u32 = 3u;
const CLASS_HOME: u32 = 4u;

struct SegInstance {
    @location(0) a: vec2<f32>,
    @location(1) b: vec2<f32>,
    @location(2) sides: u32,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) seg_len: f32,
    @location(2) half_w: f32,
    @location(3) secondary_half_w: f32,
    @location(4) fade: f32,
    @location(5) @interpolate(flat) class_id: u32,
};

struct BorderOut {
    @location(0) main: vec4<f32>,
    @location(1) home: f32,
};

var<private> CORNERS: array<vec2<f32>, 6> = array<vec2<f32>, 6>(
    vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(-1.0, 1.0),
    vec2<f32>(-1.0, 1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
);

fn degenerate_out() -> VsOut {
    var out: VsOut;
    out.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
    out.local = vec2<f32>(0.0);
    out.seg_len = 0.0;
    out.half_w = 0.0;
    out.secondary_half_w = 0.0;
    out.fade = 0.0;
    out.class_id = 0u;
    return out;
}

fn expand_segment(
    vi: u32,
    a: vec2<f32>,
    b: vec2<f32>,
    half_w: f32,
    secondary_half_w: f32,
    class_id: u32,
    fade: f32,
) -> VsOut {
    var ca = u.view_projection * vec4<f32>(a, 0.0, 1.0);
    var cb = u.view_projection * vec4<f32>(b, 0.0, 1.0);
    let near_w = 1e-4;
    if (ca.w <= near_w && cb.w <= near_w) {
        return degenerate_out();
    }
    if (ca.w < near_w) {
        let t = (near_w - ca.w) / (cb.w - ca.w);
        ca = mix(ca, cb, t);
    } else if (cb.w < near_w) {
        let t = (near_w - cb.w) / (ca.w - cb.w);
        cb = mix(cb, ca, t);
    }

    let half_vp = max(u.viewport * 0.5, vec2<f32>(0.5));
    let na = ca.xy / ca.w;
    let nb = cb.xy / cb.w;

    let ext = max(half_w, 0.5) + 1.0;
    let margin = (ext * 2.0) / half_vp;
    if (max(na.x, nb.x) < -1.0 - margin.x || min(na.x, nb.x) > 1.0 + margin.x ||
        max(na.y, nb.y) < -1.0 - margin.y || min(na.y, nb.y) > 1.0 + margin.y) {
        return degenerate_out();
    }

    let pa = na * half_vp;
    let pb = nb * half_vp;
    let diff = pb - pa;
    let len_px = length(diff);
    let tangent = select(vec2<f32>(1.0, 0.0), diff / max(len_px, 1e-5), len_px >= 1e-5);
    let normal = vec2<f32>(-tangent.y, tangent.x);

    let corner = CORNERS[vi];
    let along_px = select(-ext, len_px + ext, corner.x > 0.0);
    let perp_px = corner.y * ext;
    let p_px = pa + tangent * along_px + normal * perp_px;

    let t = clamp(along_px / max(len_px, 1e-5), 0.0, 1.0);
    let w = mix(ca.w, cb.w, t);
    let z = mix(ca.z / ca.w, cb.z / cb.w, t) * w;

    var out: VsOut;
    out.clip = vec4<f32>((p_px / half_vp) * w, z, w);
    out.local = vec2<f32>(along_px, perp_px);
    out.seg_len = len_px;
    out.half_w = half_w;
    out.secondary_half_w = secondary_half_w;
    out.fade = fade;
    out.class_id = class_id;
    return out;
}

fn line_coverage(dist: f32, half_w: f32) -> f32 {
    let clamped_half = max(half_w, 0.5);
    let gain = min(half_w / 0.5, 1.0);
    return (1.0 - smoothstep(clamped_half - 0.5, clamped_half + 0.5, dist)) * gain;
}

@vertex
fn vs_border(@builtin(vertex_index) vi: u32, seg: SegInstance) -> VsOut {
    let left = seg.sides & 0xFFFFu;
    let right = (seg.sides >> 16u) & 0xFFFFu;
    let scale = max(u.scale_factor, 1e-3);
    let logical_ppwu = u.ppwu / scale;
    let t_mid = smoothstep(0.45, 1.60, logical_ppwu);
    let t_close = smoothstep(1.60, 3.00, logical_ppwu);

    if (right == NO_PROVINCE) {
        let coast_half = mix(mix(0.32, 0.54, t_mid), 0.80, t_close) * scale;
        return expand_segment(vi, seg.a, seg.b, coast_half, 0.0, CLASS_COAST, 1.0);
    }

    let st_l = province_state(left);
    let st_r = province_state(right);
    let own_l = st_l.x;
    let own_r = st_r.x;
    let occ_l = st_l.y;
    let occ_r = st_r.y;
    let home_l = st_l.w;
    let home_r = st_r.w;
    let ctrl_l = select(occ_l, own_l, occ_l == NO_COUNTRY);
    let ctrl_r = select(occ_r, own_r, occ_r == NO_COUNTRY);

    // Priority: front > country > home > province.
    // A front line only runs between occupied land and land owned or controlled by the invaded country.
    let l_is_occ = (occ_l != NO_COUNTRY) && (occ_l != own_l);
    let r_is_occ = (occ_r != NO_COUNTRY) && (occ_r != own_r);
    let l_front = l_is_occ && ((own_r == own_l) || (ctrl_r == own_l));
    let r_front = r_is_occ && ((own_l == own_r) || (ctrl_l == own_r));
    if (ctrl_l != ctrl_r && (l_front || r_front)) {
        let outer = mix(mix(1.15, 1.45, t_mid), 1.70, t_close) * scale;
        let inner = mix(mix(0.60, 0.78, t_mid), 0.90, t_close) * scale;
        return expand_segment(vi, seg.a, seg.b, outer, inner, CLASS_FRONT, 1.0);
    }
    if (own_l != own_r) {
        let country_half = mix(mix(0.44, 0.88, t_mid), 1.40, t_close) * scale;
        return expand_segment(vi, seg.a, seg.b, country_half, 0.0, CLASS_COUNTRY, 1.0);
    }
    if (home_l != home_r) {
        let home_half = mix(mix(0.40, 0.68, t_mid), 0.90, t_close) * scale;
        return expand_segment(vi, seg.a, seg.b, home_half, 0.0, CLASS_HOME, 1.0);
    }

    let fade = smoothstep(2.2, 4.2, logical_ppwu);
    if (fade <= 0.004) {
        return degenerate_out();
    }
    let prov_half = mix(0.38, 0.55, smoothstep(2.2, 5.0, logical_ppwu)) * scale;
    return expand_segment(vi, seg.a, seg.b, prov_half, 0.0, CLASS_PROVINCE, fade);
}

@fragment
fn fs_border(in: VsOut) -> BorderOut {
    let clamped_x = clamp(in.local.x, 0.0, in.seg_len);
    let dist = length(vec2<f32>(in.local.x - clamped_x, in.local.y));
    let cov = line_coverage(dist, in.half_w);

    var out: BorderOut;
    out.main = vec4<f32>(0.0);
    out.home = 0.0;
    if (in.class_id == CLASS_FRONT) {
        let inner = line_coverage(dist, in.secondary_half_w);
        out.main = vec4<f32>(0.0, 0.0, cov, inner);
    } else if (in.class_id == CLASS_COUNTRY) {
        out.main = vec4<f32>(0.0, 0.0, cov, 0.0);
    } else if (in.class_id == CLASS_HOME) {
        out.home = cov;
    } else if (in.class_id == CLASS_COAST) {
        out.main = vec4<f32>(0.0, cov, 0.0, 0.0);
    } else {
        out.main = vec4<f32>(cov * in.fade, 0.0, 0.0, 0.0);
    }
    return out;
}

@vertex
fn vs_border_selected(@builtin(vertex_index) vi: u32, seg: SegInstance) -> VsOut {
    let left = seg.sides & 0xFFFFu;
    let right = (seg.sides >> 16u) & 0xFFFFu;
    let sel_l = (province_state(left).z & FLAG_SELECTED) != 0u;
    let sel_r = (right != NO_PROVINCE) && ((province_state(right).z & FLAG_SELECTED) != 0u);
    if (sel_l == sel_r) {
        return degenerate_out();
    }
    let scale = max(u.scale_factor, 1e-3);
    let logical_ppwu = u.ppwu / scale;
    let sel_half = mix(1.05, 1.40, smoothstep(0.45, 1.60, logical_ppwu)) * scale;
    return expand_segment(vi, seg.a, seg.b, sel_half, 0.0, CLASS_PROVINCE, 1.0);
}

@fragment
fn fs_border_selected(in: VsOut) -> @location(0) vec4<f32> {
    let clamped_x = clamp(in.local.x, 0.0, in.seg_len);
    let dist = length(vec2<f32>(in.local.x - clamped_x, in.local.y));
    return vec4<f32>(line_coverage(dist, in.half_w), 0.0, 0.0, 0.0);
}

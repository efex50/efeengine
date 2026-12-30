// Province polygon shader: owner fill, world-anchored anti-aliased occupation stripes,
// hover lightening and selected highlight. Concatenated after `common.wgsl`.

struct VertexIn {
    @location(0) pos: vec2<f32>,
    @location(1) province: u32,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec2<f32>,
    @location(1) @interpolate(flat) province: u32,
};

@vertex
fn vs_province(in: VertexIn) -> VsOut {
    var out: VsOut;
    out.clip = u.view_projection * vec4<f32>(in.pos, 0.0, 1.0);
    out.world_pos = in.pos;
    out.province = in.province;
    return out;
}

@fragment
fn fs_province(in: VsOut) -> @location(0) vec4<f32> {
    // Evaluate `fwidth` in uniform control flow before branching on occupation state (WGSL rule).
    let diag = (in.world_pos.x + in.world_pos.y) * 0.7071067811865476;
    let stripe_u = diag / max(u.stripe_period, 1e-6);
    let fw = fwidth(stripe_u);

    let st = province_state(in.province);
    let owner = st.x;
    let occupier = st.y;
    let flags = st.z;

    var rgb = country_color(owner).rgb;

    if (occupier != NO_COUNTRY && occupier != owner) {
        let occ_rgb = country_color(occupier).rgb;
        // Symmetric triangle wave around 0.25 gives equal owner and occupier area with smooth AA.
        let t = abs(fract(stripe_u) - 0.5);
        let aa = max(fw * 0.75, 1e-4);
        let raw = smoothstep(0.25 - aa, 0.25 + aa, t);
        // Settle to an even blend near Nyquist so dense or tilted horizons never shimmer.
        let calm = smoothstep(0.22, 0.45, fw);
        let mask = mix(raw, 0.5, calm);
        rgb = mix(rgb, occ_rgb, mask);
    }

    if ((flags & FLAG_HOVERED) != 0u) {
        rgb = mix(rgb, vec3<f32>(1.0, 1.0, 1.0), 0.16);
    }
    if ((flags & FLAG_SELECTED) != 0u) {
        rgb = mix(rgb, vec3<f32>(1.0, 0.96, 0.82), 0.24);
    }

    return vec4<f32>(encode_target(rgb), 1.0);
}

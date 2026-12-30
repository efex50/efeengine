// Image-based lighting (group 2, bindings 4..=7): analytic step hemisphere, linear gradient sky,
// or CPU-prefiltered specular cubemap + L2 spherical harmonics diffuse irradiance + split-sum BRDF LUT.

struct Env {
    // x: mode (0=off, 1=step hemisphere, 2=cubemap, 3=gradient sky), y: intensity, z: max_mip (4.0), w: cos(rot_y).
    params: vec4<f32>,
    // xyz: hemisphere sky linear RGB, w: sin(rot_y).
    sky: vec4<f32>,
    // xyz: hemisphere ground linear RGB, w: 0.0.
    ground: vec4<f32>,
    // L2 spherical harmonics diffuse irradiance (pre-convolved with cosine lobe / PI).
    sh: array<vec4<f32>, 9>,
}

@group(2) @binding(4) var<uniform> env: Env;
@group(2) @binding(5) var env_prefiltered: texture_cube<f32>;
@group(2) @binding(6) var env_sampler: sampler;
@group(2) @binding(7) var brdf_lut: texture_2d<f32>;

fn rotate_env(d: vec3<f32>) -> vec3<f32> {
    let c = env.params.w;
    let s = env.sky.w;
    return vec3<f32>(d.x * c - d.z * s, d.y, d.x * s + d.z * c);
}

fn eval_sh(n: vec3<f32>) -> vec3<f32> {
    let c = env.sh[0].rgb
        + env.sh[1].rgb * n.y
        + env.sh[2].rgb * n.z
        + env.sh[3].rgb * n.x
        + env.sh[4].rgb * (n.x * n.y)
        + env.sh[5].rgb * (n.y * n.z)
        + env.sh[6].rgb * (3.0 * n.z * n.z - 1.0)
        + env.sh[7].rgb * (n.x * n.z)
        + env.sh[8].rgb * (n.x * n.x - n.y * n.y);
    return max(c, vec3<f32>(0.0));
}

fn ibl_lighting(base: vec3<f32>, metallic: f32, roughness: f32, n: vec3<f32>, v: vec3<f32>, n_v: f32, f0: vec3<f32>) -> vec3<f32> {
    let r = reflect(-v, n);
    var diff_irradiance: vec3<f32>;
    var prefiltered: vec3<f32>;
    if (env.params.x < 1.5) {
        // Step hemisphere: constant sky above the horizon, constant ground below.
        diff_irradiance = mix(env.ground.rgb, env.sky.rgb, 0.5 + 0.5 * n.y);
        let band = max(roughness * roughness, 0.03);
        prefiltered = mix(env.ground.rgb, env.sky.rgb, smoothstep(-band, band, r.y));
    } else if (env.params.x < 2.5) {
        let nr = rotate_env(n);
        let rr = rotate_env(r);
        diff_irradiance = eval_sh(nr);
        let mip = roughness * env.params.z;
        // cube map faces are left-handed: with z negated they read unmirrored from inside
        prefiltered = textureSampleLevel(env_prefiltered, env_sampler, rr * vec3<f32>(1.0, 1.0, -1.0), mip).rgb;
    } else {
        // Linear vertical gradient sky matching `sky.wesl` (`mix(bottom, top, 0.5 + 0.5 * d.y)`).
        diff_irradiance = mix(env.ground.rgb, env.sky.rgb, 0.5 + n.y / 3.0);
        let k = 0.5 - (roughness * roughness) / 6.0;
        prefiltered = mix(env.ground.rgb, env.sky.rgb, clamp(0.5 + k * r.y, 0.0, 1.0));
    }
    let lut = textureSampleLevel(brdf_lut, env_sampler, clamp(vec2<f32>(n_v, roughness), vec2<f32>(0.5 / 64.0), vec2<f32>(63.5 / 64.0)), 0.0).rg;
    let f_ibl = f0 + (max(vec3<f32>(1.0 - roughness), f0) - f0) * pow(1.0 - n_v, 5.0);
    let kd = (1.0 - f_ibl) * (1.0 - metallic);
    return (kd * base * diff_irradiance + prefiltered * (f0 * lut.x + lut.y)) * env.params.y;
}
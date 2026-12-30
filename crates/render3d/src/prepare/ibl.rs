//! CPU precomputation for image-based lighting: split-sum BRDF LUT, mipmapped GGX-prefiltered
//! specular cubemap, and L2 spherical harmonics diffuse irradiance. Pure CPU math with zero GPU
//! compute requirements so WebGL2 and all native backends match identically.

use efeengine_core::glam::Vec3;

use crate::contract::{
    BRDF_LUT_SIZE, Cubemap, ENV_PREFILTER_BYTES, ENV_PREFILTER_MIPS, ENV_PREFILTER_SIZE, face_direction, linear_to_srgb_u8,
    srgb_to_linear_lut,
};

/// Hammersley sample count per texel when generating the split-sum BRDF LUT.
const LUT_SAMPLES: usize = 64;

/// Maximum Hammersley sample count per texel when prefiltering specular cubemap mips.
const MAX_PREFILTER_SAMPLES: usize = 64;

/// Result of CPU cubemap prefiltering for image-based lighting.
#[derive(Clone, Debug, PartialEq)]
pub struct PrefilteredCubemap {
    /// Tightly packed `Rgba8UnormSrgb` texels in GPU layer order (`+X, -X, +Y, -Y, -Z, +Z`) and
    /// mip order `64, 32, 16, 8, 4` (`TextureDataOrder::LayerMajor`), totaling
    /// [`ENV_PREFILTER_BYTES`].
    pub data: Vec<u8>,
    /// L2 spherical harmonics diffuse irradiance coefficients (pre-convolved with cosine lobe / PI).
    pub sh: [[f32; 4]; 9],
}

/// Evaluates L2 spherical harmonics diffuse irradiance (already divided by PI) along `n`, clamped
/// non-negative to suppress ringing on high-contrast environments.
pub fn eval_sh(sh: &[[f32; 4]; 9], n: [f32; 3]) -> [f32; 3] {
    let (x, y, z) = (n[0], n[1], n[2]);
    let basis = [1.0, y, z, x, x * y, y * z, 3.0 * z * z - 1.0, x * z, x * x - y * y];
    let mut out = [0.0f32; 3];
    for (coeff, w) in sh.iter().zip(basis) {
        out[0] += coeff[0] * w;
        out[1] += coeff[1] * w;
        out[2] += coeff[2] * w;
    }
    out.map(|c| c.max(0.0))
}

/// Generates a square `size x size` `Rgba8Unorm` split-sum BRDF LUT (`R = scale`, `G = bias`,
/// so specular IBL multiplies `prefiltered * (F0 * scale + bias)`). Horizontal axis is
/// `dot(N, V)` and vertical axis is `roughness`, both sampled at texel centers.
pub fn generate_brdf_lut(size: u32) -> Vec<u8> {
    if size == 0 {
        return Vec::new();
    }
    let cos_phi_table: [f32; LUT_SAMPLES] = std::array::from_fn(|i| (std::f32::consts::TAU * (i as f32 / LUT_SAMPLES as f32)).cos());
    let vdc_table: [f32; LUT_SAMPLES] = std::array::from_fn(|i| radical_inverse_vdc(i as u32));
    let mut out = Vec::with_capacity(size as usize * size as usize * 4);
    let inv_size = 1.0 / size as f32;
    let inv_samples = 1.0 / LUT_SAMPLES as f32;

    for y in 0..size {
        let roughness = (y as f32 + 0.5) * inv_size;
        let alpha = roughness * roughness;
        let alpha2 = alpha * alpha;
        let k = alpha * 0.5;
        let theta_table: [(f32, f32); LUT_SAMPLES] = std::array::from_fn(|i| {
            let u2 = vdc_table[i];
            let cos_theta = ((1.0 - u2) / (1.0 + (alpha2 - 1.0) * u2)).clamp(0.0, 1.0).sqrt();
            let sin_theta = (1.0 - cos_theta * cos_theta).max(0.0).sqrt();
            (cos_theta, sin_theta)
        });
        for x in 0..size {
            let n_v = ((x as f32 + 0.5) * inv_size).max(1e-4);
            let vx = (1.0 - n_v * n_v).max(0.0).sqrt();
            let g1_v = n_v / (n_v * (1.0 - k) + k);
            let mut scale = 0.0f32;
            let mut bias = 0.0f32;
            for i in 0..LUT_SAMPLES {
                let cos_phi = cos_phi_table[i];
                let (cos_theta, sin_theta) = theta_table[i];
                let hx = cos_phi * sin_theta;
                let hz = cos_theta;
                let v_h = (vx * hx + n_v * hz).max(0.0);
                let l_z = 2.0 * v_h * hz - n_v;
                if l_z > 0.0 {
                    let g1_l = l_z / (l_z * (1.0 - k) + k);
                    let g = g1_v * g1_l;
                    let g_vis = (g * v_h) / (hz.max(1e-5) * n_v);
                    let fc = (1.0 - v_h).powi(5);
                    scale += (1.0 - fc) * g_vis;
                    bias += fc * g_vis;
                }
            }
            let r = (scale * inv_samples).clamp(0.0, 1.0);
            let g = (bias * inv_samples).clamp(0.0, 1.0);
            out.push((r * 255.0).round() as u8);
            out.push((g * 255.0).round() as u8);
            out.push(0);
            out.push(255);
        }
    }
    out
}

/// Prefilters `cube` on the CPU into a `64x64`, 5-mip `Rgba8UnormSrgb` specular cubemap and L2
/// spherical harmonics diffuse irradiance coefficients.
pub fn prefilter_cubemap(cube: &Cubemap) -> PrefilteredCubemap {
    let base = ENV_PREFILTER_SIZE as usize;
    let face_texels = base * base;
    let mut mip0 = vec![[0.0f32; 3]; 6 * face_texels];
    build_mip0(cube, &mut mip0);
    let sh = integrate_sh(&mip0, ENV_PREFILTER_SIZE);

    // Build a box-filtered source mip chain (64 -> 32 -> 16 -> 8 -> 4 -> 2 -> 1) for filtered
    // importance sampling so small bright lights never miss or spike on rough output mips.
    let src_mips = build_src_mip_chain(mip0);
    let mip0 = &src_mips[0];

    // Build mips 1..ENV_PREFILTER_MIPS in engine face order (+X, -X, +Y, -Y, +Z, -Z).
    let mut mip_levels: Vec<Vec<[f32; 3]>> = Vec::with_capacity(ENV_PREFILTER_MIPS as usize - 1);
    let mut samples = [(Vec3::ZERO, 0.0f32); MAX_PREFILTER_SAMPLES];
    for mip in 1..ENV_PREFILTER_MIPS {
        let size = ENV_PREFILTER_SIZE >> mip;
        let roughness = mip as f32 / (ENV_PREFILTER_MIPS - 1) as f32;
        let count = if mip + 1 == ENV_PREFILTER_MIPS { 64 } else { 32 };
        fill_ggx_samples(roughness, &mut samples[..count]);
        let s = size as usize;
        let mut level = vec![[0.0f32; 3]; 6 * s * s];
        for face in 0..6 {
            let face_offset = face * s * s;
            for y in 0..size {
                let v = (y as f32 + 0.5) / size as f32 * 2.0 - 1.0;
                for x in 0..size {
                    let u = (x as f32 + 0.5) / size as f32 * 2.0 - 1.0;
                    let n = Vec3::from_array(face_direction(face, u, v));
                    let up = if n.z.abs() < 0.999 { Vec3::Z } else { Vec3::X };
                    let tangent = up.cross(n).normalize();
                    let bitangent = n.cross(tangent);
                    let mut sum = [0.0f32; 3];
                    let mut weight = 0.0f32;
                    for &(h, lod) in &samples[..count] {
                        let h_world = tangent * h.x + bitangent * h.y + n * h.z;
                        let l = (2.0 * h.z * h_world - n).normalize_or_zero();
                        let n_l = l.dot(n);
                        if n_l > 0.0 {
                            let c = sample_cube_lod(&src_mips, lod, l);
                            sum[0] += c[0] * n_l;
                            sum[1] += c[1] * n_l;
                            sum[2] += c[2] * n_l;
                            weight += n_l;
                        }
                    }
                    let color = if weight > 0.0 {
                        let inv = 1.0 / weight;
                        [sum[0] * inv, sum[1] * inv, sum[2] * inv]
                    } else {
                        sample_linear_cube(mip0, ENV_PREFILTER_SIZE, n)
                    };
                    level[face_offset + y as usize * s + x as usize] = color;
                }
            }
        }
        mip_levels.push(level);
    }

    // Pack in GPU layer order `[0, 1, 2, 3, 5, 4]` (world -Z is GPU +Z, matching sky.wesl).
    let mut data = Vec::with_capacity(ENV_PREFILTER_BYTES as usize);
    for &face in &[0usize, 1, 2, 3, 5, 4] {
        let base_slice = &mip0[face * face_texels..(face + 1) * face_texels];
        for c in base_slice {
            data.push(linear_to_srgb_u8(c[0]));
            data.push(linear_to_srgb_u8(c[1]));
            data.push(linear_to_srgb_u8(c[2]));
            data.push(255);
        }
        for (idx, level) in mip_levels.iter().enumerate() {
            let size = (ENV_PREFILTER_SIZE >> (idx as u32 + 1)) as usize;
            let count = size * size;
            let slice = &level[face * count..(face + 1) * count];
            for c in slice {
                data.push(linear_to_srgb_u8(c[0]));
                data.push(linear_to_srgb_u8(c[1]));
                data.push(linear_to_srgb_u8(c[2]));
                data.push(255);
            }
        }
    }
    PrefilteredCubemap { data, sh }
}

/// Convenience helper returning the default-sized (`64x64`) split-sum BRDF LUT bytes.
#[allow(dead_code)]
pub(crate) fn default_brdf_lut() -> Vec<u8> {
    generate_brdf_lut(BRDF_LUT_SIZE)
}

fn radical_inverse_vdc(bits: u32) -> f32 {
    bits.reverse_bits() as f32 * 2.328_306_4e-10
}

fn fill_ggx_samples(roughness: f32, out: &mut [(Vec3, f32)]) {
    let alpha = roughness * roughness;
    let alpha2 = alpha * alpha;
    let inv_count = 1.0 / out.len() as f32;
    let max_src_mip = ENV_PREFILTER_SIZE.trailing_zeros() as f32;
    let sa_texel = 4.0 * std::f32::consts::PI / (6.0 * (ENV_PREFILTER_SIZE * ENV_PREFILTER_SIZE) as f32);
    for (i, slot) in out.iter_mut().enumerate() {
        let u1 = i as f32 * inv_count;
        let u2 = radical_inverse_vdc(i as u32);
        let phi = std::f32::consts::TAU * u1;
        let cos_theta = ((1.0 - u2) / (1.0 + (alpha2 - 1.0) * u2)).clamp(0.0, 1.0).sqrt();
        let sin_theta = (1.0 - cos_theta * cos_theta).max(0.0).sqrt();
        let h = Vec3::new(phi.cos() * sin_theta, phi.sin() * sin_theta, cos_theta);
        // With V = N, n_h = v_h = cos_theta, so pdf(l) = D(h) * n_h / (4 * v_h) = D(h) / 4.
        let cos2 = cos_theta * cos_theta;
        let sin2 = (1.0 - cos2).max(0.0);
        let denom = sin2 + cos2 * alpha2;
        let d = alpha2 / (std::f32::consts::PI * (denom * denom).max(1e-20));
        let pdf = (d * 0.25).max(1e-6);
        let sa_sample = inv_count / pdf;
        let lod = (0.5 * (sa_sample / sa_texel).log2()).clamp(0.0, max_src_mip);
        *slot = (h, lod);
    }
}

/// Builds a linear 2x2 box-filtered mip chain (`64 -> 32 -> 16 -> 8 -> 4 -> 2 -> 1`) for filtered
/// importance sampling.
fn build_src_mip_chain(mip0: Vec<[f32; 3]>) -> Vec<Vec<[f32; 3]>> {
    let levels = ENV_PREFILTER_SIZE.trailing_zeros() as usize + 1;
    let mut mips = Vec::with_capacity(levels);
    mips.push(mip0);
    let mut size = ENV_PREFILTER_SIZE as usize;
    while size > 1 {
        let next = size / 2;
        let prev = mips.last().expect("mip chain non-empty");
        let mut level = vec![[0.0f32; 3]; 6 * next * next];
        for face in 0..6 {
            let p_base = face * size * size;
            let n_base = face * next * next;
            for y in 0..next {
                let sy = y * 2;
                for x in 0..next {
                    let sx = x * 2;
                    let c00 = prev[p_base + sy * size + sx];
                    let c10 = prev[p_base + sy * size + sx + 1];
                    let c01 = prev[p_base + (sy + 1) * size + sx];
                    let c11 = prev[p_base + (sy + 1) * size + sx + 1];
                    level[n_base + y * next + x] = std::array::from_fn(|ch| (c00[ch] + c10[ch] + c01[ch] + c11[ch]) * 0.25);
                }
            }
        }
        mips.push(level);
        size = next;
    }
    mips
}

/// Trilinearly samples the CPU source mip chain along `d` at fractional `lod`.
fn sample_cube_lod(mips: &[Vec<[f32; 3]>], lod: f32, d: Vec3) -> [f32; 3] {
    let max_m = mips.len() - 1;
    let clamped = lod.clamp(0.0, max_m as f32);
    let m0 = clamped.floor() as usize;
    let m1 = (m0 + 1).min(max_m);
    let t = clamped - m0 as f32;
    let s0 = ENV_PREFILTER_SIZE >> m0 as u32;
    let c0 = sample_linear_cube(&mips[m0], s0, d);
    if m0 == m1 || t <= 1e-4 {
        return c0;
    }
    let s1 = ENV_PREFILTER_SIZE >> m1 as u32;
    let c1 = sample_linear_cube(&mips[m1], s1, d);
    std::array::from_fn(|ch| c0[ch] + (c1[ch] - c0[ch]) * t)
}

/// Resamples `cube` linearly into the `64x64x6` mip-0 working buffer in engine face order.
fn build_mip0(cube: &Cubemap, out: &mut [[f32; 3]]) {
    let lut = srgb_to_linear_lut();
    let src_size = cube.size();
    let dst_size = ENV_PREFILTER_SIZE;
    let dst_u = dst_size as usize;
    let src_u = src_size as usize;
    let read_px = |rgba: &[u8], x: usize, y: usize| -> [f32; 3] {
        let p = (y * src_u + x) * 4;
        [lut[usize::from(rgba[p])], lut[usize::from(rgba[p + 1])], lut[usize::from(rgba[p + 2])]]
    };

    for face in 0..6 {
        let rgba = cube.faces()[face].rgba8();
        let dst_face = &mut out[face * dst_u * dst_u..(face + 1) * dst_u * dst_u];
        match src_size.cmp(&dst_size) {
            std::cmp::Ordering::Equal => {
                for y in 0..dst_u {
                    for x in 0..dst_u {
                        dst_face[y * dst_u + x] = read_px(rgba, x, y);
                    }
                }
            }
            std::cmp::Ordering::Less => {
                let scale = src_size as f32 / dst_size as f32;
                let max_i = src_u - 1;
                for y in 0..dst_u {
                    let fy = ((y as f32 + 0.5) * scale - 0.5).clamp(0.0, max_i as f32);
                    let y0 = fy.floor() as usize;
                    let y1 = (y0 + 1).min(max_i);
                    let ty = fy - y0 as f32;
                    for x in 0..dst_u {
                        let fx = ((x as f32 + 0.5) * scale - 0.5).clamp(0.0, max_i as f32);
                        let x0 = fx.floor() as usize;
                        let x1 = (x0 + 1).min(max_i);
                        let tx = fx - x0 as f32;
                        let (c00, c10, c01, c11) =
                            (read_px(rgba, x0, y0), read_px(rgba, x1, y0), read_px(rgba, x0, y1), read_px(rgba, x1, y1));
                        let mut c = [0.0f32; 3];
                        for ch in 0..3 {
                            let top = c00[ch] + (c10[ch] - c00[ch]) * tx;
                            let bot = c01[ch] + (c11[ch] - c01[ch]) * tx;
                            c[ch] = top + (bot - top) * ty;
                        }
                        dst_face[y * dst_u + x] = c;
                    }
                }
            }
            std::cmp::Ordering::Greater => {
                let steps = (src_size / dst_size).clamp(2, 4);
                let inv_steps = 1.0 / (steps * steps) as f32;
                let scale = src_size as f32 / dst_size as f32;
                let max_i = src_u - 1;
                for y in 0..dst_u {
                    for x in 0..dst_u {
                        let mut sum = [0.0f32; 3];
                        for sy in 0..steps {
                            let py = (((y as f32 + (sy as f32 + 0.5) / steps as f32) * scale) as usize).min(max_i);
                            for sx in 0..steps {
                                let px = (((x as f32 + (sx as f32 + 0.5) / steps as f32) * scale) as usize).min(max_i);
                                let c = read_px(rgba, px, py);
                                sum[0] += c[0];
                                sum[1] += c[1];
                                sum[2] += c[2];
                            }
                        }
                        dst_face[y * dst_u + x] = [sum[0] * inv_steps, sum[1] * inv_steps, sum[2] * inv_steps];
                    }
                }
            }
        }
    }
}

/// Integrates L2 spherical harmonics diffuse irradiance (pre-convolved with cosine lobe / PI)
/// over a square linear cubemap in engine face order.
fn integrate_sh(cube: &[[f32; 3]], size: u32) -> [[f32; 4]; 9] {
    let s = size as usize;
    let mut accum = [[0.0f64; 3]; 9];
    let mut total_weight = 0.0f64;
    let inv_size = 1.0 / size as f32;

    for face in 0..6 {
        let face_offset = face * s * s;
        for y in 0..size {
            let v = (y as f32 + 0.5) * inv_size * 2.0 - 1.0;
            for x in 0..size {
                let u = (x as f32 + 0.5) * inv_size * 2.0 - 1.0;
                let d2 = f64::from(1.0 + u * u + v * v);
                let weight = 1.0 / (d2 * d2.sqrt());
                let d = face_direction(face, u, v);
                let (dx, dy, dz) = (f64::from(d[0]), f64::from(d[1]), f64::from(d[2]));
                let basis = [1.0, dy, dz, dx, dx * dy, dy * dz, 3.0 * dz * dz - 1.0, dx * dz, dx * dx - dy * dy];
                let c = cube[face_offset + y as usize * s + x as usize];
                let (r, g, b) = (f64::from(c[0]) * weight, f64::from(c[1]) * weight, f64::from(c[2]) * weight);
                for (slot, w) in accum.iter_mut().zip(basis) {
                    slot[0] += r * w;
                    slot[1] += g * w;
                    slot[2] += b * w;
                }
                total_weight += weight;
            }
        }
    }

    // `norm = 4.0 / total_weight` combines the spherical normalization `4*PI / total_weight`
    // with the irradiance division `1/PI`.
    let norm = if total_weight > 0.0 { 4.0 / total_weight } else { 0.0 };
    let factors = [0.25, 0.5, 0.5, 0.5, 15.0 / 16.0, 15.0 / 16.0, 5.0 / 64.0, 15.0 / 16.0, 15.0 / 64.0];
    std::array::from_fn(|i| {
        let s = norm * factors[i];
        [(accum[i][0] * s) as f32, (accum[i][1] * s) as f32, (accum[i][2] * s) as f32, 0.0]
    })
}

/// Bilinearly samples a linear cubemap (engine face order `+X, -X, +Y, -Y, +Z, -Z`) along `d`.
fn sample_linear_cube(cube: &[[f32; 3]], size: u32, d: Vec3) -> [f32; 3] {
    let (ax, ay, az) = (d.x.abs(), d.y.abs(), d.z.abs());
    let (face, u, v) = if ax >= ay && ax >= az {
        if d.x >= 0.0 { (0, d.z / ax, -d.y / ax) } else { (1, -d.z / ax, -d.y / ax) }
    } else if ay >= az {
        if d.y >= 0.0 { (2, d.x / ay, -d.z / ay) } else { (3, d.x / ay, d.z / ay) }
    } else if d.z >= 0.0 {
        (4, -d.x / az, -d.y / az)
    } else {
        (5, d.x / az, -d.y / az)
    };
    let s = size as usize;
    let max_f = (size - 1) as f32;
    let max_i = s - 1;
    let fx = ((u * 0.5 + 0.5) * size as f32 - 0.5).clamp(0.0, max_f);
    let fy = ((v * 0.5 + 0.5) * size as f32 - 0.5).clamp(0.0, max_f);
    let x0 = fx.floor() as usize;
    let y0 = fy.floor() as usize;
    let x1 = (x0 + 1).min(max_i);
    let y1 = (y0 + 1).min(max_i);
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;
    let base = face * s * s;
    let c00 = cube[base + y0 * s + x0];
    let c10 = cube[base + y0 * s + x1];
    let c01 = cube[base + y1 * s + x0];
    let c11 = cube[base + y1 * s + x1];
    std::array::from_fn(|ch| {
        let top = c00[ch] + (c10[ch] - c00[ch]) * tx;
        let bot = c01[ch] + (c11[ch] - c01[ch]) * tx;
        top + (bot - top) * ty
    })
}

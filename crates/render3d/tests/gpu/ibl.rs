//! Image-based lighting on the GPU: `EnvironmentLight::Off` matches legacy shading with zero IBL
//! allocation, `Hemisphere` and `Cubemap` (and `FromSky` / equirectangular) match an independent
//! f64 CPU calculation, and changed/freed/over-budget cubemaps behave cleanly on Vulkan and GL.

use std::f32::consts::FRAC_PI_2;
use std::sync::Arc;

use efeengine_core::glam::{DVec3, Mat4, Vec3};
use efeengine_core::render::Image;
use efeengine_render3d::contract::{
    BRDF_LUT_SIZE, Cubemap, CubemapHandle, ENV_PREFILTER_BYTES, ENV_PREFILTER_MIPS, ENV_PREFILTER_SIZE, EnvironmentLight, MaterialAsset,
    PublishedCubemap, Sky, ViewGpu,
};
use efeengine_render3d::prepare::ibl::{PrefilteredCubemap, eval_sh, generate_brdf_lut, prefilter_cubemap};
use efeengine_render3d::{Render3DStatus, fixtures};

use crate::cpu::{Difference, Surface, encode, shade};
use crate::harness::{Device, assert_near};
use crate::rig::Rig;
use crate::scene::renderer;

/// Independent f64 sRGB-to-linear decode.
fn srgb_to_linear(b: u8) -> f64 {
    let c = f64::from(b) / 255.0;
    if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// Bilinearly samples the CPU-generated `64x64` `Rgba8Unorm` BRDF LUT in f64.
fn sample_lut(lut: &[u8], n_v: f64, roughness: f64) -> (f64, f64) {
    let s = BRDF_LUT_SIZE as usize;
    let min_uv = 0.5 / BRDF_LUT_SIZE as f64;
    let max_uv = (BRDF_LUT_SIZE as f64 - 0.5) / BRDF_LUT_SIZE as f64;
    let fx = (n_v.clamp(min_uv, max_uv) * s as f64 - 0.5).clamp(0.0, (s - 1) as f64);
    let fy = (roughness.clamp(min_uv, max_uv) * s as f64 - 0.5).clamp(0.0, (s - 1) as f64);
    let (x0, y0) = (fx.floor() as usize, fy.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(s - 1), (y0 + 1).min(s - 1));
    let (tx, ty) = (fx - x0 as f64, fy - y0 as f64);
    let at = |x: usize, y: usize| {
        let p = (y * s + x) * 4;
        (f64::from(lut[p]) / 255.0, f64::from(lut[p + 1]) / 255.0)
    };
    let (c00, c10, c01, c11) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
    let lerp = |a: f64, b: f64, t: f64| a + (b - a) * t;
    (lerp(lerp(c00.0, c10.0, tx), lerp(c01.0, c11.0, tx), ty), lerp(lerp(c00.1, c10.1, tx), lerp(c01.1, c11.1, tx), ty))
}

/// Projects a world direction onto GPU layer order (`+X, -X, +Y, -Y, -Z, +Z`) and face `(u, v)`.
fn project_layer(dir: DVec3) -> (usize, f64, f64) {
    let (ax, ay, az) = (dir.x.abs(), dir.y.abs(), dir.z.abs());
    if ax >= ay && ax >= az {
        if dir.x >= 0.0 { (0, dir.z / ax, -dir.y / ax) } else { (1, -dir.z / ax, -dir.y / ax) }
    } else if ay >= az {
        if dir.y >= 0.0 { (2, dir.x / ay, -dir.z / ay) } else { (3, dir.x / ay, dir.z / ay) }
    } else if dir.z >= 0.0 {
        (5, -dir.x / az, -dir.y / az)
    } else {
        (4, dir.x / az, -dir.y / az)
    }
}

/// Inverse of [`project_layer`] for seamless edge wrapping across cubemap faces.
fn layer_direction(layer: usize, u: f64, v: f64) -> DVec3 {
    match layer {
        0 => DVec3::new(1.0, -v, u),
        1 => DVec3::new(-1.0, -v, -u),
        2 => DVec3::new(u, 1.0, -v),
        3 => DVec3::new(u, -1.0, v),
        4 => DVec3::new(u, -v, -1.0),
        _ => DVec3::new(-u, -v, 1.0),
    }
}

/// Bilinearly samples one mip level from GPU-layer-ordered `PrefilteredCubemap::data`.
/// `seamless` matches hardware seamless cubemap filtering on Vulkan (GL/WebGL2 clamps per face).
fn sample_prefiltered_mip(data: &[u8], mip: usize, dir: DVec3, seamless: bool) -> DVec3 {
    let layer_bytes = (ENV_PREFILTER_BYTES / 6) as usize;
    let size = (ENV_PREFILTER_SIZE >> mip as u32) as usize;
    let size_f = size as f64;
    let mut mip_offset = 0usize;
    for m in 0..mip {
        let ms = (ENV_PREFILTER_SIZE >> m as u32) as usize;
        mip_offset += ms * ms * 4;
    }
    let (layer, u, v) = project_layer(dir);
    let fx = (u * 0.5 + 0.5) * size_f - 0.5;
    let fy = (v * 0.5 + 0.5) * size_f - 0.5;
    let (x0, y0) = (fx.floor() as isize, fy.floor() as isize);
    let (tx, ty) = (fx - x0 as f64, fy - y0 as f64);
    let max_i = (size - 1) as isize;
    let fetch = |x: isize, y: isize| {
        let (fl, sx, sy) = if seamless && (x < 0 || x > max_i || y < 0 || y > max_i) {
            let su = (x as f64 + 0.5) / size_f * 2.0 - 1.0;
            let sv = (y as f64 + 0.5) / size_f * 2.0 - 1.0;
            let (nl, nu, nv) = project_layer(layer_direction(layer, su, sv));
            let nx = (((nu * 0.5 + 0.5) * size_f - 0.5).round() as isize).clamp(0, max_i);
            let ny = (((nv * 0.5 + 0.5) * size_f - 0.5).round() as isize).clamp(0, max_i);
            (nl, nx as usize, ny as usize)
        } else {
            (layer, x.clamp(0, max_i) as usize, y.clamp(0, max_i) as usize)
        };
        let p = fl * layer_bytes + mip_offset + (sy * size + sx) * 4;
        DVec3::new(srgb_to_linear(data[p]), srgb_to_linear(data[p + 1]), srgb_to_linear(data[p + 2]))
    };
    fetch(x0, y0).lerp(fetch(x0 + 1, y0), tx).lerp(fetch(x0, y0 + 1).lerp(fetch(x0 + 1, y0 + 1), tx), ty)
}

fn sample_prefiltered_trilinear(data: &[u8], dir: DVec3, roughness: f64, seamless: bool) -> DVec3 {
    let max_mip = (ENV_PREFILTER_MIPS - 1) as f64;
    let lod = (roughness * max_mip).clamp(0.0, max_mip);
    let m0 = lod.floor() as usize;
    let m1 = (m0 + 1).min(ENV_PREFILTER_MIPS as usize - 1);
    let t = lod - m0 as f64;
    sample_prefiltered_mip(data, m0, dir, seamless).lerp(sample_prefiltered_mip(data, m1, dir, seamless), t)
}

enum CpuEnv<'a> {
    Hemisphere {
        sky: [f32; 3],
        ground: [f32; 3],
        intensity: f32,
    },
    #[cfg(feature = "sky")]
    Gradient {
        top: [f32; 3],
        bottom: [f32; 3],
        intensity: f32,
    },
    Cube {
        prefiltered: &'a PrefilteredCubemap,
        intensity: f32,
        rotation_y: f32,
        seamless: bool,
    },
}

/// Independent f64 PBR Neutral + sRGB calculation matching the IBL equations (no direct lights).
/// Active IBL replaces both the flat ambient diffuse and flat sky-average reflection terms.
fn shade_ibl(view: &ViewGpu, s: &Surface, lut: &[u8], env: &CpuEnv<'_>) -> [u8; 3] {
    let d3 = |a: [f32; 3]| DVec3::new(f64::from(a[0]), f64::from(a[1]), f64::from(a[2]));
    let eye = DVec3::new(f64::from(view.eye_exposure[0]), f64::from(view.eye_exposure[1]), f64::from(view.eye_exposure[2]));
    let exposure = f64::from(view.eye_exposure[3]);
    let n = s.normal.as_dvec3().normalize();
    let v = (eye - s.world.as_dvec3()).normalize();
    let n_v = n.dot(v).max(1e-4);
    let r = v * -1.0 - n * (2.0 * n.dot(v * -1.0));
    let base = d3(s.base);
    let metallic = f64::from(s.metallic);
    let roughness = f64::from(s.roughness).max(0.045);
    let f0 = DVec3::splat(0.04).lerp(base, metallic);
    let (diff_irradiance, prefiltered, intensity) = match env {
        CpuEnv::Hemisphere { sky, ground, intensity } => {
            let (sky, ground) = (d3(*sky), d3(*ground));
            let diff = ground.lerp(sky, 0.5 + 0.5 * n.y);
            let band = (roughness * roughness).max(0.03);
            let t = ((r.y + band) / (2.0 * band)).clamp(0.0, 1.0);
            let smooth = t * t * (3.0 - 2.0 * t);
            (diff, ground.lerp(sky, smooth), f64::from(*intensity))
        }
        #[cfg(feature = "sky")]
        CpuEnv::Gradient { top, bottom, intensity } => {
            let (top, bottom) = (d3(*top), d3(*bottom));
            let diff = bottom.lerp(top, 0.5 + n.y / 3.0);
            let k = 0.5 - (roughness * roughness) / 6.0;
            let spec = bottom.lerp(top, (0.5 + k * r.y).clamp(0.0, 1.0));
            (diff, spec, f64::from(*intensity))
        }
        CpuEnv::Cube { prefiltered, intensity, rotation_y, seamless } => {
            let (s_y, c_y) = (f64::from(rotation_y.sin()), f64::from(rotation_y.cos()));
            let rot = |d: DVec3| DVec3::new(d.x * c_y - d.z * s_y, d.y, d.x * s_y + d.z * c_y);
            let nr = rot(n);
            let rr = rot(r);
            let diff = d3(eval_sh(&prefiltered.sh, [nr.x as f32, nr.y as f32, nr.z as f32]));
            let spec = sample_prefiltered_trilinear(&prefiltered.data, rr, roughness, *seamless);
            (diff, spec, f64::from(*intensity))
        }
    };
    let (scale, bias) = sample_lut(lut, n_v, roughness);
    let f_ibl = f0 + (DVec3::splat(1.0 - roughness).max(f0) - f0) * (1.0 - n_v).powi(5);
    let kd = (DVec3::ONE - f_ibl) * (1.0 - metallic);
    let ibl = (kd * base * diff_irradiance + prefiltered * (f0 * scale + DVec3::splat(bias))) * intensity;
    let color = ibl * exposure;
    let (start, desaturation) = (0.76, 0.15);
    let x = color.min_element();
    let mut mapped = color - if x < 0.08 { x - 6.25 * x * x } else { 0.04 };
    let peak = mapped.max_element();
    if peak >= start {
        let d = 1.0 - start;
        let new_peak = 1.0 - d * d / (peak + d - start);
        mapped *= new_peak / peak;
        mapped = mapped.lerp(DVec3::splat(new_peak), 1.0 - 1.0 / (desaturation * (peak - new_peak) + 1.0));
    }
    encode(mapped)
}

/// Ray-sphere intersection from the pixel center for comparing rendered sphere pixels against the
/// CPU reference without depending on rasterized vertex data.
fn hit_sphere(rig: &Rig, pixel: (u32, u32), center: Vec3, radius: f32) -> Option<(Vec3, Vec3)> {
    let ndc = |v: u32, n: u32| (v as f32 + 0.5) / n as f32 * 2.0 - 1.0;
    let inverse = Mat4::from_cols_array_2d(&rig.camera.view_projection).inverse();
    let near = inverse.project_point3(Vec3::new(ndc(pixel.0, rig.size.0), -ndc(pixel.1, rig.size.1), 0.0));
    let far = inverse.project_point3(Vec3::new(ndc(pixel.0, rig.size.0), -ndc(pixel.1, rig.size.1), 1.0));
    let dir = (far - near).normalize();
    let oc = near - center;
    let b = oc.dot(dir);
    let c = oc.dot(oc) - radius * radius;
    let disc = b * b - c;
    if disc < 0.0 {
        return None;
    }
    let t = -b - disc.sqrt();
    let world = near + dir * t;
    let normal = (world - center).normalize();
    (normal.dot(-dir) > 0.35).then_some((world, normal))
}

fn six_color_cube() -> Cubemap {
    let colors = [
        [235, 65, 65, 255],  // +X red
        [65, 225, 235, 255], // -X cyan
        [65, 225, 85, 255],  // +Y green
        [225, 65, 225, 255], // -Y magenta
        [75, 95, 240, 255],  // +Z blue
        [240, 220, 65, 255], // -Z yellow
    ];
    Cubemap::from_faces(std::array::from_fn(|i| Image::solid(16, 16, colors[i]))).unwrap()
}

fn insert_cubemap(rig: &mut Rig, id: u32, revision: u64, cubemap: Cubemap) -> Arc<PublishedCubemap> {
    let average = cubemap.average();
    let published = Arc::new(PublishedCubemap { revision, cubemap, average });
    Arc::make_mut(&mut rig.scene.assets).cubemaps.insert(id, published.clone());
    published
}

fn sample_sphere_diff(
    rig: &Rig,
    px: &crate::harness::Pixels,
    view: &ViewGpu,
    center: Vec3,
    radius: f32,
    base: [f32; 3],
    metallic: f32,
    roughness: f32,
    lut: &[u8],
    env: &CpuEnv<'_>,
    label: &str,
) {
    let mut diff = Difference::default();
    let c_px = rig.pixel(center).expect("sphere center on screen");
    for dy in [-36i32, -24, -12, 0, 12, 24, 36] {
        for dx in [-36i32, -24, -12, 0, 12, 24, 36] {
            let (x, y) = ((c_px.0 as i32 + dx) as u32, (c_px.1 as i32 + dy) as u32);
            if x >= rig.size.0 || y >= rig.size.1 {
                continue;
            }
            let Some((world, normal)) = hit_sphere(rig, (x, y), center, radius) else { continue };
            let surface = Surface { base, metallic, roughness, normal, world };
            diff.add(px.at(x, y), shade_ibl(view, &surface, lut, env));
        }
    }
    diff.check(label);
}

/// `EnvironmentLight::Off` (and `FromSky` when `Sky::None`) renders identically to legacy
/// ambient + sky-average lighting and allocates zero bytes of IBL cache memory.
pub fn environment_off_matches_legacy_and_allocates_nothing(device: &Device) {
    let base = [0.9, 0.7, 0.5];
    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO);
    let metal = MaterialAsset { base_color: [base[0], base[1], base[2], 1.0], metallic: 1.0, roughness: 0.5, ..MaterialAsset::default() };
    rig.model(1, fixtures::sphere(64, 32), metal, Vec::new());
    rig.place(1, Mat4::from_scale(Vec3::splat(2.0)));
    rig.scene.settings.ambient = [0.05; 3];
    let surface = Surface { base, metallic: 1.0, roughness: 0.5, normal: Vec3::Z, world: Vec3::Z };

    let canvas = device.canvas(0, rig.size);
    let mut r = renderer(&canvas);

    rig.scene.settings.sky = Sky::Gradient { top: [0.2, 0.4, 1.0], bottom: [0.6, 0.4, 0.2] };
    rig.scene.settings.environment = EnvironmentLight::Off;
    let view = rig.draw(&mut r, &canvas);
    let px_off = canvas.read();
    assert_near(px_off.at(160, 120), shade(&view.uniform, &surface), 2, "EnvironmentLight::Off matches legacy");

    rig.scene.settings.sky = Sky::None;
    rig.scene.settings.environment = EnvironmentLight::FromSky { intensity: 1.0 };
    let view = rig.draw(&mut r, &canvas);
    let px_none = canvas.read();
    assert_near(px_none.at(160, 120), shade(&view.uniform, &surface), 2, "FromSky with Sky::None matches legacy");
    // Only the sphere geometry is cached — no IBL textures.
    let geom_bytes = rig.scene.assets.models[&1].model.geometries[0].vertices.len() as u64
        * size_of::<efeengine_render3d::contract::Vertex>() as u64
        + rig.scene.assets.models[&1].model.geometries[0].indices.len() as u64 * 4;
    assert_eq!(r.residency().bytes, geom_bytes, "no prefiltered cubemap bytes allocated when IBL is off");
}

/// Analytic `Hemisphere` IBL matches an independent f64 CPU calculation for smooth metals, rough
/// metals, and dielectrics; smooth metal keeps a crisp horizon while rough metal blurs it.
pub fn hemisphere_ibl_matches_cpu_reference(device: &Device) {
    let sky = [0.1, 0.35, 0.95];
    let ground = [0.65, 0.30, 0.10];
    let intensity = 1.2;
    let lut = generate_brdf_lut(BRDF_LUT_SIZE);
    let env = CpuEnv::Hemisphere { sky, ground, intensity };
    let base = [0.95, 0.92, 0.88];

    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO);
    rig.scene.settings.ambient = [0.02; 3];
    rig.scene.settings.environment = EnvironmentLight::Hemisphere { sky, ground, intensity };

    let mut contrast = [0i32; 2];
    for (idx, (metallic, roughness, label)) in
        [(1.0, 0.05, "hemi smooth metal"), (1.0, 0.80, "hemi rough metal"), (0.0, 0.15, "hemi dielectric")].into_iter().enumerate()
    {
        let mat = MaterialAsset { base_color: [base[0], base[1], base[2], 1.0], metallic, roughness, ..MaterialAsset::default() };
        rig.model(1, fixtures::sphere(64, 32), mat, Vec::new());
        rig.meshes.clear();
        rig.place(1, Mat4::from_scale(Vec3::splat(2.0)));
        let (px, view) = rig.render(device);
        px.save(&format!("ibl-{label}").replace(' ', "-"), device);
        sample_sphere_diff(&rig, &px, &view.uniform, Vec3::ZERO, 1.0, base, metallic, roughness, &lut, &env, label);
        if idx < 2 {
            // Sample near the horizon (±16 px from center) where smooth metal stays saturated
            // while rough metal blurs smoothly across the transition.
            let top = px.at(160, 104);
            let bot = px.at(160, 136);
            if idx == 0 {
                assert!(top[2] > top[0] + 50, "smooth metal top reflects blue sky: {top:?}");
                assert!(bot[0] > bot[2] + 50, "smooth metal bottom reflects warm ground: {bot:?}");
            }
            contrast[idx] = (i32::from(top[2]) - i32::from(top[0])).abs() + (i32::from(bot[0]) - i32::from(bot[2])).abs();
        }
    }
    assert!(contrast[0] > contrast[1] + 40, "smooth metal horizon sharper than rough metal: {contrast:?}");
}

/// Prefiltered `Cubemap` IBL matches an independent f64 CPU calculation across distinct face
/// colors, roughness mips, `rotation_y`, and an equirectangular source image.
pub fn cubemap_ibl_faces_and_rotation_match_cpu_reference(device: &Device) {
    let seamless = device.adapter.get_info().backend == efeengine_core::wgpu::Backend::Vulkan;
    let lut = generate_brdf_lut(BRDF_LUT_SIZE);
    let cube = six_color_cube();
    let prefiltered = prefilter_cubemap(&cube);
    let base = [0.95, 0.95, 0.95];

    // Oblique eye hits +X, +Y, -Y, +Z cleanly across the sphere.
    let mut rig = Rig::new(Vec3::new(3.0, 1.2, 4.0), Vec3::ZERO);
    rig.scene.settings.ambient = [0.0; 3];
    insert_cubemap(&mut rig, 1, 1, cube);

    for (rotation_y, metallic, roughness, label) in [
        (0.0, 1.0, 0.05, "cube smooth rot0"),
        (FRAC_PI_2, 1.0, 0.05, "cube smooth rot90"),
        (0.0, 1.0, 0.85, "cube rough"),
        (0.0, 0.0, 0.60, "cube dielectric sh"),
    ] {
        let mat = MaterialAsset { base_color: [base[0], base[1], base[2], 1.0], metallic, roughness, ..MaterialAsset::default() };
        rig.model(1, fixtures::sphere(64, 32), mat, Vec::new());
        rig.meshes.clear();
        rig.place(1, Mat4::from_scale(Vec3::splat(2.0)));
        rig.scene.settings.environment = EnvironmentLight::Cubemap { cubemap: CubemapHandle { id: 1 }, intensity: 1.0, rotation_y };
        let (px, view) = rig.render(device);
        px.save(&format!("ibl-{label}").replace(' ', "-"), device);
        let env = CpuEnv::Cube { prefiltered: &prefiltered, intensity: 1.0, rotation_y, seamless };
        sample_sphere_diff(&rig, &px, &view.uniform, Vec3::ZERO, 1.0, base, metallic, roughness, &lut, &env, label);
    }

    // Confirm rotation_y = PI/2 visibly changed the reflection facing the camera.
    rig.model(
        1,
        fixtures::sphere(64, 32),
        MaterialAsset { base_color: [0.95, 0.95, 0.95, 1.0], metallic: 1.0, roughness: 0.05, ..MaterialAsset::default() },
        Vec::new(),
    );
    rig.meshes.clear();
    rig.place(1, Mat4::from_scale(Vec3::splat(2.0)));
    rig.scene.settings.environment = EnvironmentLight::Cubemap { cubemap: CubemapHandle { id: 1 }, intensity: 1.0, rotation_y: 0.0 };
    let (px0, _) = rig.render(device);
    rig.scene.settings.environment = EnvironmentLight::Cubemap { cubemap: CubemapHandle { id: 1 }, intensity: 1.0, rotation_y: FRAC_PI_2 };
    let (px90, _) = rig.render(device);
    let delta: u32 = px0.at(160, 120).iter().zip(px90.at(160, 120)).map(|(a, b)| u32::from(a.abs_diff(b))).sum();
    assert!(delta > 80, "rotation_y rotated the reflected cubemap: delta={delta}");

    // Equirectangular source reflects matching CPU reference.
    let (w, h) = (32u32, 16u32);
    let mut eq_rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let top = y < h / 2;
        for _ in 0..w {
            let c = if top { [40, 110, 245, 255] } else { [220, 140, 40, 255] };
            eq_rgba.extend_from_slice(&c);
        }
    }
    let eq_cube = Cubemap::from_equirectangular(&Image::new(w, h, eq_rgba).unwrap(), 16).unwrap();
    let eq_pre = prefilter_cubemap(&eq_cube);
    insert_cubemap(&mut rig, 2, 1, eq_cube);
    rig.scene.settings.environment = EnvironmentLight::Cubemap { cubemap: CubemapHandle { id: 2 }, intensity: 1.0, rotation_y: 0.0 };
    let (px_eq, view_eq) = rig.render(device);
    let env_eq = CpuEnv::Cube { prefiltered: &eq_pre, intensity: 1.0, rotation_y: 0.0, seamless };
    sample_sphere_diff(&rig, &px_eq, &view_eq.uniform, Vec3::ZERO, 1.0, base, 1.0, 0.05, &lut, &env_eq, "equirect cube");
}

/// Covers `FromSky`, cubemap revision replacement, freeing, missing handles, budget fallback,
/// non-finite/negative clamping, and running simultaneously with shadows in Group 2.
#[cfg(feature = "sky")]
pub fn from_sky_revision_free_missing_and_budget_fallback(device: &Device) {
    let lut = generate_brdf_lut(BRDF_LUT_SIZE);
    let base = [0.95, 0.95, 0.95];
    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO);
    let metal = MaterialAsset { base_color: [base[0], base[1], base[2], 1.0], metallic: 1.0, roughness: 0.05, ..MaterialAsset::default() };
    rig.model(1, fixtures::sphere(64, 32), metal, Vec::new());
    rig.place(1, Mat4::from_scale(Vec3::splat(2.0)));
    rig.scene.settings.ambient = [0.0; 3];

    let canvas = device.canvas(0, rig.size);
    let mut r = renderer(&canvas);

    // 1. FromSky with Sky::Gradient uses the linear vertical gradient model matching `sky.wesl`.
    let (top, bottom) = ([0.1, 0.4, 0.9], [0.7, 0.3, 0.1]);
    rig.scene.settings.sky = Sky::Gradient { top, bottom };
    rig.scene.settings.environment = EnvironmentLight::FromSky { intensity: 1.0 };
    let view = rig.draw(&mut r, &canvas);
    let px_grad = canvas.read();
    sample_sphere_diff(
        &rig,
        &px_grad,
        &view.uniform,
        Vec3::ZERO,
        1.0,
        base,
        1.0,
        0.05,
        &lut,
        &CpuEnv::Gradient { top, bottom, intensity: 1.0 },
        "from_sky gradient",
    );

    // 2. FromSky with Sky::Cube caches sky + prefiltered cubemap.
    let red_cube = Cubemap::from_faces(std::array::from_fn(|_| Image::solid(8, 8, [230, 40, 40, 255]))).unwrap();
    let sky_bytes = red_cube.bytes();
    insert_cubemap(&mut rig, 1, 1, red_cube);
    rig.scene.settings.sky = Sky::Cube { cubemap: CubemapHandle { id: 1 }, intensity: 1.0 };
    rig.scene.settings.environment = EnvironmentLight::FromSky { intensity: 1.0 };
    let _ = rig.draw(&mut r, &canvas);
    let px_red = canvas.read();
    let geom_bytes = r.residency().bytes - sky_bytes - ENV_PREFILTER_BYTES;
    assert_eq!(r.residency().bytes, geom_bytes + sky_bytes + ENV_PREFILTER_BYTES, "sky + prefiltered cached");
    assert!(px_red.at(160, 120)[0] > px_red.at(160, 120)[2] + 100, "red cubemap reflected: {:?}", px_red.at(160, 120));

    // 3. Revision bump on the same handle id updates the reflection immediately.
    let blue_cube = Cubemap::from_faces(std::array::from_fn(|_| Image::solid(8, 8, [40, 60, 235, 255]))).unwrap();
    insert_cubemap(&mut rig, 1, 2, blue_cube);
    let _ = rig.draw(&mut r, &canvas);
    let px_blue = canvas.read();
    assert!(px_blue.at(160, 120)[2] > px_blue.at(160, 120)[0] + 100, "revised blue cubemap reflected: {:?}", px_blue.at(160, 120));

    // 4. Negative and NaN intensities clamp to 0 without NaN artifacts.
    rig.scene.settings.environment = EnvironmentLight::Cubemap { cubemap: CubemapHandle { id: 1 }, intensity: -2.0, rotation_y: f32::NAN };
    let _ = rig.draw(&mut r, &canvas);
    assert_near(canvas.read().at(160, 120), [0, 0, 0], 1, "negative intensity clamps to 0");
    rig.scene.settings.environment = EnvironmentLight::Cubemap { cubemap: CubemapHandle { id: 1 }, intensity: f32::NAN, rotation_y: 0.0 };
    let _ = rig.draw(&mut r, &canvas);
    assert_near(canvas.read().at(160, 120), [0, 0, 0], 1, "NaN intensity clamps to 0");

    // 5. Freeing the cubemap drops its prefiltered cache immediately and counts missing asset.
    rig.scene.settings.sky = Sky::None;
    rig.scene.settings.environment = EnvironmentLight::Cubemap { cubemap: CubemapHandle { id: 1 }, intensity: 1.0, rotation_y: 0.0 };
    Arc::make_mut(&mut rig.scene.assets).cubemaps.clear();
    let _ = rig.draw(&mut r, &canvas);
    assert_eq!(r.residency().bytes, geom_bytes, "prefiltered cubemap freed with snapshot");
    assert_eq!(r.diagnostics().stats(0).unwrap().missing_assets, 1);
    assert_near(canvas.read().at(160, 120), [0, 0, 0], 1, "freed cubemap falls back to off");

    // 6. Tight max_gpu_bytes falls back to Hemisphere using cubemap average and reports an error.
    let green_cube = Cubemap::from_faces(std::array::from_fn(|_| Image::solid(8, 8, [50, 220, 60, 255]))).unwrap();
    let green_avg = insert_cubemap(&mut rig, 2, 1, green_cube).average;
    rig.scene.settings.max_gpu_bytes = geom_bytes + 64 * 1024;
    rig.scene.settings.environment = EnvironmentLight::Cubemap { cubemap: CubemapHandle { id: 2 }, intensity: 1.0, rotation_y: 0.0 };
    let view = rig.prepare();
    r.draw(&canvas.gpu(), &efeengine_core::render::Target { view: &canvas.view, clear: true }, rig.camera.clear_color, &rig.scene, &view);
    assert!(matches!(r.diagnostics().status(), Render3DStatus::Failed(_)), "budget fallback reports error");
    sample_sphere_diff(
        &rig,
        &canvas.read(),
        &view.uniform,
        Vec3::ZERO,
        1.0,
        base,
        1.0,
        0.05,
        &lut,
        &CpuEnv::Hemisphere { sky: green_avg, ground: green_avg, intensity: 1.0 },
        "budget fallback hemisphere",
    );

    // 7. Simultaneous shadows + IBL share Group 2 cleanly.
    #[cfg(feature = "shadows")]
    {
        rig.scene.settings.max_gpu_bytes = 512 << 20;
        rig.scene.settings.environment = EnvironmentLight::Hemisphere { sky: [0.1, 0.3, 0.9], ground: [0.4, 0.2, 0.1], intensity: 1.0 };
        rig.sun(Vec3::new(0.0, -1.0, -0.5), 3.0, true);
        let view = rig.draw(&mut r, &canvas);
        assert!(view.shadow.is_some());
        assert!(r.residency().shadow_map > 0);
        let px = canvas.read();
        assert!(px.at(160, 88)[2] > px.at(160, 152)[2], "sky IBL still active alongside shadows");
    }
}

/// Step hemisphere diffuse/specular and `FromSky(Sky::Gradient)` diffuse/specular are distinct
/// consistent models; the gradient sky matches `sky.wesl` (`mix(bottom, top, 0.5 + 0.5 * r.y)`).
#[cfg(feature = "sky")]
pub fn step_hemisphere_and_gradient_sky_models_are_distinct(device: &Device) {
    let sky = [0.0, 0.0, 1.0];
    let ground = [1.0, 0.0, 0.0];
    let lut = generate_brdf_lut(BRDF_LUT_SIZE);

    // 1. Step hemisphere: matte floor facing +Y gets zero red ground leak; ceiling facing -Y gets zero blue sky leak.
    // Use base_color 0.5 (below PBR Neutral compression/desaturation) and near-normal incidence so
    // any red/blue leak comes strictly from diffuse irradiance rather than specular or tone mapping.
    let matte =
        MaterialAsset { base_color: [0.5, 0.5, 0.5, 1.0], metallic: 0.0, roughness: 1.0, double_sided: true, ..MaterialAsset::default() };
    let mut rig = Rig::new(Vec3::new(0.0, 4.0, 0.1), Vec3::ZERO);
    rig.model(1, crate::scene::quad(), matte.clone(), Vec::new());
    rig.place(1, Mat4::from_rotation_x(-FRAC_PI_2) * Mat4::from_scale(Vec3::splat(6.0)));
    rig.scene.settings.ambient = [0.0; 3];
    rig.scene.settings.environment = EnvironmentLight::Hemisphere { sky, ground, intensity: 1.0 };
    let (px_floor, _) = rig.render(device);
    let floor_rgb = px_floor.at(160, 120);
    assert!(floor_rgb[0] <= 2, "step hemisphere upward floor must not leak red ground: {floor_rgb:?}");
    assert!(floor_rgb[2] > 160, "step hemisphere upward floor must receive blue sky: {floor_rgb:?}");

    let mut rig_ceil = Rig::new(Vec3::new(0.0, -4.0, 0.1), Vec3::ZERO);
    rig_ceil.model(1, crate::scene::quad(), matte, Vec::new());
    rig_ceil.place(1, Mat4::from_rotation_x(FRAC_PI_2) * Mat4::from_scale(Vec3::splat(6.0)));
    rig_ceil.scene.settings.ambient = [0.0; 3];
    rig_ceil.scene.settings.environment = EnvironmentLight::Hemisphere { sky, ground, intensity: 1.0 };
    let (px_ceil, _) = rig_ceil.render(device);
    let ceil_rgb = px_ceil.at(160, 120);
    assert!(ceil_rgb[2] <= 2, "step hemisphere downward ceiling must not leak blue sky: {ceil_rgb:?}");
    assert!(ceil_rgb[0] > 160, "step hemisphere downward ceiling must receive red ground: {ceil_rgb:?}");

    // 2. FromSky(Sky::Gradient): smooth metallic sphere reflecting r.y ~= 0.03 matches linear gradient (~51.5% top), not step (~100% top).
    let mut rig_sph = Rig::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO);
    let smooth_metal = MaterialAsset { base_color: [1.0, 1.0, 1.0, 1.0], metallic: 1.0, roughness: 0.05, ..MaterialAsset::default() };
    rig_sph.model(1, fixtures::sphere(64, 32), smooth_metal, Vec::new());
    rig_sph.place(1, Mat4::from_scale(Vec3::splat(2.0)));
    rig_sph.scene.settings.ambient = [0.0; 3];
    rig_sph.scene.settings.sky = Sky::Gradient { top: sky, bottom: ground };
    rig_sph.scene.settings.environment = EnvironmentLight::FromSky { intensity: 1.0 };
    let (px_grad, view_grad) = rig_sph.render(device);
    let mut hit = None;
    for y in 0..rig_sph.size.1 {
        let Some((world, normal)) = hit_sphere(&rig_sph, (160, y), Vec3::ZERO, 1.0) else { continue };
        let v = (Vec3::new(0.0, 0.0, 4.0) - world).normalize();
        let r = (-v) - normal * (2.0 * normal.dot(-v));
        if (0.028..=0.05).contains(&r.y) {
            hit = Some(((160u32, y), r.y));
            break;
        }
    }
    let ((hx, hy), ry) = hit.expect("found sphere pixel near r.y = 0.03");
    let got = px_grad.at(hx, hy);
    assert!(got[0] > 100 && got[2] > 100, "gradient sky reflection near r.y={ry:.3} must stay smooth (both red and blue present): {got:?}");

    // Compare full gradient sphere diffuse and specular against the linear gradient model.
    let grad_diff = MaterialAsset { base_color: [1.0, 1.0, 1.0, 1.0], metallic: 0.0, roughness: 0.8, ..MaterialAsset::default() };
    rig_sph.model(1, fixtures::sphere(64, 32), grad_diff, Vec::new());
    let (px_gd, view_gd) = rig_sph.render(device);
    let mut diff_g = Difference::default();
    let _ = view_grad;
    for dy in [-36i32, -24, -12, 0, 12, 24, 36] {
        let y = (120 + dy) as u32;
        let Some((world, normal)) = hit_sphere(&rig_sph, (160, y), Vec3::ZERO, 1.0) else { continue };
        let v = (Vec3::new(0.0, 0.0, 4.0) - world).normalize();
        let n_v = f64::from(normal.dot(v).max(1e-4));
        let r = (-v) - normal * (2.0 * normal.dot(-v));
        let d_t = 0.5 + f64::from(normal.y) / 3.0;
        let diff_irr = DVec3::new(1.0 - d_t, 0.0, d_t);
        let k = 0.5 - (0.8f64 * 0.8) / 6.0;
        let s_t = (0.5 + k * f64::from(r.y)).clamp(0.0, 1.0);
        let spec_irr = DVec3::new(1.0 - s_t, 0.0, s_t);
        let (sc, bi) = sample_lut(&lut, n_v, 0.8);
        let f_ibl = 0.04 + (0.2 - 0.04) * (1.0 - n_v).powi(5);
        let lin = (1.0 - f_ibl) * diff_irr + spec_irr * (0.04 * sc + bi);
        let mapped = lin * f64::from(view_gd.uniform.eye_exposure[3]);
        let x = mapped.min_element();
        let out = mapped - if x < 0.08 { x - 6.25 * x * x } else { 0.04 };
        diff_g.add(px_gd.at(160, y), encode(out));
    }
    diff_g.check("from_sky gradient diffuse matches linear gradient model");
}

/// Under a tight `max_gpu_bytes`, `Cache::reserve` evicts genuinely old unused assets before
/// evicting active sky or prefiltered IBL cubemaps touched on the previous frame.
#[cfg(feature = "sky")]
pub fn budget_evicts_oldest_asset_before_active_cubemaps(device: &Device) {
    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO);
    let mat = MaterialAsset { base_color: [0.8, 0.8, 0.8, 1.0], metallic: 1.0, roughness: 0.2, ..MaterialAsset::default() };
    let mesh_bytes = |g: &efeengine_render3d::contract::Geometry| {
        g.vertices.len() as u64 * size_of::<efeengine_render3d::contract::Vertex>() as u64 + g.indices.len() as u64 * 4
    };
    let g_a = fixtures::sphere(32, 16);
    let g_b = fixtures::sphere(24, 12);
    let g_c = fixtures::sphere(28, 14);
    let (bytes_a, bytes_b, bytes_c) = (mesh_bytes(&g_a), mesh_bytes(&g_b), mesh_bytes(&g_c));
    rig.model(1, g_a, mat.clone(), Vec::new());
    rig.model(2, g_b, mat.clone(), Vec::new());
    rig.model(3, g_c, mat, Vec::new());
    let cube = Cubemap::from_faces(std::array::from_fn(|_| Image::solid(8, 8, [60, 120, 220, 255]))).unwrap();
    let sky_bytes = cube.bytes();
    insert_cubemap(&mut rig, 1, 1, cube);

    let canvas = device.canvas(0, rig.size);
    let mut r = renderer(&canvas);

    // Frame 1: draw only mesh A (used = 1).
    rig.scene.settings.sky = Sky::None;
    rig.scene.settings.environment = EnvironmentLight::Off;
    rig.place(1, Mat4::IDENTITY);
    let _ = rig.draw(&mut r, &canvas);

    // Frame 2: drop mesh A, draw mesh B + Sky::Cube + EnvironmentLight::Cubemap (all used = 2).
    rig.meshes.clear();
    rig.place(2, Mat4::IDENTITY);
    rig.scene.settings.sky = Sky::Cube { cubemap: CubemapHandle { id: 1 }, intensity: 1.0 };
    rig.scene.settings.environment = EnvironmentLight::Cubemap { cubemap: CubemapHandle { id: 1 }, intensity: 1.0, rotation_y: 0.0 };
    let _ = rig.draw(&mut r, &canvas);
    assert_eq!(r.residency().geometries, 2);

    // Frame 3: budget fits B + C + sky + prefiltered, NOT A + B + C + sky + prefiltered.
    // Adding C must evict old mesh A (used = 1), NOT the active cubemaps (used = 2).
    rig.scene.settings.max_gpu_bytes = bytes_b + bytes_c + sky_bytes + ENV_PREFILTER_BYTES;
    rig.place(3, Mat4::from_translation(Vec3::new(2.0, 0.0, 0.0)));
    let _ = rig.draw(&mut r, &canvas);
    let stats = r.diagnostics().stats(0).unwrap();
    assert!(
        stats.uploaded_bytes < ENV_PREFILTER_BYTES,
        "active prefiltered cubemap must not be evicted and re-uploaded before frame-1 mesh A (uploaded={})",
        stats.uploaded_bytes
    );
    assert_eq!(r.residency().geometries, 2, "frame-1 mesh A should be evicted leaving B and C");
    let _ = bytes_a;
}

/// Any active `EnvironmentLight` replaces the flat `ambient` term for dielectrics instead of
/// adding ambient on top of IBL irradiance.
pub fn environment_replaces_flat_ambient_term(device: &Device) {
    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO);
    let matte = MaterialAsset { base_color: [1.0, 1.0, 1.0, 1.0], metallic: 0.0, roughness: 0.9, ..MaterialAsset::default() };
    rig.model(1, crate::scene::quad(), matte, Vec::new());
    rig.place(1, Mat4::from_scale(Vec3::splat(4.0)));
    rig.scene.settings.ambient = [0.5, 0.5, 0.5];
    rig.scene.settings.exposure = 1.0;

    // Intensity 0 environment must produce pure black even with large flat ambient.
    rig.scene.settings.environment = EnvironmentLight::Hemisphere { sky: [0.0; 3], ground: [0.0; 3], intensity: 0.0 };
    let (px0, _) = rig.render(device);
    assert_near(px0.at(160, 120), [0, 0, 0], 1, "active zero-intensity environment replaces flat ambient");

    // Uniform 0.5 environment must produce ~0.5 linear irradiance, not ambient (0.5) + IBL (0.5) = 1.0.
    rig.scene.settings.environment = EnvironmentLight::Hemisphere { sky: [0.5; 3], ground: [0.5; 3], intensity: 1.0 };
    let (px_half, view_half) = rig.render(device);
    let lut = generate_brdf_lut(BRDF_LUT_SIZE);
    let want = shade_ibl(
        &view_half.uniform,
        &Surface { base: [1.0; 3], metallic: 0.0, roughness: 0.9, normal: Vec3::Z, world: Vec3::ZERO },
        &lut,
        &CpuEnv::Hemisphere { sky: [0.5; 3], ground: [0.5; 3], intensity: 1.0 },
    );
    assert_near(px_half.at(160, 120), want, 3, "uniform hemisphere replaces flat ambient");
}

/// `Residency` reports prefiltered IBL cubemaps when `EnvironmentLight::Cubemap` is active with `Sky::None`.
pub fn residency_counts_prefiltered_cubemaps(device: &Device) {
    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO);
    let metal = MaterialAsset { base_color: [1.0; 4], metallic: 1.0, roughness: 0.3, ..MaterialAsset::default() };
    rig.model(1, fixtures::sphere(16, 8), metal, Vec::new());
    rig.place(1, Mat4::IDENTITY);
    insert_cubemap(&mut rig, 1, 1, six_color_cube());
    rig.scene.settings.sky = Sky::None;
    rig.scene.settings.environment = EnvironmentLight::Cubemap { cubemap: CubemapHandle { id: 1 }, intensity: 1.0, rotation_y: 0.0 };
    let canvas = device.canvas(0, rig.size);
    let mut r = renderer(&canvas);
    let _ = rig.draw(&mut r, &canvas);
    let res = r.residency();
    assert!(res.bytes >= ENV_PREFILTER_BYTES);
    assert_eq!(res.cubemaps, 0, "Sky::None holds no sky cubemap: {res:?}");
    assert_eq!(res.prefiltered_cubemaps, 1, "Residency must count prefiltered IBL cubemaps: {res:?}");
}

/// Same-frame single-window asset swap under a tight budget keeps the active mesh B and active
/// sky/prefiltered cubemaps resident, evicting the dropped mesh A instead.
#[cfg(feature = "sky")]
pub fn budget_swap_keeps_active_cubemaps_and_meshes(device: &Device) {
    let mut rig = Rig::new(Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO);
    let mat = MaterialAsset { base_color: [0.8, 0.8, 0.8, 1.0], metallic: 1.0, roughness: 0.2, ..MaterialAsset::default() };
    let mesh_bytes = |g: &efeengine_render3d::contract::Geometry| {
        g.vertices.len() as u64 * size_of::<efeengine_render3d::contract::Vertex>() as u64 + g.indices.len() as u64 * 4
    };
    let g_b = fixtures::sphere(20, 10);
    let g_a = fixtures::sphere(24, 12);
    let g_c = fixtures::sphere(16, 8);
    let (bytes_b, bytes_c) = (mesh_bytes(&g_b), mesh_bytes(&g_c));
    // Model 1 (kept B) sits before model 2 (dropped A) in the geometry BTreeMap.
    rig.model(1, g_b, mat.clone(), Vec::new());
    rig.model(2, g_a, mat.clone(), Vec::new());
    rig.model(3, g_c, mat, Vec::new());
    let cube = Cubemap::from_faces(std::array::from_fn(|_| Image::solid(32, 32, [60, 120, 220, 255]))).unwrap();
    let sky_bytes = cube.bytes();
    assert!(bytes_c + 4096 < sky_bytes, "cube must exceed mesh C upload");
    insert_cubemap(&mut rig, 1, 1, cube);
    rig.scene.settings.sky = Sky::Cube { cubemap: CubemapHandle { id: 1 }, intensity: 1.0 };
    rig.scene.settings.environment = EnvironmentLight::Cubemap { cubemap: CubemapHandle { id: 1 }, intensity: 1.0, rotation_y: 0.0 };

    let canvas = device.canvas(0, rig.size);
    let mut r = renderer(&canvas);

    // Frame 1: B, A, sky, and prefiltered all stamped with used = 1.
    let kept_b = rig.place(1, Mat4::from_translation(Vec3::new(-1.5, 0.0, 0.0)));
    let _dropped_a = rig.place(2, Mat4::from_translation(Vec3::new(1.5, 0.0, 0.0)));
    let _ = rig.draw(&mut r, &canvas);
    assert_eq!((r.residency().geometries, r.residency().cubemaps, r.residency().prefiltered_cubemaps), (2, 1, 1));

    // Frame 2: drop A, keep B, add C under budget fitting B + C + sky + prefiltered (not A).
    rig.meshes.retain(|m| m.entity == kept_b);
    rig.place(3, Mat4::from_translation(Vec3::new(1.5, 0.0, 0.0)));
    rig.scene.settings.max_gpu_bytes = bytes_b + bytes_c + sky_bytes + ENV_PREFILTER_BYTES;
    let _ = rig.draw(&mut r, &canvas);
    let stats = r.diagnostics().stats(0).unwrap();
    assert!(
        stats.uploaded_bytes < sky_bytes,
        "sky and prefiltered must not be evicted on same-frame tie (uploaded={})",
        stats.uploaded_bytes
    );
    assert_eq!((r.residency().geometries, r.residency().cubemaps, r.residency().prefiltered_cubemaps), (2, 1, 1));

    // Frame 3: drop C and verify B was never evicted and re-uploaded on frame 2.
    rig.meshes.retain(|m| m.entity == kept_b);
    let _ = rig.draw(&mut r, &canvas);
    let stats3 = r.diagnostics().stats(0).unwrap();
    assert!(stats3.uploaded_bytes < bytes_b, "kept mesh B must stay resident (uploaded={})", stats3.uploaded_bytes);
    assert_eq!((r.residency().geometries, r.residency().cubemaps, r.residency().prefiltered_cubemaps), (2, 1, 1));
}

/// Alternating two windows with distinct meshes under a budget that fits one mesh plus sky and
/// prefiltered cubemaps must not evict and re-upload the shared cubemaps on every draw.
#[cfg(feature = "sky")]
pub fn two_windows_budget_does_not_thrash_cubemaps(device: &Device) {
    let mat = MaterialAsset { base_color: [0.8, 0.8, 0.8, 1.0], metallic: 1.0, roughness: 0.2, ..MaterialAsset::default() };
    let mesh_bytes = |g: &efeengine_render3d::contract::Geometry| {
        g.vertices.len() as u64 * size_of::<efeengine_render3d::contract::Vertex>() as u64 + g.indices.len() as u64 * 4
    };
    let g_a = fixtures::sphere(16, 8);
    let g_b = fixtures::sphere(16, 8);
    let max_mesh = mesh_bytes(&g_a).max(mesh_bytes(&g_b));
    let cube = Cubemap::from_faces(std::array::from_fn(|_| Image::solid(32, 32, [60, 180, 90, 255]))).unwrap();
    let sky_bytes = cube.bytes();
    assert!(max_mesh + 4096 < sky_bytes);

    let mut rig0 = Rig::new(Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO);
    rig0.model(1, g_a, mat.clone(), Vec::new());
    rig0.model(2, g_b, mat, Vec::new());
    insert_cubemap(&mut rig0, 1, 1, cube);
    rig0.scene.live_windows = vec![0, 1];
    rig0.scene.settings.sky = Sky::Cube { cubemap: CubemapHandle { id: 1 }, intensity: 1.0 };
    rig0.scene.settings.environment = EnvironmentLight::Cubemap { cubemap: CubemapHandle { id: 1 }, intensity: 1.0, rotation_y: 0.0 };
    rig0.scene.settings.max_gpu_bytes = max_mesh + sky_bytes + ENV_PREFILTER_BYTES;
    rig0.place(1, Mat4::IDENTITY);

    let mut rig1 = Rig::new(Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO);
    rig1.scene.assets = rig0.scene.assets.clone();
    rig1.scene.settings = rig0.scene.settings;
    rig1.scene.live_windows.clone_from(&rig0.scene.live_windows);
    rig1.place(2, Mat4::IDENTITY);

    let c0 = device.canvas(0, rig0.size);
    let c1 = device.canvas(1, rig1.size);
    let mut r = renderer(&c0);

    // Warm up window 0 (loads mesh A + sky + prefiltered).
    let _ = rig0.draw(&mut r, &c0);
    assert_eq!((r.residency().geometries, r.residency().cubemaps, r.residency().prefiltered_cubemaps), (1, 1, 1));

    // Subsequent alternating draws must evict only the other window's mesh, never the cubemaps.
    for (step, (rig, canvas)) in [(&rig1, &c1), (&rig0, &c0), (&rig1, &c1)].into_iter().enumerate() {
        let _ = rig.draw(&mut r, canvas);
        let stats = r.diagnostics().stats(canvas.window).unwrap();
        assert!(
            stats.uploaded_bytes < sky_bytes,
            "step {step} window {}: cubemaps must not thrash (uploaded={}, sky={sky_bytes})",
            canvas.window,
            stats.uploaded_bytes
        );
        assert_eq!((r.residency().geometries, r.residency().cubemaps, r.residency().prefiltered_cubemaps), (1, 1, 1));
    }
}

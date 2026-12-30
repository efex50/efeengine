//! Image-based lighting GPU state (group 2, bindings 4..=7): environment uniform buffer, shared
//! filtering sampler, lazy split-sum BRDF LUT, and fallback dummy textures. Prefiltered cubemaps
//! live in [`Cache`](super::cache::Cache) so they obey `max_gpu_bytes` and asset revision tracking.

use efeengine_core::bytemuck;
use efeengine_core::wgpu::{self, util::DeviceExt};

use super::cache::Cache;
use crate::contract::{AssetSnapshot, BRDF_LUT_SIZE, CubemapHandle, ENV_PREFILTER_MIPS, EnvGpu, EnvironmentLight, Sky};

/// Internal resolved environment distinguishing step hemisphere (`params.x = 1.0`) from the
/// linear gradient sky matching `sky.wesl` (`params.x = 3.0`).
enum ResolvedEnv {
    Off,
    Hemisphere { sky: [f32; 3], ground: [f32; 3], intensity: f32 },
    Gradient { top: [f32; 3], bottom: [f32; 3], intensity: f32 },
    Cubemap { cubemap: CubemapHandle, intensity: f32, rotation_y: f32 },
}
use crate::prepare::ibl::generate_brdf_lut;

pub(super) struct Env {
    uniform: wgpu::Buffer,
    sampler: wgpu::Sampler,
    dummy_cube: Option<wgpu::TextureView>,
    dummy_lut: Option<wgpu::TextureView>,
    brdf_lut: Option<wgpu::TextureView>,
    last_uniform: Option<EnvGpu>,
    bound_cube: Option<(u32, u64)>,
    bound_lut: bool,
    pub(super) uploaded: u64,
}

impl Env {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("render3d env"),
            size: size_of::<EnvGpu>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("render3d env"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..wgpu::SamplerDescriptor::default()
        });
        Self {
            uniform,
            sampler,
            dummy_cube: None,
            dummy_lut: None,
            brdf_lut: None,
            last_uniform: None,
            bound_cube: None,
            bound_lut: false,
            uploaded: 0,
        }
    }

    /// Resolves `FromSky` using the active sky when the `sky` feature is enabled.
    fn resolve(env: EnvironmentLight, sky: Sky) -> (ResolvedEnv, bool) {
        match env {
            EnvironmentLight::Off => (ResolvedEnv::Off, false),
            EnvironmentLight::Hemisphere { sky, ground, intensity } => (ResolvedEnv::Hemisphere { sky, ground, intensity }, false),
            EnvironmentLight::Cubemap { cubemap, intensity, rotation_y } => {
                (ResolvedEnv::Cubemap { cubemap, intensity, rotation_y }, false)
            }
            EnvironmentLight::FromSky { intensity } => {
                #[cfg(feature = "sky")]
                let resolved = match sky {
                    Sky::None => ResolvedEnv::Off,
                    Sky::Gradient { top, bottom } => ResolvedEnv::Gradient { top, bottom, intensity },
                    Sky::Cube { cubemap, intensity: sky_i } => {
                        ResolvedEnv::Cubemap { cubemap, intensity: sanitize_non_neg(sky_i) * sanitize_non_neg(intensity), rotation_y: 0.0 }
                    }
                };
                #[cfg(not(feature = "sky"))]
                let resolved = {
                    let _ = (sky, intensity);
                    ResolvedEnv::Off
                };
                (resolved, true)
            }
        }
    }

    /// Updates environment GPU state for the current frame. Returns `(active, view_changed)`,
    /// where `active` is true when IBL shading should run and `view_changed` is true when Group 2
    /// must be rebuilt.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        cache: &mut Cache,
        env: EnvironmentLight,
        sky: Sky,
        assets: &AssetSnapshot,
        need_group2_if_off: bool,
        missing: &mut u32,
        error: &mut Option<String>,
    ) -> (bool, bool) {
        self.uploaded = 0;
        let (resolved, from_sky) = Self::resolve(env, sky);
        match resolved {
            ResolvedEnv::Off => (false, self.prepare_off(device, queue, need_group2_if_off)),
            ResolvedEnv::Hemisphere { sky, ground, intensity } => {
                let mut changed = self.ensure_brdf_lut(device, queue);
                changed |= self.ensure_dummy_cube(device, queue);
                if self.bound_cube.take().is_some() || !self.bound_lut {
                    changed = true;
                }
                self.bound_lut = true;
                let uniform = analytic_uniform(1.0, sky, ground, intensity);
                self.write_uniform(queue, uniform);
                (true, changed)
            }
            ResolvedEnv::Gradient { top, bottom, intensity } => {
                let mut changed = self.ensure_brdf_lut(device, queue);
                changed |= self.ensure_dummy_cube(device, queue);
                if self.bound_cube.take().is_some() || !self.bound_lut {
                    changed = true;
                }
                self.bound_lut = true;
                let uniform = analytic_uniform(3.0, top, bottom, intensity);
                self.write_uniform(queue, uniform);
                (true, changed)
            }
            ResolvedEnv::Cubemap { cubemap, intensity, rotation_y } => {
                let Some(published) = assets.cubemaps.get(&cubemap.id) else {
                    if !from_sky || cfg!(not(feature = "sky")) {
                        *missing += 1;
                    }
                    return (false, self.prepare_off(device, queue, need_group2_if_off));
                };
                let mut changed = self.ensure_brdf_lut(device, queue);
                let prev_cube = self.bound_cube;
                let prev_lut = self.bound_lut;
                match cache.prefiltered(device, queue, cubemap.id, published) {
                    Ok((sh, recreated)) => {
                        let key = (cubemap.id, published.revision);
                        if recreated || prev_cube != Some(key) || !prev_lut {
                            changed = true;
                        }
                        self.bound_cube = Some(key);
                        self.bound_lut = true;
                        let rot = sanitize_angle(rotation_y);
                        let uniform = EnvGpu {
                            params: [2.0, sanitize_non_neg(intensity), (ENV_PREFILTER_MIPS - 1) as f32, rot.cos()],
                            sky: [0.0, 0.0, 0.0, rot.sin()],
                            ground: [0.0; 4],
                            sh,
                        };
                        self.write_uniform(queue, uniform);
                        (true, changed)
                    }
                    Err(e) => {
                        *error = error.take().or(Some(e.to_string()));
                        changed |= self.ensure_dummy_cube(device, queue);
                        if prev_cube.is_some() || !prev_lut {
                            changed = true;
                        }
                        self.bound_cube = None;
                        self.bound_lut = true;
                        let uniform = analytic_uniform(1.0, published.average, published.average, intensity);
                        self.write_uniform(queue, uniform);
                        (true, changed)
                    }
                }
            }
        }
    }

    fn prepare_off(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, need_group2: bool) -> bool {
        let mut changed = self.bound_cube.take().is_some() || self.bound_lut;
        self.bound_lut = false;
        if need_group2 {
            changed |= self.ensure_dummy_cube(device, queue);
            changed |= self.ensure_dummy_lut(device, queue);
            self.write_uniform(queue, EnvGpu::default());
        }
        changed
    }

    fn write_uniform(&mut self, queue: &wgpu::Queue, uniform: EnvGpu) {
        if self.last_uniform != Some(uniform) {
            queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
            self.last_uniform = Some(uniform);
            self.uploaded += size_of::<EnvGpu>() as u64;
        }
    }

    fn ensure_dummy_cube(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> bool {
        if self.dummy_cube.is_some() {
            return false;
        }
        let data = [0u8, 0, 0, 255].repeat(6);
        let tex = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("render3d env dummy cube"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 6 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &data,
        );
        self.dummy_cube = Some(tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::Cube),
            ..wgpu::TextureViewDescriptor::default()
        }));
        true
    }

    fn ensure_dummy_lut(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> bool {
        if self.dummy_lut.is_some() {
            return false;
        }
        let tex = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("render3d brdf dummy"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &[0, 0, 0, 255],
        );
        self.dummy_lut = Some(tex.create_view(&wgpu::TextureViewDescriptor::default()));
        true
    }

    fn ensure_brdf_lut(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> bool {
        if self.brdf_lut.is_some() {
            return false;
        }
        let bytes = generate_brdf_lut(BRDF_LUT_SIZE);
        let tex = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("render3d brdf lut"),
                size: wgpu::Extent3d { width: BRDF_LUT_SIZE, height: BRDF_LUT_SIZE, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &bytes,
        );
        self.brdf_lut = Some(tex.create_view(&wgpu::TextureViewDescriptor::default()));
        self.uploaded += bytes.len() as u64;
        true
    }

    /// Returns the Group 2 bindings `4..=7` resources when the required views are ready.
    pub(super) fn bind_resources<'a>(
        &'a self,
        cache: &'a Cache,
    ) -> Option<(&'a wgpu::Buffer, &'a wgpu::TextureView, &'a wgpu::Sampler, &'a wgpu::TextureView)> {
        let cube = self.bound_cube.and_then(|(id, rev)| cache.get_prefiltered(id, rev)).or(self.dummy_cube.as_ref())?;
        let lut = if self.bound_lut { self.brdf_lut.as_ref() } else { self.dummy_lut.as_ref() }?;
        Some((&self.uniform, cube, &self.sampler, lut))
    }
}

fn analytic_uniform(mode: f32, sky: [f32; 3], ground: [f32; 3], intensity: f32) -> EnvGpu {
    let s = sanitize_color(sky);
    let g = sanitize_color(ground);
    EnvGpu {
        params: [mode, sanitize_non_neg(intensity), (ENV_PREFILTER_MIPS - 1) as f32, 1.0],
        sky: [s[0], s[1], s[2], 0.0],
        ground: [g[0], g[1], g[2], 0.0],
        sh: [[0.0; 4]; 9],
    }
}

fn sanitize_non_neg(x: f32) -> f32 {
    if x.is_finite() { x.max(0.0) } else { 0.0 }
}

fn sanitize_angle(x: f32) -> f32 {
    if x.is_finite() { x } else { 0.0 }
}

fn sanitize_color(c: [f32; 3]) -> [f32; 3] {
    c.map(sanitize_non_neg)
}

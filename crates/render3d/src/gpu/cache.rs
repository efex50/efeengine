//! Geometry, textures and materials on the device, keyed by identity and revision, within the
//! frame's GPU budget. What has left the snapshot is dropped; what is merely unused is dropped,
//! oldest first, only when room is needed.

use std::collections::{BTreeMap, HashMap};

use efeengine_core::bytemuck;
use efeengine_core::wgpu::{self, util::DeviceExt};

#[cfg(any(feature = "sky", feature = "pbr"))]
use crate::contract::PublishedCubemap;
use crate::contract::{
    AssetSnapshot, BlendMode, Geometry, GeometryKey, MaterialAsset, MaterialGpu, MaterialKey, RenderError, Sampler, TexFilter, TextureRef,
    Wrap,
};
#[cfg(feature = "pbr")]
use crate::contract::{ENV_PREFILTER_BYTES, ENV_PREFILTER_MIPS, ENV_PREFILTER_SIZE};
#[cfg(feature = "pbr")]
use crate::prepare::ibl::prefilter_cubemap;

const MATERIAL_SLOTS: usize = if cfg!(feature = "pbr") { 3 } else { 1 };

pub(super) struct GpuGeometry {
    pub(super) vertices: wgpu::Buffer,
    pub(super) indices: wgpu::Buffer,
    pub(super) index_count: u32,
    /// The joints and weights, for a skinned geometry.
    #[cfg(feature = "skinning")]
    pub(super) skin: Option<wgpu::Buffer>,
    bytes: u64,
    used: u64,
}

/// The same pixels read as colour and as data are two textures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct TextureKey {
    owner: u32,
    revision: u64,
    image: u32,
    srgb: bool,
    standalone: bool,
}

struct GpuTexture {
    view: wgpu::TextureView,
    bytes: u64,
    used: u64,
}

/// The group holds the texture.
#[cfg(feature = "sky")]
struct GpuCubemap {
    revision: u64,
    group: wgpu::BindGroup,
    bytes: u64,
    used: u64,
}

/// CPU-prefiltered mipmapped specular cubemap and its L2 spherical harmonics coefficients.
#[cfg(feature = "pbr")]
struct GpuPrefiltered {
    revision: u64,
    view: wgpu::TextureView,
    sh: [[f32; 4]; 9],
    bytes: u64,
    used: u64,
}

struct GpuMaterial {
    group: wgpu::BindGroup,
    textures: [Option<TextureKey>; MATERIAL_SLOTS],
    used: u64,
}

/// What is resident now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Residency {
    pub geometries: usize,
    pub textures: usize,
    pub materials: usize,
    /// Sky cubemaps.
    pub cubemaps: usize,
    /// Prefiltered IBL cubemaps.
    pub prefiltered_cubemaps: usize,
    /// Side of one directional cascade shadow map tile, 0 without one.
    pub shadow_map: u32,
    /// Side of one point-light shadow cube face tile, 0 without one.
    pub point_shadow_map: u32,
    /// Geometry, texture, sky and prefiltered cubemap (and active post-target / shader-param)
    /// bytes counted against the budget.
    pub bytes: u64,
    pub pipelines: usize,
    /// Depth targets.
    pub targets: usize,
    pub instance_capacity: u64,
    /// Compiled custom effect and material pipelines.
    #[cfg(feature = "shader-registry")]
    pub custom_pipelines: usize,
    /// Intermediate post-processing attachments (colour A, sampled depth, optional colour B).
    #[cfg(feature = "shader-registry")]
    pub post_targets: usize,
}

pub(super) struct Cache {
    geometries: BTreeMap<GeometryKey, GpuGeometry>,
    textures: BTreeMap<TextureKey, GpuTexture>,
    materials: BTreeMap<MaterialKey, GpuMaterial>,
    #[cfg(feature = "sky")]
    cubemaps: BTreeMap<u32, GpuCubemap>,
    #[cfg(feature = "pbr")]
    prefiltered: BTreeMap<u32, GpuPrefiltered>,
    samplers: HashMap<Sampler, wgpu::Sampler>,
    white_srgb: wgpu::TextureView,
    #[cfg(feature = "pbr")]
    white: wgpu::TextureView,
    #[cfg(feature = "pbr")]
    flat_normal: wgpu::TextureView,
    bytes: u64,
    #[cfg(feature = "shader-registry")]
    extra_bytes: u64,
    /// One per draw; an entry with this stamp is needed now and is never evicted.
    now: u64,
    budget: u64,
    /// Bytes written since `begin`.
    pub(super) uploaded: u64,
}

impl Cache {
    pub(super) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let pixel = |format, rgba: [u8; 4]| texture(device, queue, (1, 1), format, &rgba);
        Self {
            geometries: BTreeMap::new(),
            textures: BTreeMap::new(),
            materials: BTreeMap::new(),
            #[cfg(feature = "sky")]
            cubemaps: BTreeMap::new(),
            #[cfg(feature = "pbr")]
            prefiltered: BTreeMap::new(),
            samplers: HashMap::new(),
            white_srgb: pixel(wgpu::TextureFormat::Rgba8UnormSrgb, [255; 4]),
            #[cfg(feature = "pbr")]
            white: pixel(wgpu::TextureFormat::Rgba8Unorm, [255; 4]),
            #[cfg(feature = "pbr")]
            flat_normal: pixel(wgpu::TextureFormat::Rgba8Unorm, [128, 128, 255, 255]),
            bytes: 0,
            #[cfg(feature = "shader-registry")]
            extra_bytes: 0,
            now: 0,
            budget: 0,
            uploaded: 0,
        }
    }

    pub(super) fn residency(&self) -> Residency {
        Residency {
            geometries: self.geometries.len(),
            textures: self.textures.len(),
            materials: self.materials.len(),
            #[cfg(feature = "sky")]
            cubemaps: self.cubemaps.len(),
            #[cfg(not(feature = "sky"))]
            cubemaps: 0,
            #[cfg(feature = "pbr")]
            prefiltered_cubemaps: self.prefiltered.len(),
            #[cfg(not(feature = "pbr"))]
            prefiltered_cubemaps: 0,
            #[cfg(feature = "shader-registry")]
            bytes: self.bytes.saturating_add(self.extra_bytes),
            #[cfg(not(feature = "shader-registry"))]
            bytes: self.bytes,
            ..Residency::default()
        }
    }

    /// Start a draw: drop what `assets` no longer holds.
    pub(super) fn begin(&mut self, assets: &AssetSnapshot, budget: u64) {
        self.now += 1;
        self.budget = budget;
        self.uploaded = 0;
        let bytes = &mut self.bytes;
        let mut keep = |alive: bool, size: u64| {
            if !alive {
                *bytes -= size;
            }
            alive
        };
        self.geometries.retain(|k, g| keep(assets.model(k.model, k.revision).is_some(), g.bytes));
        self.textures.retain(|k, t| {
            let alive = if k.standalone {
                assets.materials.get(&k.owner).is_some_and(|m| m.revision == k.revision)
            } else {
                assets.model(k.owner, k.revision).is_some()
            };
            keep(alive, t.bytes)
        });
        #[cfg(feature = "sky")]
        self.cubemaps.retain(|id, c| keep(assets.cubemaps.get(id).is_some_and(|p| p.revision == c.revision), c.bytes));
        #[cfg(feature = "pbr")]
        self.prefiltered.retain(|id, p| keep(assets.cubemaps.get(id).is_some_and(|c| c.revision == p.revision), p.bytes));
        self.materials.retain(|&k, _| assets.material(k).is_some());
    }

    #[cfg(feature = "shader-registry")]
    fn extra_bytes(&self) -> u64 {
        self.extra_bytes
    }

    #[cfg(not(feature = "shader-registry"))]
    fn extra_bytes(&self) -> u64 {
        0
    }

    /// Replace the budget charge for renderer-owned post targets and shader parameter buffers,
    /// evicting unused cache entries if needed. Leaves the previous charge intact on failure.
    #[cfg(feature = "shader-registry")]
    pub(super) fn try_set_extra_bytes(&mut self, what: &'static str, new_total: u64) -> Result<(), RenderError> {
        let prev = self.extra_bytes;
        self.extra_bytes = 0;
        let result = self.reserve(what, new_total);
        if result.is_ok() {
            self.extra_bytes = new_total;
        } else {
            self.extra_bytes = prev;
        }
        result
    }

    #[cfg(feature = "shader-registry")]
    pub(super) fn set_extra_bytes(&mut self, bytes: u64) {
        self.extra_bytes = bytes;
    }

    /// Make room for `needed` more bytes by evicting strictly oldest unused entries across all
    /// caches (breaking same-frame ties in favor of geometries, textures, sky cubemaps, then
    /// prefiltered cubemaps so genuinely unused assets from the previous frame are evicted before
    /// active cubemaps).
    fn reserve(&mut self, what: &'static str, needed: u64) -> Result<(), RenderError> {
        enum Victim {
            Geometry(GeometryKey),
            Texture(TextureKey),
            #[cfg(feature = "sky")]
            Cubemap(u32),
            #[cfg(feature = "pbr")]
            Prefiltered(u32),
        }
        while self.bytes.saturating_add(self.extra_bytes()).saturating_add(needed) > self.budget {
            let mut best: Option<((u64, u8), Victim)> = None;
            let mut consider = |used: u64, rank: u8, victim: Victim| {
                let key = (used, rank);
                if best.as_ref().is_none_or(|(b, _)| key < *b) {
                    best = Some((key, victim));
                }
            };
            if let Some((&k, g)) = self.geometries.iter().filter(|(_, g)| g.used < self.now).min_by_key(|(_, g)| g.used) {
                consider(g.used, 0, Victim::Geometry(k));
            }
            if let Some((&k, t)) = self.textures.iter().filter(|(_, t)| t.used < self.now).min_by_key(|(_, t)| t.used) {
                consider(t.used, 1, Victim::Texture(k));
            }
            #[cfg(feature = "sky")]
            if let Some((&id, c)) = self.cubemaps.iter().filter(|(_, c)| c.used < self.now).min_by_key(|(_, c)| c.used) {
                consider(c.used, 2, Victim::Cubemap(id));
            }
            #[cfg(feature = "pbr")]
            if let Some((&id, p)) = self.prefiltered.iter().filter(|(_, p)| p.used < self.now).min_by_key(|(_, p)| p.used) {
                consider(p.used, 3, Victim::Prefiltered(id));
            }
            match best.map(|(_, v)| v) {
                #[cfg(feature = "sky")]
                Some(Victim::Cubemap(id)) => {
                    self.bytes -= self.cubemaps.remove(&id).map_or(0, |c| c.bytes);
                }
                #[cfg(feature = "pbr")]
                Some(Victim::Prefiltered(id)) => {
                    self.bytes -= self.prefiltered.remove(&id).map_or(0, |p| p.bytes);
                }
                Some(Victim::Geometry(g)) => {
                    self.bytes -= self.geometries.remove(&g).map_or(0, |g| g.bytes);
                }
                Some(Victim::Texture(t)) => {
                    self.bytes -= self.textures.remove(&t).map_or(0, |t| t.bytes);
                    // a bind group would keep the texture's memory alive
                    self.materials.retain(|_, m| !m.textures.contains(&Some(t)));
                }
                None => {
                    return Err(RenderError::Budget {
                        what,
                        needed: self.bytes.saturating_add(self.extra_bytes()).saturating_add(needed),
                        limit: self.budget,
                    });
                }
            }
        }
        Ok(())
    }

    /// Mark a resident geometry as used in the current draw without allocating.
    pub(super) fn touch_geometry(&mut self, key: GeometryKey) {
        if let Some(had) = self.geometries.get_mut(&key) {
            had.used = self.now;
        }
    }

    /// Mark a resident material and its bound textures as used in the current draw without allocating.
    pub(super) fn touch_material(&mut self, key: MaterialKey) {
        if let Some(had) = self.materials.get_mut(&key) {
            had.used = self.now;
            for t in had.textures.iter().flatten() {
                if let Some(t) = self.textures.get_mut(t) {
                    t.used = self.now;
                }
            }
        }
    }

    /// Upload `geometry` unless it is resident.
    pub(super) fn geometry(&mut self, device: &wgpu::Device, key: GeometryKey, geometry: &Geometry) -> Result<(), RenderError> {
        if let Some(had) = self.geometries.get_mut(&key) {
            had.used = self.now;
            return Ok(());
        }
        if geometry.vertices.is_empty() || geometry.indices.is_empty() {
            return Err(RenderError::Unsupported("an empty geometry".into()));
        }
        let vertex_bytes: &[u8] = bytemuck::cast_slice(&geometry.vertices);
        let index_bytes: &[u8] = bytemuck::cast_slice(&geometry.indices);
        #[cfg(feature = "skinning")]
        let skin_bytes: &[u8] = bytemuck::cast_slice(&geometry.skin);
        #[cfg(not(feature = "skinning"))]
        let skin_bytes: &[u8] = &[];
        let largest = vertex_bytes.len().max(index_bytes.len()).max(skin_bytes.len()) as u64;
        if largest > device.limits().max_buffer_size {
            return Err(RenderError::Unsupported(format!("a geometry buffer of {largest} bytes")));
        }
        let bytes = (vertex_bytes.len() + index_bytes.len() + skin_bytes.len()) as u64;
        self.reserve("geometry", bytes)?;
        let buffer = |contents, usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("render3d geometry"), contents, usage })
        };
        let entry = GpuGeometry {
            vertices: buffer(vertex_bytes, wgpu::BufferUsages::VERTEX),
            indices: buffer(index_bytes, wgpu::BufferUsages::INDEX),
            #[cfg(feature = "skinning")]
            skin: (geometry.skin.len() == geometry.vertices.len()).then(|| buffer(skin_bytes, wgpu::BufferUsages::VERTEX)),
            index_count: geometry.indices.len() as u32,
            bytes,
            used: self.now,
        };
        self.geometries.insert(key, entry);
        self.bytes += bytes;
        self.uploaded += bytes;
        Ok(())
    }

    pub(super) fn get_geometry(&self, key: GeometryKey) -> Option<&GpuGeometry> {
        self.geometries.get(&key)
    }

    #[cfg(feature = "sky")]
    pub(super) fn get_cubemap(&self, id: u32) -> Option<&wgpu::BindGroup> {
        self.cubemaps.get(&id).map(|c| &c.group)
    }

    #[cfg(feature = "pbr")]
    pub(super) fn get_prefiltered(&self, id: u32, revision: u64) -> Option<&wgpu::TextureView> {
        self.prefiltered.get(&id).filter(|p| p.revision == revision).map(|p| &p.view)
    }

    /// Prefilters `published` on the CPU and uploads its 5-mip cubemap, unless resident at the
    /// same revision. Returns `(sh, recreated)`.
    #[cfg(feature = "pbr")]
    pub(super) fn prefiltered(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        id: u32,
        published: &PublishedCubemap,
    ) -> Result<([[f32; 4]; 9], bool), RenderError> {
        if let Some(had) = self.prefiltered.get_mut(&id)
            && had.revision == published.revision
        {
            had.used = self.now;
            return Ok((had.sh, false));
        }
        let limit = device.limits().max_texture_dimension_2d;
        if ENV_PREFILTER_SIZE > limit {
            return Err(RenderError::Unsupported(format!(
                "a {ENV_PREFILTER_SIZE}x{ENV_PREFILTER_SIZE} environment cube face, the device's limit is {limit}"
            )));
        }
        let bytes = ENV_PREFILTER_BYTES;
        self.reserve("environment cubemap", bytes)?;
        let built = prefilter_cubemap(&published.cubemap);
        let texture = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("render3d env prefiltered"),
                size: wgpu::Extent3d { width: ENV_PREFILTER_SIZE, height: ENV_PREFILTER_SIZE, depth_or_array_layers: 6 },
                mip_level_count: ENV_PREFILTER_MIPS,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &built.data,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::Cube),
            ..wgpu::TextureViewDescriptor::default()
        });
        let sh = built.sh;
        if let Some(old) = self.prefiltered.insert(id, GpuPrefiltered { revision: published.revision, view, sh, bytes, used: self.now }) {
            self.bytes -= old.bytes;
        }
        self.bytes += bytes;
        self.uploaded += bytes;
        Ok((sh, true))
    }

    /// Upload a cube map and make its sky bind group, unless resident.
    #[cfg(feature = "sky")]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn cubemap(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        id: u32,
        published: &PublishedCubemap,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        uniform: &wgpu::Buffer,
    ) -> Result<(), RenderError> {
        if let Some(had) = self.cubemaps.get_mut(&id) {
            had.used = self.now;
            return Ok(());
        }
        let cube = &published.cubemap;
        let size = cube.size();
        let limit = device.limits().max_texture_dimension_2d;
        if size > limit {
            return Err(RenderError::Unsupported(format!("a {size}x{size} cube face, the device's limit is {limit}")));
        }
        let bytes = cube.bytes();
        self.reserve("cube map", bytes)?;
        // in the hardware's layer order; world -Z is the cube's +Z (see sky.wgsl)
        let mut data = Vec::with_capacity(bytes as usize);
        for face in [0, 1, 2, 3, 5, 4] {
            data.extend_from_slice(cube.faces()[face].rgba8());
        }
        let texture = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("render3d sky"),
                size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 6 },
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
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::Cube),
            ..wgpu::TextureViewDescriptor::default()
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("render3d sky cube"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            ],
        });
        self.cubemaps.insert(id, GpuCubemap { revision: published.revision, group, bytes, used: self.now });
        self.bytes += bytes;
        self.uploaded += bytes;
        Ok(())
    }

    pub(super) fn get_material(&self, key: MaterialKey) -> Option<&wgpu::BindGroup> {
        self.materials.get(&key).map(|m| &m.group)
    }

    fn texture(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, assets: &AssetSnapshot, key: TextureKey) -> Result<(), RenderError> {
        if let Some(had) = self.textures.get_mut(&key) {
            had.used = self.now;
            return Ok(());
        }
        let image = assets
            .material_images(MaterialKey { owner: key.owner, revision: key.revision, material: 0, standalone: key.standalone })
            .and_then(|imgs| imgs.get(key.image as usize));
        let Some(image) = image else {
            let kind = if key.standalone { "material" } else { "model" };
            return Err(RenderError::Unsupported(format!("{kind} {} has no image {}", key.owner, key.image)));
        };
        let size = image.size();
        let limit = device.limits().max_texture_dimension_2d;
        if size.0 > limit || size.1 > limit {
            return Err(RenderError::Unsupported(format!("a {}x{} texture, the device's limit is {limit}", size.0, size.1)));
        }
        let bytes = image.rgba8().len() as u64;
        self.reserve("texture", bytes)?;
        let format = if key.srgb { wgpu::TextureFormat::Rgba8UnormSrgb } else { wgpu::TextureFormat::Rgba8Unorm };
        let view = texture(device, queue, size, format, image.rgba8());
        self.textures.insert(key, GpuTexture { view, bytes, used: self.now });
        self.bytes += bytes;
        self.uploaded += bytes;
        Ok(())
    }

    /// Upload `material` and its textures unless they are resident.
    pub(super) fn material(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        assets: &AssetSnapshot,
        key: MaterialKey,
        material: &MaterialAsset,
    ) -> Result<(), RenderError> {
        if let Some(had) = self.materials.get_mut(&key) {
            had.used = self.now;
            for t in had.textures.iter().flatten() {
                if let Some(t) = self.textures.get_mut(t) {
                    t.used = self.now;
                }
            }
            return Ok(());
        }
        #[cfg(feature = "pbr")]
        let refs = [material.base_image, material.mr_image, material.normal_image];
        #[cfg(not(feature = "pbr"))]
        let refs = [material.base_image];
        let textures: [Option<TextureKey>; MATERIAL_SLOTS] = std::array::from_fn(|slot| {
            refs[slot].map(|r: TextureRef| TextureKey {
                owner: key.owner,
                revision: key.revision,
                image: r.image,
                srgb: slot == 0,
                standalone: key.standalone,
            })
        });
        for t in textures.into_iter().flatten() {
            self.texture(device, queue, assets, t)?;
        }
        let samplers = refs.map(|r| r.map(|r| r.sampler).unwrap_or_default());
        for s in samplers {
            self.samplers.entry(s).or_insert_with(|| sampler(device, s));
        }

        #[cfg(feature = "pbr")]
        let has = refs.map(|r| r.is_some());
        #[cfg(not(feature = "pbr"))]
        let has = [refs[0].is_some(), false, false];
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("render3d material"),
            contents: bytemuck::bytes_of(&uniform_of(material, has)),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        self.uploaded += size_of::<MaterialGpu>() as u64;
        #[cfg(feature = "pbr")]
        let fallbacks = [&self.white_srgb, &self.white, &self.flat_normal];
        #[cfg(not(feature = "pbr"))]
        let fallbacks = [&self.white_srgb];
        let mut entries = vec![wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() }];
        for slot in 0..MATERIAL_SLOTS {
            let view = textures[slot].and_then(|t| self.textures.get(&t)).map_or(fallbacks[slot], |t| &t.view);
            let binding = 1 + 2 * slot as u32;
            entries.push(wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::TextureView(view) });
            entries.push(wgpu::BindGroupEntry {
                binding: binding + 1,
                resource: wgpu::BindingResource::Sampler(&self.samplers[&samplers[slot]]),
            });
        }
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("render3d material"), layout, entries: &entries });
        self.materials.insert(key, GpuMaterial { group, textures, used: self.now });
        Ok(())
    }
}

/// `has`: which of base colour, metallic-roughness and normal have a texture.
fn uniform_of(m: &MaterialAsset, has: [bool; 3]) -> MaterialGpu {
    let flag = |on: bool, bit: u32| if on { bit } else { 0 };
    let flags = flag(m.unlit, MaterialGpu::FLAG_UNLIT)
        | flag(m.alpha_cutoff.is_some(), MaterialGpu::FLAG_MASK)
        | flag(has[0], MaterialGpu::FLAG_BASE_TEXTURE)
        | flag(has[1], MaterialGpu::FLAG_MR_TEXTURE)
        | flag(has[2], MaterialGpu::FLAG_NORMAL_TEXTURE)
        | flag(m.double_sided, MaterialGpu::FLAG_DOUBLE_SIDED)
        | flag(m.blend != BlendMode::Opaque, MaterialGpu::FLAG_BLEND);
    MaterialGpu {
        base_color: m.base_color,
        factors: [m.metallic, m.roughness, m.normal_scale, m.alpha_cutoff.unwrap_or(0.0)],
        flags: [flags, 0, 0, 0],
    }
}

fn texture(device: &wgpu::Device, queue: &wgpu::Queue, size: (u32, u32), format: wgpu::TextureFormat, rgba8: &[u8]) -> wgpu::TextureView {
    let descriptor = wgpu::TextureDescriptor {
        label: Some("render3d texture"),
        size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    };
    device
        .create_texture_with_data(queue, &descriptor, wgpu::util::TextureDataOrder::LayerMajor, rgba8)
        .create_view(&wgpu::TextureViewDescriptor::default())
}

fn sampler(device: &wgpu::Device, s: Sampler) -> wgpu::Sampler {
    let wrap = |w| match w {
        Wrap::Repeat => wgpu::AddressMode::Repeat,
        Wrap::Clamp => wgpu::AddressMode::ClampToEdge,
        Wrap::Mirror => wgpu::AddressMode::MirrorRepeat,
    };
    let filter = |f| match f {
        TexFilter::Linear => wgpu::FilterMode::Linear,
        TexFilter::Nearest => wgpu::FilterMode::Nearest,
    };
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("render3d sampler"),
        address_mode_u: wrap(s.wrap_u),
        address_mode_v: wrap(s.wrap_v),
        mag_filter: filter(s.mag),
        min_filter: filter(s.min),
        ..wgpu::SamplerDescriptor::default()
    })
}

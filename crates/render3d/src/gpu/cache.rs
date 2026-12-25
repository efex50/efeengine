//! Geometry, textures and materials on the device, keyed by identity and revision, within the
//! frame's GPU budget. What has left the snapshot is dropped; what is merely unused is dropped,
//! oldest first, only when room is needed.

use std::collections::{BTreeMap, HashMap};

use efeengine_core::bytemuck;
use efeengine_core::wgpu::{self, util::DeviceExt};

use crate::contract::{
    AssetSnapshot, Geometry, GeometryKey, MaterialAsset, MaterialGpu, MaterialKey, RenderError, Sampler, TexFilter, TextureRef, Wrap,
};

pub(super) struct GpuGeometry {
    pub(super) vertices: wgpu::Buffer,
    pub(super) indices: wgpu::Buffer,
    pub(super) index_count: u32,
    bytes: u64,
    used: u64,
}

/// The same pixels read as colour and as data are two textures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct TextureKey {
    model: u32,
    revision: u64,
    image: u32,
    srgb: bool,
}

struct GpuTexture {
    view: wgpu::TextureView,
    bytes: u64,
    used: u64,
}

struct GpuMaterial {
    group: wgpu::BindGroup,
    textures: [Option<TextureKey>; 3],
    used: u64,
}

/// What is resident now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Residency {
    pub geometries: usize,
    pub textures: usize,
    pub materials: usize,
    /// Geometry and texture bytes, what the budget counts.
    pub bytes: u64,
    pub pipelines: usize,
    /// Depth targets.
    pub targets: usize,
    pub instance_capacity: u64,
}

pub(super) struct Cache {
    geometries: BTreeMap<GeometryKey, GpuGeometry>,
    textures: BTreeMap<TextureKey, GpuTexture>,
    materials: BTreeMap<MaterialKey, GpuMaterial>,
    samplers: HashMap<Sampler, wgpu::Sampler>,
    white_srgb: wgpu::TextureView,
    white: wgpu::TextureView,
    flat_normal: wgpu::TextureView,
    bytes: u64,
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
            samplers: HashMap::new(),
            white_srgb: pixel(wgpu::TextureFormat::Rgba8UnormSrgb, [255; 4]),
            white: pixel(wgpu::TextureFormat::Rgba8Unorm, [255; 4]),
            flat_normal: pixel(wgpu::TextureFormat::Rgba8Unorm, [128, 128, 255, 255]),
            bytes: 0,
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
        self.textures.retain(|k, t| keep(assets.model(k.model, k.revision).is_some(), t.bytes));
        self.materials.retain(|&k, _| assets.material(k).is_some());
    }

    /// Make room for `needed` more bytes.
    fn reserve(&mut self, what: &'static str, needed: u64) -> Result<(), RenderError> {
        while self.bytes.saturating_add(needed) > self.budget {
            let geometry = self.geometries.iter().filter(|(_, g)| g.used < self.now).min_by_key(|(_, g)| g.used);
            let geometry = geometry.map(|(&k, g)| (g.used, k));
            let texture = self.textures.iter().filter(|(_, t)| t.used < self.now).min_by_key(|(_, t)| t.used);
            let texture = texture.map(|(&k, t)| (t.used, k));
            match (geometry, texture) {
                (Some((g_used, g)), t) if t.is_none_or(|(t_used, _)| g_used <= t_used) => {
                    self.bytes -= self.geometries.remove(&g).map_or(0, |g| g.bytes);
                }
                (_, Some((_, t))) => {
                    self.bytes -= self.textures.remove(&t).map_or(0, |t| t.bytes);
                    // a bind group would keep the texture's memory alive
                    self.materials.retain(|_, m| !m.textures.contains(&Some(t)));
                }
                _ => {
                    return Err(RenderError::Budget { what, needed: self.bytes.saturating_add(needed), limit: self.budget });
                }
            }
        }
        Ok(())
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
        let largest = vertex_bytes.len().max(index_bytes.len()) as u64;
        if largest > device.limits().max_buffer_size {
            return Err(RenderError::Unsupported(format!("a geometry buffer of {largest} bytes")));
        }
        let bytes = (vertex_bytes.len() + index_bytes.len()) as u64;
        self.reserve("geometry", bytes)?;
        let buffer = |contents, usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("render3d geometry"), contents, usage })
        };
        let entry = GpuGeometry {
            vertices: buffer(vertex_bytes, wgpu::BufferUsages::VERTEX),
            indices: buffer(index_bytes, wgpu::BufferUsages::INDEX),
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

    pub(super) fn get_material(&self, key: MaterialKey) -> Option<&wgpu::BindGroup> {
        self.materials.get(&key).map(|m| &m.group)
    }

    fn texture(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, assets: &AssetSnapshot, key: TextureKey) -> Result<(), RenderError> {
        if let Some(had) = self.textures.get_mut(&key) {
            had.used = self.now;
            return Ok(());
        }
        let image = assets.model(key.model, key.revision).and_then(|m| m.model.images.get(key.image as usize));
        let Some(image) = image else {
            return Err(RenderError::Unsupported(format!("model {} has no image {}", key.model, key.image)));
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
        // a standalone material has no images
        let refs = if key.standalone { [None; 3] } else { [material.base_image, material.mr_image, material.normal_image] };
        let textures = [0, 1, 2].map(|slot| {
            refs[slot].map(|r: TextureRef| TextureKey { model: key.owner, revision: key.revision, image: r.image, srgb: slot == 0 })
        });
        for t in textures.into_iter().flatten() {
            self.texture(device, queue, assets, t)?;
        }
        let samplers = refs.map(|r| r.map(|r| r.sampler).unwrap_or_default());
        for s in samplers {
            self.samplers.entry(s).or_insert_with(|| sampler(device, s));
        }

        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("render3d material"),
            contents: bytemuck::bytes_of(&uniform_of(material, refs.map(|r| r.is_some()))),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        self.uploaded += size_of::<MaterialGpu>() as u64;
        let fallbacks = [&self.white_srgb, &self.white, &self.flat_normal];
        let mut entries = vec![wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() }];
        for slot in 0..3 {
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
        | flag(m.double_sided, MaterialGpu::FLAG_DOUBLE_SIDED);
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

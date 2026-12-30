//! The types the importer, the asset store, preparation and the GPU renderer share. They depend
//! on [`components`](crate::components) only.
//!
//! Frozen interface: the GPU layouts were probed on every backend (design section 14), and
//! several parts of the crate are written against the rest. Change it in one place, deliberately.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use efeengine_core::bytemuck::{Pod, Zeroable};
use efeengine_core::glam::{Mat4, Vec3};
use efeengine_core::hecs::Entity;
use efeengine_core::render::Image;
use efeengine_core::wgpu;

use crate::components::{MaterialHandle, ShadowConfig};

pub use efeengine_shaders::{BlendMode, LightGpu, MAX_LIGHTS, Mat4Cols, MaterialGpu, ViewGpu};

/// The depth attachment format, supported on every target (design section 14).
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

mod animation;
pub use animation::{
    AnimationLayer, AnimationLayers, BoneMask, Channel, ChannelValues, Clip, Interpolation, JointGpu, MAX_ANIM_LAYERS, MAX_JOINTS,
    MAX_MASK_NODES, PALETTE_ALIGN, Palette, Pose, Poses, Rig, Skin, SkinData, SkinVertex, SkinnedPart, Target, Trs,
};
mod effects;
pub use crate::lines::DebugLineVertex;
pub use effects::{
    BillboardMode, DecalInstanceGpu, DecalPassGpu, ExtractedDecal, ExtractedEmitter, MAX_PARTICLES_PER_FRAME, ParticleEmitter,
    ParticleInstanceGpu, ParticleSnapshot, PreparedDecalDraw, PreparedParticleDraw, PreparedViewmodel, TransparentDraw, ViewmodelDepth,
    ViewmodelSettings,
};
mod environment;
pub use environment::{
    BRDF_LUT_SIZE, CASTER_ALIGN, CascadeGpu, CasterGpu, Cubemap, CubemapHandle, ENV_PREFILTER_BYTES, ENV_PREFILTER_MIPS,
    ENV_PREFILTER_SIZE, EnvGpu, EnvironmentLight, MAX_CASCADES, MAX_CASTER_SLOTS, MAX_SHADOW_POINT_LIGHTS, NO_LIGHT, PointShadowGpu,
    PreparedShadow, PublishedCubemap, ShadowGpu, ShadowSettings, Sky, SkyGpu,
};
#[cfg(feature = "pbr")]
pub(crate) use environment::{face_direction, linear_to_srgb_u8, srgb_to_linear_lut};
mod limits;
pub use limits::ImportLimits;

// ---- CPU assets ----

/// One vertex; 48 bytes, shader locations 0 to 3.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    /// xyz: the tangent (+U); w: handedness, `bitangent = cross(normal, tangent) * w`, which
    /// points towards -V (up in the image). All zero when the model has no tangents.
    pub tangent: [f32; 4],
}

/// A model: geometry, its placement in a node tree, and materials. Immutable once published.
/// All indices are into this model's own vectors and are in range (the importer checks them).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelAsset {
    pub geometries: Vec<Geometry>,
    /// A node's parent comes before it.
    pub nodes: Vec<ModelNode>,
    /// Optional node names indexed by node index (empty if unnamed).
    pub node_names: Vec<String>,
    /// What is drawn: one per node and primitive of its mesh.
    pub parts: Vec<ModelPart>,
    pub materials: Vec<MaterialAsset>,
    pub images: Vec<Arc<Image>>,
    /// Skins and clips; empty for a static model.
    pub rig: Rig,
}

/// One indexed triangle list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Geometry {
    pub vertices: Vec<Vertex>,
    /// Triples, counter-clockwise from the front; local to `vertices`.
    pub indices: Vec<u32>,
    /// Of the bind pose.
    pub bounds: Sphere,
    /// The joints and weights of each vertex, or empty.
    pub skin: Vec<SkinVertex>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sphere {
    pub center: [f32; 3],
    pub radius: f32,
}

impl Sphere {
    /// Around the centre of the bounding box. Not the smallest sphere.
    pub fn of(vertices: &[Vertex]) -> Sphere {
        if vertices.is_empty() {
            return Sphere::default();
        }
        let points = || vertices.iter().map(|v| Vec3::from_array(v.position));
        let (min, max) = points().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), p| (lo.min(p), hi.max(p)));
        let center = (min + max) * 0.5;
        Sphere { center: center.to_array(), radius: points().map(|p| p.distance(center)).fold(0.0, f32::max) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelNode {
    pub parent: Option<u32>,
    pub local: Mat4Cols,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelPart {
    pub node: u32,
    pub geometry: u32,
    pub material: u32,
}

/// Metallic-roughness (or unlit) material. The default is glTF's default material.
///
/// In a [`ModelAsset`], a material with a `normal` map is only used by geometries that have
/// tangents (generated automatically when UVs and normals are available; otherwise the map is
/// dropped with a warning).
#[derive(Clone, Debug, PartialEq)]
pub struct MaterialAsset {
    pub base_color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    pub normal_scale: f32,
    /// sRGB.
    pub base_image: Option<TextureRef>,
    /// Linear; roughness in green, metallic in blue.
    pub mr_image: Option<TextureRef>,
    /// Linear tangent-space normals.
    pub normal_image: Option<TextureRef>,
    pub unlit: bool,
    pub double_sided: bool,
    /// `Some`: alpha-tested (glTF `MASK`); `None`: not alpha-tested.
    pub alpha_cutoff: Option<f32>,
    /// Blend mode (`Opaque` by default; `Alpha` or `Additive` draw back-to-front without writing depth).
    pub blend: BlendMode,
}

impl Default for MaterialAsset {
    fn default() -> Self {
        Self {
            base_color: [1.0; 4],
            metallic: 1.0,
            roughness: 1.0,
            normal_scale: 1.0,
            base_image: None,
            mr_image: None,
            normal_image: None,
            unlit: false,
            double_sided: false,
            alpha_cutoff: None,
            blend: BlendMode::Opaque,
        }
    }
}

/// An image of the model and how to sample it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextureRef {
    /// Index into [`ModelAsset::images`].
    pub image: u32,
    pub sampler: Sampler,
}

/// The default is glTF's: repeat and linear.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Sampler {
    pub wrap_u: Wrap,
    pub wrap_v: Wrap,
    pub mag: TexFilter,
    pub min: TexFilter,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Wrap {
    #[default]
    Repeat,
    Clamp,
    Mirror,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TexFilter {
    #[default]
    Linear,
    Nearest,
}

// ---- published assets ----

/// A model as the asset store publishes it.
#[derive(Clone, Debug)]
pub struct PublishedModel {
    pub revision: u64,
    pub model: ModelAsset,
    /// Node -> model space, one per node.
    pub node_globals: Vec<Mat4Cols>,
    pub skin: SkinData,
}

impl PublishedModel {
    pub fn new(revision: u64, model: ModelAsset) -> Self {
        let mut node_globals: Vec<Mat4Cols> = Vec::with_capacity(model.nodes.len());
        for node in &model.nodes {
            let local = Mat4::from_cols_array_2d(&node.local);
            let global = match node.parent.and_then(|p| node_globals.get(p as usize)) {
                Some(parent) => Mat4::from_cols_array_2d(parent) * local,
                None => local,
            };
            node_globals.push(global.to_cols_array_2d());
        }
        let skin = SkinData::new(&model);
        Self { revision, model, node_globals, skin }
    }
}

/// A standalone material as published, with optional owned images.
#[derive(Clone, Debug, PartialEq)]
pub struct PublishedMaterial {
    pub revision: u64,
    pub material: MaterialAsset,
    /// Optional images referenced by `material`'s texture slots.
    pub images: Vec<Arc<Image>>,
}

/// Everything ready to draw at one moment, keyed by handle id. Shared by all windows of a frame.
#[derive(Clone, Debug, Default)]
pub struct AssetSnapshot {
    /// By `MeshHandle::id`.
    pub models: BTreeMap<u32, Arc<PublishedModel>>,
    /// By `MaterialHandle::id`.
    pub materials: BTreeMap<u32, Arc<PublishedMaterial>>,
    /// By `CubemapHandle::id`.
    pub cubemaps: BTreeMap<u32, Arc<PublishedCubemap>>,
}

impl AssetSnapshot {
    /// The model of a handle at exactly `revision`.
    pub fn model(&self, handle: u32, revision: u64) -> Option<&PublishedModel> {
        self.models.get(&handle).filter(|m| m.revision == revision).map(Arc::as_ref)
    }

    pub fn geometry(&self, key: GeometryKey) -> Option<&Geometry> {
        self.model(key.model, key.revision)?.model.geometries.get(key.geometry as usize)
    }

    /// A model's image indices are into `model(key.owner, key.revision)`; a standalone material's
    /// into `materials[key.owner].images`.
    pub fn material(&self, key: MaterialKey) -> Option<&MaterialAsset> {
        if key.standalone {
            self.materials.get(&key.owner).filter(|m| m.revision == key.revision).map(|m| &m.material)
        } else {
            self.model(key.owner, key.revision)?.model.materials.get(key.material as usize)
        }
    }

    /// Images owned by `key`'s model or standalone material.
    pub fn material_images(&self, key: MaterialKey) -> Option<&[Arc<Image>]> {
        if key.standalone {
            self.materials.get(&key.owner).filter(|m| m.revision == key.revision).map(|m| m.images.as_slice())
        } else {
            self.model(key.owner, key.revision).map(|m| m.model.images.as_slice())
        }
    }
}

// ---- GPU layouts (design section 5) ----

/// Per-instance vertex buffer entry, shader locations 4 to 10. 112 bytes.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct InstanceGpu {
    pub model: Mat4Cols,
    /// Columns of the inverse transpose of the model's linear part. `normal[0][3]` is the sign of
    /// the model determinant (+1 or -1), the other w lanes are 0.
    pub normal: [[f32; 4]; 3],
}

// ---- prepared frame ----

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PassKind {
    #[default]
    Color,
    /// Depth only, from the light.
    Shadow,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Shading {
    #[default]
    Unlit,
    Pbr,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AlphaMode {
    #[default]
    Opaque,
    Mask,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CullMode {
    #[default]
    Back,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum VertexKind {
    #[default]
    Static,
    /// A second vertex stream of [`SkinVertex`] and a joint palette.
    Skinned,
}

/// The part of a pipeline that preparation decides, independent of device and target.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DrawKey {
    pub shading: Shading,
    pub alpha: AlphaMode,
    pub blend: BlendMode,
    pub cull: CullMode,
    /// The transform has a negative determinant: the winding is reversed.
    pub mirrored: bool,
    pub vertex: VertexKind,
}

impl DrawKey {
    /// The pipeline that draws this into a target.
    pub fn pipeline(self, color: wgpu::TextureFormat, depth: wgpu::TextureFormat, samples: u32, pass: PassKind) -> PipelineKey {
        let DrawKey { shading, alpha, blend, cull, mirrored, vertex } = self;
        PipelineKey { color, depth, samples, pass, shading, alpha, blend, cull, mirrored, vertex, shadows: false }
    }
}

/// The pipeline cache key.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct PipelineKey {
    pub color: wgpu::TextureFormat,
    pub depth: wgpu::TextureFormat,
    pub samples: u32,
    pub pass: PassKind,
    pub shading: Shading,
    pub alpha: AlphaMode,
    pub blend: BlendMode,
    pub cull: CullMode,
    pub mirrored: bool,
    pub vertex: VertexKind,
    /// The surface uses group 2 (shadow receiving and/or environment lighting).
    pub shadows: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GeometryKey {
    /// `MeshHandle::id`.
    pub model: u32,
    pub revision: u64,
    pub geometry: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MaterialKey {
    /// `MeshHandle::id`, or `MaterialHandle::id` when `standalone`.
    pub owner: u32,
    pub revision: u64,
    /// Index in the model's materials; 0 when `standalone`.
    pub material: u32,
    pub standalone: bool,
}

/// One instanced indexed draw.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Batch {
    pub pipeline: DrawKey,
    pub geometry: GeometryKey,
    pub material: MaterialKey,
    /// Into [`PreparedView::instances`]. Becomes a byte offset when the instance buffer is bound;
    /// never a base instance of the draw call (GL has none).
    pub first_instance: u32,
    pub instance_count: u32,
    pub index_count: u32,
    /// First joint of the palette in [`Poses::joints`]; 0 for [`VertexKind::Static`].
    pub joints: u32,
}

/// One view ready to upload and draw.
#[derive(Clone, Debug, Default)]
pub struct PreparedView {
    pub uniform: ViewGpu,
    pub instances: Vec<InstanceGpu>,
    /// Opaque and alpha-masked batches, in state-sorted draw order.
    pub batches: Vec<Batch>,
    /// Alpha and additive mesh batches, sorted back-to-front by view depth.
    pub transparent_batches: Vec<Batch>,
    /// GPU instances for particle emitters in this view.
    pub particle_instances: Vec<ParticleInstanceGpu>,
    /// Instanced particle draw runs referencing `particle_instances`.
    pub particle_draws: Vec<PreparedParticleDraw>,
    /// Interleaved back-to-front order of `transparent_batches` and `particle_draws`.
    pub transparent_order: Vec<TransparentDraw>,
    /// Projected box decal instances, sorted by `(layer, entity_id)`.
    pub decal_instances: Vec<DecalInstanceGpu>,
    /// Batched decal draws referencing `decal_instances`.
    pub decal_draws: Vec<PreparedDecalDraw>,
    /// Camera matrices for the decal pass (`None` when `decal_draws` is empty).
    pub decal_pass: Option<DecalPassGpu>,
    /// Prepared viewmodel / overlay layer draws (`None` when no viewmodel meshes or particles draw).
    pub viewmodel: Option<PreparedViewmodel>,
    pub stats: Render3DStats,
    /// `None`: nothing casts, and nothing of the shadow path runs.
    pub shadow: Option<PreparedShadow>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Render3DStats {
    pub submitted_parts: u32,
    pub culled_parts: u32,
    /// Parts skipped because their transform is flattened or not finite.
    pub degenerate_parts: u32,
    /// Entities skipped because their model is not ready, plus material overrides that are not.
    pub missing_assets: u32,
    pub instances: u32,
    pub draw_calls: u32,
    pub selected_lights: u32,
    pub dropped_lights: u32,
    pub uploaded_bytes: u64,
    /// Of the shadow pass, not counted in `instances` and `draw_calls`.
    pub shadow_instances: u32,
    pub shadow_draw_calls: u32,
}

// ---- the frame payload ----

/// An enabled, visible light as extracted, in world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExtractedLight {
    pub entity: Entity,
    pub color: [f32; 3],
    pub intensity: f32,
    pub kind: LightKind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LightKind {
    /// `direction` is where the light goes, normalised.
    Directional {
        direction: [f32; 3],
    },
    Point {
        position: [f32; 3],
        range: f32,
    },
}

/// The settings a frame carries.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameSettings {
    /// Linear RGB radiance added to every lit surface's diffuse term.
    pub ambient: [f32; 3],
    pub exposure: f32,
    /// Cap on the instance data of one view.
    pub max_instance_bytes: u64,
    /// Cap on resident geometry and textures.
    pub max_gpu_bytes: u64,
    pub shadows: ShadowSettings,
    pub sky: Sky,
    /// Opt-in image-based lighting for PBR materials (defaults to [`EnvironmentLight::Off`]).
    pub environment: EnvironmentLight,
    /// First-person viewmodel / overlay layer settings.
    pub viewmodel: ViewmodelSettings,
}

impl Default for FrameSettings {
    fn default() -> Self {
        Self {
            ambient: [0.03; 3],
            exposure: 1.0,
            max_instance_bytes: 64 << 20,
            max_gpu_bytes: 512 << 20,
            shadows: ShadowSettings::default(),
            sky: Sky::None,
            environment: EnvironmentLight::Off,
            viewmodel: ViewmodelSettings::default(),
        }
    }
}

/// The payload of `Frame3D.data`: what drawing needs beyond the camera and the mesh list.
#[derive(Debug, Default)]
pub struct Scene3DFrame {
    /// `Time::frame` of the extraction.
    pub frame: u64,
    pub assets: Arc<AssetSnapshot>,
    /// Entities with a non-zero `MaterialHandle`, sorted by entity id.
    pub overrides: Vec<(Entity, MaterialHandle)>,
    /// Sorted by entity id.
    pub lights: Vec<ExtractedLight>,
    pub settings: FrameSettings,
    /// Ids of the open windows (0 included), to drop the resources of closed ones.
    pub live_windows: Vec<u32>,
    /// The directional light that casts, one of `lights`.
    pub shadow_light: Option<Entity>,
    /// Point lights with an enabled [`ShadowLight`](crate::components::ShadowLight), sorted by entity id.
    pub point_shadow_lights: Vec<Entity>,
    /// Per-light [`ShadowConfig`] overrides, sorted by entity id.
    pub shadow_configs: Vec<(Entity, ShadowConfig)>,
    /// Entities that cast no shadow, sorted by entity id.
    pub non_casters: Vec<Entity>,
    /// Entities with an explicit enabled [`ShadowCaster`](crate::components::ShadowCaster), sorted by entity id.
    pub explicit_casters: Vec<Entity>,
    /// Entities assigned to [`RenderLayer::VIEWMODEL`](crate::components::RenderLayer::VIEWMODEL), sorted by entity id.
    pub viewmodels: Vec<Entity>,
    /// Of the drawn entities whose model has a skin, or is being animated.
    pub poses: Poses,
    /// Entities with a [`Billboard`](crate::components::Billboard) component, sorted by entity id.
    pub billboards: Vec<(Entity, u32)>,
    /// Flattened pool of live particle snapshots referenced by `particle_emitters`.
    pub particle_pool: Vec<ParticleSnapshot>,
    /// Visible particle emitters, sorted by entity id.
    pub particle_emitters: Vec<ExtractedEmitter>,
    /// Enabled, visible projected box decals, sorted by `(layer, entity_id)`.
    pub decals: Vec<ExtractedDecal>,
    /// Immediate-mode debug line vertices (two per segment, linear RGBA).
    pub debug_lines: Vec<DebugLineVertex>,
    /// Whether `debug_lines` ignore the scene depth buffer (`CompareFunction::Always`).
    pub debug_lines_on_top: bool,
    /// The active custom materials and effects.
    #[cfg(feature = "shader-registry")]
    pub shaders: Arc<crate::shader::ShaderFrame>,
}

// ---- errors ----

/// The element of a glTF file a problem is about.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Location {
    #[default]
    File,
    Node(u32),
    Primitive {
        mesh: u32,
        primitive: u32,
    },
    Accessor(u32),
    BufferView(u32),
    Image(u32),
    Material(u32),
    Sampler(u32),
    Skin(u32),
    Animation(u32),
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Location::File => f.write_str("file"),
            Location::Node(i) => write!(f, "node {i}"),
            Location::Primitive { mesh, primitive } => write!(f, "mesh {mesh} primitive {primitive}"),
            Location::Accessor(i) => write!(f, "accessor {i}"),
            Location::BufferView(i) => write!(f, "buffer view {i}"),
            Location::Image(i) => write!(f, "image {i}"),
            Location::Material(i) => write!(f, "material {i}"),
            Location::Sampler(i) => write!(f, "sampler {i}"),
            Location::Skin(i) => write!(f, "skin {i}"),
            Location::Animation(i) => write!(f, "animation {i}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ImportErrorKind {
    #[error("bad GLB container: {0}")]
    Container(&'static str),
    #[error("bad JSON: {0}")]
    Json(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("{what} is {value}, the limit is {limit}")]
    Limit { what: &'static str, value: u64, limit: u64 },
    #[error("{0}")]
    Invalid(String),
    #[error("bad image: {0}")]
    Image(String),
    #[error("out of memory")]
    OutOfMemory,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{at}: {kind}")]
pub struct ImportError {
    pub at: Location,
    pub kind: ImportErrorKind,
}

impl ImportError {
    pub fn new(at: Location, kind: ImportErrorKind) -> Self {
        Self { at, kind }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportWarningKind {
    /// A normal map on geometry without usable UVs or tangents: the material is drawn without it.
    MissingTangents,
    /// A mipmapped sampler filter is used without mipmaps.
    MipmapsIgnored,
    /// Normals were absent and have been computed.
    GeneratedNormals,
    /// Something this renderer does not draw: an animation, an emissive map, a second UV set.
    Ignored(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportWarning {
    pub at: Location,
    pub kind: ImportWarningKind,
}

#[derive(Clone, Debug)]
pub struct ImportedModel {
    pub model: ModelAsset,
    pub warnings: Vec<ImportWarning>,
}

/// Why an asset operation failed.
#[derive(Debug, thiserror::Error)]
pub enum AssetError {
    #[error("{}: {error}", key.as_deref().unwrap_or("embedded model"))]
    Import { key: Option<String>, error: ImportError },
    #[error("{key}: {message}")]
    Storage { key: String, message: String },
    #[error("no asset has the id {0}")]
    UnknownHandle(u32),
    #[error("the asset store would hold {needed} bytes, its budget is {limit}")]
    Budget { needed: u64, limit: u64 },
    #[error("all asset ids are used up")]
    HandlesExhausted,
    #[error("invalid material: {0}")]
    InvalidMaterial(&'static str),
    #[error("invalid cube map: {0}")]
    InvalidCubemap(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PrepareError {
    #[error("the view needs {needed} bytes of instance data, the limit is {limit}")]
    InstanceBudget { needed: u64, limit: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RenderError {
    #[error("{what} needs {needed} bytes of GPU memory, the budget is {limit}")]
    Budget { what: &'static str, needed: u64, limit: u64 },
    #[error("unsupported: {0}")]
    Unsupported(String),
}

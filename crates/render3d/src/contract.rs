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

use crate::components::MaterialHandle;

/// A column-major 4x4 matrix, `m[column][row]`: the layout of a WGSL `mat4x4<f32>`.
pub type Mat4Cols = [[f32; 4]; 4];

/// Lights per view, directional and point together.
pub const MAX_LIGHTS: usize = 16;

/// The depth attachment format, supported on every target (design section 14).
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

mod environment;
pub use environment::{Cubemap, CubemapHandle, PreparedShadow, PublishedCubemap, ShadowGpu, ShadowSettings, Sky, SkyGpu};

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
    /// What is drawn: one per node and primitive of its mesh.
    pub parts: Vec<ModelPart>,
    pub materials: Vec<MaterialAsset>,
    pub images: Vec<Arc<Image>>,
}

/// One indexed triangle list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Geometry {
    pub vertices: Vec<Vertex>,
    /// Triples, counter-clockwise from the front; local to `vertices`.
    pub indices: Vec<u32>,
    pub bounds: Sphere,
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
/// tangents (the importer drops the map otherwise, with a warning).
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
    /// `Some`: alpha-tested (glTF `MASK`); `None`: opaque.
    pub alpha_cutoff: Option<f32>,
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
        Self { revision, model, node_globals }
    }
}

/// A standalone material (no images) as published.
#[derive(Clone, Debug, PartialEq)]
pub struct PublishedMaterial {
    pub revision: u64,
    pub material: MaterialAsset,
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

    /// A standalone material has no images; a model's image indices are into
    /// `model(key.owner, key.revision)`.
    pub fn material(&self, key: MaterialKey) -> Option<&MaterialAsset> {
        if key.standalone {
            self.materials.get(&key.owner).filter(|m| m.revision == key.revision).map(|m| &m.material)
        } else {
            self.model(key.owner, key.revision)?.model.materials.get(key.material as usize)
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

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct LightGpu {
    /// xyz: world position (point lights), w: 0 directional, 1 point.
    pub position_kind: [f32; 4],
    /// xyz: emission direction (directional lights), w: range (point lights).
    pub direction_range: [f32; 4],
    /// rgb and intensity.
    pub color_intensity: [f32; 4],
}

/// Group 0, binding 0. 960 bytes.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct ViewGpu {
    pub view_projection: Mat4Cols,
    pub view: Mat4Cols,
    /// xyz: world position of the eye, w: exposure.
    pub eye_exposure: [f32; 4],
    /// rgb: ambient radiance, w: 0.
    pub ambient: [f32; 4],
    /// x: number of lights, the rest 0.
    pub counts: [u32; 4],
    pub lights: [LightGpu; MAX_LIGHTS],
    /// rgb: what metals reflect of the sky, w: 1 if there is a sky (else they reflect `ambient`).
    pub sky: [f32; 4],
}

/// Group 1, binding 0. 48 bytes.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct MaterialGpu {
    pub base_color: [f32; 4],
    /// metallic, roughness, normal scale, alpha cutoff.
    pub factors: [f32; 4],
    /// x: the `FLAG_*` bits, the rest 0.
    pub flags: [u32; 4],
}

impl MaterialGpu {
    pub const FLAG_UNLIT: u32 = 1;
    pub const FLAG_MASK: u32 = 2;
    pub const FLAG_BASE_TEXTURE: u32 = 4;
    pub const FLAG_MR_TEXTURE: u32 = 8;
    pub const FLAG_NORMAL_TEXTURE: u32 = 16;
    pub const FLAG_DOUBLE_SIDED: u32 = 32;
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
}

/// The part of a pipeline that preparation decides, independent of device and target.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DrawKey {
    pub shading: Shading,
    pub alpha: AlphaMode,
    pub cull: CullMode,
    /// The transform has a negative determinant: the winding is reversed.
    pub mirrored: bool,
    pub vertex: VertexKind,
}

impl DrawKey {
    /// The pipeline that draws this into a target.
    pub fn pipeline(self, color: wgpu::TextureFormat, depth: wgpu::TextureFormat, samples: u32, pass: PassKind) -> PipelineKey {
        let DrawKey { shading, alpha, cull, mirrored, vertex } = self;
        PipelineKey { color, depth, samples, pass, shading, alpha, cull, mirrored, vertex, shadows: false }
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
    pub cull: CullMode,
    pub mirrored: bool,
    pub vertex: VertexKind,
    /// The surface receives the shadow map (group 2).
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
}

/// One view ready to upload and draw.
#[derive(Clone, Debug, Default)]
pub struct PreparedView {
    pub uniform: ViewGpu,
    pub instances: Vec<InstanceGpu>,
    /// In draw order.
    pub batches: Vec<Batch>,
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
    /// Entities that cast no shadow, sorted by entity id.
    pub non_casters: Vec<Entity>,
}

// ---- import limits ----

/// What one imported model may use. Both presets get the same validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImportLimits {
    pub glb_bytes: usize,
    pub json_bytes: usize,
    /// Nesting of arrays and objects.
    pub json_depth: u32,
    pub nodes: u32,
    pub node_depth: u32,
    /// Primitives over all meshes.
    pub primitives: u32,
    /// [`ModelAsset::parts`] after instancing meshes over nodes.
    pub parts: u32,
    pub accessors: u32,
    pub buffer_views: u32,
    /// Over all geometries.
    pub vertices: u32,
    pub indices: u32,
    pub materials: u32,
    pub images: u32,
    /// Width and height of an image.
    pub image_dimension: u32,
    /// Decoded RGBA over all images.
    pub decoded_image_bytes: u64,
    /// Everything the decoded model keeps in memory.
    pub model_bytes: u64,
    pub concurrent_imports: u32,
}

impl ImportLimits {
    /// For input from outside the game: mods, files a player opens (design section 9).
    pub const fn untrusted() -> Self {
        Self {
            glb_bytes: 16 << 20,
            json_bytes: 1 << 20,
            json_depth: 64,
            nodes: 2048,
            node_depth: 64,
            primitives: 1024,
            parts: 4096,
            accessors: 4096,
            buffer_views: 4096,
            vertices: 500_000,
            indices: 1_500_000,
            materials: 256,
            images: 32,
            image_dimension: 2048,
            decoded_image_bytes: 32 << 20,
            model_bytes: 64 << 20,
            concurrent_imports: 2,
        }
    }

    /// For content the game ships or embeds (design section 0).
    pub const fn trusted() -> Self {
        Self {
            glb_bytes: 256 << 20,
            json_bytes: 16 << 20,
            json_depth: 64,
            nodes: 65_536,
            node_depth: 256,
            primitives: 16_384,
            parts: 65_536,
            accessors: 65_536,
            buffer_views: 65_536,
            vertices: 8_000_000,
            indices: 24_000_000,
            materials: 4096,
            images: 512,
            image_dimension: 8192,
            decoded_image_bytes: 512 << 20,
            model_bytes: 768 << 20,
            concurrent_imports: 2,
        }
    }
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
    #[error("not implemented: {0}")]
    NotImplemented(&'static str),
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
    /// A normal map on geometry without tangents: the material is drawn without it.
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
    #[error("not implemented: {0}")]
    NotImplemented(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PrepareError {
    #[error("the view needs {needed} bytes of instance data, the limit is {limit}")]
    InstanceBudget { needed: u64, limit: u64 },
    #[error("not implemented: {0}")]
    NotImplemented(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RenderError {
    #[error("{what} needs {needed} bytes of GPU memory, the budget is {limit}")]
    Budget { what: &'static str, needed: u64, limit: u64 },
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("not implemented: {0}")]
    NotImplemented(&'static str),
}

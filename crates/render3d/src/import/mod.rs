//! GLB bytes -> [`ImportedModel`]. No files, no URIs, no GPU.
//!
//! The order is preflight (`limits`, `check`), then `gltf`'s typed document over the checked and
//! cut down JSON, then decoding. [`ImportJob`] does it in steps, so that a build without worker
//! threads can spread one import over several frames.

// every index into input-derived data goes through `get`
#![cfg_attr(not(test), deny(clippy::indexing_slicing))]

mod accessors;
mod check;
mod images;
mod limits;
mod materials;
mod model;
mod nodes;
mod rig;
mod tangents;

pub use model::validate_model;
pub use tangents::generate_tangents;

use std::ops::Range;
use std::sync::Arc;

use efeengine_core::render::Image;

use self::accessors::Decoded;
use self::check::{Plan, Warnings};
use self::images::ImagePlan;
use self::limits::{Result, invalid};
use crate::contract::{
    Geometry, ImportError, ImportErrorKind, ImportLimits, ImportWarningKind, ImportedModel, Location, MaterialAsset, ModelAsset, ModelNode,
    ModelPart, Rig, SkinVertex, Vertex,
};

/// Validate and decode one binary glTF 2.0 file. Safe on hostile input: everything is checked
/// against `limits` and the file's own bounds before the `gltf` crate sees it.
pub fn import_glb(bytes: &[u8], limits: &ImportLimits) -> Result<ImportedModel> {
    let mut job = ImportJob::new(bytes, *limits);
    loop {
        if let Some(model) = job.step()? {
            return Ok(model);
        }
    }
}

/// An import in progress. Each [`step`](Self::step) is the preflight and parse, one primitive, the
/// materials, an image's chunks, or a band of its rows.
pub(crate) struct ImportJob<B> {
    bytes: B,
    limits: ImportLimits,
    state: Option<State>,
}

struct State {
    document: gltf::Document,
    bin: Range<usize>,
    plan: Plan,
    node_names: Vec<String>,
    warnings: Warnings,
    decoded: Vec<Decoded>,
    assembled: Option<Assembled>,
}

/// Everything but the pixels.
struct Assembled {
    nodes: Vec<ModelNode>,
    node_names: Vec<String>,
    parts: Vec<ModelPart>,
    materials: Vec<MaterialAsset>,
    images: ImagePlan,
    decoded: Vec<Arc<Image>>,
    decoding: Option<images::Decoding>,
    rig: Rig,
}

/// What a decoded model keeps in memory: what [`ImportLimits::model_bytes`] and the asset store's
/// budget count.
pub(crate) fn model_bytes(model: &ModelAsset) -> u64 {
    let geometry: u64 = model.geometries.iter().map(geometry_size).sum();
    let images: u64 = model.images.iter().map(|i| i.rgba8().len() as u64).sum();
    let node_names: u64 = model.node_names.iter().fold(0u64, |sum, n| sum.saturating_add((size_of::<String>() + n.len()) as u64));
    geometry
        .saturating_add(images)
        .saturating_add(structure_bytes(model.nodes.len(), model.parts.len(), model.materials.len()))
        .saturating_add(node_names)
        .saturating_add(model.rig.bytes())
}

fn geometry_size(g: &Geometry) -> u64 {
    geometry_bytes(g.vertices.len(), g.indices.len()) + (g.skin.len() * size_of::<SkinVertex>()) as u64
}

fn geometry_bytes(vertices: usize, indices: usize) -> u64 {
    (vertices as u64).saturating_mul(size_of::<Vertex>() as u64).saturating_add((indices as u64).saturating_mul(4))
}

fn structure_bytes(nodes: usize, parts: usize, materials: usize) -> u64 {
    // each node also gets a global matrix when published
    let node = size_of::<ModelNode>() as u64 + 64;
    (nodes as u64)
        .saturating_mul(node)
        .saturating_add((parts as u64).saturating_mul(size_of::<ModelPart>() as u64))
        .saturating_add((materials as u64).saturating_mul(size_of::<MaterialAsset>() as u64))
}

impl<B: AsRef<[u8]>> ImportJob<B> {
    pub fn new(bytes: B, limits: ImportLimits) -> Self {
        Self { bytes, limits, state: None }
    }

    /// `Some` when done. Do not call again after that or after an error.
    pub fn step(&mut self) -> Result<Option<ImportedModel>> {
        let bytes = self.bytes.as_ref();
        let Some(state) = &mut self.state else {
            self.state = Some(open(bytes, &self.limits)?);
            return Ok(None);
        };
        let bin = bytes.get(state.bin.clone()).ok_or_else(|| invalid(Location::File, "outside the file"))?;
        if let Some(wanted) = state.plan.primitives.get(state.decoded.len()) {
            let decoded = accessors::geometry(&state.document, bin, wanted, &mut state.warnings)?;
            state.decoded.push(decoded);
            return Ok(None);
        }
        let Some(assembled) = &mut state.assembled else {
            state.assembled = Some(assemble(state, bin, &self.limits)?);
            return Ok(None);
        };
        if let Some(&next) = assembled.images.used.get(assembled.decoded.len()) {
            match &mut assembled.decoding {
                None => assembled.decoding = Some(images::open(&state.plan.images, bin, next)?),
                Some(decoding) => {
                    if let Some(image) = decoding.step(next)? {
                        assembled.decoded.push(image);
                        assembled.decoding = None;
                    }
                }
            }
            return Ok(None);
        }
        let geometries: Vec<Geometry> = state.decoded.drain(..).map(|d| d.geometry).collect();
        let model = ModelAsset {
            geometries,
            nodes: std::mem::take(&mut assembled.nodes),
            node_names: std::mem::take(&mut assembled.node_names),
            parts: std::mem::take(&mut assembled.parts),
            materials: std::mem::take(&mut assembled.materials),
            images: std::mem::take(&mut assembled.decoded),
            rig: std::mem::take(&mut assembled.rig),
        };
        Ok(Some(ImportedModel { model, warnings: std::mem::take(&mut state.warnings.list) }))
    }
}

fn open(bytes: &[u8], limits: &ImportLimits) -> Result<State> {
    let container = limits::container(bytes, limits)?;
    limits::json_depth(container.json, limits.json_depth)?;
    let json_error = |e: serde_json::Error| {
        let message: String = e.to_string().chars().take(200).collect();
        ImportError::new(Location::File, ImportErrorKind::Json(message))
    };
    let mut root: serde_json::Value = serde_json::from_slice(container.json).map_err(json_error)?;
    let mut warnings = Warnings::default();
    if container.unknown_chunks {
        warnings.ignored(Location::File, "unknown GLB chunk");
    }
    let plan = check::check(&mut root, container.bin.len(), limits, &mut warnings)?;
    let node_names = read_node_names(&root, &plan.nodes);
    limits::strip_extras(&mut root);
    let root: gltf::json::Root = serde_json::from_value(root).map_err(json_error)?;
    let document = gltf::Document::from_json(root).map_err(|e| {
        let message: String = e.to_string().chars().take(200).collect();
        invalid(Location::File, message)
    })?;
    Ok(State { document, bin: container.bin, plan, node_names, warnings, decoded: Vec::new(), assembled: None })
}

fn read_node_names(root: &serde_json::Value, planned: &[check::SceneNode]) -> Vec<String> {
    let Some(file_nodes) = root.get("nodes").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let mut names = Vec::with_capacity(planned.len());
    let mut any_named = false;
    for node in planned {
        let name: String = file_nodes
            .get(node.source)
            .and_then(|n| n.get("name"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .chars()
            .take(nodes::NAME_CHARS)
            .collect();
        any_named |= !name.is_empty();
        names.push(name);
    }
    if !any_named {
        names.clear();
    }
    names
}

/// Nodes, parts and materials, and which images are needed.
fn assemble(state: &mut State, bin: &[u8], limits: &ImportLimits) -> Result<Assembled> {
    let nodes = nodes::nodes(&state.document, &state.plan.nodes)?;
    let node_names = std::mem::take(&mut state.node_names);
    let mut materials = materials::materials(&state.document, &mut state.warnings)?;
    let geometry_materials = assign_materials(&mut materials, &mut state.decoded, &state.plan, &mut state.warnings)?;

    let mut parts = Vec::with_capacity(state.plan.parts);
    for (node, planned) in state.plan.nodes.iter().enumerate() {
        let Some(&(first, count)) = planned.mesh.and_then(|m| state.plan.meshes.get(m)) else { continue };
        for (geometry, &material) in geometry_materials.iter().enumerate().skip(first).take(count) {
            parts.push(ModelPart { node: node as u32, geometry: geometry as u32, material });
        }
    }

    let rig = rig::decode(&state.document, bin, &state.plan.rig, &state.plan.nodes)?;
    let geometry: u64 = state.decoded.iter().map(|d| geometry_size(&d.geometry)).sum();
    let names_bytes: u64 = node_names.iter().fold(0u64, |sum, n| sum.saturating_add((size_of::<String>() + n.len()) as u64));
    let other = geometry
        .saturating_add(structure_bytes(nodes.len(), parts.len(), materials.len()))
        .saturating_add(names_bytes)
        .saturating_add(rig.bytes());
    limits::limit(Location::File, "model bytes", other, limits.model_bytes)?;
    let images = images::plan(&mut materials, &state.plan.images, bin, limits, other, &mut state.warnings)?;
    Ok(Assembled { nodes, node_names, parts, materials, images, decoded: Vec::new(), decoding: None, rig })
}

/// The material of every geometry. Appends the default material if one is missing, computes
/// tangents for normal-mapped geometries that have UVs and normals but no explicit tangents, and
/// takes the normal map away from any geometry that still has no usable tangents (in place, or in
/// a copy when the material is also used with tangents).
fn assign_materials(materials: &mut Vec<MaterialAsset>, decoded: &mut [Decoded], plan: &Plan, warnings: &mut Warnings) -> Result<Vec<u32>> {
    let file = materials.len();
    if decoded.iter().any(|d| d.material.is_none()) {
        materials.push(MaterialAsset::default());
    }
    let mut out: Vec<usize> = decoded.iter().map(|d| d.material.unwrap_or(file)).collect();

    for ((d, &m), wanted) in decoded.iter_mut().zip(&out).zip(&plan.primitives) {
        if d.tangents || !d.uvs || materials.get(m).is_none_or(|mat| mat.normal_image.is_none()) {
            continue;
        }
        let at = Location::Primitive { mesh: wanted.mesh, primitive: wanted.index };
        d.tangents = tangents::try_generate_tangents(&mut d.geometry.vertices, &d.geometry.indices, at)?;
    }

    let has_tangents: Vec<bool> = decoded.iter().map(|d| d.tangents).collect();
    let locations: Vec<Location> = plan.primitives.iter().map(|p| Location::Primitive { mesh: p.mesh, primitive: p.index }).collect();
    strip_normal_maps(materials, &mut out, &has_tangents, &locations, warnings);
    Ok(out.into_iter().map(|m| m as u32).collect())
}

/// Remove the normal map from materials used by entries without tangents (copying the material
/// when another entry uses it with tangents) and emit [`ImportWarningKind::MissingTangents`].
fn strip_normal_maps(
    materials: &mut Vec<MaterialAsset>,
    uses: &mut [usize],
    has_tangents: &[bool],
    locations: &[Location],
    warnings: &mut Warnings,
) {
    let mut with_tangents = vec![false; materials.len()];
    for (&m, &tangents) in uses.iter().zip(has_tangents) {
        if let Some(t) = with_tangents.get_mut(m) {
            *t |= tangents;
        }
    }
    let mut copies: Vec<Option<usize>> = vec![None; materials.len()];
    for ((m, &tangents), &at) in uses.iter_mut().zip(has_tangents).zip(locations) {
        let original = *m;
        if tangents || materials.get(original).is_none_or(|m| m.normal_image.is_none()) {
            continue;
        }
        warnings.add(at, ImportWarningKind::MissingTangents);
        if with_tangents.get(original) == Some(&true)
            && let Some(copy) = copies.get_mut(original)
        {
            *m = *copy.get_or_insert_with(|| {
                let mut stripped = materials.get(original).cloned().unwrap_or_default();
                (stripped.normal_image, stripped.normal_scale) = (None, 1.0);
                materials.push(stripped);
                materials.len() - 1
            });
        }
    }
    // materials that no geometry with tangents uses lose the map themselves
    for (&m, &tangents) in uses.iter().zip(has_tangents) {
        if !tangents && let Some(material) = materials.get_mut(m) {
            (material.normal_image, material.normal_scale) = (None, 1.0);
        }
    }
}

//! Steps 3 to 7 of the preflight: every reference, bound and shape of the document, on the untyped
//! JSON. What passes is cut down to what is imported and only then given to `gltf`, which panics
//! on much of what is rejected here (design section 14, probe 6).

use std::collections::BTreeSet;
use std::ops::Range;

use serde_json::Value;

use super::limits::{Result, array, index, integer, invalid, limit, optional_index, required, unsupported};
use super::rig::{self, RigPlan};
use crate::contract::{ImportLimits, ImportWarning, ImportWarningKind, Location};

pub(super) const FLOAT: u64 = 5126;
pub(super) const UNSIGNED_BYTE: u64 = 5121;
pub(super) const UNSIGNED_SHORT: u64 = 5123;
const UNSIGNED_INT: u64 = 5125;

/// Warnings without repeats, however often the file gives the same reason.
#[derive(Default)]
pub(super) struct Warnings {
    pub list: Vec<ImportWarning>,
}

impl Warnings {
    pub fn add(&mut self, at: Location, kind: ImportWarningKind) {
        // Repeats of one kind come from the element being looked at, so the tail is enough.
        let repeated = self.list.iter().rev().take(16).any(|w| w.at == at && w.kind == kind);
        if !repeated {
            self.list.push(ImportWarning { at, kind });
        }
    }

    pub fn ignored(&mut self, at: Location, what: &'static str) {
        self.add(at, ImportWarningKind::Ignored(what));
    }
}

/// One primitive of a mesh that a node of the scene uses.
pub(super) struct Primitive {
    pub mesh: u32,
    pub index: u32,
    pub vertices: usize,
    pub indices: usize,
    /// Joints and weights, if a skinned node draws this.
    pub skin: Option<SkinAttributes>,
}

#[derive(Clone, Copy)]
pub(super) struct SkinAttributes {
    pub joints: Accessor,
    pub weights: Accessor,
    /// The fewest joints of any skin that draws the mesh.
    pub joint_count: usize,
}

pub(super) struct SceneNode {
    /// Index in the file.
    pub source: usize,
    /// Index in `Plan::nodes`, lower than this node's.
    pub parent: Option<u32>,
    pub mesh: Option<usize>,
    /// Index in the file.
    pub skin: Option<usize>,
}

pub(super) struct ImageSource {
    /// Within the BIN chunk.
    pub range: Range<usize>,
    pub png: bool,
}

/// What the decoder has to do; every index and size in it has been checked.
#[derive(Default)]
pub(super) struct Plan {
    /// The nodes of the scene, parents first.
    pub nodes: Vec<SceneNode>,
    /// In (mesh, primitive) order; one geometry each.
    pub primitives: Vec<Primitive>,
    /// The first of each mesh in `primitives`, and how many it has.
    pub meshes: Vec<(usize, usize)>,
    pub images: Vec<ImageSource>,
    pub parts: usize,
    pub rig: RigPlan,
}

struct View {
    offset: u64,
    length: u64,
    stride: Option<u64>,
}

#[derive(Clone, Copy)]
pub(super) struct Accessor {
    pub component: u64,
    pub components: u64,
    pub count: u64,
    pub normalized: bool,
    pub matrix: bool,
    /// Of the first element, in the BIN chunk.
    pub offset: u64,
    pub stride: u64,
}

pub(super) fn capped<'a>(root: &'a Value, key: &'static str, max: u32) -> Result<&'a [Value]> {
    let items = array(root, key, Location::File)?;
    limit(Location::File, key, items.len() as u64, u64::from(max))?;
    Ok(items)
}

pub(super) fn id(i: usize) -> u32 {
    // collection sizes are capped by `u32` limits before any index is made
    u32::try_from(i).unwrap_or(u32::MAX)
}

fn header(root: &Value, warnings: &mut Warnings) -> Result<()> {
    if !root.is_object() {
        return Err(invalid(Location::File, "the document is not an object"));
    }
    let version = root.get("asset").and_then(|a| a.get("version")).and_then(Value::as_str);
    if !version.is_some_and(|v| v.starts_with("2.")) {
        return Err(unsupported(Location::File, "asset version is not 2.x"));
    }
    let name = |v: &Value| v.as_str().map(str::to_owned).ok_or_else(|| invalid(Location::File, "extension name is not a string"));
    for e in array(root, "extensionsRequired", Location::File)? {
        let e = name(e)?;
        if e != "KHR_materials_unlit" {
            let e: String = e.chars().take(64).collect();
            return Err(unsupported(Location::File, format!("required extension {e}")));
        }
    }
    for e in array(root, "extensionsUsed", Location::File)? {
        if name(e)? != "KHR_materials_unlit" {
            warnings.ignored(Location::File, "extension");
        }
    }
    Ok(())
}

fn buffer_views(root: &Value, limits: &ImportLimits, bin_len: u64) -> Result<Vec<View>> {
    let buffers = capped(root, "buffers", u32::MAX)?;
    if buffers.len() > 1 {
        return Err(unsupported(Location::File, "more than one buffer"));
    }
    let mut buffer_len = 0;
    if let Some(buffer) = buffers.first() {
        if buffer.get("uri").is_some() {
            return Err(unsupported(Location::File, "external or data URI buffer"));
        }
        buffer_len = required(buffer, "byteLength", Location::File)?;
        if buffer_len > bin_len {
            return Err(invalid(Location::File, "the buffer is longer than the BIN chunk"));
        }
    }
    let mut views = Vec::new();
    for (i, view) in capped(root, "bufferViews", limits.buffer_views)?.iter().enumerate() {
        let at = Location::BufferView(id(i));
        if required(view, "buffer", at)? != 0 || buffers.is_empty() {
            return Err(invalid(at, "buffer index is out of range"));
        }
        let offset = integer(view, "byteOffset", at)?.unwrap_or(0);
        let length = required(view, "byteLength", at)?;
        if length == 0 || offset.checked_add(length).is_none_or(|end| end > buffer_len) {
            return Err(invalid(at, "outside the buffer"));
        }
        let stride = integer(view, "byteStride", at)?;
        if stride.is_some_and(|s| !(4..=252).contains(&s) || !s.is_multiple_of(4)) {
            return Err(invalid(at, "bad byteStride"));
        }
        views.push(View { offset, length, stride });
    }
    Ok(views)
}

fn accessors(root: &Value, limits: &ImportLimits, views: &[View]) -> Result<Vec<Accessor>> {
    let max_count = u64::from(limits.vertices.max(limits.indices));
    let mut out = Vec::new();
    for (i, a) in capped(root, "accessors", limits.accessors)?.iter().enumerate() {
        let at = Location::Accessor(id(i));
        if a.get("sparse").is_some() {
            return Err(unsupported(at, "sparse accessor"));
        }
        let view = optional_index(a, "bufferView", views.len(), at)?.and_then(|v| views.get(v));
        let view = view.ok_or_else(|| unsupported(at, "accessor without a buffer view"))?;
        let component = required(a, "componentType", at)?;
        let size: u64 = match component {
            5120 | UNSIGNED_BYTE => 1,
            5122 | UNSIGNED_SHORT => 2,
            UNSIGNED_INT | FLOAT => 4,
            _ => return Err(invalid(at, "unknown componentType")),
        };
        let kind = a.get("type").and_then(Value::as_str);
        let matrix = kind.is_some_and(|k| k.starts_with("MAT"));
        let components: u64 = match kind {
            Some("SCALAR") => 1,
            Some("VEC2") => 2,
            Some("VEC3") => 3,
            Some("VEC4" | "MAT2") => 4,
            Some("MAT3") => 9,
            Some("MAT4") => 16,
            _ => return Err(invalid(at, "unknown accessor type")),
        };
        let element = size.saturating_mul(components);
        let count = required(a, "count", at)?;
        let offset = integer(a, "byteOffset", at)?.unwrap_or(0);
        if count == 0 {
            return Err(invalid(at, "count is 0"));
        }
        limit(at, "accessor count", count, max_count)?;
        let stride = view.stride.unwrap_or(element);
        let aligned = offset.checked_add(view.offset).is_some_and(|o| o.is_multiple_of(size));
        if stride < element || !aligned {
            return Err(invalid(at, "bad stride or alignment"));
        }
        let end = stride.checked_mul(count - 1).and_then(|n| n.checked_add(offset)).and_then(|n| n.checked_add(element));
        if end.is_none_or(|end| end > view.length) {
            return Err(invalid(at, "outside its buffer view"));
        }
        let normalized = a.get("normalized").and_then(Value::as_bool).unwrap_or(false);
        let offset = offset.saturating_add(view.offset);
        out.push(Accessor { component, components, count, normalized, matrix, offset, stride });
    }
    Ok(out)
}

fn images(root: &Value, limits: &ImportLimits, views: &[View]) -> Result<Vec<ImageSource>> {
    let mut out = Vec::new();
    for (i, image) in capped(root, "images", limits.images)?.iter().enumerate() {
        let at = Location::Image(id(i));
        if image.get("uri").is_some() {
            return Err(unsupported(at, "external or data URI image"));
        }
        let png = match image.get("mimeType").and_then(Value::as_str) {
            Some("image/png") => true,
            Some("image/jpeg") => false,
            _ => return Err(unsupported(at, "image type other than image/png")),
        };
        let view = optional_index(image, "bufferView", views.len(), at)?.and_then(|v| views.get(v));
        let view = view.ok_or_else(|| invalid(at, "image without a buffer view"))?;
        if view.stride.is_some() {
            return Err(invalid(at, "image buffer view has a byteStride"));
        }
        let range =
            view.offset.checked_add(view.length).and_then(|end| Some(usize::try_from(view.offset).ok()?..usize::try_from(end).ok()?));
        out.push(ImageSource { range: range.ok_or_else(|| invalid(at, "outside the buffer"))?, png });
    }
    Ok(out)
}

/// Texture, sampler and material references; values are checked while decoding.
fn textures(root: &Value, limits: &ImportLimits, images: usize) -> Result<()> {
    // every material slot may have its own texture and sampler
    let max = limits.materials.saturating_mul(5);
    let samplers = capped(root, "samplers", max)?.len();
    let textures = capped(root, "textures", max)?;
    for texture in textures {
        let source = optional_index(texture, "source", images, Location::File)?;
        source.ok_or_else(|| unsupported(Location::File, "texture without an image source"))?;
        optional_index(texture, "sampler", samplers, Location::File)?;
    }
    for (i, material) in capped(root, "materials", limits.materials)?.iter().enumerate() {
        let at = Location::Material(id(i));
        let pbr = material.get("pbrMetallicRoughness");
        let slots = [
            pbr.and_then(|p| p.get("baseColorTexture")),
            pbr.and_then(|p| p.get("metallicRoughnessTexture")),
            material.get("normalTexture"),
            material.get("occlusionTexture"),
            material.get("emissiveTexture"),
        ];
        for slot in slots.into_iter().flatten() {
            required(slot, "index", at)?;
            optional_index(slot, "index", textures.len(), at)?;
        }
    }
    Ok(())
}

/// Checks one primitive and removes the attributes that are not imported.
fn primitive(
    p: &mut Value,
    at: Location,
    accessors: &[Accessor],
    materials: usize,
    skinned: bool,
    warnings: &mut Warnings,
) -> Result<Size> {
    if integer(p, "mode", at)?.unwrap_or(4) != 4 {
        return Err(unsupported(at, "primitive mode other than triangles"));
    }
    if p.get("targets").is_some() {
        return Err(unsupported(at, "morph targets"));
    }
    optional_index(p, "material", materials, at)?;
    let get = |v: &Value, what: &str| -> Result<(usize, &Accessor)> {
        let i = index(v, accessors.len(), what, at)?;
        Ok((i, accessors.get(i).ok_or_else(|| invalid(at, "accessor index is out of range"))?))
    };
    let indices = p.get("indices").map(|v| get(v, "indices")).transpose()?;
    let attributes = p.get_mut("attributes").and_then(Value::as_object_mut);
    let attributes = attributes.ok_or_else(|| invalid(at, "primitive without attributes"))?;

    let has_normal = attributes.contains_key("NORMAL");
    let mut vertices = None;
    let mut position = None;
    let mut bad = None;
    let (mut joints, mut weights) = (None, None);
    attributes.retain(|name, value| {
        let ignored = match name.as_str() {
            "POSITION" | "NORMAL" | "TEXCOORD_0" => None,
            // glTF: tangents without normals are to be ignored
            "TANGENT" => (!has_normal).then_some("tangents without normals"),
            n if n.starts_with("TEXCOORD_") => Some("additional UV set"),
            n if n.starts_with("COLOR_") => Some("vertex colours"),
            "JOINTS_0" | "WEIGHTS_0" if skinned => None,
            n if skinned && (n.starts_with("JOINTS_") || n.starts_with("WEIGHTS_")) => Some("more than four joints per vertex"),
            n if n.starts_with("JOINTS_") || n.starts_with("WEIGHTS_") => Some("skin attributes"),
            _ => Some("vertex attribute"),
        };
        let (i, a) = match get(value, name) {
            Ok(found) => found,
            Err(e) => {
                bad.get_or_insert(e);
                return false;
            }
        };
        if let Some(what) = ignored {
            warnings.ignored(at, what);
            return false;
        }
        let float = a.component == FLOAT && !a.normalized;
        let unit = a.normalized && matches!(a.component, UNSIGNED_BYTE | UNSIGNED_SHORT);
        let shape = match name.as_str() {
            "JOINTS_0" => !a.normalized && a.components == 4 && !a.matrix && matches!(a.component, UNSIGNED_BYTE | UNSIGNED_SHORT),
            "WEIGHTS_0" => a.components == 4 && !a.matrix && (float || unit),
            "POSITION" | "NORMAL" => float && a.components == 3,
            "TANGENT" => float && a.components == 4,
            _ => a.components == 2 && (float || (a.normalized && matches!(a.component, UNSIGNED_BYTE | UNSIGNED_SHORT))),
        };
        if !shape {
            bad.get_or_insert_with(|| unsupported(Location::Accessor(id(i)), format!("component type or shape of {name}")));
        }
        if *vertices.get_or_insert(a.count) != a.count {
            bad.get_or_insert_with(|| invalid(at, "attributes have different counts"));
        }
        match name.as_str() {
            "POSITION" => position = Some(i),
            // read by the rig's own reader: `gltf` does not need them
            "JOINTS_0" => joints = Some(*a),
            "WEIGHTS_0" => weights = Some(*a),
            _ => return true,
        }
        name == "POSITION"
    });
    if let Some(error) = bad {
        return Err(error);
    }
    let (Some(_), Some(vertices)) = (position, vertices) else {
        return Err(invalid(at, "primitive without POSITION"));
    };
    let index_count = match indices {
        Some((i, a)) => {
            if a.components != 1 || a.normalized || !matches!(a.component, UNSIGNED_BYTE | UNSIGNED_SHORT | UNSIGNED_INT) {
                return Err(unsupported(Location::Accessor(id(i)), "indices are not unsigned integers"));
            }
            a.count
        }
        None => vertices,
    };
    if !index_count.is_multiple_of(3) {
        return Err(invalid(at, "the triangle list is not a multiple of 3 long"));
    }
    let skin = match (joints, weights) {
        (Some(joints), Some(weights)) => Some((joints, weights)),
        (None, None) => None,
        _ => return Err(invalid(at, "joints without weights or weights without joints")),
    };
    Ok(Size { vertices, indices: index_count, skin })
}

struct Size {
    vertices: u64,
    indices: u64,
    skin: Option<(Accessor, Accessor)>,
}

/// The file's primitives per mesh.
fn meshes(root: &mut Value, limits: &ImportLimits, accessors: &[Accessor], warnings: &mut Warnings) -> Result<Vec<Vec<Size>>> {
    let materials = array(root, "materials", Location::File)?.len();
    // gltf requires `min` and `max` on positions; check before the typed parse for a clear error
    let bounds: Vec<bool> = array(root, "accessors", Location::File)?
        .iter()
        .map(|a| {
            ["min", "max"]
                .iter()
                .all(|k| a.get(k).and_then(Value::as_array).is_some_and(|b| b.len() == 3 && b.iter().all(Value::is_number)))
        })
        .collect();
    let count = capped(root, "meshes", limits.primitives)?.len();
    let mut skinned = vec![false; count];
    for node in array(root, "nodes", Location::File)?.iter().filter(|n| n.get("skin").is_some()) {
        let mesh = node.get("mesh").and_then(Value::as_u64).and_then(|m| usize::try_from(m).ok());
        if let Some(s) = mesh.and_then(|m| skinned.get_mut(m)) {
            *s = true;
        }
    }
    let mut out = Vec::new();
    let mut total = 0u64;
    for m in 0..count {
        let primitives = root.get_mut("meshes").and_then(|a| a.get_mut(m)).and_then(|m| m.get_mut("primitives"));
        let primitives = primitives.and_then(Value::as_array_mut);
        let primitives =
            primitives.filter(|p| !p.is_empty()).ok_or_else(|| invalid(Location::File, format!("mesh {m} has no primitives")))?;
        total = total.saturating_add(primitives.len() as u64);
        limit(Location::File, "primitives", total, u64::from(limits.primitives))?;
        let mut sizes = Vec::with_capacity(primitives.len());
        for (i, p) in primitives.iter_mut().enumerate() {
            let at = Location::Primitive { mesh: id(m), primitive: id(i) };
            let size = primitive(p, at, accessors, materials, skinned.get(m) == Some(&true), warnings)?;
            let position = p.get("attributes").and_then(|a| a.get("POSITION")).and_then(Value::as_u64);
            if !position.and_then(|i| usize::try_from(i).ok()).and_then(|i| bounds.get(i)).is_some_and(|&b| b) {
                return Err(invalid(at, "POSITION has no min and max"));
            }
            sizes.push(size);
        }
        out.push(sizes);
    }
    Ok(out)
}

/// The nodes of the default (or first) scene, parents first and otherwise in file order.
fn nodes(root: &Value, limits: &ImportLimits, meshes: usize, warnings: &mut Warnings) -> Result<Vec<SceneNode>> {
    let skins = capped(root, "skins", limits.skins)?.len();
    let mut skin = Vec::new();
    let nodes = capped(root, "nodes", limits.nodes)?;
    let mut parent: Vec<Option<usize>> = vec![None; nodes.len()];
    let mut mesh = Vec::with_capacity(nodes.len());
    for (i, node) in nodes.iter().enumerate() {
        let at = Location::Node(id(i));
        skin.push(optional_index(node, "skin", skins, at)?);
        if node.get("camera").is_some() {
            warnings.ignored(at, "camera");
        }
        mesh.push(optional_index(node, "mesh", meshes, at)?);
        if skin.last().copied().flatten().is_some() && mesh.last().copied().flatten().is_none() {
            return Err(invalid(at, "a skin without a mesh"));
        }
        for child in array(node, "children", at)? {
            let child = index(child, nodes.len(), "child", at)?;
            let slot = parent.get_mut(child).ok_or_else(|| invalid(at, "child index is out of range"))?;
            if slot.replace(i).is_some() {
                return Err(invalid(Location::Node(id(child)), "node has two parents"));
            }
        }
    }

    // depth of every node (1 for a root), walking up once and rejecting cycles
    let mut depth = vec![0u32; nodes.len()];
    let mut path = Vec::new();
    for start in 0..nodes.len() {
        let mut at = Some(start);
        let mut below = 0;
        while let Some(i) = at {
            let known = depth.get(i).copied().unwrap_or(0);
            if known != 0 {
                below = known;
                break;
            }
            if path.len() >= nodes.len() {
                return Err(invalid(Location::Node(id(start)), "the node graph has a cycle"));
            }
            path.push(i);
            at = parent.get(i).copied().flatten();
        }
        while let Some(i) = path.pop() {
            below += 1;
            limit(Location::Node(id(i)), "node depth", u64::from(below), u64::from(limits.node_depth))?;
            if let Some(d) = depth.get_mut(i) {
                *d = below;
            }
        }
    }

    let in_scene = scene_nodes(root, nodes, &parent)?;

    // emit in file order, each node after its ancestors
    let mut new_index: Vec<Option<u32>> = vec![None; nodes.len()];
    let mut out: Vec<SceneNode> = Vec::new();
    for start in 0..nodes.len() {
        if !in_scene.get(start).copied().unwrap_or(false) {
            continue;
        }
        let mut at = Some(start);
        while let Some(i) = at.filter(|&i| new_index.get(i).is_some_and(Option::is_none)) {
            path.push(i);
            at = parent.get(i).copied().flatten();
        }
        while let Some(i) = path.pop() {
            let up = parent.get(i).copied().flatten().and_then(|p| new_index.get(p).copied().flatten());
            if let Some(slot) = new_index.get_mut(i) {
                *slot = Some(id(out.len()));
            }
            let (mesh, skin) = (mesh.get(i).copied().flatten(), skin.get(i).copied().flatten());
            out.push(SceneNode { source: i, parent: up, mesh, skin });
        }
    }
    Ok(out)
}

fn scene_nodes(root: &Value, nodes: &[Value], parent: &[Option<usize>]) -> Result<Vec<bool>> {
    let scenes = capped(root, "scenes", 256)?;
    let default = optional_index(root, "scene", scenes.len(), Location::File)?.unwrap_or(0);
    let mut chosen = Vec::new();
    for (s, scene) in scenes.iter().enumerate() {
        let roots = array(scene, "nodes", Location::File)?;
        limit(Location::File, "scene roots", roots.len() as u64, nodes.len() as u64)?;
        for node in roots {
            let node = index(node, nodes.len(), "scene node", Location::File)?;
            if parent.get(node).copied().flatten().is_some() {
                return Err(invalid(Location::Node(id(node)), "a scene root has a parent"));
            }
            if s == default {
                chosen.push(node);
            }
        }
    }
    // a file without scenes: everything
    let mut in_scene = vec![scenes.is_empty(); nodes.len()];
    while let Some(node) = chosen.pop() {
        let Some(seen) = in_scene.get_mut(node) else { continue };
        if std::mem::replace(seen, true) {
            continue;
        }
        for child in nodes.get(node).map(|n| array(n, "children", Location::File)).transpose()?.unwrap_or_default() {
            chosen.push(index(child, nodes.len(), "child", Location::Node(id(node)))?);
        }
    }
    Ok(in_scene)
}

/// Check `root` and cut it down to what is imported.
pub(super) fn check(root: &mut Value, bin_len: usize, limits: &ImportLimits, warnings: &mut Warnings) -> Result<Plan> {
    header(root, warnings)?;
    let views = buffer_views(root, limits, bin_len as u64)?;
    let accessors = accessors(root, limits, &views)?;
    let images = images(root, limits, &views)?;
    textures(root, limits, images.len())?;
    let sizes = meshes(root, limits, &accessors, warnings)?;
    let nodes = nodes(root, limits, sizes.len(), warnings)?;

    let rig = rig::check(root, &nodes, &accessors, limits, warnings)?;
    if !array(root, "cameras", Location::File)?.is_empty() {
        warnings.ignored(Location::File, "camera");
    }
    if let Some(map) = root.as_object_mut() {
        map.remove("animations");
        map.remove("skins");
        map.remove("cameras");
        for node in map.get_mut("nodes").and_then(Value::as_array_mut).into_iter().flatten() {
            if let Some(node) = node.as_object_mut() {
                node.remove("camera");
                node.remove("skin");
            }
        }
    }

    let mut used = vec![false; sizes.len()];
    for mesh in nodes.iter().filter_map(|n| n.mesh) {
        if let Some(u) = used.get_mut(mesh) {
            *u = true;
        }
    }
    let mut plan = Plan { images, meshes: vec![(0, 0); sizes.len()], ..Plan::default() };
    // the fewest joints any skin of a mesh has; every skinned node needs the attributes
    let mut joint_counts: Vec<Option<usize>> = vec![None; sizes.len()];
    for (n, node) in (0u32..).zip(&nodes) {
        let (Some(count), Some(mesh)) = (rig.joints_of(n), node.mesh) else { continue };
        if let Some(had) = joint_counts.get_mut(mesh) {
            *had = Some(had.map_or(count, |h| h.min(count)));
        }
        if sizes.get(mesh).is_some_and(|m| m.iter().any(|p| p.skin.is_none())) {
            return Err(invalid(Location::Node(id(node.source)), "a skinned mesh without joints and weights"));
        }
    }
    // publishing goes over a mesh's vertices once for every skin that draws it
    let mut drawn = BTreeSet::new();
    let mut skinned_vertices = 0u64;
    for (n, node) in (0u32..).zip(&nodes) {
        let (Some(skin), Some(mesh)) = (rig.skin_of(n), node.mesh) else { continue };
        if drawn.insert((mesh, skin)) {
            let in_mesh = sizes.get(mesh).map_or(0, |m| m.iter().fold(0u64, |sum, p| sum.saturating_add(p.vertices)));
            skinned_vertices = skinned_vertices.saturating_add(in_mesh);
            limit(Location::File, "skinned vertices", skinned_vertices, u64::from(limits.skinned_vertices))?;
        }
    }
    let (mut vertices, mut indices) = (0u64, 0u64);
    for (m, mesh) in sizes.iter().enumerate().filter(|(m, _)| used.get(*m) == Some(&true)) {
        if let Some(range) = plan.meshes.get_mut(m) {
            *range = (plan.primitives.len(), mesh.len());
        }
        for (p, size) in mesh.iter().enumerate() {
            // accessors may be shared, so what is bounded is the sum of what gets expanded
            vertices = vertices.saturating_add(size.vertices);
            indices = indices.saturating_add(size.indices);
            limit(Location::File, "vertices", vertices, u64::from(limits.vertices))?;
            limit(Location::File, "indices", indices, u64::from(limits.indices))?;
            let too_large = |_| invalid(Location::File, "geometry does not fit in memory");
            let joint_count = joint_counts.get(m).copied().flatten();
            plan.primitives.push(Primitive {
                mesh: id(m),
                index: id(p),
                vertices: usize::try_from(size.vertices).map_err(too_large)?,
                indices: usize::try_from(size.indices).map_err(too_large)?,
                skin: size.skin.zip(joint_count).map(|((joints, weights), joint_count)| SkinAttributes { joints, weights, joint_count }),
            });
        }
    }
    let mut parts = 0u64;
    for mesh in nodes.iter().filter_map(|n| n.mesh) {
        parts = parts.saturating_add(plan.meshes.get(mesh).map_or(0, |&(_, n)| n as u64));
        limit(Location::File, "parts", parts, u64::from(limits.parts))?;
    }
    plan.parts = usize::try_from(parts).map_err(|_| invalid(Location::File, "too many parts"))?;
    plan.nodes = nodes;
    plan.rig = rig;
    Ok(plan)
}

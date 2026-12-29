//! One primitive -> [`Geometry`]. The preflight has bounded every accessor that is read here.

use efeengine_core::glam::{DVec3, Vec3, Vec4};

use super::check::{Primitive, Warnings};
use super::limits::{Result, invalid};
use super::rig;
use crate::contract::{Geometry, ImportError, ImportErrorKind, ImportWarningKind, Location, Sphere, Vertex};

/// Positions and node translations beyond this are refused: `f32` is useless there.
pub(super) const MAX_COORDINATE: f32 = 1e9;
pub(super) const MAX_UV: f32 = 1e6;

pub(super) struct Decoded {
    pub geometry: Geometry,
    pub uvs: bool,
    pub tangents: bool,
    pub material: Option<usize>,
}

pub(super) fn reserve<T>(len: usize, at: Location) -> Result<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(len).map_err(|_| ImportError::new(at, ImportErrorKind::OutOfMemory))?;
    Ok(v)
}

fn finite(values: &[f32], max: f32) -> bool {
    values.iter().all(|v| v.is_finite() && v.abs() <= max)
}

pub(super) fn geometry(document: &gltf::Document, bin: &[u8], wanted: &Primitive, warnings: &mut Warnings) -> Result<Decoded> {
    let at = Location::Primitive { mesh: wanted.mesh, primitive: wanted.index };
    let missing = || invalid(at, "the primitive cannot be read");
    let primitive = document.meshes().nth(wanted.mesh as usize).and_then(|m| m.primitives().nth(wanted.index as usize));
    let primitive = primitive.ok_or_else(missing)?;
    let reader = primitive.reader(|buffer| (buffer.index() == 0).then_some(bin));
    let accessor_at = |semantic| primitive.get(&semantic).map_or(at, |a| Location::Accessor(a.index() as u32));

    let mut vertices: Vec<Vertex> = reserve(wanted.vertices, at)?;
    for position in reader.read_positions().ok_or_else(missing)?.take(wanted.vertices) {
        if !finite(&position, MAX_COORDINATE) {
            return Err(invalid(accessor_at(gltf::Semantic::Positions), "position is not finite or too large"));
        }
        vertices.push(Vertex { position, ..Vertex::default() });
    }
    if vertices.len() != wanted.vertices {
        return Err(missing());
    }

    let mut indices: Vec<u32> = reserve(wanted.indices, at)?;
    let count = u32::try_from(wanted.vertices).map_err(|_| invalid(at, "too many vertices"))?;
    match reader.read_indices() {
        Some(read) => indices.extend(read.into_u32().take(wanted.indices)),
        None => indices.extend(0..count),
    }
    if indices.len() != wanted.indices {
        return Err(missing());
    }
    if indices.iter().any(|&i| i >= count) {
        let at = primitive.indices().map_or(at, |a| Location::Accessor(a.index() as u32));
        return Err(invalid(at, "index is out of range"));
    }

    let tex_coords = reader.read_tex_coords(0);
    let has_uvs = tex_coords.is_some();
    if let Some(uvs) = tex_coords {
        for (vertex, uv) in vertices.iter_mut().zip(uvs.into_f32()) {
            if !finite(&uv, MAX_UV) {
                return Err(invalid(accessor_at(gltf::Semantic::TexCoords(0)), "texture coordinate is not finite or too large"));
            }
            vertex.uv = uv;
        }
    }

    let normals = reader.read_normals();
    let has_normals = normals.is_some();
    match normals {
        Some(normals) => {
            for (vertex, normal) in vertices.iter_mut().zip(normals) {
                if !finite(&normal, MAX_COORDINATE) {
                    return Err(invalid(accessor_at(gltf::Semantic::Normals), "normal is not finite"));
                }
                let (normal, ok) = unit(Vec3::from_array(normal), Vec3::Z);
                if !ok {
                    warnings.ignored(at, "zero-length normal");
                }
                vertex.normal = normal.to_array();
            }
        }
        None => {
            generate_normals(&mut vertices, &indices, at)?;
            warnings.add(at, ImportWarningKind::GeneratedNormals);
        }
    }

    let tangents = if has_normals { reader.read_tangents() } else { None };
    let has_tangents = tangents.is_some();
    if let Some(tangents) = tangents {
        for (vertex, tangent) in vertices.iter_mut().zip(tangents) {
            if !finite(&tangent, MAX_COORDINATE) {
                return Err(invalid(accessor_at(gltf::Semantic::Tangents), "tangent is not finite"));
            }
            let t = Vec4::from_array(tangent);
            // a zero tangent would normalize to NaN in the shader: any perpendicular will do
            let normal = Vec3::from_array(vertex.normal);
            let (xyz, _) = unit(t.truncate(), normal.any_orthonormal_vector());
            vertex.tangent = xyz.extend(if t.w < 0.0 { -1.0 } else { 1.0 }).to_array();
        }
    }

    let bounds = Sphere::of(&vertices);
    let skin = match &wanted.skin {
        Some(s) => rig::skin_vertices(bin, &s.joints, &s.weights, vertices.len(), s.joint_count, at, warnings)?,
        None => Vec::new(),
    };
    Ok(Decoded {
        geometry: Geometry { vertices, indices, bounds, skin },
        uvs: has_uvs,
        tangents: has_tangents,
        material: primitive.material().index(),
    })
}

/// `v` normalized (left exactly as it is if already unit length), or `fallback` and `false`.
pub(super) fn unit(v: Vec3, fallback: Vec3) -> (Vec3, bool) {
    let square = v.length_squared();
    if (square - 1.0).abs() <= 1e-4 {
        return (v, true);
    }
    match v.as_dvec3().try_normalize() {
        Some(n) => (n.as_vec3(), true),
        None => (fallback, false),
    }
}

/// Area-weighted: each triangle adds its cross product to its corners.
fn generate_normals(vertices: &mut [Vertex], indices: &[u32], at: Location) -> Result<()> {
    let mut sums: Vec<DVec3> = reserve(vertices.len(), at)?;
    sums.resize(vertices.len(), DVec3::ZERO);
    for &[a, b, c] in indices.as_chunks::<3>().0 {
        let corner = |i: u32| vertices.get(i as usize).map_or(DVec3::ZERO, |v| Vec3::from_array(v.position).as_dvec3());
        let normal = (corner(b) - corner(a)).cross(corner(c) - corner(a));
        for i in [a, b, c] {
            if let Some(sum) = sums.get_mut(i as usize) {
                *sum += normal;
            }
        }
    }
    for (vertex, sum) in vertices.iter_mut().zip(sums) {
        vertex.normal = sum.try_normalize().unwrap_or(DVec3::Z).as_vec3().to_array();
    }
    Ok(())
}

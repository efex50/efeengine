//! Meshes -> draw records -> sorted instances and instanced batches.

use efeengine_core::glam::{Mat3, Mat4};
use efeengine_core::render::MeshInstance;

use super::cull::{Frustum, world_bounds};
use crate::contract::{
    AlphaMode, Batch, CullMode, DrawKey, GeometryKey, InstanceGpu, MaterialAsset, MaterialKey, Render3DStats, Scene3DFrame, Shading,
    VertexKind,
};

/// A matrix whose determinant is this small against the product of its column lengths (1 when
/// they are orthogonal) has no usable normal matrix.
const SINGULAR: f32 = 1e-6;

/// The batch identity, then the order within it. Unique per view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SortKey {
    draw: DrawKey,
    material: MaterialKey,
    geometry: GeometryKey,
    entity: u32,
    part: u32,
}

#[derive(Debug, Default)]
pub(super) struct Records {
    /// Key, then the index into `instances` and `index_counts`.
    order: Vec<(SortKey, u32)>,
    instances: Vec<InstanceGpu>,
    index_counts: Vec<u32>,
}

impl Records {
    pub(super) fn len(&self) -> usize {
        self.order.len()
    }

    pub(super) fn collect(&mut self, frustum: &Frustum, meshes: &[MeshInstance], scene: &Scene3DFrame, stats: &mut Render3DStats) {
        self.order.clear();
        self.instances.clear();
        self.index_counts.clear();
        for mesh in meshes {
            let Some(published) = scene.assets.models.get(&mesh.mesh.id) else {
                stats.missing_assets += 1;
                continue;
            };
            let replacement = material_override(scene, mesh, stats);
            let world = Mat4::from_cols_array_2d(&mesh.world);
            let model = &published.model;
            for (part_index, part) in model.parts.iter().enumerate() {
                let (Some(geometry), Some(node)) =
                    (model.geometries.get(part.geometry as usize), published.node_globals.get(part.node as usize))
                else {
                    continue;
                };
                let (key, material) = match replacement {
                    Some((key, material)) => (key, material),
                    None => {
                        let Some(material) = model.materials.get(part.material as usize) else { continue };
                        let key =
                            MaterialKey { owner: mesh.mesh.id, revision: published.revision, material: part.material, standalone: false };
                        (key, material)
                    }
                };
                if geometry.indices.is_empty() {
                    continue;
                }
                stats.submitted_parts += 1;
                let matrix = world * Mat4::from_cols_array_2d(node);
                let linear = Mat3::from_mat4(matrix);
                let Some(normal) = normal_matrix(&matrix, &linear) else {
                    stats.degenerate_parts += 1;
                    continue;
                };
                let (center, radius) = world_bounds(&matrix, &linear, geometry.bounds);
                if !frustum.intersects(center, radius) {
                    stats.culled_parts += 1;
                    continue;
                }
                let sort = SortKey {
                    draw: draw_key(material, normal[0][3] < 0.0),
                    material: key,
                    geometry: GeometryKey { model: mesh.mesh.id, revision: published.revision, geometry: part.geometry },
                    entity: mesh.entity.id(),
                    part: part_index as u32,
                };
                self.order.push((sort, self.instances.len() as u32));
                self.instances.push(InstanceGpu { model: matrix.to_cols_array_2d(), normal });
                self.index_counts.push(geometry.indices.len() as u32);
            }
        }
    }

    pub(super) fn batch(&mut self, instances: &mut Vec<InstanceGpu>, batches: &mut Vec<Batch>) {
        instances.clear();
        batches.clear();
        // In place; the record index settles the order even of duplicated meshes.
        self.order.sort_unstable();
        for &(key, record) in &self.order {
            let same = batches.last().is_some_and(|b| b.pipeline == key.draw && b.material == key.material && b.geometry == key.geometry);
            match batches.last_mut() {
                Some(batch) if same => batch.instance_count += 1,
                _ => batches.push(Batch {
                    pipeline: key.draw,
                    geometry: key.geometry,
                    material: key.material,
                    first_instance: instances.len() as u32,
                    instance_count: 1,
                    index_count: self.index_counts[record as usize],
                }),
            }
            instances.push(self.instances[record as usize]);
        }
    }
}

/// The entity's standalone material, if it has one that is ready.
fn material_override<'a>(
    scene: &'a Scene3DFrame,
    mesh: &MeshInstance,
    stats: &mut Render3DStats,
) -> Option<(MaterialKey, &'a MaterialAsset)> {
    let at = scene.overrides.binary_search_by_key(&mesh.entity.id(), |(e, _)| e.id()).ok()?;
    let (entity, handle) = scene.overrides[at];
    if entity != mesh.entity || handle.id == 0 {
        return None;
    }
    let Some(published) = scene.assets.materials.get(&handle.id) else {
        stats.missing_assets += 1;
        return None;
    };
    let key = MaterialKey { owner: handle.id, revision: published.revision, material: 0, standalone: true };
    Some((key, &published.material))
}

fn draw_key(material: &MaterialAsset, mirrored: bool) -> DrawKey {
    DrawKey {
        shading: if material.unlit { Shading::Unlit } else { Shading::Pbr },
        alpha: if material.alpha_cutoff.is_some() { AlphaMode::Mask } else { AlphaMode::Opaque },
        cull: if material.double_sided { CullMode::None } else { CullMode::Back },
        mirrored,
        vertex: VertexKind::Static,
    }
}

/// The inverse transpose of the linear part with the determinant's sign in `[0][3]`, or `None`
/// for a flattened or non-finite transform.
fn normal_matrix(matrix: &Mat4, linear: &Mat3) -> Option<[[f32; 4]; 3]> {
    let [x, y, z] = [linear.x_axis, linear.y_axis, linear.z_axis];
    // The columns of the inverse transpose are the cofactors over the determinant.
    let cofactors = [y.cross(z), z.cross(x), x.cross(y)];
    let det = x.dot(cofactors[0]);
    let size = x.length() * y.length() * z.length();
    if !(matrix.is_finite() && det.is_normal() && det.abs() > size * SINGULAR) {
        return None;
    }
    let mut out = cofactors.map(|c| (c / det).extend(0.0).to_array());
    if !out.iter().flatten().all(|v| v.is_finite()) {
        return None;
    }
    out[0][3] = det.signum();
    Some(out)
}

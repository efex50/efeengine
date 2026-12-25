//! Meshes -> draw records -> sorted instances and instanced batches.

use efeengine_core::glam::{Mat3, Mat4};
use efeengine_core::render::MeshInstance;

use super::cull::{Frustum, world_bounds};
#[cfg(feature = "shadows")]
use super::shadow::Fit;
use crate::contract::{
    AlphaMode, Batch, CullMode, DrawKey, GeometryKey, InstanceGpu, Mat4Cols, MaterialAsset, MaterialKey, PublishedModel, Render3DStats,
    Scene3DFrame, Shading, VertexKind,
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
    /// The first joint of the palette above the entity id: only equal poses share a batch. One
    /// word, so that sorting static parts (palette 0) costs what it did with the id alone.
    order: u64,
    part: u32,
}

/// The parts to draw in one pass.
#[derive(Debug, Default)]
struct List {
    /// Key, then the index into `instances` and `index_counts`.
    order: Vec<(SortKey, u32)>,
    instances: Vec<InstanceGpu>,
    index_counts: Vec<u32>,
}

impl List {
    fn clear(&mut self) {
        self.order.clear();
        self.instances.clear();
        self.index_counts.clear();
    }

    fn push(&mut self, key: SortKey, instance: InstanceGpu, index_count: u32) {
        self.order.push((key, self.instances.len() as u32));
        self.instances.push(instance);
        self.index_counts.push(index_count);
    }

    /// Append the sorted instances to `instances` and their batches to `batches`.
    fn batch(&mut self, instances: &mut Vec<InstanceGpu>, batches: &mut Vec<Batch>) {
        // In place; the record index settles the order even of duplicated meshes.
        self.order.sort_unstable();
        let own = batches.len();
        for &(key, record) in &self.order {
            let same = batches[own..].last().is_some_and(|b| {
                b.pipeline == key.draw && b.material == key.material && b.geometry == key.geometry && b.joints == joints(key.order)
            });
            match batches.last_mut() {
                Some(batch) if same => batch.instance_count += 1,
                _ => batches.push(Batch {
                    pipeline: key.draw,
                    geometry: key.geometry,
                    material: key.material,
                    first_instance: instances.len() as u32,
                    instance_count: 1,
                    index_count: self.index_counts[record as usize],
                    joints: joints(key.order),
                }),
            }
            instances.push(self.instances[record as usize]);
        }
    }
}

fn joints(order: u64) -> u32 {
    (order >> 32) as u32
}

/// One entity with its model, resolved.
struct Drawn<'a> {
    mesh: &'a MeshInstance,
    published: &'a PublishedModel,
    #[cfg(feature = "shadows")]
    casts: bool,
    replacement: Option<(MaterialKey, &'a MaterialAsset)>,
}

#[derive(Debug, Default)]
pub(super) struct Records {
    /// What the camera sees.
    seen: List,
    /// What the light sees.
    casters: List,
    #[cfg(not(feature = "skinning"))]
    pub(super) skipped_skinned: u32,
}

impl Records {
    /// Instances of both passes.
    pub(super) fn len(&self) -> usize {
        self.seen.order.len() + self.casters.order.len()
    }

    /// With a `shadow`, also collect the casters, whether the camera sees them or not.
    pub(super) fn collect(
        &mut self,
        frustum: &Frustum,
        #[cfg(feature = "shadows")] mut shadow: Option<&mut Fit>,
        meshes: &[MeshInstance],
        scene: &Scene3DFrame,
        stats: &mut Render3DStats,
    ) {
        self.seen.clear();
        self.casters.clear();
        #[cfg(not(feature = "skinning"))]
        {
            self.skipped_skinned = 0;
        }
        for mesh in meshes {
            #[cfg(feature = "shadows")]
            let casts = scene
                .non_casters
                .binary_search_by_key(&mesh.entity.id(), |e| e.id())
                .ok()
                .is_none_or(|at| scene.non_casters[at] != mesh.entity);
            let Some(published) = scene.assets.models.get(&mesh.mesh.id) else {
                stats.missing_assets += 1;
                continue;
            };
            let entity = Drawn {
                mesh,
                published,
                #[cfg(feature = "shadows")]
                casts,
                replacement: material_override(scene, mesh, stats),
            };
            #[cfg(feature = "shadows")]
            self.parts(&entity, frustum, shadow.as_deref_mut(), scene, stats);
            #[cfg(not(feature = "shadows"))]
            self.parts(&entity, frustum, scene, stats);
        }
    }

    #[allow(clippy::inline_always, reason = "measured: as a call it costs a tenth of preparation")]
    #[inline(always)]
    fn parts(
        &mut self,
        drawn: &Drawn<'_>,
        frustum: &Frustum,
        #[cfg(feature = "shadows")] mut shadow: Option<&mut Fit>,
        scene: &Scene3DFrame,
        stats: &mut Render3DStats,
    ) {
        let &Drawn {
            mesh,
            published,
            #[cfg(feature = "shadows")]
            casts,
            replacement,
        } = drawn;
        let world = Mat4::from_cols_array_2d(&mesh.world);
        let model = &published.model;
        let poses = &scene.poses;
        // only rigged models have poses
        let rigged = !model.rig.is_empty();
        let pose = if rigged { poses.of(mesh.entity, mesh.mesh.id, published.revision) } else { None };
        let node_globals: &[Mat4Cols] = match pose.and_then(|p| p.nodes) {
            Some(start) => poses.node_globals.get(start as usize..).unwrap_or_default(),
            None => &published.node_globals,
        };
        for (part_index, part) in model.parts.iter().enumerate() {
            let (Some(geometry), Some(node)) = (model.geometries.get(part.geometry as usize), node_globals.get(part.node as usize)) else {
                continue;
            };
            #[cfg(feature = "skinning")]
            let mut palette = None;
            #[cfg(not(feature = "skinning"))]
            let palette: Option<(crate::contract::Palette, crate::contract::Sphere)> = None;
            if rigged && let Some(skinned) = published.skin.parts.get(part_index).copied().flatten() {
                #[cfg(not(feature = "skinning"))]
                {
                    let _ = skinned;
                    stats.missing_assets += 1;
                    self.skipped_skinned += 1;
                    continue;
                }
                #[cfg(feature = "skinning")]
                {
                    // a skinned part cannot be drawn without the palette of its pose
                    palette = pose.and_then(|pose| {
                        let palette = *poses.skins.get((pose.skins + skinned.skin) as usize)?;
                        Some((palette, *poses.bounds.get((pose.bounds + skinned.ordinal) as usize)?))
                    });
                    if palette.is_none() {
                        stats.missing_assets += 1;
                        continue;
                    }
                }
            }
            let (key, material) = match replacement {
                Some((key, material)) => (key, material),
                None => {
                    let Some(material) = model.materials.get(part.material as usize) else { continue };
                    let key = MaterialKey { owner: mesh.mesh.id, revision: published.revision, material: part.material, standalone: false };
                    (key, material)
                }
            };
            if geometry.indices.is_empty() {
                continue;
            }
            stats.submitted_parts += 1;
            // the joints carry a skinned mesh into model space: its own node does not place it
            let matrix = match palette {
                Some(_) => world,
                None => world * Mat4::from_cols_array_2d(node),
            };
            let linear = Mat3::from_mat4(matrix);
            let finite = palette.is_none_or(|(p, _)| p.finite);
            let Some(normal) = normal_matrix(&matrix, &linear).filter(|_| finite) else {
                stats.degenerate_parts += 1;
                continue;
            };
            let (center, radius) = world_bounds(&matrix, &linear, palette.map_or(geometry.bounds, |(_, bounds)| bounds));
            let vertex = if palette.is_some() { VertexKind::Skinned } else { VertexKind::Static };
            let sort = SortKey {
                draw: DrawKey { vertex, ..draw_key(material, normal[0][3] < 0.0) },
                material: key,
                geometry: GeometryKey { model: mesh.mesh.id, revision: published.revision, geometry: part.geometry },
                order: u64::from(palette.map_or(0, |(p, _)| p.start)) << 32 | u64::from(mesh.entity.id()),
                part: part_index as u32,
            };
            let instance = InstanceGpu { model: matrix.to_cols_array_2d(), normal };
            let index_count = geometry.indices.len() as u32;
            #[cfg(feature = "shadows")]
            if casts && shadow.as_deref_mut().is_some_and(|fit| fit.cast(center, radius)) {
                self.casters.push(caster_key(sort), instance, index_count);
            }
            if !frustum.intersects(center, radius) {
                stats.culled_parts += 1;
                continue;
            }
            self.seen.push(sort, instance, index_count);
        }
    }

    /// The camera's instances and batches, then the casters' behind them in `instances`.
    pub(super) fn batch(&mut self, instances: &mut Vec<InstanceGpu>, batches: &mut Vec<Batch>, casters: &mut Vec<Batch>) {
        instances.clear();
        batches.clear();
        casters.clear();
        self.seen.batch(instances, batches);
        self.casters.batch(instances, casters);
    }
}

/// Depth alone: shading does not matter, and an opaque caster not even its material, so casters
/// batch by geometry.
#[cfg(feature = "shadows")]
fn caster_key(mut key: SortKey) -> SortKey {
    key.draw.shading = Shading::Unlit;
    if key.draw.alpha == AlphaMode::Opaque {
        key.material = MaterialKey::default();
    }
    key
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
        shading: if cfg!(feature = "pbr") && !material.unlit { Shading::Pbr } else { Shading::Unlit },
        alpha: if material.alpha_cutoff.is_some() { AlphaMode::Mask } else { AlphaMode::Opaque },
        cull: if material.double_sided { CullMode::None } else { CullMode::Back },
        mirrored,
        vertex: VertexKind::Static,
    }
}

/// The inverse transpose of the linear part with the determinant's sign in `[0][3]`, or `None`
/// for a flattened or non-finite transform.
// written out and always inlined: preparation's time goes here
#[allow(clippy::inline_always, reason = "measured")]
#[inline(always)]
fn normal_matrix(matrix: &Mat4, linear: &Mat3) -> Option<[[f32; 4]; 3]> {
    let [x, y, z] = [linear.x_axis, linear.y_axis, linear.z_axis];
    // The columns of the inverse transpose are the cofactors over the determinant.
    let cofactors = [y.cross(z), z.cross(x), x.cross(y)];
    let det = x.dot(cofactors[0]);
    let size = x.length() * y.length() * z.length();
    if !(matrix.is_finite() && det.is_normal() && det.abs() > size * SINGULAR) {
        return None;
    }
    let column = |c: efeengine_core::glam::Vec3| (c / det).extend(0.0).to_array();
    let [a, b, c] = cofactors;
    let mut out = [column(a), column(b), column(c)];
    if !out.iter().flatten().all(|v| v.is_finite()) {
        return None;
    }
    out[0][3] = det.signum();
    Some(out)
}

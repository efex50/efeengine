//! Meshes -> draw records -> sorted instances and instanced batches.

use efeengine_core::glam::{Mat3, Mat4};
use efeengine_core::render::MeshInstance;

use super::cull::{Frustum, world_bounds};
#[cfg(feature = "shadows")]
use super::shadow::{Fit, PointFit};
use crate::contract::{
    AlphaMode, Batch, CullMode, DrawKey, GeometryKey, InstanceGpu, Mat4Cols, MaterialAsset, MaterialKey, PublishedModel, Render3DStats,
    Scene3DFrame, Shading, VertexKind,
};
#[cfg(feature = "shadows")]
use crate::contract::{MAX_CASCADES, MAX_SHADOW_POINT_LIGHTS};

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

#[derive(Debug)]
#[cfg_attr(not(feature = "shadows"), derive(Default))]
pub(super) struct Records {
    /// What the camera sees.
    seen: List,
    /// What each directional cascade sees.
    #[cfg(feature = "shadows")]
    dir_casters: [List; MAX_CASCADES],
    /// What each point-light cube face sees (`point * 6 + face`).
    #[cfg(feature = "shadows")]
    point_casters: [List; MAX_SHADOW_POINT_LIGHTS * 6],
    #[cfg(not(feature = "skinning"))]
    pub(super) skipped_skinned: u32,
}

#[cfg(feature = "shadows")]
impl Default for Records {
    fn default() -> Self {
        Self {
            seen: List::default(),
            dir_casters: std::array::from_fn(|_| List::default()),
            point_casters: std::array::from_fn(|_| List::default()),
            #[cfg(not(feature = "skinning"))]
            skipped_skinned: 0,
        }
    }
}

impl Records {
    /// Instances of all passes.
    pub(super) fn len(&self) -> usize {
        #[cfg(feature = "shadows")]
        let shadow_len = self.dir_casters.iter().chain(&self.point_casters).map(|l| l.order.len()).sum::<usize>();
        #[cfg(not(feature = "shadows"))]
        let shadow_len = 0;
        self.seen.order.len() + shadow_len
    }

    /// With directional cascades or point lights, also collect their casters regardless of camera
    /// culling.
    pub(super) fn collect(
        &mut self,
        frustum: &Frustum,
        #[cfg(feature = "shadows")] dir_fits: &mut [Fit],
        #[cfg(feature = "shadows")] point_fits: &[PointFit],
        meshes: &[MeshInstance],
        scene: &Scene3DFrame,
        stats: &mut Render3DStats,
    ) {
        self.seen.clear();
        #[cfg(feature = "shadows")]
        {
            for list in &mut self.dir_casters {
                list.clear();
            }
            for list in &mut self.point_casters {
                list.clear();
            }
        }
        #[cfg(not(feature = "skinning"))]
        {
            self.skipped_skinned = 0;
        }
        for mesh in meshes {
            #[cfg(feature = "shadows")]
            let casts = (!dir_fits.is_empty() || !point_fits.is_empty())
                && scene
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
            self.parts(&entity, frustum, dir_fits, point_fits, scene, stats);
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
        #[cfg(feature = "shadows")] dir_fits: &mut [Fit],
        #[cfg(feature = "shadows")] point_fits: &[PointFit],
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
            if casts {
                let ckey = caster_key(sort);
                for (c, fit) in dir_fits.iter_mut().enumerate() {
                    if fit.cast(center, radius) {
                        self.dir_casters[c].push(ckey, instance, index_count);
                    }
                }
                for (p, pf) in point_fits.iter().enumerate() {
                    if pf.in_range(center, radius) {
                        for f in 0..6 {
                            if pf.cast_face(f, center, radius) {
                                self.point_casters[p * 6 + f].push(ckey, instance, index_count);
                            }
                        }
                    }
                }
            }
            if !frustum.intersects(center, radius) {
                stats.culled_parts += 1;
                continue;
            }
            self.seen.push(sort, instance, index_count);
        }
    }

    /// The camera's instances and batches, then directional cascade casters and active point-light
    /// face casters appended behind them in `instances`.
    #[cfg(feature = "shadows")]
    pub(super) fn batch(
        &mut self,
        instances: &mut Vec<InstanceGpu>,
        batches: &mut Vec<Batch>,
        casters: &mut Vec<Batch>,
        dir_count: usize,
        point_mask: &[bool; MAX_SHADOW_POINT_LIGHTS],
        cascade_ranges: &mut [(u32, u32); MAX_CASCADES],
        point_ranges: &mut [(u32, u32); MAX_SHADOW_POINT_LIGHTS * 6],
    ) {
        instances.clear();
        batches.clear();
        casters.clear();
        self.seen.batch(instances, batches);
        *cascade_ranges = [(0, 0); MAX_CASCADES];
        *point_ranges = [(0, 0); MAX_SHADOW_POINT_LIGHTS * 6];
        for (c, range) in cascade_ranges.iter_mut().enumerate().take(dir_count) {
            let first = casters.len() as u32;
            self.dir_casters[c].batch(instances, casters);
            *range = (first, casters.len() as u32 - first);
        }
        let mut row = 0usize;
        for (p, &keep) in point_mask.iter().enumerate() {
            if !keep {
                continue;
            }
            for f in 0..6 {
                let first = casters.len() as u32;
                self.point_casters[p * 6 + f].batch(instances, casters);
                point_ranges[row * 6 + f] = (first, casters.len() as u32 - first);
            }
            row += 1;
        }
    }

    #[cfg(feature = "shadows")]
    pub(super) fn has_dir_casters(&self, dir_count: usize) -> bool {
        self.dir_casters[..dir_count].iter().any(|l| !l.order.is_empty())
    }

    #[cfg(feature = "shadows")]
    pub(super) fn has_point_casters(&self, p: usize) -> bool {
        self.point_casters[p * 6..p * 6 + 6].iter().any(|l| !l.order.is_empty())
    }

    #[cfg(not(feature = "shadows"))]
    pub(super) fn batch(&mut self, instances: &mut Vec<InstanceGpu>, batches: &mut Vec<Batch>, casters: &mut Vec<Batch>) {
        instances.clear();
        batches.clear();
        casters.clear();
        self.seen.batch(instances, batches);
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

//! Meshes -> draw records -> sorted instances and instanced batches.

use efeengine_core::glam::{Mat3, Mat4, Vec3};
use efeengine_core::render::MeshInstance;

use super::cull::{Frustum, world_bounds};
#[cfg(feature = "shadows")]
use super::shadow::{Fit, PointFit};
use crate::components::Billboard;
use crate::contract::{
    AlphaMode, Batch, BlendMode, CullMode, DrawKey, GeometryKey, InstanceGpu, Mat4Cols, MaterialAsset, MaterialKey, PublishedModel,
    Render3DStats, Scene3DFrame, Shading, VertexKind,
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

#[derive(Clone, Copy, Debug)]
struct TransparentEntry {
    depth: f32,
    key: SortKey,
    record: u32,
}

/// Transparent parts sorted strictly back-to-front by view-space depth with stable tie-breaking.
#[derive(Debug, Default)]
struct TransparentList {
    order: Vec<TransparentEntry>,
    instances: Vec<InstanceGpu>,
    index_counts: Vec<u32>,
}

impl TransparentList {
    fn clear(&mut self) {
        self.order.clear();
        self.instances.clear();
        self.index_counts.clear();
    }

    fn push(&mut self, depth: f32, key: SortKey, instance: InstanceGpu, index_count: u32) {
        let depth = if depth.is_finite() { depth } else { 0.0 };
        self.order.push(TransparentEntry { depth, key, record: self.instances.len() as u32 });
        self.instances.push(instance);
        self.index_counts.push(index_count);
    }

    fn batch(&mut self, instances: &mut Vec<InstanceGpu>, batches: &mut Vec<Batch>, depths: &mut Vec<f32>, has_particles: bool) {
        depths.clear();
        if self.order.is_empty() {
            return;
        }
        self.order
            .sort_unstable_by(|a, b| b.depth.total_cmp(&a.depth).then_with(|| a.key.cmp(&b.key)).then_with(|| a.record.cmp(&b.record)));
        let own = batches.len();
        for &entry in &self.order {
            let same = batches[own..].last().is_some_and(|b| {
                b.pipeline == entry.key.draw
                    && b.material == entry.key.material
                    && b.geometry == entry.key.geometry
                    && b.joints == joints(entry.key.order)
                    && (!has_particles || depths.last().is_some_and(|&d| (d - entry.depth).abs() <= 1e-4))
            });
            match batches.last_mut() {
                Some(batch) if same => batch.instance_count += 1,
                _ => {
                    batches.push(Batch {
                        pipeline: entry.key.draw,
                        geometry: entry.key.geometry,
                        material: entry.key.material,
                        first_instance: instances.len() as u32,
                        instance_count: 1,
                        index_count: self.index_counts[entry.record as usize],
                        joints: joints(entry.key.order),
                    });
                    depths.push(entry.depth);
                }
            }
            instances.push(self.instances[entry.record as usize]);
        }
    }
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
    /// Opaque and alpha-masked parts seen by the camera.
    seen: List,
    /// Alpha and additive parts seen by the camera, sorted back-to-front.
    transparent: TransparentList,
    /// Opaque and alpha-masked viewmodel parts seen by the viewmodel frustum.
    vm_seen: List,
    /// Alpha and additive viewmodel parts seen by the viewmodel frustum, sorted back-to-front.
    vm_transparent: TransparentList,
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
            transparent: TransparentList::default(),
            vm_seen: List::default(),
            vm_transparent: TransparentList::default(),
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
        self.seen.order.len() + self.transparent.order.len() + self.vm_seen.order.len() + self.vm_transparent.order.len() + shadow_len
    }

    /// With directional cascades or point lights, also collect their casters regardless of camera
    /// culling.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn collect(
        &mut self,
        frustum: &Frustum,
        vm_frustum: &Frustum,
        view: &Mat4,
        eye: Vec3,
        #[cfg(feature = "shadows")] dir_fits: &mut [Fit],
        #[cfg(feature = "shadows")] point_fits: &[PointFit],
        meshes: &[MeshInstance],
        scene: &Scene3DFrame,
        stats: &mut Render3DStats,
    ) {
        self.seen.clear();
        self.transparent.clear();
        self.vm_seen.clear();
        self.vm_transparent.clear();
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
            let is_vm = !scene.viewmodels.is_empty() && has_entity(&scene.viewmodels, mesh.entity);
            #[cfg(feature = "shadows")]
            let casts = (!dir_fits.is_empty() || !point_fits.is_empty())
                && if is_vm { has_entity(&scene.explicit_casters, mesh.entity) } else { !has_entity(&scene.non_casters, mesh.entity) };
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
            let active_frustum = if is_vm { vm_frustum } else { frustum };
            #[cfg(feature = "shadows")]
            self.parts(&entity, active_frustum, view, eye, is_vm, dir_fits, point_fits, scene, stats);
            #[cfg(not(feature = "shadows"))]
            self.parts(&entity, active_frustum, view, eye, is_vm, scene, stats);
        }
    }

    #[allow(clippy::inline_always, reason = "measured: as a call it costs a tenth of preparation")]
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn parts(
        &mut self,
        drawn: &Drawn<'_>,
        frustum: &Frustum,
        view: &Mat4,
        eye: Vec3,
        is_vm: bool,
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
        let mut world = Mat4::from_cols_array_2d(&mesh.world);
        if !scene.billboards.is_empty()
            && let Some(mode) = billboard_mode(scene, mesh.entity)
        {
            world = billboard_world(world, view, eye, mode);
        }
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
            let blend = resolve_blend(scene, key, material);
            let sort = SortKey {
                draw: DrawKey { blend, vertex, ..draw_key(material, normal[0][3] < 0.0) },
                material: key,
                geometry: GeometryKey { model: mesh.mesh.id, revision: published.revision, geometry: part.geometry },
                order: u64::from(palette.map_or(0, |(p, _)| p.start)) << 32 | u64::from(mesh.entity.id()),
                part: part_index as u32,
            };
            let instance = InstanceGpu { model: matrix.to_cols_array_2d(), normal };
            let index_count = geometry.indices.len() as u32;
            #[cfg(feature = "shadows")]
            if casts && blend == BlendMode::Opaque {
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
            if blend == BlendMode::Opaque {
                if is_vm {
                    self.vm_seen.push(sort, instance, index_count);
                } else {
                    self.seen.push(sort, instance, index_count);
                }
            } else {
                let depth = -view.transform_point3(center).z;
                if is_vm {
                    self.vm_transparent.push(depth, sort, instance, index_count);
                } else {
                    self.transparent.push(depth, sort, instance, index_count);
                }
            }
        }
    }

    /// The camera's opaque instances and batches, transparent instances and batches, viewmodel
    /// opaque and transparent instances and batches, then directional cascade casters and active
    /// point-light face casters appended behind them in `instances`.
    #[cfg(feature = "shadows")]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn batch(
        &mut self,
        instances: &mut Vec<InstanceGpu>,
        batches: &mut Vec<Batch>,
        transparent_batches: &mut Vec<Batch>,
        transparent_depths: &mut Vec<f32>,
        has_particles: bool,
        vm_batches: &mut Vec<Batch>,
        vm_transparent_batches: &mut Vec<Batch>,
        vm_transparent_depths: &mut Vec<f32>,
        has_vm_particles: bool,
        casters: &mut Vec<Batch>,
        dir_count: usize,
        point_mask: &[bool; MAX_SHADOW_POINT_LIGHTS],
        cascade_ranges: &mut [(u32, u32); MAX_CASCADES],
        point_ranges: &mut [(u32, u32); MAX_SHADOW_POINT_LIGHTS * 6],
    ) {
        instances.clear();
        batches.clear();
        transparent_batches.clear();
        vm_batches.clear();
        vm_transparent_batches.clear();
        casters.clear();
        self.seen.batch(instances, batches);
        self.transparent.batch(instances, transparent_batches, transparent_depths, has_particles);
        self.vm_seen.batch(instances, vm_batches);
        self.vm_transparent.batch(instances, vm_transparent_batches, vm_transparent_depths, has_vm_particles);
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
    #[allow(clippy::too_many_arguments)]
    pub(super) fn batch(
        &mut self,
        instances: &mut Vec<InstanceGpu>,
        batches: &mut Vec<Batch>,
        transparent_batches: &mut Vec<Batch>,
        transparent_depths: &mut Vec<f32>,
        has_particles: bool,
        vm_batches: &mut Vec<Batch>,
        vm_transparent_batches: &mut Vec<Batch>,
        vm_transparent_depths: &mut Vec<f32>,
        has_vm_particles: bool,
        casters: &mut Vec<Batch>,
    ) {
        instances.clear();
        batches.clear();
        transparent_batches.clear();
        vm_batches.clear();
        vm_transparent_batches.clear();
        casters.clear();
        self.seen.batch(instances, batches);
        self.transparent.batch(instances, transparent_batches, transparent_depths, has_particles);
        self.vm_seen.batch(instances, vm_batches);
        self.vm_transparent.batch(instances, vm_transparent_batches, vm_transparent_depths, has_vm_particles);
    }
}

fn has_entity(list: &[efeengine_core::hecs::Entity], entity: efeengine_core::hecs::Entity) -> bool {
    list.binary_search_by_key(&entity.id(), |e| e.id()).is_ok_and(|at| list[at] == entity)
}

fn billboard_mode(scene: &Scene3DFrame, entity: efeengine_core::hecs::Entity) -> Option<u32> {
    let at = scene.billboards.binary_search_by_key(&entity.id(), |(e, _)| e.id()).ok()?;
    let (found, mode) = scene.billboards[at];
    (found == entity).then_some(mode)
}

fn billboard_world(world: Mat4, view: &Mat4, eye: Vec3, mode: u32) -> Mat4 {
    let translation = world.w_axis.truncate();
    let sx = world.x_axis.truncate().length();
    let sy = world.y_axis.truncate().length();
    let sz = world.z_axis.truncate().length();
    let cam_right = view.row(0).truncate().try_normalize().unwrap_or(Vec3::X);
    let cam_up = view.row(1).truncate().try_normalize().unwrap_or(Vec3::Y);
    let cam_back = view.row(2).truncate().try_normalize().unwrap_or(Vec3::Z);
    let (right, up, back) = if mode == Billboard::CYLINDRICAL_Y {
        let up = Vec3::Y;
        let to_eye = eye - translation;
        let to_eye_xz = Vec3::new(to_eye.x, 0.0, to_eye.z);
        let back = if to_eye_xz.is_finite() && to_eye_xz.length_squared() > 1e-12 {
            to_eye_xz.normalize()
        } else {
            let fallback_xz = Vec3::new(cam_back.x, 0.0, cam_back.z);
            if fallback_xz.is_finite() && fallback_xz.length_squared() > 1e-12 { fallback_xz.normalize() } else { Vec3::Z }
        };
        let right = up.cross(back).try_normalize().unwrap_or(Vec3::X);
        (right, up, back)
    } else {
        (cam_right, cam_up, cam_back)
    };
    Mat4::from_cols((right * sx).extend(0.0), (up * sy).extend(0.0), (back * sz).extend(0.0), translation.extend(1.0))
}

fn resolve_blend(scene: &Scene3DFrame, key: MaterialKey, material: &MaterialAsset) -> BlendMode {
    #[cfg(feature = "shader-registry")]
    if key.standalone
        && let Some(draw) = scene.shaders.materials.get(&key.owner)
    {
        return draw.blend;
    }
    let _ = (scene, key);
    material.blend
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
        blend: material.blend,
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

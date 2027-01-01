//! Extract navigation triangles from CPU-side model data without a GPU device.

use std::collections::BTreeSet;
use std::sync::Arc;

use efeengine_core::hecs::{Entity, World};
use efeengine_core::math::{Mat4, Quat, Vec3, Vec4};
use efeengine_core::prelude::{GlobalTransform3D, MeshHandle, Parent, PreviousTransform3D, Transform3D};
use efeengine_render3d::contract::PublishedModel;
use efeengine_render3d::{AnimationLayers, AnimationPlayer, AssetState, Assets3D, BoneSocket};

use super::error::{AdapterError, SkipReason};
use super::filter::SourceSelection;
use super::gather::{AdapterLimits, GatherJob, Next, Origin, Source, check_limit, hash_point};
use super::triangles::{NavTriangle, triangle};

/// Mark a scene entity as a static navigation source. This is a Rust ECS component.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NavStatic {
    /// Area assigned to all model triangles.
    pub area: u8,
    /// Fail extraction if the model or transform cannot contribute valid geometry.
    pub required: bool,
}

/// Capture all entities tagged with [`NavStatic`].
///
/// With the engine scheduler, call in `PostUpdate` after transform propagation
/// at `order::TRANSFORM` and asset publication. Without the scheduler (for example
/// in offline tools), the adapter can resolve authoritative `Transform3D` components.
pub fn capture(world: &World, assets: &Assets3D, limits: AdapterLimits) -> Result<GatherJob<NavTriangle>, AdapterError> {
    capture_selected(
        world,
        assets,
        limits,
        world
            .query::<(Entity, &NavStatic)>()
            .iter()
            .map(|(entity, tag)| (entity, SourceSelection { area: tag.area, required: tag.required, stable_id: None })),
    )
}

/// Capture entities chosen by the game. Pass an entity list or query any game-specific tag.
///
/// Each source pins the published asset revision. Loading is returned as an explicit
/// [`AdapterError::NotReady`] so a game can retry once its assets are ready.
pub fn capture_selected(
    world: &World,
    assets: &Assets3D,
    limits: AdapterLimits,
    selected: impl IntoIterator<Item = (Entity, SourceSelection)>,
) -> Result<GatherJob<NavTriangle>, AdapterError> {
    let snapshot = assets.snapshot();
    let mut job = GatherJob::new(limits, b"efe-nav/scene3d/1");
    for (entity, selection) in selected {
        let origin = Origin { entity: Some(entity), selection, shape: "scene model" };
        job.inspect(origin)?;
        let Ok(handle) = world.get::<&MeshHandle>(entity) else {
            job.skip(origin, SkipReason::Missing)?;
            continue;
        };
        let transform = match world_matrix(world, entity, origin) {
            Ok(value) => value,
            Err(AdapterError::Source { reason, .. }) => {
                job.skip(origin, reason)?;
                continue;
            }
            Err(error) => return Err(error),
        };
        let Some(asset) = snapshot.models.get(&handle.id) else {
            if matches!(assets.state(*handle), Some(AssetState::Loading)) {
                return Err(AdapterError::NotReady { entity, id: handle.id });
            }
            let reason = if matches!(assets.state(*handle), Some(AssetState::Failed(_))) {
                SkipReason::Invalid("model loading failed")
            } else {
                SkipReason::Missing
            };
            job.skip(origin, reason)?;
            continue;
        };
        let rig = &asset.model.rig;
        if !rig.clips.is_empty() || !rig.skins.is_empty() || !rig.skinned_nodes.is_empty() {
            job.skip(origin, SkipReason::Invalid("skinned or animated model"))?;
            continue;
        }
        let mut metadata = blake3::Hasher::new();
        hash_point(&mut metadata, transform.to_cols_array());
        let address = Arc::as_ptr(asset) as usize;
        job.push(
            origin,
            metadata,
            address,
            asset.clone(),
            ModelSource { origin, asset: asset.clone(), transform, part: 0, offset: 0, matrix: Mat4::IDENTITY, mirrored: false },
        )?;
    }
    Ok(job)
}

fn world_matrix(world: &World, entity: Entity, origin: Origin) -> Result<Mat4, AdapterError> {
    let mut seen = BTreeSet::new();
    let mut chain = Vec::new();
    let mut current = Some(entity);
    while let Some(node) = current {
        if !seen.insert(node) {
            return Err(origin.error(SkipReason::Invalid("scene hierarchy cycle")));
        }
        check_limit(origin, "hierarchy depth", 4096, seen.len())?;
        if !world.contains(node) {
            return Err(origin.error(SkipReason::Invalid("deleted scene ancestor")));
        }
        if world.get::<&PreviousTransform3D>(node).is_ok() {
            return Err(origin.error(SkipReason::Invalid("interpolated scene transform")));
        }
        if world.get::<&AnimationPlayer>(node).is_ok()
            || world.get::<&AnimationLayers>(node).is_ok()
            || world.get::<&BoneSocket>(node).is_ok()
        {
            return Err(origin.error(SkipReason::Invalid("animated scene transform")));
        }
        let Ok(local) = world.get::<&Transform3D>(node) else {
            if node == entity {
                return Err(origin.error(SkipReason::Invalid("scene model requires Transform3D")));
            }
            break;
        };
        let rotation = Quat::from_array(local.rotation);
        if !(1e-12..f32::MAX).contains(&rotation.length_squared()) {
            return Err(origin.error(SkipReason::Invalid("invalid scene rotation")));
        }
        let local = Mat4::from(local.affine());
        mirrored(local, origin)?;
        chain.push(local);
        current = world.get::<&Parent>(node).ok().and_then(|p| p.entity());
    }
    let matrix = world
        .get::<&GlobalTransform3D>(entity)
        .map_or_else(|_| chain.into_iter().rev().fold(Mat4::IDENTITY, |world, local| world * local), |global| global.to_mat4());
    mirrored(matrix, origin)?;
    Ok(matrix)
}

fn mirrored(matrix: Mat4, origin: Origin) -> Result<bool, AdapterError> {
    let det = matrix.as_dmat4().determinant();
    let affine = Vec4::new(matrix.x_axis.w, matrix.y_axis.w, matrix.z_axis.w, matrix.w_axis.w) == Vec4::W;
    if !matrix.is_finite() || !det.is_finite() || det == 0.0 || !affine {
        return Err(origin.error(SkipReason::Invalid("singular or non-finite affine model transform")));
    }
    Ok(det < 0.0)
}

struct ModelSource {
    origin: Origin,
    asset: Arc<PublishedModel>,
    transform: Mat4,
    part: usize,
    offset: usize,
    matrix: Mat4,
    mirrored: bool,
}

impl Source<NavTriangle> for ModelSource {
    fn next(&mut self) -> Result<Next<NavTriangle>, AdapterError> {
        let model = &self.asset.model;
        let Some(part) = model.parts.get(self.part) else { return Ok(Next::Done) };
        let invalid = |why| self.origin.error(SkipReason::Invalid(why));
        let geometry = model.geometries.get(part.geometry as usize).ok_or_else(|| invalid("model geometry index out of range"))?;
        if self.offset == 0 {
            if !geometry.skin.is_empty() {
                return Err(invalid("skinned model geometry"));
            }
            if geometry.indices.is_empty() || !geometry.indices.len().is_multiple_of(3) {
                return Err(invalid("incomplete model triangle list"));
            }
            let node = self.asset.node_globals.get(part.node as usize).ok_or_else(|| invalid("model node index out of range"))?;
            self.matrix = self.transform * Mat4::from_cols_array_2d(node);
            self.mirrored = mirrored(self.matrix, self.origin)?;
        }
        let vertex = |i: usize| {
            geometry
                .indices
                .get(i)
                .and_then(|&i| geometry.vertices.get(i as usize))
                .map(|v| self.matrix.transform_point3(Vec3::from_array(v.position)))
                .ok_or_else(|| invalid("model vertex index out of range"))
        };
        let mut vertices = [vertex(self.offset)?, vertex(self.offset + 1)?, vertex(self.offset + 2)?];
        if self.mirrored {
            vertices.swap(1, 2);
        }
        self.offset += 3;
        if self.offset == geometry.indices.len() {
            self.offset = 0;
            self.part += 1;
        }
        triangle(vertices, self.origin)
    }
}

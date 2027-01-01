use std::collections::{BTreeMap, BTreeSet};

use efeengine_core::hecs::{Entity, World};
use efeengine_core::prelude::Parent;

use super::error::{AdapterError, SkipReason};
use super::gather::{Origin, check_limit};

// Physics can break an invalid ECS cycle into a usable temporary pose. Reject a
// selected source in such a cycle instead of baking the arbitrary break point.
pub(super) fn invalid_hierarchy(
    world: &World,
    entity: Entity,
    origin: Origin,
    checked: &mut BTreeMap<Entity, Option<SkipReason>>,
) -> Result<Option<SkipReason>, AdapterError> {
    let mut path = BTreeSet::new();
    let mut current = Some(entity);
    let reason = loop {
        let Some(node) = current else { break None };
        if let Some(&cached) = checked.get(&node) {
            break cached;
        }
        if !path.insert(node) {
            break Some(SkipReason::Invalid("physics hierarchy cycle"));
        }
        check_limit(origin, "hierarchy depth", 4096, path.len())?;
        if !world.contains(node) {
            break Some(SkipReason::Invalid("deleted collider ancestor"));
        }
        current = world.get::<&Parent>(node).ok().and_then(|p| p.entity());
    };
    checked.extend(path.into_iter().map(|node| (node, reason)));
    Ok(reason)
}

// Rapier's 2D and 3D types are distinct. Expand the same selection and capture
// rules against each dimension's concrete types.
macro_rules! capture_colliders {
    ($job:ident, $world:expr, $physics:expr, $filter:expr, $component:ty, $kind:expr, $rotation:expr, $hooks:expr, $make:expr) => {{
        use super::error::SkipReason;
        use super::gather::{Origin, hash_point};
        use std::collections::BTreeSet;
        let mut seen = BTreeSet::new();
        let mut hierarchy = std::collections::BTreeMap::new();
        let required: BTreeSet<_> = $filter.required.iter().copied().collect();
        for (handle, collider) in $physics.colliders().iter() {
            let entity = $physics.collider_source_entity(handle);
            let shape = collider.shared_shape();
            let mut origin = Origin { entity, selection: Default::default(), shape: $kind(shape) };
            $job.inspect(origin)?;
            if let Some(e) = entity {
                seen.insert(e);
            }
            let Some(selection) = $filter.selection(entity, entity.is_some_and(|e| required.contains(&e))) else {
                $job.skip(origin, SkipReason::Filtered)?;
                continue;
            };
            origin.selection = selection;
            if let Some(e) = entity {
                if $physics.collider_handle(e) == Some(handle) && $world.get::<&$component>(e).is_err() {
                    $job.skip(origin, SkipReason::Missing)?;
                    continue;
                }
                if $physics.collider_sync_failed(e) {
                    $job.skip(origin, SkipReason::Invalid("physics rejected the collider or its transform"))?;
                    continue;
                }
            }
            let body = collider.parent().and_then(|h| $physics.bodies().get(h));
            if collider.parent().is_some() && body.is_none() {
                $job.skip(origin, SkipReason::Invalid("missing owning body"))?;
                continue;
            }
            let enabled = collider.is_enabled() && body.is_none_or(|b| b.is_enabled());
            if !enabled && (selection.required || !$filter.include_disabled) {
                $job.skip(origin, SkipReason::Disabled)?;
                continue;
            }
            let one_way = $hooks(collider);
            let groups = collider.collision_groups();
            if (collider.is_sensor() && !$filter.include_sensors)
                || (body.is_some_and(|b| b.is_dynamic()) && !$filter.include_dynamic)
                || (body.is_some_and(|b| b.is_kinematic()) && !$filter.include_kinematic)
                || (one_way && !$filter.include_one_way)
                || groups.memberships.bits() & $filter.mask == 0
                || groups.filter.bits() & $filter.memberships == 0
            {
                $job.skip(origin, SkipReason::Filtered)?;
                continue;
            }
            if let Some(e) = entity
                && $physics.collider_handle(e) == Some(handle)
                && let Some(why) = super::physics::invalid_hierarchy($world, e, origin, &mut hierarchy)?
            {
                $job.skip(origin, why)?;
                continue;
            }
            let pose = match (body, collider.position_wrt_parent()) {
                (Some(body), Some(local)) => *body.position() * *local,
                _ => *collider.position(),
            };
            if !pose.translation.is_finite() || !pose.rotation.is_finite() {
                $job.skip(origin, SkipReason::Invalid("non-finite physics pose"))?;
                continue;
            }
            let mut metadata = blake3::Hasher::new();
            hash_point(&mut metadata, pose.translation.to_array());
            hash_point(&mut metadata, $rotation(pose));
            metadata.update(&groups.memberships.bits().to_le_bytes());
            metadata.update(&groups.filter.bits().to_le_bytes());
            metadata.update(&[u8::from(enabled), u8::from(collider.is_sensor()), u8::from(one_way)]);
            let address = std::sync::Arc::as_ptr(&shape.0).cast::<()>() as usize;
            $job.push(origin, metadata, address, shape.clone(), $make(shape.clone(), pose, origin, one_way))?;
        }
        for e in
            $world.query::<(efeengine_core::hecs::Entity, &$component)>().iter().map(|(e, _)| e).chain($filter.required.iter().copied())
        {
            if seen.insert(e) {
                let mut origin = Origin { entity: Some(e), selection: Default::default(), shape: "ECS collider" };
                $job.inspect(origin)?;
                if let Some(selection) = $filter.selection(Some(e), required.contains(&e)) {
                    origin.selection = selection;
                    let reason = if $world.get::<&$component>(e).is_ok() {
                        SkipReason::Invalid("physics did not publish a collider")
                    } else {
                        SkipReason::Missing
                    };
                    $job.skip(origin, reason)?;
                } else {
                    $job.skip(origin, SkipReason::Filtered)?;
                }
            }
        }
    }};
}

pub(super) use capture_colliders;

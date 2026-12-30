//! Post-step writeback from Rapier body poses to ECS `Transform3D` components.

use std::collections::HashSet;

use efeengine_core::hecs::{Entity, World};
use efeengine_core::math::Vec3;
use efeengine_core::prelude::Transform3D;

use crate::components::RigidBodyType3D;
use crate::convert::{affine_bits, pose_from_rapier, transform_pose_bits, transform_to_local_affine, world_pose_to_local_transform};
use crate::hierarchy::LocalHierarchy;
use crate::warnings::WarnKind;
use crate::world::Physics3D;

/// Write simulated Rapier body world poses back to ECS `Transform3D` components (converting to
/// local space relative to `Parent` when present) and refresh the recorded pose bits so writebacks
/// are not misclassified as game-code teleports next step.
///
/// - Skips `Fixed` bodies and sleeping bodies (unless a body ancestor is awake).
/// - Processes parented bodies in topological (parent-before-child) order and updates each
///   parent's world affine after writeback so child bodies never receive stale pre-step poses.
/// - Reads `&Transform3D` immutably and only mutably borrows when bitwise `(position, rotation)`
///   differs, so unchanged bodies never stamp `Changed<Transform3D>` and `-0.0` vs `+0.0` never
///   loops.
pub(crate) fn write_back_transforms(physics: &mut Physics3D, world: &World) {
    // Fast flat path: zero sorting and zero hierarchy lookups when no body has a `Parent`.
    if physics.parented_bodies.is_empty() {
        for (&e, rec) in &mut physics.body_records {
            if rec.last_body.body_type == RigidBodyType3D::Fixed {
                continue;
            }
            let Some(rb) = physics.bodies.get(rec.handle) else { continue };
            if rb.is_sleeping() {
                continue;
            }
            let (world_pos, world_rot) = pose_from_rapier(rb.position());
            let Ok(cur) = world.get::<&Transform3D>(e) else { continue };
            let next = Transform3D { position: world_pos.to_array(), rotation: world_rot.to_array(), scale: cur.scale };
            let written_bits = transform_pose_bits(&next);
            let needs_write = transform_pose_bits(&cur) != written_bits;
            drop(cur);
            if needs_write && let Ok(mut slot) = world.get::<&mut Transform3D>(e) {
                *slot = next;
            }
            physics.warnings.clear(e, WarnKind::WritebackPose);
            rec.last_local_pose = Some(written_bits);
            rec.last_parent_bits = None;
        }
        return;
    }

    // Collect non-Fixed awake bodies, plus any sleeping body descended from an awake body so
    // its local `Transform3D` stays synchronized relative to its moving parent body.
    let mut candidates: HashSet<Entity> = HashSet::new();
    let mut awake_queue: Vec<Entity> = Vec::new();
    for (&e, rec) in &physics.body_records {
        if rec.last_body.body_type == RigidBodyType3D::Fixed {
            continue;
        }
        if let Some(rb) = physics.bodies.get(rec.handle)
            && !rb.is_sleeping()
        {
            candidates.insert(e);
            awake_queue.push(e);
        }
    }
    while let Some(cur) = awake_queue.pop() {
        if let Some(children) = physics.physics_children.get(&cur) {
            for &ch in children {
                if physics.body_records.contains_key(&ch) && candidates.insert(ch) {
                    awake_queue.push(ch);
                }
            }
        }
    }
    if candidates.is_empty() {
        return;
    }

    // Resolve hierarchy ONLY for candidate bodies that participate in a parented chain.
    let mut seeds: Vec<Entity> = candidates.iter().copied().filter(|e| physics.parented_bodies.contains(e)).collect();
    if seeds.is_empty() {
        for e in candidates {
            write_single_root_body(physics, world, e);
        }
        return;
    }
    for &e in &candidates {
        if physics.physics_children.contains_key(&e) {
            seeds.push(e);
        }
    }

    let mut hier = LocalHierarchy::resolve(world, seeds);
    let in_hier: HashSet<Entity> = hier.topo_order().iter().copied().collect();
    for &e in &candidates {
        if !in_hier.contains(&e) {
            write_single_root_body(physics, world, e);
        }
    }

    // Walk in topological (parent-before-child) order, updating each node's world affine immediately
    // after writeback (and propagating through intermediate non-body nodes) before converting children.
    let order: Vec<Entity> = hier.topo_order().to_vec();
    for e in order {
        let parent_world = hier.parent_world(e);
        if candidates.contains(&e) {
            let Some(rec) = physics.body_records.get(&e) else { continue };
            let Some(rb) = physics.bodies.get(rec.handle) else { continue };
            let (world_pos, world_rot) = pose_from_rapier(rb.position());
            let parent_bits = parent_world.map(affine_bits);

            let Ok(cur) = world.get::<&Transform3D>(e) else { continue };
            let local_scale = Vec3::from_array(cur.scale);
            let next = match parent_world {
                Some(pw) => match world_pose_to_local_transform(pw, world_pos, world_rot, local_scale) {
                    Ok(t) => {
                        physics.warnings.clear(e, WarnKind::WritebackPose);
                        t
                    }
                    Err(err) => {
                        physics.warnings.warn_once(
                            e,
                            WarnKind::WritebackPose,
                            &format!("Physics3D failed to convert world pose to local for entity {e:?}: {err}"),
                        );
                        continue;
                    }
                },
                None => {
                    physics.warnings.clear(e, WarnKind::WritebackPose);
                    Transform3D { position: world_pos.to_array(), rotation: world_rot.to_array(), scale: cur.scale }
                }
            };
            let written_bits = transform_pose_bits(&next);
            let needs_write = transform_pose_bits(&cur) != written_bits;
            drop(cur);
            if needs_write && let Ok(mut slot) = world.get::<&mut Transform3D>(e) {
                *slot = next;
            }
            if let Ok((new_local, _)) = transform_to_local_affine(&next) {
                let new_world = parent_world.map_or(new_local, |pw| pw * new_local);
                hier.set_world_affine(e, new_world);
            }
            if let Some(rec_mut) = physics.body_records.get_mut(&e) {
                rec_mut.last_local_pose = Some(written_bits);
                rec_mut.last_parent_bits = parent_bits;
            }
        } else {
            let local = hier.local_affine(e);
            let new_world = parent_world.map_or(local, |pw| pw * local);
            hier.set_world_affine(e, new_world);
        }
    }
}

fn write_single_root_body(physics: &mut Physics3D, world: &World, e: Entity) {
    let Some(rec) = physics.body_records.get_mut(&e) else { return };
    let Some(rb) = physics.bodies.get(rec.handle) else { return };
    let (world_pos, world_rot) = pose_from_rapier(rb.position());
    let Ok(cur) = world.get::<&Transform3D>(e) else { return };
    let next = Transform3D { position: world_pos.to_array(), rotation: world_rot.to_array(), scale: cur.scale };
    let written_bits = transform_pose_bits(&next);
    let needs_write = transform_pose_bits(&cur) != written_bits;
    drop(cur);
    if needs_write && let Ok(mut slot) = world.get::<&mut Transform3D>(e) {
        *slot = next;
    }
    physics.warnings.clear(e, WarnKind::WritebackPose);
    rec.last_local_pose = Some(written_bits);
    rec.last_parent_bits = None;
}

//! Post-step writeback from Rapier body poses to ECS `Transform3D` components.

use std::collections::{HashMap, HashSet};

use efeengine_core::ecs::entity_from_bits;
use efeengine_core::hecs::{Entity, World};
use efeengine_core::math::Vec3;
use efeengine_core::prelude::{Parent, PreviousTransform3D, Transform3D};

use crate::components::RigidBodyType3D;
use crate::convert::{affine_bits, pose_from_rapier, transform_pose_bits, transform_to_local_affine, world_pose_to_local_transform};
use crate::warnings::WarnKind;
use crate::world::Physics3D;

/// Write simulated Rapier body world poses back to ECS `Transform3D` components (converting to
/// local space relative to `Parent` when present) and refresh the recorded pose bits so writebacks
/// are not misclassified as game-code teleports next step.
///
/// - Drains bodies teleported by [`Physics3D::set_body_position`] and clears
///   `PreviousTransform3D::valid` so `capture_previous_transforms_3d` (which runs earlier in
///   `FixedUpdate`) cannot interpolate from the stale pre-teleport `Transform3D`.
/// - Skips `Fixed` bodies and sleeping bodies (unless a body ancestor is awake, traversing through
///   non-body intermediates as well).
/// - Processes parented bodies in topological (parent-before-child) order and updates each
///   parent's world affine after writeback so child bodies never receive stale pre-step poses.
/// - Never overwrites an invalid parented body with a world-space pose.
/// - Reads `&Transform3D` immutably and only mutably borrows when bitwise `(position, rotation)`
///   differs, so unchanged bodies never stamp `Changed<Transform3D>`.
pub(crate) fn write_back_transforms(physics: &mut Physics3D, world: &World) {
    if !physics.teleported_bodies.is_empty() {
        let mut teleported = std::mem::take(&mut physics.teleported_bodies);
        for e in teleported.drain() {
            if let Ok(mut prev) = world.get::<&mut PreviousTransform3D>(e) {
                prev.valid = false;
            }
        }
        physics.teleported_bodies = teleported;
    }

    // Fast flat path: iterate only Rapier's awake island so sleeping and fixed bodies cost zero.
    if !physics.has_parented_bodies {
        for handle in physics.islands.active_bodies() {
            let Some(rb) = physics.bodies.get(handle) else { continue };
            if rb.is_sleeping() || rb.is_fixed() {
                continue;
            }
            let Some(e) = entity_from_bits(rb.user_data as u64) else { continue };
            let Some(rec) = physics.body_records.get_mut(&e) else { continue };
            if rec.handle != handle || rec.last_body.body_type == RigidBodyType3D::Fixed {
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
            rec.pending_kinematic_pose = false;
        }
        return;
    }

    // Collect non-Fixed awake bodies from Rapier's awake island.
    let mut candidates: HashSet<Entity> = HashSet::new();
    let mut awake_queue: Vec<Entity> = Vec::new();
    for handle in physics.islands.active_bodies() {
        let Some(rb) = physics.bodies.get(handle) else { continue };
        if rb.is_sleeping() || rb.is_fixed() {
            continue;
        }
        let Some(e) = entity_from_bits(rb.user_data as u64) else { continue };
        if let Some(rec) = physics.body_records.get(&e)
            && rec.handle == handle
            && rec.last_body.body_type != RigidBodyType3D::Fixed
        {
            candidates.insert(e);
            awake_queue.push(e);
        }
    }
    if candidates.is_empty() {
        return;
    }

    // Build parent -> children edges for all live parented bodies (including intermediate non-body
    // and fixed nodes) so awake parents wake writeback of sleeping descendant bodies through any
    // intermediate entity.
    let mut children: HashMap<Entity, Vec<Entity>> = HashMap::new();
    let mut walked: HashSet<Entity> = HashSet::new();
    for (&e, rec) in physics.body_records.iter() {
        if rec.raw_parent.is_none() {
            continue;
        }
        let mut cur = e;
        while walked.insert(cur) {
            let Some(p) = world.get::<&Parent>(cur).ok().and_then(|p| p.entity()) else {
                break;
            };
            children.entry(p).or_default().push(cur);
            cur = p;
        }
    }

    let mut visited_bfs: HashSet<Entity> = awake_queue.iter().copied().collect();
    while let Some(cur) = awake_queue.pop() {
        if let Some(kids) = children.get(&cur) {
            for &ch in kids {
                if visited_bfs.insert(ch) {
                    if let Some(rec) = physics.body_records.get(&ch)
                        && rec.last_body.body_type != RigidBodyType3D::Fixed
                    {
                        candidates.insert(ch);
                    }
                    awake_queue.push(ch);
                }
            }
        }
    }

    // Resolve hierarchy ONLY for candidate bodies and their ancestors.
    let any_parented_candidate = candidates.iter().any(|e| physics.body_records.get(e).is_some_and(|r| r.raw_parent.is_some()));
    if !any_parented_candidate {
        for e in candidates {
            write_single_root_body(physics, world, e);
        }
        return;
    }

    // When `sync` detected a `Parent` cycle, reuse its resolved hierarchy directly so cycle
    // breaking stays identical between sync and writeback (re-resolving from `candidates` alone
    // could omit a lower-id collider-only or sleeping entity and break the cycle at a different
    // node, causing infinite drift on every step).
    if !physics.hier.parent_cycle {
        physics.hier.resolve(world, candidates.iter().copied());
    }
    let in_hier: HashSet<Entity> = physics.hier.topo_order().iter().copied().collect();
    for &e in &candidates {
        if !in_hier.contains(&e) && !physics.hier.is_invalid(e) && physics.body_records.get(&e).is_some_and(|r| r.raw_parent.is_none()) {
            write_single_root_body(physics, world, e);
        }
    }

    // Walk in topological (parent-before-child) order, updating each node's world affine immediately
    // after writeback (and propagating through intermediate non-body nodes) before converting children.
    let order: Vec<Entity> = physics.hier.topo_order().to_vec();
    let pass_gen = physics.sync_gen;
    for e in order {
        let parent_world = physics.hier.parent_world(e);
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
                            pass_gen,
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
                physics.hier.set_world_affine(e, new_world);
            }
            if let Some(rec_mut) = physics.body_records.get_mut(&e) {
                rec_mut.last_local_pose = Some(written_bits);
                rec_mut.last_parent_bits = parent_bits;
                rec_mut.pending_kinematic_pose = false;
            }
        } else {
            let local = physics.hier.local_affine(e);
            let new_world = parent_world.map_or(local, |pw| pw * local);
            physics.hier.set_world_affine(e, new_world);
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
    rec.pending_kinematic_pose = false;
}

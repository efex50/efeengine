//! Post-step writeback from Rapier body poses to ECS `Transform` components, plus 2D
//! [`PreviousTransform`] snapshot capture and `PostUpdate` interpolation.

use std::collections::{HashMap, HashSet};

use efeengine_core::ecs::entity_from_bits;
use efeengine_core::hecs::{Entity, World};
use efeengine_core::math::Affine2;
use efeengine_core::prelude::{GlobalTransform, Parent, Transform};

use crate::components::{PreviousTransform, RigidBodyType2D, interpolate_transform_2d};
use crate::convert::{affine_bits, pose_from_rapier, transform_pose_bits, transform_to_local_affine, world_pose_to_local_transform};
use crate::warnings::WarnKind;
use crate::world::Physics2D;

/// Snapshot local `Transform` and effective 2D parent for every entity carrying [`PreviousTransform`].
/// Runs in `FixedUpdate` at `order::INPUT` (matching `capture_previous_transforms_3d`).
pub(crate) fn capture_previous_transforms_2d(world: &World) {
    let mut any = false;
    for a in world.archetypes() {
        any |= a.has::<PreviousTransform>();
    }
    if !any {
        return;
    }
    let updates: Vec<(Entity, Transform, Option<Entity>)> = world
        .query::<(Entity, &Transform, Option<&Parent>)>()
        .with::<&PreviousTransform>()
        .iter()
        .map(|(e, t, p)| (e, *t, p.and_then(Parent::entity)))
        .collect();
    for (e, t, raw_parent) in updates {
        let parent = raw_parent.filter(|&pe| world.get::<&Transform>(pe).is_ok());
        if let Ok(mut prev) = world.get::<&mut PreviousTransform>(e) {
            prev.previous = t;
            prev.valid = true;
            prev.parent = parent;
        }
    }
}

/// Apply [`PreviousTransform`] interpolation to `GlobalTransform` (and descendants) in `PostUpdate`
/// at `order::TRANSFORM + 1`, using `GlobalTransform::pre_transform`. Never modifies `Transform`.
pub(crate) fn interpolate_previous_transforms_2d(world: &World, alpha: f32) {
    let mut any = false;
    for a in world.archetypes() {
        any |= a.has::<PreviousTransform>();
    }
    if !any {
        return;
    }

    let mut nodes: Vec<(Entity, Transform, Option<Entity>)> =
        world.query::<(Entity, &Transform, Option<&Parent>)>().iter().map(|(e, t, p)| (e, *t, p.and_then(Parent::entity))).collect();
    nodes.sort_by_key(|(e, _, _)| e.id());
    let n = nodes.len();
    let index = |e: Entity| nodes.binary_search_by_key(&e.id(), |x| x.0.id()).ok().filter(|&i| nodes[i].0 == e);
    let mut parent_idx: Vec<Option<usize>> = nodes.iter().map(|(_, _, p)| p.and_then(index)).collect();

    // Break cycles deterministically in the same order as core's `propagate_transforms`.
    let mut state = vec![0u8; n];
    let mut order = Vec::with_capacity(n);
    let mut stack = Vec::new();
    for start in 0..n {
        if state[start] == 2 {
            continue;
        }
        stack.clear();
        let mut cur = Some(start);
        while let Some(i) = cur {
            match state[i] {
                2 => break,
                1 => {
                    parent_idx[i] = None;
                    if let Some(pos) = stack.iter().position(|&x| x == i) {
                        stack.remove(pos);
                        stack.push(i);
                    }
                    break;
                }
                _ => {
                    state[i] = 1;
                    stack.push(i);
                    cur = parent_idx[i];
                }
            }
        }
        while let Some(i) = stack.pop() {
            order.push(i);
            state[i] = 2;
        }
    }

    let mut interp_global = vec![Affine2::IDENTITY; n];
    let mut dirty = vec![false; n];
    for &i in &order {
        let (e, raw, _) = nodes[i];
        let eff_parent = parent_idx[i].map(|p| nodes[p].0);
        let parent_dirty = parent_idx[i].is_some_and(|p| dirty[p]);
        let (local, self_dirty) = match world.get::<&PreviousTransform>(e) {
            Ok(prev) if prev.valid && prev.parent == eff_parent => {
                let within_snap = prev.snap_distance.is_none_or(|max| {
                    let dist = prev.previous.position.distance(raw.position);
                    dist.is_finite() && dist <= max
                });
                if within_snap { (interpolate_transform_2d(prev.previous, raw, alpha).affine(), true) } else { (raw.affine(), false) }
            }
            _ => (raw.affine(), false),
        };
        dirty[i] = self_dirty || parent_dirty;
        interp_global[i] = match parent_idx[i] {
            Some(p) => interp_global[p] * local,
            None => local,
        };
        if dirty[i]
            && let Ok(mut g) = world.get::<&mut GlobalTransform>(e)
        {
            let cur = g.affine();
            let det = cur.matrix2.determinant();
            if det.is_finite() && det.abs() > 1e-12 {
                let delta = interp_global[i] * cur.inverse();
                if delta.matrix2.x_axis.is_finite() && delta.matrix2.y_axis.is_finite() && delta.translation.is_finite() {
                    g.pre_transform(delta);
                }
            }
        }
    }
}

/// Write simulated Rapier body world poses back to ECS `Transform` components and refresh the
/// recorded pose bits so writebacks are not misclassified as game-code teleports next step.
pub(crate) fn write_back_transforms(physics: &mut Physics2D, world: &World) {
    if !physics.teleported_bodies.is_empty() {
        let mut teleported = std::mem::take(&mut physics.teleported_bodies);
        for e in teleported.drain() {
            if let Ok(mut prev) = world.get::<&mut PreviousTransform>(e) {
                prev.valid = false;
            }
        }
        physics.teleported_bodies = teleported;
    }

    if !physics.has_parented_bodies {
        for handle in physics.islands.active_bodies() {
            let Some(rb) = physics.bodies.get(handle) else { continue };
            if rb.is_sleeping() || rb.is_fixed() {
                continue;
            }
            let Some(e) = entity_from_bits(rb.user_data as u64) else { continue };
            let Some(rec) = physics.body_records.get_mut(&e) else { continue };
            if rec.handle != handle || rec.last_body.body_type == RigidBodyType2D::Fixed {
                continue;
            }
            let (world_pos, world_rot) = pose_from_rapier(rb.position());
            let Ok(cur) = world.get::<&Transform>(e) else { continue };
            let next = Transform { position: world_pos, rotation: world_rot, scale: cur.scale };
            let written_bits = transform_pose_bits(&next);
            let needs_write = transform_pose_bits(&cur) != written_bits;
            drop(cur);
            if needs_write && let Ok(mut slot) = world.get::<&mut Transform>(e) {
                *slot = next;
            }
            physics.warnings.clear(e, WarnKind::WritebackPose);
            rec.last_local_pose = Some(written_bits);
            rec.last_parent_bits = None;
            rec.pending_kinematic_pose = false;
        }
        return;
    }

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
            && rec.last_body.body_type != RigidBodyType2D::Fixed
        {
            candidates.insert(e);
            awake_queue.push(e);
        }
    }
    if candidates.is_empty() {
        return;
    }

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
                        && rec.last_body.body_type != RigidBodyType2D::Fixed
                    {
                        candidates.insert(ch);
                    }
                    awake_queue.push(ch);
                }
            }
        }
    }

    let any_parented_candidate = candidates.iter().any(|e| physics.body_records.get(e).is_some_and(|r| r.raw_parent.is_some()));
    if !any_parented_candidate {
        for e in candidates {
            write_single_root_body(physics, world, e);
        }
        return;
    }

    if !physics.hier.parent_cycle {
        physics.hier.resolve(world, candidates.iter().copied());
    }
    let in_hier: HashSet<Entity> = physics.hier.topo_order().iter().copied().collect();
    for &e in &candidates {
        if !in_hier.contains(&e) && !physics.hier.is_invalid(e) && physics.body_records.get(&e).is_some_and(|r| r.raw_parent.is_none()) {
            write_single_root_body(physics, world, e);
        }
    }

    let order: Vec<Entity> = physics.hier.topo_order().to_vec();
    let pass_gen = physics.sync_gen;
    for e in order {
        let parent_world = physics.hier.parent_world(e);
        if candidates.contains(&e) {
            let Some(rec) = physics.body_records.get(&e) else { continue };
            let Some(rb) = physics.bodies.get(rec.handle) else { continue };
            let (world_pos, world_rot) = pose_from_rapier(rb.position());
            let parent_bits = parent_world.map(affine_bits);

            let Ok(cur) = world.get::<&Transform>(e) else { continue };
            let local_scale = cur.scale;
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
                            &format!("Physics2D failed to convert world pose to local for entity {e:?}: {err}"),
                            pass_gen,
                        );
                        continue;
                    }
                },
                None => {
                    physics.warnings.clear(e, WarnKind::WritebackPose);
                    Transform { position: world_pos, rotation: world_rot, scale: cur.scale }
                }
            };
            let written_bits = transform_pose_bits(&next);
            let needs_write = transform_pose_bits(&cur) != written_bits;
            drop(cur);
            if needs_write && let Ok(mut slot) = world.get::<&mut Transform>(e) {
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

fn write_single_root_body(physics: &mut Physics2D, world: &World, e: Entity) {
    let Some(rec) = physics.body_records.get_mut(&e) else { return };
    let Some(rb) = physics.bodies.get(rec.handle) else { return };
    let (world_pos, world_rot) = pose_from_rapier(rb.position());
    let Ok(cur) = world.get::<&Transform>(e) else { return };
    let next = Transform { position: world_pos, rotation: world_rot, scale: cur.scale };
    let written_bits = transform_pose_bits(&next);
    let needs_write = transform_pose_bits(&cur) != written_bits;
    drop(cur);
    if needs_write && let Ok(mut slot) = world.get::<&mut Transform>(e) {
        *slot = next;
    }
    physics.warnings.clear(e, WarnKind::WritebackPose);
    rec.last_local_pose = Some(written_bits);
    rec.last_parent_bits = None;
    rec.pending_kinematic_pose = false;
}

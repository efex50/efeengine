//! Incremental synchronization between ECS (`Transform3D`, `Parent`, `RigidBody3D`, `Collider3D`)
//! and Rapier's body/collider sets.
//!
//! Uses a single `last_sync_tick` stored on [`Physics3D`], O(num_archetypes) removal checks, and
//! targeted `Parent` resolution (`hierarchy.rs`) so unchanged static colliders, sleeping dynamic
//! bodies, and unrelated non-physics `Transform3D` entities pay close to zero cost per frame.

use std::collections::HashSet;

use efeengine_core::ecs::{ComponentId, entity_to_bits};
use efeengine_core::hecs::{Changed, Entity, World};
use efeengine_core::prelude::{Parent, Transform3D};
use rapier3d::dynamics::{RigidBodyActivation, RigidBodyBuilder};
use rapier3d::math::Pose;

use crate::components::{Collider3D, RigidBody3D, RigidBodyType3D};
use crate::convert::{affine_bits, affine_to_pose_scale, pose_to_rapier, transform_pose_bits, transform_to_local_affine, vec3_to_rapier};
use crate::hierarchy::LocalHierarchy;
use crate::records::{BodyRecord, WatchedAncestor};
use crate::sync_colliders::sync_dirty_colliders;
use crate::sync_index::{
    collect_descendants, refresh_hierarchy_index, remove_body_entity, remove_collider_entity, set_parented_body, to_rapier_body_type,
    to_rapier_locked_axes, update_body_transform_count, validate_body,
};
use crate::warnings::WarnKind;
use crate::world::Physics3D;

impl Physics3D {
    /// Synchronize ECS entities (`RigidBody3D`, `Collider3D`, `Transform3D`, `Parent`) into Rapier
    /// and immediately refresh broad-phase AABBs so spatial queries see additions, moves, and
    /// removals right away.
    ///
    /// Called automatically by [`Physics3DPlugin`](crate::Physics3DPlugin) in `PreUpdate` and
    /// before stepping in `FixedUpdate`. Call it manually if you spawn or edit colliders outside
    /// the schedule and want to query them immediately.
    ///
    /// Note: removed colliders remain in the internal entity map and broad-phase until
    /// [`step_raw`](Self::step_raw) runs so removal `Stopped`/`Exited` events can still resolve
    /// both entities.
    pub fn sync(&mut self, world: &World) {
        sync_world(self, world, false);
    }
}

/// System entry point called by [`Physics3DPlugin`](crate::Physics3DPlugin), advancing the single
/// shared `last_sync_tick` stored on [`Physics3D`].
pub(crate) fn sync_world_system(physics: &mut Physics3D, world: &World) {
    sync_world(physics, world, true);
}

fn sync_world(physics: &mut Physics3D, world: &World, advance_tick: bool) {
    let this_run = world.change_tick();
    let all_tracked = world.is_tracked(ComponentId::of::<RigidBody3D>())
        && world.is_tracked(ComponentId::of::<Collider3D>())
        && world.is_tracked(ComponentId::of::<Transform3D>())
        && world.is_tracked(ComponentId::of::<Parent>());
    let since = if all_tracked {
        physics.last_sync_tick.filter(|&t| t != this_run).map(|mut t| {
            t.check_tick(this_run);
            t
        })
    } else {
        None
    };

    let mut dirty_bodies: HashSet<Entity> = HashSet::new();
    let mut dirty_colliders: HashSet<Entity> = HashSet::new();
    let mut spec_changed_colliders: HashSet<Entity> = HashSet::new();
    let mut dead_bodies: Vec<Entity> = Vec::new();
    let mut dead_colliders: Vec<Entity> = Vec::new();
    let mut refresh_ancestors = false;

    if let Some(last_tick) = since {
        // O(num_archetypes) counts for exact pigeonhole removal detection.
        let (mut arch_bodies, mut arch_cols, mut arch_bodies_t, mut arch_cols_t, mut arch_bodies_p, mut arch_cols_p) =
            (0usize, 0, 0, 0, 0, 0);
        for a in world.archetypes() {
            let n = a.len() as usize;
            let has_b = a.has::<RigidBody3D>();
            let has_c = a.has::<Collider3D>();
            if has_b {
                arch_bodies += n;
                if a.has::<Transform3D>() {
                    arch_bodies_t += n;
                }
                if a.has::<Parent>() {
                    arch_bodies_p += n;
                }
            }
            if has_c {
                arch_cols += n;
                if a.has::<Transform3D>() {
                    arch_cols_t += n;
                }
                if a.has::<Parent>() {
                    arch_cols_p += n;
                }
            }
        }

        let mut saw_new_body = false;
        let mut saw_new_col = false;
        let mut saw_body_t_gain = false;
        let mut saw_col_t_gain = false;
        let mut saw_body_p_gain = false;
        let mut saw_col_p_gain = false;

        // Tracked component change queries (skip all non-physics archetypes in O(1)).
        for (e, ()) in &mut world.query::<(Entity, Changed<RigidBody3D>)>().with::<&RigidBody3D>().with_ticks(last_tick, this_run) {
            dirty_bodies.insert(e);
            if !physics.body_records.contains_key(&e) && !physics.skipped_bodies.contains_key(&e) {
                saw_new_body = true;
            } else if world.is_added::<RigidBody3D>(e, last_tick).unwrap_or(false) {
                dead_bodies.push(e);
            }
        }
        for (e, ()) in &mut world.query::<(Entity, Changed<Collider3D>)>().with::<&Collider3D>().with_ticks(last_tick, this_run) {
            dirty_colliders.insert(e);
            spec_changed_colliders.insert(e);
            if !physics.collider_records.contains_key(&e) && !physics.skipped_colliders.contains_key(&e) {
                saw_new_col = true;
            } else if world.is_added::<Collider3D>(e, last_tick).unwrap_or(false) {
                dead_colliders.push(e);
            }
        }
        for (e, ()) in &mut world.query::<(Entity, Changed<Transform3D>)>().with::<&RigidBody3D>().with_ticks(last_tick, this_run) {
            dirty_bodies.insert(e);
            let old_has = physics.body_records.get(&e).map(|r| r.has_transform).or_else(|| physics.skipped_bodies.get(&e).copied());
            if old_has == Some(false) {
                saw_body_t_gain = true;
            }
        }
        for (e, ()) in &mut world.query::<(Entity, Changed<Transform3D>)>().with::<&Collider3D>().with_ticks(last_tick, this_run) {
            dirty_colliders.insert(e);
            let old_has = physics.collider_records.get(&e).map(|r| r.has_transform).or_else(|| physics.skipped_colliders.get(&e).copied());
            if old_has == Some(false) {
                saw_col_t_gain = true;
            }
        }
        for (e, ()) in &mut world.query::<(Entity, Changed<Parent>)>().with::<&RigidBody3D>().with_ticks(last_tick, this_run) {
            dirty_bodies.insert(e);
            refresh_ancestors = true;
            if !physics.parented_bodies.contains(&e) {
                saw_body_p_gain = true;
            }
        }
        for (e, ()) in &mut world.query::<(Entity, Changed<Parent>)>().with::<&Collider3D>().with_ticks(last_tick, this_run) {
            dirty_colliders.insert(e);
            refresh_ancestors = true;
            if !physics.parented_colliders.contains(&e) {
                saw_col_p_gain = true;
            }
        }

        // Check watched non-physics ancestors (empty in flat worlds; never scans unrelated Transform3Ds).
        if !physics.watched_ancestors.is_empty() {
            let mut moved_ancestors = Vec::new();
            let anc_keys: Vec<(Entity, WatchedAncestor)> = physics.watched_ancestors.iter().map(|(&e, &w)| (e, w)).collect();
            for (anc, prev) in anc_keys {
                let cur_has_t = world.get::<&Transform3D>(anc).is_ok();
                let cur_parent = world.get::<&Parent>(anc).ok().and_then(|p| p.entity());
                let struct_changed = cur_has_t != prev.has_transform || cur_parent != prev.parent;
                if struct_changed {
                    refresh_ancestors = true;
                    moved_ancestors.push(anc);
                    continue;
                }
                if cur_has_t && world.is_changed::<Transform3D>(anc, last_tick).unwrap_or(true) {
                    let cur_bits = match world.get::<&Transform3D>(anc) {
                        Ok(t) => match transform_to_local_affine(&t) {
                            Ok((aff, _)) => {
                                physics.warnings.clear(anc, WarnKind::Transform);
                                Some(affine_bits(aff))
                            }
                            Err(err) => {
                                physics.warnings.warn_once(
                                    anc,
                                    WarnKind::Transform,
                                    &format!("Physics3D ignored invalid Transform3D on entity {anc:?}: {err}"),
                                );
                                None
                            }
                        },
                        Err(_) => None,
                    };
                    if cur_bits != prev.last_local_bits {
                        if let Some(entry) = physics.watched_ancestors.get_mut(&anc) {
                            entry.last_local_bits = cur_bits;
                        }
                        moved_ancestors.push(anc);
                    }
                }
            }
            for anc in moved_ancestors {
                collect_descendants(physics, anc, &mut dirty_bodies, &mut dirty_colliders);
            }
        }

        if saw_new_body || arch_bodies != physics.body_records.len() + physics.skipped_bodies.len() {
            for &e in physics.body_records.keys().chain(physics.skipped_bodies.keys()) {
                if world.get::<&RigidBody3D>(e).is_err() {
                    dead_bodies.push(e);
                }
            }
        }
        if saw_new_col || arch_cols != physics.collider_records.len() + physics.skipped_colliders.len() {
            for &e in physics.collider_records.keys().chain(physics.skipped_colliders.keys()) {
                if world.get::<&Collider3D>(e).is_err() {
                    dead_colliders.push(e);
                }
            }
        }
        if saw_body_t_gain || arch_bodies_t != physics.body_with_transform_count {
            for (&e, r) in &physics.body_records {
                if r.has_transform && world.get::<&Transform3D>(e).is_err() {
                    dirty_bodies.insert(e);
                }
            }
            for (&e, &has_t) in &physics.skipped_bodies {
                if has_t && world.get::<&Transform3D>(e).is_err() {
                    dirty_bodies.insert(e);
                }
            }
        }
        if saw_col_t_gain || arch_cols_t != physics.collider_with_transform_count {
            for (&e, r) in &physics.collider_records {
                if r.has_transform && world.get::<&Transform3D>(e).is_err() {
                    dirty_colliders.insert(e);
                }
            }
            for (&e, &has_t) in &physics.skipped_colliders {
                if has_t && world.get::<&Transform3D>(e).is_err() {
                    dirty_colliders.insert(e);
                }
            }
        }
        if saw_body_p_gain || arch_bodies_p != physics.parented_bodies.len() {
            let lost: Vec<Entity> = physics.parented_bodies.iter().copied().filter(|&e| world.get::<&Parent>(e).is_err()).collect();
            for e in lost {
                dirty_bodies.insert(e);
                refresh_ancestors = true;
            }
        }
        if saw_col_p_gain || arch_cols_p != physics.parented_colliders.len() {
            let lost: Vec<Entity> = physics.parented_colliders.iter().copied().filter(|&e| world.get::<&Parent>(e).is_err()).collect();
            for e in lost {
                dirty_colliders.insert(e);
                refresh_ancestors = true;
            }
        }
    } else {
        // Full scan path (first sync, untracked raw World, or manual sync on an unchanged tick).
        let mut live_body_set = HashSet::new();
        for e in &mut world.query::<Entity>().with::<&RigidBody3D>() {
            live_body_set.insert(e);
            dirty_bodies.insert(e);
        }
        let mut live_col_set = HashSet::new();
        for e in &mut world.query::<Entity>().with::<&Collider3D>() {
            live_col_set.insert(e);
            dirty_colliders.insert(e);
            spec_changed_colliders.insert(e);
        }
        for &e in physics.body_records.keys().chain(physics.skipped_bodies.keys()) {
            if !live_body_set.contains(&e) {
                dead_bodies.push(e);
            }
        }
        for &e in physics.collider_records.keys().chain(physics.skipped_colliders.keys()) {
            if !live_col_set.contains(&e) {
                dead_colliders.push(e);
            }
        }
        refresh_ancestors = true;
    }

    // Ultra-fast idle exit: nothing changed anywhere in the physics world.
    if dirty_bodies.is_empty() && dirty_colliders.is_empty() && dead_bodies.is_empty() && dead_colliders.is_empty() && !refresh_ancestors {
        if advance_tick {
            physics.last_sync_tick = Some(this_run);
        }
        return;
    }

    // 1. Remove despawned / component-removed / re-added colliders (keeping `collider_entities`
    //    alive until `step_raw` finishes so removal `Stopped`/`Exited` events still resolve).
    dead_colliders.sort_by_key(|e| e.id());
    dead_colliders.dedup();
    for e in dead_colliders {
        remove_collider_entity(physics, e);
        refresh_ancestors = true;
    }

    // 2. Remove despawned / component-removed / re-added bodies and mark descendants dirty so
    //    child colliders re-attach to a grandparent body or detach to become standalone.
    dead_bodies.sort_by_key(|e| e.id());
    dead_bodies.dedup();
    for e in dead_bodies {
        collect_descendants(physics, e, &mut dirty_bodies, &mut dirty_colliders);
        remove_body_entity(physics, e);
        refresh_ancestors = true;
    }

    // If any newly added body already has physics children (e.g. previously standalone colliders),
    // mark those descendants dirty so they attach to the new body.
    let new_body_seeds: Vec<Entity> = dirty_bodies
        .iter()
        .copied()
        .filter(|e| !physics.body_records.contains_key(e) && physics.physics_children.contains_key(e))
        .collect();
    for e in new_body_seeds {
        collect_descendants(physics, e, &mut dirty_bodies, &mut dirty_colliders);
    }

    // Any collider whose deferred update was waiting on an invalid transform/body gets retried now
    // that its entity is dirty again.
    let to_retry: Vec<Entity> =
        physics.pending_collider_updates.iter().copied().filter(|e| dirty_bodies.contains(e) || dirty_colliders.contains(e)).collect();
    for e in to_retry {
        physics.pending_collider_updates.remove(&e);
        dirty_colliders.insert(e);
        spec_changed_colliders.insert(e);
    }

    // 3. Refresh targeted hierarchy ONLY for dirty entities (and their ancestors).
    let hier = LocalHierarchy::resolve(world, dirty_bodies.iter().chain(dirty_colliders.iter()).copied());
    for (e, err_msg) in hier.invalid_entries() {
        physics.warnings.warn_once(e, WarnKind::Transform, &format!("Physics3D ignored invalid Transform3D on entity {e:?}: {err_msg}"));
    }
    for &e in dirty_bodies.iter().chain(dirty_colliders.iter()) {
        if !hier.is_invalid(e) {
            physics.warnings.clear(e, WarnKind::Transform);
        }
    }

    // 4. Create or update dirty rigid bodies (deterministic entity.id() order).
    let mut body_order: Vec<Entity> = dirty_bodies.into_iter().collect();
    body_order.sort_by_key(|e| e.id());
    let mut invalid_bodies: HashSet<Entity> = HashSet::new();
    let mut moved_or_rescaled_bodies: Vec<Entity> = Vec::new();
    for e in body_order {
        let Ok(spec_ref) = world.get::<&RigidBody3D>(e) else { continue };
        let spec = *spec_ref;
        drop(spec_ref);
        let maybe_t = world.get::<&Transform3D>(e).ok().map(|t| (transform_pose_bits(&t), true));
        let has_t = maybe_t.is_some();
        let local_bits = maybe_t.map(|(b, _)| b);
        let raw_parent = world.get::<&Parent>(e).ok().and_then(|p| p.entity());
        if physics.parented_bodies.contains(&e) != raw_parent.is_some() {
            refresh_ancestors = true;
        }
        set_parented_body(physics, e, raw_parent);

        let old_has_t = physics.body_records.get(&e).map(|r| r.has_transform).or_else(|| physics.skipped_bodies.get(&e).copied());
        if hier.is_invalid(e) {
            invalid_bodies.insert(e);
            if !physics.body_records.contains_key(&e) {
                update_body_transform_count(physics, old_has_t, Some(has_t));
                physics.skipped_bodies.insert(e, has_t);
            } else if let Some(rec) = physics.body_records.get_mut(&e) {
                rec.has_transform = has_t;
                update_body_transform_count(physics, old_has_t, Some(has_t));
            }
            continue;
        }
        if let Err(err) = validate_body(&spec) {
            invalid_bodies.insert(e);
            physics.warnings.warn_once(e, WarnKind::Body, &format!("Physics3D ignored invalid RigidBody3D on entity {e:?}: {err}"));
            if !physics.body_records.contains_key(&e) {
                update_body_transform_count(physics, old_has_t, Some(has_t));
                physics.skipped_bodies.insert(e, has_t);
            } else if let Some(rec) = physics.body_records.get_mut(&e) {
                rec.has_transform = has_t;
                update_body_transform_count(physics, old_has_t, Some(has_t));
            }
            continue;
        }
        physics.warnings.clear(e, WarnKind::Body);

        let world_affine = hier.world_affine(e);
        let (world_pos, world_rot, world_scale) = match affine_to_pose_scale(world_affine) {
            Ok(p) => {
                physics.warnings.clear(e, WarnKind::BodyPose);
                p
            }
            Err(err) => {
                invalid_bodies.insert(e);
                physics.warnings.warn_once(e, WarnKind::BodyPose, &format!("Physics3D skipped entity {e:?} body pose: {err}"));
                if !physics.body_records.contains_key(&e) {
                    update_body_transform_count(physics, old_has_t, Some(has_t));
                    physics.skipped_bodies.insert(e, has_t);
                } else if let Some(rec) = physics.body_records.get_mut(&e) {
                    rec.has_transform = has_t;
                    update_body_transform_count(physics, old_has_t, Some(has_t));
                }
                continue;
            }
        };

        let parent_bits = hier.parent_world(e).map(affine_bits);
        let rapier_pose = pose_to_rapier(world_pos, world_rot);
        physics.skipped_bodies.remove(&e);

        if let Some(rec) = physics.body_records.get_mut(&e) {
            let moved_by_game =
                local_bits.is_some_and(|cur_local| rec.last_local_pose != Some(cur_local)) || rec.last_parent_bits != parent_bits;
            let scale_changed = rec.last_world_scale != world_scale;
            if let Some(rb) = physics.bodies.get_mut(rec.handle) {
                if rec.last_body.body_type != spec.body_type {
                    rb.set_body_type(to_rapier_body_type(spec.body_type), true);
                }
                if rec.last_body.gravity_scale != spec.gravity_scale {
                    rb.set_gravity_scale(spec.gravity_scale, true);
                }
                if rec.last_body.linear_damping != spec.linear_damping {
                    rb.set_linear_damping(spec.linear_damping);
                }
                if rec.last_body.angular_damping != spec.angular_damping {
                    rb.set_angular_damping(spec.angular_damping);
                }
                if rec.last_body.ccd_enabled != spec.ccd_enabled {
                    rb.enable_ccd(spec.ccd_enabled);
                }
                if rec.last_body.locked_axes != spec.locked_axes {
                    rb.set_locked_axes(to_rapier_locked_axes(spec.locked_axes), true);
                }
                if rec.last_body.can_sleep != spec.can_sleep {
                    *rb.activation_mut() = if spec.can_sleep { RigidBodyActivation::active() } else { RigidBodyActivation::cannot_sleep() };
                    if !spec.can_sleep {
                        rb.wake_up(true);
                    }
                }
                if moved_by_game {
                    let update_children = if spec.body_type == RigidBodyType3D::KinematicPositionBased {
                        rb.set_next_kinematic_position(rapier_pose);
                        true
                    } else {
                        let old_pos = *rb.position();
                        rb.set_position(rapier_pose, true);
                        old_pos != rapier_pose
                    };
                    if update_children {
                        let children = rb.colliders().to_vec();
                        for ch in children {
                            if let Some(co) = physics.colliders.get_mut(ch) {
                                let rel = co.position_wrt_parent().copied().unwrap_or(Pose::IDENTITY);
                                let child_world = if spec.body_type == RigidBodyType3D::KinematicPositionBased {
                                    *co.position()
                                } else {
                                    rapier_pose * rel
                                };
                                if spec.body_type != RigidBodyType3D::KinematicPositionBased {
                                    co.set_position(child_world);
                                }
                                let aabb = co.shape().compute_aabb(&child_world);
                                physics.broad_phase.set_aabb(&physics.integration_parameters, ch, aabb);
                            }
                        }
                    }
                }
            }
            rec.has_transform = has_t;
            rec.parent = raw_parent;
            rec.last_local_pose = local_bits;
            rec.last_parent_bits = parent_bits;
            rec.last_world_scale = world_scale;
            rec.last_body = spec;
            update_body_transform_count(physics, old_has_t, Some(has_t));
            if moved_by_game || scale_changed {
                moved_or_rescaled_bodies.push(e);
            }
        } else {
            let body = RigidBodyBuilder::new(to_rapier_body_type(spec.body_type))
                .pose(rapier_pose)
                .gravity_scale(spec.gravity_scale)
                .linear_damping(spec.linear_damping)
                .angular_damping(spec.angular_damping)
                .ccd_enabled(spec.ccd_enabled)
                .locked_axes(to_rapier_locked_axes(spec.locked_axes))
                .linvel(vec3_to_rapier(spec.initial_linear_velocity))
                .angvel(vec3_to_rapier(spec.initial_angular_velocity))
                .can_sleep(spec.can_sleep)
                .user_data(u128::from(entity_to_bits(e)))
                .build();
            let handle = physics.bodies.insert(body);
            physics.body_records.insert(
                e,
                BodyRecord {
                    handle,
                    has_transform: has_t,
                    parent: raw_parent,
                    last_local_pose: local_bits,
                    last_parent_bits: parent_bits,
                    last_world_scale: world_scale,
                    last_body: spec,
                },
            );
            update_body_transform_count(physics, old_has_t, Some(has_t));
            if physics.physics_children.contains_key(&e) {
                moved_or_rescaled_bodies.push(e);
            }
        }
    }

    // Propagate game-driven body moves/rescales to descendants (NOT simulation writebacks).
    if !moved_or_rescaled_bodies.is_empty() {
        let mut extra_cols = HashSet::new();
        let mut unused_bodies = HashSet::new();
        for b in moved_or_rescaled_bodies {
            collect_descendants(physics, b, &mut unused_bodies, &mut extra_cols);
        }
        dirty_colliders.extend(extra_cols);
    }

    // 5. Create or update dirty colliders (borrowing `&Collider3D` only when needed — zero clones).
    sync_dirty_colliders(physics, world, &hier, dirty_colliders, &spec_changed_colliders, &invalid_bodies, &mut refresh_ancestors);

    if refresh_ancestors {
        refresh_hierarchy_index(physics, world);
    }
    if advance_tick {
        physics.last_sync_tick = Some(this_run);
    }
}

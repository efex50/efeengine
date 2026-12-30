//! Level-triggered collider reconciliation against ECS (`Collider3D`, `Transform3D`, `Parent`)
//! and Rapier's `ColliderSet` / `BroadPhaseBvh`.

use efeengine_core::ecs::{ComponentId, ComponentTicks, entity_to_bits};
use efeengine_core::hecs::{Entity, World};
use efeengine_core::math::{Affine3A, Vec3};
use efeengine_core::prelude::Transform3D;
use rapier3d::dynamics::RigidBodyHandle;
use rapier3d::geometry::{ActiveCollisionTypes, ColliderBuilder, Group, InteractionGroups, InteractionTestMode};
use rapier3d::math::Pose;
use rapier3d::pipeline::ActiveEvents;

use crate::components::{Collider3D, CollisionGroups3D, MassProps3D};
use crate::contacts::{remove_collider_impact, sync_collider_impact};
use crate::convert::{
    affine_bits, affine_to_pose_scale, pose_to_rapier, transform_pose_bits, transform_scale_bits, transform_to_local_affine,
    validate_non_negative,
};
use crate::error::Physics3DError;
use crate::records::{ColliderErrorCache, ColliderPropsBits, ColliderRecord, ShapeIdentity, vec3_bits};
use crate::shapes::build_shape;
use crate::warnings::WarnKind;
use crate::world::Physics3D;

pub(crate) fn to_rapier_groups(groups: CollisionGroups3D) -> InteractionGroups {
    InteractionGroups::new(
        Group::from_bits_truncate(groups.memberships),
        Group::from_bits_truncate(groups.filter),
        InteractionTestMode::And,
    )
}

pub(crate) fn collider_active_types(sensor: bool) -> ActiveCollisionTypes {
    if sensor {
        ActiveCollisionTypes::default() | ActiveCollisionTypes::KINEMATIC_FIXED | ActiveCollisionTypes::KINEMATIC_KINEMATIC
    } else {
        ActiveCollisionTypes::default()
    }
}

fn active_events_for(spec: &Collider3D) -> ActiveEvents {
    let mut flags = ActiveEvents::empty();
    if spec.events {
        flags |= ActiveEvents::COLLISION_EVENTS;
    }
    if spec.impact_events && !spec.sensor {
        flags |= ActiveEvents::CONTACT_FORCE_EVENTS;
    }
    flags
}

pub(crate) fn validate_collider(spec: &Collider3D) -> Result<(), Physics3DError> {
    validate_non_negative(spec.friction, "Collider3D.friction")?;
    validate_non_negative(spec.restitution, "Collider3D.restitution")?;
    validate_non_negative(spec.impact_threshold, "Collider3D.impact_threshold")?;
    match spec.mass_props {
        MassProps3D::Density(d) => {
            validate_non_negative(d, "Collider3D.density")?;
        }
        MassProps3D::Mass(m) => {
            validate_non_negative(m, "Collider3D.mass")?;
        }
    }
    Ok(())
}

pub(crate) fn build_collider(spec: &Collider3D, scale: Vec3, pose: Pose) -> Result<rapier3d::geometry::Collider, Physics3DError> {
    validate_collider(spec)?;
    let shape = build_shape(&spec.shape, scale)?;
    let mut builder = ColliderBuilder::new(shape)
        .position(pose)
        .friction(spec.friction)
        .restitution(spec.restitution)
        .sensor(spec.sensor)
        .collision_groups(to_rapier_groups(spec.collision_groups))
        .active_collision_types(collider_active_types(spec.sensor))
        .active_events(active_events_for(spec))
        .contact_force_event_threshold(0.0);
    builder = match spec.mass_props {
        MassProps3D::Density(d) => builder.density(d),
        MassProps3D::Mass(m) => builder.mass(m),
    };
    Ok(builder.build())
}

pub(crate) fn apply_collider_props(co: &mut rapier3d::geometry::Collider, spec: &Collider3D) {
    co.set_friction(spec.friction);
    co.set_restitution(spec.restitution);
    co.set_sensor(spec.sensor);
    co.set_collision_groups(to_rapier_groups(spec.collision_groups));
    co.set_active_collision_types(collider_active_types(spec.sensor));
    co.set_active_events(active_events_for(spec));
    co.set_contact_force_event_threshold(0.0);
    match spec.mass_props {
        MassProps3D::Density(d) => co.set_density(d),
        MassProps3D::Mass(m) => co.set_mass(m),
    }
}

/// Remove a collider entity's bookkeeping and Rapier collider (keeping `collider_entities` alive
/// until `step_raw` finishes so removal `Stopped`/`Exited` events still resolve both entities).
pub(crate) fn remove_collider_entity(physics: &mut Physics3D, e: Entity) {
    if let Some(rec) = physics.collider_records.remove(&e) {
        remove_collider_impact(&mut physics.impacts, rec.handle);
        physics.quarantined_colliders.remove(&rec.handle);
        physics.colliders.remove(rec.handle, &mut physics.islands, &mut physics.bodies, &mut physics.soft_bodies, true);
    }
}

fn mark_existing_error(physics: &mut Physics3D, e: Entity, pass_gen: u64, seen_existing: &mut usize) {
    if let Some(rec) = physics.collider_records.get_mut(&e) {
        if rec.seen_gen != pass_gen {
            rec.seen_gen = pass_gen;
            *seen_existing += 1;
        }
        rec.has_error = true;
        if let Some(entry) = physics.collider_entities.get_mut(&rec.handle) {
            entry.1 = rec.parent_body;
        }
    }
}

/// Fast path for a collider with no active `Parent` (missing or `Parent::default()`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn reconcile_root_collider(
    physics: &mut Physics3D,
    e: Entity,
    spec: &Collider3D,
    cur_ticks: Option<ComponentTicks>,
    maybe_t: Option<&Transform3D>,
    owner: Option<(Entity, RigidBodyHandle)>,
    pass_gen: u64,
    seen_existing: &mut usize,
) {
    if !physics.scratch.invalid_bodies.is_empty() && physics.scratch.invalid_bodies.contains(&e) {
        mark_existing_error(physics, e, pass_gen, seen_existing);
        return;
    }

    let local_bits = maybe_t.map(transform_pose_bits);
    let local_scale_bits = maybe_t.map(transform_scale_bits);
    let parent_body = owner.map(|(b, _)| b);
    let parent_handle = owner.map(|(_, h)| h);

    // Ultra-fast idle check: skip transform validation and Rapier writes when nothing differs.
    if let Some(rec) = physics.collider_records.get_mut(&e)
        && !rec.has_error
        && rec.raw_parent.is_none()
        && rec.parent_body == parent_body
        && rec.last_local_scale_bits == local_scale_bits
        && rec.col_ticks == cur_ticks
        && (parent_body.is_some() || rec.last_local_pose == local_bits)
        && physics.colliders.get(rec.handle).and_then(|c| c.parent()) == parent_handle
        && rec.last_props == ColliderPropsBits::from_collider(spec)
        && rec.last_shape == ShapeIdentity::from_shape(&spec.shape)
    {
        if rec.seen_gen != pass_gen {
            rec.seen_gen = pass_gen;
            *seen_existing += 1;
        }
        return;
    }

    let (local_aff, local_scale) = match maybe_t {
        Some(t) => match transform_to_local_affine(t) {
            Ok(v) => {
                physics.warnings.clear(e, WarnKind::Transform);
                v
            }
            Err(err) => {
                physics.warnings.warn_once(
                    e,
                    WarnKind::Transform,
                    &format!("Physics3D ignored invalid Transform3D on entity {e:?}: {err}"),
                    pass_gen,
                );
                mark_existing_error(physics, e, pass_gen, seen_existing);
                return;
            }
        },
        None => {
            physics.warnings.clear(e, WarnKind::Transform);
            (Affine3A::IDENTITY, Vec3::ONE)
        }
    };

    let (rapier_pose, pose_bits, scale) = if parent_body.is_some() {
        physics.warnings.clear(e, WarnKind::ColliderPose);
        (Pose::IDENTITY, affine_bits(Affine3A::IDENTITY), local_scale)
    } else {
        match affine_to_pose_scale(local_aff) {
            Ok((pos, rot, world_scale)) => {
                physics.warnings.clear(e, WarnKind::ColliderPose);
                (pose_to_rapier(pos, rot), affine_bits(local_aff), world_scale)
            }
            Err(err) => {
                physics.warnings.warn_once(
                    e,
                    WarnKind::ColliderPose,
                    &format!("Physics3D skipped entity {e:?} collider pose: {err}"),
                    pass_gen,
                );
                mark_existing_error(physics, e, pass_gen, seen_existing);
                return;
            }
        }
    };

    apply_collider_state(
        physics,
        e,
        spec,
        cur_ticks,
        None,
        local_bits,
        local_scale_bits,
        parent_body,
        parent_handle,
        rapier_pose,
        pose_bits,
        scale,
        pass_gen,
        Some(seen_existing),
    );
}

/// Reconcile a collider that has an active `Parent` link using `physics.hier`.
pub(crate) fn reconcile_parented_collider(
    physics: &mut Physics3D,
    world: &World,
    e: Entity,
    raw_parent: Option<Entity>,
    col_cid: ComponentId,
    pass_gen: u64,
) {
    let Ok(spec_ref) = world.get::<&Collider3D>(e) else { return };
    if physics.hier.is_invalid(e) || (!physics.scratch.invalid_bodies.is_empty() && physics.scratch.invalid_bodies.contains(&e)) {
        if let Some(rec) = physics.collider_records.get_mut(&e) {
            rec.has_error = true;
            if let Some(entry) = physics.collider_entities.get_mut(&rec.handle) {
                entry.1 = rec.parent_body;
            }
        }
        return;
    }

    let cur_ticks = world.component_ticks(e, col_cid).ok().flatten();
    let (local_bits, local_scale_bits) = match world.get::<&Transform3D>(e) {
        Ok(t) => (Some(transform_pose_bits(&t)), Some(transform_scale_bits(&t))),
        Err(_) => (None, None),
    };

    let owner_body = physics.hier.find_owning_body(e, |cand| physics.body_records.contains_key(&cand));
    let resolved = match owner_body {
        Some(body_e) if body_e == e => {
            let body_world = physics.hier.world_affine(e);
            affine_to_pose_scale(body_world)
                .map(|(_, _, world_scale)| (Some(body_e), Pose::IDENTITY, affine_bits(Affine3A::IDENTITY), world_scale))
        }
        Some(body_e) => {
            let body_world = physics.hier.world_affine(body_e);
            let col_world = physics.hier.world_affine(e);
            if col_world.translation.is_finite() {
                affine_to_pose_scale(body_world).and_then(|(_, _, body_scale)| {
                    // Derive child pose from `body_scale * relative_chain` so simulated body motion
                    // never introduces floating-point roundtrip drift into `position_wrt_parent`.
                    let rel = physics.hier.relative_affine_to_ancestor(e, body_e);
                    let scaled_rel = Affine3A::from_scale(body_scale) * rel;
                    let (rel_pos, rel_rot, col_scale) = affine_to_pose_scale(scaled_rel)?;
                    let rel_aff = Affine3A::from_rotation_translation(rel_rot, rel_pos);
                    Ok((Some(body_e), pose_to_rapier(rel_pos, rel_rot), affine_bits(rel_aff), col_scale))
                })
            } else {
                Err(Physics3DError::InvalidParentTransform)
            }
        }
        None => {
            let world_aff = physics.hier.world_affine(e);
            affine_to_pose_scale(world_aff)
                .map(|(pos, rot, world_scale)| (None, pose_to_rapier(pos, rot), affine_bits(world_aff), world_scale))
        }
    };

    let (parent_body, rapier_pose, pose_bits, scale) = match resolved {
        Ok(v) => {
            physics.warnings.clear(e, WarnKind::ColliderPose);
            v
        }
        Err(err) => {
            physics.warnings.warn_once(
                e,
                WarnKind::ColliderPose,
                &format!("Physics3D skipped entity {e:?} collider pose: {err}"),
                pass_gen,
            );
            if let Some(rec) = physics.collider_records.get_mut(&e) {
                rec.has_error = true;
                if let Some(entry) = physics.collider_entities.get_mut(&rec.handle) {
                    entry.1 = rec.parent_body;
                }
            }
            return;
        }
    };

    let parent_handle = parent_body.and_then(|be| physics.body_records.get(&be)).map(|r| r.handle);
    apply_collider_state(
        physics,
        e,
        &spec_ref,
        cur_ticks,
        raw_parent,
        local_bits,
        local_scale_bits,
        parent_body,
        parent_handle,
        rapier_pose,
        pose_bits,
        scale,
        pass_gen,
        None,
    );
}

#[allow(clippy::too_many_arguments)]
fn apply_collider_state(
    physics: &mut Physics3D,
    e: Entity,
    spec: &Collider3D,
    cur_ticks: Option<ComponentTicks>,
    raw_parent: Option<Entity>,
    local_bits: Option<([u32; 3], [u32; 4])>,
    local_scale_bits: Option<[u32; 3]>,
    parent_body: Option<Entity>,
    parent_handle: Option<RigidBodyHandle>,
    rapier_pose: Pose,
    pose_bits: [u32; 12],
    scale: Vec3,
    pass_gen: u64,
    mut seen_existing: Option<&mut usize>,
) {
    let cur_props = ColliderPropsBits::from_collider(spec);
    let cur_shape = ShapeIdentity::from_shape(&spec.shape);
    let scale_bits = vec3_bits(scale);

    // If `Collider3D` was removed and re-added (different `added` tick), recreate cleanly.
    let readded = match (physics.collider_records.get(&e).and_then(|r| r.col_ticks), cur_ticks) {
        (Some(prev), Some(cur)) => prev.added != cur.added,
        _ => false,
    };
    if readded {
        if let Some(ref mut count) = seen_existing
            && let Some(rec) = physics.collider_records.get(&e)
            && rec.seen_gen != pass_gen
        {
            **count += 1;
        }
        remove_collider_entity(physics, e);
    }

    if let Some((rec_handle, prev_seen, parent_changed, scale_changed, pose_changed, ticks_changed, last_props, last_shape, cached_err)) =
        physics.collider_records.get(&e).map(|rec| {
            let live_parent = physics.colliders.get(rec.handle).and_then(|c| c.parent());
            let p_chg = rec.parent_body != parent_body || live_parent != parent_handle;
            let s_chg = rec.last_scale_bits != scale_bits;
            let pose_chg = if parent_handle.is_some() {
                rec.last_pose_bits != pose_bits
            } else {
                rec.last_pose_bits != pose_bits || rec.last_local_pose != local_bits
            };
            let t_chg = rec.col_ticks != cur_ticks;
            let same_err = rec.last_error.as_ref().and_then(|err| {
                if err.col_ticks == cur_ticks && err.props == cur_props && err.shape == cur_shape && err.scale_bits == scale_bits {
                    Some(err.kind)
                } else {
                    None
                }
            });
            (rec.handle, rec.seen_gen, p_chg, s_chg, pose_chg, t_chg, rec.last_props, rec.last_shape, same_err)
        })
    {
        if let Some(ref mut count) = seen_existing
            && prev_seen != pass_gen
        {
            **count += 1;
        }

        let mut applied_props = last_props;
        let mut applied_shape = last_shape;
        let mut applied_scale = !scale_changed;
        let mut applied_ticks = false;
        let mut new_error: Option<ColliderErrorCache> = None;
        let mut shape_rebuilt = false;

        let needs_spec_check = ticks_changed || scale_changed || cur_props != last_props || cur_shape != last_shape;
        if let Some(err_kind) = cached_err {
            // Keep the warning latched without re-validating an unchanged broken shape every frame.
            physics.warnings.warn_once(e, err_kind, "", pass_gen);
            new_error = Some(ColliderErrorCache { col_ticks: cur_ticks, props: cur_props, shape: cur_shape, scale_bits, kind: err_kind });
        } else if needs_spec_check {
            if let Err(err) = validate_collider(spec) {
                physics.warnings.warn_once(
                    e,
                    WarnKind::Collider,
                    &format!("Physics3D ignored invalid Collider3D update on entity {e:?}: {err}"),
                    pass_gen,
                );
                new_error = Some(ColliderErrorCache {
                    col_ticks: cur_ticks,
                    props: cur_props,
                    shape: cur_shape,
                    scale_bits,
                    kind: WarnKind::Collider,
                });
            } else {
                physics.warnings.clear(e, WarnKind::Collider);
                let needs_shape =
                    scale_changed || cur_shape != last_shape || (!cur_shape.is_inline() && cur_ticks.is_some() && ticks_changed);
                if needs_shape {
                    match build_shape(&spec.shape, scale) {
                        Ok(built_shape) => {
                            physics.warnings.clear(e, WarnKind::ColliderShape);
                            // Workaround for rapier3d 0.36.1 (`pair_update.rs:431-435, 798`): on
                            // `ColliderChanges::SHAPE`, Rapier clears `rigid.workspace` without
                            // clearing `rigid.manifolds`, which (1) keeps ghost contact manifolds
                            // when relative pose is unchanged (e.g. a floor shrinking beneath a
                            // resting box), and (2) causes composite-to-primitive reshapes with
                            // `manifolds.len() > 1` (even when `active == 0`) to miss
                            // `OUTCOME_FULL_COMPOSITE`, leaking manifold ordinal >= 1 in
                            // `solver_contact_graph` (debug panic at `solver_graph.rs:824`,
                            // release SIGSEGV). Drop stale pairs and force broad-phase reinsertion
                            // so contacts are recomputed cleanly from the new shape.
                            let was_sensor = physics.colliders.get(rec_handle).is_some_and(|c| c.is_sensor());
                            if (!spec.sensor || !was_sensor)
                                && physics
                                    .narrow_phase
                                    .contact_pairs_with(rec_handle)
                                    .any(|p| p.has_any_active_contact() || p.manifolds().len() > 1)
                            {
                                physics.narrow_phase.handle_user_changes(
                                    Some(&mut physics.islands),
                                    &[],
                                    &[rec_handle],
                                    &mut physics.colliders,
                                    &mut physics.bodies,
                                    &(),
                                );
                                if let Some(co) = physics.colliders.get_mut(rec_handle) {
                                    let orig_groups = co.collision_groups();
                                    if orig_groups != InteractionGroups::none() {
                                        co.set_collision_groups(InteractionGroups::none());
                                        co.set_collision_groups(orig_groups);
                                    }
                                }
                            }
                            if let Some(co) = physics.colliders.get_mut(rec_handle) {
                                co.set_shape(built_shape);
                                if cur_props != last_props || ticks_changed {
                                    apply_collider_props(co, spec);
                                    sync_collider_impact(&mut physics.impacts, rec_handle, spec);
                                }
                            }
                            applied_props = cur_props;
                            applied_shape = cur_shape;
                            applied_scale = true;
                            applied_ticks = true;
                            shape_rebuilt = true;
                        }
                        Err(err) => {
                            physics.warnings.warn_once(
                                e,
                                WarnKind::ColliderShape,
                                &format!("Physics3D ignored invalid collider shape on entity {e:?}: {err}"),
                                pass_gen,
                            );
                            new_error = Some(ColliderErrorCache {
                                col_ticks: cur_ticks,
                                props: cur_props,
                                shape: cur_shape,
                                scale_bits,
                                kind: WarnKind::ColliderShape,
                            });
                        }
                    }
                } else {
                    physics.warnings.clear(e, WarnKind::ColliderShape);
                    if cur_props != last_props
                        && let Some(co) = physics.colliders.get_mut(rec_handle)
                    {
                        apply_collider_props(co, spec);
                        sync_collider_impact(&mut physics.impacts, rec_handle, spec);
                    }
                    applied_props = cur_props;
                    applied_ticks = true;
                }
            }
        } else {
            physics.warnings.clear(e, WarnKind::Collider);
            physics.warnings.clear(e, WarnKind::ColliderShape);
        }

        // Always reconcile parent, pose, and broad-phase AABB even if the collider spec edit failed.
        if parent_changed {
            physics.colliders.set_parent(rec_handle, parent_handle, &mut physics.bodies);
        }
        if parent_changed || physics.collider_entities.get(&rec_handle).is_some_and(|&(_, b, _)| b != parent_body) {
            let cached_sensor = physics.collider_entities.get(&rec_handle).map_or(applied_props.sensor, |&(_, _, s)| s);
            physics.collider_entities.insert(rec_handle, (e, parent_body, cached_sensor));
        }

        let revive_quarantined = (parent_changed || pose_changed || shape_rebuilt) && physics.quarantined_colliders.remove(&rec_handle);
        if (parent_changed || pose_changed || shape_rebuilt || revive_quarantined)
            && let Some(co) = physics.colliders.get_mut(rec_handle)
        {
            if revive_quarantined && !co.is_enabled() {
                co.set_enabled(true);
            }
            if parent_changed || pose_changed {
                if parent_handle.is_some() {
                    co.set_position_wrt_parent(rapier_pose);
                } else {
                    co.set_position(rapier_pose);
                }
            }
            let world_pose = match parent_handle.and_then(|bh| physics.bodies.get(bh)) {
                Some(rb) => *rb.position() * rapier_pose,
                None => rapier_pose,
            };
            if parent_handle.is_some() && (parent_changed || pose_changed) {
                co.set_position(world_pose);
            }
            let aabb = co.shape().compute_aabb(&world_pose);
            physics.broad_phase.set_aabb(&physics.integration_parameters, rec_handle, aabb);
        }

        if let Some(rec) = physics.collider_records.get_mut(&e) {
            rec.seen_gen = pass_gen;
            rec.raw_parent = raw_parent;
            rec.parent_body = parent_body;
            rec.last_local_pose = local_bits;
            rec.last_local_scale_bits = local_scale_bits;
            rec.last_pose_bits = pose_bits;
            if applied_scale {
                rec.last_scale_bits = scale_bits;
            }
            if applied_ticks {
                rec.col_ticks = cur_ticks;
            }
            rec.last_props = applied_props;
            rec.last_shape = applied_shape;
            rec.has_error = new_error.is_some();
            rec.last_error = new_error.map(Box::new);
        }
        return;
    }

    // Create a brand-new Rapier collider.
    let mut collider = match build_collider(spec, scale, rapier_pose) {
        Ok(c) => {
            physics.warnings.clear(e, WarnKind::Collider);
            physics.warnings.clear(e, WarnKind::ColliderShape);
            c
        }
        Err(err) => {
            let kind = match err {
                Physics3DError::InvalidValue { .. } => WarnKind::Collider,
                _ => WarnKind::ColliderShape,
            };
            if kind == WarnKind::ColliderShape {
                physics.warnings.clear(e, WarnKind::Collider);
            }
            physics.warnings.warn_once(e, kind, &format!("Physics3D ignored invalid Collider3D on entity {e:?}: {err}"), pass_gen);
            return;
        }
    };

    collider.user_data = u128::from(entity_to_bits(e));
    let handle = match parent_handle {
        Some(bh) => physics.colliders.insert_with_parent(collider, bh, &mut physics.bodies),
        None => physics.colliders.insert(collider),
    };
    if let Some(co) = physics.colliders.get(handle) {
        let aabb = co.compute_aabb();
        physics.broad_phase.set_aabb(&physics.integration_parameters, handle, aabb);
    }
    physics.collider_entities.insert(handle, (e, parent_body, cur_props.sensor));
    sync_collider_impact(&mut physics.impacts, handle, spec);
    physics.collider_records.insert(
        e,
        ColliderRecord {
            handle,
            seen_gen: pass_gen,
            col_ticks: cur_ticks,
            raw_parent,
            parent_body,
            last_local_pose: local_bits,
            last_local_scale_bits: local_scale_bits,
            last_pose_bits: pose_bits,
            last_scale_bits: scale_bits,
            last_props: cur_props,
            last_shape: cur_shape,
            has_error: false,
            last_error: None,
        },
    );
}

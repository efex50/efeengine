//! Level-triggered reconciliation between ECS (`Transform3D`, `Parent`, `RigidBody3D`, `Collider3D`)
//! and Rapier's body/collider sets.
//!
//! Each sync makes one pass over physics entities only (skipping unrelated non-physics archetypes),
//! computes the wanted state of each entity, and updates Rapier only where it differs from the
//! stored record. Component replacements and edits are detected from each component's own
//! `added`/`changed` ticks (plus cheap value or buffer-identity checks for same-tick
//! `Engine::world_mut()` writes). Entities without a `Parent` (or with `Parent::default()`) take
//! a fast path that skips hierarchy resolution entirely.

use efeengine_core::ecs::{ComponentId, ComponentTicks, entity_to_bits};
use efeengine_core::hecs::{Entity, Ticks, World};
use efeengine_core::math::Affine3A;
use efeengine_core::prelude::{Parent, Transform3D};
use rapier3d::dynamics::{LockedAxes, RigidBodyActivation, RigidBodyBuilder, RigidBodyType};
use rapier3d::math::Pose;

use crate::components::{Collider3D, LockedAxes3D, RigidBody3D, RigidBodyType3D};
use crate::convert::{
    affine_bits, affine_to_pose_scale, pose_to_rapier, transform_pose_bits, transform_scale_bits, transform_to_local_affine,
    validate_finite, validate_non_negative, validate_vec3, vec3_to_rapier,
};
use crate::error::Physics3DError;
use crate::records::BodyRecord;
use crate::sync_colliders::{reconcile_parented_collider, reconcile_root_collider, remove_collider_entity};
use crate::warnings::WarnKind;
use crate::world::Physics3D;

impl Physics3D {
    /// Entity associated with a synchronized collider, including a manually inserted static collider.
    pub fn collider_source_entity(&self, handle: rapier3d::geometry::ColliderHandle) -> Option<Entity> {
        self.collider_entities.get(&handle).map(|entry| entry.0)
    }

    /// Whether the most recent synchronization rejected an update to this collider.
    ///
    /// Rapier can retain the previous valid collider after a rejected edit. A caller that
    /// requires current geometry should check this along with `collider_handle`.
    pub fn collider_sync_failed(&self, entity: Entity) -> bool {
        self.collider_records.get(&entity).is_some_and(|record| record.has_error)
    }

    /// Synchronize ECS entities (`RigidBody3D`, `Collider3D`, `Transform3D`, `Parent`) into Rapier
    /// and immediately refresh broad-phase AABBs so spatial queries see additions, moves, and
    /// removals right away.
    ///
    /// Called automatically by [`Physics3DPlugin`](crate::Physics3DPlugin) in `PreUpdate` and
    /// before stepping in `FixedUpdate`. Because sync is level-triggered and compares each
    /// component's own ticks and recorded state, manual calls are idempotent and never cause the
    /// next scheduled sync to rebuild unchanged shapes or recreate bodies.
    ///
    /// Note: removed colliders remain in the internal entity map and broad-phase until
    /// [`step_raw`](Self::step_raw) runs so removal `Stopped`/`Exited` events can still resolve
    /// both entities.
    pub fn sync(&mut self, world: &World) {
        sync_world(self, world);
    }
}

/// System entry point called by [`Physics3DPlugin`](crate::Physics3DPlugin).
pub(crate) fn sync_world_system(physics: &mut Physics3D, world: &World) {
    sync_world(physics, world);
}

fn to_rapier_body_type(ty: RigidBodyType3D) -> RigidBodyType {
    match ty {
        RigidBodyType3D::Dynamic => RigidBodyType::Dynamic,
        RigidBodyType3D::Fixed => RigidBodyType::Fixed,
        RigidBodyType3D::KinematicPositionBased => RigidBodyType::KinematicPositionBased,
        RigidBodyType3D::KinematicVelocityBased => RigidBodyType::KinematicVelocityBased,
    }
}

fn to_rapier_locked_axes(axes: LockedAxes3D) -> LockedAxes {
    let mut out = LockedAxes::empty();
    if axes.contains(LockedAxes3D::TRANSLATION_X) {
        out |= LockedAxes::TRANSLATION_LOCKED_X;
    }
    if axes.contains(LockedAxes3D::TRANSLATION_Y) {
        out |= LockedAxes::TRANSLATION_LOCKED_Y;
    }
    if axes.contains(LockedAxes3D::TRANSLATION_Z) {
        out |= LockedAxes::TRANSLATION_LOCKED_Z;
    }
    if axes.contains(LockedAxes3D::ROTATION_X) {
        out |= LockedAxes::ROTATION_LOCKED_X;
    }
    if axes.contains(LockedAxes3D::ROTATION_Y) {
        out |= LockedAxes::ROTATION_LOCKED_Y;
    }
    if axes.contains(LockedAxes3D::ROTATION_Z) {
        out |= LockedAxes::ROTATION_LOCKED_Z;
    }
    out
}

fn validate_body(spec: &RigidBody3D) -> Result<(), Physics3DError> {
    validate_finite(spec.gravity_scale, "RigidBody3D.gravity_scale")?;
    validate_non_negative(spec.linear_damping, "RigidBody3D.linear_damping")?;
    validate_non_negative(spec.angular_damping, "RigidBody3D.angular_damping")?;
    validate_vec3(spec.initial_linear_velocity, "RigidBody3D.initial_linear_velocity")?;
    validate_vec3(spec.initial_angular_velocity, "RigidBody3D.initial_angular_velocity")?;
    Ok(())
}

/// Exact bitwise comparison of runtime-applied [`RigidBody3D`] settings (ignoring initial
/// velocity, which only applies when a body is first created or re-added).
#[inline]
fn body_runtime_eq(a: &RigidBody3D, b: &RigidBody3D) -> bool {
    a.body_type == b.body_type
        && a.gravity_scale.to_bits() == b.gravity_scale.to_bits()
        && a.linear_damping.to_bits() == b.linear_damping.to_bits()
        && a.angular_damping.to_bits() == b.angular_damping.to_bits()
        && a.ccd_enabled == b.ccd_enabled
        && a.locked_axes == b.locked_axes
        && a.can_sleep == b.can_sleep
}

fn remove_body_entity(physics: &mut Physics3D, e: Entity) {
    if let Some(rec) = physics.body_records.remove(&e) {
        crate::sync_joints::invalidate_joints_for_body(physics, e, rec.handle);
        physics.quarantined_bodies.remove(&rec.handle);
        let attached = physics.bodies.get(rec.handle).map(|rb| rb.colliders().to_vec()).unwrap_or_default();
        physics.bodies.remove(
            rec.handle,
            &mut physics.islands,
            &mut physics.colliders,
            &mut physics.impulse_joints,
            &mut physics.multibody_joints,
            &mut physics.soft_bodies,
            false,
        );
        // Keep detached colliders' recorded owner in sync with Rapier immediately so even a
        // collider skipped by an error later in this pass never holds a dangling `parent_body`.
        for ch in attached {
            if let Some(entry) = physics.collider_entities.get(&ch) {
                let col_e = entry.0;
                if let Some(col_rec) = physics.collider_records.get_mut(&col_e)
                    && col_rec.handle == ch
                {
                    col_rec.parent_body = None;
                    col_rec.last_pose_bits = [u32::MAX; 12];
                    col_rec.last_local_pose = None;
                    col_rec.has_error = true;
                }
            }
        }
    }
    physics.teleported_bodies.remove(&e);
    physics.warnings.clear(e, WarnKind::WritebackPose);
}

fn sync_world(physics: &mut Physics3D, world: &World) {
    physics.sync_gen = physics.sync_gen.wrapping_add(1);
    if physics.sync_gen == 0 {
        physics.sync_gen = 1;
        for rec in physics.body_records.values_mut() {
            rec.seen_gen = 0;
        }
        for rec in physics.collider_records.values_mut() {
            rec.seen_gen = 0;
        }
        for rec in physics.joints.records.values_mut() {
            rec.seen_gen = 0;
        }
    }
    let pass_gen = physics.sync_gen;
    physics.scratch.clear();

    let body_cid = ComponentId::of::<RigidBody3D>();
    let col_cid = ComponentId::of::<Collider3D>();

    // 1. Visit all live `RigidBody3D` entities (and any co-located `Collider3D` in the same pass).
    let prev_body_count = physics.body_records.len();
    let prev_col_count = physics.collider_records.len();
    let mut seen_existing_bodies = 0usize;
    let mut seen_existing_cols = 0usize;
    for (e, spec, body_ticks, maybe_col, maybe_col_ticks, maybe_t, maybe_p) in &mut world.query::<(
        Entity,
        &RigidBody3D,
        Ticks<RigidBody3D>,
        Option<&Collider3D>,
        Option<Ticks<Collider3D>>,
        Option<&Transform3D>,
        Option<&Parent>,
    )>() {
        if maybe_p.and_then(Parent::entity).is_some() {
            physics.scratch.parented_bodies.push(e);
            if let Some(rec) = physics.body_records.get_mut(&e)
                && rec.seen_gen != pass_gen
            {
                rec.seen_gen = pass_gen;
                seen_existing_bodies += 1;
            }
            if maybe_col.is_some() {
                physics.scratch.parented_colliders.push(e);
                if let Some(rec) = physics.collider_records.get_mut(&e)
                    && rec.seen_gen != pass_gen
                {
                    rec.seen_gen = pass_gen;
                    seen_existing_cols += 1;
                }
            }
            continue;
        }
        let body_handle = reconcile_root_body(physics, e, spec, body_ticks, maybe_t, pass_gen, &mut seen_existing_bodies);
        if let Some(col_spec) = maybe_col {
            let owner = body_handle.map(|h| (e, h));
            reconcile_root_collider(physics, e, col_spec, maybe_col_ticks.flatten(), maybe_t, owner, pass_gen, &mut seen_existing_cols);
        }
    }

    // 2. Sweep any rigid-body records that were not visited this pass (despawned or component removed).
    if seen_existing_bodies != prev_body_count {
        physics.scratch.dead.clear();
        physics.scratch.dead.extend(physics.body_records.iter().filter(|(_, r)| r.seen_gen != pass_gen).map(|(&e, _)| e));
        physics.scratch.dead.sort_by_key(|e| e.id());
        let mut dead = std::mem::take(&mut physics.scratch.dead);
        for &e in &dead {
            remove_body_entity(physics, e);
        }
        dead.clear();
        physics.scratch.dead = dead;
    }

    // 3. Visit standalone `Collider3D` entities (skipping archetypes already handled in step 1).
    for (e, spec, col_ticks, maybe_t, maybe_p) in
        &mut world.query::<(Entity, &Collider3D, Ticks<Collider3D>, Option<&Transform3D>, Option<&Parent>)>().without::<&RigidBody3D>()
    {
        if maybe_p.and_then(Parent::entity).is_some() {
            physics.scratch.parented_colliders.push(e);
            if let Some(rec) = physics.collider_records.get_mut(&e)
                && rec.seen_gen != pass_gen
            {
                rec.seen_gen = pass_gen;
                seen_existing_cols += 1;
            }
            continue;
        }
        reconcile_root_collider(physics, e, spec, col_ticks, maybe_t, None, pass_gen, &mut seen_existing_cols);
    }

    // 4. Sweep any collider records that were not visited this pass.
    if seen_existing_cols != prev_col_count {
        physics.scratch.dead.clear();
        physics.scratch.dead.extend(physics.collider_records.iter().filter(|(_, r)| r.seen_gen != pass_gen).map(|(&e, _)| e));
        physics.scratch.dead.sort_by_key(|e| e.id());
        let mut dead = std::mem::take(&mut physics.scratch.dead);
        for &e in &dead {
            remove_collider_entity(physics, e);
        }
        dead.clear();
        physics.scratch.dead = dead;
    }

    // 5. Resolve parented physics entities (and only their reachable ancestors) in a single pass.
    let has_parented = !physics.scratch.parented_bodies.is_empty() || !physics.scratch.parented_colliders.is_empty();
    physics.has_parented_bodies = !physics.scratch.parented_bodies.is_empty();
    if has_parented {
        let mut parented_bodies = std::mem::take(&mut physics.scratch.parented_bodies);
        let mut parented_colliders = std::mem::take(&mut physics.scratch.parented_colliders);
        parented_bodies.sort_by_key(|e| e.id());
        parented_colliders.sort_by_key(|e| e.id());

        physics.hier.resolve(world, parented_bodies.iter().chain(parented_colliders.iter()).copied());
        let mut invalid_entries = std::mem::take(&mut physics.scratch.invalid_entries);
        physics.hier.fill_invalid_entries(&mut invalid_entries);
        for (e, err_msg) in &invalid_entries {
            physics.warnings.warn_once(
                *e,
                WarnKind::Transform,
                &format!("Physics3D ignored invalid Transform3D on entity {e:?}: {err_msg}"),
                pass_gen,
            );
        }
        invalid_entries.clear();
        physics.scratch.invalid_entries = invalid_entries;

        for &e in parented_bodies.iter().chain(parented_colliders.iter()) {
            if !physics.hier.is_invalid(e) {
                physics.warnings.clear(e, WarnKind::Transform);
            }
        }
        physics.warnings.set_parent_cycle(physics.hier.parent_cycle);

        for &e in &parented_bodies {
            let raw_parent = world.get::<&Parent>(e).ok().and_then(|p| p.entity());
            reconcile_parented_body(physics, world, e, raw_parent, body_cid, pass_gen);
        }
        for &e in &parented_colliders {
            let raw_parent = world.get::<&Parent>(e).ok().and_then(|p| p.entity());
            reconcile_parented_collider(physics, world, e, raw_parent, col_cid, pass_gen);
        }

        parented_bodies.clear();
        parented_colliders.clear();
        physics.scratch.parented_bodies = parented_bodies;
        physics.scratch.parented_colliders = parented_colliders;
    } else if physics.warnings.parent_cycle {
        physics.warnings.set_parent_cycle(false);
    }

    // 6. Sync level-triggered constant forces (after bodies are reconciled so handles are current).
    crate::world_forces::sync_constant_forces(physics, world, pass_gen);
    // 7. Reconcile ECS `Joint3D` components (after bodies, colliders, and hierarchy are fresh).
    crate::sync_joints::sync_joints(physics, world, pass_gen);

    // 8. Drop stale warning latches for despawned entities, removed components, or departed ancestors.
    physics.warnings.prune(pass_gen);
}

fn mark_existing_body_error(physics: &mut Physics3D, e: Entity, pass_gen: u64, seen_existing: &mut usize) {
    if let Some(rec) = physics.body_records.get_mut(&e) {
        if rec.seen_gen != pass_gen {
            rec.seen_gen = pass_gen;
            *seen_existing += 1;
        }
        rec.has_error = true;
        // Clear cached pose bits so if the body moves during `step_raw` while its `Transform3D`
        // is invalid (and writeback skips it), repairing `Transform3D` back to the pre-error bits
        // still repositions Rapier.
        rec.last_local_pose = None;
        rec.last_parent_bits = None;
    }
}

#[allow(clippy::too_many_arguments)]
fn reconcile_root_body(
    physics: &mut Physics3D,
    e: Entity,
    spec: &RigidBody3D,
    cur_ticks: Option<ComponentTicks>,
    maybe_t: Option<&Transform3D>,
    pass_gen: u64,
    seen_existing: &mut usize,
) -> Option<rapier3d::dynamics::RigidBodyHandle> {
    let local_bits = maybe_t.map(transform_pose_bits);
    let local_scale_bits = maybe_t.map(transform_scale_bits);

    // Ultra-fast idle check: skip transform validation and Rapier writes when nothing differs.
    if let Some(rec) = physics.body_records.get_mut(&e)
        && !rec.has_error
        && rec.raw_parent.is_none()
        && rec.last_parent_bits.is_none()
        && rec.last_local_pose == local_bits
        && rec.last_local_scale_bits == local_scale_bits
        && rec.body_ticks == cur_ticks
        && body_runtime_eq(&rec.last_body, spec)
    {
        if rec.seen_gen != pass_gen {
            rec.seen_gen = pass_gen;
            *seen_existing += 1;
        }
        return Some(rec.handle);
    }

    let local_aff = match maybe_t {
        Some(t) => match transform_to_local_affine(t) {
            Ok((aff, _)) => {
                physics.warnings.clear(e, WarnKind::Transform);
                aff
            }
            Err(err) => {
                physics.scratch.invalid_bodies.insert(e);
                physics.warnings.warn_once(
                    e,
                    WarnKind::Transform,
                    &format!("Physics3D ignored invalid Transform3D on entity {e:?}: {err}"),
                    pass_gen,
                );
                mark_existing_body_error(physics, e, pass_gen, seen_existing);
                return physics.body_records.get(&e).map(|r| r.handle);
            }
        },
        None => {
            physics.warnings.clear(e, WarnKind::Transform);
            Affine3A::IDENTITY
        }
    };

    apply_body_state(physics, e, spec, cur_ticks, None, local_bits, local_scale_bits, None, local_aff, pass_gen, Some(seen_existing));
    physics.body_records.get(&e).map(|r| r.handle)
}

fn reconcile_parented_body(
    physics: &mut Physics3D,
    world: &World,
    e: Entity,
    raw_parent: Option<Entity>,
    body_cid: ComponentId,
    pass_gen: u64,
) {
    let Ok(spec_ref) = world.get::<&RigidBody3D>(e) else { return };
    let spec = *spec_ref;
    drop(spec_ref);

    if physics.hier.is_invalid(e) {
        physics.scratch.invalid_bodies.insert(e);
        if let Some(rec) = physics.body_records.get_mut(&e) {
            rec.has_error = true;
            rec.last_local_pose = None;
            rec.last_parent_bits = None;
        }
        return;
    }

    let cur_ticks = world.component_ticks(e, body_cid).ok().flatten();
    let (local_bits, local_scale_bits) = match world.get::<&Transform3D>(e) {
        Ok(t) => (Some(transform_pose_bits(&t)), Some(transform_scale_bits(&t))),
        Err(_) => (None, None),
    };
    let parent_bits = physics.hier.parent_world(e).map(affine_bits);
    let world_aff = physics.hier.world_affine(e);

    apply_body_state(physics, e, &spec, cur_ticks, raw_parent, local_bits, local_scale_bits, parent_bits, world_aff, pass_gen, None);
}

#[allow(clippy::too_many_arguments)]
fn apply_body_state(
    physics: &mut Physics3D,
    e: Entity,
    spec: &RigidBody3D,
    cur_ticks: Option<ComponentTicks>,
    raw_parent: Option<Entity>,
    local_bits: Option<([u32; 3], [u32; 4])>,
    local_scale_bits: Option<[u32; 3]>,
    parent_bits: Option<[u32; 12]>,
    world_aff: Affine3A,
    pass_gen: u64,
    mut seen_existing: Option<&mut usize>,
) {
    // If `RigidBody3D` was removed and re-added (different `added` tick), recreate cleanly.
    let readded = match (physics.body_records.get(&e).and_then(|r| r.body_ticks), cur_ticks) {
        (Some(prev), Some(cur)) => prev.added != cur.added,
        _ => false,
    };
    if readded {
        if let Some(ref mut count) = seen_existing
            && let Some(rec) = physics.body_records.get(&e)
            && rec.seen_gen != pass_gen
        {
            **count += 1;
        }
        remove_body_entity(physics, e);
    }

    if let Err(err) = validate_body(spec) {
        physics.scratch.invalid_bodies.insert(e);
        physics.warnings.warn_once(e, WarnKind::Body, &format!("Physics3D ignored invalid RigidBody3D on entity {e:?}: {err}"), pass_gen);
        if let Some(rec) = physics.body_records.get_mut(&e) {
            if let Some(ref mut count) = seen_existing
                && rec.seen_gen != pass_gen
            {
                **count += 1;
            }
            rec.seen_gen = pass_gen;
            rec.has_error = true;
        }
        return;
    }
    physics.warnings.clear(e, WarnKind::Body);

    let (world_pos, world_rot, _) = match affine_to_pose_scale(world_aff) {
        Ok(p) => {
            physics.warnings.clear(e, WarnKind::BodyPose);
            p
        }
        Err(err) => {
            physics.scratch.invalid_bodies.insert(e);
            physics.warnings.warn_once(e, WarnKind::BodyPose, &format!("Physics3D skipped entity {e:?} body pose: {err}"), pass_gen);
            if let Some(rec) = physics.body_records.get_mut(&e) {
                if let Some(ref mut count) = seen_existing
                    && rec.seen_gen != pass_gen
                {
                    **count += 1;
                }
                rec.seen_gen = pass_gen;
                rec.has_error = true;
                rec.last_local_pose = None;
                rec.last_parent_bits = None;
            }
            return;
        }
    };

    let rapier_pose = pose_to_rapier(world_pos, world_rot);

    if let Some(rec) = physics.body_records.get_mut(&e) {
        if let Some(ref mut count) = seen_existing
            && rec.seen_gen != pass_gen
        {
            **count += 1;
        }
        let moved_by_game = rec.last_local_pose != local_bits || rec.last_parent_bits != parent_bits;
        let type_changed = rec.last_body.body_type != spec.body_type;
        let grav_changed = rec.last_body.gravity_scale.to_bits() != spec.gravity_scale.to_bits();
        let lin_damp_changed = rec.last_body.linear_damping.to_bits() != spec.linear_damping.to_bits();
        let ang_damp_changed = rec.last_body.angular_damping.to_bits() != spec.angular_damping.to_bits();
        let ccd_changed = rec.last_body.ccd_enabled != spec.ccd_enabled;
        let axes_changed = rec.last_body.locked_axes != spec.locked_axes;
        let sleep_changed = rec.last_body.can_sleep != spec.can_sleep;
        let leaving_kinematic_pos =
            rec.last_body.body_type == RigidBodyType3D::KinematicPositionBased && spec.body_type != RigidBodyType3D::KinematicPositionBased;
        let flush_pending_kinematic = leaving_kinematic_pos && rec.pending_kinematic_pose;
        let revive_quarantined =
            (moved_by_game || flush_pending_kinematic || type_changed || rec.has_error) && physics.quarantined_bodies.remove(&rec.handle);
        let needs_rb_write = type_changed
            || grav_changed
            || lin_damp_changed
            || ang_damp_changed
            || ccd_changed
            || axes_changed
            || sleep_changed
            || moved_by_game
            || flush_pending_kinematic
            || revive_quarantined;
        let mut next_pending_kinematic = rec.pending_kinematic_pose;
        if needs_rb_write && let Some(rb) = physics.bodies.get_mut(rec.handle) {
            if revive_quarantined && !rb.is_enabled() {
                rb.set_enabled(true);
            }
            if type_changed {
                rb.set_body_type(to_rapier_body_type(spec.body_type), true);
            }
            if grav_changed {
                rb.set_gravity_scale(spec.gravity_scale, true);
            }
            if lin_damp_changed {
                rb.set_linear_damping(spec.linear_damping);
            }
            if ang_damp_changed {
                rb.set_angular_damping(spec.angular_damping);
            }
            if ccd_changed {
                rb.enable_ccd(spec.ccd_enabled);
            }
            if axes_changed {
                rb.set_locked_axes(to_rapier_locked_axes(spec.locked_axes), true);
            }
            if sleep_changed {
                *rb.activation_mut() = if spec.can_sleep { RigidBodyActivation::active() } else { RigidBodyActivation::cannot_sleep() };
                if !spec.can_sleep {
                    rb.wake_up(true);
                }
            }
            if moved_by_game || flush_pending_kinematic {
                let update_children = if spec.body_type == RigidBodyType3D::KinematicPositionBased {
                    rb.set_next_kinematic_position(rapier_pose);
                    next_pending_kinematic = true;
                    true
                } else {
                    // When flushing a pending target set directly via `set_next_kinematic_position`
                    // (without an ECS `Transform3D` edit), honor `rb.next_position()` instead of
                    // reverting to the older `Transform3D`.
                    let target_pose = if moved_by_game || !rb.next_position().is_finite() { rapier_pose } else { *rb.next_position() };
                    let old_pos = *rb.position();
                    next_pending_kinematic = false;
                    if moved_by_game || old_pos != target_pose {
                        rb.set_position(target_pose, true);
                        old_pos != target_pose
                    } else {
                        false
                    }
                };
                if update_children {
                    let children = rb.colliders().to_vec();
                    let body_world = if spec.body_type == RigidBodyType3D::KinematicPositionBased { None } else { Some(*rb.position()) };
                    for ch in children {
                        if let Some(co) = physics.colliders.get_mut(ch) {
                            let rel = co.position_wrt_parent().copied().unwrap_or(Pose::IDENTITY);
                            let child_world = match body_world {
                                Some(bw) => {
                                    let w = bw * rel;
                                    co.set_position(w);
                                    w
                                }
                                None => *co.position(),
                            };
                            let aabb = co.shape().compute_aabb(&child_world);
                            physics.broad_phase.set_aabb(&physics.integration_parameters, ch, aabb);
                        }
                    }
                }
            }
        }
        if spec.body_type != RigidBodyType3D::KinematicPositionBased {
            next_pending_kinematic = false;
        }
        rec.seen_gen = pass_gen;
        rec.body_ticks = cur_ticks;
        rec.raw_parent = raw_parent;
        rec.last_local_pose = local_bits;
        rec.last_local_scale_bits = local_scale_bits;
        rec.last_parent_bits = parent_bits;
        rec.last_body = *spec;
        rec.has_error = false;
        rec.pending_kinematic_pose = next_pending_kinematic;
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
                seen_gen: pass_gen,
                body_ticks: cur_ticks,
                raw_parent,
                last_local_pose: local_bits,
                last_local_scale_bits: local_scale_bits,
                last_parent_bits: parent_bits,
                last_body: *spec,
                has_error: false,
                pending_kinematic_pose: false,
            },
        );
    }
}

//! Level-triggered reconciliation between ECS (`Transform`, `Parent`, `RigidBody2D`, `Collider2D`)
//! and Rapier's body/collider sets, plus the `Velocity` bridge preventing double movement.

use efeengine_core::ecs::{ComponentId, ComponentTicks, entity_to_bits};
use efeengine_core::hecs::{Entity, Ticks, World};
use efeengine_core::math::{Affine2, Vec2};
use efeengine_core::prelude::{Parent, Transform, Velocity};
use rapier2d::dynamics::{LockedAxes, RigidBodyActivation, RigidBodyBuilder, RigidBodyType};
use rapier2d::math::Pose;

use crate::components::{Collider2D, LockedAxes2D, RigidBody2D, RigidBodyType2D};
use crate::convert::{
    affine_bits, affine_to_pose_scale, pose_to_rapier, transform_pose_bits, transform_scale_bits, transform_to_local_affine,
    validate_finite, validate_non_negative, validate_vec2, vec2_to_rapier,
};
use crate::error::Physics2DError;
use crate::records::BodyRecord;
use crate::sync_colliders::{reconcile_parented_collider, reconcile_root_collider, remove_collider_entity};
use crate::warnings::WarnKind;
use crate::world::Physics2D;

impl Physics2D {
    /// Entity associated with a synchronized collider, including a manually inserted static collider.
    pub fn collider_source_entity(&self, handle: rapier2d::geometry::ColliderHandle) -> Option<Entity> {
        self.collider_entities.get(&handle).map(|entry| entry.0)
    }

    /// Whether the most recent synchronization rejected an update to this collider.
    ///
    /// Rapier can retain the previous valid collider after a rejected edit. A caller that
    /// requires current geometry should check this along with `collider_handle`.
    pub fn collider_sync_failed(&self, entity: Entity) -> bool {
        self.collider_records.get(&entity).is_some_and(|record| record.has_error)
    }

    /// Synchronize ECS entities (`RigidBody2D`, `Collider2D`, `Transform`, `Parent`) into Rapier
    /// and immediately refresh broad-phase AABBs so spatial queries see changes right away.
    pub fn sync(&mut self, world: &World) {
        sync_world(self, world);
    }
}

/// System entry point called by [`Physics2DPlugin`](crate::Physics2DPlugin).
pub(crate) fn sync_world_system(physics: &mut Physics2D, world: &World) {
    sync_world(physics, world);
}

/// Runs in `FixedUpdate` at `order::PHYSICS - 2`, strictly before core's `velocity_system`
/// (`order::PHYSICS - 1`). Snapshots `Transform` pose for bodies that must not be integrated
/// directly by `velocity_system` (`Dynamic`, `Fixed`, and `KinematicVelocityBased`).
pub(crate) fn pre_velocity_snapshot(physics: &mut Physics2D, world: &World) {
    physics.pre_velocity_poses.clear();
    physics.velocity_driven_kinematics.clear();
    let mut has_both = false;
    for a in world.archetypes() {
        if a.has::<RigidBody2D>() && a.has::<Velocity>() && a.has::<Transform>() {
            has_both = true;
            break;
        }
    }
    if !has_both {
        return;
    }
    for (e, t, v, rb) in &mut world.query::<(Entity, &Transform, &Velocity, &RigidBody2D)>() {
        if rb.body_type == RigidBodyType2D::KinematicPositionBased {
            continue;
        }
        if v.linear != Vec2::ZERO || v.angular != 0.0 || rb.body_type == RigidBodyType2D::KinematicVelocityBased {
            physics.pre_velocity_poses.push((e, t.position, t.rotation));
        }
    }
}

/// Runs in `FixedUpdate` at `order::PHYSICS`, strictly after core's `velocity_system` and before
/// `sync_world`. Restores pre-velocity `Transform` poses so no body is moved twice, queues
/// `Velocity` onto `KinematicVelocityBased` bodies, and warns once for `Dynamic`/`Fixed` conflicts.
pub(crate) fn post_velocity_restore(physics: &mut Physics2D, world: &World) {
    let saved = std::mem::take(&mut physics.pre_velocity_poses);
    if saved.is_empty() {
        return;
    }
    let pass_gen = physics.sync_gen;
    for (e, pos, rot) in &saved {
        let Ok(body_type) = world.get::<&RigidBody2D>(*e).map(|b| b.body_type) else { continue };
        if body_type == RigidBodyType2D::KinematicPositionBased {
            continue;
        }
        let Ok(vel) = world.get::<&Velocity>(*e).map(|v| (v.linear, v.angular)) else { continue };
        if let Ok(mut t) = world.get::<&mut Transform>(*e)
            && (t.position.x.to_bits() != pos.x.to_bits()
                || t.position.y.to_bits() != pos.y.to_bits()
                || t.rotation.to_bits() != rot.to_bits())
        {
            t.position = *pos;
            t.rotation = *rot;
        }
        match body_type {
            RigidBodyType2D::KinematicVelocityBased => {
                physics.warnings.clear(*e, WarnKind::VelocityConflict);
                physics.velocity_driven_kinematics.push((*e, vel.0, vel.1));
            }
            RigidBodyType2D::Dynamic | RigidBodyType2D::Fixed => {
                physics.warnings.warn_once(
                    *e,
                    WarnKind::VelocityConflict,
                    &format!(
                        "Physics2D ignored core Velocity on {body_type:?} entity {e:?} to prevent double movement; use Physics2D::set_linear_velocity or a kinematic body"
                    ),
                    pass_gen,
                );
            }
            RigidBodyType2D::KinematicPositionBased => {}
        }
    }
    physics.pre_velocity_poses = saved;
    physics.pre_velocity_poses.clear();
}

/// Applies queued `Velocity` values onto synced `KinematicVelocityBased` Rapier bodies.
pub(crate) fn apply_velocity_driven_kinematics(physics: &mut Physics2D) {
    let items = std::mem::take(&mut physics.velocity_driven_kinematics);
    if items.is_empty() {
        return;
    }
    for (e, lin, ang) in &items {
        if !lin.is_finite() || !ang.is_finite() {
            continue;
        }
        let Some(handle) = physics.body_records.get(e).map(|r| r.handle) else { continue };
        let Some(rb) = physics.bodies.get_mut(handle) else { continue };
        if rb.body_type() != RigidBodyType::KinematicVelocityBased {
            continue;
        }
        let want_lin = vec2_to_rapier(*lin);
        let cur_lin = rb.linvel();
        let cur_ang = rb.angvel();
        if cur_lin.x.to_bits() != want_lin.x.to_bits() || cur_lin.y.to_bits() != want_lin.y.to_bits() {
            rb.set_linvel(want_lin, true);
        }
        if cur_ang.to_bits() != ang.to_bits() {
            rb.set_angvel(*ang, true);
        }
    }
    physics.velocity_driven_kinematics = items;
    physics.velocity_driven_kinematics.clear();
}

fn to_rapier_body_type(ty: RigidBodyType2D) -> RigidBodyType {
    match ty {
        RigidBodyType2D::Dynamic => RigidBodyType::Dynamic,
        RigidBodyType2D::Fixed => RigidBodyType::Fixed,
        RigidBodyType2D::KinematicPositionBased => RigidBodyType::KinematicPositionBased,
        RigidBodyType2D::KinematicVelocityBased => RigidBodyType::KinematicVelocityBased,
    }
}

fn to_rapier_locked_axes(axes: LockedAxes2D) -> LockedAxes {
    let mut out = LockedAxes::empty();
    if axes.contains(LockedAxes2D::TRANSLATION_X) {
        out |= LockedAxes::TRANSLATION_LOCKED_X;
    }
    if axes.contains(LockedAxes2D::TRANSLATION_Y) {
        out |= LockedAxes::TRANSLATION_LOCKED_Y;
    }
    if axes.contains(LockedAxes2D::ROTATION) {
        out |= LockedAxes::ROTATION_LOCKED;
    }
    out
}

fn validate_body(spec: &RigidBody2D) -> Result<(), Physics2DError> {
    validate_finite(spec.gravity_scale, "RigidBody2D.gravity_scale")?;
    validate_non_negative(spec.linear_damping, "RigidBody2D.linear_damping")?;
    validate_non_negative(spec.angular_damping, "RigidBody2D.angular_damping")?;
    validate_vec2(spec.initial_linear_velocity, "RigidBody2D.initial_linear_velocity")?;
    validate_finite(spec.initial_angular_velocity, "RigidBody2D.initial_angular_velocity")?;
    Ok(())
}

#[inline]
fn body_runtime_eq(a: &RigidBody2D, b: &RigidBody2D) -> bool {
    a.body_type == b.body_type
        && a.gravity_scale.to_bits() == b.gravity_scale.to_bits()
        && a.linear_damping.to_bits() == b.linear_damping.to_bits()
        && a.angular_damping.to_bits() == b.angular_damping.to_bits()
        && a.ccd_enabled == b.ccd_enabled
        && a.locked_axes == b.locked_axes
        && a.can_sleep == b.can_sleep
}

fn remove_body_entity(physics: &mut Physics2D, e: Entity) {
    if let Some(rec) = physics.body_records.remove(&e) {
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
        for ch in attached {
            if let Some(entry) = physics.collider_entities.get(&ch) {
                let col_e = entry.0;
                if let Some(col_rec) = physics.collider_records.get_mut(&col_e)
                    && col_rec.handle == ch
                {
                    col_rec.parent_body = None;
                    col_rec.last_pose_bits = [u32::MAX; 6];
                    col_rec.last_local_pose = None;
                    col_rec.has_error = true;
                }
            }
        }
    }
    physics.teleported_bodies.remove(&e);
    physics.warnings.clear(e, WarnKind::WritebackPose);
    physics.warnings.clear(e, WarnKind::VelocityConflict);
}

fn sync_world(physics: &mut Physics2D, world: &World) {
    physics.sync_gen = physics.sync_gen.wrapping_add(1);
    if physics.sync_gen == 0 {
        physics.sync_gen = 1;
        for rec in physics.body_records.values_mut() {
            rec.seen_gen = 0;
        }
        for rec in physics.collider_records.values_mut() {
            rec.seen_gen = 0;
        }
    }
    let pass_gen = physics.sync_gen;
    physics.scratch.clear();

    let body_cid = ComponentId::of::<RigidBody2D>();
    let col_cid = ComponentId::of::<Collider2D>();

    let prev_body_count = physics.body_records.len();
    let prev_col_count = physics.collider_records.len();
    let mut seen_existing_bodies = 0usize;
    let mut seen_existing_cols = 0usize;

    for (e, spec, body_ticks, maybe_col, maybe_col_ticks, maybe_t, maybe_p) in &mut world.query::<(
        Entity,
        &RigidBody2D,
        Ticks<RigidBody2D>,
        Option<&Collider2D>,
        Option<Ticks<Collider2D>>,
        Option<&Transform>,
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

    for (e, spec, col_ticks, maybe_t, maybe_p) in
        &mut world.query::<(Entity, &Collider2D, Ticks<Collider2D>, Option<&Transform>, Option<&Parent>)>().without::<&RigidBody2D>()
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
                &format!("Physics2D ignored invalid Transform on entity {e:?}: {err_msg}"),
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

    physics.warnings.prune(pass_gen);
}

fn mark_existing_body_error(physics: &mut Physics2D, e: Entity, pass_gen: u64, seen_existing: &mut usize) {
    if let Some(rec) = physics.body_records.get_mut(&e) {
        if rec.seen_gen != pass_gen {
            rec.seen_gen = pass_gen;
            *seen_existing += 1;
        }
        rec.has_error = true;
        rec.last_local_pose = None;
        rec.last_parent_bits = None;
    }
}

#[allow(clippy::too_many_arguments)]
fn reconcile_root_body(
    physics: &mut Physics2D,
    e: Entity,
    spec: &RigidBody2D,
    cur_ticks: Option<ComponentTicks>,
    maybe_t: Option<&Transform>,
    pass_gen: u64,
    seen_existing: &mut usize,
) -> Option<rapier2d::dynamics::RigidBodyHandle> {
    let local_bits = maybe_t.map(transform_pose_bits);
    let local_scale_bits = maybe_t.map(transform_scale_bits);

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
                    &format!("Physics2D ignored invalid Transform on entity {e:?}: {err}"),
                    pass_gen,
                );
                mark_existing_body_error(physics, e, pass_gen, seen_existing);
                return physics.body_records.get(&e).map(|r| r.handle);
            }
        },
        None => {
            physics.warnings.clear(e, WarnKind::Transform);
            Affine2::IDENTITY
        }
    };

    apply_body_state(physics, e, spec, cur_ticks, None, local_bits, local_scale_bits, None, local_aff, pass_gen, Some(seen_existing));
    physics.body_records.get(&e).map(|r| r.handle)
}

fn reconcile_parented_body(
    physics: &mut Physics2D,
    world: &World,
    e: Entity,
    raw_parent: Option<Entity>,
    body_cid: ComponentId,
    pass_gen: u64,
) {
    let Ok(spec_ref) = world.get::<&RigidBody2D>(e) else { return };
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
    let (local_bits, local_scale_bits) = match world.get::<&Transform>(e) {
        Ok(t) => (Some(transform_pose_bits(&t)), Some(transform_scale_bits(&t))),
        Err(_) => (None, None),
    };
    let parent_bits = physics.hier.parent_world(e).map(affine_bits);
    let world_aff = physics.hier.world_affine(e);

    apply_body_state(physics, e, &spec, cur_ticks, raw_parent, local_bits, local_scale_bits, parent_bits, world_aff, pass_gen, None);
}

#[allow(clippy::too_many_arguments)]
fn apply_body_state(
    physics: &mut Physics2D,
    e: Entity,
    spec: &RigidBody2D,
    cur_ticks: Option<ComponentTicks>,
    raw_parent: Option<Entity>,
    local_bits: Option<([u32; 2], u32)>,
    local_scale_bits: Option<[u32; 2]>,
    parent_bits: Option<[u32; 6]>,
    world_aff: Affine2,
    pass_gen: u64,
    mut seen_existing: Option<&mut usize>,
) {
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
        physics.warnings.warn_once(e, WarnKind::Body, &format!("Physics2D ignored invalid RigidBody2D on entity {e:?}: {err}"), pass_gen);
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
            physics.warnings.warn_once(e, WarnKind::BodyPose, &format!("Physics2D skipped entity {e:?} body pose: {err}"), pass_gen);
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

    // Without a parent the angle is the one the game wrote: the way through the matrix loses bits.
    let world_rot = match local_bits {
        Some((_, rotation)) if raw_parent.is_none() && parent_bits.is_none() => f32::from_bits(rotation),
        _ => world_rot,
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
            rec.last_body.body_type == RigidBodyType2D::KinematicPositionBased && spec.body_type != RigidBodyType2D::KinematicPositionBased;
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
                let update_children = if spec.body_type == RigidBodyType2D::KinematicPositionBased {
                    rb.set_next_kinematic_position(rapier_pose);
                    next_pending_kinematic = true;
                    true
                } else {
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
                    let body_world = if spec.body_type == RigidBodyType2D::KinematicPositionBased { None } else { Some(*rb.position()) };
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
        if spec.body_type != RigidBodyType2D::KinematicPositionBased {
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
            .linvel(vec2_to_rapier(spec.initial_linear_velocity))
            .angvel(spec.initial_angular_velocity)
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

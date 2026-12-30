//! Force/torque/impulse helpers, radial explosions, and level-triggered [`ConstantForce3D`] sync
//! implemented on [`Physics3D`].

use std::collections::HashSet;

use efeengine_core::ecs::entity_to_bits;
use efeengine_core::hecs::{Entity, Ticks, World};
use efeengine_core::math::{Quat, Vec3};
use rapier3d::dynamics::RigidBodyHandle;
use rapier3d::math::Vector as RVector;

use crate::components::ColliderShape3D;
use crate::convert::{quat_from_rapier, validate_non_negative, validate_positive, validate_vec3, vec3_from_rapier, vec3_to_rapier};
use crate::error::Physics3DError;
use crate::forces::{ConstantForce3D, ConstantForceRecord, ExplosionHit3D, ForceSlot, ForceSpace3D, QueuedForce};
use crate::query::QueryFilter3D;
use crate::warnings::WarnKind;
use crate::world::Physics3D;

impl Physics3D {
    /// Queue a continuous force (Newtons) applied at the body's center of mass.
    ///
    /// Unlike raw Rapier (`bodies_mut`), forces queued here never persist indefinitely and never
    /// disturb forces set directly through `bodies_mut()`:
    /// - When called inside `Stage::FixedUpdate` (or on a standalone `Physics3D`), the force
    ///   applies to the single next fixed step and is then cleared.
    /// - When called once per frame outside `Stage::FixedUpdate` (`Stage::PreUpdate`, `Update`,
    ///   or `PostUpdate`), the force applies to every fixed step of the next frame (0, 1, or
    ///   several) and is cleared at the start of the next `Stage::Update`.
    ///
    /// Successive calls on the same body accumulate (sum) within that step or frame. Non-dynamic
    /// bodies are a no-op. Returns `Err` for non-finite values or unsynced entities.
    pub fn apply_force(&mut self, entity: Entity, force: Vec3) -> Result<(), Physics3DError> {
        let f = validate_vec3(force, "force")?;
        let handle = self.body_records.get(&entity).map(|r| r.handle).ok_or(Physics3DError::MissingBody(entity))?;
        if !self.bodies.contains(handle) {
            return Err(Physics3DError::MissingBody(entity));
        }
        if f != Vec3::ZERO {
            self.forces.push(QueuedForce::Force { entity, handle, force: f });
        }
        Ok(())
    }

    /// Queue a continuous torque (N*m) about the body's center of mass.
    ///
    /// Follows the same step/frame lifetime and raw-Rapier isolation rules as
    /// [`apply_force`](Self::apply_force). Non-dynamic bodies are a no-op.
    pub fn apply_torque(&mut self, entity: Entity, torque: Vec3) -> Result<(), Physics3DError> {
        let t = validate_vec3(torque, "torque")?;
        let handle = self.body_records.get(&entity).map(|r| r.handle).ok_or(Physics3DError::MissingBody(entity))?;
        if !self.bodies.contains(handle) {
            return Err(Physics3DError::MissingBody(entity));
        }
        if t != Vec3::ZERO {
            self.forces.push(QueuedForce::Torque { entity, handle, torque: t });
        }
        Ok(())
    }

    /// Queue a continuous force (Newtons) applied at a world-space `point`.
    ///
    /// Generates both linear force and torque `(point - world_com) × force` using the body's
    /// center of mass when each step executes. Follows the same step/frame lifetime and raw-Rapier
    /// isolation rules as [`apply_force`](Self::apply_force). Non-dynamic bodies are a no-op.
    pub fn apply_force_at_point(&mut self, entity: Entity, force: Vec3, point: Vec3) -> Result<(), Physics3DError> {
        let f = validate_vec3(force, "force")?;
        let p = validate_vec3(point, "point")?;
        let handle = self.body_records.get(&entity).map(|r| r.handle).ok_or(Physics3DError::MissingBody(entity))?;
        let rb = self.bodies.get(handle).ok_or(Physics3DError::MissingBody(entity))?;
        if rb.is_dynamic() && f != Vec3::ZERO {
            let com = vec3_from_rapier(rb.center_of_mass());
            let torque = (p - com).cross(f);
            if !torque.is_finite() {
                return Err(Physics3DError::InvalidValue { name: "force_at_point", reason: "computed torque overflowed" });
            }
            self.forces.push(QueuedForce::ForceAtPoint { entity, handle, force: f, point: p });
        }
        Ok(())
    }

    /// Apply an instantaneous linear impulse (N*s) at a world-space `point`.
    ///
    /// Generates both linear velocity change and angular velocity change from
    /// `(point - world_com) × impulse`. Non-dynamic bodies are a no-op. Rejects non-finite inputs
    /// and overflowing torque without disturbing the body.
    pub fn apply_impulse_at_point(&mut self, entity: Entity, impulse: Vec3, point: Vec3) -> Result<(), Physics3DError> {
        let j = validate_vec3(impulse, "impulse")?;
        let p = validate_vec3(point, "point")?;
        let handle = self.body_records.get(&entity).map(|r| r.handle).ok_or(Physics3DError::MissingBody(entity))?;
        let rb = self.bodies.get_mut(handle).ok_or(Physics3DError::MissingBody(entity))?;
        if rb.is_dynamic() && j != Vec3::ZERO {
            let com = vec3_from_rapier(rb.center_of_mass());
            let torque = (p - com).cross(j);
            if !torque.is_finite() {
                return Err(Physics3DError::InvalidValue { name: "impulse_at_point", reason: "computed torque overflowed" });
            }
            rb.apply_impulse_at_point(vec3_to_rapier(j), vec3_to_rapier(p), true);
        }
        Ok(())
    }

    /// Apply an unblocked radial explosion impulse with linear distance falloff to all matching
    /// dynamic bodies within `radius` of `center`, in deterministic `entity_to_bits` order.
    ///
    /// Each dynamic body receives an impulse of magnitude `strength * (1.0 - dist / radius)`
    /// directed from `center` toward the body's center of mass (`+Y` if `dist <= 1e-6`). Compound
    /// bodies are hit once per body, not once per collider.
    ///
    /// To block the blast behind walls or obstacles, use
    /// [`explosion_occluded`](Self::explosion_occluded).
    pub fn explosion(
        &mut self,
        center: Vec3,
        radius: f32,
        strength: f32,
        filter: &QueryFilter3D,
    ) -> Result<Vec<ExplosionHit3D>, Physics3DError> {
        self.explosion_inner(center, radius, strength, filter, None)
    }

    /// Same as [`explosion`](Self::explosion), but skips any body whose line of sight from
    /// `center` to its center of mass is blocked by a collider matching `occlusion_filter`.
    ///
    /// The target body's own colliders are automatically excluded from its occlusion ray check.
    /// Rays use `solid = true`, so a `center` inside an obstacle matching `occlusion_filter`
    /// blocks everything behind that obstacle.
    pub fn explosion_occluded(
        &mut self,
        center: Vec3,
        radius: f32,
        strength: f32,
        filter: &QueryFilter3D,
        occlusion_filter: &QueryFilter3D,
    ) -> Result<Vec<ExplosionHit3D>, Physics3DError> {
        self.explosion_inner(center, radius, strength, filter, Some(occlusion_filter))
    }

    fn explosion_inner(
        &mut self,
        center: Vec3,
        radius: f32,
        strength: f32,
        filter: &QueryFilter3D,
        occlusion_filter: Option<&QueryFilter3D>,
    ) -> Result<Vec<ExplosionHit3D>, Physics3DError> {
        let center = validate_vec3(center, "explosion.center")?;
        let radius = validate_positive(radius, "explosion.radius")?;
        let strength = validate_non_negative(strength, "explosion.strength")?;
        if !filter.include_dynamic || strength == 0.0 {
            return Ok(Vec::new());
        }

        let mut dynamic_filter = filter.clone();
        dynamic_filter.include_fixed = false;
        dynamic_filter.include_kinematic = false;
        let overlapping = self.intersect_shape(&ColliderShape3D::Ball { radius }, center, Quat::IDENTITY, &dynamic_filter)?;

        let mut seen = HashSet::new();
        let mut candidates = Vec::new();
        for col_entity in overlapping {
            let body_e = self.collider_records.get(&col_entity).and_then(|r| r.parent_body);
            let Some(body_e) = body_e else { continue };
            if seen.insert(body_e) {
                candidates.push(body_e);
            }
        }
        candidates.sort_by_key(|e| entity_to_bits(*e));

        let mut hits = Vec::new();
        let mut impulses_to_apply: Vec<(RigidBodyHandle, Vec3)> = Vec::new();
        for body_e in candidates {
            let Some(handle) = self.body_records.get(&body_e).map(|r| r.handle) else { continue };
            let Some(rb) = self.bodies.get(handle) else { continue };
            if !rb.is_dynamic() {
                continue;
            }
            let com = vec3_from_rapier(rb.center_of_mass());
            if !com.is_finite() {
                continue;
            }
            let delta = com - center;
            let dist = delta.length();
            if !dist.is_finite() || dist >= radius {
                continue;
            }
            let falloff = (1.0 - dist / radius).clamp(0.0, 1.0);
            if falloff <= 0.0 {
                continue;
            }
            let dir = if dist <= 1e-6 { Vec3::Y } else { delta * dist.recip() };
            if let Some(occ_base) = occlusion_filter
                && dist > 1e-6
            {
                let mut occ = occ_base.clone();
                occ.exclude_entities.push(body_e);
                if self.cast_ray(center, dir, dist, true, &occ).is_some() {
                    continue;
                }
            }
            let impulse = dir * (strength * falloff);
            if !impulse.is_finite() || impulse == Vec3::ZERO {
                continue;
            }
            impulses_to_apply.push((handle, impulse));
            hits.push(ExplosionHit3D { body: body_e, impulse, distance: dist });
        }

        for (handle, impulse) in impulses_to_apply {
            if let Some(rb) = self.bodies.get_mut(handle) {
                rb.apply_impulse(vec3_to_rapier(impulse), true);
            }
        }
        Ok(hits)
    }

    pub(crate) fn begin_pre_update_forces(&mut self) {
        self.forces.slot = ForceSlot::Frame;
    }

    pub(crate) fn begin_fixed_step_forces(&mut self) {
        self.forces.slot = ForceSlot::Step;
    }

    pub(crate) fn begin_update_frame_forces(&mut self) {
        self.forces.frame_forces.clear();
        self.forces.slot = ForceSlot::Frame;
    }

    /// Save pre-step raw `user_force`/`user_torque` for every dynamic body touched by
    /// `ConstantForce3D`, `frame_forces`, or `step_forces`, then add our deltas for this step.
    pub(crate) fn apply_forces_for_step(&mut self) {
        if self.forces.is_empty() {
            return;
        }
        self.forces.saved_user_forces.clear();

        // 1. Apply frame-scoped forces (from PreUpdate/Update/PostUpdate) and step-scoped forces
        //    (from FixedUpdate or standalone step_raw) first so any body woken by them also sees
        //    its `ConstantForce3D` on the same step.
        for slot_idx in 0..2 {
            let list =
                if slot_idx == 0 { std::mem::take(&mut self.forces.frame_forces) } else { std::mem::take(&mut self.forces.step_forces) };
            for q in &list {
                let (entity, handle) = match *q {
                    QueuedForce::Force { entity, handle, .. }
                    | QueuedForce::Torque { entity, handle, .. }
                    | QueuedForce::ForceAtPoint { entity, handle, .. } => (entity, handle),
                };
                if !self.body_records.get(&entity).is_some_and(|r| r.handle == handle) {
                    continue;
                }
                let Some(rb) = self.bodies.get(handle) else { continue };
                if !rb.is_dynamic() {
                    continue;
                }
                let (world_f, world_t) = match *q {
                    QueuedForce::Force { force, .. } => (force, Vec3::ZERO),
                    QueuedForce::Torque { torque, .. } => (Vec3::ZERO, torque),
                    QueuedForce::ForceAtPoint { force, point, .. } => {
                        let com = vec3_from_rapier(rb.center_of_mass());
                        let tau = (point - com).cross(force);
                        if !tau.is_finite() {
                            efeengine_core::prelude::global_warn("Physics3D::apply_force_at_point skipped overflowing torque during step");
                            continue;
                        }
                        (force, tau)
                    }
                };
                add_temp_force(&mut self.bodies, &mut self.forces.saved_user_forces, handle, world_f, world_t, true);
            }
            if slot_idx == 0 {
                self.forces.frame_forces = list;
            } else {
                // Step-scoped forces are consumed by this single step.
                let mut cleared = list;
                cleared.clear();
                self.forces.step_forces = cleared;
            }
        }

        // 2. Apply constant forces (sorted by entity id for determinism; skip sleeping bodies).
        if self.forces.constant_forces.len() > 0 {
            self.forces.active_scratch.clear();
            for (&entity, rec) in self.forces.constant_forces.iter() {
                if let Some(handle) = rec.last_handle
                    && self.body_records.get(&entity).is_some_and(|r| r.handle == handle)
                {
                    self.forces.active_scratch.push((entity, handle, rec.force, rec.torque, rec.space));
                }
            }
            self.forces.active_scratch.sort_by_key(|(e, ..)| entity_to_bits(*e));
            let mut active = std::mem::take(&mut self.forces.active_scratch);
            for &(_, handle, force, torque, space) in &active {
                if force == Vec3::ZERO && torque == Vec3::ZERO {
                    continue;
                }
                let Some(rb) = self.bodies.get(handle) else { continue };
                if !rb.is_dynamic() || rb.is_sleeping() {
                    continue;
                }
                let (world_f, world_t) = match space {
                    ForceSpace3D::World => (force, torque),
                    ForceSpace3D::Local => {
                        let rot = quat_from_rapier(*rb.rotation());
                        (rot * force, rot * torque)
                    }
                };
                if !world_f.is_finite() || !world_t.is_finite() {
                    continue;
                }
                add_temp_force(&mut self.bodies, &mut self.forces.saved_user_forces, handle, world_f, world_t, false);
            }
            active.clear();
            self.forces.active_scratch = active;
        }
    }

    /// Restore exact pre-step raw `user_force`/`user_torque` on every body modified by
    /// [`apply_forces_for_step`](Self::apply_forces_for_step), without changing sleep state.
    pub(crate) fn restore_forces_after_step(&mut self) {
        if self.forces.saved_user_forces.is_empty() {
            return;
        }
        for (handle, (orig_f, orig_t)) in self.forces.saved_user_forces.drain() {
            if let Some(rb) = self.bodies.get_mut(handle) {
                rb.reset_forces(false);
                rb.reset_torques(false);
                if orig_f != RVector::ZERO {
                    rb.add_force(orig_f, false);
                }
                if orig_t != RVector::ZERO {
                    rb.add_torque(orig_t, false);
                }
            }
        }
    }
}

fn add_temp_force(
    bodies: &mut rapier3d::dynamics::RigidBodySet,
    saved: &mut std::collections::HashMap<RigidBodyHandle, (RVector, RVector)>,
    handle: RigidBodyHandle,
    force: Vec3,
    torque: Vec3,
    wake: bool,
) {
    if force == Vec3::ZERO && torque == Vec3::ZERO {
        return;
    }
    let Some(rb) = bodies.get_mut(handle) else { return };
    if !rb.is_dynamic() {
        return;
    }
    saved.entry(handle).or_insert_with(|| (rb.user_force(), rb.user_torque()));
    if force != Vec3::ZERO {
        rb.add_force(vec3_to_rapier(force), wake);
    }
    if torque != Vec3::ZERO {
        rb.add_torque(vec3_to_rapier(torque), wake);
    }
}

/// Level-triggered reconciliation for [`ConstantForce3D`] components.
///
/// Called at the end of `sync_world` using the same `pass_gen` so warnings prune and re-arm
/// consistently with `RigidBody3D` and `Collider3D`.
pub(crate) fn sync_constant_forces(physics: &mut Physics3D, world: &World, pass_gen: u64) {
    let prev_count = physics.forces.constant_forces.len();
    let mut seen_existing = 0usize;

    for (e, spec, ticks) in &mut world.query::<(Entity, &ConstantForce3D, Ticks<ConstantForce3D>)>() {
        let cur_handle = physics.body_records.get(&e).map(|r| r.handle);
        let cur_dynamic = cur_handle.and_then(|h| physics.bodies.get(h)).is_some_and(|rb| rb.is_dynamic());

        if let Some(rec) = physics.forces.constant_forces.get_mut(&e) {
            if rec.seen_gen != pass_gen {
                rec.seen_gen = pass_gen;
                seen_existing += 1;
            }
            let valid = spec.force.is_finite() && spec.torque.is_finite();
            if !valid {
                physics.warnings.warn_once(
                    e,
                    WarnKind::ConstantForce,
                    &format!("Physics3D ignored invalid ConstantForce3D on entity {e:?}: force and torque must be finite"),
                    pass_gen,
                );
                rec.has_error = true;
                rec.last_handle = cur_handle;
                rec.last_was_dynamic = cur_dynamic;
                continue;
            }
            physics.warnings.clear(e, WarnKind::ConstantForce);
            let value_changed = rec.force.x.to_bits() != spec.force.x.to_bits()
                || rec.force.y.to_bits() != spec.force.y.to_bits()
                || rec.force.z.to_bits() != spec.force.z.to_bits()
                || rec.torque.x.to_bits() != spec.torque.x.to_bits()
                || rec.torque.y.to_bits() != spec.torque.y.to_bits()
                || rec.torque.z.to_bits() != spec.torque.z.to_bits()
                || rec.space != spec.space;
            let readded = match (rec.ticks, ticks) {
                (Some(prev), Some(cur)) => prev.added != cur.added,
                _ => false,
            };
            let handle_changed = rec.last_handle != cur_handle;
            let became_dynamic = !rec.last_was_dynamic && cur_dynamic;
            let wake = cur_dynamic
                && (spec.force != Vec3::ZERO || spec.torque != Vec3::ZERO)
                && (value_changed || readded || handle_changed || became_dynamic);
            rec.ticks = ticks;
            rec.last_handle = cur_handle;
            rec.last_was_dynamic = cur_dynamic;
            rec.force = spec.force;
            rec.torque = spec.torque;
            rec.space = spec.space;
            rec.has_error = false;
            if wake
                && let Some(h) = cur_handle
                && let Some(rb) = physics.bodies.get_mut(h)
            {
                rb.wake_up(true);
            }
            continue;
        }

        if !spec.force.is_finite() || !spec.torque.is_finite() {
            physics.warnings.warn_once(
                e,
                WarnKind::ConstantForce,
                &format!("Physics3D ignored invalid ConstantForce3D on entity {e:?}: force and torque must be finite"),
                pass_gen,
            );
            continue;
        }
        physics.warnings.clear(e, WarnKind::ConstantForce);
        physics.forces.constant_forces.insert(
            e,
            ConstantForceRecord {
                seen_gen: pass_gen,
                ticks,
                last_handle: cur_handle,
                last_was_dynamic: cur_dynamic,
                force: spec.force,
                torque: spec.torque,
                space: spec.space,
                has_error: false,
            },
        );
        if cur_dynamic
            && (spec.force != Vec3::ZERO || spec.torque != Vec3::ZERO)
            && let Some(h) = cur_handle
            && let Some(rb) = physics.bodies.get_mut(h)
        {
            rb.wake_up(true);
        }
    }

    if seen_existing != prev_count {
        physics.forces.dead_scratch.clear();
        physics.forces.dead_scratch.extend(physics.forces.constant_forces.iter().filter(|(_, r)| r.seen_gen != pass_gen).map(|(&e, _)| e));
        let mut dead = std::mem::take(&mut physics.forces.dead_scratch);
        for &e in &dead {
            physics.forces.constant_forces.remove(&e);
        }
        dead.clear();
        physics.forces.dead_scratch = dead;
    }
}

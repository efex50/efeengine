//! Level-triggered reconciliation between ECS [`Joint3D`] components and Rapier's
//! `ImpulseJointSet`, plus break-threshold evaluation and event emission.
//!
//! Only joints recorded in [`Physics3D::joints`] are updated, broken, or removed; joints created
//! directly through `Physics3D::impulse_joints_mut()` are left untouched.

use efeengine_core::ecs::ComponentTicks;
use efeengine_core::hecs::{Entity, Ticks, World};
use efeengine_core::math::{Affine3A, Quat, Vec3};
use rapier3d::dynamics::{
    GenericJoint, GenericJointBuilder, ImpulseJoint, ImpulseJointHandle, IslandManager, JointAxesMask, JointAxis, MotorModel,
    RigidBodyHandle, RigidBodySet,
};

use crate::convert::{
    affine_to_pose_scale, normalize_quat, pose_to_rapier, validate_finite, validate_non_negative, validate_positive, validate_unit_dir,
    validate_vec3, vec3_to_rapier,
};
use crate::error::Physics3DError;
use crate::joint_components::{Joint3D, JointBroken3D, JointKind3D, JointLimits3D, JointMotor3D};
use crate::joint_records::{EndpointCacheKey, JointErrorCache, JointPropsBits, JointRecord};
use crate::warnings::WarnKind;
use crate::world::Physics3D;

impl Physics3D {
    /// Raw Rapier impulse-joint handle for an ECS [`Joint3D`] entity, if synced and unbroken.
    /// Follows `rapier3d` `0.36.1`.
    pub fn joint_handle(&self, entity: Entity) -> Option<ImpulseJointHandle> {
        self.joints.records.get(&entity).and_then(|r| r.handle)
    }

    /// Number of ECS [`Joint3D`] records tracked by the sync layer (including joints waiting for
    /// their bodies or rejected with a warning).
    pub fn tracked_joint_count(&self) -> usize {
        self.joints.records.len()
    }

    /// Joint-break events produced by the single most recent [`step_raw`](Self::step_raw) call.
    ///
    /// Cleared at the start of `PreUpdate` (so 0-step frames expose an empty slice) and when
    /// `step_raw` skips on a non-positive or non-finite `dt`. On multi-step frames, prefer
    /// `cx.events::<JointBroken3D>()` in `Update`/`PostUpdate`.
    pub fn last_broken_joint_events(&self) -> &[JointBroken3D] {
        &self.joints.last_broken
    }

    /// Evaluate break thresholds for currently active breakable joints after a step.
    pub(crate) fn check_broken_joints(&mut self, dt: f32) {
        self.joints.last_broken.clear();
        if self.joints.breakable.is_empty() || !dt.is_finite() || dt <= 0.0 {
            return;
        }
        let mut candidates = std::mem::take(&mut self.joints.scratch_break);
        candidates.clear();
        candidates.extend(self.joints.breakable.iter().copied());
        candidates.sort_by_key(|e| e.id());
        for &e in &candidates {
            let Some(rec) = self.joints.records.get(&e) else {
                self.joints.breakable.remove(&e);
                continue;
            };
            let Some(handle) = rec.handle else {
                self.joints.breakable.remove(&e);
                continue;
            };
            let Some(joint) = self.impulse_joints.get(handle) else {
                self.joints.breakable.remove(&e);
                if let Some(rec) = self.joints.records.get_mut(&e) {
                    rec.handle = None;
                }
                continue;
            };
            let (lin_imp, ang_imp) = joint_impulse_magnitudes(joint);
            let substep_impulse = lin_imp.max(ang_imp);
            if !substep_impulse.is_finite() {
                continue;
            }
            // Rapier 0.36.1's TGS solver writes back only the final internal substep (`dt / num_solver_iterations`).
            let substeps = self.integration_parameters.num_solver_iterations.max(1) as f32;
            let impulse = substep_impulse * substeps;
            let force = impulse / dt;
            let exceeded = rec.break_force.is_some_and(|limit| force > limit) || rec.break_impulse.is_some_and(|limit| impulse > limit);
            if exceeded {
                let (body1, body2, h1, h2) = (rec.body1, rec.body2, rec.body1_handle, rec.body2_handle);
                self.impulse_joints.remove(handle, true);
                wake_body_raw(&mut self.islands, &mut self.bodies, h1);
                wake_body_raw(&mut self.islands, &mut self.bodies, h2);
                if let Some(rec) = self.joints.records.get_mut(&e) {
                    rec.handle = None;
                    rec.broken = true;
                }
                self.joints.breakable.remove(&e);
                self.joints.last_broken.push(JointBroken3D { entity: e, body1, body2, impulse, force });
            }
        }
        candidates.clear();
        self.joints.scratch_break = candidates;
    }

    /// Remove broken `Joint3D` components from `world` and drop their records after `step_raw`,
    /// returning the events produced by that step for immediate broadcast.
    pub(crate) fn finalize_broken_joints(&mut self, world: &mut World) -> Vec<JointBroken3D> {
        if self.joints.last_broken.is_empty() {
            return Vec::new();
        }
        let events = self.joints.last_broken.clone();
        for ev in &events {
            let should_remove = self.joints.records.get(&ev.entity).is_some_and(|r| r.broken && r.handle.is_none());
            if should_remove {
                let _ = world.remove_one::<Joint3D>(ev.entity);
                self.joints.records.remove(&ev.entity);
                self.joints.breakable.remove(&ev.entity);
            }
        }
        events
    }
}

fn wake_body_raw(islands: &mut IslandManager, bodies: &mut RigidBodySet, handle: RigidBodyHandle) {
    if bodies.get(handle).is_some_and(|rb| !rb.is_fixed() && rb.is_enabled()) {
        islands.wake_up(bodies, handle, true);
    }
}

fn wake_pair(physics: &mut Physics3D, h1: RigidBodyHandle, h2: RigidBodyHandle) {
    wake_body_raw(&mut physics.islands, &mut physics.bodies, h1);
    wake_body_raw(&mut physics.islands, &mut physics.bodies, h2);
}

fn joint_impulse_magnitudes(joint: &ImpulseJoint) -> (f32, f32) {
    let d = &joint.data;
    let mut lin = [0.0f32; 3];
    let mut ang = [0.0f32; 3];
    let axes = [
        (0usize, JointAxesMask::LIN_X),
        (1, JointAxesMask::LIN_Y),
        (2, JointAxesMask::LIN_Z),
        (3, JointAxesMask::ANG_X),
        (4, JointAxesMask::ANG_Y),
        (5, JointAxesMask::ANG_Z),
    ];
    for (idx, mask) in axes {
        let mut mag = 0.0f32;
        if d.locked_axes.contains(mask) {
            mag = joint.impulses[idx].abs();
        }
        let mut free_mag = 0.0f32;
        if d.limit_axes.contains(mask) {
            free_mag = free_mag.max(d.limits[idx].impulse.abs());
        }
        if d.motor_axes.contains(mask) {
            free_mag = free_mag.max(d.motors[idx].impulse.abs());
        }
        mag += free_mag;
        if idx < 3 {
            lin[idx] = mag;
        } else {
            ang[idx - 3] = mag;
        }
    }
    (Vec3::from_array(lin).length(), Vec3::from_array(ang).length())
}

/// Clear handles on any tracked joints attached to a rigid body that was just removed from Rapier
/// and wake the surviving partner bodies immediately.
pub(crate) fn invalidate_joints_for_body(physics: &mut Physics3D, body_entity: Entity, body_handle: RigidBodyHandle) {
    if physics.joints.records.len() == 0 {
        return;
    }
    let mut partners = std::mem::take(&mut physics.joints.scratch_dead);
    partners.clear();
    let mut to_wake = Vec::new();
    for (&je, rec) in physics.joints.records.iter() {
        if rec.handle.is_some()
            && (rec.body1_handle == body_handle || rec.body2_handle == body_handle || rec.body1 == body_entity || rec.body2 == body_entity)
        {
            partners.push(je);
            if rec.body1_handle != body_handle {
                to_wake.push(rec.body1_handle);
            }
            if rec.body2_handle != body_handle {
                to_wake.push(rec.body2_handle);
            }
        }
    }
    for &je in &partners {
        physics.joints.breakable.remove(&je);
        if let Some(rec) = physics.joints.records.get_mut(&je) {
            rec.handle = None;
        }
    }
    for h in to_wake {
        wake_body_raw(&mut physics.islands, &mut physics.bodies, h);
    }
    partners.clear();
    physics.joints.scratch_dead = partners;
}

fn remove_joint_handle(physics: &mut Physics3D, handle: ImpulseJointHandle, h1: RigidBodyHandle, h2: RigidBodyHandle) {
    physics.impulse_joints.remove(handle, true);
    wake_pair(physics, h1, h2);
}

fn remove_joint_entity(physics: &mut Physics3D, e: Entity) {
    physics.joints.breakable.remove(&e);
    if let Some(rec) = physics.joints.records.remove(&e)
        && let Some(h) = rec.handle
    {
        remove_joint_handle(physics, h, rec.body1_handle, rec.body2_handle);
    }
}

enum ResolvedEndpoint {
    Ready {
        body: Entity,
        handle: RigidBodyHandle,
        rel_affine: Affine3A,
        rel_rot: Quat,
        rel_pose_bits: Option<[u32; 12]>,
        rel_scale_bits: Option<[u32; 3]>,
    },
    Missing,
    InvalidPose(Physics3DError),
}

fn resolve_endpoint(physics: &Physics3D, raw: Entity) -> ResolvedEndpoint {
    if let Some(rec) = physics.body_records.get(&raw) {
        return ResolvedEndpoint::Ready {
            body: raw,
            handle: rec.handle,
            rel_affine: Affine3A::IDENTITY,
            rel_rot: Quat::IDENTITY,
            rel_pose_bits: None,
            rel_scale_bits: None,
        };
    }
    let Some(col_rec) = physics.collider_records.get(&raw) else {
        return ResolvedEndpoint::Missing;
    };
    let Some(body_e) = col_rec.parent_body else {
        return ResolvedEndpoint::Missing;
    };
    let Some(body_rec) = physics.body_records.get(&body_e) else {
        return ResolvedEndpoint::Missing;
    };
    if physics.hier.is_invalid(raw) {
        return ResolvedEndpoint::InvalidPose(Physics3DError::InvalidParentTransform);
    }
    let body_world = physics.hier.world_affine(body_e);
    let body_scale = match affine_to_pose_scale(body_world) {
        Ok((_, _, s)) => s,
        Err(err) => return ResolvedEndpoint::InvalidPose(err),
    };
    let rel = physics.hier.relative_affine_to_ancestor(raw, body_e);
    let scaled_rel = Affine3A::from_scale(body_scale) * rel;
    let (rel_pos, rel_rot, rel_scale) = match affine_to_pose_scale(scaled_rel) {
        Ok(v) => v,
        Err(err) => return ResolvedEndpoint::InvalidPose(err),
    };
    let rel_pose_aff = Affine3A::from_rotation_translation(rel_rot, rel_pos);
    ResolvedEndpoint::Ready {
        body: body_e,
        handle: body_rec.handle,
        rel_affine: scaled_rel,
        rel_rot,
        rel_pose_bits: Some(crate::convert::affine_bits(rel_pose_aff)),
        rel_scale_bits: Some(crate::records::vec3_bits(rel_scale)),
    }
}

fn validate_limits(limits: Option<JointLimits3D>, label: &'static str) -> Result<Option<JointLimits3D>, Physics3DError> {
    let Some(l) = limits else { return Ok(None) };
    let min = validate_finite(l.min, label)?;
    let max = validate_finite(l.max, label)?;
    if min > max {
        return Err(Physics3DError::InvalidValue { name: label, reason: "min must be <= max" });
    }
    Ok(Some(JointLimits3D { min, max }))
}

fn validate_motor(motor: Option<JointMotor3D>) -> Result<Option<JointMotor3D>, Physics3DError> {
    let Some(m) = motor else { return Ok(None) };
    match m {
        JointMotor3D::Velocity { target_velocity, strength, max_force } => {
            let tv = validate_finite(target_velocity, "JointMotor3D.target_velocity")?;
            let st = validate_non_negative(strength, "JointMotor3D.strength")?;
            let mf = match max_force {
                Some(f) => Some(validate_non_negative(f, "JointMotor3D.max_force")?),
                None => None,
            };
            Ok(Some(JointMotor3D::Velocity { target_velocity: tv, strength: st, max_force: mf }))
        }
        JointMotor3D::Position { target_position, stiffness, damping, max_force } => {
            let tp = validate_finite(target_position, "JointMotor3D.target_position")?;
            let k = validate_non_negative(stiffness, "JointMotor3D.stiffness")?;
            let d = validate_non_negative(damping, "JointMotor3D.damping")?;
            let mf = match max_force {
                Some(f) => Some(validate_non_negative(f, "JointMotor3D.max_force")?),
                None => None,
            };
            Ok(Some(JointMotor3D::Position { target_position: tp, stiffness: k, damping: d, max_force: mf }))
        }
    }
}

struct ValidatedJoint {
    kind_tag: u8,
    frame1: rapier3d::math::Pose,
    frame2: rapier3d::math::Pose,
    limits: Option<JointLimits3D>,
    motor: Option<JointMotor3D>,
    max_length: f32,
    rest_length: f32,
    stiffness: f32,
    damping: f32,
    contacts_enabled: bool,
    break_force: Option<f32>,
    break_impulse: Option<f32>,
}

fn transform_anchor(anchor: Vec3, rel_affine: Affine3A, name: &'static str) -> Result<Vec3, Physics3DError> {
    validate_vec3(anchor, name)?;
    validate_vec3(rel_affine.transform_point3(anchor), name)
}

fn validate_and_build_frames(
    spec: &Joint3D,
    rel1: Affine3A,
    rot1: Quat,
    rel2: Affine3A,
    rot2: Quat,
) -> Result<ValidatedJoint, Physics3DError> {
    let a1 = transform_anchor(spec.local_anchor1, rel1, "Joint3D.local_anchor1")?;
    let a2 = transform_anchor(spec.local_anchor2, rel2, "Joint3D.local_anchor2")?;
    let break_force = match spec.break_force {
        Some(f) => Some(validate_positive(f, "Joint3D.break_force")?),
        None => None,
    };
    let break_impulse = match spec.break_impulse {
        Some(j) => Some(validate_positive(j, "Joint3D.break_impulse")?),
        None => None,
    };

    let (kind_tag, r1, r2, limits, motor, max_length, rest_length, stiffness, damping) = match spec.kind {
        JointKind3D::Fixed { local_rot1, local_rot2 } => {
            let q1 = normalize_quat(rot1 * normalize_quat(local_rot1)?)?;
            let q2 = normalize_quat(rot2 * normalize_quat(local_rot2)?)?;
            (0, q1, q2, None, None, 0.0, 0.0, 0.0, 0.0)
        }
        JointKind3D::Spherical => (1, Quat::IDENTITY, Quat::IDENTITY, None, None, 0.0, 0.0, 0.0, 0.0),
        JointKind3D::Revolute { axis1, axis2, limits, motor } => {
            let u1 = validate_unit_dir(rot1 * validate_unit_dir(axis1, "Joint3D.axis1")?, "Joint3D.axis1")?;
            let u2 = validate_unit_dir(rot2 * validate_unit_dir(axis2, "Joint3D.axis2")?, "Joint3D.axis2")?;
            let lim = validate_limits(limits, "Joint3D.limits")?;
            let mot = validate_motor(motor)?;
            let f1 = GenericJoint::complete_ang_frame(vec3_to_rapier(u1));
            let f2 = GenericJoint::complete_ang_frame(vec3_to_rapier(u2));
            (2, crate::convert::quat_from_rapier(f1), crate::convert::quat_from_rapier(f2), lim, mot, 0.0, 0.0, 0.0, 0.0)
        }
        JointKind3D::Prismatic { axis1, axis2, limits, motor } => {
            let u1 = validate_unit_dir(rot1 * validate_unit_dir(axis1, "Joint3D.axis1")?, "Joint3D.axis1")?;
            let u2 = validate_unit_dir(rot2 * validate_unit_dir(axis2, "Joint3D.axis2")?, "Joint3D.axis2")?;
            let lim = validate_limits(limits, "Joint3D.limits")?;
            let mot = validate_motor(motor)?;
            let f1 = GenericJoint::complete_ang_frame(vec3_to_rapier(u1));
            let f2 = GenericJoint::complete_ang_frame(vec3_to_rapier(u2));
            (3, crate::convert::quat_from_rapier(f1), crate::convert::quat_from_rapier(f2), lim, mot, 0.0, 0.0, 0.0, 0.0)
        }
        JointKind3D::Rope { max_length } => {
            let ml = validate_positive(max_length, "Joint3D.max_length")?;
            (4, Quat::IDENTITY, Quat::IDENTITY, None, None, ml, 0.0, 0.0, 0.0)
        }
        JointKind3D::Spring { rest_length, stiffness, damping } => {
            let rl = validate_non_negative(rest_length, "Joint3D.rest_length")?;
            let k = validate_non_negative(stiffness, "Joint3D.stiffness")?;
            let d = validate_non_negative(damping, "Joint3D.damping")?;
            (5, Quat::IDENTITY, Quat::IDENTITY, None, None, 0.0, rl, k, d)
        }
    };

    Ok(ValidatedJoint {
        kind_tag,
        frame1: pose_to_rapier(a1, r1),
        frame2: pose_to_rapier(a2, r2),
        limits,
        motor,
        max_length,
        rest_length,
        stiffness,
        damping,
        contacts_enabled: spec.contacts_enabled,
        break_force,
        break_impulse,
    })
}

fn apply_limits(data: &mut GenericJoint, axis: JointAxis, limits: Option<JointLimits3D>) {
    let idx = axis as usize;
    match limits {
        None => {
            data.limit_axes.remove(axis.into());
            data.limits[idx].min = -f32::MAX;
            data.limits[idx].max = f32::MAX;
            data.limits[idx].impulse = 0.0;
        }
        Some(l) => {
            data.set_limits(axis, [l.min, l.max]);
        }
    }
}

fn apply_motor(data: &mut GenericJoint, axis: JointAxis, motor: Option<JointMotor3D>) {
    let idx = axis as usize;
    match motor {
        None => {
            data.motor_axes.remove(axis.into());
            data.motors[idx].target_pos = 0.0;
            data.motors[idx].target_vel = 0.0;
            data.motors[idx].stiffness = 0.0;
            data.motors[idx].damping = 0.0;
            data.motors[idx].max_force = f32::MAX;
            data.motors[idx].impulse = 0.0;
            data.motors[idx].model = MotorModel::AccelerationBased;
        }
        Some(JointMotor3D::Velocity { target_velocity, strength, max_force }) => {
            data.set_motor_model(axis, MotorModel::AccelerationBased);
            data.set_motor(axis, 0.0, target_velocity, 0.0, strength);
            data.set_motor_max_force(axis, max_force.unwrap_or(f32::MAX));
        }
        Some(JointMotor3D::Position { target_position, stiffness, damping, max_force }) => {
            data.set_motor_model(axis, MotorModel::AccelerationBased);
            data.set_motor(axis, target_position, 0.0, stiffness, damping);
            data.set_motor_max_force(axis, max_force.unwrap_or(f32::MAX));
        }
    }
}

fn apply_joint_data(data: &mut GenericJoint, v: &ValidatedJoint) {
    data.set_local_frame1(v.frame1);
    data.set_local_frame2(v.frame2);
    data.set_contacts_enabled(v.contacts_enabled);
    match v.kind_tag {
        0 | 1 => {}
        2 => {
            apply_limits(data, JointAxis::AngX, v.limits);
            apply_motor(data, JointAxis::AngX, v.motor);
        }
        3 => {
            apply_limits(data, JointAxis::LinX, v.limits);
            apply_motor(data, JointAxis::LinX, v.motor);
        }
        4 => {
            data.set_limits(JointAxis::LinX, [0.0, v.max_length]);
        }
        5 => {
            data.set_motor_model(JointAxis::LinX, MotorModel::ForceBased);
            data.set_motor_position(JointAxis::LinX, v.rest_length, v.stiffness, v.damping);
        }
        _ => {}
    }
}

fn build_generic_joint(v: &ValidatedJoint) -> GenericJoint {
    let mut data = match v.kind_tag {
        0 => GenericJointBuilder::new(JointAxesMask::LOCKED_FIXED_AXES).build(),
        1 => GenericJointBuilder::new(JointAxesMask::LOCKED_SPHERICAL_AXES).build(),
        2 => GenericJointBuilder::new(JointAxesMask::LOCKED_REVOLUTE_AXES).build(),
        3 => GenericJointBuilder::new(JointAxesMask::LOCKED_PRISMATIC_AXES).build(),
        4 => GenericJointBuilder::new(JointAxesMask::empty()).coupled_axes(JointAxesMask::LIN_AXES).build(),
        _ => GenericJointBuilder::new(JointAxesMask::empty()).coupled_axes(JointAxesMask::LIN_AXES).build(),
    };
    apply_joint_data(&mut data, v);
    data
}

#[inline]
fn endpoint_matches_fast(
    physics: &Physics3D,
    raw: Entity,
    resolved: Entity,
    handle: RigidBodyHandle,
    rel_pose_bits: Option<[u32; 12]>,
    rel_scale_bits: Option<[u32; 3]>,
) -> bool {
    if !physics.body_records.get(&resolved).is_some_and(|r| r.handle == handle) {
        return false;
    }
    match rel_pose_bits {
        None => raw == resolved,
        Some(prev_pose) => {
            !physics.body_records.contains_key(&raw)
                && physics.collider_records.get(&raw).is_some_and(|c| {
                    !c.has_error
                        && c.parent_body == Some(resolved)
                        && Some(c.last_pose_bits) == Some(prev_pose)
                        && Some(c.last_scale_bits) == rel_scale_bits
                })
        }
    }
}

fn endpoint_cache_key(physics: &Physics3D, raw: Entity) -> Option<EndpointCacheKey> {
    if let Some(r) = physics.body_records.get(&raw) {
        return Some(EndpointCacheKey { body: raw, handle: r.handle, rel_pose: None, rel_scale: None, invalid: false });
    }
    let c = physics.collider_records.get(&raw)?;
    let be = c.parent_body?;
    let r = physics.body_records.get(&be)?;
    Some(EndpointCacheKey {
        body: be,
        handle: r.handle,
        rel_pose: Some(c.last_pose_bits),
        rel_scale: Some(c.last_scale_bits),
        invalid: c.has_error || physics.hier.is_invalid(raw),
    })
}

fn record_joint_error(
    physics: &mut Physics3D,
    e: Entity,
    spec: &Joint3D,
    cur_ticks: Option<ComponentTicks>,
    spec_bits: JointPropsBits,
    warn_kind: WarnKind,
    msg: &str,
    pass_gen: u64,
    seen_existing: &mut usize,
) {
    physics.warnings.warn_once(e, warn_kind, msg, pass_gen);
    let cache = JointErrorCache {
        ticks: cur_ticks,
        raw_body1: spec.body1,
        raw_body2: spec.body2,
        spec_bits,
        body1_key: endpoint_cache_key(physics, spec.body1),
        body2_key: endpoint_cache_key(physics, spec.body2),
        warn_kind,
    };
    if let Some(rec) = physics.joints.records.get_mut(&e) {
        if rec.seen_gen != pass_gen {
            rec.seen_gen = pass_gen;
            *seen_existing += 1;
        }
        rec.has_error = true;
        rec.last_error = Some(Box::new(cache));
    } else {
        physics.joints.records.insert(
            e,
            JointRecord {
                handle: None,
                seen_gen: pass_gen,
                ticks: cur_ticks,
                raw_body1: spec.body1,
                raw_body2: spec.body2,
                body1: Entity::DANGLING,
                body2: Entity::DANGLING,
                body1_handle: RigidBodyHandle::invalid(),
                body2_handle: RigidBodyHandle::invalid(),
                body1_rel_pose_bits: None,
                body1_rel_scale_bits: None,
                body2_rel_pose_bits: None,
                body2_rel_scale_bits: None,
                spec_bits,
                kind_tag: spec_bits.kind_tag,
                break_force: None,
                break_impulse: None,
                broken: false,
                has_error: true,
                last_error: Some(Box::new(cache)),
            },
        );
    }
}

/// Reconcile every live [`Joint3D`] entity against Rapier's `ImpulseJointSet` and sweep removed
/// records. Must run after body and collider sync in the same pass so `body_records`,
/// `collider_records`, and `hier` are fresh.
pub(crate) fn sync_joints(physics: &mut Physics3D, world: &World, pass_gen: u64) {
    let prev_count = physics.joints.records.len();
    let mut seen_existing = 0usize;

    for (e, spec, cur_ticks) in &mut world.query::<(Entity, &Joint3D, Ticks<Joint3D>)>() {
        let spec_bits = JointPropsBits::from_joint(spec);

        // Fast idle path: zero allocations, zero Rapier writes, zero epoch bumps.
        if let Some(rec) = physics.joints.records.get(&e) {
            let readded = matches!((rec.ticks, cur_ticks), (Some(prev), Some(cur)) if prev.added != cur.added);
            if !readded {
                if rec.broken {
                    if let Some(rec) = physics.joints.records.get_mut(&e)
                        && rec.seen_gen != pass_gen
                    {
                        rec.seen_gen = pass_gen;
                        seen_existing += 1;
                    }
                    continue;
                }
                if !rec.has_error
                    && let Some(h) = rec.handle
                    && rec.ticks == cur_ticks
                    && rec.raw_body1 == spec.body1
                    && rec.raw_body2 == spec.body2
                    && rec.spec_bits == spec_bits
                    && physics.impulse_joints.contains(h)
                    && endpoint_matches_fast(
                        physics,
                        rec.raw_body1,
                        rec.body1,
                        rec.body1_handle,
                        rec.body1_rel_pose_bits,
                        rec.body1_rel_scale_bits,
                    )
                    && endpoint_matches_fast(
                        physics,
                        rec.raw_body2,
                        rec.body2,
                        rec.body2_handle,
                        rec.body2_rel_pose_bits,
                        rec.body2_rel_scale_bits,
                    )
                {
                    if let Some(rec) = physics.joints.records.get_mut(&e)
                        && rec.seen_gen != pass_gen
                    {
                        rec.seen_gen = pass_gen;
                        seen_existing += 1;
                    }
                    continue;
                }
                if rec.has_error
                    && let Some(err) = rec.last_error.as_deref()
                    && err.ticks == cur_ticks
                    && err.raw_body1 == spec.body1
                    && err.raw_body2 == spec.body2
                    && err.spec_bits == spec_bits
                    && err.body1_key == endpoint_cache_key(physics, spec.body1)
                    && err.body2_key == endpoint_cache_key(physics, spec.body2)
                {
                    let kind = err.warn_kind;
                    if let Some(rec) = physics.joints.records.get_mut(&e)
                        && rec.seen_gen != pass_gen
                    {
                        rec.seen_gen = pass_gen;
                        seen_existing += 1;
                    }
                    // Keep active warning latch stamped for this generation so it is not pruned.
                    physics.warnings.refresh(e, kind, pass_gen);
                    continue;
                }
            }
        }

        // If `Joint3D` was removed and re-inserted (`added` tick changed), recreate cleanly.
        let readded = physics
            .joints
            .records
            .get(&e)
            .is_some_and(|rec| matches!((rec.ticks, cur_ticks), (Some(prev), Some(cur)) if prev.added != cur.added));
        if readded {
            let was_unseen = physics.joints.records.get(&e).is_some_and(|r| r.seen_gen != pass_gen);
            remove_joint_entity(physics, e);
            if was_unseen {
                seen_existing += 1;
            }
            physics.warnings.clear(e, WarnKind::Joint);
            physics.warnings.clear(e, WarnKind::JointBodies);
        }

        let (ep1, ep2) = (resolve_endpoint(physics, spec.body1), resolve_endpoint(physics, spec.body2));
        let (b1, h1, rel1, rot1, rel1_pose, rel1_scale, b2, h2, rel2, rot2, rel2_pose, rel2_scale) = match (ep1, ep2) {
            (
                ResolvedEndpoint::Ready { body: b1, handle: h1, rel_affine: rel1, rel_rot: rot1, rel_pose_bits: p1, rel_scale_bits: s1 },
                ResolvedEndpoint::Ready { body: b2, handle: h2, rel_affine: rel2, rel_rot: rot2, rel_pose_bits: p2, rel_scale_bits: s2 },
            ) => (b1, h1, rel1, rot1, p1, s1, b2, h2, rel2, rot2, p2, s2),
            (ResolvedEndpoint::InvalidPose(err), _) | (_, ResolvedEndpoint::InvalidPose(err)) => {
                record_joint_error(
                    physics,
                    e,
                    spec,
                    cur_ticks,
                    spec_bits,
                    WarnKind::JointBodies,
                    &format!("Physics3D skipped Joint3D on entity {e:?}: invalid compound child pose ({err})"),
                    pass_gen,
                    &mut seen_existing,
                );
                continue;
            }
            _ => {
                // One or both bodies do not exist yet (or were removed). Remove any stale joint
                // without warning so joints spawned before their bodies activate cleanly later.
                physics.warnings.clear(e, WarnKind::Joint);
                physics.warnings.clear(e, WarnKind::JointBodies);
                physics.joints.breakable.remove(&e);
                if let Some(rec) = physics.joints.records.get_mut(&e) {
                    if rec.seen_gen != pass_gen {
                        rec.seen_gen = pass_gen;
                        seen_existing += 1;
                    }
                    let old = rec.handle.take().map(|h| (h, rec.body1_handle, rec.body2_handle));
                    rec.ticks = cur_ticks;
                    rec.raw_body1 = spec.body1;
                    rec.raw_body2 = spec.body2;
                    rec.spec_bits = spec_bits;
                    rec.kind_tag = spec_bits.kind_tag;
                    rec.has_error = false;
                    rec.last_error = None;
                    if let Some((h, oh1, oh2)) = old {
                        remove_joint_handle(physics, h, oh1, oh2);
                    }
                } else {
                    physics.joints.records.insert(
                        e,
                        JointRecord {
                            handle: None,
                            seen_gen: pass_gen,
                            ticks: cur_ticks,
                            raw_body1: spec.body1,
                            raw_body2: spec.body2,
                            body1: Entity::DANGLING,
                            body2: Entity::DANGLING,
                            body1_handle: RigidBodyHandle::invalid(),
                            body2_handle: RigidBodyHandle::invalid(),
                            body1_rel_pose_bits: None,
                            body1_rel_scale_bits: None,
                            body2_rel_pose_bits: None,
                            body2_rel_scale_bits: None,
                            spec_bits,
                            kind_tag: spec_bits.kind_tag,
                            break_force: None,
                            break_impulse: None,
                            broken: false,
                            has_error: false,
                            last_error: None,
                        },
                    );
                }
                continue;
            }
        };

        if b1 == b2 {
            // Two endpoints resolving to the same body cannot form a valid joint.
            if let Some(rec) = physics.joints.records.get_mut(&e)
                && let Some(old_h) = rec.handle.take()
            {
                let (oh1, oh2) = (rec.body1_handle, rec.body2_handle);
                physics.joints.breakable.remove(&e);
                remove_joint_handle(physics, old_h, oh1, oh2);
            }
            physics.warnings.clear(e, WarnKind::Joint);
            record_joint_error(
                physics,
                e,
                spec,
                cur_ticks,
                spec_bits,
                WarnKind::JointBodies,
                &format!("Physics3D ignored Joint3D on entity {e:?}: both endpoints resolve to the same rigid body {b1:?}"),
                pass_gen,
                &mut seen_existing,
            );
            continue;
        }
        physics.warnings.clear(e, WarnKind::JointBodies);

        let validated = match validate_and_build_frames(spec, rel1, rot1, rel2, rot2) {
            Ok(v) => {
                physics.warnings.clear(e, WarnKind::Joint);
                v
            }
            Err(err) => {
                record_joint_error(
                    physics,
                    e,
                    spec,
                    cur_ticks,
                    spec_bits,
                    WarnKind::Joint,
                    &format!("Physics3D ignored invalid Joint3D on entity {e:?}: {err}"),
                    pass_gen,
                    &mut seen_existing,
                );
                continue;
            }
        };

        let existing = physics.joints.records.get(&e).and_then(|r| r.handle.map(|h| (h, r.kind_tag, r.body1_handle, r.body2_handle)));
        let handle = if let Some((h, prev_tag, prev_h1, prev_h2)) = existing {
            if prev_tag == validated.kind_tag && prev_h1 == h1 && prev_h2 == h2 && physics.impulse_joints.contains(h) {
                // In-place update: preserves the Rapier joint handle (e.g. motor target or limits).
                if let Some(j) = physics.impulse_joints.get_mut(h, true) {
                    apply_joint_data(&mut j.data, &validated);
                }
                wake_pair(physics, h1, h2);
                h
            } else {
                if physics.impulse_joints.contains(h) {
                    remove_joint_handle(physics, h, prev_h1, prev_h2);
                }
                let nh = physics.impulse_joints.insert(h1, h2, build_generic_joint(&validated), true);
                wake_pair(physics, h1, h2);
                nh
            }
        } else {
            let nh = physics.impulse_joints.insert(h1, h2, build_generic_joint(&validated), true);
            wake_pair(physics, h1, h2);
            nh
        };

        let is_breakable = validated.break_force.is_some() || validated.break_impulse.is_some();
        if is_breakable {
            physics.joints.breakable.insert(e);
        } else {
            physics.joints.breakable.remove(&e);
        }

        if let Some(rec) = physics.joints.records.get_mut(&e) {
            if rec.seen_gen != pass_gen {
                rec.seen_gen = pass_gen;
                seen_existing += 1;
            }
            rec.handle = Some(handle);
            rec.ticks = cur_ticks;
            rec.raw_body1 = spec.body1;
            rec.raw_body2 = spec.body2;
            rec.body1 = b1;
            rec.body2 = b2;
            rec.body1_handle = h1;
            rec.body2_handle = h2;
            rec.body1_rel_pose_bits = rel1_pose;
            rec.body1_rel_scale_bits = rel1_scale;
            rec.body2_rel_pose_bits = rel2_pose;
            rec.body2_rel_scale_bits = rel2_scale;
            rec.spec_bits = spec_bits;
            rec.kind_tag = validated.kind_tag;
            rec.break_force = validated.break_force;
            rec.break_impulse = validated.break_impulse;
            rec.broken = false;
            rec.has_error = false;
            rec.last_error = None;
        } else {
            physics.joints.records.insert(
                e,
                JointRecord {
                    handle: Some(handle),
                    seen_gen: pass_gen,
                    ticks: cur_ticks,
                    raw_body1: spec.body1,
                    raw_body2: spec.body2,
                    body1: b1,
                    body2: b2,
                    body1_handle: h1,
                    body2_handle: h2,
                    body1_rel_pose_bits: rel1_pose,
                    body1_rel_scale_bits: rel1_scale,
                    body2_rel_pose_bits: rel2_pose,
                    body2_rel_scale_bits: rel2_scale,
                    spec_bits,
                    kind_tag: validated.kind_tag,
                    break_force: validated.break_force,
                    break_impulse: validated.break_impulse,
                    broken: false,
                    has_error: false,
                    last_error: None,
                },
            );
        }
    }

    if seen_existing != prev_count {
        let mut dead = std::mem::take(&mut physics.joints.scratch_dead);
        dead.clear();
        dead.extend(physics.joints.records.iter().filter(|(_, r)| r.seen_gen != pass_gen).map(|(&e, _)| e));
        dead.sort_by_key(|e| e.id());
        for &e in &dead {
            remove_joint_entity(physics, e);
        }
        dead.clear();
        physics.joints.scratch_dead = dead;
    }
}

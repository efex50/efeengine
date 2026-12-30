//! Internal sync bookkeeping records and reusable buffers for [`Joint3D`](crate::Joint3D).

use std::collections::HashSet;

use efeengine_core::ecs::ComponentTicks;
use efeengine_core::hecs::Entity;
use rapier3d::dynamics::{ImpulseJointHandle, RigidBodyHandle};

use crate::joint_components::{Joint3D, JointBroken3D, JointKind3D, JointMotor3D};
use crate::records::{EntityBuildHasher, EntityTable, vec3_bits};
use crate::warnings::WarnKind;

/// Exact bitwise snapshot of a [`Joint3D`] (excluding `body1`/`body2`, stored separately) so idle
/// comparisons detect `-0.0` vs `+0.0` and `NaN` edits with zero allocations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct JointPropsBits {
    pub(crate) anchor1: [u32; 3],
    pub(crate) anchor2: [u32; 3],
    pub(crate) kind_tag: u8,
    pub(crate) p1: [u32; 4],
    pub(crate) p2: [u32; 4],
    pub(crate) limits: Option<[u32; 2]>,
    pub(crate) motor_tag: u8,
    pub(crate) motor_vals: [u32; 3],
    pub(crate) motor_max_force: Option<u32>,
    pub(crate) contacts_enabled: bool,
    pub(crate) break_force: Option<u32>,
    pub(crate) break_impulse: Option<u32>,
}

impl JointPropsBits {
    pub(crate) fn from_joint(j: &Joint3D) -> Self {
        let mut p1 = [0u32; 4];
        let mut p2 = [0u32; 4];
        let mut limits = None;
        let mut motor_tag = 0u8;
        let mut motor_vals = [0u32; 3];
        let mut motor_max_force = None;

        let kind_tag = match j.kind {
            JointKind3D::Fixed { local_rot1, local_rot2 } => {
                p1 = local_rot1.to_array().map(f32::to_bits);
                p2 = local_rot2.to_array().map(f32::to_bits);
                0
            }
            JointKind3D::Spherical => 1,
            JointKind3D::Revolute { axis1, axis2, limits: l, motor: m } => {
                let a1 = vec3_bits(axis1);
                let a2 = vec3_bits(axis2);
                p1 = [a1[0], a1[1], a1[2], 0];
                p2 = [a2[0], a2[1], a2[2], 0];
                limits = l.map(|v| [v.min.to_bits(), v.max.to_bits()]);
                (motor_tag, motor_vals, motor_max_force) = encode_motor(m);
                2
            }
            JointKind3D::Prismatic { axis1, axis2, limits: l, motor: m } => {
                let a1 = vec3_bits(axis1);
                let a2 = vec3_bits(axis2);
                p1 = [a1[0], a1[1], a1[2], 0];
                p2 = [a2[0], a2[1], a2[2], 0];
                limits = l.map(|v| [v.min.to_bits(), v.max.to_bits()]);
                (motor_tag, motor_vals, motor_max_force) = encode_motor(m);
                3
            }
            JointKind3D::Rope { max_length } => {
                p1[0] = max_length.to_bits();
                4
            }
            JointKind3D::Spring { rest_length, stiffness, damping } => {
                p1 = [rest_length.to_bits(), stiffness.to_bits(), damping.to_bits(), 0];
                5
            }
        };

        Self {
            anchor1: vec3_bits(j.local_anchor1),
            anchor2: vec3_bits(j.local_anchor2),
            kind_tag,
            p1,
            p2,
            limits,
            motor_tag,
            motor_vals,
            motor_max_force,
            contacts_enabled: j.contacts_enabled,
            break_force: j.break_force.map(f32::to_bits),
            break_impulse: j.break_impulse.map(f32::to_bits),
        }
    }
}

fn encode_motor(motor: Option<JointMotor3D>) -> (u8, [u32; 3], Option<u32>) {
    match motor {
        None => (0, [0; 3], None),
        Some(JointMotor3D::Velocity { target_velocity, strength, max_force }) => {
            (1, [target_velocity.to_bits(), strength.to_bits(), 0], max_force.map(f32::to_bits))
        }
        Some(JointMotor3D::Position { target_position, stiffness, damping, max_force }) => {
            (2, [target_position.to_bits(), stiffness.to_bits(), damping.to_bits()], max_force.map(f32::to_bits))
        }
    }
}

/// Compact cache key capturing the resolved body handle and compound pose state for an endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EndpointCacheKey {
    pub(crate) body: Entity,
    pub(crate) handle: RigidBodyHandle,
    pub(crate) rel_pose: Option<[u32; 12]>,
    pub(crate) rel_scale: Option<[u32; 3]>,
    pub(crate) invalid: bool,
}

/// Cached signature of a previously rejected [`Joint3D`] update so idle invalid joints skip
/// redundant validation and never spam warnings, while retrying immediately on any edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct JointErrorCache {
    pub(crate) ticks: Option<ComponentTicks>,
    pub(crate) raw_body1: Entity,
    pub(crate) raw_body2: Entity,
    pub(crate) spec_bits: JointPropsBits,
    pub(crate) body1_key: Option<EndpointCacheKey>,
    pub(crate) body2_key: Option<EndpointCacheKey>,
    pub(crate) warn_kind: WarnKind,
}

/// Internal bookkeeping for a synced [`Joint3D`].
#[derive(Clone, Debug)]
pub(crate) struct JointRecord {
    pub(crate) handle: Option<ImpulseJointHandle>,
    pub(crate) seen_gen: u64,
    pub(crate) ticks: Option<ComponentTicks>,
    pub(crate) raw_body1: Entity,
    pub(crate) raw_body2: Entity,
    pub(crate) body1: Entity,
    pub(crate) body2: Entity,
    pub(crate) body1_handle: RigidBodyHandle,
    pub(crate) body2_handle: RigidBodyHandle,
    pub(crate) body1_rel_pose_bits: Option<[u32; 12]>,
    pub(crate) body1_rel_scale_bits: Option<[u32; 3]>,
    pub(crate) body2_rel_pose_bits: Option<[u32; 12]>,
    pub(crate) body2_rel_scale_bits: Option<[u32; 3]>,
    pub(crate) spec_bits: JointPropsBits,
    pub(crate) kind_tag: u8,
    pub(crate) break_force: Option<f32>,
    pub(crate) break_impulse: Option<f32>,
    /// Set once the joint broke in `step_raw` so `sync` does not recreate it for the same component.
    pub(crate) broken: bool,
    pub(crate) has_error: bool,
    pub(crate) last_error: Option<Box<JointErrorCache>>,
}

/// All joint-sync state and reusable scratch buffers bundled into one field on
/// [`Physics3D`](crate::world::Physics3D).
pub(crate) struct JointState {
    pub(crate) records: EntityTable<JointRecord>,
    pub(crate) breakable: HashSet<Entity, EntityBuildHasher>,
    pub(crate) last_broken: Vec<JointBroken3D>,
    pub(crate) scratch_dead: Vec<Entity>,
    pub(crate) scratch_break: Vec<Entity>,
}

impl Default for JointState {
    fn default() -> Self {
        Self {
            records: EntityTable::default(),
            breakable: HashSet::with_hasher(EntityBuildHasher),
            last_broken: Vec::new(),
            scratch_dead: Vec::new(),
            scratch_break: Vec::new(),
        }
    }
}

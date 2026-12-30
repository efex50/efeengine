//! ECS component and event types for 3D physics joints.

use efeengine_core::hecs::Entity;
use efeengine_core::math::{Quat, Vec3};
use efeengine_core::prelude::Component;

/// Linear (metres) or angular (radians) motion limits on a [`Joint3D`]'s free axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JointLimits3D {
    /// Minimum allowed value (must be finite and `<= max`).
    pub min: f32,
    /// Maximum allowed value (must be finite and `>= min`).
    pub max: f32,
}

impl JointLimits3D {
    /// Create limits covering `[min, max]`.
    pub const fn new(min: f32, max: f32) -> Self {
        Self { min, max }
    }
}

/// Motor driving a revolute (radians) or prismatic (metres) [`Joint3D`] axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JointMotor3D {
    /// Drive toward `target_velocity` (rad/s or m/s) with damping `strength` (`>= 0.0`).
    Velocity {
        /// Desired speed along the free axis (must be finite).
        target_velocity: f32,
        /// Damping gain pulling velocity toward `target_velocity` (must be finite and `>= 0.0`).
        strength: f32,
        /// Optional cap on applied torque (N·m) or force (N); must be finite and `>= 0.0`.
        max_force: Option<f32>,
    },
    /// Drive toward `target_position` (rad or m) with spring `stiffness` and `damping` (`>= 0.0`).
    Position {
        /// Desired angle (rad) or offset (m) along the free axis (must be finite).
        target_position: f32,
        /// Spring stiffness pulling toward `target_position` (must be finite and `>= 0.0`).
        stiffness: f32,
        /// Damping resisting relative motion (must be finite and `>= 0.0`).
        damping: f32,
        /// Optional cap on applied torque (N·m) or force (N); must be finite and `>= 0.0`.
        max_force: Option<f32>,
    },
}

impl JointMotor3D {
    /// Create a velocity motor with the given target speed and damping strength.
    pub const fn velocity(target_velocity: f32, strength: f32) -> Self {
        Self::Velocity { target_velocity, strength, max_force: None }
    }

    /// Create a position motor with the given target position, stiffness, and damping.
    pub const fn position(target_position: f32, stiffness: f32, damping: f32) -> Self {
        Self::Position { target_position, stiffness, damping, max_force: None }
    }

    /// Set the maximum torque (N·m) or force (N) the motor can apply.
    pub const fn with_max_force(self, max_force: f32) -> Self {
        match self {
            Self::Velocity { target_velocity, strength, .. } => Self::Velocity { target_velocity, strength, max_force: Some(max_force) },
            Self::Position { target_position, stiffness, damping, .. } => {
                Self::Position { target_position, stiffness, damping, max_force: Some(max_force) }
            }
        }
    }
}

/// Constraint type and kind-specific parameters for a [`Joint3D`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JointKind3D {
    /// Welds both bodies together rigidly at their local frames.
    Fixed {
        /// Local frame rotation on `body1`.
        local_rot1: Quat,
        /// Local frame rotation on `body2`.
        local_rot2: Quat,
    },
    /// Ball-and-socket joint: pins both anchors together and allows free rotation.
    Spherical,
    /// Hinge joint: allows rotation around each body's local axis.
    Revolute {
        /// Hinge axis in `body1`'s local space (normalized on sync).
        axis1: Vec3,
        /// Hinge axis in `body2`'s local space (normalized on sync).
        axis2: Vec3,
        /// Optional angular limits in radians around the hinge axis.
        limits: Option<JointLimits3D>,
        /// Optional angular motor around the hinge axis.
        motor: Option<JointMotor3D>,
    },
    /// Slider joint: allows translation along each body's local axis.
    Prismatic {
        /// Slide axis in `body1`'s local space (normalized on sync).
        axis1: Vec3,
        /// Slide axis in `body2`'s local space (normalized on sync).
        axis2: Vec3,
        /// Optional linear limits in metres along the slide axis.
        limits: Option<JointLimits3D>,
        /// Optional linear motor along the slide axis.
        motor: Option<JointMotor3D>,
    },
    /// Inelastic tether keeping anchor distance at or below `max_length` (must be `> 0.0`).
    Rope {
        /// Maximum allowed distance between the two anchors in metres.
        max_length: f32,
    },
    /// Elastic spring-damper pulling anchor distance toward `rest_length`.
    Spring {
        /// Target distance between the two anchors in metres (must be `>= 0.0`).
        rest_length: f32,
        /// Spring stiffness coefficient (force-based, must be `>= 0.0`).
        stiffness: f32,
        /// Velocity damping coefficient (force-based, must be `>= 0.0`).
        damping: f32,
    },
}

/// 3D physics joint component synchronized into Rapier's `ImpulseJointSet`.
///
/// May live on its own entity (no `Transform3D` needed) or on one of the connected body entities.
/// When `body1` or `body2` refers to a compound child collider entity, sync resolves it to the
/// owning ancestor rigid body and transforms its local anchor and rotation/axis into that body's
/// local space (including the owning body's world scale).
#[derive(Component, Clone, Copy, Debug, PartialEq)]
#[component(tracked)]
pub struct Joint3D {
    /// First connected body (or compound child collider) entity.
    pub body1: Entity,
    /// Second connected body (or compound child collider) entity.
    pub body2: Entity,
    /// Anchor point in `body1`'s local space.
    pub local_anchor1: Vec3,
    /// Anchor point in `body2`'s local space.
    pub local_anchor2: Vec3,
    /// Joint kind and kind-specific parameters.
    pub kind: JointKind3D,
    /// Whether contacts between the two connected bodies are enabled (defaults to `true`).
    pub contacts_enabled: bool,
    /// Optional force threshold (N or N·m, must be finite and `> 0.0`) that breaks the joint.
    pub break_force: Option<f32>,
    /// Optional impulse threshold (N·s or N·m·s, must be finite and `> 0.0`) that breaks the joint.
    ///
    /// Note: `rapier3d` `0.36.1` retains only the last internal solver substep's impulse, so this
    /// value is scaled to the full step (`substep_impulse * num_solver_iterations`); single-frame
    /// spikes absorbed completely in an earlier substep are only observed with `num_solver_iterations == 1`.
    pub break_impulse: Option<f32>,
}

impl Joint3D {
    fn new(body1: Entity, body2: Entity, kind: JointKind3D) -> Self {
        Self {
            body1,
            body2,
            local_anchor1: Vec3::ZERO,
            local_anchor2: Vec3::ZERO,
            kind,
            contacts_enabled: true,
            break_force: None,
            break_impulse: None,
        }
    }

    /// Create a rigid fixed joint between `body1` and `body2`.
    pub fn fixed(body1: Entity, body2: Entity) -> Self {
        Self::new(body1, body2, JointKind3D::Fixed { local_rot1: Quat::IDENTITY, local_rot2: Quat::IDENTITY })
    }

    /// Create a ball-and-socket (spherical) joint between `body1` and `body2`.
    pub fn spherical(body1: Entity, body2: Entity) -> Self {
        Self::new(body1, body2, JointKind3D::Spherical)
    }

    /// Create a hinge (revolute) joint rotating around `axis` in both bodies' local spaces.
    pub fn revolute(body1: Entity, body2: Entity, axis: Vec3) -> Self {
        Self::new(body1, body2, JointKind3D::Revolute { axis1: axis, axis2: axis, limits: None, motor: None })
    }

    /// Create a slider (prismatic) joint sliding along `axis` in both bodies' local spaces.
    pub fn prismatic(body1: Entity, body2: Entity, axis: Vec3) -> Self {
        Self::new(body1, body2, JointKind3D::Prismatic { axis1: axis, axis2: axis, limits: None, motor: None })
    }

    /// Create an inelastic rope joint with maximum anchor distance `max_length`.
    pub fn rope(body1: Entity, body2: Entity, max_length: f32) -> Self {
        Self::new(body1, body2, JointKind3D::Rope { max_length })
    }

    /// Create a force-based spring-damper joint pulling anchors toward `rest_length`.
    pub fn spring(body1: Entity, body2: Entity, rest_length: f32, stiffness: f32, damping: f32) -> Self {
        Self::new(body1, body2, JointKind3D::Spring { rest_length, stiffness, damping })
    }

    /// Set both local anchor positions.
    pub fn with_local_anchors(mut self, anchor1: Vec3, anchor2: Vec3) -> Self {
        self.local_anchor1 = anchor1;
        self.local_anchor2 = anchor2;
        self
    }

    /// Set `body1`'s local anchor position.
    pub fn with_local_anchor1(mut self, anchor1: Vec3) -> Self {
        self.local_anchor1 = anchor1;
        self
    }

    /// Set `body2`'s local anchor position.
    pub fn with_local_anchor2(mut self, anchor2: Vec3) -> Self {
        self.local_anchor2 = anchor2;
        self
    }

    /// Set local frame rotations on a [`JointKind3D::Fixed`] joint (no-op for other kinds).
    pub fn with_local_rotations(mut self, local_rot1: Quat, local_rot2: Quat) -> Self {
        if let JointKind3D::Fixed { local_rot1: r1, local_rot2: r2 } = &mut self.kind {
            *r1 = local_rot1;
            *r2 = local_rot2;
        }
        self
    }

    /// Set separate local axes on a [`JointKind3D::Revolute`] or [`JointKind3D::Prismatic`] joint
    /// (no-op for other kinds).
    pub fn with_axes(mut self, axis1: Vec3, axis2: Vec3) -> Self {
        match &mut self.kind {
            JointKind3D::Revolute { axis1: a1, axis2: a2, .. } | JointKind3D::Prismatic { axis1: a1, axis2: a2, .. } => {
                *a1 = axis1;
                *a2 = axis2;
            }
            _ => {}
        }
        self
    }

    /// Set limits on a [`JointKind3D::Revolute`] (radians) or [`JointKind3D::Prismatic`] (metres)
    /// joint (no-op for other kinds).
    pub fn with_limits(mut self, min: f32, max: f32) -> Self {
        match &mut self.kind {
            JointKind3D::Revolute { limits, .. } | JointKind3D::Prismatic { limits, .. } => {
                *limits = Some(JointLimits3D::new(min, max));
            }
            _ => {}
        }
        self
    }

    /// Set a motor on a [`JointKind3D::Revolute`] or [`JointKind3D::Prismatic`] joint
    /// (no-op for other kinds).
    pub fn with_motor(mut self, motor: JointMotor3D) -> Self {
        match &mut self.kind {
            JointKind3D::Revolute { motor: m, .. } | JointKind3D::Prismatic { motor: m, .. } => {
                *m = Some(motor);
            }
            _ => {}
        }
        self
    }

    /// Enable or disable contacts between the two connected bodies.
    pub fn with_contacts_enabled(mut self, enabled: bool) -> Self {
        self.contacts_enabled = enabled;
        self
    }

    /// Set the force threshold (N or N·m) above which the joint breaks and emits [`JointBroken3D`].
    pub fn with_break_force(mut self, force: f32) -> Self {
        self.break_force = Some(force);
        self
    }

    /// Set the impulse threshold (N·s or N·m·s) above which the joint breaks and emits [`JointBroken3D`].
    pub fn with_break_impulse(mut self, impulse: f32) -> Self {
        self.break_impulse = Some(impulse);
        self
    }
}

/// Emitted once when a [`Joint3D`] exceeds its `break_force` or `break_impulse` threshold and is
/// removed from the simulation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JointBroken3D {
    /// Entity that carried the `Joint3D` component.
    pub entity: Entity,
    /// Resolved first rigid-body entity.
    pub body1: Entity,
    /// Resolved second rigid-body entity.
    pub body2: Entity,
    /// Peak constraint impulse magnitude (N·s or N·m·s) measured on the breaking step.
    pub impulse: f32,
    /// Equivalent force magnitude (`impulse / dt`, N or N·m) measured on the breaking step.
    pub force: f32,
}

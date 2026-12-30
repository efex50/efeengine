//! Force components, explosion hit reports, and internal force-queue state.

use std::collections::HashMap;

use efeengine_core::ecs::ComponentTicks;
use efeengine_core::hecs::Entity;
use efeengine_core::math::Vec3;
use efeengine_core::prelude::Component;
use rapier3d::dynamics::RigidBodyHandle;
use rapier3d::math::Vector as RVector;

use crate::records::EntityTable;

/// Coordinate space in which a [`ConstantForce3D`] applies its force and torque.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ForceSpace3D {
    /// Force and torque are expressed in world coordinates (for example wind or buoyancy).
    #[default]
    World,
    /// Force and torque are rotated by the rigid body's current orientation (for example thrusters).
    Local,
}

/// Persistent force and torque applied on every physics step while present on a dynamic rigid body.
///
/// Synced level-triggered alongside `RigidBody3D` and `Collider3D` without disturbing forces set
/// directly through [`Physics3D::bodies_mut`](crate::Physics3D::bodies_mut). Removing the component
/// stops the force on the next sync. Invalid (non-finite) values warn once per entity and are
/// ignored until repaired.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
#[component(tracked)]
pub struct ConstantForce3D {
    /// Continuous force (Newtons).
    pub force: Vec3,
    /// Continuous torque (N*m).
    pub torque: Vec3,
    /// Coordinate space for `force` and `torque` (world space by default).
    pub space: ForceSpace3D,
}

impl ConstantForce3D {
    /// Create a constant force and torque in world space.
    pub fn new(force: Vec3, torque: Vec3) -> Self {
        Self { force, torque, space: ForceSpace3D::World }
    }

    /// Create a constant force in world space with zero torque.
    pub fn world(force: Vec3) -> Self {
        Self { force, torque: Vec3::ZERO, space: ForceSpace3D::World }
    }

    /// Create a constant force in the body's local space with zero torque.
    pub fn local(force: Vec3) -> Self {
        Self { force, torque: Vec3::ZERO, space: ForceSpace3D::Local }
    }

    /// Set the continuous force (Newtons).
    pub fn with_force(mut self, force: Vec3) -> Self {
        self.force = force;
        self
    }

    /// Set the continuous torque (N*m).
    pub fn with_torque(mut self, torque: Vec3) -> Self {
        self.torque = torque;
        self
    }

    /// Set the coordinate space (`World` or `Local`).
    pub fn with_space(mut self, space: ForceSpace3D) -> Self {
        self.space = space;
        self
    }
}

/// Report for a single dynamic rigid body hit by [`Physics3D::explosion`](crate::Physics3D::explosion)
/// or [`Physics3D::explosion_occluded`](crate::Physics3D::explosion_occluded).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExplosionHit3D {
    /// Dynamic rigid-body entity that received an impulse.
    pub body: Entity,
    /// Linear impulse vector applied to `body` (N*s).
    pub impulse: Vec3,
    /// Distance from the explosion center to the body's center of mass (meters).
    pub distance: f32,
}

/// Selects which force buffer [`Physics3D::apply_force`](crate::Physics3D::apply_force) and
/// friends write into.
///
/// - `Step` (default outside `Engine::frame`, and during `Stage::FixedUpdate`): applied to the
///   single next `step_raw` call and then cleared.
/// - `Frame` (during `Stage::Update`, `PostUpdate`, `RenderExtract`, and `PreUpdate`): applied to
///   every fixed step of the next frame (0, 1, or several), and cleared at the start of the next
///   `Stage::Update`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ForceSlot {
    #[default]
    Step,
    Frame,
}

/// One queued force/torque contribution tagged with the target `(entity, handle)` at call time so
/// despawned or re-inserted entities never receive stale forces.
#[derive(Clone, Copy, Debug)]
pub(crate) enum QueuedForce {
    Force { entity: Entity, handle: RigidBodyHandle, force: Vec3 },
    Torque { entity: Entity, handle: RigidBodyHandle, torque: Vec3 },
    ForceAtPoint { entity: Entity, handle: RigidBodyHandle, force: Vec3, point: Vec3 },
}

/// Level-triggered bookkeeping record for an entity with [`ConstantForce3D`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct ConstantForceRecord {
    pub(crate) seen_gen: u64,
    pub(crate) ticks: Option<ComponentTicks>,
    pub(crate) last_handle: Option<RigidBodyHandle>,
    pub(crate) last_was_dynamic: bool,
    pub(crate) force: Vec3,
    pub(crate) torque: Vec3,
    pub(crate) space: ForceSpace3D,
    pub(crate) has_error: bool,
}

/// Internal force buffers stored on [`Physics3D`](crate::Physics3D).
///
/// Keeps engine-managed forces strictly separate from Rapier's `user_force`/`user_torque` so
/// forces set through raw `bodies_mut()` are never overwritten or cleared.
#[derive(Default)]
pub(crate) struct ForceState {
    pub(crate) slot: ForceSlot,
    pub(crate) step_forces: Vec<QueuedForce>,
    pub(crate) frame_forces: Vec<QueuedForce>,
    pub(crate) constant_forces: EntityTable<ConstantForceRecord>,
    /// Exact pre-step raw `(user_force, user_torque)` for bodies touched in the current step.
    pub(crate) saved_user_forces: HashMap<RigidBodyHandle, (RVector, RVector)>,
    /// Reusable scratch list of dead constant-force entities during sync sweeps.
    pub(crate) dead_scratch: Vec<Entity>,
    /// Reusable scratch list of active constant-force entries sorted by entity ID.
    pub(crate) active_scratch: Vec<(Entity, RigidBodyHandle, Vec3, Vec3, ForceSpace3D)>,
}

impl ForceState {
    #[inline]
    pub(crate) fn push(&mut self, entry: QueuedForce) {
        match self.slot {
            ForceSlot::Step => self.step_forces.push(entry),
            ForceSlot::Frame => self.frame_forces.push(entry),
        }
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.step_forces.is_empty() && self.frame_forces.is_empty() && self.constant_forces.len() == 0
    }
}

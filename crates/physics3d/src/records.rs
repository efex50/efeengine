//! Internal sync bookkeeping records stored on [`Physics3D`](crate::world::Physics3D).

use efeengine_core::hecs::Entity;
use efeengine_core::math::Vec3;
use rapier3d::dynamics::RigidBodyHandle;
use rapier3d::geometry::ColliderHandle;

use crate::components::{Collider3D, ColliderShape3D, CollisionGroups3D, MassProps3D, RigidBody3D};

/// Lightweight snapshot of non-shape [`Collider3D`] properties for change comparison.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ColliderProps {
    pub(crate) friction: f32,
    pub(crate) restitution: f32,
    pub(crate) mass_props: MassProps3D,
    pub(crate) sensor: bool,
    pub(crate) collision_groups: CollisionGroups3D,
    pub(crate) events: bool,
}

impl ColliderProps {
    pub(crate) fn from_collider(c: &Collider3D) -> Self {
        Self {
            friction: c.friction,
            restitution: c.restitution,
            mass_props: c.mass_props,
            sensor: c.sensor,
            collision_groups: c.collision_groups,
            events: c.events,
        }
    }
}

/// Heap-free copy of primitive shapes so material-only edits do not rebuild Rapier's `SharedShape`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum InlineShape {
    Ball(f32),
    Box(Vec3),
    Capsule { half_height: f32, radius: f32 },
    Cylinder { half_height: f32, radius: f32 },
}

impl InlineShape {
    pub(crate) fn from_shape(shape: &ColliderShape3D) -> Option<Self> {
        match *shape {
            ColliderShape3D::Ball { radius } => Some(Self::Ball(radius)),
            ColliderShape3D::Box { half_extents } => Some(Self::Box(half_extents)),
            ColliderShape3D::Capsule { half_height, radius } => Some(Self::Capsule { half_height, radius }),
            ColliderShape3D::Cylinder { half_height, radius } => Some(Self::Cylinder { half_height, radius }),
            ColliderShape3D::ConvexHull { .. } | ColliderShape3D::TriMesh { .. } | ColliderShape3D::HeightField { .. } => None,
        }
    }
}

/// Internal bookkeeping for a synced rigid body.
#[derive(Clone, Debug)]
pub(crate) struct BodyRecord {
    pub(crate) handle: RigidBodyHandle,
    pub(crate) has_transform: bool,
    pub(crate) parent: Option<Entity>,
    /// Last `Transform3D` `(position, rotation)` bits written or observed by physics.
    pub(crate) last_local_pose: Option<([u32; 3], [u32; 4])>,
    /// Last parent world affine bits observed for this body.
    pub(crate) last_parent_bits: Option<[u32; 12]>,
    /// Last validated world scale of the body (detects scale edits affecting attached colliders).
    pub(crate) last_world_scale: Vec3,
    /// Last applied [`RigidBody3D`] component settings (ignoring initial velocity after spawn).
    pub(crate) last_body: RigidBody3D,
}

/// Internal bookkeeping for a synced collider.
#[derive(Clone, Debug)]
pub(crate) struct ColliderRecord {
    pub(crate) handle: ColliderHandle,
    pub(crate) has_transform: bool,
    pub(crate) parent: Option<Entity>,
    /// Owning ancestor rigid body entity, or `None` for standalone static colliders.
    pub(crate) parent_body: Option<Entity>,
    /// Whether this collider lives on the same entity as its owning rigid body.
    pub(crate) attached_to_self: bool,
    /// Last `Transform3D` `(position, rotation)` bits observed (used for standalone colliders).
    pub(crate) last_local_pose: Option<([u32; 3], [u32; 4])>,
    /// Last relative affine bits wrt parent body (for child colliders) or world affine bits (standalone).
    pub(crate) last_pose_bits: [u32; 12],
    /// Last effective world scale baked into the collider's shape.
    pub(crate) last_scale: Vec3,
    /// Last applied non-shape material/flag properties.
    pub(crate) last_props: ColliderProps,
    /// Cached copy of primitive shape variants to avoid rebuilding shapes on material-only edits.
    pub(crate) last_inline_shape: Option<InlineShape>,
}

/// Snapshot of a non-physics ancestor referenced by one or more parented physics entities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WatchedAncestor {
    pub(crate) parent: Option<Entity>,
    pub(crate) has_transform: bool,
    pub(crate) last_local_bits: Option<[u32; 12]>,
}

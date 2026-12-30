//! ECS components for 3D rigid bodies and colliders.

use std::ops::{BitOr, BitOrAssign};

use efeengine_core::math::Vec3;
use efeengine_core::prelude::Component;

/// Motion behavior of a [`RigidBody3D`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RigidBodyType3D {
    /// Simulated by forces, gravity and collisions.
    #[default]
    Dynamic,
    /// Immovable static body with infinite mass.
    Fixed,
    /// Moved by setting its target pose (`Transform3D` or `Physics3D::set_next_kinematic_position`).
    /// Pushes dynamic bodies using the velocity implied by the pose delta.
    KinematicPositionBased,
    /// Moved by setting its linear/angular velocity. Pushes dynamic bodies without being pushed.
    KinematicVelocityBased,
}

/// Bitmask locking translation and/or rotation axes of a [`RigidBody3D`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct LockedAxes3D(u8);

impl LockedAxes3D {
    pub const NONE: Self = Self(0);
    pub const TRANSLATION_X: Self = Self(1 << 0);
    pub const TRANSLATION_Y: Self = Self(1 << 1);
    pub const TRANSLATION_Z: Self = Self(1 << 2);
    pub const TRANSLATION: Self = Self(Self::TRANSLATION_X.0 | Self::TRANSLATION_Y.0 | Self::TRANSLATION_Z.0);
    pub const ROTATION_X: Self = Self(1 << 3);
    pub const ROTATION_Y: Self = Self(1 << 4);
    pub const ROTATION_Z: Self = Self(1 << 5);
    pub const ROTATION: Self = Self(Self::ROTATION_X.0 | Self::ROTATION_Y.0 | Self::ROTATION_Z.0);
    pub const ALL: Self = Self(Self::TRANSLATION.0 | Self::ROTATION.0);

    /// Raw bit representation.
    #[inline]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Construct from raw bits, ignoring unknown bits.
    #[inline]
    pub const fn from_bits_truncate(bits: u8) -> Self {
        Self(bits & Self::ALL.0)
    }

    /// Whether all flags in `other` are set.
    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Return a copy with `other` enabled.
    #[inline]
    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Return a copy with `other` cleared.
    #[inline]
    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// Whether no axes are locked.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl BitOr for LockedAxes3D {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for LockedAxes3D {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// 3D rigid body component synchronized into Rapier by [`Physics3DPlugin`](crate::Physics3DPlugin).
///
/// The body's pose comes from the entity's `Transform3D` (and its `Parent` chain if present).
/// When physics steps, it writes the simulated pose back to `Transform3D`. Changing `Transform3D`
/// from game code teleports a dynamic, fixed, or velocity-kinematic body (and moves a
/// position-kinematic body to its next target pose).
#[derive(Component, Clone, Copy, Debug, PartialEq)]
#[component(tracked)]
pub struct RigidBody3D {
    /// Dynamic, fixed, or kinematic behavior.
    pub body_type: RigidBodyType3D,
    /// Multiplier applied to world gravity (`0.0` floats, `1.0` uses normal gravity).
    pub gravity_scale: f32,
    /// Linear velocity damping (must be finite and `>= 0.0`).
    pub linear_damping: f32,
    /// Angular velocity damping (must be finite and `>= 0.0`).
    pub angular_damping: f32,
    /// Enables Continuous Collision Detection to stop fast bodies tunneling through thin walls.
    pub ccd_enabled: bool,
    /// Axes prevented from translating or rotating.
    pub locked_axes: LockedAxes3D,
    /// Initial linear velocity applied when the body is first created.
    pub initial_linear_velocity: Vec3,
    /// Initial angular velocity (radians/s) applied when the body is first created.
    pub initial_angular_velocity: Vec3,
    /// Whether the body may sleep when at rest.
    pub can_sleep: bool,
}

impl Default for RigidBody3D {
    fn default() -> Self {
        Self {
            body_type: RigidBodyType3D::Dynamic,
            gravity_scale: 1.0,
            linear_damping: 0.0,
            angular_damping: 0.0,
            ccd_enabled: false,
            locked_axes: LockedAxes3D::NONE,
            initial_linear_velocity: Vec3::ZERO,
            initial_angular_velocity: Vec3::ZERO,
            can_sleep: true,
        }
    }
}

impl RigidBody3D {
    /// A dynamic rigid body affected by gravity and forces.
    pub fn dynamic() -> Self {
        Self::default()
    }

    /// A fixed (static) rigid body that never moves.
    pub fn fixed() -> Self {
        Self { body_type: RigidBodyType3D::Fixed, ..Self::default() }
    }

    /// A position-based kinematic body driven by `Transform3D` or `set_next_kinematic_position`.
    pub fn kinematic_position() -> Self {
        Self { body_type: RigidBodyType3D::KinematicPositionBased, ..Self::default() }
    }

    /// A velocity-based kinematic body driven by linear/angular velocity.
    pub fn kinematic_velocity() -> Self {
        Self { body_type: RigidBodyType3D::KinematicVelocityBased, ..Self::default() }
    }

    /// Set the gravity multiplier.
    pub fn with_gravity_scale(mut self, scale: f32) -> Self {
        self.gravity_scale = scale;
        self
    }

    /// Set linear and angular damping.
    pub fn with_damping(mut self, linear: f32, angular: f32) -> Self {
        self.linear_damping = linear;
        self.angular_damping = angular;
        self
    }

    /// Set linear damping.
    pub fn with_linear_damping(mut self, damping: f32) -> Self {
        self.linear_damping = damping;
        self
    }

    /// Set angular damping.
    pub fn with_angular_damping(mut self, damping: f32) -> Self {
        self.angular_damping = damping;
        self
    }

    /// Enable or disable Continuous Collision Detection (CCD).
    pub fn with_ccd(mut self, enabled: bool) -> Self {
        self.ccd_enabled = enabled;
        self
    }

    /// Set locked translation/rotation axes.
    pub fn with_locked_axes(mut self, axes: LockedAxes3D) -> Self {
        self.locked_axes = axes;
        self
    }

    /// Set the initial linear velocity applied when the body is created.
    pub fn with_linear_velocity(mut self, velocity: Vec3) -> Self {
        self.initial_linear_velocity = velocity;
        self
    }

    /// Set the initial angular velocity (radians/s) applied when the body is created.
    pub fn with_angular_velocity(mut self, velocity: Vec3) -> Self {
        self.initial_angular_velocity = velocity;
        self
    }

    /// Set whether this body is allowed to sleep when at rest.
    pub fn with_can_sleep(mut self, can_sleep: bool) -> Self {
        self.can_sleep = can_sleep;
        self
    }
}

/// Bitmask-based collision filtering between colliders and queries.
///
/// Two groups `a` and `b` interact when `(a.memberships & b.filter) != 0 && (b.memberships & a.filter) != 0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CollisionGroups3D {
    /// Bits identifying which groups this collider or query belongs to.
    pub memberships: u32,
    /// Bits identifying which groups it can interact with.
    pub filter: u32,
}

impl Default for CollisionGroups3D {
    fn default() -> Self {
        Self::all()
    }
}

impl CollisionGroups3D {
    /// Member of every group, collides with every group.
    pub const fn all() -> Self {
        Self { memberships: u32::MAX, filter: u32::MAX }
    }

    /// Member of no group, collides with nothing.
    pub const fn none() -> Self {
        Self { memberships: 0, filter: 0 }
    }

    /// Custom memberships and filter masks.
    pub const fn new(memberships: u32, filter: u32) -> Self {
        Self { memberships, filter }
    }
}

/// How a collider contributes mass to its parent rigid body.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MassProps3D {
    /// Compute mass and inertia from shape volume times `density` (must be finite and `>= 0.0`).
    Density(f32),
    /// Use an explicit mass value (must be finite and `>= 0.0`).
    Mass(f32),
}

impl Default for MassProps3D {
    fn default() -> Self {
        Self::Density(1.0)
    }
}

/// Geometric shape of a [`Collider3D`] or shape query.
#[derive(Clone, Debug, PartialEq)]
pub enum ColliderShape3D {
    /// Sphere centered at the collider origin.
    Ball { radius: f32 },
    /// Axis-aligned box defined by its half-extents `(hx, hy, hz)`.
    Box { half_extents: Vec3 },
    /// Capsule aligned along the local +Y axis. Total height is `2 * half_height + 2 * radius`.
    Capsule { half_height: f32, radius: f32 },
    /// Cylinder aligned along the local +Y axis. Total height is `2 * half_height`.
    Cylinder { half_height: f32, radius: f32 },
    /// Convex hull computed from a point cloud (requires at least 4 non-coplanar finite points).
    ConvexHull { points: Vec<Vec3> },
    /// Triangle mesh (typically for static level geometry).
    TriMesh { vertices: Vec<Vec3>, indices: Vec<[u32; 3]> },
    /// Heightfield grid centered at the origin.
    ///
    /// `heights` is row-major (`heights[row * cols + col]`), where `row` advances along `+Z` and
    /// `col` advances along `+X`. `rows` and `cols` must each be at least `2`. `scale` is the total
    /// `(width_x, height_scale_y, depth_z)` extent.
    HeightField { heights: Vec<f32>, rows: usize, cols: usize, scale: Vec3 },
}

impl ColliderShape3D {
    /// Create a sphere shape.
    pub fn ball(radius: f32) -> Self {
        Self::Ball { radius }
    }

    /// Create a box shape from full dimensions `(width, height, depth)`.
    pub fn box_size(size: Vec3) -> Self {
        Self::Box { half_extents: size * 0.5 }
    }

    /// Create a box shape from half-extents `(hx, hy, hz)`.
    pub fn cuboid(hx: f32, hy: f32, hz: f32) -> Self {
        Self::Box { half_extents: Vec3::new(hx, hy, hz) }
    }

    /// Create a +Y-aligned capsule shape.
    pub fn capsule_y(half_height: f32, radius: f32) -> Self {
        Self::Capsule { half_height, radius }
    }

    /// Create a +Y-aligned cylinder shape.
    pub fn cylinder(half_height: f32, radius: f32) -> Self {
        Self::Cylinder { half_height, radius }
    }

    /// Create a convex hull shape from a list of points.
    pub fn convex_hull(points: Vec<Vec3>) -> Self {
        Self::ConvexHull { points }
    }

    /// Create a triangle mesh shape from vertices and triangle indices.
    pub fn trimesh(vertices: Vec<Vec3>, indices: Vec<[u32; 3]>) -> Self {
        Self::TriMesh { vertices, indices }
    }

    /// Create a heightfield shape from row-major height samples (`row` -> +Z, `col` -> +X).
    pub fn heightfield(heights: Vec<f32>, rows: usize, cols: usize, scale: Vec3) -> Self {
        Self::HeightField { heights, rows, cols, scale }
    }
}

/// 3D collider component synchronized into Rapier by [`Physics3DPlugin`](crate::Physics3DPlugin).
///
/// When attached to an entity with [`RigidBody3D`], it attaches directly to that body. When
/// attached to a child entity without its own [`RigidBody3D`], it walks up `Parent` and attaches
/// to the nearest ancestor [`RigidBody3D`] using its relative local transform (compound collider).
/// Without any ancestor body, it becomes a standalone static collider.
#[derive(Component, Clone, Debug, PartialEq)]
#[component(tracked)]
pub struct Collider3D {
    /// Collision geometry.
    pub shape: ColliderShape3D,
    /// Coulomb friction coefficient (must be finite and `>= 0.0`).
    pub friction: f32,
    /// Bounciness (`0.0` = no bounce, `1.0` = elastic; must be finite and `>= 0.0`).
    pub restitution: f32,
    /// Density or explicit mass contribution to the parent body.
    pub mass_props: MassProps3D,
    /// Sensors generate [`SensorEvent3D`](crate::SensorEvent3D) events without physical response.
    pub sensor: bool,
    /// Group membership and interaction mask.
    pub collision_groups: CollisionGroups3D,
    /// Emit [`CollisionEvent3D`](crate::CollisionEvent3D) / [`SensorEvent3D`](crate::SensorEvent3D)
    /// events for this collider (enabled by default).
    pub events: bool,
    /// Emit [`Impact3D`](crate::Impact3D) events when this solid collider hits another solid
    /// collider (disabled by default; zero cost when off).
    pub impact_events: bool,
    /// Minimum contact impulse magnitude (N*s, finite and `>= 0.0`) required to emit an
    /// [`Impact3D`](crate::Impact3D) event when `impact_events` is enabled (default `0.0`).
    pub impact_threshold: f32,
}

impl Collider3D {
    /// Create a collider with the given shape and default material settings.
    pub fn new(shape: ColliderShape3D) -> Self {
        Self {
            shape,
            friction: 0.5,
            restitution: 0.0,
            mass_props: MassProps3D::default(),
            sensor: false,
            collision_groups: CollisionGroups3D::all(),
            events: true,
            impact_events: false,
            impact_threshold: 0.0,
        }
    }

    /// Create a sphere collider.
    pub fn ball(radius: f32) -> Self {
        Self::new(ColliderShape3D::ball(radius))
    }

    /// Create a box collider from half-extents `(hx, hy, hz)`.
    pub fn cuboid(hx: f32, hy: f32, hz: f32) -> Self {
        Self::new(ColliderShape3D::cuboid(hx, hy, hz))
    }

    /// Create a +Y-aligned capsule collider.
    pub fn capsule_y(half_height: f32, radius: f32) -> Self {
        Self::new(ColliderShape3D::capsule_y(half_height, radius))
    }

    /// Create a +Y-aligned cylinder collider.
    pub fn cylinder(half_height: f32, radius: f32) -> Self {
        Self::new(ColliderShape3D::cylinder(half_height, radius))
    }

    /// Create a convex hull collider from points.
    pub fn convex_hull(points: Vec<Vec3>) -> Self {
        Self::new(ColliderShape3D::convex_hull(points))
    }

    /// Create a triangle mesh collider.
    pub fn trimesh(vertices: Vec<Vec3>, indices: Vec<[u32; 3]>) -> Self {
        Self::new(ColliderShape3D::trimesh(vertices, indices))
    }

    /// Create a heightfield collider.
    pub fn heightfield(heights: Vec<f32>, rows: usize, cols: usize, scale: Vec3) -> Self {
        Self::new(ColliderShape3D::heightfield(heights, rows, cols, scale))
    }

    /// Set the friction coefficient.
    pub fn with_friction(mut self, friction: f32) -> Self {
        self.friction = friction;
        self
    }

    /// Set the restitution (bounciness).
    pub fn with_restitution(mut self, restitution: f32) -> Self {
        self.restitution = restitution;
        self
    }

    /// Set density (`kg/m^3`).
    pub fn with_density(mut self, density: f32) -> Self {
        self.mass_props = MassProps3D::Density(density);
        self
    }

    /// Set explicit mass (`kg`).
    pub fn with_mass(mut self, mass: f32) -> Self {
        self.mass_props = MassProps3D::Mass(mass);
        self
    }

    /// Mark this collider as a sensor (trigger volume) or solid collider.
    pub fn with_sensor(mut self, sensor: bool) -> Self {
        self.sensor = sensor;
        self
    }

    /// Set collision groups.
    pub fn with_collision_groups(mut self, groups: CollisionGroups3D) -> Self {
        self.collision_groups = groups;
        self
    }

    /// Enable or disable collision/sensor event generation for this collider.
    pub fn with_events(mut self, events: bool) -> Self {
        self.events = events;
        self
    }

    /// Enable or disable opt-in [`Impact3D`](crate::Impact3D) events for this collider (default `false`).
    pub fn with_impact_events(mut self, impact_events: bool) -> Self {
        self.impact_events = impact_events;
        self
    }

    /// Set the minimum contact impulse magnitude (N*s, finite and `>= 0.0`) required for
    /// [`Impact3D`](crate::Impact3D) events (default `0.0`).
    pub fn with_impact_threshold(mut self, threshold: f32) -> Self {
        self.impact_threshold = threshold;
        self
    }
}

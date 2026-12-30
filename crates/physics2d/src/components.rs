//! ECS components for 2D rigid bodies, colliders, and optional fixed-step interpolation.

use std::ops::{BitOr, BitOrAssign};

use efeengine_core::hecs::Entity;
use efeengine_core::math::Vec2;
use efeengine_core::prelude::{Component, Transform};

/// Motion behavior of a [`RigidBody2D`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RigidBodyType2D {
    /// Simulated by forces, gravity and collisions.
    #[default]
    Dynamic,
    /// Immovable static body with infinite mass.
    Fixed,
    /// Moved by setting its target pose (`Transform`, `Velocity`, or
    /// `Physics2D::set_next_kinematic_position`). Pushes dynamic bodies using the velocity implied
    /// by the pose delta.
    KinematicPositionBased,
    /// Moved by setting its linear/angular velocity (`Physics2D::set_linear_velocity` or the
    /// built-in `Velocity` component). Pushes dynamic bodies without being pushed.
    KinematicVelocityBased,
}

/// Bitmask locking translation and/or rotation axes of a [`RigidBody2D`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct LockedAxes2D(u8);

impl LockedAxes2D {
    pub const NONE: Self = Self(0);
    pub const TRANSLATION_X: Self = Self(1 << 0);
    pub const TRANSLATION_Y: Self = Self(1 << 1);
    pub const TRANSLATION: Self = Self(Self::TRANSLATION_X.0 | Self::TRANSLATION_Y.0);
    pub const ROTATION: Self = Self(1 << 2);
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

impl BitOr for LockedAxes2D {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for LockedAxes2D {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// 2D rigid body component synchronized into Rapier by [`Physics2DPlugin`](crate::Physics2DPlugin).
///
/// The body's pose comes from the entity's `Transform` (and its `Parent` chain if present).
/// When physics steps, it writes the simulated pose back to `Transform`. Changing `Transform`
/// from game code teleports a dynamic, fixed, or velocity-kinematic body (and moves a
/// position-kinematic body to its next target pose).
///
/// Interaction with core's built-in `Velocity` component (which runs at `order::PHYSICS - 1`
/// in `FixedUpdate`):
/// - `KinematicPositionBased`: `Velocity` drives the body's next target pose (moves once).
/// - `KinematicVelocityBased`: `Physics2DPlugin` undoes `Velocity`'s direct `Transform` edit and
///   feeds `Velocity` into Rapier's body velocity (moves once, pushing dynamic bodies cleanly).
/// - `Dynamic` / `Fixed`: `Physics2DPlugin` undoes `Velocity`'s direct `Transform` edit so the
///   body is never moved twice, and logs a one-time warning per entity.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
#[component(tracked)]
pub struct RigidBody2D {
    /// Dynamic, fixed, or kinematic behavior.
    pub body_type: RigidBodyType2D,
    /// Multiplier applied to world gravity (`0.0` floats, `1.0` uses normal gravity).
    pub gravity_scale: f32,
    /// Linear velocity damping (must be finite and `>= 0.0`).
    pub linear_damping: f32,
    /// Angular velocity damping (must be finite and `>= 0.0`).
    pub angular_damping: f32,
    /// Enables Continuous Collision Detection to stop fast bodies tunneling through thin walls.
    pub ccd_enabled: bool,
    /// Axes prevented from translating or rotating.
    pub locked_axes: LockedAxes2D,
    /// Initial linear velocity (world units/s) applied when the body is first created.
    pub initial_linear_velocity: Vec2,
    /// Initial angular velocity (radians/s, CCW) applied when the body is first created.
    pub initial_angular_velocity: f32,
    /// Whether the body may sleep when at rest.
    pub can_sleep: bool,
}

impl Default for RigidBody2D {
    fn default() -> Self {
        Self {
            body_type: RigidBodyType2D::Dynamic,
            gravity_scale: 1.0,
            linear_damping: 0.0,
            angular_damping: 0.0,
            ccd_enabled: false,
            locked_axes: LockedAxes2D::NONE,
            initial_linear_velocity: Vec2::ZERO,
            initial_angular_velocity: 0.0,
            can_sleep: true,
        }
    }
}

impl RigidBody2D {
    /// A dynamic rigid body affected by gravity and forces.
    pub fn dynamic() -> Self {
        Self::default()
    }

    /// A fixed (static) rigid body that never moves.
    pub fn fixed() -> Self {
        Self { body_type: RigidBodyType2D::Fixed, ..Self::default() }
    }

    /// A position-based kinematic body driven by `Transform`, `Velocity`, or
    /// `set_next_kinematic_position`.
    pub fn kinematic_position() -> Self {
        Self { body_type: RigidBodyType2D::KinematicPositionBased, ..Self::default() }
    }

    /// A velocity-based kinematic body driven by linear/angular velocity (or `Velocity`).
    pub fn kinematic_velocity() -> Self {
        Self { body_type: RigidBodyType2D::KinematicVelocityBased, ..Self::default() }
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
    pub fn with_locked_axes(mut self, axes: LockedAxes2D) -> Self {
        self.locked_axes = axes;
        self
    }

    /// Set the initial linear velocity (world units/s) applied when the body is created.
    pub fn with_linear_velocity(mut self, velocity: Vec2) -> Self {
        self.initial_linear_velocity = velocity;
        self
    }

    /// Set the initial angular velocity (radians/s, CCW) applied when the body is created.
    pub fn with_angular_velocity(mut self, velocity: f32) -> Self {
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
pub struct CollisionGroups2D {
    /// Bits identifying which groups this collider or query belongs to.
    pub memberships: u32,
    /// Bits identifying which groups it can interact with.
    pub filter: u32,
}

impl Default for CollisionGroups2D {
    fn default() -> Self {
        Self::all()
    }
}

impl CollisionGroups2D {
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
pub enum MassProps2D {
    /// Compute mass and inertia from shape area (in metres^2, scaled by `length_unit`) times
    /// `density` (must be finite and `>= 0.0`). At default density `1.0`, a
    /// `length_unit x length_unit` box weighs `1 kg`.
    Density(f32),
    /// Use an explicit mass value in kg (must be finite and `>= 0.0`).
    Mass(f32),
}

impl Default for MassProps2D {
    fn default() -> Self {
        Self::Density(1.0)
    }
}

/// Geometric shape of a [`Collider2D`] or shape query (dimensions in world units).
#[derive(Clone, Debug, PartialEq)]
pub enum ColliderShape2D {
    /// Circle centered at the collider origin.
    Ball { radius: f32 },
    /// Axis-aligned rectangle defined by its half-extents `(hx, hy)`.
    Box { half_extents: Vec2 },
    /// Capsule aligned along the local +Y axis. Total height is `2 * half_height + 2 * radius`.
    Capsule { half_height: f32, radius: f32 },
    /// Thin line segment connecting `a` and `b`.
    Segment { a: Vec2, b: Vec2 },
    /// Connected edge chain (typically for static platforms and walls).
    /// When `indices` is `None`, connects consecutive vertices `0-1, 1-2, ...`.
    Polyline { vertices: Vec<Vec2>, indices: Option<Vec<[u32; 2]>> },
    /// Convex polygon computed from a point cloud (requires at least 3 non-collinear finite points).
    ConvexHull { points: Vec<Vec2> },
    /// 2D heightfield centered at the origin along the X axis.
    /// `heights` must have at least `2` finite samples; `scale` is `(total_width_x, height_scale_y)`.
    HeightField { heights: Vec<f32>, scale: Vec2 },
    /// 2D triangle mesh (typically for static level geometry or concave shapes).
    TriMesh { vertices: Vec<Vec2>, indices: Vec<[u32; 3]> },
}

impl ColliderShape2D {
    /// Create a circle shape.
    pub fn ball(radius: f32) -> Self {
        Self::Ball { radius }
    }

    /// Create a box shape from full dimensions `(width, height)`.
    pub fn box_size(size: Vec2) -> Self {
        Self::Box { half_extents: size * 0.5 }
    }

    /// Create a box shape from half-extents `(hx, hy)`.
    pub fn cuboid(hx: f32, hy: f32) -> Self {
        Self::Box { half_extents: Vec2::new(hx, hy) }
    }

    /// Create a +Y-aligned capsule shape.
    pub fn capsule_y(half_height: f32, radius: f32) -> Self {
        Self::Capsule { half_height, radius }
    }

    /// Create a line segment shape connecting `a` and `b`.
    pub fn segment(a: Vec2, b: Vec2) -> Self {
        Self::Segment { a, b }
    }

    /// Create a polyline (edge chain) shape. Pass `None` for `indices` to connect consecutive vertices.
    pub fn polyline(vertices: Vec<Vec2>, indices: Option<Vec<[u32; 2]>>) -> Self {
        Self::Polyline { vertices, indices }
    }

    /// Create a convex hull shape from a list of points.
    pub fn convex_hull(points: Vec<Vec2>) -> Self {
        Self::ConvexHull { points }
    }

    /// Create a 2D heightfield shape spanning `scale.x` along X with heights scaled by `scale.y`.
    pub fn heightfield(heights: Vec<f32>, scale: Vec2) -> Self {
        Self::HeightField { heights, scale }
    }

    /// Create a 2D triangle mesh shape from vertices and triangle indices.
    pub fn trimesh(vertices: Vec<Vec2>, indices: Vec<[u32; 3]>) -> Self {
        Self::TriMesh { vertices, indices }
    }
}

/// 2D collider component synchronized into Rapier by [`Physics2DPlugin`](crate::Physics2DPlugin).
///
/// When attached to an entity with [`RigidBody2D`], it attaches directly to that body. When
/// attached to a child entity without its own [`RigidBody2D`], it walks up `Parent` and attaches
/// to the nearest ancestor [`RigidBody2D`] using its relative local transform (compound collider).
/// Without any ancestor body, it becomes a standalone static collider.
#[derive(Component, Clone, Debug, PartialEq)]
#[component(tracked)]
pub struct Collider2D {
    /// Collision geometry.
    pub shape: ColliderShape2D,
    /// Coulomb friction coefficient (must be finite and `>= 0.0`).
    pub friction: f32,
    /// Bounciness (`0.0` = no bounce, `1.0` = elastic; must be finite and `>= 0.0`).
    pub restitution: f32,
    /// Density or explicit mass contribution to the parent body.
    pub mass_props: MassProps2D,
    /// Sensors generate [`SensorEvent2D`](crate::SensorEvent2D) events without physical response.
    pub sensor: bool,
    /// One-way platform: only blocks rigid bodies and characters approaching from the collider's
    /// local `+Y` side (within 45 degrees of local `+Y`, rotating with `Transform.rotation`).
    /// Bodies moving upward or starting below pass straight through.
    pub one_way: bool,
    /// Group membership and interaction mask.
    pub collision_groups: CollisionGroups2D,
    /// Emit [`CollisionEvent2D`](crate::CollisionEvent2D) / [`SensorEvent2D`](crate::SensorEvent2D)
    /// events for this collider (enabled by default).
    pub events: bool,
}

impl Collider2D {
    /// Create a collider with the given shape and default material settings.
    pub fn new(shape: ColliderShape2D) -> Self {
        Self {
            shape,
            friction: 0.5,
            restitution: 0.0,
            mass_props: MassProps2D::default(),
            sensor: false,
            one_way: false,
            collision_groups: CollisionGroups2D::all(),
            events: true,
        }
    }

    /// Create a circle collider.
    pub fn ball(radius: f32) -> Self {
        Self::new(ColliderShape2D::ball(radius))
    }

    /// Create a box collider from half-extents `(hx, hy)`.
    pub fn cuboid(hx: f32, hy: f32) -> Self {
        Self::new(ColliderShape2D::cuboid(hx, hy))
    }

    /// Create a +Y-aligned capsule collider.
    pub fn capsule_y(half_height: f32, radius: f32) -> Self {
        Self::new(ColliderShape2D::capsule_y(half_height, radius))
    }

    /// Create a line segment collider.
    pub fn segment(a: Vec2, b: Vec2) -> Self {
        Self::new(ColliderShape2D::segment(a, b))
    }

    /// Create a polyline (edge chain) collider.
    pub fn polyline(vertices: Vec<Vec2>, indices: Option<Vec<[u32; 2]>>) -> Self {
        Self::new(ColliderShape2D::polyline(vertices, indices))
    }

    /// Create a convex hull collider from points.
    pub fn convex_hull(points: Vec<Vec2>) -> Self {
        Self::new(ColliderShape2D::convex_hull(points))
    }

    /// Create a 2D heightfield collider.
    pub fn heightfield(heights: Vec<f32>, scale: Vec2) -> Self {
        Self::new(ColliderShape2D::heightfield(heights, scale))
    }

    /// Create a 2D triangle mesh collider.
    pub fn trimesh(vertices: Vec<Vec2>, indices: Vec<[u32; 3]>) -> Self {
        Self::new(ColliderShape2D::trimesh(vertices, indices))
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

    /// Set density (`kg/m^2`, scaled automatically by `Physics2DConfig::length_unit`).
    pub fn with_density(mut self, density: f32) -> Self {
        self.mass_props = MassProps2D::Density(density);
        self
    }

    /// Set explicit mass (`kg`).
    pub fn with_mass(mut self, mass: f32) -> Self {
        self.mass_props = MassProps2D::Mass(mass);
        self
    }

    /// Mark this collider as a sensor (trigger volume) or solid collider.
    pub fn with_sensor(mut self, sensor: bool) -> Self {
        self.sensor = sensor;
        self
    }

    /// Mark this collider as a one-way platform (blocks only from local `+Y`).
    pub fn with_one_way(mut self, one_way: bool) -> Self {
        self.one_way = one_way;
        self
    }

    /// Set collision groups.
    pub fn with_collision_groups(mut self, groups: CollisionGroups2D) -> Self {
        self.collision_groups = groups;
        self
    }

    /// Enable or disable collision/sensor event generation for this collider.
    pub fn with_events(mut self, events: bool) -> Self {
        self.events = events;
        self
    }
}

/// Previous fixed-step local 2D `Transform` snapshot for smooth render interpolation.
///
/// Mirrors `efeengine_core`'s `PreviousTransform3D`: [`Physics2DPlugin`](crate::Physics2DPlugin)
/// snapshots `Transform` at `FixedUpdate` (`order::INPUT`), and in `PostUpdate`
/// (`order::TRANSFORM + 1`) updates `GlobalTransform` (and its descendants) by blending between
/// `previous` and the current `Transform` using `Time::alpha`. The authoritative `Transform` is
/// never modified.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct PreviousTransform {
    /// Local transform captured at the start of the most recent fixed step.
    pub previous: Transform,
    /// Whether `previous` holds a usable baseline (`false` until the first fixed step or after
    /// [`teleport`](Self::teleport)).
    pub valid: bool,
    /// Effective 2D parent recorded alongside `previous`; a change snaps to the current pose.
    pub(crate) parent: Option<Entity>,
    /// Optional local-space translation threshold above which the rendered pose snaps instead of
    /// interpolating (`None` disables automatic teleport detection).
    pub snap_distance: Option<f32>,
}

impl PreviousTransform {
    /// Create a component seeded with `current`, awaiting the first fixed step before interpolating.
    pub fn new(current: Transform) -> Self {
        Self { previous: current, valid: false, parent: None, snap_distance: None }
    }

    /// Snap instead of interpolating when a single fixed step moves the local position farther
    /// than `distance`. Non-finite or negative values disable automatic snapping.
    pub fn with_snap_distance(mut self, distance: f32) -> Self {
        self.snap_distance = (distance.is_finite() && distance >= 0.0).then_some(distance);
        self
    }

    /// Skip interpolation until the next fixed step captures a new baseline (call after
    /// teleporting the entity).
    pub fn teleport(&mut self) {
        self.valid = false;
    }

    /// Effective 2D parent recorded alongside [`previous`](Self::previous).
    pub fn parent(&self) -> Option<Entity> {
        self.parent
    }
}

/// Interpolate linearly between two 2D transforms using `alpha` (shortest-arc for rotation).
pub fn interpolate_transform_2d(a: Transform, b: Transform, alpha: f32) -> Transform {
    let t = alpha.clamp(0.0, 1.0);
    let diff = (b.rotation - a.rotation + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
    Transform { position: a.position.lerp(b.position, t), rotation: a.rotation + diff * t, scale: a.scale.lerp(b.scale, t) }
}

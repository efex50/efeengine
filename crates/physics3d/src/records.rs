//! Internal sync bookkeeping records and reusable per-pass buffers stored on
//! [`Physics3D`](crate::world::Physics3D).

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hasher};

use efeengine_core::ecs::ComponentTicks;
use efeengine_core::hecs::Entity;
use efeengine_core::math::Vec3;
use rapier3d::dynamics::RigidBodyHandle;
use rapier3d::geometry::ColliderHandle;

use crate::components::{Collider3D, ColliderShape3D, CollisionGroups3D, MassProps3D, RigidBody3D};
use crate::warnings::WarnKind;

/// Bitwise snapshot of non-shape [`Collider3D`] properties for exact comparison (including `NaN`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ColliderPropsBits {
    pub(crate) friction: u32,
    pub(crate) restitution: u32,
    pub(crate) mass_is_explicit: bool,
    pub(crate) mass_value: u32,
    pub(crate) sensor: bool,
    pub(crate) collision_groups: CollisionGroups3D,
    pub(crate) events: bool,
    pub(crate) impact_events: bool,
    pub(crate) impact_threshold: u32,
}

impl ColliderPropsBits {
    pub(crate) fn from_collider(c: &Collider3D) -> Self {
        let (mass_is_explicit, mass_value) = match c.mass_props {
            MassProps3D::Density(d) => (false, d.to_bits()),
            MassProps3D::Mass(m) => (true, m.to_bits()),
        };
        Self {
            friction: c.friction.to_bits(),
            restitution: c.restitution.to_bits(),
            mass_is_explicit,
            mass_value,
            sensor: c.sensor,
            collision_groups: c.collision_groups,
            events: c.events,
            impact_events: c.impact_events,
            impact_threshold: c.impact_threshold.to_bits(),
        }
    }
}

/// Cheap shape identity for zero-clone comparison.
///
/// Primitive shapes store their exact parameter bits inline. Heap-backed shapes (`ConvexHull`,
/// `TriMesh`, `HeightField`) store buffer pointers and lengths (plus grid dimensions and scale
/// bits for `HeightField`). In-place edits inside a buffer at the same pointer and length are
/// still caught whenever the component's `changed` tick advances.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShapeIdentity {
    Ball(u32),
    Box([u32; 3]),
    Capsule { half_height: u32, radius: u32 },
    Cylinder { half_height: u32, radius: u32 },
    ConvexHull { ptr: usize, len: usize },
    TriMesh { v_ptr: usize, v_len: usize, i_ptr: usize, i_len: usize },
    HeightField { ptr: usize, len: usize, rows: usize, cols: usize, scale: [u32; 3] },
}

impl ShapeIdentity {
    pub(crate) fn from_shape(shape: &ColliderShape3D) -> Self {
        match shape {
            ColliderShape3D::Ball { radius } => Self::Ball(radius.to_bits()),
            ColliderShape3D::Box { half_extents } => {
                Self::Box([half_extents.x.to_bits(), half_extents.y.to_bits(), half_extents.z.to_bits()])
            }
            ColliderShape3D::Capsule { half_height, radius } => {
                Self::Capsule { half_height: half_height.to_bits(), radius: radius.to_bits() }
            }
            ColliderShape3D::Cylinder { half_height, radius } => {
                Self::Cylinder { half_height: half_height.to_bits(), radius: radius.to_bits() }
            }
            ColliderShape3D::ConvexHull { points } => Self::ConvexHull { ptr: points.as_ptr() as usize, len: points.len() },
            ColliderShape3D::TriMesh { vertices, indices } => Self::TriMesh {
                v_ptr: vertices.as_ptr() as usize,
                v_len: vertices.len(),
                i_ptr: indices.as_ptr() as usize,
                i_len: indices.len(),
            },
            ColliderShape3D::HeightField { heights, rows, cols, scale } => Self::HeightField {
                ptr: heights.as_ptr() as usize,
                len: heights.len(),
                rows: *rows,
                cols: *cols,
                scale: [scale.x.to_bits(), scale.y.to_bits(), scale.z.to_bits()],
            },
        }
    }

    pub(crate) fn is_inline(self) -> bool {
        matches!(self, Self::Ball(_) | Self::Box(_) | Self::Capsule { .. } | Self::Cylinder { .. })
    }
}

/// Convert a `Vec3` into exact bitwise `u32` lanes.
#[inline]
pub(crate) fn vec3_bits(v: Vec3) -> [u32; 3] {
    [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()]
}

/// Cached signature of a previously rejected `Collider3D` update so idle invalid shapes are not
/// re-validated every pass while still retrying immediately on any tick, value, or scale change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ColliderErrorCache {
    pub(crate) col_ticks: Option<ComponentTicks>,
    pub(crate) props: ColliderPropsBits,
    pub(crate) shape: ShapeIdentity,
    pub(crate) scale_bits: [u32; 3],
    pub(crate) kind: WarnKind,
}

/// Internal bookkeeping for a synced rigid body.
#[derive(Clone, Debug)]
pub(crate) struct BodyRecord {
    pub(crate) handle: RigidBodyHandle,
    pub(crate) seen_gen: u64,
    pub(crate) body_ticks: Option<ComponentTicks>,
    pub(crate) raw_parent: Option<Entity>,
    /// Last `Transform3D` `(position, rotation)` bits written or observed by physics.
    pub(crate) last_local_pose: Option<([u32; 3], [u32; 4])>,
    /// Last `Transform3D` `scale` bits observed for this body.
    pub(crate) last_local_scale_bits: Option<[u32; 3]>,
    /// Last parent world affine bits observed for this body.
    pub(crate) last_parent_bits: Option<[u32; 12]>,
    /// Last applied [`RigidBody3D`] component settings (initial velocity ignored after spawn).
    pub(crate) last_body: RigidBody3D,
    /// Set when the last sync pass saw an invalid `Transform3D`, `RigidBody3D`, or pose on this body.
    pub(crate) has_error: bool,
    /// Set when a `KinematicPositionBased` move was queued with `set_next_kinematic_position` and
    /// has not yet been applied by a step or flushed on a body-type change.
    pub(crate) pending_kinematic_pose: bool,
}

/// Internal bookkeeping for a synced collider.
#[derive(Clone, Debug)]
pub(crate) struct ColliderRecord {
    pub(crate) handle: ColliderHandle,
    pub(crate) seen_gen: u64,
    pub(crate) col_ticks: Option<ComponentTicks>,
    pub(crate) raw_parent: Option<Entity>,
    /// Owning ancestor (or self) rigid body entity, or `None` for standalone static colliders.
    pub(crate) parent_body: Option<Entity>,
    /// Last `Transform3D` `(position, rotation)` bits observed (used for standalone colliders).
    pub(crate) last_local_pose: Option<([u32; 3], [u32; 4])>,
    /// Last `Transform3D` `scale` bits observed (fast-path check for root colliders).
    pub(crate) last_local_scale_bits: Option<[u32; 3]>,
    /// Last relative affine bits wrt parent body (for child colliders) or world affine bits (standalone).
    pub(crate) last_pose_bits: [u32; 12],
    /// Last effective world scale bits baked into the collider's shape.
    pub(crate) last_scale_bits: [u32; 3],
    /// Last applied non-shape material/flag properties.
    pub(crate) last_props: ColliderPropsBits,
    /// Last applied shape identity.
    pub(crate) last_shape: ShapeIdentity,
    /// Set when the last sync pass saw an invalid transform, pose, body, or collider update.
    pub(crate) has_error: bool,
    /// Cached invalid `Collider3D` update signature so idle broken shapes skip re-validation.
    pub(crate) last_error: Option<Box<ColliderErrorCache>>,
}

/// Reusable scratch buffers kept on [`Physics3D`](crate::world::Physics3D) so warm idle sync
/// passes perform zero heap allocations.
#[derive(Default)]
pub(crate) struct SyncScratch {
    pub(crate) parented_bodies: Vec<Entity>,
    pub(crate) parented_colliders: Vec<Entity>,
    pub(crate) dead: Vec<Entity>,
    pub(crate) invalid_bodies: HashSet<Entity>,
    pub(crate) invalid_entries: Vec<(Entity, String)>,
}

impl SyncScratch {
    pub(crate) fn clear(&mut self) {
        self.parented_bodies.clear();
        self.parented_colliders.clear();
        self.dead.clear();
        self.invalid_bodies.clear();
        self.invalid_entries.clear();
    }
}

/// Fast deterministic hasher for `Entity` keys (used only for overflow or colliding ids).
#[derive(Default)]
pub(crate) struct EntityHasher(u64);

impl Hasher for EntityHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0 ^ u64::from(i)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0 ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

/// Deterministic `BuildHasher` producing [`EntityHasher`].
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct EntityBuildHasher;

impl BuildHasher for EntityBuildHasher {
    type Hasher = EntityHasher;
    #[inline]
    fn build_hasher(&self) -> Self::Hasher {
        EntityHasher::default()
    }
}

/// Upper bound on dense `entity.id()` indexing; larger ids (or generation collisions on un-swept
/// respawned slots) spill into `overflow`.
const MAX_DENSE_ENTITIES: usize = 1 << 18;

/// Sequential `Entity`-keyed table storing records inline by `entity.id()` so archetype-order
/// sync passes stream linearly through memory instead of chasing random hash buckets.
pub(crate) struct EntityTable<V> {
    dense: Vec<Option<(Entity, V)>>,
    overflow: HashMap<Entity, V, EntityBuildHasher>,
    len: usize,
}

impl<V> Default for EntityTable<V> {
    fn default() -> Self {
        Self { dense: Vec::new(), overflow: HashMap::with_hasher(EntityBuildHasher), len: 0 }
    }
}

impl<V> EntityTable<V> {
    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub(crate) fn contains_key(&self, entity: &Entity) -> bool {
        self.get(entity).is_some()
    }

    #[inline]
    pub(crate) fn get(&self, entity: &Entity) -> Option<&V> {
        let id = entity.id() as usize;
        if id < MAX_DENSE_ENTITIES {
            if let Some(Some((k, v))) = self.dense.get(id)
                && k == entity
            {
                return Some(v);
            }
            if !self.overflow.is_empty() {
                return self.overflow.get(entity);
            }
            return None;
        }
        self.overflow.get(entity)
    }

    #[inline]
    pub(crate) fn get_mut(&mut self, entity: &Entity) -> Option<&mut V> {
        let id = entity.id() as usize;
        if id < MAX_DENSE_ENTITIES {
            if let Some(Some((k, v))) = self.dense.get_mut(id)
                && k == entity
            {
                return Some(v);
            }
            if !self.overflow.is_empty() {
                return self.overflow.get_mut(entity);
            }
            return None;
        }
        self.overflow.get_mut(entity)
    }

    pub(crate) fn insert(&mut self, entity: Entity, value: V) -> Option<V> {
        let id = entity.id() as usize;
        if id < MAX_DENSE_ENTITIES {
            if self.dense.len() <= id {
                self.dense.resize_with(id + 1, || None);
            }
            match self.dense[id].replace((entity, value)) {
                Some((k, old)) if k == entity => Some(old),
                Some((old_k, old_v)) => {
                    // Preserve the un-swept older generation in `overflow` so the dead sweep still
                    // removes its Rapier body/collider cleanly.
                    self.overflow.insert(old_k, old_v);
                    if let Some(prev) = self.overflow.remove(&entity) {
                        return Some(prev);
                    }
                    self.len += 1;
                    None
                }
                None => {
                    if let Some(prev) = self.overflow.remove(&entity) {
                        return Some(prev);
                    }
                    self.len += 1;
                    None
                }
            }
        } else {
            let prev = self.overflow.insert(entity, value);
            if prev.is_none() {
                self.len += 1;
            }
            prev
        }
    }

    pub(crate) fn remove(&mut self, entity: &Entity) -> Option<V> {
        let id = entity.id() as usize;
        if id < MAX_DENSE_ENTITIES {
            if let Some(slot) = self.dense.get_mut(id)
                && matches!(slot, Some((k, _)) if k == entity)
            {
                let (_, v) = slot.take()?;
                self.len -= 1;
                return Some(v);
            }
            if !self.overflow.is_empty() {
                let v = self.overflow.remove(entity)?;
                self.len -= 1;
                return Some(v);
            }
            return None;
        }
        let v = self.overflow.remove(entity)?;
        self.len -= 1;
        Some(v)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&Entity, &V)> {
        self.dense.iter().filter_map(|s| s.as_ref().map(|(k, v)| (k, v))).chain(self.overflow.iter())
    }

    pub(crate) fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.dense.iter_mut().filter_map(|s| s.as_mut().map(|(_, v)| v)).chain(self.overflow.values_mut())
    }

    #[cfg(test)]
    pub(crate) fn keys(&self) -> impl Iterator<Item = &Entity> {
        self.iter().map(|(k, _)| k)
    }
}

#[cfg(test)]
impl<V> std::ops::Index<&Entity> for EntityTable<V> {
    type Output = V;
    fn index(&self, index: &Entity) -> &Self::Output {
        self.get(index).expect("EntityTable missing key")
    }
}

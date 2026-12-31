//! Immutable 3D static collision world for character prediction.
//!
//! Built once per loaded level (or geometry epoch) from static geometry with stable, sorted
//! collider IDs so server and client build the exact same Rapier BVH and collider handles.
//!
//! Moving platforms, dynamic rigid bodies, and other players are intentionally excluded from
//! this world: they remain server-authoritative and reconcile on the client without jitter via
//! [`CharacterPresenter3d`](crate::CharacterPresenter3d).

use efeengine_core::ecs::entity_to_bits;
use efeengine_core::hecs::{Entity, World};
use efeengine_core::math::{Affine3A, Mat3, Quat, Vec3};
use efeengine_core::prelude::{GlobalTransform3D, Parent, Transform3D};
use efeengine_multiplayer::NetId;
use efeengine_multiplayer::protocol::fnv1a64;
use efeengine_physics3d::{
    CharacterController3D, CharacterMoveResult, Collider3D, ColliderShape3D, Physics3D, Physics3DConfig, QueryFilter3D, RigidBody3D,
    RigidBodyType3D,
};

use super::{expand_key32, push_f32};
use crate::config::{NetPhysicsError, canon_quat, canon_vec3};

/// One static collider entry used to build a [`StaticCollision3d`].
#[derive(Clone, Debug)]
pub struct StaticCollider3d {
    /// Stable geometry ID (independent of ECS entity IDs) used to sort insertion order.
    pub id: u64,
    /// World-space position of the collider.
    pub position: Vec3,
    /// World-space unit rotation quaternion.
    pub rotation: Quat,
    /// Positive axis scale applied to the shape (matching `Transform3D.scale`).
    pub scale: Vec3,
    /// Collider shape, surface properties, and collision groups.
    pub collider: Collider3D,
}

impl StaticCollider3d {
    /// Construct a static collider with unit scale and identity rotation.
    pub fn new(id: u64, position: Vec3, collider: Collider3D) -> Self {
        Self { id, position, rotation: Quat::IDENTITY, scale: Vec3::ONE, collider }
    }

    /// Set world-space rotation quaternion.
    pub fn with_rotation(mut self, rotation: Quat) -> Self {
        self.rotation = rotation;
        self
    }

    /// Set positive scale along X, Y, and Z.
    pub fn with_scale(mut self, scale: Vec3) -> Self {
        self.scale = scale;
        self
    }
}

/// Immutable 3D query world containing only static (`Fixed` / standalone) solid colliders.
///
/// Store this as an engine resource on both the server and predicting clients. Rebuild only when
/// level geometry changes (incrementing `geometry_epoch` so clients reset stale prediction state).
pub struct StaticCollision3d {
    physics: Physics3D,
    scratch: World,
    geometry_epoch: u32,
    collider_count: usize,
    content_hash: u64,
    config: Physics3DConfig,
}

impl StaticCollision3d {
    /// Build a static query world from explicit collider descriptions, sorting by `id` so both
    /// peers produce the exact same handle and BVH layout.
    pub fn new(
        config: Physics3DConfig,
        geometry_epoch: u32,
        colliders: impl IntoIterator<Item = StaticCollider3d>,
    ) -> Result<Self, NetPhysicsError> {
        let mut sorted: Vec<StaticCollider3d> = colliders.into_iter().collect();
        sorted.sort_by_key(|c| c.id);
        for pair in sorted.windows(2) {
            if pair[0].id == pair[1].id {
                return Err(NetPhysicsError::InvalidValue { name: "StaticCollider3d.id", reason: "duplicate collider id" });
            }
        }

        let mut physics = Physics3D::new(config);
        let mut scratch = World::new();
        let mut hash_buf = Vec::with_capacity(64 + sorted.len() * 80);
        push_f32(&mut hash_buf, config.gravity.x);
        push_f32(&mut hash_buf, config.gravity.y);
        push_f32(&mut hash_buf, config.gravity.z);
        hash_buf.extend_from_slice(&geometry_epoch.to_le_bytes());
        hash_buf.extend_from_slice(&(sorted.len() as u64).to_le_bytes());

        for entry in &sorted {
            let e = scratch.spawn((entry.id,));
            let pos = Vec3::from_array(canon_vec3(entry.position.to_array()));
            let scale = Vec3::from_array(canon_vec3(entry.scale.to_array()));
            // Pass the caller's raw rotation so zero/non-finite quaternions are rejected rather
            // than silently replaced with identity.
            physics.insert_static_collider(e, &entry.collider, pos, entry.rotation, scale)?;
            let rot = canon_quat(entry.rotation.to_array());
            hash_collider(&mut hash_buf, entry, pos, rot, scale);
        }

        Ok(Self { physics, scratch, geometry_epoch, collider_count: sorted.len(), content_hash: fnv1a64(&hash_buf), config })
    }

    /// Extract static (standalone or `RigidBodyType3D::Fixed`), non-sensor colliders from an ECS
    /// `World` and build a deterministic [`StaticCollision3d`].
    ///
    /// Entities carrying [`NetId`] are ordered by `NetId.0`; entities without `NetId` fall back
    /// to a canonical key derived from shape and pose bits (independent of ECS entity allocation
    /// order). Dynamic and kinematic bodies are excluded.
    pub fn from_world(world: &World, config: Physics3DConfig, geometry_epoch: u32) -> Result<Self, NetPhysicsError> {
        let mut items: Vec<(u64, [u8; 32], StaticCollider3d)> = Vec::new();
        for (e, col, rigid_body, net_id) in &mut world.query::<(Entity, &Collider3D, Option<&RigidBody3D>, Option<&NetId>)>() {
            if col.sensor {
                continue;
            }
            if let Some(rb) = rigid_body
                && rb.body_type != RigidBodyType3D::Fixed
            {
                continue;
            }
            let (position, rotation, scale) = resolve_world_pose_3d(world, e);
            let sort_primary = net_id.map_or(u64::MAX, |n| n.0);
            let tie = canonical_collider_key(col, position, rotation, scale);
            items.push((sort_primary, tie, StaticCollider3d { id: 0, position, rotation, scale, collider: col.clone() }));
        }
        items.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let colliders = items.into_iter().enumerate().map(|(idx, (_, _, mut entry))| {
            entry.id = idx as u64;
            entry
        });
        Self::new(config, geometry_epoch, colliders)
    }

    /// Geometry epoch identifying the current loaded level snapshot.
    #[inline]
    pub fn geometry_epoch(&self) -> u32 {
        self.geometry_epoch
    }

    /// Number of static colliders inside this query world.
    #[inline]
    pub fn collider_count(&self) -> usize {
        self.collider_count
    }

    /// Deterministic hash of gravity, `geometry_epoch`, and all sorted static colliders (suitable
    /// for compatibility checks on connect).
    #[inline]
    pub fn content_hash(&self) -> u64 {
        self.content_hash
    }

    /// The `Physics3DConfig` (gravity) this query world was built with.
    #[inline]
    pub fn config(&self) -> Physics3DConfig {
        self.config
    }

    /// Run `controller`'s pure move-and-slide against this static collision world.
    pub fn move_character(
        &self,
        controller: &CharacterController3D,
        position: Vec3,
        desired_translation: Vec3,
        dt: f32,
    ) -> Result<CharacterMoveResult, NetPhysicsError> {
        let filter = QueryFilter3D::new().only_fixed();
        Ok(self.physics.move_character_pure(controller, position, desired_translation, dt, &filter)?)
    }

    /// Map a collision's scratch `Entity` back to its stable [`StaticCollider3d::id`].
    pub fn collider_id(&self, entity: Entity) -> Option<u64> {
        self.scratch.get::<&u64>(entity).ok().map(|id| *id)
    }

    /// Read-only access to the underlying static `Physics3D` query world.
    pub fn physics(&self) -> &Physics3D {
        &self.physics
    }
}

fn decompose_affine(aff: Affine3A) -> (Vec3, Quat, Vec3) {
    let pos = Vec3::from(aff.translation);
    let m = Mat3::from(aff.matrix3);
    let sx = m.x_axis.length();
    let sy = m.y_axis.length();
    let sz = m.z_axis.length();
    if !sx.is_finite() || !sy.is_finite() || !sz.is_finite() || sx <= 1e-6 || sy <= 1e-6 || sz <= 1e-6 {
        return (pos, Quat::IDENTITY, Vec3::ONE);
    }
    let ortho = Mat3::from_cols(m.x_axis / sx, m.y_axis / sy, m.z_axis / sz);
    let rot = Quat::from_array(canon_quat(Quat::from_mat3(&ortho).to_array()));
    (pos, rot, Vec3::new(sx, sy, sz))
}

fn resolve_world_pose_3d(world: &World, entity: Entity) -> (Vec3, Quat, Vec3) {
    if world.get::<&Parent>(entity).is_ok()
        && let Ok(g) = world.get::<&GlobalTransform3D>(entity)
    {
        return decompose_affine(g.affine());
    }
    let mut chain = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut cur = Some(entity);
    while let Some(e) = cur {
        if !seen.insert(entity_to_bits(e)) {
            break;
        }
        let Ok(t) = world.get::<&Transform3D>(e) else { break };
        chain.push(t.affine());
        cur = world.get::<&Parent>(e).ok().and_then(|p| p.entity());
    }
    if chain.is_empty() {
        return (Vec3::ZERO, Quat::IDENTITY, Vec3::ONE);
    }
    let mut aff = Affine3A::IDENTITY;
    for local in chain.into_iter().rev() {
        aff *= local;
    }
    decompose_affine(aff)
}

fn canonical_collider_key(col: &Collider3D, pos: Vec3, rot: Quat, scale: Vec3) -> [u8; 32] {
    let mut buf = Vec::with_capacity(80);
    let entry = StaticCollider3d { id: 0, position: pos, rotation: rot, scale, collider: col.clone() };
    hash_collider(&mut buf, &entry, pos, canon_quat(rot.to_array()), scale);
    expand_key32(&mut buf)
}

fn hash_collider(buf: &mut Vec<u8>, entry: &StaticCollider3d, pos: Vec3, rot: [f32; 4], scale: Vec3) {
    buf.extend_from_slice(&entry.id.to_le_bytes());
    // Games make quaternions with `Quat::from_rotation_y` and the like, which call the platform's
    // sine: the last bits differ between a native server and a browser, and the browser would be
    // refused. Steps of 2^-14 hide that, and any wall that is really turned still counts.
    let rot = rot.map(|v| (v * 16384.0).round() / 16384.0);
    for v in [pos.x, pos.y, pos.z, rot[0], rot[1], rot[2], rot[3], scale.x, scale.y, scale.z] {
        push_f32(buf, v);
    }
    push_f32(buf, entry.collider.friction);
    push_f32(buf, entry.collider.restitution);
    buf.push(u8::from(entry.collider.sensor));
    buf.extend_from_slice(&entry.collider.collision_groups.memberships.to_le_bytes());
    buf.extend_from_slice(&entry.collider.collision_groups.filter.to_le_bytes());
    match &entry.collider.shape {
        ColliderShape3D::Ball { radius } => {
            buf.push(0);
            push_f32(buf, *radius);
        }
        ColliderShape3D::Box { half_extents } => {
            buf.push(1);
            push_f32(buf, half_extents.x);
            push_f32(buf, half_extents.y);
            push_f32(buf, half_extents.z);
        }
        ColliderShape3D::Capsule { half_height, radius } => {
            buf.push(2);
            push_f32(buf, *half_height);
            push_f32(buf, *radius);
        }
        ColliderShape3D::Cylinder { half_height, radius } => {
            buf.push(3);
            push_f32(buf, *half_height);
            push_f32(buf, *radius);
        }
        ColliderShape3D::ConvexHull { points } => {
            buf.push(4);
            buf.extend_from_slice(&(points.len() as u64).to_le_bytes());
            for p in points {
                push_f32(buf, p.x);
                push_f32(buf, p.y);
                push_f32(buf, p.z);
            }
        }
        ColliderShape3D::TriMesh { vertices, indices } => {
            buf.push(5);
            buf.extend_from_slice(&(vertices.len() as u64).to_le_bytes());
            for p in vertices {
                push_f32(buf, p.x);
                push_f32(buf, p.y);
                push_f32(buf, p.z);
            }
            buf.extend_from_slice(&(indices.len() as u64).to_le_bytes());
            for tri in indices {
                for idx in tri {
                    buf.extend_from_slice(&idx.to_le_bytes());
                }
            }
        }
        ColliderShape3D::HeightField { heights, rows, cols, scale: hscale } => {
            buf.push(6);
            buf.extend_from_slice(&(*rows as u64).to_le_bytes());
            buf.extend_from_slice(&(*cols as u64).to_le_bytes());
            push_f32(buf, hscale.x);
            push_f32(buf, hscale.y);
            push_f32(buf, hscale.z);
            buf.extend_from_slice(&(heights.len() as u64).to_le_bytes());
            for h in heights {
                push_f32(buf, *h);
            }
        }
    }
}

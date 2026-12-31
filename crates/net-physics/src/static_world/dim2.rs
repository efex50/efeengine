//! Immutable 2D static collision world for character prediction.
//!
//! Built once per loaded level (or geometry epoch) from static geometry with stable, sorted
//! collider IDs so server and client build the exact same Rapier BVH and collider handles.
//!
//! Moving platforms, dynamic rigid bodies, and other players are intentionally excluded from
//! this world: they remain server-authoritative and reconcile on the client without jitter via
//! [`CharacterPresenter2d`](crate::CharacterPresenter2d).

use efeengine_core::ecs::entity_to_bits;
use efeengine_core::hecs::{Entity, World};
use efeengine_core::math::{Affine2, Vec2};
use efeengine_core::prelude::{GlobalTransform, Parent, Transform};
use efeengine_multiplayer::NetId;
use efeengine_multiplayer::protocol::fnv1a64;
use efeengine_physics2d::{
    CharacterController2D, CharacterMoveResult2D, Collider2D, ColliderShape2D, Physics2D, Physics2DConfig, QueryFilter2D, RigidBody2D,
    RigidBodyType2D,
};

use crate::config::{NetPhysicsError, canon_angle, canon_finite};

/// One static collider entry used to build a [`StaticCollision2d`].
#[derive(Clone, Debug)]
pub struct StaticCollider2d {
    /// Stable geometry ID (independent of ECS entity IDs) used to sort insertion order.
    pub id: u64,
    /// World-space position of the collider.
    pub position: Vec2,
    /// World-space rotation in radians.
    pub rotation: f32,
    /// Positive axis scale applied to the shape (matching `Transform.scale`).
    pub scale: Vec2,
    /// Collider shape, surface properties, collision groups, and one-way flag.
    pub collider: Collider2D,
}

impl StaticCollider2d {
    /// Construct a static collider with unit scale and zero rotation.
    pub fn new(id: u64, position: Vec2, collider: Collider2D) -> Self {
        Self { id, position, rotation: 0.0, scale: Vec2::ONE, collider }
    }

    /// Set world-space rotation in radians.
    pub fn with_rotation(mut self, rotation: f32) -> Self {
        self.rotation = rotation;
        self
    }

    /// Set positive scale along X and Y.
    pub fn with_scale(mut self, scale: Vec2) -> Self {
        self.scale = scale;
        self
    }
}

/// Immutable 2D query world containing only static (`Fixed` / standalone) solid colliders.
///
/// Store this as an engine resource on both the server and predicting clients. Rebuild only when
/// level geometry changes (incrementing `geometry_epoch` so clients reset stale prediction state).
pub struct StaticCollision2d {
    physics: Physics2D,
    scratch: World,
    geometry_epoch: u32,
    collider_count: usize,
    content_hash: u64,
    config: Physics2DConfig,
}

impl StaticCollision2d {
    /// Build a static query world from explicit collider descriptions, sorting by `id` so both
    /// peers produce the exact same handle and BVH layout.
    pub fn new(
        config: Physics2DConfig,
        geometry_epoch: u32,
        colliders: impl IntoIterator<Item = StaticCollider2d>,
    ) -> Result<Self, NetPhysicsError> {
        let mut sorted: Vec<StaticCollider2d> = colliders.into_iter().collect();
        sorted.sort_by_key(|c| c.id);
        for pair in sorted.windows(2) {
            if pair[0].id == pair[1].id {
                return Err(NetPhysicsError::InvalidValue { name: "StaticCollider2d.id", reason: "duplicate collider id" });
            }
        }

        let mut physics = Physics2D::new(config);
        let mut scratch = World::new();
        let mut hash_buf = Vec::with_capacity(64 + sorted.len() * 64);
        push_f32(&mut hash_buf, config.length_unit);
        push_f32(&mut hash_buf, config.gravity.x);
        push_f32(&mut hash_buf, config.gravity.y);
        hash_buf.extend_from_slice(&geometry_epoch.to_le_bytes());
        hash_buf.extend_from_slice(&(sorted.len() as u64).to_le_bytes());

        for entry in &sorted {
            let e = scratch.spawn((entry.id,));
            let pos = Vec2::new(canon_finite(entry.position.x), canon_finite(entry.position.y));
            let rot = canon_angle(entry.rotation);
            let scale = Vec2::new(canon_finite(entry.scale.x), canon_finite(entry.scale.y));
            physics.insert_static_collider(e, &entry.collider, pos, rot, scale)?;
            hash_collider(&mut hash_buf, entry, pos, rot, scale);
        }

        Ok(Self { physics, scratch, geometry_epoch, collider_count: sorted.len(), content_hash: fnv1a64(&hash_buf), config })
    }

    /// Extract static (standalone or `RigidBodyType2D::Fixed`), non-sensor colliders from an ECS
    /// `World` and build a deterministic [`StaticCollision2d`].
    ///
    /// Entities carrying [`NetId`] are ordered by `NetId.0`; entities without `NetId` fall back
    /// to a canonical key derived from shape and pose bits (independent of ECS entity allocation
    /// order). Dynamic and kinematic bodies are excluded.
    pub fn from_world(world: &World, config: Physics2DConfig, geometry_epoch: u32) -> Result<Self, NetPhysicsError> {
        let mut items: Vec<(u64, [u8; 32], StaticCollider2d)> = Vec::new();
        for (e, col, rigid_body, net_id) in &mut world.query::<(Entity, &Collider2D, Option<&RigidBody2D>, Option<&NetId>)>() {
            if col.sensor {
                continue;
            }
            if let Some(rb) = rigid_body
                && rb.body_type != RigidBodyType2D::Fixed
            {
                continue;
            }
            let (position, rotation, scale) = resolve_world_pose_2d(world, e);
            let sort_primary = net_id.map_or(u64::MAX, |n| n.0);
            let tie = canonical_collider_key(col, position, rotation, scale);
            items.push((sort_primary, tie, StaticCollider2d { id: 0, position, rotation, scale, collider: col.clone() }));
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

    /// Deterministic hash of `length_unit`, gravity, `geometry_epoch`, and all sorted static
    /// colliders (suitable for compatibility checks on connect).
    #[inline]
    pub fn content_hash(&self) -> u64 {
        self.content_hash
    }

    /// The `Physics2DConfig` (`length_unit` and `gravity`) this query world was built with.
    #[inline]
    pub fn config(&self) -> Physics2DConfig {
        self.config
    }

    /// Run `controller`'s pure move-and-slide against this static collision world.
    pub fn move_character(
        &self,
        controller: &CharacterController2D,
        position: Vec2,
        desired_translation: Vec2,
        dt: f32,
    ) -> Result<CharacterMoveResult2D, NetPhysicsError> {
        let filter = QueryFilter2D::new().only_fixed();
        Ok(self.physics.move_character_pure(controller, position, desired_translation, dt, &filter)?)
    }

    /// Map a collision's scratch `Entity` back to its stable [`StaticCollider2d::id`].
    pub fn collider_id(&self, entity: Entity) -> Option<u64> {
        self.scratch.get::<&u64>(entity).ok().map(|id| *id)
    }

    /// Read-only access to the underlying static `Physics2D` query world.
    pub fn physics(&self) -> &Physics2D {
        &self.physics
    }
}

fn resolve_world_pose_2d(world: &World, entity: Entity) -> (Vec2, f32, Vec2) {
    if world.get::<&Parent>(entity).is_ok()
        && let Ok(g) = world.get::<&GlobalTransform>(entity)
    {
        let aff = g.affine();
        let sx = aff.matrix2.x_axis.length();
        let sy = aff.matrix2.y_axis.length();
        let rot = aff.matrix2.x_axis.y.atan2(aff.matrix2.x_axis.x);
        return (aff.translation, rot, Vec2::new(sx, sy));
    }
    let mut chain = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut cur = Some(entity);
    while let Some(e) = cur {
        if !seen.insert(entity_to_bits(e)) {
            break;
        }
        let Ok(t) = world.get::<&Transform>(e) else { break };
        chain.push(*t);
        cur = world.get::<&Parent>(e).ok().and_then(|p| p.entity());
    }
    if chain.is_empty() {
        return (Vec2::ZERO, 0.0, Vec2::ONE);
    }
    let mut aff = Affine2::IDENTITY;
    for t in chain.into_iter().rev() {
        aff *= t.affine();
    }
    let sx = aff.matrix2.x_axis.length();
    let sy = aff.matrix2.y_axis.length();
    let rot = aff.matrix2.x_axis.y.atan2(aff.matrix2.x_axis.x);
    (aff.translation, rot, Vec2::new(sx, sy))
}

fn canonical_collider_key(col: &Collider2D, pos: Vec2, rot: f32, scale: Vec2) -> [u8; 32] {
    let mut buf = Vec::with_capacity(64);
    let entry = StaticCollider2d { id: 0, position: pos, rotation: rot, scale, collider: col.clone() };
    hash_collider(&mut buf, &entry, pos, rot, scale);
    let h1 = fnv1a64(&buf);
    buf.push(0xA5);
    let h2 = fnv1a64(&buf);
    buf.push(0x5A);
    let h3 = fnv1a64(&buf);
    buf.push(0x3C);
    let h4 = fnv1a64(&buf);
    let mut out = [0u8; 32];
    out[0..8].copy_from_slice(&h1.to_le_bytes());
    out[8..16].copy_from_slice(&h2.to_le_bytes());
    out[16..24].copy_from_slice(&h3.to_le_bytes());
    out[24..32].copy_from_slice(&h4.to_le_bytes());
    out
}

fn push_f32(buf: &mut Vec<u8>, v: f32) {
    buf.extend_from_slice(&canon_finite(v).to_le_bytes());
}

fn hash_collider(buf: &mut Vec<u8>, entry: &StaticCollider2d, pos: Vec2, rot: f32, scale: Vec2) {
    buf.extend_from_slice(&entry.id.to_le_bytes());
    push_f32(buf, pos.x);
    push_f32(buf, pos.y);
    push_f32(buf, rot);
    push_f32(buf, scale.x);
    push_f32(buf, scale.y);
    push_f32(buf, entry.collider.friction);
    push_f32(buf, entry.collider.restitution);
    buf.push(u8::from(entry.collider.one_way));
    buf.push(u8::from(entry.collider.sensor));
    buf.extend_from_slice(&entry.collider.collision_groups.memberships.to_le_bytes());
    buf.extend_from_slice(&entry.collider.collision_groups.filter.to_le_bytes());
    match &entry.collider.shape {
        ColliderShape2D::Ball { radius } => {
            buf.push(0);
            push_f32(buf, *radius);
        }
        ColliderShape2D::Box { half_extents } => {
            buf.push(1);
            push_f32(buf, half_extents.x);
            push_f32(buf, half_extents.y);
        }
        ColliderShape2D::Capsule { half_height, radius } => {
            buf.push(2);
            push_f32(buf, *half_height);
            push_f32(buf, *radius);
        }
        ColliderShape2D::Segment { a, b } => {
            buf.push(3);
            push_f32(buf, a.x);
            push_f32(buf, a.y);
            push_f32(buf, b.x);
            push_f32(buf, b.y);
        }
        ColliderShape2D::Polyline { vertices, indices } => {
            buf.push(4);
            buf.extend_from_slice(&(vertices.len() as u64).to_le_bytes());
            for p in vertices {
                push_f32(buf, p.x);
                push_f32(buf, p.y);
            }
            buf.push(u8::from(indices.is_some()));
            if let Some(indices) = indices {
                buf.extend_from_slice(&(indices.len() as u64).to_le_bytes());
                for seg in indices {
                    for idx in seg {
                        buf.extend_from_slice(&idx.to_le_bytes());
                    }
                }
            }
        }
        ColliderShape2D::ConvexHull { points } => {
            buf.push(5);
            buf.extend_from_slice(&(points.len() as u64).to_le_bytes());
            for p in points {
                push_f32(buf, p.x);
                push_f32(buf, p.y);
            }
        }
        ColliderShape2D::TriMesh { vertices, indices } => {
            buf.push(6);
            buf.extend_from_slice(&(vertices.len() as u64).to_le_bytes());
            for p in vertices {
                push_f32(buf, p.x);
                push_f32(buf, p.y);
            }
            buf.extend_from_slice(&(indices.len() as u64).to_le_bytes());
            for tri in indices {
                for idx in tri {
                    buf.extend_from_slice(&idx.to_le_bytes());
                }
            }
        }
        ColliderShape2D::HeightField { heights, scale: hscale } => {
            buf.push(7);
            push_f32(buf, hscale.x);
            push_f32(buf, hscale.y);
            buf.extend_from_slice(&(heights.len() as u64).to_le_bytes());
            for h in heights {
                push_f32(buf, *h);
            }
        }
    }
}

//! Standalone static collider insertion implemented on [`Physics3D`].

use efeengine_core::hecs::Entity;
use efeengine_core::math::{Quat, Vec3};
use rapier3d::geometry::ColliderHandle;

use crate::components::Collider3D;
use crate::convert::{normalize_quat, pose_to_rapier, validate_vec3};
use crate::error::Physics3DError;
use crate::sync_colliders::build_collider;
use crate::world::Physics3D;

impl Physics3D {
    /// Insert a standalone static (`Fixed`) collider directly into this physics world without
    /// running ECS synchronization, preserving collision groups, surface properties, and scale.
    ///
    /// Intended for immutable static query worlds (such as client-side character prediction)
    /// built once per geometry epoch in deterministic collider-id order.
    pub fn insert_static_collider(
        &mut self,
        entity: Entity,
        collider: &Collider3D,
        position: Vec3,
        rotation: Quat,
        scale: Vec3,
    ) -> Result<ColliderHandle, Physics3DError> {
        let pos = validate_vec3(position, "static_collider.position")?;
        let rot = normalize_quat(rotation)?;
        let pose = pose_to_rapier(pos, rot);
        let mut built = build_collider(collider, scale, pose)?;
        built.user_data = u128::from(efeengine_core::ecs::entity_to_bits(entity));
        let handle = self.colliders.insert(built);
        if let Some(co) = self.colliders.get(handle) {
            let aabb = co.compute_aabb();
            self.broad_phase.set_aabb(&self.integration_parameters, handle, aabb);
        }
        self.collider_entities.insert(handle, (entity, None, collider.sensor));
        Ok(handle)
    }
}

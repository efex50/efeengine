//! Server-side authoritative pose capture and explicit teleport helpers.
//!
//! Capture runs in `FixedUpdate` strictly after the physics plugin's writeback (`order::PHYSICS`)
//! and strictly before multiplayer's snapshot capture (`NET_CAPTURE`). A pose is
//! written only when its bits differ, so sleeping and fixed bodies never stamp
//! `Changed<NetworkPose*>` and cost no traffic, while one that is moved in its sleep still
//! replicates.

#[cfg(any(feature = "dim2", feature = "dim3"))]
use std::collections::HashSet;

#[cfg(any(feature = "dim2", feature = "dim3"))]
use efeengine_core::hecs::{Entity, World};

#[cfg(feature = "dim2")]
pub(crate) mod dim2 {
    use super::*;
    use efeengine_core::math::Vec2;
    use efeengine_core::prelude::Transform;
    use efeengine_physics2d::{Physics2D, PreviousTransform};

    use crate::config::{NetPhysicsConfig, NetPhysicsError, canon_angle, canon_finite};
    use crate::replication::{CosmeticPhysics, NetworkBody, NetworkPose2d};

    /// Entities captured before, so that a spawn pose is never misclassified as a teleport.
    #[derive(Default)]
    pub(crate) struct CaptureState2d {
        initialized: HashSet<Entity>,
    }

    impl CaptureState2d {
        fn prune(&mut self, world: &World, live_count: usize) {
            if self.initialized.len() > live_count {
                self.initialized.retain(|&e| world.satisfies::<(&NetworkBody, &NetworkPose2d)>(e));
            }
        }
    }

    /// Capture authoritative world poses of opt-in 2D [`NetworkBody`] entities into
    /// [`NetworkPose2d`].
    pub fn capture_poses_2d(world: &mut World, physics: Option<&Physics2D>, config: &NetPhysicsConfig) {
        let mut temp = CaptureState2d::default();
        capture_poses_2d_with_state(world, physics, config, &mut temp);
    }

    pub(crate) fn capture_poses_2d_with_state(
        world: &mut World,
        physics: Option<&Physics2D>,
        config: &NetPhysicsConfig,
        state: &mut CaptureState2d,
    ) {
        let teleport_dist =
            if config.teleport_distance.is_finite() && config.teleport_distance > 0.0 { Some(config.teleport_distance) } else { None };
        let mut updates: Vec<(Entity, NetworkPose2d)> = Vec::new();
        let mut live_count = 0usize;

        for (e, pose, transform) in
            &mut world.query::<(Entity, &NetworkPose2d, Option<&Transform>)>().with::<&NetworkBody>().without::<&CosmeticPhysics>()
        {
            live_count += 1;
            let initialized = state.initialized.contains(&e);
            let raw_pose = if let Some(p) = physics
                && let Some(handle) = p.body_handle(e)
                && let Some(rb) = p.bodies().get(handle)
            {
                let iso = rb.position();
                Some((iso.translation.x, iso.translation.y, iso.rotation.angle()))
            } else {
                transform.map(|t| (t.position.x, t.position.y, t.rotation))
            };

            let Some((rx, ry, ra)) = raw_pose else { continue };
            let nx = canon_finite(rx);
            let ny = canon_finite(ry);
            let na = canon_angle(ra);
            let cur = *pose;
            let mut next_disc = cur.discontinuity;
            if initialized {
                let prev_finite = cur.x.is_finite() && cur.y.is_finite() && cur.angle.is_finite();
                let jumped = teleport_dist.is_some_and(|max| {
                    let dist = Vec2::new(nx - cur.x, ny - cur.y).length();
                    !dist.is_finite() || dist > max
                });
                if !prev_finite || jumped {
                    next_disc = cur.discontinuity.wrapping_add(1);
                }
            } else {
                state.initialized.insert(e);
            }
            let next = NetworkPose2d { x: nx, y: ny, angle: na, discontinuity: next_disc };
            if !cur.same_bits(next) {
                updates.push((e, next));
            }
        }

        for (e, next) in updates {
            if let Ok(mut slot) = world.get::<&mut NetworkPose2d>(e) {
                *slot = next;
            }
        }
        state.prune(world, live_count);
    }

    /// Teleport a 2D body to `(position, rotation)`, updating `Transform`, `Physics2D` (if the
    /// entity has a synced body), `PreviousTransform` (invalidated), and [`NetworkPose2d`]
    /// (incrementing `discontinuity` so clients snap instead of sliding).
    pub fn teleport_body_2d(
        world: &mut World,
        physics: Option<&mut Physics2D>,
        entity: Entity,
        position: Vec2,
        rotation: f32,
        wake_up: bool,
    ) -> Result<(), NetPhysicsError> {
        if !position.is_finite() {
            return Err(NetPhysicsError::NonFinite("teleport_body_2d.position"));
        }
        if !rotation.is_finite() {
            return Err(NetPhysicsError::NonFinite("teleport_body_2d.rotation"));
        }
        let pos = Vec2::new(canon_finite(position.x), canon_finite(position.y));
        let rot = canon_angle(rotation);
        if let Some(p) = physics
            && p.body_handle(entity).is_some()
        {
            p.set_body_position(entity, pos, rot, wake_up)?;
        }
        if let Ok(mut t) = world.get::<&mut Transform>(entity) {
            t.position = pos;
            t.rotation = rot;
        }
        if let Ok(mut prev) = world.get::<&mut PreviousTransform>(entity) {
            prev.teleport();
        }
        if let Ok(mut pose) = world.get::<&mut NetworkPose2d>(entity) {
            *pose = NetworkPose2d { x: pos.x, y: pos.y, angle: rot, discontinuity: pose.discontinuity.wrapping_add(1) };
        }
        Ok(())
    }
}

#[cfg(feature = "dim3")]
pub(crate) mod dim3 {
    use super::*;
    use efeengine_core::math::{Quat, Vec3};
    use efeengine_core::prelude::{PreviousTransform3D, Transform3D};
    use efeengine_physics3d::Physics3D;

    use crate::config::{NetPhysicsConfig, NetPhysicsError, canon_quat, canon_vec3};
    use crate::replication::{CosmeticPhysics, NetworkBody, NetworkPose3d};

    #[derive(Default)]
    pub(crate) struct CaptureState3d {
        initialized: HashSet<Entity>,
    }

    impl CaptureState3d {
        fn prune(&mut self, world: &World, live_count: usize) {
            if self.initialized.len() > live_count {
                self.initialized.retain(|&e| world.satisfies::<(&NetworkBody, &NetworkPose3d)>(e));
            }
        }
    }

    /// Capture authoritative world poses of opt-in 3D [`NetworkBody`] entities into
    /// [`NetworkPose3d`].
    pub fn capture_poses_3d(world: &mut World, physics: Option<&Physics3D>, config: &NetPhysicsConfig) {
        let mut temp = CaptureState3d::default();
        capture_poses_3d_with_state(world, physics, config, &mut temp);
    }

    pub(crate) fn capture_poses_3d_with_state(
        world: &mut World,
        physics: Option<&Physics3D>,
        config: &NetPhysicsConfig,
        state: &mut CaptureState3d,
    ) {
        let teleport_dist =
            if config.teleport_distance.is_finite() && config.teleport_distance > 0.0 { Some(config.teleport_distance) } else { None };
        let mut updates: Vec<(Entity, NetworkPose3d)> = Vec::new();
        let mut live_count = 0usize;

        for (e, pose, transform) in
            &mut world.query::<(Entity, &NetworkPose3d, Option<&Transform3D>)>().with::<&NetworkBody>().without::<&CosmeticPhysics>()
        {
            live_count += 1;
            let initialized = state.initialized.contains(&e);
            let raw_pose = if let Some(p) = physics
                && let Some(handle) = p.body_handle(e)
                && let Some(rb) = p.bodies().get(handle)
            {
                let iso = rb.position();
                let t = iso.translation;
                let r = iso.rotation;
                Some(([t.x, t.y, t.z], [r.x, r.y, r.z, r.w]))
            } else {
                transform.map(|t| (t.position, t.rotation))
            };

            let Some((raw_pos, raw_rot)) = raw_pose else { continue };
            let next_pos = canon_vec3(raw_pos);
            let next_rot = canon_quat(raw_rot);
            let cur = *pose;
            let mut next_disc = cur.discontinuity;
            if initialized {
                let prev_finite = cur.position.iter().all(|v| v.is_finite()) && cur.rotation.iter().all(|v| v.is_finite());
                let jumped = teleport_dist.is_some_and(|max| {
                    let dist = Vec3::from_array(next_pos).distance(Vec3::from_array(cur.position));
                    !dist.is_finite() || dist > max
                });
                if !prev_finite || jumped {
                    next_disc = cur.discontinuity.wrapping_add(1);
                }
            } else {
                state.initialized.insert(e);
            }
            let next = NetworkPose3d { position: next_pos, rotation: next_rot, discontinuity: next_disc };
            if !cur.same_bits(next) {
                updates.push((e, next));
            }
        }

        for (e, next) in updates {
            if let Ok(mut slot) = world.get::<&mut NetworkPose3d>(e) {
                *slot = next;
            }
        }
        state.prune(world, live_count);
    }

    /// Teleport a 3D body to `(position, rotation)`, updating `Transform3D`, `Physics3D` (if the
    /// entity has a synced body), `PreviousTransform3D` (invalidated), and [`NetworkPose3d`]
    /// (incrementing `discontinuity` so clients snap instead of sliding).
    pub fn teleport_body_3d(
        world: &mut World,
        physics: Option<&mut Physics3D>,
        entity: Entity,
        position: Vec3,
        rotation: Quat,
        wake_up: bool,
    ) -> Result<(), NetPhysicsError> {
        if !position.is_finite() {
            return Err(NetPhysicsError::NonFinite("teleport_body_3d.position"));
        }
        let q = rotation.to_array();
        let len2 = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
        if !(1e-12..f32::MAX).contains(&len2) {
            return Err(NetPhysicsError::InvalidQuaternion("teleport_body_3d.rotation"));
        }
        let pos_arr = canon_vec3(position.to_array());
        let rot_arr = canon_quat(q);
        let pos = Vec3::from_array(pos_arr);
        let rot = Quat::from_array(rot_arr);
        if let Some(p) = physics
            && p.body_handle(entity).is_some()
        {
            p.set_body_position(entity, pos, rot, wake_up)?;
        }
        if let Ok(mut t) = world.get::<&mut Transform3D>(entity) {
            t.position = pos_arr;
            t.rotation = rot_arr;
        }
        if let Ok(mut prev) = world.get::<&mut PreviousTransform3D>(entity) {
            prev.teleport();
        }
        if let Ok(mut pose) = world.get::<&mut NetworkPose3d>(entity) {
            *pose = NetworkPose3d { position: pos_arr, rotation: rot_arr, discontinuity: pose.discontinuity.wrapping_add(1) };
        }
        Ok(())
    }
}

#[cfg(feature = "dim2")]
pub use dim2::{capture_poses_2d, teleport_body_2d};
#[cfg(feature = "dim3")]
pub use dim3::{capture_poses_3d, teleport_body_3d};

//! Client-side presentation of authoritative poses and predicted 2D/3D character visual offsets.
//!
//! Ensures strictly **one** smoothing pass:
//! - Authoritative `NetworkPose*` values are already interpolated by `efeengine-multiplayer`.
//!   Presentation copies them straight into `Transform` / `Transform3D` in `PostUpdate` at
//!   `order::TRANSFORM - 1` (before core's `propagate_transforms` at `order::TRANSFORM`), and
//!   disables `PreviousTransform` / `PreviousTransform3D` if accidentally attached.
//! - Local predicted `CharacterMotor2d` / `CharacterMotor3d` entities write their exact
//!   simulation pose into `Transform` / `Transform3D` (never polluting simulation state with visual
//!   offsets) and apply a decaying correction offset to `GlobalTransform` / `GlobalTransform3D`
//!   (and their descendants) at `order::TRANSFORM + 1`.

#[cfg(any(feature = "dim2", feature = "dim3"))]
use std::collections::{HashMap, HashSet};

#[cfg(any(feature = "dim2", feature = "dim3"))]
use efeengine_core::hecs::{Entity, World};

#[cfg(any(feature = "dim2", feature = "dim3"))]
const NEGLIGIBLE_OFFSET: f32 = 1e-3;

#[cfg(feature = "dim2")]
pub(crate) mod dim2 {
    use super::*;
    use efeengine_core::engine::components::{Children, GlobalTransform, Transform};
    use efeengine_core::math::{Affine2, Vec2};
    use efeengine_multiplayer::Replicated;
    use efeengine_physics2d::{PreviousTransform, RigidBody2D};

    use crate::config::{NetPhysicsConfig, canon_angle, canon_finite, decay_factor};
    use crate::motor::dim2::CharacterMotor2d;
    use crate::replication::{CosmeticPhysics, NetworkPose2d, PredictedCharacter};

    /// Per-entity warn-once latches for client 2D network physics misuse.
    #[derive(Default)]
    pub(crate) struct Warnings2d {
        double_smooth: HashSet<Entity>,
        remote_body: HashSet<Entity>,
    }

    impl Warnings2d {
        fn warn_double_smooth(&mut self, e: Entity) {
            if self.double_smooth.insert(e) {
                log::warn!(
                    "net-physics: entity {e:?} has PreviousTransform alongside replicated physics; \
                     disabling PreviousTransform to avoid double smoothing"
                );
            }
        }

        fn warn_remote_body(&mut self, e: Entity) {
            if self.remote_body.insert(e) {
                log::warn!(
                    "net-physics: client entity {e:?} has RigidBody2D alongside replicated physics; \
                     remove RigidBody2D on clients (or mark CosmeticPhysics) so local physics cannot fight the server"
                );
            }
        }

        fn prune(&mut self, world: &World) {
            if self.double_smooth.len() > 64 {
                self.double_smooth.retain(|&e| world.contains(e));
            }
            if self.remote_body.len() > 64 {
                self.remote_body.retain(|&e| world.contains(e));
            }
        }
    }

    /// Client-side visual correction tracker for local predicted [`CharacterMotor2d`] entities.
    ///
    /// Captures each predicted character's position right before `NET_RECEIVE` and diffs it
    /// right after `NET_RECEIVE`, so only server corrections (never normal input steps) feed the
    /// decaying visual offset. Velocity and discrete state are never smoothed.
    #[derive(Debug, Default)]
    pub struct CharacterPresenter2d {
        pre_receive: HashMap<Entity, ([f32; 2], u32)>,
        snapshotted: bool,
        offsets: HashMap<Entity, Vec2>,
        last_geometry_epoch: Option<u32>,
        corrections: u64,
        snaps: u64,
    }

    impl CharacterPresenter2d {
        /// Number of smooth visual corrections accumulated since startup.
        pub fn corrections(&self) -> u64 {
            self.corrections
        }

        /// Number of instant visual snaps (discontinuity, teleport distance, or epoch change).
        pub fn snaps(&self) -> u64 {
            self.snaps
        }

        /// Current decaying visual offset for `entity`, or [`Vec2::ZERO`] if none.
        pub fn offset(&self, entity: Entity) -> Vec2 {
            self.offsets.get(&entity).copied().unwrap_or(Vec2::ZERO)
        }

        /// Reset all pending offsets and pre-receive snapshots (for example on reconnect or level load).
        pub fn clear(&mut self) {
            self.pre_receive.clear();
            self.snapshotted = false;
            self.offsets.clear();
        }

        pub(crate) fn check_geometry_epoch(&mut self, epoch: Option<u32>) {
            if let Some(ep) = epoch {
                if self.last_geometry_epoch.is_some_and(|prev| prev != ep) {
                    self.clear();
                    self.snaps += 1;
                }
                self.last_geometry_epoch = Some(ep);
            }
        }

        pub(crate) fn snapshot_before_receive(&mut self, world: &World) {
            self.pre_receive.clear();
            for (e, motor) in &mut world.query::<(Entity, &CharacterMotor2d)>().with::<&PredictedCharacter>() {
                self.pre_receive.insert(e, (motor.position, motor.discontinuity));
            }
            self.snapshotted = true;
        }

        pub(crate) fn diff_after_receive(&mut self, world: &World, config: &NetPhysicsConfig) {
            if !self.snapshotted {
                return;
            }
            self.snapshotted = false;
            let snap_dist =
                if config.teleport_distance.is_finite() && config.teleport_distance >= 0.0 { Some(config.teleport_distance) } else { None };
            let mut live = 0usize;
            for (e, motor) in &mut world.query::<(Entity, &CharacterMotor2d)>().with::<&PredictedCharacter>() {
                live += 1;
                let Some(&(before_pos, before_disc)) = self.pre_receive.get(&e) else {
                    self.offsets.remove(&e);
                    continue;
                };
                if motor.discontinuity != before_disc
                    || !before_pos[0].is_finite()
                    || !before_pos[1].is_finite()
                    || !motor.position[0].is_finite()
                    || !motor.position[1].is_finite()
                {
                    if self.offsets.remove(&e).is_some() || motor.discontinuity != before_disc {
                        self.snaps += 1;
                    }
                    continue;
                }
                let delta = Vec2::new(before_pos[0] - motor.position[0], before_pos[1] - motor.position[1]);
                if delta.x == 0.0 && delta.y == 0.0 {
                    continue;
                }
                let delta_len = delta.length();
                if !delta_len.is_finite() || snap_dist.is_some_and(|max| delta_len > max) {
                    self.offsets.remove(&e);
                    self.snaps += 1;
                    continue;
                }
                let entry = self.offsets.entry(e).or_insert(Vec2::ZERO);
                let next = *entry + delta;
                let next_len = next.length();
                if !next_len.is_finite() || snap_dist.is_some_and(|max| next_len > max) {
                    self.offsets.remove(&e);
                    self.snaps += 1;
                } else if next_len <= NEGLIGIBLE_OFFSET {
                    self.offsets.remove(&e);
                } else {
                    *entry = next;
                    self.corrections += 1;
                }
            }
            if self.offsets.len() > live {
                self.offsets.retain(|&e, _| world.satisfies::<(&PredictedCharacter, &CharacterMotor2d)>(e));
            }
            self.pre_receive.clear();
        }

        pub(crate) fn decay_and_apply(&mut self, world: &mut World, dt: f32, config: &NetPhysicsConfig) {
            if self.offsets.is_empty() {
                return;
            }
            let keep = decay_factor(dt, config.correction_time);
            self.offsets.retain(|&e, offset| {
                if !world.satisfies::<(&PredictedCharacter, &CharacterMotor2d)>(e) {
                    return false;
                }
                *offset *= keep;
                offset.is_finite() && offset.length() > NEGLIGIBLE_OFFSET
            });
            let pairs: Vec<(Entity, Vec2)> = self.offsets.iter().map(|(&e, &o)| (e, o)).collect();
            for (e, offset) in pairs {
                offset_global_2d(world, e, offset);
            }
        }
    }

    fn offset_global_2d(world: &mut World, root: Entity, offset: Vec2) {
        let by = Affine2::from_translation(offset);
        let mut stack = vec![root];
        while let Some(e) = stack.pop() {
            if let Ok(mut g) = world.get::<&mut GlobalTransform>(e) {
                g.pre_transform(by);
            }
            if let Ok(children) = world.get::<&Children>(e) {
                stack.extend_from_slice(children.entities());
            }
        }
    }

    /// Copy interpolated [`NetworkPose2d`] values into `Transform` on replicated entities without
    /// adding a second smoothing pass.
    pub fn present_poses_2d(world: &mut World) {
        let mut warnings = Warnings2d::default();
        present_poses_2d_with_warnings(world, &mut warnings);
    }

    pub(crate) fn present_poses_2d_with_warnings(world: &mut World, warnings: &mut Warnings2d) {
        let mut inserts: Vec<(Entity, Transform)> = Vec::new();
        let mut updates: Vec<(Entity, Vec2, f32)> = Vec::new();
        let mut clear_prev: Vec<Entity> = Vec::new();

        for (e, pose, transform, prev, body) in &mut world
            .query::<(Entity, &NetworkPose2d, Option<&Transform>, Option<&PreviousTransform>, Option<&RigidBody2D>)>()
            .with::<&Replicated>()
            .without::<&CosmeticPhysics>()
            .without::<&PredictedCharacter>()
            .without::<&CharacterMotor2d>()
        {
            if body.is_some() {
                warnings.warn_remote_body(e);
            }
            if let Some(prev) = prev
                && prev.valid
            {
                clear_prev.push(e);
                warnings.warn_double_smooth(e);
            }
            let pos = Vec2::new(canon_finite(pose.x), canon_finite(pose.y));
            let rot = canon_angle(pose.angle);
            match transform {
                Some(t) => {
                    if t.position.x.to_bits() != pos.x.to_bits()
                        || t.position.y.to_bits() != pos.y.to_bits()
                        || t.rotation.to_bits() != rot.to_bits()
                    {
                        updates.push((e, pos, rot));
                    }
                }
                None => inserts.push((e, Transform { position: pos, rotation: rot, scale: Vec2::ONE })),
            }
        }

        for e in clear_prev {
            if let Ok(mut prev) = world.get::<&mut PreviousTransform>(e) {
                prev.teleport();
            }
        }
        for (e, pos, rot) in updates {
            if let Ok(mut t) = world.get::<&mut Transform>(e) {
                t.position = pos;
                t.rotation = rot;
            }
        }
        for (e, t) in inserts {
            let _ = world.insert_one(e, t);
        }
        warnings.prune(world);
    }

    /// Copy [`CharacterMotor2d`] positions into `Transform` for replicated or predicted character
    /// entities (without visual offsets, which are applied only to `GlobalTransform`).
    pub(crate) fn sync_character_transforms_2d(world: &mut World, warnings: &mut Warnings2d, warn_body: bool) {
        let mut inserts: Vec<(Entity, Transform)> = Vec::new();
        let mut updates: Vec<(Entity, Vec2)> = Vec::new();
        let mut clear_prev: Vec<Entity> = Vec::new();

        for (e, motor, transform, prev, body, replicated, predicted) in &mut world
            .query::<(
                Entity,
                &CharacterMotor2d,
                Option<&Transform>,
                Option<&PreviousTransform>,
                Option<&RigidBody2D>,
                Option<&Replicated>,
                Option<&PredictedCharacter>,
            )>()
            .without::<&CosmeticPhysics>()
        {
            if replicated.is_none() && predicted.is_none() {
                continue;
            }
            if warn_body && body.is_some() {
                warnings.warn_remote_body(e);
            }
            if warn_body
                && let Some(prev) = prev
                && prev.valid
            {
                clear_prev.push(e);
                warnings.warn_double_smooth(e);
            }
            let pos = Vec2::new(canon_finite(motor.position[0]), canon_finite(motor.position[1]));
            match transform {
                Some(t) => {
                    if t.position.x.to_bits() != pos.x.to_bits() || t.position.y.to_bits() != pos.y.to_bits() {
                        updates.push((e, pos));
                    }
                }
                None => inserts.push((e, Transform::from_position(pos))),
            }
        }

        for e in clear_prev {
            if let Ok(mut prev) = world.get::<&mut PreviousTransform>(e) {
                prev.teleport();
            }
        }
        for (e, pos) in updates {
            if let Ok(mut t) = world.get::<&mut Transform>(e) {
                t.position = pos;
            }
        }
        for (e, t) in inserts {
            let _ = world.insert_one(e, t);
        }
    }
}

#[cfg(feature = "dim3")]
pub(crate) mod dim3 {
    use super::*;
    use efeengine_core::engine::components::Children;
    use efeengine_core::math::{Affine3A, Vec3};
    use efeengine_core::prelude::{GlobalTransform3D, PreviousTransform3D, Transform3D};
    use efeengine_multiplayer::Replicated;
    use efeengine_physics3d::RigidBody3D;

    use crate::config::{NetPhysicsConfig, canon_quat, canon_vec3, decay_factor};
    use crate::motor::dim3::CharacterMotor3d;
    use crate::replication::{CosmeticPhysics, NetworkPose3d, PredictedCharacter};

    /// Per-entity warn-once latches for client 3D network physics misuse.
    #[derive(Default)]
    pub(crate) struct Warnings3d {
        double_smooth: HashSet<Entity>,
        remote_body: HashSet<Entity>,
    }

    impl Warnings3d {
        fn warn_double_smooth(&mut self, e: Entity) {
            if self.double_smooth.insert(e) {
                log::warn!(
                    "net-physics: entity {e:?} has PreviousTransform3D alongside replicated physics; \
                     disabling PreviousTransform3D to avoid double smoothing"
                );
            }
        }

        fn warn_remote_body(&mut self, e: Entity) {
            if self.remote_body.insert(e) {
                log::warn!(
                    "net-physics: client entity {e:?} has RigidBody3D alongside replicated physics; \
                     remove RigidBody3D on clients (or mark CosmeticPhysics) so local physics cannot fight the server"
                );
            }
        }

        fn prune(&mut self, world: &World) {
            if self.double_smooth.len() > 64 {
                self.double_smooth.retain(|&e| world.contains(e));
            }
            if self.remote_body.len() > 64 {
                self.remote_body.retain(|&e| world.contains(e));
            }
        }
    }

    /// Client-side visual correction tracker for local predicted [`CharacterMotor3d`] entities.
    ///
    /// Captures each predicted character's position right before `NET_RECEIVE` and diffs it
    /// right after `NET_RECEIVE`, so only server corrections (never normal input steps) feed the
    /// decaying visual offset. Velocity, yaw, and discrete state are never smoothed.
    #[derive(Debug, Default)]
    pub struct CharacterPresenter3d {
        pre_receive: HashMap<Entity, ([f32; 3], u32)>,
        snapshotted: bool,
        offsets: HashMap<Entity, Vec3>,
        last_geometry_epoch: Option<u32>,
        corrections: u64,
        snaps: u64,
    }

    impl CharacterPresenter3d {
        /// Number of smooth visual corrections accumulated since startup.
        pub fn corrections(&self) -> u64 {
            self.corrections
        }

        /// Number of instant visual snaps (discontinuity, teleport distance, or epoch change).
        pub fn snaps(&self) -> u64 {
            self.snaps
        }

        /// Current decaying visual offset for `entity`, or [`Vec3::ZERO`] if none.
        pub fn offset(&self, entity: Entity) -> Vec3 {
            self.offsets.get(&entity).copied().unwrap_or(Vec3::ZERO)
        }

        /// Reset all pending offsets and pre-receive snapshots (for example on reconnect or level load).
        pub fn clear(&mut self) {
            self.pre_receive.clear();
            self.snapshotted = false;
            self.offsets.clear();
        }

        pub(crate) fn check_geometry_epoch(&mut self, epoch: Option<u32>) {
            if let Some(ep) = epoch {
                if self.last_geometry_epoch.is_some_and(|prev| prev != ep) {
                    self.clear();
                    self.snaps += 1;
                }
                self.last_geometry_epoch = Some(ep);
            }
        }

        pub(crate) fn snapshot_before_receive(&mut self, world: &World) {
            self.pre_receive.clear();
            for (e, motor) in &mut world.query::<(Entity, &CharacterMotor3d)>().with::<&PredictedCharacter>() {
                self.pre_receive.insert(e, (motor.position, motor.discontinuity));
            }
            self.snapshotted = true;
        }

        pub(crate) fn diff_after_receive(&mut self, world: &World, config: &NetPhysicsConfig) {
            if !self.snapshotted {
                return;
            }
            self.snapshotted = false;
            let snap_dist =
                if config.teleport_distance.is_finite() && config.teleport_distance >= 0.0 { Some(config.teleport_distance) } else { None };
            let mut live = 0usize;
            for (e, motor) in &mut world.query::<(Entity, &CharacterMotor3d)>().with::<&PredictedCharacter>() {
                live += 1;
                let Some(&(before_pos, before_disc)) = self.pre_receive.get(&e) else {
                    self.offsets.remove(&e);
                    continue;
                };
                if motor.discontinuity != before_disc
                    || !before_pos.iter().all(|v| v.is_finite())
                    || !motor.position.iter().all(|v| v.is_finite())
                {
                    if self.offsets.remove(&e).is_some() || motor.discontinuity != before_disc {
                        self.snaps += 1;
                    }
                    continue;
                }
                let delta = Vec3::from_array(before_pos) - Vec3::from_array(motor.position);
                if delta == Vec3::ZERO {
                    continue;
                }
                let delta_len = delta.length();
                if !delta_len.is_finite() || snap_dist.is_some_and(|max| delta_len > max) {
                    self.offsets.remove(&e);
                    self.snaps += 1;
                    continue;
                }
                let entry = self.offsets.entry(e).or_insert(Vec3::ZERO);
                let next = *entry + delta;
                let next_len = next.length();
                if !next_len.is_finite() || snap_dist.is_some_and(|max| next_len > max) {
                    self.offsets.remove(&e);
                    self.snaps += 1;
                } else if next_len <= NEGLIGIBLE_OFFSET {
                    self.offsets.remove(&e);
                } else {
                    *entry = next;
                    self.corrections += 1;
                }
            }
            if self.offsets.len() > live {
                self.offsets.retain(|&e, _| world.satisfies::<(&PredictedCharacter, &CharacterMotor3d)>(e));
            }
            self.pre_receive.clear();
        }

        pub(crate) fn decay_and_apply(&mut self, world: &mut World, dt: f32, config: &NetPhysicsConfig) {
            if self.offsets.is_empty() {
                return;
            }
            let keep = decay_factor(dt, config.correction_time);
            self.offsets.retain(|&e, offset| {
                if !world.satisfies::<(&PredictedCharacter, &CharacterMotor3d)>(e) {
                    return false;
                }
                *offset *= keep;
                offset.is_finite() && offset.length() > NEGLIGIBLE_OFFSET
            });
            let pairs: Vec<(Entity, Vec3)> = self.offsets.iter().map(|(&e, &o)| (e, o)).collect();
            for (e, offset) in pairs {
                offset_global_3d(world, e, offset);
            }
        }
    }

    fn offset_global_3d(world: &mut World, root: Entity, offset: Vec3) {
        let by = Affine3A::from_translation(offset);
        let mut stack = vec![root];
        while let Some(e) = stack.pop() {
            if let Ok(mut g) = world.get::<&mut GlobalTransform3D>(e) {
                g.pre_transform(by);
            }
            if let Ok(children) = world.get::<&Children>(e) {
                stack.extend_from_slice(children.entities());
            }
        }
    }

    /// Copy interpolated [`NetworkPose3d`] values into `Transform3D` on replicated entities without
    /// adding a second smoothing pass.
    pub fn present_poses_3d(world: &mut World) {
        let mut warnings = Warnings3d::default();
        present_poses_3d_with_warnings(world, &mut warnings);
    }

    pub(crate) fn present_poses_3d_with_warnings(world: &mut World, warnings: &mut Warnings3d) {
        let mut inserts: Vec<(Entity, Transform3D)> = Vec::new();
        let mut updates: Vec<(Entity, [f32; 3], [f32; 4])> = Vec::new();
        let mut clear_prev: Vec<Entity> = Vec::new();

        for (e, pose, transform, prev, body) in &mut world
            .query::<(Entity, &NetworkPose3d, Option<&Transform3D>, Option<&PreviousTransform3D>, Option<&RigidBody3D>)>()
            .with::<&Replicated>()
            .without::<&CosmeticPhysics>()
            .without::<&PredictedCharacter>()
            .without::<&CharacterMotor3d>()
        {
            if body.is_some() {
                warnings.warn_remote_body(e);
            }
            if let Some(prev) = prev
                && prev.valid
            {
                clear_prev.push(e);
                warnings.warn_double_smooth(e);
            }
            let pos = canon_vec3(pose.position);
            let rot = canon_quat(pose.rotation);
            match transform {
                Some(t) => {
                    let pos_diff = t.position.iter().zip(pos).any(|(a, b)| a.to_bits() != b.to_bits());
                    let rot_diff = t.rotation.iter().zip(rot).any(|(a, b)| a.to_bits() != b.to_bits());
                    if pos_diff || rot_diff {
                        updates.push((e, pos, rot));
                    }
                }
                None => inserts.push((e, Transform3D { position: pos, rotation: rot, scale: [1.0; 3] })),
            }
        }

        for e in clear_prev {
            if let Ok(mut prev) = world.get::<&mut PreviousTransform3D>(e) {
                prev.teleport();
            }
        }
        for (e, pos, rot) in updates {
            if let Ok(mut t) = world.get::<&mut Transform3D>(e) {
                t.position = pos;
                t.rotation = rot;
            }
        }
        for (e, t) in inserts {
            let _ = world.insert_one(e, t);
        }
        warnings.prune(world);
    }

    /// Copy [`CharacterMotor3d`] poses into `Transform3D` for replicated or predicted character
    /// entities (without visual offsets, which are applied only to `GlobalTransform3D`).
    pub(crate) fn sync_character_transforms_3d(world: &mut World, warnings: &mut Warnings3d, warn_body: bool) {
        let mut inserts: Vec<(Entity, Transform3D)> = Vec::new();
        let mut updates: Vec<(Entity, [f32; 3], [f32; 4])> = Vec::new();
        let mut clear_prev: Vec<Entity> = Vec::new();

        for (e, motor, transform, prev, body, replicated, predicted) in &mut world
            .query::<(
                Entity,
                &CharacterMotor3d,
                Option<&Transform3D>,
                Option<&PreviousTransform3D>,
                Option<&RigidBody3D>,
                Option<&Replicated>,
                Option<&PredictedCharacter>,
            )>()
            .without::<&CosmeticPhysics>()
        {
            if replicated.is_none() && predicted.is_none() {
                continue;
            }
            if warn_body && body.is_some() {
                warnings.warn_remote_body(e);
            }
            if warn_body
                && let Some(prev) = prev
                && prev.valid
            {
                clear_prev.push(e);
                warnings.warn_double_smooth(e);
            }
            let pos = canon_vec3(motor.position);
            let rot = canon_quat(motor.rotation_quat().to_array());
            match transform {
                Some(t) => {
                    let pos_diff = t.position.iter().zip(pos).any(|(a, b)| a.to_bits() != b.to_bits());
                    let rot_diff = t.rotation.iter().zip(rot).any(|(a, b)| a.to_bits() != b.to_bits());
                    if pos_diff || rot_diff {
                        updates.push((e, pos, rot));
                    }
                }
                None => inserts.push((e, Transform3D { position: pos, rotation: rot, scale: [1.0; 3] })),
            }
        }

        for e in clear_prev {
            if let Ok(mut prev) = world.get::<&mut PreviousTransform3D>(e) {
                prev.teleport();
            }
        }
        for (e, pos, rot) in updates {
            if let Ok(mut t) = world.get::<&mut Transform3D>(e) {
                t.position = pos;
                t.rotation = rot;
            }
        }
        for (e, t) in inserts {
            let _ = world.insert_one(e, t);
        }
    }
}

#[cfg(feature = "dim2")]
pub use dim2::{CharacterPresenter2d, present_poses_2d};
#[cfg(feature = "dim3")]
pub use dim3::{CharacterPresenter3d, present_poses_3d};

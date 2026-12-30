//! The [`Physics3D`] resource: Rapier world state, configuration, queries, character movement,
//! and raw Rapier set accessors.

use std::collections::{HashMap, HashSet};

use efeengine_core::hecs::Entity;
use efeengine_core::math::{Quat, Vec3};
use rapier3d::dynamics::{
    CCDSolver, ImpulseJointSet, IntegrationParameters, IslandManager, MultibodyJointSet, RigidBodyHandle, RigidBodySet, SoftBodySet,
};
use rapier3d::geometry::{BroadPhaseBvh, ColliderHandle, ColliderSet, NarrowPhase};
use rapier3d::pipeline::PhysicsPipeline;

use crate::character::{CharacterController3D, CharacterMoveResult};
use crate::components::ColliderShape3D;
use crate::contacts::{ImpactState, retain_live_impacts};
use crate::convert::{normalize_quat, pose_to_rapier, validate_vec3, vec3_from_rapier, vec3_to_rapier};
use crate::error::Physics3DError;
use crate::events::{ColliderEntityMap, CollisionEvent3D, EventCollector, SensorEvent3D};
use crate::forces::ForceState;
use crate::hierarchy::LocalHierarchy;
use crate::joint_records::JointState;
use crate::query::{
    PointProjection3D, QueryFilter3D, RayHit3D, ShapeCastHit3D, cast_ray, cast_ray_all, cast_shape, intersect_point, intersect_shape,
    project_point, with_query_pipeline,
};
use crate::records::{BodyRecord, ColliderRecord, EntityTable, SyncScratch};
use crate::warnings::PhysicsWarnings;

/// World-level configuration passed to [`Physics3DPlugin`](crate::Physics3DPlugin) or [`Physics3D::new`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Physics3DConfig {
    /// Constant world gravity acceleration (m/s^2). Defaults to `(0.0, -9.81, 0.0)`.
    pub gravity: Vec3,
}

impl Default for Physics3DConfig {
    fn default() -> Self {
        Self { gravity: Vec3::new(0.0, -9.81, 0.0) }
    }
}

/// 3D physics world resource backed by `rapier3d` `0.36.1`.
///
/// The raw Rapier accessors ([`bodies`](Self::bodies), [`colliders`](Self::colliders), etc.)
/// follow `rapier3d`'s version (`0.36.1`) and are intended for advanced use such as joints or
/// custom forces. All other methods use only `efeengine_core`'s math and ECS types.
pub struct Physics3D {
    pub(crate) gravity: Vec3,
    pub(crate) pipeline: PhysicsPipeline,
    pub(crate) integration_parameters: IntegrationParameters,
    pub(crate) islands: IslandManager,
    pub(crate) broad_phase: BroadPhaseBvh,
    pub(crate) narrow_phase: NarrowPhase,
    pub(crate) bodies: RigidBodySet,
    pub(crate) colliders: ColliderSet,
    pub(crate) impulse_joints: ImpulseJointSet,
    pub(crate) multibody_joints: MultibodyJointSet,
    pub(crate) soft_bodies: SoftBodySet,
    pub(crate) ccd_solver: CCDSolver,
    pub(crate) body_records: EntityTable<BodyRecord>,
    pub(crate) collider_records: EntityTable<ColliderRecord>,
    /// Retains removed collider handles (and pre-step `is_sensor` flags) until after the next
    /// `step_raw` so removal `Stopped`/`Exited` events still resolve both entities and roles.
    pub(crate) collider_entities: ColliderEntityMap,
    pub(crate) last_collisions: Vec<CollisionEvent3D>,
    pub(crate) last_sensors: Vec<SensorEvent3D>,
    pub(crate) forces: ForceState,
    pub(crate) impacts: ImpactState,
    pub(crate) warnings: PhysicsWarnings,
    /// Monotonic generation counter bumped on every sync pass for unvisited-record sweeping.
    pub(crate) sync_gen: u64,
    /// Whether any live rigid body had a valid `Parent` link during the most recent sync pass.
    pub(crate) has_parented_bodies: bool,
    /// Bodies moved directly via [`set_body_position`](Self::set_body_position); `write_back_transforms`
    /// clears `PreviousTransform3D::valid` on them so `capture_previous_transforms_3d` cannot defeat
    /// a teleport snapshot.
    pub(crate) teleported_bodies: HashSet<Entity>,
    /// Bodies disabled by Rapier's NaN quarantine during [`step_raw`](Self::step_raw). Re-enabled
    /// on a subsequent ECS move, body-type change, pending-pose flush, repair, or direct pose
    /// setter, without overriding bodies a game manually disabled through `bodies_mut()`.
    pub(crate) quarantined_bodies: HashSet<RigidBodyHandle>,
    /// Colliders disabled by Rapier's NaN quarantine during [`step_raw`](Self::step_raw). Re-enabled
    /// on a subsequent parent, pose, or shape update.
    pub(crate) quarantined_colliders: HashSet<ColliderHandle>,
    /// Reusable per-pass `Parent` hierarchy memo (kept between passes to avoid allocations).
    pub(crate) hier: LocalHierarchy,
    /// Reusable per-pass scratch buffers (kept between passes to avoid allocations).
    pub(crate) scratch: SyncScratch,
    pub(crate) joints: JointState,
    #[cfg(feature = "debug-draw")]
    pub(crate) debug_pipeline: rapier3d::pipeline::DebugRenderPipeline,
}

impl Default for Physics3D {
    fn default() -> Self {
        Self::new(Physics3DConfig::default())
    }
}

impl Physics3D {
    /// Create an empty physics world with the given configuration.
    pub fn new(config: Physics3DConfig) -> Self {
        let gravity = if config.gravity.is_finite() {
            config.gravity
        } else {
            efeengine_core::prelude::global_warn("Physics3DConfig.gravity is non-finite; defaulting to (0, -9.81, 0)");
            Physics3DConfig::default().gravity
        };
        Self {
            gravity,
            pipeline: PhysicsPipeline::new(),
            integration_parameters: IntegrationParameters::default(),
            islands: IslandManager::new(),
            broad_phase: BroadPhaseBvh::new(),
            narrow_phase: NarrowPhase::new(),
            bodies: RigidBodySet::new(),
            colliders: ColliderSet::new(),
            impulse_joints: ImpulseJointSet::new(),
            multibody_joints: MultibodyJointSet::new(),
            soft_bodies: SoftBodySet::new(),
            ccd_solver: CCDSolver::new(),
            body_records: EntityTable::default(),
            collider_records: EntityTable::default(),
            collider_entities: HashMap::new(),
            last_collisions: Vec::new(),
            last_sensors: Vec::new(),
            forces: ForceState::default(),
            impacts: ImpactState::default(),
            warnings: PhysicsWarnings::default(),
            sync_gen: 0,
            has_parented_bodies: false,
            teleported_bodies: HashSet::new(),
            quarantined_bodies: HashSet::new(),
            quarantined_colliders: HashSet::new(),
            hier: LocalHierarchy::default(),
            scratch: SyncScratch::default(),
            joints: JointState::default(),
            #[cfg(feature = "debug-draw")]
            debug_pipeline: rapier3d::pipeline::DebugRenderPipeline::default(),
        }
    }

    /// Current gravity acceleration vector (m/s^2).
    pub fn gravity(&self) -> Vec3 {
        self.gravity
    }

    /// Set gravity acceleration vector (m/s^2). Returns an error if any component is non-finite.
    ///
    /// When the gravity value changes, all sleeping enabled dynamic bodies are woken up so they
    /// respond immediately (for example, after flipping gravity). Calling this with the same value
    /// leaves sleeping bodies asleep.
    pub fn set_gravity(&mut self, gravity: Vec3) -> Result<(), Physics3DError> {
        let g = validate_vec3(gravity, "gravity")?;
        if g == self.gravity {
            return Ok(());
        }
        self.gravity = g;
        let sleeping: Vec<RigidBodyHandle> =
            self.bodies.iter().filter_map(|(h, rb)| (rb.is_dynamic() && rb.is_sleeping() && rb.is_enabled()).then_some(h)).collect();
        for h in sleeping {
            if self.bodies.get(h).is_some_and(|rb| rb.is_dynamic() && rb.is_sleeping() && rb.is_enabled()) {
                self.islands.wake_up(&mut self.bodies, h, true);
            }
        }
        Ok(())
    }

    /// Number of active rigid bodies currently stored in Rapier.
    pub fn body_count(&self) -> usize {
        self.bodies.len()
    }

    /// Number of active colliders currently stored in Rapier.
    pub fn collider_count(&self) -> usize {
        self.colliders.len()
    }

    /// Number of ECS rigid-body records tracked by the sync layer.
    pub fn tracked_body_count(&self) -> usize {
        self.body_records.len()
    }

    /// Number of ECS collider records tracked by the sync layer.
    pub fn tracked_collider_count(&self) -> usize {
        self.collider_records.len()
    }

    /// Collision events produced by the single most recent [`step_raw`](Self::step_raw) call.
    ///
    /// Cleared at the start of `PreUpdate` (so 0-step frames expose an empty slice) and when
    /// `step_raw` skips on a non-positive or non-finite `dt`. On multi-step frames, prefer
    /// `cx.events::<CollisionEvent3D>()` in `Update`/`PostUpdate` (which accumulates every
    /// substep), and use this slice inside `FixedUpdate` to read only the step that just ran.
    pub fn last_collision_events(&self) -> &[CollisionEvent3D] {
        &self.last_collisions
    }

    /// Sensor events produced by the single most recent [`step_raw`](Self::step_raw) call.
    ///
    /// Cleared at the start of `PreUpdate` (so 0-step frames expose an empty slice) and when
    /// `step_raw` skips on a non-positive or non-finite `dt`. On multi-step frames, prefer
    /// `cx.events::<SensorEvent3D>()` in `Update`/`PostUpdate` (which accumulates every
    /// substep), and use this slice inside `FixedUpdate` to read only the step that just ran.
    pub fn last_sensor_events(&self) -> &[SensorEvent3D] {
        &self.last_sensors
    }

    pub(crate) fn clear_last_events(&mut self) {
        self.last_collisions.clear();
        self.last_sensors.clear();
        self.impacts.last_impacts.clear();
        self.joints.last_broken.clear();
    }

    /// Advance the Rapier simulation by `dt` seconds without running ECS sync.
    ///
    /// Returns `(collision_events, sensor_events)` collected during this step and stores them in
    /// [`last_collision_events`](Self::last_collision_events) /
    /// [`last_sensor_events`](Self::last_sensor_events). Stores opt-in impact events in
    /// [`last_impact_events`](Self::last_impact_events). Clears all three slices when `dt` is
    /// non-positive or non-finite.
    pub fn step_raw(&mut self, dt: f32) -> (Vec<CollisionEvent3D>, Vec<SensorEvent3D>) {
        if !dt.is_finite() || dt <= 0.0 {
            self.clear_last_events();
            self.forces.step_forces.clear();
            efeengine_core::prelude::global_warn("Physics3D::step_raw called with non-positive or non-finite dt; skipping step");
            return (Vec::new(), Vec::new());
        }
        self.integration_parameters.dt = dt;
        self.apply_forces_for_step();
        let collector = EventCollector::new(
            &self.collider_entities,
            &self.impacts.thresholds,
            &mut self.impacts.emitted_pairs,
            &mut self.impacts.polled_pairs,
        );
        self.pipeline.step(
            vec3_to_rapier(self.gravity),
            &self.integration_parameters,
            &mut self.islands,
            &mut self.broad_phase,
            &mut self.narrow_phase,
            &mut self.bodies,
            &mut self.colliders,
            &mut self.impulse_joints,
            &mut self.multibody_joints,
            &mut self.soft_bodies,
            &mut self.ccd_solver,
            &(),
            &collector,
        );
        let (collisions, sensors, impacts) = collector.into_events();
        self.restore_forces_after_step();
        self.check_broken_joints(dt);
        if !self.pipeline.quarantine().is_empty() {
            for &h in self.pipeline.quarantine().bodies() {
                if self.quarantined_bodies.insert(h) {
                    efeengine_core::prelude::global_warn(
                        "Physics3D quarantined a rigid body after non-finite simulation state; it stays disabled until moved, changed, or repaired",
                    );
                }
            }
            for &h in self.pipeline.quarantine().colliders() {
                if self.quarantined_colliders.insert(h) {
                    efeengine_core::prelude::global_warn(
                        "Physics3D quarantined a collider after non-finite simulation state; it stays disabled until moved, reparented, or reshaped",
                    );
                }
            }
            // Workaround for rapier3d 0.36.1 (`staged_island_solver/worker.rs:975`): the solver
            // writes non-finite velocities back to `KinematicPositionBased` bodies sharing an
            // island with an exploding body while leaving `next_position` finite, so
            // `Quarantine::apply_end_step` misses them. Without clearing those velocities here,
            // the next `bodies.get_mut` triggers `detect_user_changes` and permanently disables
            // the innocent kinematic body.
            let mut poisoned_kinematics = Vec::new();
            for h in self.islands.active_bodies() {
                if let Some(rb) = self.bodies.get(h)
                    && rb.body_type() == rapier3d::dynamics::RigidBodyType::KinematicPositionBased
                    && (!rb.linvel().is_finite() || !rb.angvel().is_finite())
                {
                    poisoned_kinematics.push(h);
                }
            }
            for h in poisoned_kinematics {
                if let Some(rb) = self.bodies.get_mut(h) {
                    // `set_linvel`/`set_angvel` are no-ops for `KinematicPositionBased` in
                    // rapier3d 0.36.1 (`rigid_body.rs:1030`), whereas toggling through `Fixed`
                    // executes `self.vels = RigidBodyVelocity::zero()` (`rigid_body.rs:328`)
                    // without touching `position`, `next_position`, or sleep state.
                    rb.set_body_type(rapier3d::dynamics::RigidBodyType::Fixed, false);
                    rb.set_body_type(rapier3d::dynamics::RigidBodyType::KinematicPositionBased, false);
                }
            }
        }
        // Now that removal and sensor-toggle events have been resolved against pre-step flags,
        // drop handles that no longer exist in Rapier and refresh cached `is_sensor` flags.
        self.collider_entities.retain(|h, entry| match self.colliders.get(*h) {
            Some(co) => {
                entry.2 = co.is_sensor();
                true
            }
            None => false,
        });
        retain_live_impacts(&mut self.impacts, &self.collider_entities, &self.bodies, &self.colliders, &self.narrow_phase);
        self.last_collisions.clone_from(&collisions);
        self.last_sensors.clone_from(&sensors);
        self.impacts.last_impacts = impacts;
        (collisions, sensors)
    }

    // ---- Body helpers (engine math types only) ----

    /// Linear velocity of a rigid body entity, if synced.
    pub fn linear_velocity(&self, entity: Entity) -> Option<Vec3> {
        let rec = self.body_records.get(&entity)?;
        self.bodies.get(rec.handle).map(|rb| vec3_from_rapier(rb.linvel()))
    }

    /// Set the linear velocity of a rigid body entity.
    pub fn set_linear_velocity(&mut self, entity: Entity, velocity: Vec3) -> Result<(), Physics3DError> {
        let v = validate_vec3(velocity, "linear_velocity")?;
        let handle = self.body_records.get(&entity).map(|r| r.handle).ok_or(Physics3DError::MissingBody(entity))?;
        let rb = self.bodies.get_mut(handle).ok_or(Physics3DError::MissingBody(entity))?;
        rb.set_linvel(vec3_to_rapier(v), true);
        Ok(())
    }

    /// Angular velocity (radians/s) of a rigid body entity, if synced.
    pub fn angular_velocity(&self, entity: Entity) -> Option<Vec3> {
        let rec = self.body_records.get(&entity)?;
        self.bodies.get(rec.handle).map(|rb| vec3_from_rapier(rb.angvel()))
    }

    /// Set the angular velocity (radians/s) of a rigid body entity.
    pub fn set_angular_velocity(&mut self, entity: Entity, velocity: Vec3) -> Result<(), Physics3DError> {
        let v = validate_vec3(velocity, "angular_velocity")?;
        let handle = self.body_records.get(&entity).map(|r| r.handle).ok_or(Physics3DError::MissingBody(entity))?;
        let rb = self.bodies.get_mut(handle).ok_or(Physics3DError::MissingBody(entity))?;
        rb.set_angvel(vec3_to_rapier(v), true);
        Ok(())
    }

    /// Apply an instantaneous linear impulse (N*s) to a rigid body entity.
    pub fn apply_impulse(&mut self, entity: Entity, impulse: Vec3) -> Result<(), Physics3DError> {
        let j = validate_vec3(impulse, "impulse")?;
        let handle = self.body_records.get(&entity).map(|r| r.handle).ok_or(Physics3DError::MissingBody(entity))?;
        let rb = self.bodies.get_mut(handle).ok_or(Physics3DError::MissingBody(entity))?;
        rb.apply_impulse(vec3_to_rapier(j), true);
        Ok(())
    }

    /// Apply an instantaneous angular impulse (N*m*s) to a rigid body entity.
    pub fn apply_torque_impulse(&mut self, entity: Entity, impulse: Vec3) -> Result<(), Physics3DError> {
        let j = validate_vec3(impulse, "torque_impulse")?;
        let handle = self.body_records.get(&entity).map(|r| r.handle).ok_or(Physics3DError::MissingBody(entity))?;
        let rb = self.bodies.get_mut(handle).ok_or(Physics3DError::MissingBody(entity))?;
        rb.apply_torque_impulse(vec3_to_rapier(j), true);
        Ok(())
    }

    /// Teleport a rigid body entity directly inside Rapier to a world-space pose and immediately
    /// update its attached colliders' broad-phase AABBs so queries see the new pose right away.
    ///
    /// Note: this method mutates Rapier directly without updating the entity's ECS `Transform3D`
    /// or internal sync record. `Fixed` bodies will keep their old `Transform3D`, and mixing this
    /// with `Transform3D` writes can trigger a teleport/wake on the next sync. For ECS-driven
    /// teleports, write `Transform3D` directly instead.
    pub fn set_body_position(&mut self, entity: Entity, position: Vec3, rotation: Quat, wake_up: bool) -> Result<(), Physics3DError> {
        let pos = validate_vec3(position, "body.position")?;
        let rot = normalize_quat(rotation)?;
        let handle = self.body_records.get(&entity).map(|r| r.handle).ok_or(Physics3DError::MissingBody(entity))?;
        let pose = pose_to_rapier(pos, rot);
        let revive = self.quarantined_bodies.remove(&handle);
        let attached = {
            let rb = self.bodies.get_mut(handle).ok_or(Physics3DError::MissingBody(entity))?;
            if revive && !rb.is_enabled() {
                rb.set_enabled(true);
            }
            rb.set_position(pose, wake_up);
            rb.colliders().to_vec()
        };
        for ch in attached {
            if let Some(co) = self.colliders.get_mut(ch) {
                let rel = co.position_wrt_parent().copied().unwrap_or(rapier3d::math::Pose::IDENTITY);
                let world_pose = pose * rel;
                co.set_position(world_pose);
                let aabb = co.shape().compute_aabb(&world_pose);
                self.broad_phase.set_aabb(&self.integration_parameters, ch, aabb);
            }
        }
        if let Some(rec) = self.body_records.get_mut(&entity) {
            rec.pending_kinematic_pose = false;
        }
        self.teleported_bodies.insert(entity);
        Ok(())
    }

    /// Set the target world-space pose for a position-based kinematic rigid body.
    ///
    /// Records the pending target on the body's sync record so a subsequent body-type change before
    /// stepping flushes it instead of dropping it, and re-enables the body if Rapier's NaN
    /// quarantine had disabled it. Like [`set_body_position`](Self::set_body_position), this does
    /// not update `Transform3D` until post-step writeback (`Fixed` bodies keep their old
    /// `Transform3D` if converted before stepping).
    pub fn set_next_kinematic_position(&mut self, entity: Entity, position: Vec3, rotation: Quat) -> Result<(), Physics3DError> {
        let pos = validate_vec3(position, "kinematic.position")?;
        let rot = normalize_quat(rotation)?;
        let handle = self.body_records.get(&entity).map(|r| r.handle).ok_or(Physics3DError::MissingBody(entity))?;
        let revive = self.quarantined_bodies.remove(&handle);
        let is_kinematic_pos = {
            let rb = self.bodies.get_mut(handle).ok_or(Physics3DError::MissingBody(entity))?;
            if revive && !rb.is_enabled() {
                rb.set_enabled(true);
            }
            rb.set_next_kinematic_position(pose_to_rapier(pos, rot));
            rb.body_type() == rapier3d::dynamics::RigidBodyType::KinematicPositionBased
        };
        if is_kinematic_pos && let Some(rec) = self.body_records.get_mut(&entity) {
            rec.pending_kinematic_pose = true;
        }
        Ok(())
    }

    /// Whether a synced rigid body is currently sleeping.
    pub fn is_sleeping(&self, entity: Entity) -> Option<bool> {
        let rec = self.body_records.get(&entity)?;
        self.bodies.get(rec.handle).map(|rb| rb.is_sleeping())
    }

    /// Wake up a sleeping rigid body entity.
    pub fn wake_up(&mut self, entity: Entity) {
        if let Some(rec) = self.body_records.get(&entity)
            && let Some(rb) = self.bodies.get_mut(rec.handle)
        {
            rb.wake_up(true);
        }
    }

    // ---- Spatial queries ----

    /// Cast a ray and return the nearest hit within `max_distance`.
    ///
    /// Invalid inputs (NaN, zero direction, negative `max_distance`) log a warning and return `None`.
    /// Newly spawned or modified colliders become visible after [`Physics3D::sync`] (run
    /// automatically in `PreUpdate` and before stepping in `FixedUpdate`).
    pub fn cast_ray(&self, origin: Vec3, direction: Vec3, max_distance: f32, solid: bool, filter: &QueryFilter3D) -> Option<RayHit3D> {
        let res = with_query_pipeline(
            &self.broad_phase,
            &self.narrow_phase,
            &self.bodies,
            &self.colliders,
            &self.collider_entities,
            filter,
            |qp| cast_ray(qp, &self.colliders, &self.collider_entities, origin, direction, max_distance, solid),
        );
        match res {
            Ok(hit) => hit,
            Err(e) => {
                efeengine_core::prelude::global_warn(&format!("Physics3D::cast_ray ignored invalid input: {e}"));
                None
            }
        }
    }

    /// Cast a ray and return all matching hits within `max_distance`, sorted by ascending distance.
    ///
    /// Invalid inputs log a warning and return an empty `Vec`.
    pub fn cast_ray_all(&self, origin: Vec3, direction: Vec3, max_distance: f32, solid: bool, filter: &QueryFilter3D) -> Vec<RayHit3D> {
        let res = with_query_pipeline(
            &self.broad_phase,
            &self.narrow_phase,
            &self.bodies,
            &self.colliders,
            &self.collider_entities,
            filter,
            |qp| cast_ray_all(qp, &self.collider_entities, origin, direction, max_distance, solid),
        );
        match res {
            Ok(hits) => hits,
            Err(e) => {
                efeengine_core::prelude::global_warn(&format!("Physics3D::cast_ray_all ignored invalid input: {e}"));
                Vec::new()
            }
        }
    }

    /// Sweep a shape along `direction` up to `max_distance` and return the nearest hit.
    pub fn cast_shape(
        &self,
        shape: &ColliderShape3D,
        position: Vec3,
        rotation: Quat,
        direction: Vec3,
        max_distance: f32,
        target_distance: f32,
        stop_at_penetration: bool,
        filter: &QueryFilter3D,
    ) -> Result<Option<ShapeCastHit3D>, Physics3DError> {
        with_query_pipeline(&self.broad_phase, &self.narrow_phase, &self.bodies, &self.colliders, &self.collider_entities, filter, |qp| {
            cast_shape(
                qp,
                &self.colliders,
                &self.collider_entities,
                shape,
                position,
                rotation,
                direction,
                max_distance,
                target_distance,
                stop_at_penetration,
            )
        })
    }

    /// Sweep a +Y-aligned capsule along `direction` up to `max_distance` and return the nearest hit.
    pub fn cast_capsule(
        &self,
        half_height: f32,
        radius: f32,
        position: Vec3,
        rotation: Quat,
        direction: Vec3,
        max_distance: f32,
        filter: &QueryFilter3D,
    ) -> Result<Option<ShapeCastHit3D>, Physics3DError> {
        self.cast_shape(&ColliderShape3D::Capsule { half_height, radius }, position, rotation, direction, max_distance, 0.0, true, filter)
    }

    /// Return all matching collider entities overlapping `shape` at `(position, rotation)`.
    pub fn intersect_shape(
        &self,
        shape: &ColliderShape3D,
        position: Vec3,
        rotation: Quat,
        filter: &QueryFilter3D,
    ) -> Result<Vec<Entity>, Physics3DError> {
        with_query_pipeline(&self.broad_phase, &self.narrow_phase, &self.bodies, &self.colliders, &self.collider_entities, filter, |qp| {
            intersect_shape(qp, &self.collider_entities, shape, position, rotation)
        })
    }

    /// Return all matching collider entities containing `point`. Invalid points warn and return empty.
    pub fn intersect_point(&self, point: Vec3, filter: &QueryFilter3D) -> Vec<Entity> {
        let res = with_query_pipeline(
            &self.broad_phase,
            &self.narrow_phase,
            &self.bodies,
            &self.colliders,
            &self.collider_entities,
            filter,
            |qp| intersect_point(qp, &self.collider_entities, point),
        );
        match res {
            Ok(list) => list,
            Err(e) => {
                efeengine_core::prelude::global_warn(&format!("Physics3D::intersect_point ignored invalid input: {e}"));
                Vec::new()
            }
        }
    }

    /// Project `point` onto the nearest matching collider surface within `max_distance`.
    pub fn project_point(&self, point: Vec3, max_distance: f32, solid: bool, filter: &QueryFilter3D) -> Option<PointProjection3D> {
        let res = with_query_pipeline(
            &self.broad_phase,
            &self.narrow_phase,
            &self.bodies,
            &self.colliders,
            &self.collider_entities,
            filter,
            |qp| project_point(qp, &self.collider_entities, point, max_distance, solid),
        );
        match res {
            Ok(proj) => proj,
            Err(e) => {
                efeengine_core::prelude::global_warn(&format!("Physics3D::project_point ignored invalid input: {e}"));
                None
            }
        }
    }

    // ---- Character controller ----

    /// Pure character move-and-slide check: does not mutate the physics world, so servers and
    /// predicting clients can call it with identical inputs and get identical results.
    pub fn move_character_pure(
        &self,
        controller: &CharacterController3D,
        position: Vec3,
        desired_translation: Vec3,
        dt: f32,
        filter: &QueryFilter3D,
    ) -> Result<CharacterMoveResult, Physics3DError> {
        controller
            .move_internal(
                &self.broad_phase,
                &self.narrow_phase,
                &self.bodies,
                &self.colliders,
                &self.collider_entities,
                position,
                desired_translation,
                dt,
                filter,
            )
            .map(|(res, _, _, _)| res)
    }

    /// Move a character controller and, when `controller.push_dynamic_bodies` is enabled, apply
    /// pushing impulses to dynamic rigid bodies it hits.
    pub fn move_character(
        &mut self,
        controller: &CharacterController3D,
        position: Vec3,
        desired_translation: Vec3,
        dt: f32,
        filter: &QueryFilter3D,
    ) -> Result<CharacterMoveResult, Physics3DError> {
        let (result, raw_collisions, rapier_ctrl, shape) = controller.move_internal(
            &self.broad_phase,
            &self.narrow_phase,
            &self.bodies,
            &self.colliders,
            &self.collider_entities,
            position,
            desired_translation,
            dt,
            filter,
        )?;
        if controller.push_dynamic_bodies && !raw_collisions.is_empty() {
            let solid_filter = QueryFilter3D { include_sensors: false, ..filter.clone() };
            let entities = &self.collider_entities;
            let pred = |handle: ColliderHandle, _col: &rapier3d::geometry::Collider| solid_filter.matches_entity(handle, entities);
            let qfilter = solid_filter.to_rapier(&pred);
            let mut qp = self.broad_phase.as_query_pipeline_mut(
                self.narrow_phase.query_dispatcher(),
                &mut self.bodies,
                &mut self.colliders,
                qfilter,
            );
            rapier_ctrl.solve_character_collision_impulses(dt, &mut qp, shape.as_ref(), controller.mass, &raw_collisions);
        }
        Ok(result)
    }

    /// Headroom check: returns whether `controller` can stand at `standing_total_height` with feet
    /// kept at their current position.
    pub fn can_character_stand(
        &self,
        controller: &CharacterController3D,
        position: Vec3,
        standing_total_height: f32,
        filter: &QueryFilter3D,
    ) -> Result<bool, Physics3DError> {
        controller.can_stand_internal(
            &self.broad_phase,
            &self.narrow_phase,
            &self.bodies,
            &self.colliders,
            &self.collider_entities,
            position,
            standing_total_height,
            filter,
        )
    }

    /// Resize `controller` to `new_total_height` (crouch or stand), keeping feet planted.
    /// Returns `Ok(Some(new_center))` on success, or `Ok(None)` if headroom blocks standing up.
    pub fn try_resize_character(
        &self,
        controller: &mut CharacterController3D,
        position: Vec3,
        new_total_height: f32,
        filter: &QueryFilter3D,
    ) -> Result<Option<Vec3>, Physics3DError> {
        controller.try_resize_internal(
            &self.broad_phase,
            &self.narrow_phase,
            &self.bodies,
            &self.colliders,
            &self.collider_entities,
            position,
            new_total_height,
            filter,
        )
    }

    // ---- Advanced raw Rapier accessors (follow rapier3d 0.36.1) ----

    /// Raw Rapier rigid-body handle for an entity, if synced. Follows `rapier3d` `0.36.1`.
    pub fn body_handle(&self, entity: Entity) -> Option<RigidBodyHandle> {
        self.body_records.get(&entity).map(|r| r.handle)
    }

    /// Raw Rapier collider handle for an entity, if synced. Follows `rapier3d` `0.36.1`.
    pub fn collider_handle(&self, entity: Entity) -> Option<ColliderHandle> {
        self.collider_records.get(&entity).map(|r| r.handle)
    }

    /// Read access to Rapier's `RigidBodySet`. Follows `rapier3d` `0.36.1`.
    pub fn bodies(&self) -> &RigidBodySet {
        &self.bodies
    }

    /// Write access to Rapier's `RigidBodySet`. Follows `rapier3d` `0.36.1`.
    pub fn bodies_mut(&mut self) -> &mut RigidBodySet {
        &mut self.bodies
    }

    /// Read access to Rapier's `ColliderSet`. Follows `rapier3d` `0.36.1`.
    pub fn colliders(&self) -> &ColliderSet {
        &self.colliders
    }

    /// Write access to Rapier's `ColliderSet`. Follows `rapier3d` `0.36.1`.
    pub fn colliders_mut(&mut self) -> &mut ColliderSet {
        &mut self.colliders
    }

    /// Read access to Rapier's `ImpulseJointSet`. Follows `rapier3d` `0.36.1`.
    pub fn impulse_joints(&self) -> &ImpulseJointSet {
        &self.impulse_joints
    }

    /// Write access to Rapier's `ImpulseJointSet`. Follows `rapier3d` `0.36.1`.
    pub fn impulse_joints_mut(&mut self) -> &mut ImpulseJointSet {
        &mut self.impulse_joints
    }

    /// Read access to Rapier's `MultibodyJointSet`. Follows `rapier3d` `0.36.1`.
    pub fn multibody_joints(&self) -> &MultibodyJointSet {
        &self.multibody_joints
    }

    /// Write access to Rapier's `MultibodyJointSet`. Follows `rapier3d` `0.36.1`.
    pub fn multibody_joints_mut(&mut self) -> &mut MultibodyJointSet {
        &mut self.multibody_joints
    }

    /// Read access to Rapier's `IslandManager`. Follows `rapier3d` `0.36.1`.
    pub fn islands(&self) -> &IslandManager {
        &self.islands
    }

    /// Read access to Rapier's `BroadPhaseBvh`. Follows `rapier3d` `0.36.1`.
    pub fn broad_phase(&self) -> &BroadPhaseBvh {
        &self.broad_phase
    }

    /// Read access to Rapier's `NarrowPhase`. Follows `rapier3d` `0.36.1`.
    pub fn narrow_phase(&self) -> &NarrowPhase {
        &self.narrow_phase
    }

    /// Read access to Rapier's `IntegrationParameters`. Follows `rapier3d` `0.36.1`.
    pub fn integration_parameters(&self) -> &IntegrationParameters {
        &self.integration_parameters
    }

    /// Write access to Rapier's `IntegrationParameters`. Follows `rapier3d` `0.36.1`.
    pub fn integration_parameters_mut(&mut self) -> &mut IntegrationParameters {
        &mut self.integration_parameters
    }
}

impl CharacterController3D {
    /// Pure move-and-slide method callable identically on servers and predicting clients.
    ///
    /// Takes an immutable `&Physics3D` reference, so it never mutates the physics world: identical
    /// inputs always yield identical results. To also push dynamic rigid bodies, call
    /// [`Physics3D::move_character`] instead.
    pub fn move_pure(
        &self,
        physics: &Physics3D,
        position: Vec3,
        desired_translation: Vec3,
        dt: f32,
        filter: &QueryFilter3D,
    ) -> Result<CharacterMoveResult, Physics3DError> {
        physics.move_character_pure(self, position, desired_translation, dt, filter)
    }

    /// Headroom check: returns `Ok(true)` if the capsule can expand to `standing_total_height`
    /// while keeping its feet planted at their current height.
    pub fn can_stand(
        &self,
        physics: &Physics3D,
        position: Vec3,
        standing_total_height: f32,
        filter: &QueryFilter3D,
    ) -> Result<bool, Physics3DError> {
        physics.can_character_stand(self, position, standing_total_height, filter)
    }

    /// Resize for crouching or standing, keeping the feet planted. Returns `Ok(None)` if standing
    /// is blocked by overhead geometry.
    pub fn try_resize(
        &mut self,
        physics: &Physics3D,
        position: Vec3,
        new_total_height: f32,
        filter: &QueryFilter3D,
    ) -> Result<Option<Vec3>, Physics3DError> {
        physics.try_resize_character(self, position, new_total_height, filter)
    }
}

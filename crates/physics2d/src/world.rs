//! The [`Physics2D`] resource: Rapier world state, configuration, queries, character movement,
//! and raw Rapier set accessors.

use std::collections::{HashMap, HashSet};

use efeengine_core::hecs::Entity;
use efeengine_core::math::Vec2;
use rapier2d::dynamics::{
    CCDSolver, ImpulseJointSet, IntegrationParameters, IslandManager, MultibodyJointSet, RigidBodyHandle, RigidBodySet, SoftBodySet,
};
use rapier2d::geometry::{BroadPhaseBvh, ColliderHandle, ColliderSet, NarrowPhase};
use rapier2d::pipeline::PhysicsPipeline;

use crate::character::{CharacterController2D, CharacterMoveResult2D};
use crate::components::{Collider2D, ColliderShape2D};
use crate::convert::{pose_to_rapier, validate_angle, validate_finite, validate_vec2, vec2_from_rapier, vec2_to_rapier};
use crate::error::Physics2DError;
use crate::events::{ColliderEntityMap, CollisionEvent2D, EventCollector, OneWayHooks, SensorEvent2D};
use crate::hierarchy::LocalHierarchy;
use crate::query::{
    PointProjection2D, QueryFilter2D, RayHit2D, ShapeCastHit2D, cast_ray, cast_ray_all, cast_shape, intersect_point, intersect_shape,
    project_point, with_query_pipeline,
};
use crate::records::{BodyRecord, ColliderRecord, EntityTable, SyncScratch};
use crate::warnings::PhysicsWarnings;

/// Default world-units-per-metre scale (`32.0` px/m), suited to 2D games with 16–100 px objects.
pub const DEFAULT_LENGTH_UNIT: f32 = 32.0;

/// World-level configuration passed to [`Physics2DPlugin`](crate::Physics2DPlugin) or [`Physics2D::new`].
///
/// 2D games in `efeengine` typically use pixels or world units (sprites of size 16–100, speed
/// ~120 units/s). [`length_unit`](Self::length_unit) tells Rapier how many world units represent
/// one metre, scaling solver tolerances, default gravity, and collider density (`density = 1.0`
/// makes a `length_unit x length_unit` square weigh `1 kg`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Physics2DConfig {
    /// Constant world gravity acceleration (world units/s^2).
    /// Defaults to `(0.0, -9.81 * DEFAULT_LENGTH_UNIT)` (`(0.0, -313.92)`).
    /// Use [`Vec2::ZERO`] (or [`Self::top_down`]) for top-down games.
    pub gravity: Vec2,
    /// Number of world units (pixels) that correspond to 1 metre in Rapier (must be finite and `> 0`).
    /// Defaults to [`DEFAULT_LENGTH_UNIT`] (`32.0`). Set to `1.0` for metre-scale games.
    pub length_unit: f32,
}

impl Default for Physics2DConfig {
    fn default() -> Self {
        Self::pixels(DEFAULT_LENGTH_UNIT)
    }
}

impl Physics2DConfig {
    /// Pixel-scale configuration with `pixels_per_meter` units per metre and Earth gravity
    /// `(0.0, -9.81 * pixels_per_meter)`.
    pub fn pixels(pixels_per_meter: f32) -> Self {
        let lu = if pixels_per_meter.is_finite() && pixels_per_meter > 0.0 { pixels_per_meter } else { DEFAULT_LENGTH_UNIT };
        Self { gravity: Vec2::new(0.0, -9.81 * lu), length_unit: lu }
    }

    /// Metre-scale configuration (`length_unit = 1.0`, gravity `(0.0, -9.81)`).
    pub fn meters() -> Self {
        Self { gravity: Vec2::new(0.0, -9.81), length_unit: 1.0 }
    }

    /// Zero-gravity configuration for top-down 2D games (default pixel scale).
    pub fn top_down() -> Self {
        Self { gravity: Vec2::ZERO, length_unit: DEFAULT_LENGTH_UNIT }
    }

    /// Override world gravity (world units/s^2).
    pub fn with_gravity(mut self, gravity: Vec2) -> Self {
        self.gravity = gravity;
        self
    }

    /// Override `length_unit` (world units per metre).
    pub fn with_length_unit(mut self, length_unit: f32) -> Self {
        self.length_unit = length_unit;
        self
    }
}

/// 2D physics world resource backed by `rapier2d` `0.36.1`.
///
/// The raw Rapier accessors ([`bodies`](Self::bodies), [`colliders`](Self::colliders), etc.)
/// follow `rapier2d`'s version (`0.36.1`) and are intended for advanced use such as joints or
/// custom forces. All other methods use only `efeengine_core`'s math and ECS types.
pub struct Physics2D {
    pub(crate) gravity: Vec2,
    pub(crate) length_unit: f32,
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
    pub(crate) collider_entities: ColliderEntityMap,
    pub(crate) one_way_colliders: HashSet<ColliderHandle>,
    pub(crate) last_collisions: Vec<CollisionEvent2D>,
    pub(crate) last_sensors: Vec<SensorEvent2D>,
    pub(crate) warnings: PhysicsWarnings,
    pub(crate) sync_gen: u64,
    pub(crate) has_parented_bodies: bool,
    pub(crate) teleported_bodies: HashSet<Entity>,
    pub(crate) quarantined_bodies: HashSet<RigidBodyHandle>,
    pub(crate) quarantined_colliders: HashSet<ColliderHandle>,
    /// Pre-`velocity_system` poses saved at `FixedUpdate` (`order::PHYSICS - 2`) to prevent
    /// double movement on entities carrying both `Velocity` and `RigidBody2D`.
    pub(crate) pre_velocity_poses: Vec<(Entity, Vec2, f32)>,
    /// Velocities copied from core's `Velocity` component onto `KinematicVelocityBased` bodies.
    pub(crate) velocity_driven_kinematics: Vec<(Entity, Vec2, f32)>,
    pub(crate) hier: LocalHierarchy,
    pub(crate) scratch: SyncScratch,
    #[cfg(feature = "debug-draw")]
    pub(crate) debug_pipeline: rapier2d::pipeline::DebugRenderPipeline,
}

impl Default for Physics2D {
    fn default() -> Self {
        Self::new(Physics2DConfig::default())
    }
}

impl Physics2D {
    /// Create an empty 2D physics world with the given configuration.
    pub fn new(config: Physics2DConfig) -> Self {
        let length_unit = if config.length_unit.is_finite() && config.length_unit > 0.0 {
            config.length_unit
        } else {
            efeengine_core::prelude::global_warn("Physics2DConfig.length_unit must be finite and > 0; defaulting to 32.0");
            DEFAULT_LENGTH_UNIT
        };
        let gravity = if config.gravity.is_finite() {
            config.gravity
        } else {
            efeengine_core::prelude::global_warn("Physics2DConfig.gravity is non-finite; defaulting to (0, -9.81 * length_unit)");
            Vec2::new(0.0, -9.81 * length_unit)
        };
        let integration_parameters = IntegrationParameters { length_unit, ..IntegrationParameters::default() };
        Self {
            gravity,
            length_unit,
            pipeline: PhysicsPipeline::new(),
            integration_parameters,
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
            one_way_colliders: HashSet::new(),
            last_collisions: Vec::new(),
            last_sensors: Vec::new(),
            warnings: PhysicsWarnings::default(),
            sync_gen: 0,
            has_parented_bodies: false,
            teleported_bodies: HashSet::new(),
            quarantined_bodies: HashSet::new(),
            quarantined_colliders: HashSet::new(),
            pre_velocity_poses: Vec::new(),
            velocity_driven_kinematics: Vec::new(),
            hier: LocalHierarchy::default(),
            scratch: SyncScratch::default(),
            #[cfg(feature = "debug-draw")]
            debug_pipeline: rapier2d::pipeline::DebugRenderPipeline::default(),
        }
    }

    /// World units (pixels) per metre used by this physics world.
    pub fn length_unit(&self) -> f32 {
        self.length_unit
    }

    /// Current gravity acceleration vector (world units/s^2).
    pub fn gravity(&self) -> Vec2 {
        self.gravity
    }

    /// Set gravity acceleration vector (world units/s^2). Wakes sleeping dynamic bodies when changed.
    pub fn set_gravity(&mut self, gravity: Vec2) -> Result<(), Physics2DError> {
        let g = validate_vec2(gravity, "gravity")?;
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
    pub fn last_collision_events(&self) -> &[CollisionEvent2D] {
        &self.last_collisions
    }

    /// Sensor events produced by the single most recent [`step_raw`](Self::step_raw) call.
    pub fn last_sensor_events(&self) -> &[SensorEvent2D] {
        &self.last_sensors
    }

    pub(crate) fn clear_last_events(&mut self) {
        self.last_collisions.clear();
        self.last_sensors.clear();
    }

    /// Advance the Rapier simulation by `dt` seconds without running ECS sync.
    pub fn step_raw(&mut self, dt: f32) -> (Vec<CollisionEvent2D>, Vec<SensorEvent2D>) {
        if !dt.is_finite() || dt <= 0.0 {
            self.clear_last_events();
            efeengine_core::prelude::global_warn("Physics2D::step_raw called with non-positive or non-finite dt; skipping step");
            return (Vec::new(), Vec::new());
        }
        self.integration_parameters.dt = dt;
        let collector = EventCollector::new(&self.collider_entities);
        let hooks_store = OneWayHooks { one_way: &self.one_way_colliders };
        let hooks: &dyn rapier2d::pipeline::PhysicsHooks = if self.one_way_colliders.is_empty() { &() } else { &hooks_store };
        self.pipeline.step(
            vec2_to_rapier(self.gravity),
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
            hooks,
            &collector,
        );
        let (collisions, sensors) = collector.into_events();
        if !self.pipeline.quarantine().is_empty() {
            for &h in self.pipeline.quarantine().bodies() {
                if self.quarantined_bodies.insert(h) {
                    efeengine_core::prelude::global_warn(
                        "Physics2D quarantined a rigid body after non-finite simulation state; it stays disabled until moved, changed, or repaired",
                    );
                }
            }
            for &h in self.pipeline.quarantine().colliders() {
                if self.quarantined_colliders.insert(h) {
                    efeengine_core::prelude::global_warn(
                        "Physics2D quarantined a collider after non-finite simulation state; it stays disabled until moved, reparented, or reshaped",
                    );
                }
            }
            // Same rapier 0.36.1 solver workaround as physics3d: clear non-finite velocities left
            // on `KinematicPositionBased` bodies sharing an island with an exploding body.
            let mut poisoned_kinematics = Vec::new();
            for h in self.islands.active_bodies() {
                if let Some(rb) = self.bodies.get(h)
                    && rb.body_type() == rapier2d::dynamics::RigidBodyType::KinematicPositionBased
                    && (!rb.linvel().is_finite() || !rb.angvel().is_finite())
                {
                    poisoned_kinematics.push(h);
                }
            }
            for h in poisoned_kinematics {
                if let Some(rb) = self.bodies.get_mut(h) {
                    rb.set_body_type(rapier2d::dynamics::RigidBodyType::Fixed, false);
                    rb.set_body_type(rapier2d::dynamics::RigidBodyType::KinematicPositionBased, false);
                }
            }
        }
        self.collider_entities.retain(|h, entry| match self.colliders.get(*h) {
            Some(co) => {
                entry.2 = co.is_sensor();
                true
            }
            None => false,
        });
        self.one_way_colliders.retain(|h| self.colliders.contains(*h));
        self.last_collisions.clone_from(&collisions);
        self.last_sensors.clone_from(&sensors);
        (collisions, sensors)
    }

    // ---- Body helpers (engine math types only) ----

    /// Linear velocity (world units/s) of a rigid body entity, if synced.
    pub fn linear_velocity(&self, entity: Entity) -> Option<Vec2> {
        let rec = self.body_records.get(&entity)?;
        self.bodies.get(rec.handle).map(|rb| vec2_from_rapier(rb.linvel()))
    }

    /// Set the linear velocity (world units/s) of a rigid body entity.
    pub fn set_linear_velocity(&mut self, entity: Entity, velocity: Vec2) -> Result<(), Physics2DError> {
        let v = validate_vec2(velocity, "linear_velocity")?;
        let handle = self.body_records.get(&entity).map(|r| r.handle).ok_or(Physics2DError::MissingBody(entity))?;
        let rb = self.bodies.get_mut(handle).ok_or(Physics2DError::MissingBody(entity))?;
        rb.set_linvel(vec2_to_rapier(v), true);
        Ok(())
    }

    /// Angular velocity (radians/s, CCW) of a rigid body entity, if synced.
    pub fn angular_velocity(&self, entity: Entity) -> Option<f32> {
        let rec = self.body_records.get(&entity)?;
        self.bodies.get(rec.handle).map(|rb| rb.angvel())
    }

    /// Set the angular velocity (radians/s, CCW) of a rigid body entity.
    pub fn set_angular_velocity(&mut self, entity: Entity, velocity: f32) -> Result<(), Physics2DError> {
        let v = validate_finite(velocity, "angular_velocity")?;
        let handle = self.body_records.get(&entity).map(|r| r.handle).ok_or(Physics2DError::MissingBody(entity))?;
        let rb = self.bodies.get_mut(handle).ok_or(Physics2DError::MissingBody(entity))?;
        rb.set_angvel(v, true);
        Ok(())
    }

    /// Apply an instantaneous linear impulse (`kg * world_units / s`) to a rigid body entity.
    pub fn apply_impulse(&mut self, entity: Entity, impulse: Vec2) -> Result<(), Physics2DError> {
        let j = validate_vec2(impulse, "impulse")?;
        let handle = self.body_records.get(&entity).map(|r| r.handle).ok_or(Physics2DError::MissingBody(entity))?;
        let rb = self.bodies.get_mut(handle).ok_or(Physics2DError::MissingBody(entity))?;
        rb.apply_impulse(vec2_to_rapier(j), true);
        Ok(())
    }

    /// Apply an instantaneous angular impulse (`kg * world_units^2 / s`) to a rigid body entity.
    pub fn apply_torque_impulse(&mut self, entity: Entity, impulse: f32) -> Result<(), Physics2DError> {
        let j = validate_finite(impulse, "torque_impulse")?;
        let handle = self.body_records.get(&entity).map(|r| r.handle).ok_or(Physics2DError::MissingBody(entity))?;
        let rb = self.bodies.get_mut(handle).ok_or(Physics2DError::MissingBody(entity))?;
        rb.apply_torque_impulse(j, true);
        Ok(())
    }

    /// Teleport a rigid body entity directly inside Rapier to a world-space pose and immediately
    /// update its attached colliders' broad-phase AABBs. Clears `PreviousTransform::valid` at
    /// writeback so interpolation snaps cleanly.
    pub fn set_body_position(&mut self, entity: Entity, position: Vec2, rotation: f32, wake_up: bool) -> Result<(), Physics2DError> {
        let pos = validate_vec2(position, "body.position")?;
        let rot = validate_angle(rotation)?;
        let handle = self.body_records.get(&entity).map(|r| r.handle).ok_or(Physics2DError::MissingBody(entity))?;
        let pose = pose_to_rapier(pos, rot);
        let revive = self.quarantined_bodies.remove(&handle);
        let attached = {
            let rb = self.bodies.get_mut(handle).ok_or(Physics2DError::MissingBody(entity))?;
            if revive && !rb.is_enabled() {
                rb.set_enabled(true);
            }
            rb.set_position(pose, wake_up);
            rb.colliders().to_vec()
        };
        for ch in attached {
            if let Some(co) = self.colliders.get_mut(ch) {
                let rel = co.position_wrt_parent().copied().unwrap_or(rapier2d::math::Pose::IDENTITY);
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
    pub fn set_next_kinematic_position(&mut self, entity: Entity, position: Vec2, rotation: f32) -> Result<(), Physics2DError> {
        let pos = validate_vec2(position, "kinematic.position")?;
        let rot = validate_angle(rotation)?;
        let handle = self.body_records.get(&entity).map(|r| r.handle).ok_or(Physics2DError::MissingBody(entity))?;
        let revive = self.quarantined_bodies.remove(&handle);
        let is_kinematic_pos = {
            let rb = self.bodies.get_mut(handle).ok_or(Physics2DError::MissingBody(entity))?;
            if revive && !rb.is_enabled() {
                rb.set_enabled(true);
            }
            rb.set_next_kinematic_position(pose_to_rapier(pos, rot));
            rb.body_type() == rapier2d::dynamics::RigidBodyType::KinematicPositionBased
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
    pub fn cast_ray(&self, origin: Vec2, direction: Vec2, max_distance: f32, solid: bool, filter: &QueryFilter2D) -> Option<RayHit2D> {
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
                efeengine_core::prelude::global_warn(&format!("Physics2D::cast_ray ignored invalid input: {e}"));
                None
            }
        }
    }

    /// Cast a ray and return all matching hits within `max_distance`, sorted by ascending distance.
    pub fn cast_ray_all(&self, origin: Vec2, direction: Vec2, max_distance: f32, solid: bool, filter: &QueryFilter2D) -> Vec<RayHit2D> {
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
                efeengine_core::prelude::global_warn(&format!("Physics2D::cast_ray_all ignored invalid input: {e}"));
                Vec::new()
            }
        }
    }

    /// Sweep a shape along `direction` up to `max_distance` and return the nearest hit.
    #[allow(clippy::too_many_arguments)]
    pub fn cast_shape(
        &self,
        shape: &ColliderShape2D,
        position: Vec2,
        rotation: f32,
        direction: Vec2,
        max_distance: f32,
        target_distance: f32,
        stop_at_penetration: bool,
        filter: &QueryFilter2D,
    ) -> Result<Option<ShapeCastHit2D>, Physics2DError> {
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
    #[allow(clippy::too_many_arguments)]
    pub fn cast_capsule(
        &self,
        half_height: f32,
        radius: f32,
        position: Vec2,
        rotation: f32,
        direction: Vec2,
        max_distance: f32,
        filter: &QueryFilter2D,
    ) -> Result<Option<ShapeCastHit2D>, Physics2DError> {
        self.cast_shape(&ColliderShape2D::Capsule { half_height, radius }, position, rotation, direction, max_distance, 0.0, true, filter)
    }

    /// Return all matching collider entities overlapping `shape` at `(position, rotation)`.
    pub fn intersect_shape(
        &self,
        shape: &ColliderShape2D,
        position: Vec2,
        rotation: f32,
        filter: &QueryFilter2D,
    ) -> Result<Vec<Entity>, Physics2DError> {
        with_query_pipeline(&self.broad_phase, &self.narrow_phase, &self.bodies, &self.colliders, &self.collider_entities, filter, |qp| {
            intersect_shape(qp, &self.collider_entities, shape, position, rotation)
        })
    }

    /// Return all matching collider entities containing `point`. Invalid points warn and return empty.
    pub fn intersect_point(&self, point: Vec2, filter: &QueryFilter2D) -> Vec<Entity> {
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
                efeengine_core::prelude::global_warn(&format!("Physics2D::intersect_point ignored invalid input: {e}"));
                Vec::new()
            }
        }
    }

    /// Project `point` onto the nearest matching collider surface within `max_distance`.
    pub fn project_point(&self, point: Vec2, max_distance: f32, solid: bool, filter: &QueryFilter2D) -> Option<PointProjection2D> {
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
                efeengine_core::prelude::global_warn(&format!("Physics2D::project_point ignored invalid input: {e}"));
                None
            }
        }
    }

    // ---- Character controller ----

    /// Pure character move-and-slide check: does not mutate the physics world.
    pub fn move_character_pure(
        &self,
        controller: &CharacterController2D,
        position: Vec2,
        desired_translation: Vec2,
        dt: f32,
        filter: &QueryFilter2D,
    ) -> Result<CharacterMoveResult2D, Physics2DError> {
        controller
            .move_internal(
                &self.broad_phase,
                &self.narrow_phase,
                &self.bodies,
                &self.colliders,
                &self.collider_entities,
                &self.one_way_colliders,
                self.length_unit,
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
        controller: &CharacterController2D,
        position: Vec2,
        desired_translation: Vec2,
        dt: f32,
        filter: &QueryFilter2D,
    ) -> Result<CharacterMoveResult2D, Physics2DError> {
        let (result, raw_collisions, rapier_ctrl, shape) = controller.move_internal(
            &self.broad_phase,
            &self.narrow_phase,
            &self.bodies,
            &self.colliders,
            &self.collider_entities,
            &self.one_way_colliders,
            self.length_unit,
            position,
            desired_translation,
            dt,
            filter,
        )?;
        if controller.push_dynamic_bodies && !raw_collisions.is_empty() {
            let solid_filter = QueryFilter2D { include_sensors: false, ..filter.clone() };
            let entities = &self.collider_entities;
            let pred = |handle: ColliderHandle, _col: &rapier2d::geometry::Collider| solid_filter.matches_entity(handle, entities);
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

    /// Headroom check: returns whether `controller` can stand at `standing_total_height`.
    pub fn can_character_stand(
        &self,
        controller: &CharacterController2D,
        position: Vec2,
        standing_total_height: f32,
        filter: &QueryFilter2D,
    ) -> Result<bool, Physics2DError> {
        controller.can_stand_internal(
            &self.broad_phase,
            &self.narrow_phase,
            &self.bodies,
            &self.colliders,
            &self.collider_entities,
            &self.one_way_colliders,
            self.length_unit,
            position,
            standing_total_height,
            filter,
        )
    }

    /// Resize `controller` to `new_total_height` (crouch or stand), keeping feet planted.
    pub fn try_resize_character(
        &self,
        controller: &mut CharacterController2D,
        position: Vec2,
        new_total_height: f32,
        filter: &QueryFilter2D,
    ) -> Result<Option<Vec2>, Physics2DError> {
        controller.try_resize_internal(
            &self.broad_phase,
            &self.narrow_phase,
            &self.bodies,
            &self.colliders,
            &self.collider_entities,
            &self.one_way_colliders,
            self.length_unit,
            position,
            new_total_height,
            filter,
        )
    }

    /// Insert a standalone static (`Fixed`) collider directly into this physics world without
    /// running ECS synchronization, preserving `length_unit` scaling, collision groups, and
    /// one-way platform hooks.
    ///
    /// Intended for immutable static query worlds (such as client-side character prediction)
    /// built once per geometry epoch in deterministic collider-id order.
    pub fn insert_static_collider(
        &mut self,
        entity: Entity,
        collider: &Collider2D,
        position: Vec2,
        rotation: f32,
        scale: Vec2,
    ) -> Result<ColliderHandle, Physics2DError> {
        let pos = validate_vec2(position, "static_collider.position")?;
        let rot = validate_angle(rotation)?;
        let pose = pose_to_rapier(pos, rot);
        let mut built = crate::sync_colliders::build_collider(collider, scale, pose, self.length_unit)?;
        built.user_data = u128::from(efeengine_core::ecs::entity_to_bits(entity));
        let handle = self.colliders.insert(built);
        if let Some(co) = self.colliders.get(handle) {
            let aabb = co.compute_aabb();
            self.broad_phase.set_aabb(&self.integration_parameters, handle, aabb);
        }
        if collider.one_way {
            self.one_way_colliders.insert(handle);
        }
        self.collider_entities.insert(handle, (entity, None, collider.sensor));
        Ok(handle)
    }

    // ---- Advanced raw Rapier accessors (follow rapier2d 0.36.1) ----

    /// Raw Rapier rigid-body handle for an entity, if synced.
    pub fn body_handle(&self, entity: Entity) -> Option<RigidBodyHandle> {
        self.body_records.get(&entity).map(|r| r.handle)
    }

    /// Raw Rapier collider handle for an entity, if synced.
    pub fn collider_handle(&self, entity: Entity) -> Option<ColliderHandle> {
        self.collider_records.get(&entity).map(|r| r.handle)
    }

    /// Read access to Rapier's `RigidBodySet`.
    pub fn bodies(&self) -> &RigidBodySet {
        &self.bodies
    }

    /// Write access to Rapier's `RigidBodySet`.
    pub fn bodies_mut(&mut self) -> &mut RigidBodySet {
        &mut self.bodies
    }

    /// Read access to Rapier's `ColliderSet`.
    pub fn colliders(&self) -> &ColliderSet {
        &self.colliders
    }

    /// Write access to Rapier's `ColliderSet`.
    pub fn colliders_mut(&mut self) -> &mut ColliderSet {
        &mut self.colliders
    }

    /// Read access to Rapier's `ImpulseJointSet`.
    pub fn impulse_joints(&self) -> &ImpulseJointSet {
        &self.impulse_joints
    }

    /// Write access to Rapier's `ImpulseJointSet`.
    pub fn impulse_joints_mut(&mut self) -> &mut ImpulseJointSet {
        &mut self.impulse_joints
    }

    /// Read access to Rapier's `MultibodyJointSet`.
    pub fn multibody_joints(&self) -> &MultibodyJointSet {
        &self.multibody_joints
    }

    /// Write access to Rapier's `MultibodyJointSet`.
    pub fn multibody_joints_mut(&mut self) -> &mut MultibodyJointSet {
        &mut self.multibody_joints
    }

    /// Read access to Rapier's `IslandManager`.
    pub fn islands(&self) -> &IslandManager {
        &self.islands
    }

    /// Read access to Rapier's `BroadPhaseBvh`.
    pub fn broad_phase(&self) -> &BroadPhaseBvh {
        &self.broad_phase
    }

    /// Read access to Rapier's `NarrowPhase`.
    pub fn narrow_phase(&self) -> &NarrowPhase {
        &self.narrow_phase
    }

    /// Read access to Rapier's `IntegrationParameters`.
    pub fn integration_parameters(&self) -> &IntegrationParameters {
        &self.integration_parameters
    }

    /// Write access to Rapier's `IntegrationParameters`.
    pub fn integration_parameters_mut(&mut self) -> &mut IntegrationParameters {
        &mut self.integration_parameters
    }
}

impl CharacterController2D {
    /// Pure move-and-slide method callable identically on servers and predicting clients.
    pub fn move_pure(
        &self,
        physics: &Physics2D,
        position: Vec2,
        desired_translation: Vec2,
        dt: f32,
        filter: &QueryFilter2D,
    ) -> Result<CharacterMoveResult2D, Physics2DError> {
        physics.move_character_pure(self, position, desired_translation, dt, filter)
    }

    /// Headroom check: returns `Ok(true)` if the capsule can expand to `standing_total_height`.
    pub fn can_stand(
        &self,
        physics: &Physics2D,
        position: Vec2,
        standing_total_height: f32,
        filter: &QueryFilter2D,
    ) -> Result<bool, Physics2DError> {
        physics.can_character_stand(self, position, standing_total_height, filter)
    }

    /// Resize for crouching or standing, keeping the feet planted.
    pub fn try_resize(
        &mut self,
        physics: &Physics2D,
        position: Vec2,
        new_total_height: f32,
        filter: &QueryFilter2D,
    ) -> Result<Option<Vec2>, Physics2DError> {
        physics.try_resize_character(self, position, new_total_height, filter)
    }
}

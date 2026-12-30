//! [`Physics3DPlugin`]: installs the [`Physics3D`] resource, registers components and events,
//! syncs before queries in `PreUpdate`, and steps in `FixedUpdate` at `order::PHYSICS`.

use efeengine_core::prelude::{Engine, Parent, Plugin, Stage, order};

use crate::components::{Collider3D, RigidBody3D};
use crate::contacts::Impact3D;
use crate::events::{CollisionEvent3D, SensorEvent3D};
use crate::forces::ConstantForce3D;
use crate::joint_components::{Joint3D, JointBroken3D};
use crate::sync::sync_world_system;
use crate::world::{Physics3D, Physics3DConfig};
use crate::writeback::write_back_transforms;

/// Registered name of the `PreUpdate` sync system.
pub const SYNC_SYSTEM: &str = "physics3d_sync";
/// Registered name of the `FixedUpdate` step system.
pub const STEP_SYSTEM: &str = "physics3d_step";
/// Registered name of the `FixedUpdate` system that switches force queuing to step scope (`i32::MIN`).
pub const FORCE_FIXED_BEGIN_SYSTEM: &str = "physics3d_force_fixed_begin";
/// Registered name of the `Update` system that clears frame forces and switches force queuing to frame scope (`i32::MIN`).
pub const FORCE_UPDATE_BEGIN_SYSTEM: &str = "physics3d_force_update_begin";
/// Registered name of the `PreUpdate` script op pump system (runs at `order::PHYSICS - 1`).
pub const SCRIPT_PUMP_SYSTEM: &str = "physics3d_script_pump";
/// Registered name of the `FixedUpdate` script character controller system (runs at `order::PHYSICS - 2`).
pub const CHARACTER_STEP_SYSTEM: &str = "physics3d_character_step";
/// Registered name of the `Update` system that lends `Physics3D` to scripts (`order::SCRIPTS - 1`).
pub const SCRIPT_BEGIN_SYSTEM: &str = "physics3d_script_begin";
/// Registered name of the `Update` system that returns `Physics3D` after scripts (`order::SCRIPTS + 1`).
pub const SCRIPT_END_SYSTEM: &str = "physics3d_script_end";

/// Plugin that adds 3D physics (backed by `rapier3d`) to an [`Engine`].
///
/// Registers:
/// - [`RigidBody3D`], [`Collider3D`], and `Parent` with change tracking;
/// - [`CollisionEvent3D`] and [`SensorEvent3D`] event queues;
/// - the [`Physics3D`] resource;
/// - [`SYNC_SYSTEM`] in `Stage::PreUpdate` at `order::PHYSICS` so queries in `Update` immediately
///   see newly spawned or changed colliders even on frames where no fixed step runs (and clears
///   `last_*_events` at the start of the frame so 0-step frames do not expose stale events);
/// - [`STEP_SYSTEM`] in `Stage::FixedUpdate` at `order::PHYSICS` to sync, step Rapier, write back
///   `Transform3D`, and emit collision/sensor events via `send_batch_now`.
///
/// On multi-step frames, `cx.events::<CollisionEvent3D>()` and `cx.events::<SensorEvent3D>()`
/// accumulate events from every fixed substep for `Update`/`PostUpdate` readers, whereas
/// [`Physics3D::last_collision_events`] and [`Physics3D::last_sensor_events`] reflect only the
/// most recent `step_raw` call (recommended for `FixedUpdate` readers ordered after
/// `order::PHYSICS`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Physics3DPlugin {
    /// Initial world configuration (gravity).
    pub config: Physics3DConfig,
}

impl Physics3DPlugin {
    /// Create a plugin with default settings (gravity `(0, -9.81, 0)`).
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a plugin with custom configuration.
    pub fn with_config(config: Physics3DConfig) -> Self {
        Self { config }
    }
}

impl Plugin for Physics3DPlugin {
    fn name(&self) -> &str {
        "efeengine-physics3d"
    }

    fn build(&self, engine: &mut Engine) {
        let _ = engine.register::<RigidBody3D>();
        let _ = engine.register::<Collider3D>();
        let _ = engine.register::<ConstantForce3D>();
        let _ = engine.register::<Joint3D>();
        engine.track_changes::<Parent>();
        engine.add_event::<CollisionEvent3D>();
        engine.add_event::<SensorEvent3D>();
        engine.add_event::<Impact3D>();
        engine.add_event::<JointBroken3D>();
        engine.insert_resource(Physics3D::new(self.config));

        let scripts = crate::scripting::register(engine);
        let emit_script_events = scripts.is_some();

        engine
            .add_system(Stage::PreUpdate, |cx| {
                if let Some(physics) = cx.resources.get_mut::<Physics3D>() {
                    physics.begin_pre_update_forces();
                }
            })
            .order(i32::MIN)
            .name("physics3d_force_pre_update");

        engine
            .add_system(Stage::FixedUpdate, |cx| {
                if let Some(physics) = cx.resources.get_mut::<Physics3D>() {
                    physics.begin_fixed_step_forces();
                }
            })
            .order(i32::MIN)
            .name(FORCE_FIXED_BEGIN_SYSTEM);

        engine
            .add_system(Stage::Update, |cx| {
                if let Some(physics) = cx.resources.get_mut::<Physics3D>() {
                    physics.begin_update_frame_forces();
                }
            })
            .order(i32::MIN)
            .name(FORCE_UPDATE_BEGIN_SYSTEM);

        engine
            .add_system(Stage::PreUpdate, |cx| {
                if let Some(physics) = cx.resources.get_mut::<Physics3D>() {
                    physics.clear_last_events();
                    sync_world_system(physics, cx.world);
                }
            })
            .order(order::PHYSICS)
            .name(SYNC_SYSTEM);

        engine
            .add_system(Stage::FixedUpdate, move |cx| {
                let dt = cx.time.fixed_delta();
                let emitted = if let Some(physics) = cx.resources.get_mut::<Physics3D>() {
                    sync_world_system(physics, cx.world);
                    let (collisions, sensors) = physics.step_raw(dt);
                    let impacts = if physics.last_impact_events().is_empty() { Vec::new() } else { physics.last_impact_events().to_vec() };
                    write_back_transforms(physics, cx.world);
                    let broken = physics.finalize_broken_joints(cx.world);
                    Some((collisions, sensors, impacts, broken))
                } else {
                    None
                };
                if let Some((collisions, sensors, impacts, broken)) = emitted {
                    if emit_script_events {
                        crate::scripting::emit_step_events(cx, &collisions, &sensors);
                        crate::scripting::emit_impact_events(cx, &impacts);
                        crate::scripting::emit_joint_broken_events(cx, &broken);
                    }
                    if !collisions.is_empty() {
                        cx.send_batch_now(collisions);
                    }
                    if !sensors.is_empty() {
                        cx.send_batch_now(sensors);
                    }
                    if !impacts.is_empty() {
                        cx.send_batch_now(impacts);
                    }
                    if !broken.is_empty() {
                        cx.send_batch_now(broken);
                    }
                }
            })
            .order(order::PHYSICS)
            .name(STEP_SYSTEM);

        if let Some(scripts) = scripts {
            let s = scripts.clone();
            engine
                .add_system(Stage::PreUpdate, move |cx| crate::scripting::pump(&s, cx))
                .order(order::PHYSICS - 1)
                .name(SCRIPT_PUMP_SYSTEM);

            let s = scripts.clone();
            engine
                .add_system(Stage::FixedUpdate, move |cx| crate::scripting::step_characters(&s, cx))
                .order(order::PHYSICS - 2)
                .name(CHARACTER_STEP_SYSTEM);

            let s = scripts.clone();
            engine
                .add_system(Stage::Update, move |cx| crate::scripting::begin_script_stage(&s, cx))
                .order(order::SCRIPTS - 1)
                .name(SCRIPT_BEGIN_SYSTEM);

            let s = scripts;
            engine
                .add_system(Stage::Update, move |cx| crate::scripting::end_script_stage(&s, cx))
                .order(order::SCRIPTS + 1)
                .name(SCRIPT_END_SYSTEM);
        }
    }
}

//! [`Physics2DPlugin`]: installs the [`Physics2D`] resource, registers components and events,
//! coordinates with core's `velocity_system`, syncs before queries in `PreUpdate`, steps in
//! `FixedUpdate` at `order::PHYSICS`, and interpolates [`PreviousTransform`] in `PostUpdate`.

use efeengine_core::prelude::{Engine, Parent, Plugin, Stage, order};

use crate::components::{Collider2D, RigidBody2D};
use crate::events::{CollisionEvent2D, SensorEvent2D};
use crate::sync::{apply_velocity_driven_kinematics, post_velocity_restore, pre_velocity_snapshot, sync_world_system};
use crate::world::{Physics2D, Physics2DConfig};
use crate::writeback::{capture_previous_transforms_2d, interpolate_previous_transforms_2d, write_back_transforms};

/// Registered name of the `PreUpdate` sync system.
pub const SYNC_SYSTEM: &str = "physics2d_sync";
/// Registered name of the `FixedUpdate` step system.
pub const STEP_SYSTEM: &str = "physics2d_step";
/// Registered name of the `FixedUpdate` `PreviousTransform` capture system (`order::INPUT`).
pub const CAPTURE_PREV_SYSTEM: &str = "physics2d_capture_previous";
/// Registered name of the `FixedUpdate` pre-velocity snapshot system (`order::PHYSICS - 2`).
pub const PRE_VELOCITY_SYSTEM: &str = "physics2d_pre_velocity";
/// Registered name of the `PostUpdate` interpolation system (`order::TRANSFORM + 1`).
pub const INTERPOLATE_SYSTEM: &str = "physics2d_interpolate";
/// Registered name of the `PreUpdate` script op pump system (`order::PHYSICS - 1`).
pub const SCRIPT_PUMP_SYSTEM: &str = "physics2d_script_pump";
/// Registered name of the `FixedUpdate` script character controller system (`order::PHYSICS - 3`).
pub const CHARACTER_STEP_SYSTEM: &str = "physics2d_character_step";
/// Registered name of the `Update` system that lends `Physics2D` to scripts (`order::SCRIPTS - 1`).
pub const SCRIPT_BEGIN_SYSTEM: &str = "physics2d_script_begin";
/// Registered name of the `Update` system that returns `Physics2D` after scripts (`order::SCRIPTS + 1`).
pub const SCRIPT_END_SYSTEM: &str = "physics2d_script_end";

/// Plugin that adds 2D physics (backed by `rapier2d`) to an [`Engine`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Physics2DPlugin {
    /// Initial world configuration (gravity and `length_unit`).
    pub config: Physics2DConfig,
}

impl Physics2DPlugin {
    /// Create a plugin with default pixel-scale settings (`length_unit = 32.0`, gravity `(0, -313.92)`).
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a plugin with custom configuration.
    pub fn with_config(config: Physics2DConfig) -> Self {
        Self { config }
    }
}

impl Plugin for Physics2DPlugin {
    fn name(&self) -> &str {
        "efeengine-physics2d"
    }

    fn build(&self, engine: &mut Engine) {
        let _ = engine.register::<RigidBody2D>();
        let _ = engine.register::<Collider2D>();
        engine.track_changes::<Parent>();
        engine.add_event::<CollisionEvent2D>();
        engine.add_event::<SensorEvent2D>();
        engine.insert_resource(Physics2D::new(self.config));

        let scripts = crate::scripting::register(engine);
        let emit_script_events = scripts.is_some();

        engine
            .add_system(Stage::PreUpdate, |cx| {
                if let Some(physics) = cx.resources.get_mut::<Physics2D>() {
                    physics.clear_last_events();
                    sync_world_system(physics, cx.world);
                }
            })
            .order(order::PHYSICS)
            .name(SYNC_SYSTEM);

        engine
            .add_system(Stage::FixedUpdate, |cx| {
                capture_previous_transforms_2d(cx.world);
            })
            .order(order::INPUT)
            .name(CAPTURE_PREV_SYSTEM);

        engine
            .add_system(Stage::FixedUpdate, |cx| {
                if let Some(physics) = cx.resources.get_mut::<Physics2D>() {
                    pre_velocity_snapshot(physics, cx.world);
                }
            })
            .order(order::PHYSICS - 2)
            .name(PRE_VELOCITY_SYSTEM);

        engine
            .add_system(Stage::FixedUpdate, move |cx| {
                let dt = cx.time.fixed_delta();
                let emitted = if let Some(physics) = cx.resources.get_mut::<Physics2D>() {
                    post_velocity_restore(physics, cx.world);
                    sync_world_system(physics, cx.world);
                    apply_velocity_driven_kinematics(physics);
                    let events = physics.step_raw(dt);
                    write_back_transforms(physics, cx.world);
                    Some(events)
                } else {
                    None
                };
                if let Some((collisions, sensors)) = emitted {
                    if emit_script_events {
                        crate::scripting::emit_step_events(cx, &collisions, &sensors);
                    }
                    if !collisions.is_empty() {
                        cx.send_batch_now(collisions);
                    }
                    if !sensors.is_empty() {
                        cx.send_batch_now(sensors);
                    }
                }
            })
            .order(order::PHYSICS)
            .name(STEP_SYSTEM);

        engine
            .add_system(Stage::PostUpdate, |cx| {
                let alpha = cx.time.alpha();
                interpolate_previous_transforms_2d(cx.world, alpha);
            })
            .order(order::TRANSFORM + 1)
            .name(INTERPOLATE_SYSTEM);

        if let Some(scripts) = scripts {
            let s = scripts.clone();
            engine
                .add_system(Stage::PreUpdate, move |cx| crate::scripting::pump(&s, cx))
                .order(order::PHYSICS - 1)
                .name(SCRIPT_PUMP_SYSTEM);

            let s = scripts.clone();
            engine
                .add_system(Stage::FixedUpdate, move |cx| crate::scripting::step_characters(&s, cx))
                .order(order::PHYSICS - 3)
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
